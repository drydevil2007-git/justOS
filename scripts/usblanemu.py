#!/usr/bin/env python3
"""USB Ethernet chips with their own protocol for QEMU, over usbredir, with
netemu's tiny network behind them: tests the usblan driver without one.

What the driver relies on is there: the vendor requests, the registers (a
memory of bytes, with the few bits that move by themselves), the PHY, whose
link comes up two seconds after it is told to negotiate, and the framing of
both directions. Frames pass only once the driver has turned the chip's
engines on, as on a real one. It is written from the same public sources as
the driver, so it cannot tell whether those are right.

Everything it sees and does is printed with a "netemu:" prefix; the test
looks for those lines.

Usage: scripts/usblanemu.py --socket PATH (--rtl8152 | --rtl8153 | --rtl8156 | --ax88179)
"""
import argparse
import os
import socket
import struct
import sys
import time

import netemu
from netemu import log, string_desc, ST_SUCCESS, ST_STALL, CONTROL, BULK, IFACE_INFO, EP_INFO, CONNECT

MAC = bytes.fromhex("02AABBCCDD01")


class Vendor(netemu.Adapter):
    """An adapter with one vendor interface and a bulk endpoint each way."""
    ids = (0, 0)

    def __init__(self, sock):
        super().__init__(sock, False)
        self.regs = {}
        self.phy = {}
        self.up_at = None
        self.said_up = False

    def device_desc(self):
        return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0210, 0, 0, 0, 64, *self.ids, 0x0100, 1, 2, 3, 1)

    def config_desc(self):
        d = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 3, 0xFF, 0xFF, 0, 0)
        for ep, kind, size, interval in ((0x81, 2, 512, 0), (0x02, 2, 512, 0), (0x83, 3, 2, 8)):
            d += struct.pack("<BBBBHB", 7, 5, ep, kind, size, interval)
        return struct.pack("<BBHBBBBB", 9, 2, 9 + len(d), 1, 1, 0, 0x80, 90) + d

    def announce(self):
        z = [0] * 31
        self.send(IFACE_INFO, 0, struct.pack("<I", 1) + bytes([0] + z) + bytes([0xFF] + z) + bytes([0xFF] + z) + bytes([0] + z))
        types, interval, iface, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        for ep, t, ivl, size in ((0x00, 0, 0, 64), (0x80, 0, 0, 64), (0x83, 3, 8, 2), (0x81, 2, 0, 512), (0x02, 2, 0, 512)):
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], interval[i], mps[i] = t, ivl, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 2, 0, 0, 0, *self.ids, 0x0100))
        log(f"device connected: {self.ids[0]:04x}:{self.ids[1]:04x} as {self.name}")

    def poke(self, at, data):
        for i, b in enumerate(data):
            self.regs[at + i] = b

    def peek(self, at, n):
        return bytes(self.regs.get(at + i, 0) for i in range(n))

    def peek16(self, at):
        return struct.unpack("<H", self.peek(at, 2))[0]

    def negotiate(self, v):
        if v & 0x1000:
            log("negotiation started")
            self.up_at = time.monotonic() + 2

    def link(self):
        up = self.up_at is not None and time.monotonic() >= self.up_at
        if up and not self.said_up:
            log("the link is up")
            self.said_up = True
        return up

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        if rtype & 0x60 != 0x40:
            return super().control(ident, d)
        data, status = d[10:], ST_SUCCESS
        if rtype & 0x80:
            data = self.vendor_read(req, value, index, length)
            if data is None:
                status, data = ST_STALL, b""
        elif not self.vendor_write(req, value, index, data):
            status = ST_STALL
        if status == ST_STALL:
            log(f"unknown request {rtype:02x} {req:02x} {value:04x} {index:04x}: WRONG")
        reply = data if rtype & 0x80 else b""
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)) + reply)

    def bulk(self, ident, d):
        ep, _st, length, _stream, high = struct.unpack_from("<BBHIH", d)
        length |= high << 16
        data = d[10:]
        if ep & 0x80:
            self.pending.append((ident, length))
            self.flush()
            return
        self.send(BULK, ident, struct.pack("<BBHIH", ep, ST_SUCCESS, len(data) & 0xFFFF, 0, len(data) >> 16))
        if len(data) % 512 == 0:
            log(f"a transfer of {len(data)} bytes, whose end cannot be told: WRONG")
        f = self.unwrap(data)
        if f is None:
            log("a transfer that is not a frame: WRONG")
        elif not self.link():
            pass
        elif not self.sending():
            log("a frame before the transmitter is on: WRONG")
        else:
            self.frame(f)

    def to_guest(self, dst, ethertype, payload):
        f = dst + netemu.HOST_MAC + struct.pack("!H", ethertype) + payload
        f = f.ljust(60, b"\0")
        if not self.receiving():
            log("a frame while the receiver is off: WRONG")
            return
        # Another frame with it, so that transfers have more than one.
        self.queue += [f, b"\xff" * 6 + netemu.HOST_MAC + b"\x88\xb5" + bytes(47)]
        self.flush()

    def flush(self):
        while self.pending and self.queue:
            ident, length = self.pending.pop(0)
            frames, self.queue = self.queue, []
            b = self.wrap(frames)
            if len(b) > length:
                log(f"a transfer of {len(b)} bytes for a read of {length}: WRONG")
                b = b[:length]
            log(f"sent {len(frames)} frames in one transfer")
            self.send(BULK, ident, struct.pack("<BBHIH", 0x81, ST_SUCCESS, len(b) & 0xFFFF, 0, len(b) >> 16) + b)


