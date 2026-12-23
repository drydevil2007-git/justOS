#!/usr/bin/env python3
"""Puts the first partition of a disk image 2.5 TB inside a new, sparse 3 TB
disk with a GPT, for test-drivers.sh: hugedisk.py STICK.img HUGE.img"""
import struct
import sys
import uuid
import zlib

SECTORS = 3 * 2**40 // 512
START = 5 * 2**30  # in sectors: more than 32 bits hold

stick = open(sys.argv[1], "rb").read()
if stick[512:520] == b"EFI PART":
    at = struct.unpack_from("<Q", stick, 512 + 72)[0] * 512
    first, last = struct.unpack_from("<QQ", stick, at + 32)
    size = last - first + 1
else:
    first, size = struct.unpack_from("<II", stick, 446 + 8)
data = stick[first * 512 : (first + size) * 512]

linux = uuid.UUID("0FC63DAF-8483-4772-8E79-3D69D8477DE4").bytes_le
entries = (linux + bytes(range(16)) + struct.pack("<QQQ", START, START + size - 1, 0)).ljust(128 * 128, b"\0")


def header(mine, other, table):
    h = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, mine, other, 34, SECTORS - 34,
                    bytes(range(16, 32)), table, 128, 128, zlib.crc32(entries))
    return h[:16] + struct.pack("<I", zlib.crc32(h)) + h[20:]


with open(sys.argv[2], "wb") as f:
    f.truncate(SECTORS * 512)
    f.seek(446)
    f.write(struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff\xff\xff", 1, 0xFFFFFFFF))
    f.seek(510)
    f.write(b"\x55\xaa" + header(1, SECTORS - 1, 2))
    f.seek(1024)
    f.write(entries)
    f.seek((SECTORS - 33) * 512)
    f.write(entries + header(SECTORS - 1, 1, SECTORS - 33))
    for i in range(0, len(data), 1 << 16):
        if any(data[i : i + (1 << 16)]):
            f.seek(START * 512 + i)
            f.write(data[i : i + (1 << 16)])
