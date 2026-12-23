#!/usr/bin/env python3
"""A USB webcam for QEMU, over usbredir: tests the uvc driver without one.

It is a UVC 1.10 camera (1d6b:0102 here, "Webcam Emu") at full speed: a
video control interface and a video streaming interface with one format,
YUY2 160 x 120, and an isochronous IN endpoint (alternate setting 1, 1023
bytes a frame). It answers probe and commit as a real camera does: the
format and picture size asked, the picture's size and the bytes per packet.
Once the host has switched to alternate 1 and starts the isochronous
stream, it sends pictures of four vertical stripes (red, green, blue,
white), each packet with its UVC payload header (FID flips from one
picture to the next, EOF on a picture's last packet).

QEMU keeps the isochronous packets in a buffer of about 120 and drops what
does not fit, so the pictures go two at a time, a few times a second.

With --mjpeg the one format is Motion JPEG instead (the same stripes,
as baseline JPEG pictures this script encodes itself), and with --bulk the
camera streams over a bulk endpoint on alternate setting 0 as a few
cameras do: it starts once the format is committed, sends one payload per
bulk transfer, and stops when the host clears the endpoint's halt.

With --ean13 DIGITS (twelve digits; the check digit is added) the
pictures are that EAN-13 barcode instead of the stripes, black bars on
white, a pixel a module: something for a scanner app to read.

Everything it sees and does is printed with a "uvcemu:" prefix; the test
looks for those lines.

Usage: scripts/uvcemu.py --socket PATH [--mjpeg] [--bulk] [--ean13 DIGITS]
"""
import argparse
import os
import socket
import struct
import sys
import threading
import time


def log(msg):
    print(f"uvcemu: {msg}", flush=True)


HELLO, CONNECT, DISCONNECT, RESET, IFACE_INFO, EP_INFO = 0, 1, 2, 3, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = 6, 7, 8, 9, 10, 11
START_ISO, STOP_ISO, ISO_STATUS = 12, 13, 14
START_INT, STOP_INT, INT_STATUS, CANCEL = 15, 16, 17, 21
CONTROL, BULK, ISO, INTERRUPT = 100, 101, 102, 103
CAP_CONNECT_DEVICE_VERSION, CAP_EP_INFO_MAX_PACKET_SIZE = 1, 4
CAP_64BITS_IDS, CAP_32BITS_BULK_LENGTH = 5, 6
ST_SUCCESS, ST_STALL = 0, 4

VID, PID = 0x1D6B, 0x0102
W, H = 160, 120
FRAME_BYTES = W * H * 2
INTERVAL = 400_000          # 100 ns units: 25 pictures a second
PACKET = 1023               # bytes an isochronous frame
EP = 0x81
BULK_EP = 0x82
BULK_PAYLOAD = 4096         # bytes a bulk transfer (dwMaxPayloadTransferSize)
ST_CANCELLED = 1
MJPEG = False
BULK_MODE = False
EAN13 = None
UNPLUG = 0

DEVICE_DESC = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xEF, 0x02, 0x01, 64, VID, PID, 0x0100, 1, 2, 0, 1)
STRINGS = {1: "justOS", 2: "Webcam Emu"}
GUID_YUY2 = bytes.fromhex("5955593200001000800000aa00389b71")


