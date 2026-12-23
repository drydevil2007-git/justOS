#!/usr/bin/env python3
"""A USB touch screen for QEMU, over usbredir: tests usbhid without one.

It is a HID multitouch screen as Windows wants them (1d6b:0103 here,
"Touch Emu"): report 1 with two fingers (tip, in range, contact id, x and
y from 0 to 4095 with their size in centimetres) and the contact count,
feature report 2 with the most fingers it follows, and a configuration
collection (report 3) with the input mode. QEMU has USB tablets, but no
touch screen that speaks the digitizer page.

Three seconds after the host starts reading it, a finger goes down at a
quarter of the width and three quarters of the height and stays there for
40 seconds, reported every 50 ms as a real screen does; then it lifts.
A second finger joins for the middle 10 seconds: the first one must stay
the pointer.

Everything it sees and does is printed with a "touchemu:" prefix; the test
looks for those lines.

Usage: scripts/touchemu.py --socket PATH
"""
import argparse
import os
import socket
import struct
import sys
import threading
import time


def log(msg):
    print(f"touchemu: {msg}", flush=True)


HELLO, CONNECT, IFACE_INFO, EP_INFO = 0, 1, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = 6, 7, 8, 9, 10, 11
START_INT, STOP_INT, INT_STATUS, CANCEL, RESET = 15, 16, 17, 21, 3
CONTROL, INTERRUPT = 100, 103
CAP_CONNECT_DEVICE_VERSION, CAP_EP_INFO_MAX_PACKET_SIZE = 1, 4
CAP_64BITS_IDS, CAP_32BITS_BULK_LENGTH = 5, 6
ST_SUCCESS, ST_STALL = 0, 4

VID, PID = 0x1D6B, 0x0103
EP = 0x81
DEVICE_DESC = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0, 0, 0, 64, VID, PID, 0x0100, 1, 2, 0, 1)
STRINGS = {1: "justOS", 2: "Touch Emu"}

FINGER = bytes([
    0x05, 0x0D, 0x09, 0x22, 0xA1, 0x02,                                      # finger
    0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02,  # tip
    0x09, 0x32, 0x81, 0x02,                                                  # in range
    0x95, 0x06, 0x81, 0x03,                                                  # padding
    0x09, 0x51, 0x25, 0x0F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02,              # contact id
    0x05, 0x01, 0x26, 0xFF, 0x0F, 0x75, 0x10, 0x55, 0x0E, 0x65, 0x11,        # 0..4095, cm / 100
    0x35, 0x00, 0x46, 0xB0, 0x04, 0x09, 0x30, 0x81, 0x02,                    # x: 12.00 cm
    0x46, 0xA0, 0x02, 0x09, 0x31, 0x81, 0x02,                                # y: 6.72 cm
    0xC0,
])
REPORT_DESC = (
    bytes([0x05, 0x0D, 0x09, 0x04, 0xA1, 0x01, 0x85, 0x01])                  # touch screen, report 1
    + FINGER + FINGER
    + bytes([0x05, 0x0D, 0x09, 0x54, 0x25, 0x0A, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02])  # contact count
    + bytes([0x85, 0x02, 0x09, 0x55, 0x25, 0x0A, 0xB1, 0x02])                # contact count max
    + bytes([0xC0])
    + bytes([0x05, 0x0D, 0x09, 0x0E, 0xA1, 0x01, 0x85, 0x03, 0x09, 0x23, 0xA1, 0x02,  # configuration
             0x09, 0x52, 0x09, 0x53, 0x25, 0x0A, 0x75, 0x08, 0x95, 0x02, 0xB1, 0x02, 0xC0, 0xC0])
)
HID_DESC = struct.pack("<BBHBBBH", 9, 0x21, 0x0111, 0, 1, 0x22, len(REPORT_DESC))


def config_desc():
    d = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 1, 3, 0, 0, 0) + HID_DESC
    d += struct.pack("<BBBBHB", 7, 5, EP, 3, 16, 4)
    return struct.pack("<BBHBBBBB", 9, 2, 9 + len(d), 1, 1, 0, 0x80, 50) + d


def string_desc(i):
    if i == 0:
        return bytes([4, 3, 0x09, 0x04])
    s = STRINGS.get(i, "").encode("utf-16-le")
    return bytes([2 + len(s), 3]) + s


