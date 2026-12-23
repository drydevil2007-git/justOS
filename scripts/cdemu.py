#!/usr/bin/env python3
"""A Wi-Fi dongle in its driver-CD mode for QEMU, over usbredir: tests the
mode switch in usbstorage without one.

It starts as 0bda:1a2b, the "CD" with the Windows driver that Realtek
dongles show first: a mass storage device (bulk-only transport, SCSI),
one CD-ROM unit. When it gets START STOP UNIT with LoEj it answers, drops
off the bus and comes back as 0bda:c811, a Realtek Wi-Fi adapter
(vendor class, three bulk endpoints), as the real ones do.

Everything it sees and does is printed with a "cdemu:" prefix; the test
looks for those lines.

Usage: scripts/cdemu.py --socket PATH
"""
import argparse
import os
import socket
import struct
import sys
import threading
import time


def log(msg):
    print(f"cdemu: {msg}", flush=True)


HELLO, CONNECT, DISCONNECT, IFACE_INFO, EP_INFO = 0, 1, 2, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = 6, 7, 8, 9, 10, 11
CONTROL, BULK = 100, 101
CAP_CONNECT_DEVICE_VERSION, CAP_EP_INFO_MAX_PACKET_SIZE = 1, 4
CAP_64BITS_IDS, CAP_32BITS_BULK_LENGTH = 5, 6
ST_SUCCESS, ST_STALL = 0, 4

VID = 0x0BDA
CD_PID, WIFI_PID = 0x1A2B, 0xC811
STRINGS = {1: "Realtek", 2: "DISK", 3: "123456"}


def device_desc(pid):
    return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0, 0, 0, 64, VID, pid, 0x0200, 1, 2, 3, 1)


def config_desc(wifi):
    if wifi:
        d = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 3, 0xFF, 0xFF, 0xFF, 0)
        for ep in (0x84, 0x05, 0x06):
            d += struct.pack("<BBBBHB", 7, 5, ep, 2, 512, 0)
    else:
        d = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 2, 8, 6, 0x50, 0)
        d += struct.pack("<BBBBHB", 7, 5, 0x81, 2, 512, 0) + struct.pack("<BBBBHB", 7, 5, 0x02, 2, 512, 0)
    return struct.pack("<BBHBBBBB", 9, 2, 9 + len(d), 1, 1, 0, 0x80, 250) + d


def string_desc(i):
    if i == 0:
        return bytes([4, 3, 0x09, 0x04])
    s = STRINGS.get(i, "").encode("utf-16-le")
    return bytes([2 + len(s), 3]) + s


