#!/usr/bin/env python3
"""Regenerates the DER certificates for the X.509 extension tests.

Needs the `openssl` command. CA certificates are signed by the same
long-lived test keys as ../ca.pem and ../int.pem; the other keys are
temporary. Only the .der files are written here (the tests include those).

Usage: python3 system/libs/justtls/tests/data/x509/generate.py
"""
import os
import subprocess
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.path.dirname(HERE)
LEAF_KEY = os.path.join(DATA, "leaf.key")
INT_PEM = os.path.join(DATA, "int.pem")
INT_KEY = os.path.join(DATA, "int.key")
CA_PEM = os.path.join(DATA, "ca.pem")
CA_KEY = os.path.join(DATA, "ca.key")

DAYS = "3650"
LEAF_EXT = """\
basicConstraints = critical, CA:FALSE
subjectAltName = DNS:localhost, IP:127.0.0.1
"""
CA_EXT = "basicConstraints = critical, CA:TRUE\nkeyUsage = critical, keyCertSign\n"
LEAF_AUTH = LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = serverAuth\n"


def run(work, *args):
    subprocess.run(args, cwd=work, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def make_key(work, label):
    path = os.path.join(work, label + ".key")
    run(work, "openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", path)
    return path


def issue(work, name, subject, issuer_pem, issuer_key, extensions, keyfile, digest="sha256", serial=1):
    req = os.path.join(work, name + ".csr")
    run(work, "openssl", "req", "-new", "-key", keyfile, "-subj", "/CN=" + subject, "-out", req)
    ext = os.path.join(work, name + ".ext")
    with open(ext, "w") as f:
        f.write(extensions)
    pem = os.path.join(work, name + ".pem")
    run(
        work,
        "openssl",
        "x509",
        "-req",
        "-in",
        req,
        "-CA",
        issuer_pem,
        "-CAkey",
        issuer_key,
        "-set_serial",
        str(serial),
        "-days",
        DAYS,
        "-" + digest,
        "-extfile",
        ext,
        "-out",
        pem,
    )
    run(work, "openssl", "x509", "-in", pem, "-outform", "der", "-out", os.path.join(HERE, name + ".der"))
    return pem


def der(tag, body):
    n = len(body)
    if n < 0x80:
        head = bytes([tag, n])
    else:
        b = n.to_bytes((n.bit_length() + 7) // 8, "big")
        head = bytes([tag, 0x80 | len(b)]) + b
    return head + body


def tlv_end(b, i):
    """End offset of the TLV starting at i."""
    l0 = b[i + 1]
    if l0 < 0x80:
        return i + 2 + l0
    n = l0 & 0x7F
    return i + 2 + n + int.from_bytes(b[i + 2 : i + 2 + n], "big")


def ext_parts(der_bytes, oid):
    """(critical flag offset or None, extnValue contents start, extnValue end)."""
    find = der(0x06, oid)
    p = der_bytes.find(find)
    assert p >= 0, "extension not found"
    i = p + len(find)
    critical = None
    if der_bytes[i] == 0x01:
        assert der_bytes[i + 1] == 1
        critical = i + 2
        i += 3
    assert der_bytes[i] == 0x04, "extnValue is not an OCTET STRING"
    end = tlv_end(der_bytes, i)
    l0 = der_bytes[i + 1]
    start = i + 2 if l0 < 0x80 else i + 2 + (l0 & 0x7F)
    return critical, start, end


def main():
    with tempfile.TemporaryDirectory() as work:
        keys = {
            "pl0": make_key(work, "pl0"),
            "pl1": make_key(work, "pl1"),
            "pl0_sub": make_key(work, "pl0_sub"),
            "pl1_sub": make_key(work, "pl1_sub"),
            "pl1_sub2": make_key(work, "pl1_sub2"),
            "self": make_key(work, "self"),
            "nokcs": make_key(work, "nokcs"),
            "clientca": make_key(work, "clientca"),
        }

        def ca(name, subject, issuer_pem, issuer_key, key, extensions, serial, digest="sha256"):
            return issue(work, name, subject, issuer_pem, issuer_key, extensions, keys[key], digest, serial)

        # --- pathLenConstraint, CA keyUsage and CA extendedKeyUsage ---
        pl0 = ca("pl0_ca", "PathLen 0 CA", CA_PEM, CA_KEY, "pl0",
                 "basicConstraints = critical, CA:TRUE, pathlen:0\nkeyUsage = critical, keyCertSign, cRLSign\n", 0x2001, "sha384")
        pl1 = ca("pl1_ca", "PathLen 1 CA", CA_PEM, CA_KEY, "pl1",
                 "basicConstraints = critical, CA:TRUE, pathlen:1\nkeyUsage = critical, keyCertSign, cRLSign\n", 0x2002, "sha384")
        nokcs = ca("nokcs_ca", "No KeyCertSign CA", CA_PEM, CA_KEY, "nokcs",
                   "basicConstraints = critical, CA:TRUE\nkeyUsage = critical, digitalSignature, cRLSign\n", 0x2003, "sha384")
        clientca = ca("clientca", "Client Only CA", CA_PEM, CA_KEY, "clientca",
                      "basicConstraints = critical, CA:TRUE\nkeyUsage = critical, keyCertSign, cRLSign\nextendedKeyUsage = clientAuth\n", 0x2004, "sha384")

        pl0_sub = ca("pl0_subca", "PathLen 0 Sub CA", pl0, keys["pl0"], "pl0_sub", CA_EXT, 0x2101)
        pl1_sub = ca("pl1_subca", "PathLen 1 Sub CA", pl1, keys["pl1"], "pl1_sub", CA_EXT, 0x2102)
        pl1_sub2 = ca("pl1_subca2", "PathLen 1 Sub CA 2", pl1_sub, keys["pl1_sub"], "pl1_sub2", CA_EXT, 0x2103)
        # Same subject as pl0_ca (its issuer): a self-issued CA for key rollover.
        selfca = ca("selfca", "PathLen 0 CA", pl0, keys["pl0"], "self", CA_EXT, 0x2104)

        def leaf(name, issuer_pem, issuer_key, extensions, serial):
            return issue(work, name, "localhost", issuer_pem, issuer_key, extensions, LEAF_KEY, "sha256", serial)

        leaf("pl0_leaf", pl0, keys["pl0"], LEAF_AUTH, 0x2201)
        leaf("pl0_sub_leaf", pl0_sub, keys["pl0_sub"], LEAF_AUTH, 0x2202)
        leaf("pl1_leaf", pl1_sub, keys["pl1_sub"], LEAF_AUTH, 0x2203)
        leaf("pl1_leaf2", pl1_sub2, keys["pl1_sub2"], LEAF_AUTH, 0x2204)
        leaf("self_leaf", selfca, keys["self"], LEAF_AUTH, 0x2205)
        leaf("nokcs_leaf", nokcs, keys["nokcs"], LEAF_AUTH, 0x2206)
        leaf("clientca_leaf", clientca, keys["clientca"], LEAF_AUTH, 0x2207)

        # --- leaf keyUsage / extendedKeyUsage variants, under the existing int ---
        leaf("leaf_ku_keyenc", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, keyEncipherment\nextendedKeyUsage = serverAuth\n", 0x2301)
        leaf("leaf_ok", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = serverAuth, clientAuth\n", 0x2302)
        leaf("leaf_eku_client", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = clientAuth\n", 0x2303)
        leaf("leaf_eku_any", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = 2.5.29.37.0\n", 0x2304)
        leaf("leaf_eku_crit_server", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = critical, serverAuth\n", 0x2305)
        leaf("leaf_unknown_crit", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = serverAuth\n1.2.3.4.5 = critical, ASN1:NULL\n", 0x2306)
        leaf("leaf_unknown_noncrit", INT_PEM, INT_KEY,
             LEAF_EXT + "keyUsage = critical, digitalSignature\nextendedKeyUsage = serverAuth\n1.2.3.4.5 = ASN1:NULL\n", 0x2307)

    # --- malformed DER, derived from the good certificates above ---
    def load(name):
        with open(os.path.join(HERE, name + ".der"), "rb") as f:
            return f.read()

    def store(name, b):
        with open(os.path.join(HERE, name + ".der"), "wb") as f:
            f.write(b)

    def patch(name, src, oid, pick, check, new):
        b = bytearray(load(src))
        critical, start, end = ext_parts(b, oid)
        i = pick(critical, start, end)
        assert check(b, i), name
        b[i] = new
        store(name, b)

    ku = bytes([0x55, 0x1D, 0x0F])
    bc = bytes([0x55, 0x1D, 0x13])

    # keyUsage BIT STRING with 8 unused bits (only 0..7 are allowed).
    patch("bad_key_usage", "leaf_ok", ku, lambda c, s, e: s + 2, lambda b, i: b[i] == 0x07, 0x08)
    # keyUsage critical BOOLEAN encoded as 0x01 instead of DER's 0xFF.
    patch("bad_critical_flag", "leaf_ok", ku, lambda c, s, e: c, lambda b, i: b[i] == 0xFF, 0x01)
    # basicConstraints pathLenConstraint = -1 (negative).
    patch("bad_path_len", "pl0_ca", bc, lambda c, s, e: e - 1, lambda b, i: b[i] == 0x00, 0xFF)

    print("wrote fixtures to", HERE)


if __name__ == "__main__":
    main()
