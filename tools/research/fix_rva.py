#!/usr/bin/env python3
"""Authoritative string->RVA map for FC3_d3d11.dll via a correct PE section parse.

The earlier raw scan was uniformly 0x1a00 too low (wrong section base). This
parses the real section table and maps each registry string's file offset to its
RVA, so Ghidra address = 0x10000000 + RVA.
"""
import struct, sys

PATH = r"Y:/SteamLibrary/steamapps/common/Far Cry 3/bin/FC3_d3d11.dll"
IMAGEBASE = 0x10000000

TARGETS = [
    b"CViewportShaderParameterProvider\x00",
    b"CViewportShaderParameterProviderDirect\x00",
    b"ViewProjectionMatrix\x00",
    b"ViewRotProjectionMatrix\x00",
    b"CameraRight\x00",
    b"CameraDirection_FOVDeg\x00",
    b"CameraNearPlaneSize\x00",
    b"CullingViewProjectionMatrix\x00",
    b"WorldViewProjectionMatrix\x00",
    b"PreviousViewMatrix\x00",
    b"PreviousViewProjectionMatrix\x00",
    b"CPostFxMotionBlurParameterProvider\x00",
    b"CAARendererParameterProvider\x00",
    b"FXAAParams\x00",
    b"InvViewRotProjectionMatrix\x00",
]

with open(PATH, "rb") as f:
    data = f.read()

e_lfanew = struct.unpack_from("<I", data, 0x3C)[0]
assert data[e_lfanew:e_lfanew+4] == b"PE\0\0", "not a PE"
machine = struct.unpack_from("<H", data, e_lfanew+4)[0]
nsec = struct.unpack_from("<H", data, e_lfanew+6)[0]
optsize = struct.unpack_from("<H", data, e_lfanew+20)[0]
sect = e_lfanew + 24 + optsize
sections = []
for i in range(nsec):
    off = sect + i*40
    name = data[off:off+8].rstrip(b"\0").decode("latin1")
    vsize, vaddr, rawsize, rawptr = struct.unpack_from("<IIII", data, off+8)
    sections.append((name, vaddr, vsize, rawptr, rawsize))
print("machine=0x%x sections:" % machine)
for s in sections:
    print("  %-8s vaddr=0x%-8x vsize=0x%-8x rawptr=0x%-8x rawsize=0x%x" % s)

def off_to_rva(off):
    for name, vaddr, vsize, rawptr, rawsize in sections:
        if rawptr <= off < rawptr + rawsize:
            return vaddr + (off - rawptr), name
    return None, None

print("\nstring -> RVA (Ghidra addr = 0x%08x + rva):" % IMAGEBASE)
for t in TARGETS:
    label = t.rstrip(b"\0").decode()
    hits = []
    start = 0
    while True:
        i = data.find(t, start)
        if i < 0:
            break
        rva, sec = off_to_rva(i)
        hits.append((i, rva, sec))
        start = i + 1
    if not hits:
        print("  %-40s NOT FOUND" % label)
        continue
    for off, rva, sec in hits:
        print("  %-40s file=0x%-8x sec=%-8s rva=0x%-8x ghidra=0x%08x" %
              (label, off, sec, rva, IMAGEBASE + rva))