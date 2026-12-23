#!/usr/bin/env python3
"""A USB Ethernet adapter for QEMU, over usbredir, with a tiny network
behind it: tests usbnet's CDC-ECM and CDC-NCM framing without one.

It is a high-speed device with a communications interface (ECM, subclass
6, or NCM, subclass 0x0D: Header, Union, Ethernet Networking descriptors,
the MAC address in string 4) and a data interface whose alternate 1 has a
bulk endpoint each way. Behind it sits one host, 10.9.0.1: it hands out
10.9.0.2 by DHCP, answers ARP for itself and ICMP echo requests. With NCM
the frames go in NTB16 blocks: the emulator checks every block it gets,
and packs the frames it sends several to a block when it has more than one,
with the table after the frames.

Everything it sees and does is printed with a "netemu:" prefix; the test
looks for those lines.

Usage: scripts/netemu.py --socket PATH (--ecm | --ncm)
"""
import argparse
import os
import socket
import struct
import sys
import threading


def log(msg):
    print(f"netemu: {msg}", flush=True)


HELLO, CONNECT, DISCONNECT, IFACE_INFO, EP_INFO = 0, 1, 2, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = 6, 7, 8, 9, 10, 11
START_INT, STOP_INT, INT_STATUS, CANCEL = 15, 16, 17, 21
CONTROL, BULK = 100, 101
CAP_CONNECT_DEVICE_VERSION, CAP_EP_INFO_MAX_PACKET_SIZE = 1, 4
CAP_64BITS_IDS, CAP_32BITS_BULK_LENGTH = 5, 6
ST_SUCCESS, ST_CANCELLED, ST_STALL = 0, 1, 4

VID, PID = 0x0B95, 0x1790
HOST_MAC = bytes.fromhex("020000000001")
DEV_MAC = "02AABBCCDD01"
HOST_IP = bytes([10, 9, 0, 1])
GUEST_IP = bytes([10, 9, 0, 2])
STRINGS = {1: "Emu Networks", 2: "USB Ethernet Emu", 3: "0001", 4: DEV_MAC}
NTB_MAX = 8192


def checksum(b):
    if len(b) % 2:
        b += b"\0"
    s = sum(struct.unpack(f"!{len(b) // 2}H", b))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


def ip_packet(proto, src, dst, payload):
    h = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + len(payload), 0, 0, 64, proto, 0, src, dst)
    h = h[:10] + struct.pack("!H", checksum(h)) + h[12:]
    return h + payload


def string_desc(i):
    if i == 0:
        return bytes([4, 3, 0x09, 0x04])
    s = STRINGS.get(i, "").encode("utf-16-le")
    return bytes([2 + len(s), 3]) + s