def config_desc():
    d = b""
    # Interface association: interfaces 0 and 1 are one video function.
    d += bytes([8, 0x0B, 0, 2, 0x0E, 0x03, 0x00, 2])
    # Interface 0: video control.
    d += struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 0, 0x0E, 0x01, 0x00, 2)
    camera = struct.pack("<BBBBHBBHHHB3s", 18, 0x24, 2, 1, 0x0201, 0, 0, 0, 0, 0, 3, b"\0\0\0")
    output = struct.pack("<BBBBHBBB", 9, 0x24, 3, 2, 0x0101, 0, 1, 0)
    vc_len = 13 + len(camera) + len(output)
    d += struct.pack("<BBBHHIBB", 13, 0x24, 1, 0x0110, vc_len, 48_000_000, 1, 1) + camera + output
    # Interface 1, alternate 0: video streaming, no bandwidth, the format.
    d += struct.pack("<BBBBBBBBB", 9, 4, 1, 0, 0, 0x0E, 0x02, 0x00, 0)
    if BULK_MODE:
        d = d[:-9] + struct.pack("<BBBBBBBBB", 9, 4, 1, 0, 1, 0x0E, 0x02, 0x00, 0)
    if MJPEG:
        fmt = struct.pack("<BBBBBBBBBBB", 11, 0x24, 6, 1, 1, 0, 1, 0, 0, 0, 0)
    else:
        fmt = struct.pack("<BBBBB", 27, 0x24, 4, 1, 1) + GUID_YUY2 + struct.pack("<BBBBBB", 16, 1, 0, 0, 0, 0)
    frame = struct.pack("<BBBBBHHIIIIBI", 30, 0x24, 7 if MJPEG else 5, 1, 0, W, H, FRAME_BYTES * 8 * 25, FRAME_BYTES * 8 * 25, FRAME_BYTES, INTERVAL, 1, INTERVAL)
    vs_len = 14 + len(fmt) + len(frame)
    d += struct.pack("<BBBBHBBBBBBBB", 14, 0x24, 1, 1, vs_len, BULK_EP if BULK_MODE else EP, 0, 2, 0, 0, 0, 1, 0) + fmt + frame
    if BULK_MODE:
        # The bulk endpoint, on alternate 0 itself.
        d += struct.pack("<BBBBHB", 7, 5, BULK_EP, 0x02, 64, 0)
    else:
        # Interface 1, alternate 1: the isochronous endpoint.
        d += struct.pack("<BBBBBBBBB", 9, 4, 1, 1, 1, 0x0E, 0x02, 0x00, 0)
        d += struct.pack("<BBBBHB", 7, 5, EP, 0x05, PACKET, 1)
    total = 9 + len(d)
    return struct.pack("<BBHBBBBB", 9, 2, total, 2, 1, 0, 0x80, 250) + d


def string_desc(i):
    if i == 0:
        return bytes([4, 3, 0x09, 0x04])
    s = STRINGS.get(i, "").encode("utf-16-le")
    return bytes([2 + len(s), 3]) + s


# Four vertical stripes, in BT.601 studio range: red, green, blue, white.
STRIPES = [(81, 90, 240), (145, 54, 34), (41, 240, 110), (235, 128, 128)]


# EAN-13: the codes of digits in sets L and G (R is L inverted), and which
# set each of the first six code digits takes, by the leading digit.
EAN_L = ["0001101", "0011001", "0010011", "0111101", "0100011",
         "0110001", "0101111", "0111011", "0110111", "0001011"]
EAN_PARITY = ["LLLLLL", "LLGLGG", "LLGGLG", "LLGGGL", "LGLLGG",
              "LGGLLG", "LGGGLG", "LGLGLG", "LGLGGL", "LGGLGL"]


def ean13_modules(digits):
    """The 95 modules (\"1\" black) of the EAN-13 code of twelve digits,
    with the check digit added."""
    d = [int(c) for c in digits]
    check = (10 - sum(v * (3 if i % 2 else 1) for i, v in enumerate(d)) % 10) % 10
    d.append(check)
    inv = lambda s: "".join("1" if c == "0" else "0" for c in s)
    out = "101"
    for i, v in enumerate(d[1:7]):
        code = EAN_L[v]
        out += code if EAN_PARITY[d[0]][i] == "L" else inv(code)[::-1]
    out += "01010"
    for v in d[7:]:
        out += inv(EAN_L[v])
    return out + "101"


