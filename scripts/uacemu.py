#!/usr/bin/env python3
"""A USB headset for QEMU, over usbredir: tests usbaudio's USB audio class 2
side without one.

It is a high-speed UAC 2 device (1209:a0d1, "USB Headset Emu"): a control
interface with a clock source behind a clock selector (44.1 and 48 kHz), a
playback path (streaming terminal, feature unit with master mute and
volume on every channel, headset terminal) and a microphone path
(microphone terminal, feature unit, streaming terminal).

- Playback (interface 1): alternate 1 is 24-bit stereo, alternate 2
  16-bit stereo, both on isochronous OUT endpoint 1 every 1 ms,
  asynchronous, with feedback endpoint 0x81. The feedback says the device
  plays 48.1 frames a millisecond, a little faster than 48 kHz: the host
  has to follow it. The emulator checks each packet's size, the average
  frames per packet and the pitch of what it gets.
- Microphone (interface 2): alternate 1, 24-bit mono on isochronous IN
  endpoint 0x82 every 1 ms, a 1000 Hz tone, in real time.

Volume requests get a range of -32 to +6 dB: the host must set 0 dB.

Everything it sees and does is printed with a "uacemu:" prefix; the test
looks for those lines.

Usage: scripts/uacemu.py --socket PATH
"""
import argparse
import math
import os
import socket
import struct
import sys
import threading
import time


def log(msg):
    print(f"uacemu: {msg}", flush=True)


HELLO, CONNECT, DISCONNECT, RESET, IFACE_INFO, EP_INFO = 0, 1, 2, 3, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = 6, 7, 8, 9, 10, 11
START_ISO, STOP_ISO, ISO_STATUS = 12, 13, 14
START_INT, STOP_INT, INT_STATUS, CANCEL = 15, 16, 17, 21
CONTROL, BULK, ISO, INTERRUPT = 100, 101, 102, 103
CAP_CONNECT_DEVICE_VERSION, CAP_EP_INFO_MAX_PACKET_SIZE = 1, 4
CAP_64BITS_IDS, CAP_32BITS_BULK_LENGTH = 5, 6
ST_SUCCESS, ST_STALL = 0, 4

VID, PID = 0x1209, 0xA0D1
STRINGS = {1: "Emu Audio", 2: "USB Headset Emu", 3: "0001"}
CLOCK, SELECTOR, PLAY_FU, MIC_FU = 0x29, 0x28, 2, 5
PLAY_EP, FB_EP, MIC_EP = 0x01, 0x81, 0x82
# Frames a microframe the device plays at, 16.16: 48.1 a millisecond.
FEEDBACK = round(48.1 / 8 * 65536)
MIC_HZ = 1000


def device_desc():
    return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0, 0, 0, 64, VID, PID, 0x0100, 1, 2, 3, 1)


def config_desc():
    d = b""
    d += bytes([9, 4, 0, 0, 0, 1, 1, 0x20, 0])
    body = b""
    body += bytes([8, 0x24, 0x0A, CLOCK, 3, 7, 0, 0])                      # clock source
    body += bytes([8, 0x24, 0x0B, SELECTOR, 1, CLOCK, 3, 0])               # clock selector
    body += bytes([17, 0x24, 2, 1, 0x01, 0x01, 0, SELECTOR, 2, 3, 0, 0, 0, 0, 0, 0, 0])   # IT 1: streaming
    body += bytes([18, 0x24, 6, PLAY_FU, 1, 0x0F, 0, 0, 0, 0x0C, 0, 0, 0, 0x0C, 0, 0, 0, 0])  # FU 2
    body += bytes([12, 0x24, 3, 3, 0x02, 0x04, 0, PLAY_FU, CLOCK, 0, 0, 0])  # OT 3: headset
    body += bytes([17, 0x24, 2, 4, 0x01, 0x02, 0, CLOCK, 1, 0, 0, 0, 0, 0, 0, 0, 0])  # IT 4: microphone
    body += bytes([14, 0x24, 6, MIC_FU, 4, 0x0F, 0, 0, 0, 0x0C, 0, 0, 0, 0])  # FU 5
    body += bytes([12, 0x24, 3, 6, 0x01, 0x01, 0, MIC_FU, CLOCK, 0, 0, 0])  # OT 6: streaming
    header = bytes([9, 0x24, 1, 0x00, 0x02, 8]) + struct.pack("<H", 9 + len(body)) + bytes([0])
    d += header + body
    # Playback: alternate 0 empty, 1 24-bit, 2 16-bit.
    d += bytes([9, 4, 1, 0, 0, 1, 2, 0x20, 0])
    for alt, sub, bits, mps in ((1, 3, 24, 300), (2, 2, 16, 200)):
        d += bytes([9, 4, 1, alt, 2, 1, 2, 0x20, 0])
        d += bytes([16, 0x24, 1, 1, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0])
        d += bytes([6, 0x24, 2, 1, sub, bits])
        d += struct.pack("<BBBBHB", 7, 5, PLAY_EP, 0x05, mps, 4)
        d += bytes([8, 0x25, 1, 0, 0, 0, 0, 0])
        d += struct.pack("<BBBBHB", 7, 5, FB_EP, 0x11, 4, 4)
    # Microphone: alternate 1, 24-bit mono.
    d += bytes([9, 4, 2, 0, 0, 1, 2, 0x20, 0])
    d += bytes([9, 4, 2, 1, 1, 1, 2, 0x20, 0])
    d += bytes([16, 0x24, 1, 6, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0])
    d += bytes([6, 0x24, 2, 1, 3, 24])
    d += struct.pack("<BBBBHB", 7, 5, MIC_EP, 0x05, 150, 4)
    d += bytes([8, 0x25, 1, 0, 0, 0, 0, 0])
    return struct.pack("<BBHBBBBB", 9, 2, 9 + len(d), 3, 1, 0, 0x80, 50) + d


