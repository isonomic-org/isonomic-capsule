# Copyright 2026 Anud Inc.
# SPDX-License-Identifier: AGPL-3.0-or-later

"""Write the starting inputs of the fuzz targets into corpus/<target>/.

Run it from anywhere: python3 -I fuzz/seeds.py. Each input is named by its
SHA-1, as the fuzzer names what it finds, so running it again adds nothing
twice. Every input is small and none is a program.
"""

import gzip
import hashlib
import io
import os
import struct
import tarfile

HERE = os.path.dirname(os.path.abspath(__file__))


def put(target, data):
    folder = os.path.join(HERE, "corpus", target)
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, hashlib.sha1(data).hexdigest()), "wb") as f:
        f.write(data)


PATHS = [
    "",
    "notes.md",
    "a/b/deep.txt",
    "a/../notes.md",
    "../outside/dir/secret.txt",
    "../Fx/secret.txt",
    ".git/config",
    "a/.GIT",
    ".G\u0131t/hooks",
    ".Hg/store",
    "a/AGENTS.md",
    "a/AGENT\u017f.MD",
    "agents.override.md",
    "\u00fc/\u00f1.txt",
    "a/b/",
    "./a/./b/.",
    "a\\b",
    "a\0b",
    "~/x",
    "C:/x",
    "/etc/passwd",
    "a//b///deep.txt",
    "notes.md/x",
]


def names():
    for path in PATHS:
        put("files_names", b"\0" * 8 + ("F/" + path).encode())
        put("files_names", b"\xff" * 8 + path.encode())


def walks():
    # Structured inputs are read from raw bytes; text is a fair start.
    for path in PATHS:
        put("files_walk", path.encode())
    put("files_walk", b"\x01\x05link\x00../outside\x01\x05link/dir")


def tar(entries, fmt=tarfile.GNU_FORMAT):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w", format=fmt) as t:
        for name, kind, extra in entries:
            info = tarfile.TarInfo(name)
            info.mtime = 0
            data = b""
            if kind == "file":
                data = extra.encode()
                info.size = len(data)
            elif kind == "dir":
                info.type = tarfile.DIRTYPE
                info.mode = 0o755 if extra is None else extra
            elif kind == "sym":
                info.type = tarfile.SYMTYPE
                info.linkname = extra
            elif kind == "hard":
                info.type = tarfile.LNKTYPE
                info.linkname = extra
            elif kind == "fifo":
                info.type = tarfile.FIFOTYPE
            t.addfile(info, io.BytesIO(data) if data else None)
    return out.getvalue()


ARCHIVES = [
    [("a.txt", "file", "a")],
    [("d", "dir", None), ("d/a.txt", "file", "a"), ("d/e", "dir", None)],
    [("d", "dir", None), ("d/f", "file", "f"), ("d/l", "sym", "f")],
    [("d", "dir", None), ("d/up", "sym", "../d/f"), ("d/f", "file", "f")],
    [("out", "sym", "../beside.txt")],
    [("d", "dir", None), ("d/out", "sym", "../../x")],
    [("abs", "sym", "/etc/passwd")],
    [("/abs.txt", "file", "x")],
    [("../up.txt", "file", "x")],
    [("d/../../up.txt", "file", "x")],
    [("f", "file", "f"), ("h", "hard", "f")],
    [("h", "hard", "missing")],
    [("h", "hard", "../beside.txt")],
    [("l", "sym", "."), ("l/x.txt", "file", "x")],
    [("x.txt", "file", "x"), ("l", "sym", "d"), ("d", "dir", None)],
    [("p", "fifo", None)],
    [("ro", "dir", 0o500), ("ro/x.txt", "file", "x")],
    [("ro", "dir", 0o000), ("bad", "sym", "/")],
    [("./", "dir", None), ("./x.txt", "file", "x")],
    [("\u00fc/\u00f1.txt", "file", "x")],
    [("L" * 120 + "/x.txt", "file", "x")],
]


def archives():
    for entries in ARCHIVES:
        raw = tar(entries)
        put("unpack", b"\0" + gzip.compress(raw, mtime=0))
        put("unpack", b"\1" + raw)
    raw = tar(ARCHIVES[1], tarfile.PAX_FORMAT)
    put("unpack", b"\1" + raw)
    whole = gzip.compress(tar(ARCHIVES[0]), mtime=0)
    put("unpack", b"\0" + whole[: len(whole) // 2])
    put("unpack", b"\0" + whole[:-4] + b"\0\0\0\0")
    put("unpack", b"\0not an archive")
    put("unpack", b"\1" + b"\0" * 1024)


def le(*words):
    return b"".join(struct.pack("<I", w) for w in words)


def be(*words):
    return b"".join(struct.pack(">I", w) for w in words)


def thin(cpu, minos):
    head = le(0xFEEDFACF, cpu, 0, 2, 1, 24, 0, 0)
    return head + le(0x32, 24, 1, minos, minos, 0)


def macho():
    arm, x86 = 0x0100000C, 0x01000007
    put("macho", le(0xFEEDFACF, arm) + bytes(24))
    put("macho", le(0xFEEDFACE, 7) + bytes(20))
    put("macho", be(0xFEEDFACF, x86) + bytes(24))
    put("macho", thin(arm, 13 << 16 | 3 << 8))
    put("macho", le(0xFEEDFACF, x86, 0, 1, 1, 16, 0, 0) + le(0x24, 16, 11 << 16, 0))
    slices = [thin(arm, 26 << 16), thin(x86, 12 << 16)]
    fat = be(0xCAFEBABE, 2)
    for i, s in enumerate(slices):
        fat += be(struct.unpack("<I", s[4:8])[0], 0, 64 + i * 64, len(s), 0)
    fat = fat.ljust(64, b"\0")
    for s in slices:
        fat += s.ljust(64, b"\0")
    put("macho", fat)
    put("macho", be(0xCAFEBABF, 1, x86, 0, 0, 64, 0, 64, 0, 0) + bytes(8))
    put("macho", be(0xCAFEBABE, 0xFFFFFFFF))
    put("macho", le(0xFEEDFACF, arm, 0, 0xFFFFFFFF, 0xFFFFFFFF, 0, 0, 0))
    for text in ["13.3", "26", "1.2.3", " 15.0 ", "+4.2", "4294967295.255", "x.1"]:
        put("macho", text.encode())


names()
walks()
archives()
macho()