def picture():
    if MJPEG:
        return jpeg()
    if EAN13:
        bars = ean13_modules(EAN13)
        left = (W - len(bars)) // 2
        row = bytes(16 if 0 <= x - left < len(bars) and bars[x - left] == "1" else 235 for x in range(W))
        out = b""
        for x in range(0, W, 2):
            out += bytes([row[x], 128, row[x + 1], 128])
        return out * H
    row = b""
    for x in range(0, W, 2):
        y, u, v = STRIPES[x * 4 // W]
        row += bytes([y, u, y, v])
    return row * H


# Baseline JPEG of the four stripes. Each stripe is 40 pixels wide, five
# 8 x 8 blocks: every block is one colour, so only its DC coefficient is
# not zero and the encoder needs no DCT. 4:4:4, quantisation 1, the
# standard DC Huffman table, and an AC table with only end-of-block.
DC_BITS = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]
DC_VALS = list(range(12))
AC_BITS = [1] + [0] * 15
AC_VALS = [0x00]


def huff_codes(bits, vals):
    codes, code, k = {}, 0, 0
    for length in range(1, 17):
        for _ in range(bits[length - 1]):
            codes[vals[k]] = (code, length)
            code += 1
            k += 1
        code <<= 1
    return codes


def jpeg():
    rgb = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)]
    ycc = []
    for r, g, b in rgb:
        y = 0.299 * r + 0.587 * g + 0.114 * b
        cb = 128 - 0.168736 * r - 0.331264 * g + 0.5 * b
        cr = 128 + 0.5 * r - 0.418688 * g - 0.081312 * b
        ycc.append([round(8 * (c - 128)) for c in (y, cb, cr)])
    dc, ac = huff_codes(DC_BITS, DC_VALS), huff_codes(AC_BITS, AC_VALS)
    out, acc, nbits = bytearray(), 0, 0

    def put(v, n):
        nonlocal acc, nbits
        acc = (acc << n) | (v & ((1 << n) - 1))
        nbits += n
        while nbits >= 8:
            byte = (acc >> (nbits - 8)) & 0xFF
            out.append(byte)
            if byte == 0xFF:
                out.append(0)
            nbits -= 8

    pred = [0, 0, 0]
    for _by in range(H // 8):
        for bx in range(W // 8):
            colour = ycc[bx * 8 * 4 // W]
            for c in range(3):
                diff = colour[c] - pred[c]
                pred[c] = colour[c]
                size = abs(diff).bit_length()
                code, n = dc[size]
                put(code, n)
                if size:
                    put(diff if diff > 0 else diff + (1 << size) - 1, size)
                code, n = ac[0]
                put(code, n)
    if nbits:
        put(0x7F, 8 - nbits)

    def seg(marker, body):
        return struct.pack(">BBH", 0xFF, marker, len(body) + 2) + body

    head = b"\xff\xd8"
    head += seg(0xE0, b"JFIF\0" + bytes([1, 1, 0, 0, 1, 0, 1, 0, 0]))
    head += seg(0xDB, bytes([0]) + bytes([1] * 64))
    head += seg(0xC0, struct.pack(">BHHB", 8, H, W, 3) + bytes([1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]))
    head += seg(0xC4, bytes([0x00] + DC_BITS + DC_VALS))
    head += seg(0xC4, bytes([0x10] + AC_BITS + AC_VALS))
    head += seg(0xDA, bytes([3, 1, 0x00, 2, 0x00, 3, 0x00, 0, 63, 0]))
    return head + bytes(out) + b"\xff\xd9"


class Cam:
    def __init__(self, sock):
        self.sock = sock
        self.out = threading.Lock()
        self.ids64 = False
        self.alt = 0
        self.streaming = False
        self.committed = None
        self.streams = 0
        self.pictures = 0
        self.next_id = 1
        self.fid = 0
        self.pic = picture()
        # Bulk IN transfers waiting for a payload: (id, length).
        self.bulk_wait = []
        self.bulk_cv = threading.Condition()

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
        info = struct.pack("<I", 2)
        info += bytes([0, 1] + [0] * 30) + bytes([0x0E, 0x0E] + [0] * 30)
        info += bytes([1, 2] + [0] * 30) + bytes([0, 0] + [0] * 30)
        self.send(IFACE_INFO, 0, info)
        self.ep_info()
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 1, 0xEF, 0x02, 0x01, VID, PID, 0x0100))
        log(f"device connected: {VID:04x}:{PID:04x} full speed")

    def ep_info(self):
        types, interval, iface, mps = [255] * 32, [0] * 32, [0] * 32, [0] * 32
        data_ep = (BULK_EP, 2, 0, 1, 64) if BULK_MODE else (EP, 1, 1, 1, PACKET)
        for ep, t, ivl, ifc, size in ((0x00, 0, 0, 0, 64), (0x80, 0, 0, 0, 64), data_ep):
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], interval[i], iface[i], mps[i] = t, ivl, ifc, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))

    def probe_answer(self):
        b = bytearray(34)
        b[2], b[3] = 1, 1
        struct.pack_into("<I", b, 4, INTERVAL)
        struct.pack_into("<I", b, 18, FRAME_BYTES)
        struct.pack_into("<I", b, 22, BULK_PAYLOAD if BULK_MODE else PACKET)
        struct.pack_into("<I", b, 26, 48_000_000)
        return bytes(b)

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        data = d[10:]
        reply, status = None, ST_SUCCESS
        if rtype & 0x80:
            if rtype == 0x80 and req == 6:
                kind, i = value >> 8, value & 0xFF
                reply = {1: DEVICE_DESC, 2: config_desc(), 3: string_desc(i)}.get(kind)
            elif rtype == 0x80 and req == 0:
                reply = b"\0\0"
            elif rtype == 0x80 and req == 8:
                reply = b"\x01"
            elif rtype == 0xA1 and index & 0xFF == 1 and value >> 8 in (1, 2):
                if req == 0x81:
                    log(f"{'probe' if value >> 8 == 1 else 'commit'} read")
                    reply = self.probe_answer()
                elif req in (0x82, 0x83, 0x84, 0x87):  # min, max, res, def
                    reply = self.probe_answer()
            if reply is None:
                status, reply = ST_STALL, b""
            reply = reply[:length]
            self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(reply)) + reply)
            return
        if rtype == 0x21 and req == 0x01 and index & 0xFF == 1 and value >> 8 in (1, 2):
            fmt, frame, ivl = data[2], data[3], struct.unpack_from("<I", data, 4)[0] if len(data) >= 8 else 0
            what = "probe" if value >> 8 == 1 else "commit"
            ok = fmt == 1 and frame == 1
            log(f"{what}: format {fmt}, frame {frame}, interval {ivl} ({'right' if ok else 'WRONG'})")
            if value >> 8 == 2:
                self.committed = ok
                if BULK_MODE and not self.streaming:
                    log("bulk stream started")
                    self.streaming = True
                    threading.Thread(target=self.stream_bulk, daemon=True).start()
        elif rtype == 0x02 and req == 0x01 and index == BULK_EP:
            if self.streaming:
                log(f"bulk stream stopped (clear halt) after {self.pictures} pictures")
            self.streaming = False
        elif rtype != 0x00:
            log(f"control {rtype:#04x}/{req:#04x} value {value:#06x} index {index:#06x}")
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)))

    def stream(self):
        """Pictures, two at a time, while the host takes them."""
        sent = 0
        while self.streaming:
            for _ in range(2):
                pic = self.pic
                n = PACKET - 2
                for at in range(0, len(pic), n):
                    last = at + n >= len(pic)
                    hdr = bytes([2, 0x80 | self.fid | (0x02 if last else 0)])
                    payload = hdr + pic[at:at + n]
                    self.send(ISO, self.next_id, struct.pack("<BBH", EP, ST_SUCCESS, len(payload)) + payload)
                    self.next_id += 1
                self.fid ^= 1
                sent += 1
                self.pictures = sent
                if sent in (1, 10, 50):
                    log(f"{sent} pictures sent")
            time.sleep(0.4)

    def stream_bulk(self):
        """One payload a bulk transfer, a picture every 0.2 s."""
        sent = 0
        n = BULK_PAYLOAD - 2
        while self.streaming:
            pic = self.pic
            for at in range(0, len(pic), n):
                last = at + n >= len(pic)
                payload = bytes([2, 0x80 | self.fid | (0x02 if last else 0)]) + pic[at:at + n]
                with self.bulk_cv:
                    while self.streaming and not self.bulk_wait:
                        self.bulk_cv.wait(0.5)
                    if not self.streaming:
                        return
                    ident, length = self.bulk_wait.pop(0)
                payload = payload[:length]
                self.send(BULK, ident, struct.pack("<BBHIH", BULK_EP, ST_SUCCESS, len(payload) & 0xFFFF, 0, len(payload) >> 16) + payload)
            self.fid ^= 1
            sent += 1
            self.pictures = sent
            if sent in (1, 10, 50):
                log(f"{sent} pictures sent ({len(pic)} bytes each)")
            time.sleep(0.2)

    def run(self):
        version = b"uvcemu 1.0".ljust(64, b"\0")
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
        elif kind == RESET:
            log("usb reset")
        elif kind == SET_CONFIG:
            self.send(CONFIG_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
        elif kind == GET_CONFIG:
            self.send(CONFIG_STATUS, ident, bytes([ST_SUCCESS, 1]))
        elif kind == SET_ALT:
            iface, alt = d[0], d[1]
            if iface == 1 and alt != self.alt:
                log(f"alternate {alt}" + (" (the isochronous endpoint)" if alt else " (no bandwidth)"))
                self.alt = alt
            self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, iface, alt]))
            self.ep_info()
        elif kind == GET_ALT:
            self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], self.alt if d[0] == 1 else 0]))
        elif kind == START_ISO:
            log(f"isochronous stream started ({d[1]} packets a transfer, {d[2]} transfers)" + ("" if self.alt == 1 else ": WRONG, alternate 0"))
            if not self.streaming:
                self.streaming = True
                self.streams += 1
                if self.streams == UNPLUG:
                    threading.Timer(3, unplug).start()
                threading.Thread(target=self.stream, daemon=True).start()
        elif kind == STOP_ISO:
            if self.streaming:
                log(f"isochronous stream stopped after {self.pictures} pictures")
            self.streaming = False
        elif kind in (START_INT, STOP_INT):
            self.send(INT_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
        elif kind == CONTROL:
            self.control(ident, d)
        elif kind == BULK:
            ep, _st, length, _stream, high = struct.unpack_from("<BBHIH", d)
            if ep & 0x80:
                with self.bulk_cv:
                    self.bulk_wait.append((ident, length | high << 16))
                    self.bulk_cv.notify()
            else:
                self.send(BULK, ident, struct.pack("<BBHIH", ep, ST_STALL, 0, 0, 0))
        elif kind == CANCEL:
            with self.bulk_cv:
                for w in self.bulk_wait:
                    if w[0] == ident:
                        self.bulk_wait.remove(w)
                        self.send(BULK, ident, struct.pack("<BBHIH", BULK_EP, ST_CANCELLED, 0, 0, 0))
                        break


def unplug():
    log("unplugged")
    sys.stdout.flush()
    os._exit(0)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--socket", required=True)
    ap.add_argument("--mjpeg", action="store_true", help="Motion JPEG instead of YUY2")
    ap.add_argument("--bulk", action="store_true", help="stream over a bulk endpoint")
    ap.add_argument("--ean13", metavar="DIGITS", help="an EAN-13 barcode (twelve digits) instead of the stripes")
    ap.add_argument("--unplug", type=int, default=0, metavar="N", help="pull the camera out 3 s into its Nth isochronous stream")
    a = ap.parse_args()
    global MJPEG, BULK_MODE, EAN13, UNPLUG
    UNPLUG = a.unplug
    MJPEG, BULK_MODE, EAN13 = a.mjpeg, a.bulk, a.ean13
    if EAN13 and (MJPEG or len(EAN13) != 12 or not EAN13.isdigit()):
        ap.error("--ean13 takes twelve digits, and YUY2 pictures")
    if os.path.exists(a.socket):
        os.remove(a.socket)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(a.socket)
    srv.listen(1)
    log(f"waiting for QEMU on {a.socket}")
    conn, _ = srv.accept()
    try:
        Cam(conn).run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        log("QEMU went away")
    sys.stdout.flush()
    os._exit(0)


if __name__ == "__main__":
    main()