def string_desc(i):
    if i == 0:
        return bytes([4, 3, 0x09, 0x04])
    s = STRINGS.get(i, "").encode("utf-16-le")
    return bytes([2 + len(s), 3]) + s


class Headset:
    def __init__(self, sock):
        self.sock = sock
        self.out = threading.Lock()
        self.ids64 = False
        self.alts = {1: 0, 2: 0}
        self.rate = 0
        self.next_id = 0
        self.fb_on = False
        self.mic_on = False
        self.play = []          # frames per packet
        self.left = []          # left samples of what played
        self.bad = 0

    def send(self, kind, ident, payload):
        with self.out:
            fmt = "<IIQ" if self.ids64 else "<III"
            self.sock.sendall(struct.pack(fmt, kind, len(payload), ident) + payload)

    def send_iso(self, ep, payload):
        with self.out:
            self.next_id += 1
            ident = self.next_id
        self.send(ISO, ident, struct.pack("<BBH", ep, ST_SUCCESS, len(payload)) + payload)

    def recv_exact(self, n):
        b = b""
        while len(b) < n:
            c = self.sock.recv(n - len(b))
            if not c:
                raise EOFError
            b += c
        return b

    def ep_info(self):
        types, interval, iface, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        eps = [(0x00, 0, 0, 0, 64), (0x80, 0, 0, 0, 64)]
        if self.alts[1]:
            eps += [(PLAY_EP, 1, 4, 1, 300 if self.alts[1] == 1 else 200), (FB_EP, 1, 4, 1, 4)]
        if self.alts[2]:
            eps += [(MIC_EP, 1, 4, 2, 150)]
        for ep, t, ivl, ifc, size in eps:
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], interval[i], iface[i], mps[i] = t, ivl, ifc, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))

    def announce(self):
        info = struct.pack("<I", 3)
        info += bytes([0, 1, 2] + [0] * 29) + bytes([1, 1, 1] + [0] * 29) + bytes([1, 2, 2] + [0] * 29)
        info += bytes([0x20, 0x20, 0x20] + [0] * 29)
        self.send(IFACE_INFO, 0, info)
        self.ep_info()
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 2, 0, 0, 0, VID, PID, 0x0100))
        log(f"device connected: {VID:04x}:{PID:04x}, UAC 2 headset at high speed")

    # Control ------------------------------------------------------------------

    def class_in(self, req, value, index, length):
        entity, sel, ch = index >> 8, value >> 8, value & 0xFF
        if entity == CLOCK and sel == 1:
            if req == 0x02:
                r = struct.pack("<H", 2) + struct.pack("<III", 44100, 44100, 0) + struct.pack("<III", 48000, 48000, 0)
                return r
            if req == 0x01:
                return struct.pack("<I", self.rate or 48000)
        if entity == CLOCK and sel == 2 and req == 0x01:
            return b"\x01"  # clock valid
        if entity == SELECTOR and req == 0x01:
            return b"\x01"
        if entity in (PLAY_FU, MIC_FU) and sel == 2 and req == 0x02:
            return struct.pack("<Hhhh", 1, -0x2000, 0x0600, 0x0100)
        if entity in (PLAY_FU, MIC_FU) and req == 0x01:
            return b"\x00\x00"[: 1 if sel == 1 else 2]
        return None

    def class_out(self, req, value, index, data):
        entity, sel, ch = index >> 8, value >> 8, value & 0xFF
        unit = {PLAY_FU: "playback", MIC_FU: "microphone"}.get(entity)
        if entity == CLOCK and sel == 1 and req == 0x01 and len(data) == 4:
            self.rate = struct.unpack("<I", data)[0]
            log(f"rate set to {self.rate} Hz" + ("" if self.rate in (44100, 48000) else ": WRONG"))
        elif unit and sel == 1 and req == 0x01:
            state = "muted" if data[:1] != bytes(1) else "unmuted"
            log(f"{unit} {state} (channel {ch})")
        elif unit and sel == 2 and req == 0x01 and len(data) == 2:
            v = struct.unpack("<h", data)[0]
            log(f"{unit} volume channel {ch}: {v / 256:g} dB" + ("" if v == 0 else ": WRONG, not 0 dB"))
        else:
            log(f"class request {req:#04x} value {value:#06x} index {index:#06x} not expected")

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        data = d[10:]
        reply, status = None, ST_SUCCESS
        if rtype & 0x80:
            if rtype == 0x80 and req == 6:
                kind, i = value >> 8, value & 0xFF
                reply = {1: device_desc(), 2: config_desc(), 3: string_desc(i)}.get(kind)
            elif rtype == 0x80 and req == 0:
                reply = b"\0\0"
            elif rtype == 0x80 and req == 8:
                reply = b"\x01"
            elif rtype == 0xA1:
                reply = self.class_in(req, value, index, length)
            if reply is None:
                status, reply = ST_STALL, b""
            reply = reply[:length]
            self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(reply)) + reply)
            return
        if rtype == 0x21:
            self.class_out(req, value, index, data)
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)))

    # Streams ------------------------------------------------------------------

    def played(self, data):
        sub = 3 if self.alts[1] == 1 else 2
        frame = sub * 2
        if len(data) % frame:
            self.bad += 1
            if self.bad < 4:
                log(f"a packet of {len(data)} bytes, not whole frames: WRONG")
            return
        n = len(data) // frame
        if n > 60:
            log(f"a packet of {n} frames, more than the endpoint takes: WRONG")
        self.play.append(n)
        for i in range(n):
            o = i * frame
            self.left.append(int.from_bytes(data[o + sub - 2:o + sub], "little", signed=True))

    def report_play(self):
        p = self.play
        if not p:
            return
        loud = [i for i, v in enumerate(self.left) if abs(v) > 300]
        hz = 0
        if loud:
            seg = self.left[loud[0]:loud[-1] + 1]
            ups = sum(1 for i in range(1, len(seg)) if seg[i - 1] < 0 <= seg[i])
            hz = round(ups * (self.rate or 48000) / max(len(seg), 1))
            log(f"tone at {hz} Hz for {round(len(seg) * 1000 / (self.rate or 48000))} ms")
        # The packets once the feedback is in (the first ones are filled
        # before it comes).
        steady = p[100:] if len(p) > 200 else p
        avg = sum(steady) / len(steady)
        ok = abs(avg - 48.1) < 0.04
        log(f"playback: {len(p)} packets, {avg:.2f} frames a packet" + (" (feedback followed)" if ok else ": WRONG, the feedback says 48.10"))
        self.play, self.left = [], []

    def feedback(self):
        """The rate the device plays at, ten packets every 10 ms."""
        v = struct.pack("<I", FEEDBACK)
        t = time.monotonic()
        while self.fb_on:
            for _ in range(10):
                self.send_iso(FB_EP, v)
            t += 0.01
            time.sleep(max(0.0, t - time.monotonic()))

    def microphone(self):
        """A 1000 Hz tone, 48 frames a millisecond, in real time."""
        i = 0
        t = time.monotonic()
        rate = self.rate or 48000
        sent = 0
        while self.mic_on:
            for _ in range(10):
                pkt = bytearray()
                for _ in range(rate // 1000):
                    v = round(8000 * 256 * math.sin(2 * math.pi * MIC_HZ * i / rate))
                    pkt += (v & 0xFFFFFF).to_bytes(3, "little")
                    i += 1
                self.send_iso(MIC_EP, bytes(pkt))
                sent += 1
            t += 0.01
            time.sleep(max(0.0, t - time.monotonic()))
        log(f"microphone stopped after {sent} packets")

    def run(self):
        version = b"uacemu 1.0".ljust(64, b"\0")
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
                iface, alt = d[0], d[1]
                if iface in self.alts and alt != self.alts[iface]:
                    what = {1: "playback", 2: "microphone"}[iface]
                    log(f"{what} alternate {alt}")
                    if iface == 1 and alt == 0:
                        self.report_play()
                    self.alts[iface] = alt
                self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, iface, alt]))
                self.ep_info()
            elif kind == GET_ALT:
                self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], self.alts.get(d[0], 0)]))
            elif kind == START_ISO:
                ep = d[0]
                self.send(ISO_STATUS, ident, bytes([ST_SUCCESS, ep]))
                if ep == FB_EP and not self.fb_on:
                    log("feedback stream started")
                    self.fb_on = True
                    threading.Thread(target=self.feedback, daemon=True).start()
                elif ep == MIC_EP and not self.mic_on:
                    log("microphone stream started" + ("" if self.alts[2] == 1 else ": WRONG, alternate 0"))
                    self.mic_on = True
                    threading.Thread(target=self.microphone, daemon=True).start()
                elif ep == PLAY_EP:
                    log("playback stream started" + ("" if self.alts[1] else ": WRONG, alternate 0"))
            elif kind == STOP_ISO:
                ep = d[0]
                self.send(ISO_STATUS, ident, bytes([ST_SUCCESS, ep]))
                if ep == FB_EP:
                    self.fb_on = False
                elif ep == MIC_EP:
                    self.mic_on = False
            elif kind == ISO:
                ep, _st, n = struct.unpack_from("<BBH", d)
                if ep == PLAY_EP:
                    self.played(d[4:4 + n])
            elif kind in (START_INT, STOP_INT):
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
    h = Headset(conn)
    try:
        h.run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        h.report_play()
        log("QEMU went away")
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
