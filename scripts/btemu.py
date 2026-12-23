#!/usr/bin/env python3
"""An emulated USB Bluetooth controller for QEMU, so that justOS's
Bluetooth can be tested without Bluetooth hardware (QEMU has none, and no
host device is passed through).

It speaks the usbredir protocol (the one of usbredirhost) on a Unix socket;
QEMU attaches it with

    -chardev socket,id=bt,path=SOCKET -device usb-redir,chardev=bt,bus=u.0

and the guest sees a Realtek RTL8852BU (13d3:3571, the Bluetooth half of
an RTL8852BE combo card) at full speed: HCI commands on endpoint 0, events
on interrupt IN 0x81, ACL data on bulk 0x02/0x82, an isochronous interface
1 nobody uses. Like the real chip it starts on its ROM code: it answers
the Realtek vendor commands (ROM version 0xFC6D, security key 0xFC61,
download 0xFC20) and checks that the patch it receives is the one btrtl's
rules take from the firmware file (given with --firmware).

Three devices are near it:
- "Tastiera Emu", a BR/EDR keyboard (KeyboardOnly): Secure Simple Pairing
  with passkey entry (the controller asks the host to show the passkey,
  the keyboard "types" it), SDP with its HID descriptor (in two answers,
  with a continuation state), the HID control and interrupt channels.
  Once paired it types --text and Enter.
- "Mouse Emu", an LE mouse (no input, no output; random static address):
  SMP Secure Connections, Just Works, done here with the real
  cryptography (P-256, AES-CMAC f4/f5/f6); LE encryption only with the
  key both sides derived; a GATT server with the HID service (the report
  map takes a Read Blob). Once subscribed it moves 10 times by (10, 5)
  and keeps the left button down.
- "Cuffie Emu", BR/EDR headphones (no input, no output): Secure Simple
  Pairing, Just Works; an SDP record for its A2DP sink; an AVDTP sink
  (stream end point 1, SBC, and a second one in use) that accepts what a
  source asks (DISCOVER, GET_CAPABILITIES, SET_CONFIGURATION, OPEN, START,
  SUSPEND, CLOSE) and checks each media packet: RTP, then SBC frames whose
  header, length and CRC it checks with its own code. Once paired it also
  reads the host's SDP record (the A2DP source), a little at a time.

With --intel FILE it is instead an Intel AX210 (8087:0032) that starts in
its bootloader, as the real one: it answers the TLV version command
(0xFC05), takes the firmware with secure send (0xFC09) on the bulk
endpoint, answers on the bulk endpoint too, checks that the headers and
the command buffer it got are the ones of FILE (RSA headers, then
everything after the ECDSA header), reports the result with vendor event
0x06, boots on Intel Reset (0xFC01) with the file's boot address and says
so with vendor event 0x02. With ibt-19-0-4.sfi it is an AX201 (8087:0026)
and with ibt-20-1-3.sfi an AX200 (8087:0029): the old version answer, Read
Boot Params (0xFC0D), and no ECDSA header in the file. --intel-refuse makes
the first download fail; a hard reset then plugs the device in again. The
rest is the same controller.

With --mediatek FILE it is a MediaTek MT7922 (0489:e0d8): it tells its
chip id through the vendor register request (0x63), takes the firmware
with WMT commands (0xFC6F) and answers them with event 0xE4 only on the
control endpoint, when the host polls it (vendor request 1), as the real
one. It checks every section's first command and data against FILE, and
turns Bluetooth on with the WMT function control.

With --qca DIR it is a Qualcomm Atheros QCA6174 (0cf3:e300, ROME 3.2)
without its patch: it tells its version and status through vendor
requests 0x09 and 0x05, takes DIR/rampatch_usb_00000302.bin and then
DIR/nvm_usb_00000302.bin as a header in vendor request 0x01 and the rest
on bulk endpoint 0x02, checks both against the files, and refuses HCI
commands until both are in.

Everything it sees and does is printed with a "btemu:" prefix; the test
looks for those lines.

Usage: scripts/btemu.py --socket PATH --firmware DIR [--text TEXT] [--intel FILE | --mediatek FILE | --qca DIR]
"""
import argparse
import hashlib
import math
import os
import socket
import struct
import sys
import threading
import time

from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.ciphers import algorithms
from cryptography.hazmat.primitives.cmac import CMAC


def log(msg):
    print(f"btemu: {msg}", flush=True)


# ---------------------------------------------------------------------------
# Bluetooth cryptography, written from the spec's definitions (values most
# significant byte first), independently of the kernel's code.

def cmac(key, msg):
    c = CMAC(algorithms.AES(key))
    c.update(msg)
    return c.finalize()


def f4(u, v, x, z):
    return cmac(x, u + v + bytes([z]))


def f5(w, n1, n2, a1, a2):
    salt = bytes.fromhex("6C888391AAF5A53860370BDB5A6083BE")
    t = cmac(salt, w)
    def part(counter):
        return cmac(t, bytes([counter]) + b"btle" + n1 + n2 + a1 + a2 + b"\x01\x00")
    return part(0), part(1)


def f6(w, n1, n2, r, io_cap, a1, a2):
    return cmac(w, n1 + n2 + r + io_cap + a1 + a2)


def rev(b):
    return bytes(reversed(b))


# ---------------------------------------------------------------------------
# Realtek firmware: what btrtl sends for a ROM version.

def rtl_patch(fw, rom, key_id=0):
    """The patch from an RTBTCore (v2) file for ROM `rom`."""
    assert fw[:8] == b"RTBTCore", "only the v2 format is emulated"
    end = len(fw) - 7
    n = struct.unpack_from("<I", fw, 16)[0]
    p = 20
    pieces = []
    for _ in range(n):
        if p + 8 > end:
            break
        op, ln = struct.unpack_from("<II", fw, p)
        p += 8
        if p + ln > end:
            break
        sec = fw[p:p + ln]
        p += ln
        if op not in (1, 2, 3) or (op == 3 and key_id == 0):
            continue
        num = struct.unpack_from("<H", sec, 0)[0]
        q = 4
        for _ in range(num):
            if q + 8 > len(sec):
                break
            eco, prio, key, _r, sl = struct.unpack_from("<BBBBI", sec, q)
            q += 8
            data = sec[q:q + sl]
            q += sl
            if eco != rom + 1 or (op == 3 and key != key_id):
                continue
            i = next((k for k, (pr, _) in enumerate(pieces) if pr >= prio), len(pieces))
            pieces.insert(i, (prio, data))
    return b"".join(d for _, d in pieces)


# ---------------------------------------------------------------------------
# usbredir

HELLO, CONNECT, DISCONNECT, RESET, IFACE_INFO, EP_INFO = 0, 1, 2, 3, 4, 5
SET_CONFIG, GET_CONFIG, CONFIG_STATUS, SET_ALT, GET_ALT, ALT_STATUS = 6, 7, 8, 9, 10, 11
START_ISO, STOP_ISO, ISO_STATUS = 12, 13, 14
START_INT, STOP_INT, INT_STATUS, CANCEL = 15, 16, 17, 21
CONTROL, BULK, ISO, INTERRUPT = 100, 101, 102, 103
CAP_CONNECT_DEVICE_VERSION, CAP_EP_INFO_MAX_PACKET_SIZE = 1, 4
# QEMU's xHCI wants these two as well: 64-bit packet ids (the header grows
# to 16 bytes once both sides said so) and 32-bit bulk lengths.
CAP_64BITS_IDS, CAP_32BITS_BULK_LENGTH = 5, 6
ST_SUCCESS, ST_CANCELLED, ST_STALL = 0, 1, 4

VID, PID = 0x13D3, 0x3571
DEVICE_DESC = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xE0, 0x01, 0x01, 64, VID, PID, 0x0000, 1, 2, 3, 1)


ISO_ALTS = ((0, 0), (1, 9), (2, 17))


def config_desc():
    ifaces = b""
    # Interface 0: HCI commands, events, ACL.
    ifaces += struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 3, 0xE0, 0x01, 0x01, 0)
    ifaces += struct.pack("<BBBBHB", 7, 5, 0x81, 3, 16, 1)
    ifaces += struct.pack("<BBBBHB", 7, 5, 0x02, 2, 64, 0)
    ifaces += struct.pack("<BBBBHB", 7, 5, 0x82, 2, 64, 0)
    # Interface 1: SCO audio, isochronous (alternates 0 to 2: one 8 kHz
    # 16-bit link wants 2, 17 bytes a millisecond).
    for alt, size in ISO_ALTS:
        ifaces += struct.pack("<BBBBBBBBB", 9, 4, 1, alt, 2, 0xE0, 0x01, 0x01, 0)
        ifaces += struct.pack("<BBBBHB", 7, 5, 0x03, 1, size, 1)
        ifaces += struct.pack("<BBBBHB", 7, 5, 0x83, 1, size, 1)
    total = 9 + len(ifaces)
    return struct.pack("<BBHBBBBB", 9, 2, total, 2, 1, 0, 0xE0, 250) + ifaces


STRINGS = {1: "Realtek", 2: "Bluetooth Radio", 3: "00e04c885201"}


def string_desc(i):
    if i == 0:
        return bytes([4, 3, 0x09, 0x04])
    s = STRINGS.get(i, "").encode("utf-16-le")
    return bytes([2 + len(s), 3]) + s


