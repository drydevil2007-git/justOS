#!/usr/bin/env python3
"""Writes src/dcn_regs.rs: the display engine's registers that src/dcn*.rs and dmub.rs use.

    gen/dcn_regs.py DCN DCE > src/dcn_regs.rs

DCN and DCE hold Linux's register headers (drivers/gpu/drm/amd/include/asic_reg,
folders dcn and dce, MIT licensed). What a version does not have is listed on standard error.
"""
import os, re, sys

HERE = os.path.dirname(os.path.abspath(__file__))
VERSIONS = ["1_0", "2_0_0", "2_1_0", "3_0_0", "3_0_1", "3_0_2", "3_0_3",
            "3_1_2", "3_1_4", "3_1_5", "3_1_6", "3_2_0", "3_2_1", "3_5_0"]
# The engines before DCN.
OLD = ["DCE_12_0", "DCE_11_2", "DCE_11_0", "DCE_10_0", "DCE_8_0", "DCE_6_0"]
# What they call otherwise.
ALIAS = {"OTG0_PIXEL_RATE_CNTL": "CRTC0_PIXEL_RATE_CNTL",
         "CRTC0_CRTC_MASTER_UPDATE_MODE": "CRTC0_MASTER_UPDATE_MODE",
         "CRTC0_CRTC_MASTER_UPDATE_LOCK": "CRTC0_MASTER_UPDATE_LOCK",
         "DCFE0_DCFE_CLOCK_CONTROL": "CRTC0_CRTC_DCFE_CLOCK_CONTROL",
         "HPD0_DC_HPD_CONTROL": "DC_HPD1_CONTROL",
         "HPD0_DC_HPD_INT_STATUS": "DC_HPD1_INT_STATUS"}
FIELD_ALIAS = {"DCFE_CLOCK_ENABLE": "CRTC_DCFE_CLOCK_ENABLE", "DC_HPD_EN": "DC_HPD1_EN", "DC_HPD_SENSE": "DC_HPD1_SENSE"}
# Left out of the headers; from Linux's dcn31_resource.h (segment, offset).
EXTRA = {"3_1_2": {"PHYPLLF_PIXCLK_RESYNC_CNTL": (1, 0x7e), "PHYPLLG_PIXCLK_RESYNC_CNTL": (1, 0x5f)}}
SOURCES = ["dcn.rs", "dcn_out.rs", "hub.rs", "dmub.rs", "dce.rs", "audio.rs"]


def used():
    """The registers the macros name, with every word that may be a field."""
    regs = {}
    for name in SOURCES:
        s = re.sub(r"//.*", "", open(os.path.join(HERE, "../src", name)).read())
        for m in re.finditer(r"\b(?:set|put|nth|get|rd|wr|wait|has|addr)!\(\s*[\w.]+,\s*([A-Z]\w+)\[", s):
            at, depth = m.end(), 1
            while depth:
                depth += {"(": 1, ")": -1}.get(s[at], 0)
                at += 1
            regs.setdefault(m[1], set()).update(re.findall(r"\b[A-Z][A-Za-z0-9_]{1,}\b", s[m.end():at]))
    return dict(sorted(regs.items()))


def headers(d, v):
    off, seg, fields = {}, {}, {}
    name = f"{d}/{v.lower() if v in OLD else 'dcn_' + v}"
    flat = os.path.exists(name + "_d.h")
    for l in open(name + ("_d.h" if flat else "_offset.h")):
        m = re.match(r"#define (?:mm|reg)(\w+?)(_BASE_IDX)?\s+(\w+)", l)
        if m:
            (seg if m[2] else off)[m[1]] = int(m[3], 0)
    for l in open(name + "_sh_mask.h"):
        m = re.match(r"#define\s+(\w+?)__(\w+?)(__SHIFT|_MASK)\s+(\w+)", l)
        if m:
            f = fields.setdefault(m[1], {}).setdefault(m[2], [0, 0])
            f[m[3] == "_MASK"] = int(m[4].rstrip("L"), 16)
    for r, (s, o) in EXTRA.get(v, {}).items():
        seg[r], off[r] = s, o
    if flat:
        seg = dict.fromkeys(off, 0)
    if v in OLD:
        for r, o in ALIAS.items():
            if o not in off:
                continue
            for new, old in zip(instances(r), instances(o)):
                if old in off:
                    off[new], seg[new] = off[old], seg[old]
            f = fields[r] = dict(fields.get(o) or fields[o.split("0_", 1)[1]])
            for new, old in FIELD_ALIAS.items():
                if old in f:
                    f[new] = f[old]
    # From DCN 3.0 the audio formatter is a block of its own, one to a front end.
    for r in used():
        if re.match(r"DIG0_AFMT_(AUDIO|60958|MEM|INFOFRAME)", r) and r not in off and "AFMT0" + r[4:] in off:
            for new, old in zip(instances(r), instances("AFMT0" + r[4:])):
                if old in off:
                    off[new], seg[new] = off[old], seg[old]
            fields[r] = fields["AFMT0" + r[4:]]
    return off, seg, fields