class Adapter:
    def __init__(self, sock, ncm):
        self.sock = sock
        self.ncm = ncm
        self.out = threading.Lock()
        self.lock = threading.RLock()
        self.ids64 = False
        self.pending = []    # bulk IN requests: (id, length)
        self.queue = []      # frames for the guest
        self.alt = 0
        self.seq = 0
        self.pings = 0

    # usbredir -------------------------------------------------------------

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

    def device_desc(self):
        return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0, 0, 0, 64, VID, PID, 0x0100, 1, 2, 3, 1)

    def config_desc(self):
        sub = 0x0D if self.ncm else 0x06
        d = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 1, 0x02, sub, 0, 0)
        d += bytes([5, 0x24, 0x00, 0x10, 0x01])                       # Header
        d += bytes([5, 0x24, 0x06, 0, 1])                             # Union: data is 1
        d += struct.pack("<BBBBIHHB", 13, 0x24, 0x0F, 4, 0, 1514, 0, 0)  # Ethernet, MAC in string 4
        if self.ncm:
            d += bytes([6, 0x24, 0x1A, 0x00, 0x01, 0x00])              # NCM functional
        d += struct.pack("<BBBBHB", 7, 5, 0x83, 3, 16, 8)
        dproto = 0x01 if self.ncm else 0
        d += struct.pack("<BBBBBBBBB", 9, 4, 1, 0, 0, 0x0A, 0, dproto, 0)
        d += struct.pack("<BBBBBBBBB", 9, 4, 1, 1, 2, 0x0A, 0, dproto, 0)
        d += struct.pack("<BBBBHB", 7, 5, 0x81, 2, 512, 0) + struct.pack("<BBBBHB", 7, 5, 0x02, 2, 512, 0)
        return struct.pack("<BBHBBBBB", 9, 2, 9 + len(d), 2, 1, 0, 0x80, 250) + d

    def announce(self):
        sub = 0x0D if self.ncm else 0x06
        info = struct.pack("<I", 2)
        info += bytes([0, 1] + [0] * 30) + bytes([0x02, 0x0A] + [0] * 30) + bytes([sub, 0] + [0] * 30)
        info += bytes([0, 1 if self.ncm else 0] + [0] * 30)
        self.send(IFACE_INFO, 0, info)
        types, interval, iface, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        for ep, t, ivl, ifc, size in ((0x00, 0, 0, 0, 64), (0x80, 0, 0, 0, 64), (0x83, 3, 8, 0, 16), (0x81, 2, 0, 1, 512), (0x02, 2, 0, 1, 512)):
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], interval[i], iface[i], mps[i] = t, ivl, ifc, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 2, 0, 0, 0, VID, PID, 0x0100))
        log(f"device connected: {VID:04x}:{PID:04x} as {'CDC-NCM' if self.ncm else 'CDC-ECM'}")

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        data = d[10:]
        reply, status = None, ST_SUCCESS
        if rtype & 0x80:
            if rtype == 0x80 and req == 6:
                kind, i = value >> 8, value & 0xFF
                reply = {1: self.device_desc(), 2: self.config_desc(), 3: string_desc(i)}.get(kind)
                if kind == 3 and i == 4:
                    log("MAC address string read")
            elif rtype == 0x80 and req == 0:
                reply = b"\0\0"
            elif rtype == 0x80 and req == 8:
                reply = b"\x01"
            elif rtype == 0xA1 and req == 0x80 and self.ncm:
                log("NTB parameters read")
                reply = struct.pack("<HHIHHHHIHHHH", 28, 1, NTB_MAX, 4, 0, 4, 0, NTB_MAX, 4, 2, 4, 0)
            if reply is None:
                status, reply = ST_STALL, b""
            reply = reply[:length]
            self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(reply)) + reply)
            return
        if rtype == 0x21 and req == 0x43:
            log(f"packet filter {value:#06x}")
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)))

    def bulk(self, ident, d):
        ep, _st, length, _stream, high = struct.unpack_from("<BBHIH", d)
        length |= high << 16
        data = d[10:]
        if ep & 0x80:
            self.pending.append((ident, length))
            self.flush()
            return
        self.send(BULK, ident, struct.pack("<BBHIH", ep, ST_SUCCESS, len(data) & 0xFFFF, 0, len(data) >> 16))
        if self.alt != 1:
            log("a frame before the data interface's alternate 1: WRONG")
        if self.ncm:
            for f in self.ntb_frames(data):
                self.frame(f)
        else:
            self.frame(data)

    def flush(self):
        while self.pending and self.queue:
            ident, length = self.pending.pop(0)
            if self.ncm:
                frames, self.queue = self.queue, []
                payload = self.ntb(frames)
                if len(frames) > 1:
                    log(f"sent {len(frames)} frames in one block")
            else:
                payload = self.queue.pop(0)
            if len(payload) > length:
                log(f"a transfer of {len(payload)} bytes for a read of {length}: WRONG")
                payload = payload[:length]
            self.send(BULK, ident, struct.pack("<BBHIH", 0x81, ST_SUCCESS, len(payload) & 0xFFFF, 0, len(payload) >> 16) + payload)

    def cancel(self, ident):
        for i, (pid, _) in enumerate(self.pending):
            if pid == ident:
                del self.pending[i]
                self.send(BULK, ident, struct.pack("<BBHIH", 0x81, ST_CANCELLED, 0, 0, 0))
                return

    # NCM ----------------------------------------------------------------------

    def ntb_frames(self, b):
        if b[:4] != b"NCMH" or len(b) < 12:
            log("an OUT transfer that is not an NTB16 block: WRONG")
            return []
        _hl, _seq, block, ndp = struct.unpack_from("<HHHH", b, 4)
        if block != len(b):
            log(f"block length {block}, transfer {len(b)}: WRONG")
        if b[ndp:ndp + 4] != b"NCM0":
            log("no NCM0 table: WRONG")
            return []
        out = []
        e = ndp + 8
        while e + 4 <= len(b):
            at, n = struct.unpack_from("<HH", b, e)
            if at == 0 or n == 0:
                break
            if at % 4 != 2:
                log(f"datagram at {at}, not where the device asked (4n+2): WRONG")
            out.append(b[at:at + n])
            e += 4
        return out

    def ntb(self, frames):
        b = bytearray(12)
        spots = []
        for f in frames:
            while len(b) % 4:
                b.append(0)
            spots.append((len(b), len(f)))
            b += f
        while len(b) % 4:
            b.append(0)
        ndp = len(b)
        b += b"NCM0" + struct.pack("<HH", 8 + 4 * (len(spots) + 1), 0)
        for at, n in spots + [(0, 0)]:
            b += struct.pack("<HH", at, n)
        self.seq += 1
        b[0:12] = b"NCMH" + struct.pack("<HHHH", 12, self.seq, len(b), ndp)
        return bytes(b)

    # The network behind ---------------------------------------------------------

    def to_guest(self, dst, ethertype, payload):
        f = dst + HOST_MAC + struct.pack("!H", ethertype) + payload
        self.queue.append(f)
        self.flush()

    def frame(self, f):
        if len(f) < 14:
            return
        dst, src, ethertype = f[:6], f[6:12], struct.unpack_from("!H", f, 12)[0]
        p = f[14:]
        if ethertype == 0x0806 and len(p) >= 28:
            op = struct.unpack_from("!H", p, 6)[0]
            tpa = p[24:28]
            if op == 1 and tpa == HOST_IP:
                log("ARP for 10.9.0.1 answered")
                reply = struct.pack("!HHBBH", 1, 0x0800, 6, 4, 2) + HOST_MAC + HOST_IP + p[8:14] + p[14:18]
                self.to_guest(src, 0x0806, reply)
        elif ethertype == 0x0800 and len(p) >= 20:
            ihl = (p[0] & 0x0F) * 4
            proto, sip, dip = p[9], p[12:16], p[16:20]
            body = p[ihl:struct.unpack_from("!H", p, 2)[0]]
            if proto == 17 and len(body) >= 8 and struct.unpack_from("!H", body, 2)[0] == 67:
                self.dhcp(src, body[8:])
            elif proto == 1 and dip == HOST_IP and body[:1] == b"\x08":
                self.pings += 1
                log(f"ping {self.pings} from {'.'.join(map(str, sip))} answered")
                icmp = b"\x00\x00\x00\x00" + body[4:]
                icmp = icmp[:2] + struct.pack("!H", checksum(icmp)) + icmp[4:]
                self.to_guest(src, 0x0800, ip_packet(1, HOST_IP, sip, icmp))

    def dhcp(self, mac, b):
        if len(b) < 240 or b[236:240] != b"\x63\x82\x53\x63":
            return
        xid = b[4:8]
        opts, i, kind = b[240:], 0, None
        while i < len(opts) and opts[i] != 255:
            if opts[i] == 0:
                i += 1
                continue
            if opts[i] == 53:
                kind = opts[i + 2]
            i += 2 + opts[i + 1]
        answer = {1: 2, 3: 5}.get(kind)
        if answer is None:
            return
        log({1: "DHCP discover: offering 10.9.0.2", 3: "DHCP request: acknowledged 10.9.0.2"}[kind])
        reply = struct.pack("!BBBB4sHH4s4s4s4s", 2, 1, 6, 0, xid, 0, 0x8000, bytes(4), GUEST_IP, HOST_IP, bytes(4))
        reply += mac + bytes(10) + bytes(64) + bytes(128) + b"\x63\x82\x53\x63"
        reply += bytes([53, 1, answer, 54, 4]) + HOST_IP + bytes([51, 4]) + struct.pack("!I", 3600)
        reply += bytes([1, 4, 255, 255, 255, 0, 3, 4]) + HOST_IP + bytes([6, 4]) + HOST_IP + bytes([255])
        udp = struct.pack("!HHHH", 67, 68, 8 + len(reply), 0) + reply
        self.to_guest(b"\xff" * 6, 0x0800, ip_packet(17, HOST_IP, b"\xff\xff\xff\xff", udp))

    # Loop -----------------------------------------------------------------------

    def run(self):
        version = b"netemu 1.0".ljust(64, b"\0")
        caps = (1 << CAP_CONNECT_DEVICE_VERSION) | (1 << CAP_EP_INFO_MAX_PACKET_SIZE) | (1 << CAP_64BITS_IDS) | (1 << CAP_32BITS_BULK_LENGTH)
        self.send(HELLO, 0, version + struct.pack("<I", caps))
        while True:
            if self.ids64:
                kind, length, ident = struct.unpack("<IIQ", self.recv_exact(16))
            else:
                kind, length, ident = struct.unpack("<III", self.recv_exact(12))
            d = self.recv_exact(length) if length else b""
            with self.lock:
                if kind == HELLO:
                    caps = struct.unpack_from("<I", d, 64)[0] if len(d) >= 68 else 0
                    self.ids64 = bool(caps & (1 << CAP_64BITS_IDS))
                    self.announce()
                elif kind == SET_CONFIG:
                    self.send(CONFIG_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
                elif kind == GET_CONFIG:
                    self.send(CONFIG_STATUS, ident, bytes([ST_SUCCESS, 1]))
                elif kind == SET_ALT:
                    if d[0] == 1:
                        self.alt = d[1]
                        log(f"data interface alternate {d[1]}")
                    self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], d[1]]))
                elif kind == GET_ALT:
                    self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], self.alt if d[0] == 1 else 0]))
                elif kind in (START_INT, STOP_INT):
                    self.send(INT_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
                elif kind == CANCEL:
                    self.cancel(ident)
                elif kind == CONTROL:
                    self.control(ident, d)
                elif kind == BULK:
                    self.bulk(ident, d)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--socket", required=True)
    g = ap.add_mutually_exclusive_group(required=True)
    g.add_argument("--ecm", action="store_true")
    g.add_argument("--ncm", action="store_true")
    a = ap.parse_args()
    if os.path.exists(a.socket):
        os.remove(a.socket)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(a.socket)
    srv.listen(1)
    log(f"waiting for QEMU on {a.socket}")
    conn, _ = srv.accept()
    try:
        Adapter(conn, a.ncm).run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        log("QEMU went away")
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