def finger(down, ident, x, y):
    return bytes([(1 if down else 0) | (2 if down else 0), ident]) + struct.pack("<HH", x, y)


class Touch:
    def __init__(self, sock):
        self.sock = sock
        self.out = threading.Lock()
        self.ids64 = False
        self.reading = False
        self.next_id = 1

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
        info = struct.pack("<I", 1)
        info += bytes([0] + [0] * 31) + bytes([3] + [0] * 31) + bytes([0] * 32) + bytes([0] * 32)
        self.send(IFACE_INFO, 0, info)
        types, interval, iface, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        for ep, t, ivl, size in ((0x00, 0, 0, 64), (0x80, 0, 0, 64), (EP, 3, 4, 16)):
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], interval[i], mps[i] = t, ivl, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 1, 0, 0, 0, VID, PID, 0x0100))
        log(f"device connected: {VID:04x}:{PID:04x} full speed")

    def report(self, fingers):
        fs = fingers + [finger(False, 0, 0, 0)] * (2 - len(fingers))
        r = bytes([1]) + fs[0] + fs[1] + bytes([len(fingers)])
        self.send(INTERRUPT, self.next_id, struct.pack("<BBH", EP, ST_SUCCESS, len(r)) + r)
        self.next_id += 1

    def touches(self):
        time.sleep(3)
        x, y = 1024, 3072
        log(f"finger down at {x},{y} of 4095")
        start = time.time()
        second = False
        while time.time() - start < 40:
            t = time.time() - start
            two = 15 <= t < 25
            if two != second:
                log("second finger " + ("down" if two else "up"))
                second = two
            fs = [finger(True, 3, x, y)] + ([finger(True, 4, 3000, 500)] if two else [])
            self.report(fs)
            time.sleep(0.05)
        self.report([finger(False, 3, x, y)])
        log("finger up")

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        data = d[10:]
        reply, status = None, ST_SUCCESS
        if rtype & 0x80:
            if rtype == 0x80 and req == 6:
                kind, i = value >> 8, value & 0xFF
                reply = {1: DEVICE_DESC, 2: config_desc(), 3: string_desc(i)}.get(kind)
            elif rtype == 0x81 and req == 6 and value >> 8 == 0x22:
                log("report descriptor read")
                reply = REPORT_DESC
            elif rtype == 0x81 and req == 6 and value >> 8 == 0x21:
                reply = HID_DESC
            elif rtype == 0x80 and req == 0:
                reply = b"\0\0"
            elif rtype == 0x80 and req == 8:
                reply = b"\x01"
            elif rtype == 0xA1 and req == 0x01:
                log(f"get report {value:#06x}")
                reply = {0x0302: b"\x02\x02", 0x0303: b"\x03\x00\x00"}.get(value)
            if reply is None:
                status, reply = ST_STALL, b""
            reply = reply[:length]
            self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(reply)) + reply)
            return
        if rtype == 0x21 and req == 0x09:
            log(f"set report {value:#06x}: {data.hex()}")
        elif rtype == 0x21 and req == 0x0B:
            log(f"set protocol {value}")
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)))

    def run(self):
        version = b"touchemu 1.0".ljust(64, b"\0")
        caps = (1 << CAP_CONNECT_DEVICE_VERSION) | (1 << CAP_EP_INFO_MAX_PACKET_SIZE) | (1 << CAP_64BITS_IDS) | (1 << CAP_32BITS_BULK_LENGTH)
        self.send(HELLO, 0, version + struct.pack("<I", caps))
        while True:
            if self.ids64:
                kind, length, ident = struct.unpack("<IIQ", self.recv_exact(16))
            else:
                kind, length, ident = struct.unpack("<III", self.recv_exact(12))
            d = self.recv_exact(length) if length else b""
            self.packet(kind, ident, d)

    def packet(self, kind, ident, d):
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
        elif kind == START_INT:
            self.send(INT_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
            if not self.reading:
                self.reading = True
                log("the host reads the touch reports")
                threading.Thread(target=self.touches, daemon=True).start()
        elif kind == STOP_INT:
            self.send(INT_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
        elif kind == CONTROL:
            self.control(ident, d)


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
        Touch(conn).run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        log("QEMU went away")
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
