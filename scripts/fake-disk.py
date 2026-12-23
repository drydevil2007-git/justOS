#!/usr/bin/env python3
"""Makes a disk file for installing justOS on in QEMU, with a made-up
Windows on it (only the partition tables and the boot sectors: what the
installer reads to say what a disk holds). Sparse: only those sectors are
written.

Usage: scripts/fake-disk.py <file> <size> empty|mbr|gpt|gpt-free [<sector>]
  empty  nothing on it
  mbr    an MBR with one NTFS partition (type 0x07) from 1 MiB to the end
  gpt    a GPT: an EFI system partition (FAT32, 100 MiB) and a Windows one
         (Microsoft basic data, NTFS) to the end; with the protective MBR
         and the backup table
  gpt-free  the same with a real FAT32 in the EFI partition, holding
         EFI/MICROSFT/BOOT/BOOTMGFW.EFI (four sectors, see esp_file()), and a
         Windows partition of 600 MiB: the rest of the disk is free (as
         after shrinking C:), for installing next to it
<size> as truncate takes it: 3G, 256M... <sector>: the disk's sector size,
512 (as given) or 4096 (the EFI partition is then of 300 MiB, as FAT32 needs).
"""
import os
import struct
import subprocess
import sys
import uuid
import zlib

path, size, kind = sys.argv[1:4]
SS = int(sys.argv[4]) if len(sys.argv) > 4 else 512
MIB = (1 << 20) // SS
if os.path.exists(path):
    os.remove(path)
subprocess.run(["truncate", "-s", size, path], check=True)
if kind not in ("empty", "mbr", "gpt", "gpt-free"):
    raise SystemExit(f"{kind}: empty, mbr or gpt")
f = open(path, "r+b")
f.seek(0, 2)
sectors = f.tell() // SS


def put(lba, data):
    f.seek(lba * SS)
    f.write(data)


def esp_file():
    """The made-up Windows boot manager's bytes."""
    return b"MZ" + bytes((i * 13 + 7) & 0xFF for i in range(2, 4 * SS))


def fat32(first, count):
    """A FAT32 volume at sector `first`, `count` sectors, one sector a
    cluster, as Windows formats a small EFI partition: the root (cluster
    2), EFI (3), MICROSFT (4), BOOT (5) and BOOTMGFW.EFI (6 to 9)."""
    reserved, fats = 32, 2
    fatsz = 1
    while True:
        clusters = count - reserved - fats * fatsz
        need = (clusters + 2) * 4 // SS + 1
        if need <= fatsz:
            break
        fatsz = need
    data = reserved + fats * fatsz
    b = bytearray(SS)
    b[0:3] = b"\xeb\x58\x90"
    b[3:11] = b"MSDOS5.0"
    struct.pack_into("<HBHBHHBHHHII", b, 11, SS, 1, reserved, fats, 0, 0, 0xF8, 0, 63, 255, first, count)
    struct.pack_into("<IHHIHH", b, 36, fatsz, 0, 0, 2, 1, 6)
    struct.pack_into("<BBBI11s8s", b, 64, 0x80, 0, 0x29, 0x1234ABCD, b"NO NAME    ", b"FAT32   ")
    b[510:512] = b"\x55\xaa"
    put(first, bytes(b))
    put(first + 6, bytes(b))
    info = bytearray(SS)
    struct.pack_into("<I", info, 0, 0x41615252)
    struct.pack_into("<III", info, 484, 0x61417272, clusters - 8, 10)
    struct.pack_into("<I", info, 508, 0xAA550000)
    put(first + 1, bytes(info))
    table = [0x0FFFFFF8, 0x0FFFFFFF, 0x0FFFFFFF, 0x0FFFFFFF, 0x0FFFFFFF, 0x0FFFFFFF, 7, 8, 9, 0x0FFFFFFF]
    raw = struct.pack(f"<{len(table)}I", *table).ljust(SS, b"\0")
    for i in range(fats):
        put(first + reserved + i * fatsz, raw)

    def entry(name, attr, cluster, size=0):
        return struct.pack("<11sBBBHHHHHHHI", name, attr, 0, 0, 0, 0x5A21, 0x5A21, cluster >> 16, 0, 0x5A21, cluster & 0xFFFF, size)

    def folder(cluster, parent, inner):
        body = entry(b".          ", 0x10, cluster) + entry(b"..         ", 0x10, parent) + inner
        put(first + data + cluster - 2, body.ljust(SS, b"\0"))

    put(first + data, entry(b"NO NAME    ", 0x08, 0).ljust(32, b"\0") + entry(b"EFI        ", 0x10, 3) + bytes(SS - 64))
    folder(3, 0, entry(b"MICROSFT   ", 0x10, 4))
    folder(4, 3, entry(b"BOOT       ", 0x10, 5))
    folder(5, 4, entry(b"BOOTMGFWEFI", 0x20, 6, 4 * SS))
    put(first + data + 4, esp_file())


