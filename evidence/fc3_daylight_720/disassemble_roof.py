"""Disassemble the captured roof vertex shader with the installed D3D compiler."""
import argparse
import ctypes as c
import json
from pathlib import Path
import struct


def method(blob, index, result):
    vtable = c.cast(blob, c.POINTER(c.POINTER(c.c_void_p)))[0]
    return c.WINFUNCTYPE(result, c.c_void_p)(vtable[index])


def disassemble(code):
    compiler = c.WinDLL("d3dcompiler_47.dll")
    disasm = compiler.D3DDisassemble
    disasm.argtypes = [c.c_void_p, c.c_size_t, c.c_uint, c.c_char_p, c.POINTER(c.c_void_p)]
    disasm.restype = c.c_int32
    blob = c.c_void_p()
    if disasm(c.create_string_buffer(code), len(code), 0, None, c.byref(blob)) < 0 or not blob:
        raise RuntimeError("D3DDisassemble failed")
    try:
        data = method(blob, 3, c.c_void_p)(blob)
        size = method(blob, 4, c.c_size_t)(blob)
        return c.string_at(data, size).rstrip(b"\0").decode("ascii", errors="replace")
    finally:
        method(blob, 2, c.c_uint32)(blob)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace", type=Path)
    args = parser.parse_args()
    data = json.loads((args.trace / "roof-geometry-draw.json").read_text())["per_phase"]
    for phase, draw in data.items():
        if not draw:
            continue
        stem = f"phase-{phase}-event-{draw['before']:04}"
        code = (args.trace / f"{stem}-vs.dxbc").read_bytes()
        assembly = disassemble(code)
        (args.trace / f"phase-{phase}-roof-vs.asm").write_text(assembly)
        listing = []
        for path in sorted(args.trace.glob(f"{stem}-cb*.bin")):
            raw = path.read_bytes()
            listing.append(f"{path.stem.rsplit('-', 1)[1]} ({len(raw)} bytes)")
            for i, row in enumerate(struct.iter_unpack("<4f", raw)):
                listing.append(f"{i:3}: " + " ".join(f"{value: .8g}" for value in row))
        (args.trace / f"phase-{phase}-roof-cb.txt").write_text("\n".join(listing) + "\n")


if __name__ == "__main__":
    main()