class Dongle:
    def __init__(self, sock):
        self.sock = sock
        self.out = threading.Lock()
        self.ids64 = False
        self.wifi = False
        self.csw = None  # the status to send on the next bulk IN
        self.data_in = b""
        self.tag = 0
        self.ejected = False

    def send(self, kind, ident, payload):
        with self.out:
            fmt = "<IIQ" if self.ids64 else "<III"
            self.sock.sendall(struct.pack(fmt, kind, len(payload), ident) + payload)

    def recv_exact(self, n):
        b = b""
        while len(b) < n:
            c = self.sock.recv(n - len(b))
            if not c:
                raise EOFError
            b += c
        return b

    def announce(self):
        cls = (0xFF, 0xFF, 0xFF) if self.wifi else (8, 6, 0x50)
        info = struct.pack("<I", 1)
        info += bytes([0] + [0] * 31) + bytes([cls[0]] + [0] * 31) + bytes([cls[1]] + [0] * 31) + bytes([cls[2]] + [0] * 31)
        self.send(IFACE_INFO, 0, info)
        types, interval, iface, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        eps = [(0x00, 0, 64), (0x80, 0, 64)]
        eps += [(0x84, 2, 512), (0x05, 2, 512), (0x06, 2, 512)] if self.wifi else [(0x81, 2, 512), (0x02, 2, 512)]
        for ep, t, size in eps:
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], mps[i] = t, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))
        pid = WIFI_PID if self.wifi else CD_PID
        # speed 2: high speed
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 2, 0, 0, 0, VID, pid, 0x0200))
        log(f"device connected: {VID:04x}:{pid:04x} as {'Wi-Fi' if self.wifi else 'driver CD'}")

    def switch(self):
        time.sleep(0.3)
        self.send(DISCONNECT, 0, b"")
        log("dropped off the bus")
        time.sleep(1)
        self.wifi = True
        self.announce()

    def scsi(self, cb, length):
        """Returns (data in, status)."""
        op = cb[0]
        if op == 0x12:  # INQUIRY: a CD-ROM, removable
            inq = bytes([5, 0x80, 5, 2, 31, 0, 0, 0]) + b"Realtek ".ljust(8) + b"Driver CD".ljust(16) + b"1.00"
            return inq[:length], 0
        if op == 0x00:  # TEST UNIT READY
            return b"", 0
        if op == 0x03:  # REQUEST SENSE: nothing to say
            return bytes([0x70, 0, 0, 0, 0, 0, 0, 10] + [0] * 10)[:length], 0
        if op == 0x1E:
            log(f"prevent/allow removal: {cb[4]}")
            return b"", 0
        if op == 0x1B:
            log(f"start/stop unit: {cb[4]:#04x}")
            if cb[4] & 0x02 and not cb[4] & 0x01:
                self.ejected = True
            return b"", 0
        if op == 0x25:  # READ CAPACITY: a small CD
            return struct.pack(">II", 1023, 2048)[:length], 0
        log(f"scsi {op:#04x} not handled")
        return b"", 1

    def bulk(self, ident, d):
        ep, _st, length, _stream, high = struct.unpack_from("<BBHIH", d)
        length |= high << 16
        data = d[10:]

        def reply(st, payload):
            # OUT: the length written, without the data.
            n = len(payload) if ep & 0x80 else len(data)
            self.send(BULK, ident, struct.pack("<BBHIH", ep, st, n & 0xFFFF, 0, n >> 16) + (payload if ep & 0x80 else b""))

        if ep & 0x80:
            if self.data_in:
                out, self.data_in = self.data_in[:length], b""
                reply(ST_SUCCESS, out)
            elif self.csw is not None:
                out, self.csw = self.csw, None
                reply(ST_SUCCESS, out)
                if self.ejected:
                    log("ejected: switching to Wi-Fi")
                    self.ejected = False
                    threading.Thread(target=self.switch, daemon=True).start()
            else:
                reply(ST_STALL, b"")
            return
        if self.wifi:
            reply(ST_SUCCESS, b"")
            return
        if len(data) == 31 and data[:4] == b"USBC":
            tag, dlen = struct.unpack_from("<II", data, 4)
            cb = data[15:15 + data[14]]
            out, st = self.scsi(cb, dlen)
            self.data_in = out if data[12] & 0x80 else b""
            residue = dlen - len(out) if data[12] & 0x80 else 0
            self.csw = b"USBS" + struct.pack("<IIB", tag, residue, st)
        reply(ST_SUCCESS, b"")

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        data = d[10:]
        reply, status = None, ST_SUCCESS
        if rtype & 0x80:
            if rtype == 0x80 and req == 6:
                kind, i = value >> 8, value & 0xFF
                pid = WIFI_PID if self.wifi else CD_PID
                reply = {1: device_desc(pid), 2: config_desc(self.wifi), 3: string_desc(i)}.get(kind)
            elif rtype == 0x80 and req == 0:
                reply = b"\0\0"
            elif rtype == 0x80 and req == 8:
                reply = b"\x01"
            elif rtype == 0xA1 and req == 0xFE and not self.wifi:
                reply = b"\x00"
            elif rtype == 0xC0 and self.wifi:
                reply = bytes(length)  # vendor register reads: zeros
            if reply is None:
                status, reply = ST_STALL, b""
            reply = reply[:length]
            self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(reply)) + reply)
            return
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)))

    def run(self):
        version = b"cdemu 1.0".ljust(64, b"\0")
        caps = (1 << CAP_CONNECT_DEVICE_VERSION) | (1 << CAP_EP_INFO_MAX_PACKET_SIZE) | (1 << CAP_64BITS_IDS) | (1 << CAP_32BITS_BULK_LENGTH)
        self.send(HELLO, 0, version + struct.pack("<I", caps))
        while True:
            if self.ids64:
                kind, length, ident = struct.unpack("<IIQ", self.recv_exact(16))
            else:
                kind, length, ident = struct.unpack("<III", self.recv_exact(12))
            d = self.recv_exact(length) if length else b""
            if kind == HELLO:
                caps = struct.unpack_from("<I", d, 64)[0] if len(d) >= 68 else 0
                self.ids64 = bool(caps & (1 << CAP_64BITS_IDS))
                self.announce()
            elif kind == SET_CONFIG:
                self.send(CONFIG_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
            elif kind == GET_CONFIG:
                self.send(CONFIG_STATUS, ident, bytes([ST_SUCCESS, 1]))
            elif kind == SET_ALT:
                self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], d[1]]))
            elif kind == GET_ALT:
                self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], 0]))
            elif kind == CONTROL:
                self.control(ident, d)
            elif kind == BULK:
                self.bulk(ident, d)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--socket", required=True)
    a = ap.parse_args()
    if os.path.exists(a.socket):
        os.remove(a.socket)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(a.socket)
    srv.listen(1)
    log(f"waiting for QEMU on {a.socket}")
    conn, _ = srv.accept()
    try:
        Dongle(conn).run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        log("QEMU went away")
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