class Realtek(Vendor):
    PLA = 0x10000

    def __init__(self, sock, name, pid, version):
        self.name, self.ids, self.version = name, (0x0BDA, pid), version
        super().__init__(sock)
        self.poke(self.PLA + 0xE612, struct.pack("<H", version))
        self.poke(self.PLA + 0xE004, b"\x02")        # EEPROM loaded
        self.poke(self.PLA + 0xE84F, b"\x82")        # the chip's processor has the memory
        self.poke(self.PLA + 0xC010, b"\x0f")
        self.poke(self.PLA + 0xE85A, b"\x08")        # the receiver is gated
        self.poke(self.PLA + (0xC000 if version == 0x4C00 else 0xD000), MAC)
        self.phy[0xA420] = 3

    def window(self, at):
        if at >= self.PLA and at & 0xF000 == 0xB000:
            return self.peek16(self.PLA + 0xE86C) & 0xF000 | at & 0xFFF
        return None

    def vendor_read(self, req, value, index, length):
        if req != 5 or value % 4 or length % 4 or index & ~0x100:
            return None
        out = b""
        for i in range(length):
            at = (index << 8) + value + i
            p = self.window(at)
            if p is not None:
                out += struct.pack("<H", self.phy.get(p & ~1, 0))[p & 1:][:1]
            elif at == self.PLA + 0xE908:
                speed = {0x4C10: 0x08, 0x5C30: 0x10, 0x7030: 0x00}[self.version]
                out += bytes([speed | 3 if self.link() else 0])
            elif at == self.PLA + 0xE909:
                out += bytes([4 if self.link() and self.version == 0x7030 else 0])
            else:
                out += self.peek(at, 1)
        return out

    def vendor_write(self, req, value, index, data):
        if req != 5 or value % 4 or len(data) % 4 or index & ~0x1FF:
            return False
        mask = index & 0xFF
        for i, b in enumerate(data):
            if not (mask >> i & 1 if len(data) == 8 else mask >> i & mask >> (i + 4) & 1):
                continue
            at = ((index & 0x100) << 8) + value + i
            p = self.window(at)
            if p is not None:
                v = bytearray(struct.pack("<H", self.phy.get(p & ~1, 0)))
                v[p & 1] = b
                self.phy[p & ~1] = struct.unpack("<H", v)[0]
                if p == 0xA401:
                    self.negotiate(self.phy[0xA400])
                continue
            if at == self.PLA + 0xE813 and b & 0x10:
                log("chip reset")
                b = 0
            self.poke(at, bytes([b]))
        return True

    def sending(self):
        return self.regs.get(self.PLA + 0xE813, 0) & 4

    def receiving(self):
        r = lambda at: self.regs.get(self.PLA + at, 0)
        mine = self.peek(self.PLA + 0xC000, 6) == MAC
        return r(0xE813) & 8 and r(0xC010) & 0xA == 0xA and not r(0xE85A) & 8 and not r(0xE84F) & 0x80 and mine

    def unwrap(self, b):
        if len(b) < 8:
            return None
        head, _ = struct.unpack_from("<II", b)
        n = head & 0x3FFFF
        return b[8:] if head >> 30 == 3 and 60 <= n == len(b) - 8 <= 1518 else None

    def wrap(self, frames):
        b = b""
        for f in frames:
            b += bytes(-len(b) % 8) + struct.pack("<I", len(f) + 4) + bytes(20) + f + b"\xCC" * 4
        return b