class Redir:
    """The device side of a usbredir connection."""

    def __init__(self, sock, ctrl):
        self.sock = sock
        self.ctrl = ctrl
        self.out = threading.Lock()
        self.int_on = False
        self.int_queue = []
        self.bulk_in = []      # pending IN requests: (id, length)
        self.last_in = None    # the last IN answer: (id, data)
        self.acl_in = []       # pieces of ACL data for them
        self.lock = threading.RLock()
        self.next_id = 1
        self.ids64 = False
        self.iso_alt = 0
        self.iso_in = False
        self.iso_out = b""
        ctrl.redir = self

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

    def start(self):
        version = b"btemu 1.0".ljust(64, b"\0")
        caps = (1 << CAP_CONNECT_DEVICE_VERSION) | (1 << CAP_EP_INFO_MAX_PACKET_SIZE) | (1 << CAP_64BITS_IDS) | (1 << CAP_32BITS_BULK_LENGTH)
        self.send(HELLO, 0, version + struct.pack("<I", caps))

    def announce(self):
        info = struct.pack("<I", 2)
        info += bytes([0, 1] + [0] * 30) + bytes([0xE0, 0xE0] + [0] * 30)
        info += bytes([1, 1] + [0] * 30) + bytes([1, 1] + [0] * 30)
        self.send(IFACE_INFO, 0, info)
        self.ep_info()
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 1, 0xE0, 0x01, 0x01, VID, PID, 0x0000))
        log(f"device connected: {VID:04x}:{PID:04x} full speed")

    def replug(self):
        self.send(DISCONNECT, 0, b"")
        self.int_on, self.int_queue, self.bulk_in, self.acl_in = False, [], [], []

        def back():
            with self.lock:
                self.announce()
        threading.Timer(1.0, back).start()

    def ep_info(self):
        iso = dict(ISO_ALTS)[self.iso_alt]
        types = [255] * 32
        interval = [0] * 32
        iface = [0] * 32
        mps = [0] * 32
        for ep, t, ivl, ifc, size in ((0x00, 0, 0, 0, 64), (0x80, 0, 0, 0, 64), (0x81, 3, 1, 0, 16), (0x02, 2, 0, 0, 64),
                                      (0x82, 2, 0, 0, 64), (0x03, 1, 1, 1, iso), (0x83, 1, 1, 1, iso)):
            i = ((ep & 0x80) >> 3) | (ep & 0x0F)
            types[i], interval[i], iface[i], mps[i] = t, ivl, ifc, size
        self.send(EP_INFO, 0, bytes(types) + bytes(interval) + bytes(iface) + struct.pack("<32H", *mps))

    def iso_stream(self):
        """The headset's microphone, a 1000 Hz tone: one 48-byte SCO packet
        (24 samples, 3 ms) as three 17-byte packets, one a millisecond."""
        i = 0
        t = time.monotonic()
        sent = 0
        while self.iso_in:
            pcm = b"".join(struct.pack("<h", round(8000 * math.sin(2 * math.pi * 1000 * (i + k) / 8000))) for k in range(24))
            i += 24
            pkt = struct.pack("<HB", SCO_HANDLE, len(pcm)) + pcm
            for k in range(3):
                with self.out:
                    self.next_id += 1
                    ident = self.next_id
                self.send(ISO, ident, struct.pack("<BBH", 0x83, ST_SUCCESS, 17) + pkt[17 * k:17 * k + 17])
            sent += 1
            t += 0.003
            time.sleep(max(0.0, t - time.monotonic()))
        log(f"headset: microphone stream stopped after {sent} SCO packets")

    def iso_received(self, data):
        self.iso_out += data
        while len(self.iso_out) >= 3 and len(self.iso_out) >= 3 + self.iso_out[2]:
            n = 3 + self.iso_out[2]
            pkt, self.iso_out = self.iso_out[:n], self.iso_out[n:]
            handle = struct.unpack_from("<H", pkt)[0] & 0x0FFF
            if handle != SCO_HANDLE:
                log(f"headset: SCO data for handle {handle:#x}: WRONG")
                self.iso_out = b""
                return
            self.ctrl.hs.sco_packets += 1

    # From the controller --------------------------------------------------

    def event(self, ev):
        with self.lock:
            for i in range(0, len(ev), 16):
                self.int_queue.append(ev[i:i + 16])
            self.flush()

    def bulk_event(self, ev):
        """An event on the bulk endpoint, as an Intel bootloader sends it."""
        self.acl(ev)

    def acl(self, data):
        with self.lock:
            for i in range(0, len(data), 64):
                self.acl_in.append(data[i:i + 64])
            self.flush()

    def flush(self):
        if self.int_on:
            for piece in self.int_queue:
                self.send(INTERRUPT, self.next_id, struct.pack("<BBH", 0x81, 0, len(piece)) + piece)
                self.next_id += 1
            self.int_queue = []
        while self.bulk_in and self.acl_in:
            ident, length = self.bulk_in.pop(0)
            piece = self.acl_in.pop(0)
            if len(piece) > length:
                self.acl_in.insert(0, piece[length:])
                piece = piece[:length]
            self.last_in = (ident, piece)
            self.send(BULK, ident, struct.pack("<BBHIH", 0x82, 0, len(piece), 0, 0) + piece)

    # From QEMU ------------------------------------------------------------

    def run(self):
        self.start()
        while True:
            if self.ids64:
                kind, length, ident = struct.unpack("<IIQ", self.recv_exact(16))
            else:
                kind, length, ident = struct.unpack("<III", self.recv_exact(12))
            data = self.recv_exact(length) if length else b""
            with self.lock:
                self.packet(kind, ident, data)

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
            if d[0] == 1 and d[1] != self.iso_alt:
                log(f"voice alternate {d[1]}")
                self.iso_alt = d[1]
                self.iso_out = b""
            self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], d[1]]))
            self.ep_info()
        elif kind == GET_ALT:
            self.send(ALT_STATUS, ident, bytes([ST_SUCCESS, d[0], self.iso_alt if d[0] == 1 else 0]))
        elif kind == START_ISO:
            self.send(ISO_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
            if d[0] == 0x83 and not self.iso_in:
                log("headset: microphone stream started" + ("" if self.iso_alt == 2 else f": WRONG, alternate {self.iso_alt}"))
                self.iso_in = True
                threading.Thread(target=self.iso_stream, daemon=True).start()
        elif kind == STOP_ISO:
            self.send(ISO_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
            if d[0] == 0x83:
                self.iso_in = False
        elif kind == ISO:
            ep, _st, n = struct.unpack_from("<BBH", d)
            if ep == 0x03:
                self.iso_received(d[4:4 + n])
        elif kind == START_INT:
            self.int_on = True
            self.send(INT_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
            self.flush()
        elif kind == STOP_INT:
            self.int_on = False
            self.send(INT_STATUS, ident, bytes([ST_SUCCESS, d[0]]))
        elif kind == CANCEL:
            for i, (pid, _) in enumerate(self.bulk_in):
                if pid == ident:
                    del self.bulk_in[i]
                    self.send(BULK, ident, struct.pack("<BBHIH", 0x82, ST_CANCELLED, 0, 0, 0))
                    break
            else:
                # Answered already, and the two crossed: QEMU cancels only
                # what it has no answer to, and drops one that comes late.
                # On a real bus the packet would still be in the device.
                if self.last_in and self.last_in[0] == ident:
                    self.acl_in.insert(0, self.last_in[1])
                    self.last_in = None
                    self.flush()
        elif kind == CONTROL:
            self.control(ident, d)
        elif kind == BULK:
            ep, _st, length, _stream, high = struct.unpack_from("<BBHIH", d)
            length |= high << 16
            if ep & 0x80:
                self.bulk_in.append((ident, length))
                self.flush()
            else:
                payload = d[10:]
                self.send(BULK, ident, struct.pack("<BBHIH", ep, ST_SUCCESS, len(payload), 0, 0))
                if self.ctrl.qca is not None and self.ctrl.qca["file"] is not None:
                    self.ctrl.qca_body(payload)
                elif self.ctrl.intel is not None and self.ctrl.intel["boot"] and payload[:2] == b"\x09\xfc":
                    self.ctrl.host_command(payload)
                else:
                    self.ctrl.host_acl(payload)

    def control(self, ident, d):
        ep, req, rtype, _st, value, index, length = struct.unpack_from("<BBBBHHH", d)
        data = d[10:]
        reply = None
        status = ST_SUCCESS
        if rtype & 0x80:
            if rtype == 0x80 and req == 6:
                kind, i = value >> 8, value & 0xFF
                reply = {1: DEVICE_DESC, 2: config_desc(), 3: string_desc(i)}.get(kind)
            elif rtype == 0x80 and req == 0:
                reply = b"\0\0"
            elif rtype == 0x80 and req == 8:
                reply = b"\x01"
            elif rtype == 0x81 and req == 10:
                reply = b"\x00"
            elif rtype == 0xC0 and self.ctrl.mtk is not None:
                reply = self.ctrl.mtk_control_in(req, value, index)
            elif rtype == 0xC0 and self.ctrl.qca is not None:
                reply = self.ctrl.qca_control_in(req)
            if reply is None:
                status, reply = ST_STALL, b""
            reply = reply[:length]
            self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(reply)) + reply)
            return
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, req, rtype, status, value, index, len(data)))
        if rtype == 0x40 and req == 1 and self.ctrl.qca is not None:
            self.ctrl.qca_header(data)
        if rtype == 0x5E and req == 2 and self.ctrl.mtk is not None:
            reg = value << 16 | index
            log(f"MediaTek: USB register {reg:#010x} = {struct.unpack_from('<I', data)[0]:#010x}")
        if rtype == 0x20 and req == 0 and len(data) >= 3:
            self.ctrl.host_command(data)


# ---------------------------------------------------------------------------
# The controller and the two devices

def addr(text):
    """An address as HCI carries it (least significant byte first)."""
    return bytes(reversed(bytes.fromhex(text.replace(":", ""))))


OWN = addr("00:E0:4C:88:52:01")
KBD = addr("0A:1B:2C:3D:4E:01")
MOUSE = addr("C0:FF:EE:00:00:02")
KBD_HANDLE, MOUSE_HANDLE = 0x0001, 0x0040
HS = addr("0A:1B:2C:3D:4E:02")
HS_HANDLE = 0x0002
SCO_HANDLE = 0x0006
# The MTU the headphones take on their channels: media packets must fit.
HS_MTU = 895
LE_ACL = 27

KBD_MAP = bytes.fromhex(
    "05010906a101850105071ae0002ae700150025017501950881029501750881019506750815002565"
    "0507190029658100c0")
MOUSE_MAP = bytes.fromhex(
    "05010902a10185020901a1000509190129031500250195037501810295017505810105010930"
    "093109381581257f750895038106c0c0")

# HID usages (US layout) for what the keyboard types.
US = {c: (0x04 + i, False) for i, c in enumerate("abcdefghijklmnopqrstuvwxyz")}
US.update({c: (0x1E + i, False) for i, c in enumerate("1234567890")})
US.update({" ": (0x2C, False), ".": (0x37, False), "/": (0x38, False), ":": (0x33, True), "-": (0x2D, False), "\n": (0x28, False)})


# ---------------------------------------------------------------------------
# SBC, from A2DP 1.3 appendix B (independently of the kernel's justsbc)

SBC_RATES = [16000, 32000, 44100, 48000]
SBC_MODES = ["mono", "dual channel", "stereo", "joint stereo"]