def instances(r):
    if r.startswith("AZF0ENDPOINT0_"):
        return [f"AZF0ENDPOINT{i}{r[13:]}" for i in range(8)]
    if r.startswith("D1VGA_"):
        return [f"D{i}{r[2:]}" for i in range(1, 7)]
    if "DDC1_" in r:
        return [r.replace("DDC1_", f"DDC{i}_", 1) for i in range(1, 7)]
    if r.startswith("DC_HPD1_"):
        return [f"DC_HPD{i}_{r[8:]}" for i in range(1, 7)]
    if r.startswith("PHYPLLA_"):
        return ["PHYPLL" + c + r[7:] for c in "ABCDEFG"]
    if r.startswith("SYMCLKA_"):
        return ["SYMCLK" + c + r[7:] for c in "ABCDE"]
    if r.startswith("CURSOR0_0_"):
        return [f"CURSOR0_{i}_{r[10:]}" for i in range(12)]
    if "0" in r:
        a, b = r.split("0", 1)
        return [f"{a}{i}{b}" for i in range(12)]
    return [r]


def field(h, r, f):
    """Shift and mask; the old headers often leave the instance out."""
    for name in (r, re.sub(r"^[A-Z_]+0_", "", r)):
        if f in h[2].get(name, {}):
            return h[2][name][f]
    return 0, 0


def main():
    regs, all_ = used(), VERSIONS + OLD
    heads = {v: headers(sys.argv[1 + (v in OLD)], v) for v in all_}
    out, slots = [], []
    for i, (r, words) in enumerate(regs.items()):
        known = [f for f in sorted(words) if any(field(h, r, f)[1] for h in heads.values())]
        body = [f"    pub const REG: usize = {i};"]
        for f in known:
            body.append(f"    pub const {f}: usize = {len(slots)};")
            slots.append((r, f))
        out.append(f"pub mod {r} {{\n" + "\n".join(body) + "\n}")
    print("//! The registers of AMD's display engine (DCN, and DCE before it) that `dcn.rs`,\n"
          "//! `dcn_out.rs`, `hub.rs`, `dmub.rs`, `dce.rs` and `audio.rs` use, in each version. Written by gen/dcn_regs.py from Linux's register\n"
          "//! headers (MIT licensed): do not edit.\n\n"
          "#![allow(non_snake_case, non_upper_case_globals)]\n\n"
          "/// One version of the display engine.\npub struct Version {\n"
          "    pub name: &'static str,\n"
          "    /// Each register's instances: base segment << 24 | offset, 0 for none.\n"
          "    pub regs: [&'static [u32]; REGS],\n"
          "    /// Each field: shift | width << 8, 0 for none.\n    pub fields: [u16; FIELDS],\n}\n")
    print(f"pub const REGS: usize = {len(regs)};\npub const FIELDS: usize = {len(slots)};\n")
    print("\n".join(out))
    for v in all_:
        off, seg, fields = heads[v]
        rows, none = [], []
        for r in regs:
            l = [(seg[n] << 24 | off[n]) if n in off else 0 for n in instances(r)]
            while l and not l[-1]:
                l.pop()
            if not l:
                none.append(r)
            rows.append("&[" + ", ".join(f"{x:#x}" for x in l) + "]")
        vals = []
        for r, f in slots:
            s, m = field(heads[v], r, f)
            if m and bin(m >> s).count("1") != (m >> s).bit_length():
                sys.exit(f"{v} {r}.{f}: odd mask {m:#x}")
            if not m and r not in none:
                none.append(f"{r}.{f}")
            vals.append(s | bin(m).count("1") << 8)
        static, name = (v, v.replace("_", " ", 1).replace("_", ".")) if v in OLD else ("DCN_" + v, v.replace("_", "."))
        print(f"\npub static {static}: Version = Version {{\n    name: \"{name}\",\n    regs: [")
        print("\n".join(f"        {x}," for x in rows))
        print("    ],\n    fields: [")
        for i in range(0, len(vals), 16):
            print("        " + ", ".join(hex(x) for x in vals[i:i + 16]) + ",")
        print("    ],\n};")
        print(f"{v} has no: {' '.join(none)}\n", file=sys.stderr)


main()