class Asix(Vendor):
    name, ids = "AX88179", (0x0B95, 0x1790)

    def __init__(self, sock):
        super().__init__(sock)
        self.regs = {0x02: 2}
        self.poke(0x10, MAC)

    def vendor_read(self, req, value, index, length):
        if req == 1 and index == length:
            return self.peek(value, length)
        if req == 2 and value == 3 and length == 2:
            v = self.phy.get(index, 0)
            if index == 1:
                v = 0x796D if self.link() else 0x7949
            elif index == 5:
                v = 0xC5E1
            elif index == 10:
                v = 0x3800 if self.link() else 0
            return struct.pack("<H", v)
        if req == 4 and value == 0x43 and length == 2:
            return b"\xff\xff"
        return None

    def vendor_write(self, req, value, index, data):
        if req == 1 and index == len(data):
            self.poke(value, data)
            if value == 0x22:
                log(f"medium {self.peek16(0x22):#06x}")
            return True
        if req == 2 and value == 3 and len(data) == 2:
            self.phy[index] = struct.unpack("<H", data)[0]
            if index == 0:
                self.negotiate(self.phy[0])
            return True
        return False

    def powered(self):
        return self.peek16(0x26) & 0x20 and self.regs.get(0x33, 0) == 3 and self.peek16(0x22) == 0x013F

    def sending(self):
        return self.powered()

    def receiving(self):
        return self.powered() and self.peek16(0x0B) & 0x98 == 0x98 and self.peek(0x2E, 5) == bytes([7, 2, 0xA0, 15, 0xFF])

    def unwrap(self, b):
        if len(b) < 8:
            return None
        n, second = struct.unpack_from("<II", b)
        return b[8:] if second == 0 and 60 <= n == len(b) - 8 <= 1518 else None

    def wrap(self, frames):
        b, heads = b"", []
        for f in frames:
            b += b"\xEE\xEE" + f
            heads.append((len(f) + 2) << 16)
            b += bytes(-len(b) % 8)
        at = len(b)
        for h in heads + [at << 16 | len(heads)]:
            b += struct.pack("<I", h)
        return b


CHIPS = {
    "rtl8152": lambda s: Realtek(s, "RTL8152", 0x8152, 0x4C10),
    "rtl8153": lambda s: Realtek(s, "RTL8153", 0x8153, 0x5C30),
    "rtl8156": lambda s: Realtek(s, "RTL8156", 0x8156, 0x7030),
    "ax88179": Asix,
}


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--socket", required=True)
    g = ap.add_mutually_exclusive_group(required=True)
    for c in CHIPS:
        g.add_argument(f"--{c}", dest="chip", action="store_const", const=c)
    a = ap.parse_args()
    if os.path.exists(a.socket):
        os.remove(a.socket)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(a.socket)
    srv.listen(1)
    log(f"waiting for QEMU on {a.socket}")
    conn, _ = srv.accept()
    try:
        CHIPS[a.chip](conn).run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        log("QEMU went away")
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