def sbc_crc8(data, nbits):
    """The frame's CRC: x^8 + x^4 + x^3 + x^2 + 1, starting from 0x0F."""
    crc = 0x0F
    for i in range(nbits):
        bit = (data[i // 8] >> (7 - i % 8)) & 1
        top = (crc >> 7) ^ bit
        crc = (crc << 1) & 0xFF
        if top:
            crc ^= 0x1D
    return crc


def sbc_frame(b):
    """An SBC frame at the start of b: its fields, length, whether its CRC
    is right and its scale factors; None if it is not one."""
    if len(b) < 4 or b[0] != 0x9C:
        return None
    rate = SBC_RATES[b[1] >> 6]
    blocks = 4 * (((b[1] >> 4) & 3) + 1)
    mode = (b[1] >> 2) & 3
    snr = (b[1] >> 1) & 1
    subbands = 8 if b[1] & 1 else 4
    bitpool = b[2]
    ch = 1 if mode == 0 else 2
    if mode in (0, 1):
        data = (blocks * ch * bitpool + 7) // 8
    elif mode == 2:
        data = (blocks * bitpool + 7) // 8
    else:
        data = (subbands + blocks * bitpool + 7) // 8
    length = 4 + (4 * subbands * ch) // 8 + data
    if len(b) < length:
        return None
    join = subbands if mode == 3 else 0
    nbits = 16 + join + 4 * subbands * ch
    covered = b[1:3] + b[4:4 + (join + 4 * subbands * ch + 7) // 8]
    crc_ok = sbc_crc8(covered, nbits) == b[3]
    # The scale factors: 4 bits each, after the join bits.
    sf = []
    for i in range(subbands * ch):
        bit = 32 + join + 4 * i
        sf.append((b[bit // 8] >> (4 - bit % 8)) & 0x0F if bit % 8 == 0 else b[bit // 8] & 0x0F)
    return {"rate": rate, "blocks": blocks, "mode": mode, "snr": snr, "subbands": subbands, "bitpool": bitpool,
            "length": length, "crc_ok": crc_ok, "sf": sf, "channels": ch}


class Headset:
    """Headphones: BR/EDR, Just Works, an A2DP sink."""

    def __init__(self, ctrl):
        self.c = ctrl
        self.reset()
        self.key = None

    def reset(self):
        self.conn = False
        self.enc = False
        self.chans = {}          # our cid -> dict(psm, remote, conf_in, conf_out, ours)
        self.next_cid = 0x0040
        self.sig_id = 0x80
        self.sig_cid = None      # AVDTP signalling, our cid
        self.media_cid = None
        self.config = None       # (rate, mode, blocks, snr, min, max)
        self.streaming = False
        self.seq = self.ts = None
        self.frames = self.packets = self.lost = 0
        self.crc_bad = 0
        self.sf_by_band = [0] * 8
        self.reported = False
        self.sdp_cont = b"\x00"
        self.sdp_got = b""
        self.sdp_parts = 0
        self.avctp_cid = None    # AVRCP, our cid
        self.avrcp_label = 0
        self.vol_label = None    # the host's VOLUME_CHANGED registration
        self.volume = 0x30
        self.rfc_cid = None      # RFCOMM (HFP), our cid
        self.rfc_credits = 0     # frames we may still send
        self.rfc_dlci = 0
        self.at_in = b""
        self.at_queue = []
        self.sco = False
        self.sco_packets = 0

    # HCI ------------------------------------------------------------------

    def connected(self):
        self.conn = True
        log("headset: connected")
        self.c.event(0x03, bytes([0]) + struct.pack("<H", HS_HANDLE) + HS + b"\x01\x00")

    def io_cap(self, p):
        log(f"headset: host IO capability {p[6]}, auth {p[8]:#x}")
        # NoInputNoOutput, no MITM, dedicated bonding.
        self.c.event(0x32, HS + bytes([3, 0, 0x02]))
        self.c.event(0x33, HS + struct.pack("<I", 123456))

    def confirmed(self):
        self.key = os.urandom(16)
        self.c.event(0x36, bytes([0]) + HS)
        self.c.event(0x18, HS + self.key + bytes([0x04]))
        self.c.event(0x06, bytes([0]) + struct.pack("<H", HS_HANDLE))
        log("headset: paired (Just Works)")

    def link_key(self, p):
        ok = self.key == p[6:22]
        log(f"headset: link key from the host {'matches' if ok else 'is WRONG'}")
        self.c.event(0x06, bytes([0 if ok else 0x06]) + struct.pack("<H", HS_HANDLE))

    def encrypt(self, on):
        self.enc = on and self.key is not None
        log(f"headset: link {'encrypted' if self.enc else 'NOT encrypted'}")
        self.c.event(0x08, bytes([0 if self.enc else 0x06]) + struct.pack("<HB", HS_HANDLE, int(self.enc)))
        if self.enc:
            self.c.later(0.3, self.sdp_open)

    def gone(self):
        self.report()
        log("headset: disconnected")
        key = self.key
        self.reset()
        self.key = key

    # L2CAP ------------------------------------------------------------------

    def send(self, cid, payload):
        self.c.l2cap(HS_HANDLE, cid, payload)

    def sig(self, code, ident, data):
        self.send(1, bytes([code, ident]) + struct.pack("<H", len(data)) + data)

    def conf(self, remote):
        self.sig_id += 1
        self.sig(0x04, self.sig_id, struct.pack("<HH", remote, 0) + bytes([0x01, 2]) + struct.pack("<H", HS_MTU))

    def rx(self, cid, p):
        if cid == 1:
            while len(p) >= 4:
                code, ident, ln = struct.unpack_from("<BBH", p)
                self.signal(code, ident, p[4:4 + ln])
                p = p[4 + ln:]
            return
        ch = self.chans.get(cid)
        if ch is None:
            log(f"headset: data on unknown channel {cid:#x}")
        elif ch["psm"] == 0x0001 and ch["ours"]:
            self.sdp_answer(p)
        elif ch["psm"] == 0x0001:
            self.sdp_serve(cid, p)
        elif cid == self.sig_cid:
            self.avdtp(p)
        elif cid == self.media_cid:
            self.media(p)
        elif cid == self.avctp_cid:
            self.avrcp(p)
        elif cid == self.rfc_cid:
            self.rfcomm(p)

    def signal(self, code, ident, d):
        if code == 0x02:
            psm, scid = struct.unpack_from("<HH", d)
            if psm == 0x19 and not self.enc:
                log("headset: AVDTP asked on an unencrypted link: refused")
                self.sig(0x03, ident, struct.pack("<HHHH", 0, scid, 3, 0))
                return
            local = self.next_cid
            self.next_cid += 1
            self.chans[local] = {"psm": psm, "remote": scid, "conf_in": False, "conf_out": False, "ours": False}
            if psm == 0x19:
                if self.sig_cid is None:
                    self.sig_cid = local
                    log("headset: AVDTP signalling opened by the host")
                elif self.media_cid is None and self.config is not None:
                    self.media_cid = local
                    log("headset: AVDTP media channel opened by the host")
                else:
                    log("headset: a third AVDTP channel: WRONG")
            elif psm == 0x03:
                self.rfc_cid = local
                log("headset: RFCOMM opened by the host")
            elif psm == 0x17:
                self.avctp_cid = local
                log("headset: AVRCP opened by the host")
                self.c.later(1.0, self.avrcp_start)
            self.sig(0x03, ident, struct.pack("<HHHH", local, scid, 0, 0))
            self.conf(scid)
        elif code == 0x03:
            dcid, scid, result = struct.unpack_from("<HHH", d)
            ch = self.chans.get(scid)
            if ch and result == 0:
                ch["remote"] = dcid
                self.conf(dcid)
            elif ch and result != 1:
                log(f"headset: the host refused channel {ch['psm']:#x} ({result})")
        elif code == 0x04:
            dcid = struct.unpack_from("<H", d)[0]
            ch = self.chans.get(dcid)
            if ch:
                ch["conf_in"] = True
                self.sig(0x05, ident, struct.pack("<HHH", ch["remote"], 0, 0))
                self.check(dcid)
        elif code == 0x05:
            scid, _flags, result = struct.unpack_from("<HHH", d)
            ch = self.chans.get(scid)
            if ch:
                ch["conf_out"] = result == 0
                self.check(scid)
        elif code == 0x06:
            dcid, scid = struct.unpack_from("<HH", d)
            self.chans.pop(dcid, None)
            if dcid == self.media_cid:
                log("headset: media channel closed by the host")
                self.media_cid = None
            if dcid == self.sig_cid:
                log("headset: AVDTP signalling closed by the host")
                self.sig_cid = None
            if dcid == self.avctp_cid:
                log("headset: AVRCP closed by the host")
                self.avctp_cid = None
            if dcid == self.rfc_cid:
                log("headset: RFCOMM closed by the host")
                self.rfc_cid = None
            self.sig(0x07, ident, struct.pack("<HH", dcid, scid))
        elif code == 0x07:
            dcid, scid = struct.unpack_from("<HH", d)
            self.chans.pop(scid, None)
        elif code == 0x0A:
            self.sig(0x0B, ident, d[:2] + b"\x01\x00")
        elif code in (0x0B, 0x01):
            pass
        else:
            log(f"headset: signalling code {code:#x}")

    def check(self, local):
        ch = self.chans[local]
        if ch["ours"] and ch["psm"] == 1 and ch["conf_in"] and ch["conf_out"] and not ch.get("asked"):
            ch["asked"] = True
            self.sdp_ask(local)

    # SDP: our record (the host asks) -----------------------------------------

    def sdp_serve(self, cid, p):
        ch = self.chans[cid]
        if p[0] != 0x06:
            log(f"headset: SDP request {p[0]:#x} not emulated")
            return
        tid = p[1:3]
        if b"\x19\x11\x1e" in p:
            # Hands-free unit: L2CAP, RFCOMM channel 1; HFP 1.8.
            pdl = bytes.fromhex("350c" "3503" "190100" "3505" "190003" "0801")
            rec = bytes([0x09, 0x00, 0x04]) + pdl + bytes.fromhex("090009" "3508" "3506" "19111e" "090108")
            record = bytes([0x35, len(rec)]) + rec
            lists = bytes([0x35, len(record)]) + record
            body = struct.pack(">H", len(lists)) + lists + b"\x00"
            log("headset: SDP answer (hands-free unit)")
            self.send(ch["remote"], b"\x07" + tid + struct.pack(">H", len(body)) + body)
            return
        if b"\x19\x11\x0b" not in p:
            log(f"headset: SDP search not for the audio sink: WRONG ({p.hex()})")
        # Protocol descriptor list: L2CAP on PSM 25, AVDTP 1.3.
        pdl = bytes.fromhex("3510" "3506" "190100" "090019" "3506" "190019" "090103")
        rec = bytes([0x09, 0x00, 0x04]) + pdl
        record = bytes([0x35, len(rec)]) + rec
        lists = bytes([0x35, len(record)]) + record
        cont = p[-1]
        half = len(lists) // 2
        if cont == 0:
            part, state = lists[:half], bytes([1, 0x55])
        else:
            part, state = lists[half:], b"\x00"
        body = struct.pack(">H", len(part)) + part + state
        log(f"headset: SDP answer (A2DP sink), part {1 if cont == 0 else 2} of 2")
        self.send(ch["remote"], b"\x07" + tid + struct.pack(">H", len(body)) + body)

    # SDP: the host's record (we ask, as headphones do) ---------------------

    def sdp_open(self):
        if not self.conn:
            return
        local = self.next_cid
        self.next_cid += 1
        self.chans[local] = {"psm": 1, "remote": 0, "conf_in": False, "conf_out": False, "ours": True}
        self.sig_id += 1
        self.sig(0x02, self.sig_id, struct.pack("<HH", 1, local))

    def sdp_ask(self, local):
        # Audio Source, at most 48 bytes an answer, every attribute.
        params = bytes.fromhex("350319110a" "0030" "35050a0000ffff") + self.sdp_cont
        req = b"\x06" + struct.pack(">HH", self.sdp_parts + 1, len(params)) + params
        self.send(self.chans[local]["remote"], req)

    def sdp_answer(self, p):
        local = next((k for k, c in self.chans.items() if c["ours"] and c["psm"] == 1), None)
        if local is None:
            return
        if p[0] != 0x07:
            log(f"headset: the host's SDP answered {p[0]:#x}: WRONG")
            return
        count = struct.unpack_from(">H", p, 5)[0]
        if count > 48:
            log(f"headset: the host's SDP sent {count} bytes, more than the 48 asked: WRONG")
        self.sdp_got += p[7:7 + count]
        clen = p[7 + count]
        self.sdp_cont = p[7 + count:8 + count + clen]
        self.sdp_parts += 1
        if clen and self.sdp_parts < 20:
            self.sdp_ask(local)
            return
        got = self.sdp_got
        ok = (bytes.fromhex("190100090019") in got and bytes.fromhex("190019090103") in got
              and bytes.fromhex("19110d090103") in got and b"justOS Audio" in got and bytes.fromhex("350319110a") in got)
        log(f"headset: the host's SDP record: {'A2DP source on PSM 0x19, AVDTP 1.3' if ok else 'WRONG ' + got.hex()} ({self.sdp_parts} parts)")
        ch = self.chans[local]
        self.sig_id += 1
        self.sig(0x06, self.sig_id, struct.pack("<HH", ch["remote"], local))

    # HFP: the hands-free unit over RFCOMM (the host opens the session) ----

    @staticmethod
    def fcs(b):
        crc = 0xFF
        for x in b:
            crc ^= x
            for _ in range(8):
                crc = (crc >> 1) ^ 0xE0 if crc & 1 else crc >> 1
        return 0xFF - crc

    def rfc_frame(self, dlci, control, data=b"", cr=0, credits=None):
        if credits is not None:
            control |= 0x10
        head = bytes([dlci << 2 | cr << 1 | 1, control])
        ln = bytes([len(data) << 1 | 1]) if len(data) < 128 else struct.pack("<H", len(data) << 1)
        check = head if control & 0xEF == 0xEF else head + ln
        body = head + ln + (bytes([credits]) if credits is not None else b"") + data
        self.send(self.chans[self.rfc_cid]["remote"], body + bytes([self.fcs(check)]))

    def mcc(self, kind, command, values):
        # On DLCI 0 the responder's frames carry C/R 0.
        self.rfc_frame(0, 0xEF, bytes([kind | (2 if command else 0) | 1, len(values) << 1 | 1]) + values)

    def at(self, text):
        if self.rfc_credits <= 0:
            log("headset: no RFCOMM credits left to send: WRONG")
            return
        self.rfc_credits -= 1
        self.rfc_frame(self.rfc_dlci, 0xEF, text.encode() + b"\r")

    def rfcomm(self, p):
        if len(p) < 4:
            return
        dlci, control, pf = p[0] >> 2, p[1] & 0xEF, p[1] & 0x10
        ln, at = (p[2] >> 1, 3) if p[2] & 1 else ((p[2] >> 1) | (p[3] << 7), 4)
        check = p[:2] if control == 0xEF else p[:at]
        if self.fcs(check) != p[at + ln + (1 if control == 0xEF and pf and dlci else 0)]:
            log("headset: RFCOMM frame with a bad FCS: WRONG")
            return
        if control == 0x2F:      # SABM
            self.rfc_frame(dlci, 0x73, cr=1)
            if dlci:
                log(f"headset: RFCOMM channel {dlci >> 1} open")
        elif control == 0x43:    # DISC
            self.rfc_frame(dlci, 0x73, cr=1)
        elif control == 0xEF and dlci == 0:
            kind, values = p[at] & 0xFC, p[at + 2:at + 2 + (p[at + 1] >> 1)]
            command = p[at] & 2
            if kind == 0x80 and command:
                v = bytearray(values)
                if v[1] >> 4 != 0x0F:
                    log("headset: the host did not offer credit flow control: WRONG")
                self.rfc_dlci = v[0] & 0x3F
                self.rfc_credits = v[7] & 7
                v[1], v[7] = 0xE0, 7
                self.mcc(0x80, False, bytes(v))
            elif kind == 0xE0 and command:
                self.mcc(0xE0, False, values)
                self.mcc(0xE0, True, values)
                self.at_queue = ["AT+BRSF=0", "AT+CIND=?", "AT+CIND?", "AT+CMER=3,0,0,1", "AT+VGS=12", "AT+VGM=10", "AT+XYZZY"]
                self.at(self.at_queue.pop(0))
            elif command:
                log(f"headset: multiplexer command {kind:#x}")
        elif control == 0xEF and dlci == self.rfc_dlci:
            if pf:
                self.rfc_credits += p[at]
                at += 1
            data = p[at:at + ln]
            if not data:
                return
            # A credit back for each frame of the host.
            self.rfc_frame(self.rfc_dlci, 0xEF, credits=1)
            self.at_in += data
            while b"\r\n" in self.at_in[2:]:
                end = self.at_in.index(b"\r\n", 2) + 2
                line, self.at_in = self.at_in[2:end - 2].decode(), self.at_in[end:]
                self.at_reply(line)

    def at_reply(self, line):
        if line.startswith("+CIND: ("):
            log(f"headset: HFP indicators {line.count('(') // 2}")
        elif line == "+CIND: 1,0,0,0,5,0,5":
            log("headset: HFP service on, battery 5")
        elif line.startswith("+BRSF:"):
            log(f"headset: HFP audio gateway features {line[7:]}")
        elif line == "OK":
            if not self.at_queue:
                log("headset: HFP: an OK too many: WRONG")
            elif self.at_queue[0] == "AT+VGS=12":
                log("headset: HFP service level connection")
            if self.at_queue:
                self.at(self.at_queue.pop(0))
        elif line == "ERROR":
            log("headset: HFP: unknown command refused" if not self.at_queue else f"headset: HFP: ERROR before {self.at_queue[0]}: WRONG")
        else:
            log(f"headset: HFP: {line}")

    def sco_open(self, p):
        if self.at_queue or self.rfc_cid is None:
            log("headset: SCO asked before the service level connection: WRONG")
        voice = struct.unpack_from("<H", p, 12)[0]
        log(f"headset: SCO asked, voice setting {voice:#06x}" + ("" if voice == 0x0060 else ": WRONG"))
        self.sco = True
        self.sco_packets = 0
        # eSCO link, CVSD (air mode 2), 48-byte packets.
        self.c.event(0x2C, bytes([0]) + struct.pack("<H", SCO_HANDLE) + HS + bytes([2, 6, 4]) + struct.pack("<HH", 48, 48) + bytes([2]))

    def sco_closed(self):
        if self.sco:
            log(f"headset: SCO closed, {self.sco_packets} packets from the host")
        self.sco = False

    # AVRCP: the headphones' buttons and their own volume ---------------------

    def avctp(self, label, response, frame):
        if self.avctp_cid is None:
            return
        self.send(self.chans[self.avctp_cid]["remote"], bytes([label << 4 | (2 if response else 0), 0x11, 0x0E]) + frame)

    @staticmethod
    def vendor(ctype, pdu, params):
        return bytes([ctype, 0x48, 0x00, 0x00, 0x19, 0x58, pdu, 0]) + struct.pack(">H", len(params)) + params

    def avrcp_cmd(self, frame):
        self.avrcp_label = (self.avrcp_label + 1) & 0x0F
        self.avctp(self.avrcp_label, False, frame)

    def avrcp_start(self):
        # Our buttons: play pressed and released, then the host's events.
        log("headset: AVRCP button play")
        self.avrcp_cmd(bytes([0x00, 0x48, 0x7C, 0x44, 0x00]))
        self.avrcp_cmd(bytes([0x00, 0x48, 0x7C, 0xC4, 0x00]))
        self.avrcp_cmd(self.vendor(0x01, 0x10, b"\x03"))
        self.c.later(1.0, self.avrcp_next)

    def avrcp_next(self):
        log("headset: AVRCP button next")
        self.avrcp_cmd(bytes([0x00, 0x48, 0x7C, 0x4B, 0x00]))
        self.avrcp_cmd(bytes([0x00, 0x48, 0x7C, 0xCB, 0x00]))
        self.c.later(1.0, self.avrcp_volume)

    def avrcp_volume(self):
        if self.vol_label is None:
            log("headset: the host did not register for our volume: WRONG")
            return
        # Our own volume buttons: 64 of 127.
        self.volume = 0x40
        log("headset: AVRCP our volume changed to 64")
        label, self.vol_label = self.vol_label, None
        self.avctp(label, True, self.vendor(0x0D, 0x31, bytes([0x0D, self.volume])))

    def avrcp(self, p):
        if len(p) < 6 or p[1:3] != b"\x11\x0e":
            log(f"headset: AVCTP packet WRONG: {p.hex()}")
            return
        label, response, f = p[0] >> 4, p[0] & 2, p[3:]
        ctype, op = f[0] & 0x0F, f[2]
        if response:
            if op == 0x7C:
                ok = ctype == 0x09
                log(f"headset: AVRCP button {f[3] & 0x7F:#x} {'released' if f[3] & 0x80 else 'pressed'}: {'accepted' if ok else 'WRONG'}")
            elif op == 0x00 and f[6] == 0x10:
                ok = ctype == 0x0C and f[10:13] == bytes([3, 1, 1])
                log(f"headset: the host's events: {'playback status' if ok else 'WRONG ' + f.hex()}")
            else:
                log(f"headset: AVRCP answer {f.hex()}")
            return
        if op != 0x00 or f[3:6] != bytes([0, 0x19, 0x58]):
            log(f"headset: AVRCP command {f.hex()} not emulated")
            self.avctp(label, True, bytes([0x08]) + f[1:])
            return
        pdu, params = f[6], f[10:]
        if pdu == 0x10 and ctype == 0x01 and params[:1] == b"\x03":
            log("headset: AVRCP GET_CAPABILITIES (events)")
            self.avctp(label, True, self.vendor(0x0C, 0x10, bytes([3, 2, 0x01, 0x0D])))
        elif pdu == 0x31 and ctype == 0x03 and params[:1] == b"\x0d":
            log("headset: AVRCP the host registers for our volume")
            self.vol_label = label
            self.avctp(label, True, self.vendor(0x0F, 0x31, bytes([0x0D, self.volume])))
        elif pdu == 0x50 and ctype == 0x00 and params:
            self.volume = params[0] & 0x7F
            log(f"headset: AVRCP absolute volume {self.volume}")
            self.avctp(label, True, self.vendor(0x09, 0x50, bytes([self.volume])))
        else:
            log(f"headset: AVRCP PDU {pdu:#x} not emulated")
            self.avctp(label, True, self.vendor(0x0A, pdu, b"\x00"))

    # AVDTP: a sink -----------------------------------------------------------

    def avdtp(self, p):
        if len(p) < 2:
            return
        label, kind, signal = p[0] >> 4, p[0] & 3, p[1] & 0x3F
        if kind != 0:
            log(f"headset: AVDTP answer {kind} to {signal:#x} (we sent no command): WRONG")
            return

        def answer(k, params=b""):
            self.send(self.chans[self.sig_cid]["remote"], bytes([label << 4 | k, signal]) + params)

        if signal == 0x01:
            log("headset: AVDTP DISCOVER")
            # Stream end point 1: an audio sink, free; 2: one in use.
            answer(2, bytes([1 << 2, 0x08, 2 << 2 | 2, 0x08]))
        elif signal in (0x02, 0x0C):
            seid = p[2] >> 2
            log(f"headset: AVDTP GET_CAPABILITIES of {seid}")
            if seid == 1:
                # 44.1 and 48 kHz, every mode; every block count, 8 or 4
                # subbands, both allocations; bitpool 2 to 53.
                answer(2, bytes([1, 0, 7, 6, 0x00, 0x00, 0x3F, 0xFF, 2, 53]))
            else:
                answer(3, bytes([0x12]))
        elif signal == 0x03:
            self.set_configuration(p, answer)
        elif signal == 0x04:
            answer(2, bytes([1, 0]))
        elif signal == 0x06:
            if self.config is None:
                log("headset: AVDTP OPEN before SET_CONFIGURATION: WRONG")
                answer(3, bytes([0x31]))
            else:
                log("headset: AVDTP OPEN")
                answer(2)
        elif signal == 0x07:
            if self.media_cid is None:
                log("headset: AVDTP START without a media channel: WRONG")
                answer(3, bytes([p[2], 0x31]))
                return
            log("headset: AVDTP START")
            self.streaming = True
            answer(2)
        elif signal == 0x09:
            log("headset: AVDTP SUSPEND")
            self.streaming = False
            self.report()
            answer(2)
        elif signal in (0x08, 0x0A):
            log(f"headset: AVDTP {'CLOSE' if signal == 0x08 else 'ABORT'}")
            self.streaming = False
            self.report()
            self.config = None
            answer(2)
        else:
            log(f"headset: AVDTP signal {signal:#x} not emulated")
            self.send(self.chans[self.sig_cid]["remote"], bytes([label << 4 | 1, signal]))

    def set_configuration(self, p, answer):
        acp, intseid = p[2] >> 2, p[3] >> 2
        caps = p[4:]
        codec = None
        transport = False
        while len(caps) >= 2:
            cat, ln = caps[0], caps[1]
            if cat == 1:
                transport = True
            if cat == 7:
                codec = caps[2:2 + ln]
            caps = caps[2 + ln:]
        if acp != 1 or codec is None or not transport or len(codec) != 6 or codec[0] != 0 or codec[1] != 0:
            log(f"headset: SET_CONFIGURATION WRONG: {p.hex()}")
            answer(3, bytes([7, 0xC1]))
            return
        a, b, lo, hi = codec[2:]

        def one(v):
            return v != 0 and v & (v - 1) == 0
        if not (one(a & 0xF0) and a & 0xF0 & 0x30 and one(a & 0x0F) and one(b & 0xF0) and one(b & 0x0C) and one(b & 0x03)
                and 2 <= lo <= hi <= 53):
            log(f"headset: SET_CONFIGURATION with a configuration we cannot take: WRONG {codec.hex()}")
            answer(3, bytes([7, 0xC1]))
            return
        rate = {0x80: 16000, 0x40: 32000, 0x20: 44100, 0x10: 48000}[a & 0xF0]
        mode = {8: 0, 4: 1, 2: 2, 1: 3}[a & 0x0F]
        blocks = {0x80: 4, 0x40: 8, 0x20: 12, 0x10: 16}[b & 0xF0]
        subbands = 8 if b & 0x04 else 4
        snr = 1 if b & 0x02 else 0
        self.config = (rate, mode, blocks, subbands, snr, lo, hi)
        log(f"headset: SBC configured by source {intseid}: {rate} Hz, {SBC_MODES[mode]}, {blocks} blocks, {subbands} subbands, "
            f"{'SNR' if snr else 'loudness'}, bitpool {lo}-{hi}")
        answer(2)

    def media(self, p):
        if not self.streaming:
            log("headset: media packet before START: WRONG")
            return
        if len(p) > HS_MTU:
            log(f"headset: media packet of {len(p)} bytes, over our MTU {HS_MTU}: WRONG")
        if len(p) < 13 or p[0] != 0x80 or p[1] & 0x7F != 96:
            log(f"headset: media packet without the RTP header: WRONG {p[:16].hex()}")
            return
        seq, ts = struct.unpack_from(">HI", p, 2)
        n = p[12] & 0x0F
        rate, mode, blocks, subbands, snr, lo, hi = self.config
        if self.seq is not None:
            gap = (seq - self.seq - 1) & 0xFFFF
            self.lost += gap
            if gap == 0 and ts != self.ts:
                log(f"headset: RTP timestamp {ts}, expected {self.ts}: WRONG")
        off = 13
        for i in range(n):
            f = sbc_frame(p[off:])
            if f is None:
                log(f"headset: frame {i} of packet {seq} is not SBC: WRONG {p[off:off + 8].hex()}")
                return
            want = (rate, mode, blocks, subbands, snr)
            got = (f["rate"], f["mode"], f["blocks"], f["subbands"], f["snr"])
            if got != want or not lo <= f["bitpool"] <= hi:
                log(f"headset: SBC frame {got} bitpool {f['bitpool']}, configured {want} {lo}-{hi}: WRONG")
                return
            if not f["crc_ok"]:
                self.crc_bad += 1
                if self.crc_bad == 1:
                    log(f"headset: SBC frame CRC WRONG ({p[off:off + 12].hex()})")
            for band in range(subbands):
                self.sf_by_band[band] += f["sf"][band]
            if self.packets == 0 and i == 0:
                log(f"headset: first media packet: {n} SBC frames of {f['length']} bytes, bitpool {f['bitpool']}")
            off += f["length"]
            self.frames += 1
        if off != len(p):
            log(f"headset: media packet of {len(p)} bytes, frames end at {off}: WRONG")
        self.packets += 1
        self.seq = seq
        self.ts = (ts + n * blocks * subbands) & 0xFFFFFFFF

    def report(self):
        if self.frames == 0 or self.reported or self.config is None:
            return
        self.reported = True
        rate, mode, blocks, subbands = self.config[:4]
        secs = self.frames * blocks * subbands / rate
        loudest = max(range(subbands), key=lambda b: self.sf_by_band[b])
        crc = "CRC ok" if self.crc_bad == 0 else f"{self.crc_bad} with the CRC WRONG"
        log(f"headset: {self.frames} SBC frames in {self.packets} packets ({secs:.1f} s, {self.lost} lost), {crc}, "
            f"loudest in subband {loudest}")


class Controller:
    def __init__(self, fw, config, text):
        self.redir = None
        self.lock = threading.RLock()
        self.fw = fw
        self.config = config
        self.text = text
        self.rom = 1
        self.patched = False
        self.download = b""
        self.next_index = 0
        self.frags = 0
        self.inquiry = None
        self.le_scan = False
        self.acl_rx = {}
        # Keyboard
        self.kbd_conn = False
        self.kbd_enc = False
        self.kbd_key = None
        self.kbd_host_io = None
        self.chans = {}          # our cid -> dict(psm, remote, conf_in, conf_out)
        self.next_cid = 0x0040
        self.sig_id = 0x40
        self.typed = False
        # Mouse
        self.le_conn = False
        self.le_enc = False
        self.smp = {}
        self.ltk = None
        self.cccd = False
        self.moved = False
        # Headphones
        self.hs = Headset(self)
        self.intel = None
        self.mtk = None
        self.qca = None

    # Sending ----------------------------------------------------------------

    def event(self, code, params):
        self.redir.event(bytes([code, len(params)]) + params)

    def complete(self, op, params=b"\x00"):
        self.event(0x0E, bytes([1]) + struct.pack("<H", op) + params)

    def status(self, op, st=0):
        self.event(0x0F, bytes([st, 1]) + struct.pack("<H", op))

    def later(self, secs, fn, *args):
        def run():
            with self.lock:
                fn(*args)
        threading.Timer(secs, run).start()

    def l2cap(self, handle, cid, payload):
        pdu = struct.pack("<HH", len(payload), cid) + payload
        size = LE_ACL if handle == MOUSE_HANDLE else 1021
        for i in range(0, len(pdu), size):
            pb = 0x2 if i == 0 else 0x1
            chunk = pdu[i:i + size]
            self.redir.acl(struct.pack("<HH", handle | pb << 12, len(chunk)) + chunk)

    # HCI commands -------------------------------------------------------------

    def host_command(self, data):
        with self.lock:
            op, plen = struct.unpack_from("<HB", data)
            self.command(op, data[3:3 + plen])

    def command(self, op, p):
        if self.intel is not None and self.intel_command(op, p):
            return
        if self.mtk is not None and self.mtk_command(op, p):
            return
        if self.qca is not None and self.qca_command(op, p):
            return
        if op == 0x0C03:
            log("HCI_Reset")
            self.inquiry = None
            self.le_scan = False
            self.complete(op)
        elif op == 0x1001:
            if self.patched:
                self.complete(op, struct.pack("<BBHBHH", 0, 0x0B, 0x000B, 0x0B, 0x005D, 0x2D4B))
            else:
                self.complete(op, struct.pack("<BBHBHH", 0, 0x0B, 0x000B, 0x0B, 0x005D, 0x8852))
        elif op == 0xFC6D:
            log(f"Realtek: ROM version asked ({self.rom})")
            self.complete(op, bytes([0, self.rom]))
        elif op == 0xFC61:
            log(f"Realtek: security key asked ({p.hex()})")
            self.complete(op, bytes([0, 0, 0]))
        elif op == 0xFC20:
            self.rtl_download(op, p)
        elif op == 0x1009:
            self.complete(op, b"\x00" + OWN)
        elif op == 0x1005:
            self.complete(op, struct.pack("<BHBHH", 0, 1021, 255, 8, 8))
        elif op == 0x2002:
            self.complete(op, struct.pack("<BHB", 0, LE_ACL, 8))
        elif op == 0x0428 and struct.unpack_from("<H", p)[0] == HS_HANDLE:
            self.status(op)
            self.later(0.2, self.hs.sco_open, p)
        elif op in (0x0C26, 0x0C01, 0x2001, 0x0C56, 0x0C45, 0x0C6D, 0x0C7A, 0x0C24, 0x0C13, 0x0C1A, 0x200B):
            self.complete(op)
        elif op == 0x0C12:
            self.complete(op, b"\x00\x00\x00")
        elif op == 0x200C:
            self.le_scan = p[0] == 1
            log(f"LE scan {'on' if self.le_scan else 'off'}")
            self.complete(op)
            if self.le_scan:
                self.later(0.3, self.advertise)
        elif op == 0x0401:
            self.status(op)
            self.inquiry = time.time()
            log("inquiry")
            self.later(0.5, self.inquiry_result)
            self.later(min(p[3] * 1.28, 3.0), self.inquiry_done, self.inquiry)
        elif op == 0x0402:
            self.inquiry = None
            self.complete(op)
        elif op == 0x0419:
            self.status(op)
            name = {KBD: b"Tastiera Emu", HS: b"Cuffie Emu"}.get(bytes(p[:6]), b"")
            self.event(0x07, bytes([0 if name else 0x04]) + p[:6] + name.ljust(248, b"\0"))
        elif op == 0x0405:
            self.status(op)
            if p[:6] == KBD:
                self.later(0.2, self.kbd_connected)
            elif p[:6] == HS:
                self.later(0.2, self.hs.connected)
            else:
                self.later(1.0, lambda: self.event(0x03, bytes([0x04, 0, 0]) + p[:6] + b"\x01\x00"))
        elif op == 0x0411 and struct.unpack_from("<H", p)[0] == HS_HANDLE:
            self.status(op)
            log("headset: authentication requested")
            self.event(0x17, HS)
        elif op == 0x040B and p[:6] == HS:
            self.complete(op, b"\x00" + p[:6])
            self.hs.link_key(p)
        elif op == 0x040C and p[:6] == HS:
            self.complete(op, b"\x00" + p[:6])
            self.event(0x31, HS)
        elif op == 0x042B and p[:6] == HS:
            self.complete(op, b"\x00" + p[:6])
            self.hs.io_cap(p)
        elif op == 0x042C and p[:6] == HS:
            self.complete(op, b"\x00" + p[:6])
            self.later(0.3, self.hs.confirmed)
        elif op == 0x042D and p[:6] == HS:
            self.complete(op, b"\x00" + p[:6])
            log("headset: the host refused Just Works: WRONG")
            self.event(0x36, bytes([0x05]) + HS)
            self.event(0x06, bytes([0x05]) + struct.pack("<H", HS_HANDLE))
        elif op == 0x0413 and struct.unpack_from("<H", p)[0] == HS_HANDLE:
            self.status(op)
            self.hs.encrypt(p[2] == 1)
        elif op == 0x0411:
            self.status(op)
            log("keyboard: authentication requested")
            self.event(0x17, KBD)
        elif op == 0x040B:
            self.complete(op, b"\x00" + p[:6])
            ok = self.kbd_key == p[6:22]
            log(f"keyboard: link key from the host {'matches' if ok else 'is WRONG'}")
            self.event(0x06, bytes([0 if ok else 0x06]) + struct.pack("<H", KBD_HANDLE))
        elif op == 0x040C:
            self.complete(op, b"\x00" + p[:6])
            self.event(0x31, KBD)
        elif op == 0x042B:
            self.complete(op, b"\x00" + p[:6])
            self.kbd_host_io = p[6]
            log(f"keyboard: host IO capability {p[6]}, auth {p[8]:#x}")
            self.event(0x32, KBD + bytes([2, 0, 0x05]))  # KeyboardOnly, MITM
            if self.kbd_host_io in (0, 1, 4):
                self.passkey = int.from_bytes(os.urandom(4), "little") % 1000000
                self.event(0x3B, KBD + struct.pack("<I", self.passkey))
                log(f"keyboard: the host shows passkey {self.passkey:06d}; typing it")
                self.later(1.5, self.kbd_paired)
            else:
                log("keyboard: the host cannot show a passkey: pairing fails")
                self.event(0x36, bytes([0x05]) + KBD)
                self.event(0x06, bytes([0x05]) + struct.pack("<H", KBD_HANDLE))
        elif op in (0x042C, 0x042D, 0x042E, 0x042F):
            self.complete(op, b"\x00" + p[:6])
        elif op == 0x0413:
            self.status(op)
            self.kbd_enc = p[2] == 1 and self.kbd_key is not None
            log(f"keyboard: link {'encrypted' if self.kbd_enc else 'NOT encrypted'}")
            self.event(0x08, bytes([0 if self.kbd_enc else 0x06]) + struct.pack("<HB", KBD_HANDLE, int(self.kbd_enc)))
        elif op == 0x0406:
            self.status(op)
            handle = struct.unpack_from("<H", p)[0]
            log(f"disconnect {handle:#x}")
            if handle == KBD_HANDLE:
                self.kbd_conn = self.kbd_enc = False
                self.chans = {}
            if handle == MOUSE_HANDLE:
                self.le_conn = self.le_enc = False
            if handle == HS_HANDLE:
                self.hs.gone()
            if handle == SCO_HANDLE:
                self.hs.sco_closed()
            self.event(0x05, bytes([0]) + struct.pack("<HB", handle, 0x16))
        elif op == 0x200D:
            self.status(op)
            if p[6:12] == MOUSE and p[5] == 1:
                self.later(0.2, self.mouse_connected)
            else:
                log(f"LE create connection to an unknown device {p[5]} {rev(p[6:12]).hex()}")
        elif op == 0x200E:
            self.complete(op)
        elif op == 0x2013:
            self.status(op)
        elif op == 0x2019:
            self.status(op)
            ok = self.ltk is not None and p[12:28] == self.ltk and p[2:12] == bytes(10)
            log(f"mouse: LE encryption {'with the right key' if ok else 'with a WRONG key'}")
            self.le_enc = ok
            self.event(0x08, bytes([0 if ok else 0x06]) + struct.pack("<HB", MOUSE_HANDLE, int(ok)))
        else:
            log(f"unknown command {op:04x}")
            self.complete(op, b"\x01")

    # Qualcomm ---------------------------------------------------------------

    def qca_control_in(self, req):
        st = self.qca
        if req == 0x09:
            patch = 0x3E8 if st["done"] >= 1 else 0x100
            log(f"Qualcomm: version asked (patch {patch:#x})")
            return struct.pack("<IIIBBH4x", 0x302, patch, 0x00000302, 0, 0, 0)
        if req == 0x05:
            return bytes([(0x80 if st["done"] >= 1 else 0) | (0x40 if st["done"] >= 2 else 0)])
        return None

    def qca_header(self, data):
        st = self.qca
        if st["done"] >= 2:
            log("Qualcomm: a third file: WRONG")
            return
        name, want, hdr = st["files"][st["done"]]
        st["file"], st["got"] = name, bytes(data)
        log(f"Qualcomm: {name}: header of {len(data)} bytes ({'right' if bytes(data) == want[:hdr] else 'WRONG'})")

    def qca_body(self, data):
        st = self.qca
        name, want, _ = st["files"][st["done"]]
        st["got"] += data
        st["pieces"] += 1
        if len(data) > 4096:
            log(f"Qualcomm: piece of {len(data)} bytes: WRONG")
        if len(st["got"]) >= len(want):
            log(f"Qualcomm: {name}: {len(st['got'])} bytes in {st['pieces']} pieces ({'right' if st['got'] == want else 'WRONG'})")
            st["done"] += 1
            st["file"], st["got"], st["pieces"] = None, b"", 0

    def qca_command(self, op, p):
        if self.qca["done"] < 2:
            log(f"Qualcomm: command {op:#06x} before the patch and the settings: WRONG")
            self.complete(op, b"\x01")
        elif op == 0x0C03 and not self.qca["reset"]:
            self.qca["reset"] = True
            log("Qualcomm: HCI_Reset after the patch and the settings")
            return False
        elif op == 0x1001:
            self.complete(op, struct.pack("<BBHBHH", 0, 0x08, 0x0302, 0x08, 0x001D, 0x0302))
        else:
            return False
        return True

    # MediaTek -------------------------------------------------------------------

    def mtk_control_in(self, req, value, index):
        st = self.mtk
        if req == 0x63:
            reg = value << 16 | index
            return struct.pack("<I", {0x70010200: 0x7922, 0x80021004: 0, 0x70010020: 0}.get(reg, 0))
        if req == 0x01 and value == 48:
            return st["events"].pop(0) if st["events"] else b""
        return None

    def mtk_wmt_event(self, op, flag):
        self.mtk["events"].append(bytes([0xE4, 5, 2, op, 1, 0, flag]))

    def mtk_command(self, op, p):
        st = self.mtk
        if op == 0xFC6F:
            if len(p) < 5 or p[0] != 1 or struct.unpack_from("<H", p, 2)[0] != len(p) - 4:
                log(f"MediaTek: WMT command WRONG: {p[:8].hex()}")
                return True
            wop, flag, data = p[1], p[4], bytes(p[5:])
            if wop == 0x01 and flag == 0:
                want = st["sections"][st["next"]] if st["next"] < len(st["sections"]) else None
                if want is None or data != b"\x00" + want[0]:
                    log(f"MediaTek: section {st['next']} start WRONG")
                st["data"] = b""
                st["pieces"] = 0
                self.mtk_wmt_event(1, 0)
            elif wop == 0x01:
                st["data"] += data
                st["pieces"] += 1
                if len(data) > 250 or (flag == 1) != (st["pieces"] == 1):
                    log(f"MediaTek: piece {st['pieces']} flag {flag} WRONG")
                if flag == 3:
                    i = st["next"]
                    want = st["sections"][i][1] if i < len(st["sections"]) else b""
                    log(f"MediaTek: section {i}: {len(st['data'])} bytes in {st['pieces']} pieces ({'right' if st['data'] == want else 'WRONG'})")
                    st["next"] += 1
                    if st["next"] == len(st["sections"]):
                        log(f"MediaTek: firmware accepted: {len(st['fw'])} bytes")
                self.mtk_wmt_event(1, 0)
            elif wop == 0x06:
                ok = st["next"] == len(st["sections"])
                log(f"MediaTek: Bluetooth on ({'after the firmware' if ok else 'WRONG: no firmware'})")
                st["on"] = True
                self.mtk_wmt_event(6, 0)
            else:
                log(f"MediaTek: WMT operation {wop:#x}")
                self.mtk_wmt_event(wop, 0)
        elif not st["on"]:
            log(f"MediaTek: command {op:#06x} before the firmware: WRONG")
            self.complete(op, b"\x01")
        elif op == 0x1001:
            self.complete(op, struct.pack("<BBHBHH", 0, 0x0C, 0x0001, 0x0C, 0x0046, 0x0001))
        else:
            return False
        return True

    # Intel ---------------------------------------------------------------------

    def intel_version(self):
        st = self.intel
        if st["legacy"]:
            # Status, platform, variant, revision, firmware variant (6:
            # bootloader, 0x23: running) and revision, build, week, year, patch.
            var, hw, fwrev = st["legacy"]
            return bytes([0, 0x37, var, hw, 0x06 if st["boot"] else 0x23, fwrev, *st["running"], 0])
        tlv = b""
        for t, v in ((0x10, struct.pack("<I", 0x410)), (0x11, struct.pack("<I", 0x410)), (0x12, struct.pack("<I", 0x00173700)),
                     (0x1C, bytes([1 if st["boot"] else 3])), (0x2F, b"\x00"), (0x2D, bytes(st["running"]))):
            tlv += bytes([t, len(v)]) + v
        return b"\x00" + tlv

    def intel_command(self, op, p):
        st = self.intel
        if op == 0xFC05:
            log(f"Intel: version asked ({'bootloader' if st['boot'] else 'operational'})")
            ev = bytes([0x0E, 0]) + bytes([1]) + struct.pack("<H", op) + self.intel_version()
            ev = ev[:1] + bytes([len(ev) - 2]) + ev[2:]
            (self.redir.bulk_event if st["boot"] else self.redir.event)(ev)
        elif op == 0xFC09 and st["boot"]:
            st["sends"].append((p[0], bytes(p[1:])))
            self.redir.bulk_event(bytes([0x0E, 4, 1]) + struct.pack("<H", op) + b"\x00")
            got = {k: b"".join(d for kk, d in st["sends"] if kk == k) for k in (0, 1, 2, 3)}
            fw = st["fw"]
            at = 644 if st["legacy"] else 964
            if len(got[1]) >= len(fw) - at:
                want = {0: fw[0:128], 3: fw[128:384], 2: fw[388:644], 1: fw[at:]}
                if st["refuse"]:
                    log("Intel: firmware refused, as asked")
                    st["refuse"], result = False, 1
                elif got == want and all(len(d) <= 252 for _, d in st["sends"]):
                    log(f"Intel: firmware accepted: {len(fw)} bytes in {len(st['sends'])} secure sends")
                    result = 0
                else:
                    log("Intel: firmware WRONG: " + ", ".join(f"type {k} {len(got[k])}/{len(want[k])}" for k in want))
                    result = 1
                self.redir.bulk_event(bytes([0xFF, 5, 0x06, result, 0x09, 0xFC, 0]))
        elif op == 0xFC0D and st["boot"]:
            # Status, OTP format, content, patch, device revision, then
            # flags, the address and the least build; no limited CCE.
            self.redir.bulk_event(bytes([0x0E, 25, 1]) + struct.pack("<HBBBBH", op, 0, 0, 0, 0, 0) + bytes(16))
        elif op == 0xFC01 and p[:4] == bytes([1, 1, 1, 0]):
            log("Intel: hard reset, back as a new device")
            st["sends"] = []
            self.redir.replug()
        elif op == 0xFC01:
            addr = struct.unpack_from("<I", p, 4)[0]
            log(f"Intel: reset, boot address {addr:#x} ({'right' if addr == st['boot_addr'] else 'WRONG'})")
            # No command complete: the bootloader is gone by then.
            if st["boot"] and addr == st["boot_addr"]:
                st["boot"] = False
                st["running"] = st["file_ver"]
                self.later(0.2, lambda: (log("Intel: firmware running"), self.event(0xFF, bytes([0x02, 0, 1, 0, 0, 0, 0]))))
        elif op == 0xFC8B:
            st["ddc"] += 1
            if st["ddc"] == 1:
                log("Intel: DDC settings written")
            self.complete(op)
        elif op == 0x1001:
            self.complete(op, struct.pack("<BBHBHH", 0, 0x0C, 0x0001, 0x0C, 0x0002, 0x0001))
        elif st["boot"]:
            log(f"Intel: command {op:#06x} in the bootloader: WRONG")
            self.complete(op, b"\x01")
        else:
            return False
        return True

    def rtl_download(self, op, p):
        index = p[0]
        if self.patched:
            log("Realtek: download after the patch")
        want = self.next_index
        if index & 0x7F != want & 0x7F or len(p) - 1 > 252:
            log(f"Realtek: download fragment {index:#x}, expected {want:#x} ({len(p) - 1} bytes): REJECTED")
            self.complete(op, bytes([0x12, index]))
            return
        self.download += p[1:]
        self.frags += 1
        self.next_index = 1 if want == 0x7F else want + 1
        self.complete(op, bytes([0, index]))
        if index & 0x80:
            expected = rtl_patch(self.fw, self.rom) + self.config
            got = hashlib.sha256(self.download).hexdigest()[:16]
            if self.download == expected:
                log(f"Realtek: patch accepted: {len(self.download)} bytes in {self.frags} fragments, sha256 {got}")
                self.patched = True
            else:
                log(f"Realtek: patch WRONG: {len(self.download)} bytes (expected {len(expected)}), sha256 {got}")
            self.download = b""
            self.next_index = 0
            self.frags = 0

    # Discovery --------------------------------------------------------------

    def inquiry_result(self):
        if self.inquiry is None:
            return
        name = b"Tastiera Emu"
        eir = bytes([len(name) + 1, 0x09]) + name
        eir += bytes([3, 0x03, 0x24, 0x11])  # HID service
        cod = 0x002540  # limited discoverable, peripheral, keyboard
        self.event(0x2F, bytes([1]) + KBD + bytes([1, 0]) + cod.to_bytes(3, "little") + struct.pack("<Hb", 0x1234, -52) + eir.ljust(240, b"\0"))
        name = b"Cuffie Emu"
        eir = bytes([len(name) + 1, 0x09]) + name
        eir += bytes([3, 0x03, 0x0B, 0x11])  # Audio Sink
        cod = 0x240404  # rendering and audio services, audio, headset
        self.event(0x2F, bytes([1]) + HS + bytes([1, 0]) + cod.to_bytes(3, "little") + struct.pack("<Hb", 0x2345, -58) + eir.ljust(240, b"\0"))

    def inquiry_done(self, started):
        if self.inquiry == started:
            self.inquiry = None
            self.event(0x01, b"\x00")

    def advertise(self):
        if not self.le_scan:
            return
        name = b"Mouse Emu"
        ad = bytes([2, 0x01, 0x05]) + bytes([3, 0x19, 0xC2, 0x03]) + bytes([3, 0x03, 0x12, 0x18]) + bytes([len(name) + 1, 0x09]) + name
        self.event(0x3E, bytes([0x02, 1, 0x00, 1]) + MOUSE + bytes([len(ad)]) + ad + struct.pack("<b", -60))
        self.later(0.5, self.advertise)

    # The keyboard: BR/EDR -----------------------------------------------------

    def kbd_connected(self):
        self.kbd_conn = True
        log("keyboard: connected")
        self.event(0x03, bytes([0]) + struct.pack("<H", KBD_HANDLE) + KBD + b"\x01\x00")

    def kbd_paired(self):
        self.kbd_key = os.urandom(16)
        self.event(0x36, bytes([0]) + KBD)
        self.event(0x18, KBD + self.kbd_key + bytes([0x05]))
        self.event(0x06, bytes([0]) + struct.pack("<H", KBD_HANDLE))
        log("keyboard: paired (passkey entry)")

    def host_acl(self, data):
        with self.lock:
            hf, ln = struct.unpack_from("<HH", data)
            handle, pb = hf & 0x0FFF, (hf >> 12) & 3
            self.event(0x13, bytes([1]) + struct.pack("<HH", handle, 1))
            buf = self.acl_rx.get(handle, b"")
            buf = buf + data[4:4 + ln] if pb == 1 else data[4:4 + ln]
            if len(buf) < 4 or len(buf) < 4 + struct.unpack_from("<H", buf)[0]:
                self.acl_rx[handle] = buf
                return
            self.acl_rx[handle] = b""
            plen, cid = struct.unpack_from("<HH", buf)
            payload = buf[4:4 + plen]
            if handle == KBD_HANDLE:
                self.kbd_l2cap(cid, payload)
            elif handle == MOUSE_HANDLE:
                self.mouse_l2cap(cid, payload)
            elif handle == HS_HANDLE:
                self.hs.rx(cid, payload)

    def sig(self, code, ident, data):
        self.l2cap(KBD_HANDLE, 1, bytes([code, ident]) + struct.pack("<H", len(data)) + data)

    def kbd_l2cap(self, cid, p):
        if cid == 1:
            while len(p) >= 4:
                code, ident, ln = struct.unpack_from("<BBH", p)
                self.kbd_signal(code, ident, p[4:4 + ln])
                p = p[4 + ln:]
            return
        ch = self.chans.get(cid)
        if ch is None:
            log(f"keyboard: data on unknown channel {cid:#x}")
        elif ch["psm"] == 0x0001:
            self.sdp(cid, p)
        elif ch["psm"] == 0x0011:
            log(f"keyboard: HID control {p.hex()}")
            self.l2cap(KBD_HANDLE, ch["remote"], b"\x00")  # handshake: successful

    def kbd_signal(self, code, ident, d):
        if code == 0x02:
            psm, scid = struct.unpack_from("<HH", d)
            if psm in (0x11, 0x13) and not self.kbd_enc:
                log(f"keyboard: channel {psm:#x} asked on an unencrypted link: refused")
                self.sig(0x03, ident, struct.pack("<HHHH", 0, scid, 3, 0))
                return
            local = self.next_cid
            self.next_cid += 1
            self.chans[local] = {"psm": psm, "remote": scid, "conf_in": False, "conf_out": False}
            if psm == 0x11:
                self.sig(0x03, ident, struct.pack("<HHHH", local, scid, 1, 2))  # pending: authorisation
            self.sig(0x03, ident, struct.pack("<HHHH", local, scid, 0, 0))
            self.sig_id += 1
            # Our configuration: MTU 672.
            self.sig(0x04, self.sig_id, struct.pack("<HH", scid, 0) + bytes([0x01, 2]) + struct.pack("<H", 672))
            log(f"keyboard: channel {psm:#x} opened by the host")
        elif code == 0x04:
            dcid = struct.unpack_from("<H", d)[0]
            ch = self.chans.get(dcid)
            if ch:
                ch["conf_in"] = True
                self.sig(0x05, ident, struct.pack("<HHH", ch["remote"], 0, 0))
                self.kbd_check(dcid)
        elif code == 0x05:
            scid, _flags, result = struct.unpack_from("<HHH", d)
            for local, ch in self.chans.items():
                if ch["remote"] == scid or local == scid:
                    ch["conf_out"] = result == 0
                    self.kbd_check(local)
        elif code == 0x06:
            dcid, scid = struct.unpack_from("<HH", d)
            self.chans.pop(dcid, None)
            self.sig(0x07, ident, struct.pack("<HH", dcid, scid))
        elif code == 0x0A:
            self.sig(0x0B, ident, d[:2] + b"\x01\x00")
        elif code in (0x03, 0x07, 0x0B, 0x01):
            pass
        else:
            log(f"keyboard: signalling code {code:#x}")

    def kbd_check(self, local):
        ch = self.chans[local]
        if ch["psm"] == 0x13 and ch["conf_in"] and ch["conf_out"] and not self.typed:
            self.typed = True
            log("keyboard: HID channels open")
            self.later(4.0, self.type_text)

    def sdp(self, cid, p):
        ch = self.chans[cid]
        if p[0] != 0x06:
            log(f"keyboard: SDP request {p[0]:#x} not emulated")
            return
        tid = p[1:3]
        # The record: attribute 0x0206 (HID descriptor list).
        desc = bytes([0x08, 0x22, 0x25, len(KBD_MAP)]) + KBD_MAP
        inner = bytes([0x35, len(desc)]) + desc
        lst = bytes([0x35, len(inner)]) + inner
        rec = bytes([0x09, 0x02, 0x06]) + lst
        record = bytes([0x35, len(rec)]) + rec
        lists = bytes([0x35, len(record)]) + record
        cont = p[-1]
        half = len(lists) // 2
        if cont == 0:
            part, state = lists[:half], bytes([1, 0xAA])
        else:
            part, state = lists[half:], b"\x00"
        body = struct.pack(">H", len(part)) + part + state
        log(f"keyboard: SDP answer, part {1 if cont == 0 else 2} of 2")
        self.l2cap(KBD_HANDLE, ch["remote"], b"\x07" + tid + struct.pack(">H", len(body)) + body)

    def type_text(self):
        intr = next((c for c in self.chans.values() if c["psm"] == 0x13), None)
        if intr is None or not self.kbd_conn:
            log("keyboard: nothing to type on")
            return
        log(f"keyboard: typing {self.text!r}")
        delay = 0.0
        for ch in self.text + "\n":
            usage, shift = US[ch]
            for report in (bytes([0x02 if shift else 0, 0, usage, 0, 0, 0, 0, 0]), bytes(8)):
                self.later(delay, self.l2cap, KBD_HANDLE, intr["remote"], b"\xA1\x01" + report)
                delay += 0.04

    # The mouse: LE --------------------------------------------------------------

    def mouse_connected(self):
        self.le_conn = True
        self.le_enc = False
        self.cccd = False
        log("mouse: connected")
        self.event(0x3E, bytes([0x01, 0]) + struct.pack("<HBB", MOUSE_HANDLE, 0, 1) + MOUSE + struct.pack("<HHHB", 0x18, 0, 0x1F4, 0))
        # Connection parameters a mouse likes: 7.5-15 ms.
        self.later(0.3, self.l2cap, MOUSE_HANDLE, 5, bytes([0x12, 1]) + struct.pack("<HHHHH", 8, 6, 12, 0, 300))

    def mouse_l2cap(self, cid, p):
        if cid == 4:
            self.att(p)
        elif cid == 5:
            if p[0] == 0x13:
                log(f"mouse: connection parameters {'accepted' if p[4:6] == b'\0\0' else 'refused'}")
        elif cid == 6:
            self.smp_rx(p)

    def smp_send(self, data):
        self.l2cap(MOUSE_HANDLE, 6, data)

    def smp_rx(self, p):
        s = self.smp
        code = p[0]
        if code == 0x01:
            s.clear()
            s["preq"] = p[:7]
            s["pres"] = bytes([0x02, 0x03, 0x00, 0x09, 16, 0x00, 0x01])  # no IO, bonding + SC
            log(f"mouse: pairing request {p[:7].hex()}")
            self.smp_send(s["pres"])
        elif code == 0x0C:
            x, y = int.from_bytes(p[1:33], "little"), int.from_bytes(p[33:65], "little")
            try:
                host = ec.EllipticCurvePublicNumbers(x, y, ec.SECP256R1()).public_key()
            except ValueError:
                log("mouse: the host's public key is not on the curve")
                self.smp_send(b"\x05\x0b")
                return
            priv = ec.generate_private_key(ec.SECP256R1())
            n = priv.public_key().public_numbers()
            s["pka"], s["pkb"] = x.to_bytes(32, "big"), n.x.to_bytes(32, "big")
            s["dh"] = priv.exchange(ec.ECDH(), host)
            self.smp_send(b"\x0c" + n.x.to_bytes(32, "little") + n.y.to_bytes(32, "little"))
            s["nb"] = os.urandom(16)
            cb = f4(s["pkb"], s["pka"], s["nb"], 0)
            self.smp_send(b"\x03" + rev(cb))
        elif code == 0x04:
            s["na"] = rev(p[1:17])
            self.smp_send(b"\x04" + rev(s["nb"]))
        elif code == 0x0D:
            a1 = bytes([0]) + rev(OWN)       # the host: public address
            a2 = bytes([1]) + rev(MOUSE)     # us: random static
            mackey, ltk = f5(s["dh"], s["na"], s["nb"], a1, a2)
            preq, pres = s["preq"], s["pres"]
            ea = f6(mackey, s["na"], s["nb"], bytes(16), bytes([preq[3], preq[2], preq[1]]), a1, a2)
            if rev(p[1:17]) != ea:
                log("mouse: DHKey check WRONG")
                self.smp_send(b"\x05\x0b")
                return
            eb = f6(mackey, s["nb"], s["na"], bytes(16), bytes([pres[3], pres[2], pres[1]]), a2, a1)
            self.smp_send(b"\x0d" + rev(eb))
            self.ltk = rev(ltk)
            log("mouse: Secure Connections pairing (Just Works), DHKey check ok")
        elif code == 0x05:
            log(f"mouse: the host stopped pairing (reason {p[1]:#x})")
        else:
            log(f"mouse: SMP code {code:#x}")

    def att_db(self):
        """handle -> (type, value, needs encryption)"""
        def chr_decl(props, handle, uuid):
            return bytes([props]) + struct.pack("<HH", handle, uuid)
        return {
            0x0001: (0x2800, struct.pack("<H", 0x1800), False),
            0x0002: (0x2803, chr_decl(0x02, 0x0003, 0x2A00), False),
            0x0003: (0x2A00, b"Mouse Emu", False),
            0x0010: (0x2800, struct.pack("<H", 0x1812), False),
            0x0011: (0x2803, chr_decl(0x02, 0x0012, 0x2A4A), False),
            0x0012: (0x2A4A, bytes([0x11, 0x01, 0x00, 0x02]), True),
            0x0013: (0x2803, chr_decl(0x02, 0x0014, 0x2A4B), False),
            0x0014: (0x2A4B, MOUSE_MAP, True),
            0x0015: (0x2803, chr_decl(0x12, 0x0016, 0x2A4D), False),
            0x0016: (0x2A4D, bytes(4), True),
            0x0017: (0x2902, b"\x00\x00", True),
            0x0018: (0x2908, bytes([2, 1]), True),
            0x0019: (0x2803, chr_decl(0x0A, 0x001A, 0x2A4D), False),
            0x001A: (0x2A4D, bytes(1), True),
            0x001B: (0x2908, bytes([3, 3]), True),
            0x001C: (0x2803, chr_decl(0x04, 0x001D, 0x2A4C), False),
            0x001D: (0x2A4C, bytes(1), True),
        }

    def att_send(self, data):
        self.l2cap(MOUSE_HANDLE, 4, data)

    def att_error(self, op, handle, code):
        self.att_send(struct.pack("<BBHB", 0x01, op, handle, code))

    def att(self, p):
        db = self.att_db()
        op = p[0]
        if op == 0x02:
            self.att_send(b"\x03\x17\x00")
        elif op == 0x06:  # find by type value
            start, end, typ = struct.unpack_from("<HHH", p, 1)
            value = p[7:]
            found = [h for h in sorted(db) if start <= h <= end and db[h][0] == typ and db[h][1] == value]
            if not found:
                return self.att_error(op, start, 0x0A)
            out = b"\x07"
            services = sorted(k for k in db if db[k][0] == 0x2800)
            for h in found:
                later = [k for k in services if k > h]
                out += struct.pack("<HH", h, later[0] - 1 if later else max(db))
            self.att_send(out[:23])
        elif op == 0x08:  # read by type
            start, end, typ = struct.unpack_from("<HHH", p, 1)
            found = [h for h in sorted(db) if start <= h <= end and db[h][0] == typ]
            if not found:
                return self.att_error(op, start, 0x0A)
            size = len(db[found[0]][1])
            out = bytes([0x09, 2 + size])
            for h in found:
                if len(db[h][1]) != size or len(out) + 2 + size > 23:
                    break
                out += struct.pack("<H", h) + db[h][1]
            self.att_send(out)
        elif op == 0x04:  # find information
            start, end = struct.unpack_from("<HH", p, 1)
            found = [h for h in sorted(db) if start <= h <= end]
            if not found:
                return self.att_error(op, start, 0x0A)
            out = b"\x05\x01"
            for h in found[:5]:
                out += struct.pack("<HH", h, db[h][0])
            self.att_send(out)
        elif op in (0x0A, 0x0C):  # read, read blob
            h = struct.unpack_from("<H", p, 1)[0]
            off = struct.unpack_from("<H", p, 3)[0] if op == 0x0C else 0
            if h not in db:
                return self.att_error(op, h, 0x01)
            if db[h][2] and not self.le_enc:
                log(f"mouse: read of {h:#x} on an unencrypted link: refused")
                return self.att_error(op, h, 0x05)
            v = db[h][1]
            if off > len(v):
                return self.att_error(op, h, 0x07)
            if h == 0x0014:
                log(f"mouse: report map read at {off}")
            self.att_send(bytes([op + 1]) + v[off:off + 22])
        elif op == 0x12:  # write
            h = struct.unpack_from("<H", p, 1)[0]
            if h != 0x0017:
                return self.att_error(op, h, 0x03)
            if not self.le_enc:
                return self.att_error(op, h, 0x05)
            self.cccd = p[3:5] == b"\x01\x00"
            self.att_send(b"\x13")
            log(f"mouse: notifications {'on' if self.cccd else 'off'}")
            if self.cccd and not self.moved:
                self.moved = True
                self.later(3.0, self.move)
        elif op & 0x01 or op in (0x1E,):
            pass
        else:
            self.att_error(op, 0, 0x06)

    def move(self):
        if not (self.le_conn and self.le_enc and self.cccd):
            log("mouse: not subscribed, no moves")
            return
        log("mouse: moving 10 times by (10, 5), then the left button down")
        for i in range(10):
            self.later(0.05 * i, self.att_send, b"\x1b" + struct.pack("<H", 0x0016) + bytes([0, 10, 5, 0]))
        self.later(0.6, self.att_send, b"\x1b" + struct.pack("<H", 0x0016) + bytes([1, 0, 0, 0]))


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--socket", required=True)
    ap.add_argument("--firmware", required=True, help="the folder with rtl8852bu_fw.bin and rtl8852bu_config.bin")
    ap.add_argument("--text", default="write sys:/home/bt.txt ciao dal bluetooth")
    ap.add_argument("--intel", help="an Intel ibt-0041-0041.sfi: be an AX210 in its bootloader; ibt-19-0-4.sfi: an AX201, ibt-20-1-3.sfi: an AX200")
    ap.add_argument("--intel-refuse", action="store_true", help="refuse the first download, to see the driver reset the chip")
    ap.add_argument("--mediatek", help="a BT_RAM_CODE_MT7922_1_1_hdr.bin: be an MT7922 without firmware")
    ap.add_argument("--qca", help="the qca firmware folder: be a QCA6174 (ROME 3.2) without its patch")
    a = ap.parse_args()
    if a.intel:
        global VID, PID, DEVICE_DESC
        name = os.path.basename(a.intel).split(".")[0].split("-")[1:]
        legacy = tuple(int(n) for n in name) if len(name) == 3 else None
        chip, pid = {None: ("AX210", 0x0032), 19: ("AX201", 0x0026), 20: ("AX200", 0x0029)}[legacy and legacy[0]]
        VID, PID = 0x8087, pid
        DEVICE_DESC = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xE0, 0x01, 0x01, 64, VID, PID, 0x0000, 1, 2, 3, 1)
        STRINGS[1] = "Intel Corp."
    if a.mediatek:
        VID, PID = 0x0489, 0xE0D8
        DEVICE_DESC = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xE0, 0x01, 0x01, 64, VID, PID, 0x0100, 1, 2, 3, 1)
        STRINGS[1] = "MediaTek Inc."
    if a.qca:
        VID, PID = 0x0CF3, 0xE300
        DEVICE_DESC = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xE0, 0x01, 0x01, 64, VID, PID, 0x0001, 1, 2, 3, 1)
        STRINGS[1] = "Qualcomm Atheros"
    fw = open(os.path.join(a.firmware, "rtl8852bu_fw.bin"), "rb").read()
    config = open(os.path.join(a.firmware, "rtl8852bu_config.bin"), "rb").read()
    expected = rtl_patch(fw, 1) + config
    log(f"firmware: the patch for ROM version 1 is {len(expected)} bytes")
    if os.path.exists(a.socket):
        os.remove(a.socket)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(a.socket)
    srv.listen(1)
    log(f"waiting for QEMU on {a.socket}")
    conn, _ = srv.accept()
    ctrl = Controller(fw, config, a.text)
    if a.intel:
        ifw = open(a.intel, "rb").read()
        ctrl.intel = {"fw": ifw, "boot": True, "sends": [], "ddc": 0, "running": (0, 0, 0), "legacy": legacy, "refuse": a.intel_refuse}
        # Write Boot Params in the command buffer: the boot address and version.
        q = 644 if legacy else 964
        while q + 3 <= len(ifw):
            op, n = struct.unpack_from("<HB", ifw, q)
            if op == 0xFC0E:
                ctrl.intel["boot_addr"] = struct.unpack_from("<I", ifw, q + 3)[0]
                ctrl.intel["file_ver"] = tuple(ifw[q + 7:q + 10])
                break
            q += 3 + n
        log(f"Intel {chip} in its bootloader, firmware {len(ifw)} bytes, boot address {ctrl.intel['boot_addr']:#x}")
    if a.mediatek:
        mfw = open(a.mediatek, "rb").read()
        secs = []
        for i in range(struct.unpack_from("<I", mfw, 44)[0]):
            m = 96 + 64 * i
            off, size = struct.unpack_from("<I", mfw, m + 4)[0], struct.unpack_from("<I", mfw, m + 16)[0]
            if size:
                secs.append((mfw[m + 12:m + 64], mfw[off:off + size]))
        ctrl.mtk = {"fw": mfw, "sections": secs, "next": 0, "events": [], "on": False, "data": b"", "pieces": 0}
        log(f"MediaTek MT7922 without firmware, file {len(mfw)} bytes, {len(secs)} sections to load")
    if a.qca:
        files = [(n, open(os.path.join(a.qca, n), "rb").read(), h) for n, h in (("rampatch_usb_00000302.bin", 28), ("nvm_usb_00000302.bin", 4))]
        ctrl.qca = {"files": files, "done": 0, "file": None, "got": b"", "pieces": 0, "reset": False}
        log(f"Qualcomm QCA6174 ROME 3.2 without its patch: {len(files[0][1])} + {len(files[1][1])} bytes to load")
    try:
        Redir(conn, ctrl).run()
    except (EOFError, ConnectionResetError, BrokenPipeError):
        log("QEMU went away")
    os._exit(0)


if __name__ == "__main__":
    main()
