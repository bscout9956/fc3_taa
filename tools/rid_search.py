#!/usr/bin/env python3
"""Locate DirectInput device RID GUIDs inside FC3_d3d11.dll.

Why: in-game mouse look is not fed by WM_MOUSEMOVE (proven: 2246/2246 swallowed in
game with the camera still moving) and not by GetCursorPos (that only drove the menu
pointer). It must come from a second DirectInput device read, so the fastest way in is
to find where the mouse device is *created* -- every CreateDevice call names its device
by a RID GUID constant, and those constants are just 16 bytes in .rdata.

Finding the GUID gives an xref into the creator function; the device pointer it stores
is then what the reader functions dereference.

Usage: python rid_search.py [path-to-dll]
"""
import struct
import sys

DEFAULT = r"Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\FC3_d3d11.dll"

# DirectInput RIDs, as they appear little-endian in the binary (first three GUID
# fields reversed byte-wise, last eight stored as-is).
GUIDS = {
    "RID_MOUSE    37E622A1-1D98-468B-8351-6F7B6C954757": bytes.fromhex(
        "a122e63798 1d8b46".replace(" ", "") + "83516f7b6c954757"),
    "RID_MOUSE (first 8 bytes only)": bytes.fromhex("a122e63798 1d8b46".replace(" ", "")),
    "RID_KEYBOARD 55C4E441-DF5D-4885 (first 8 bytes)": bytes.fromhex("41e4c4555ddf8548"),
    "RID_PPOINT   1787B8D8-1759-4AA1 (first 8 bytes)": bytes.fromhex("d8b8871759 17a14a".replace(" ", "")),
    "RID_JOYSTICK A4086666-1296-4367 (first 8 bytes)": bytes.fromhex("666608a49612674 3".replace(" ", "")),
}


def sections(data):
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    nsec = struct.unpack_from("<H", data, pe + 6)[0]
    optsz = struct.unpack_from("<H", data, pe + 20)[0]
    out = []
    for i in range(nsec):
        o = pe + 24 + optsz + i * 40
        name = data[o:o + 8].rstrip(b"\0").decode("latin1")
        vsize, va, rsize, rptr = struct.unpack_from("<IIII", data, o + 8)
        out.append((name, va, vsize, rptr, rsize))
    return out


def off_to_rva(sections, off):
    for name, va, vsize, rptr, rsize in sections:
        if rptr <= off < rptr + rsize:
            return va + (off - rptr), name
    return None, None


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else DEFAULT
    data = open(path, "rb").read()
    secs = sections(data)
    print(f"{path}  ({len(data)} bytes)")
    for name, va, vsize, rptr, rsize in secs:
        print("  {:8} va=0x{:07x} vsize=0x{:07x} rawoff=0x{:07x} rawsize=0x{:07x}".format(
            name, va, vsize, rptr, rsize))

    for label, pat in GUIDS.items():
        hits = []
        start = 0
        while True:
            i = data.find(pat, start)
            if i < 0:
                break
            rva, sec = off_to_rva(secs, i)
            hits.append((i, rva, sec))
            start = i + 1
        print(f"\n{label}  ({len(pat)} bytes) -> {len(hits)} hit(s)")
        for off, rva, sec in hits[:12]:
            rva_s = f"0x{rva:07x}" if rva is not None else "???"
            print(f"    fileoff=0x{off:08x}  rva={rva_s}  section={sec}")


if __name__ == "__main__":
    main()