def boot_sector(oem, extra=b""):
    b = bytearray(SS)
    b[0:3] = b"\xeb\x52\x90"
    b[3:11] = oem
    b[11:13] = struct.pack("<H", SS)
    b[0x47:0x47 + len(extra)] = extra
    b[510:512] = b"\x55\xaa"
    return bytes(b)


ntfs = boot_sector(b"NTFS    ")
if kind == "mbr":
    mbr = bytearray(SS)
    mbr[0x1B8:0x1BC] = struct.pack("<I", 0x1234ABCD)
    mbr[0x1BE:0x1CE] = bytes([0x80, 0, 0, 0, 0x07, 0, 0, 0]) + struct.pack("<II", MIB, sectors - MIB)
    mbr[510:512] = b"\x55\xaa"
    put(0, mbr)
    put(MIB, ntfs)
elif kind in ("gpt", "gpt-free"):
    fat = boot_sector(b"MSDOS5.0", b"NO NAME    FAT32   ")
    esp_first, esp_last = MIB, MIB + (100 if SS == 512 else 300) * MIB - 1
    # The table's sectors.
    TABLE = 128 * 128 // SS
    win_first, win_last = esp_last + 1, sectors - TABLE - 2
    if kind == "gpt-free":
        win_last = win_first + 600 * MIB - 1

    def entry(type_guid, first, last, name):
        return (uuid.UUID(type_guid).bytes_le + uuid.uuid4().bytes_le + struct.pack("<QQQ", first, last, 0)
                + name.encode("utf-16-le").ljust(72, b"\0"))

    entries = entry("C12A7328-F81F-11D2-BA4B-00A0C93EC93B", esp_first, esp_last, "EFI system partition")
    entries += entry("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", win_first, win_last, "Basic data partition")
    entries = entries.ljust(128 * 128, b"\0")

    def header(this, other, table):
        h = bytearray(struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, this, other, 2 + TABLE, sectors - TABLE - 2,
                                  uuid.uuid4().bytes_le, table, 128, 128, zlib.crc32(entries)))
        h[16:20] = struct.pack("<I", zlib.crc32(bytes(h)))
        return bytes(h).ljust(SS, b"\0")

    mbr = bytearray(SS)
    mbr[0x1BE:0x1CE] = bytes([0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF]) + struct.pack("<II", 1, min(sectors - 1, 0xFFFFFFFF))
    mbr[510:512] = b"\x55\xaa"
    put(0, mbr)
    put(1, header(1, sectors - 1, 2))
    put(2, entries)
    put(sectors - TABLE - 1, entries)
    put(sectors - 1, header(sectors - 1, 1, sectors - TABLE - 1))
    if kind == "gpt-free":
        fat32(esp_first, esp_last - esp_first + 1)
    else:
        put(esp_first, fat)
    put(win_first, ntfs)
f.close()
