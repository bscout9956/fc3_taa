#!/usr/bin/env python3
"""Minimal PE import-table parser (stdlib only).

Usage: peimports.py <file.dll|.exe> [--dll FILTER] [--exports]

Prints imported functions grouped by DLL, with the RVA of the thunk and the
IAT entry. Optionally lists exports. Used to seed Ghidra xref targets for the
FC3 camera constant-buffer investigation (CURRENT-ISSUES.md Q1-Q4).
"""
import struct
import sys


def u16(b, o):
    return struct.unpack_from("<H", b, o)[0]


def u32(b, o):
    return struct.unpack_from("<I", b, o)[0]


def load(path):
    with open(path, "rb") as f:
        return f.read()


def sections(b):
    pe = u32(b, 0x3C)
    nsec = u16(b, pe + 6)
    optsz = u16(b, pe + 20)
    sec = pe + 24 + optsz
    out = []
    for i in range(nsec):
        o = sec + 40 * i
        name = b[o:o + 8].rstrip(b"\0").decode("latin1")
        vsize, vaddr, rsize, raddr = u32(b, o + 8), u32(b, o + 12), u32(b, o + 16), u32(b, o + 20)
        out.append((name, vaddr, vsize, raddr, rsize))
    return pe, out


def rva2off(secs, rva):
    for name, vaddr, vsize, raddr, rsize in secs:
        if vaddr <= rva < vaddr + max(vsize, rsize):
            return raddr + (rva - vaddr)
    return None


def main():
    path = sys.argv[1]
    filt = None
    want_exports = "--exports" in sys.argv
    if "--dll" in sys.argv:
        filt = sys.argv[sys.argv.index("--dll") + 1].lower()
    b = load(path)
    pe, secs = sections(b)
    machine = u16(b, pe + 4)
    print(f"# {path}")
    print(f"# machine=0x{machine:04x} sections={[(s[0], hex(s[1]), hex(s[2])) for s in secs]}")

    opt = pe + 24
    magic = u16(b, opt)
    assert magic == 0x10B, f"not PE32 (magic=0x{magic:x})"
    imagebase = u32(b, opt + 28)
    print(f"# imagebase=0x{imagebase:08x}")
    # DataDirectory[1] = imports; PE32 optional header: dirs start at opt+96
    dirbase = opt + 96
    imp_rva = u32(b, dirbase + 8)
    exp_rva = u32(b, dirbase + 16)

    if want_exports and exp_rva:
        off = rva2off(secs, exp_rva)
        nfun = u32(b, off + 20)
        ao_rva = u32(b, off + 28)
        no_rva = u32(b, off + 32)
        an_rva = u32(b, off + 36)
        print(f"# exports: {nfun} functions")
        aoff = rva2off(secs, ao_rva)
        noff = rva2off(secs, no_rva)
        anoff = rva2off(secs, an_rva)
        for i in range(nfun):
            nf = u32(b, aoff + 4 * i)
            if nf:
                nrva = u16(b, noff + 2 * i)
                name = b[anoff + nrva:anoff + nrva + 64].split(b"\0")[0]
                print(f"EXPORT {name.decode('latin1')} rva=0x{nf:x}")

    if not imp_rva:
        print("# no import directory")
        return
    off = rva2off(secs, imp_rva)
    i = 0
    while True:
        ilt, ts, fwd, name_rva, iat = struct.unpack_from("<IIIII", b, off + 20 * i)
        if name_rva == 0 and iat == 0:
            break
        # DLL name
        no = rva2off(secs, name_rva)
        dll = b[no:no + 64].split(b"\0")[0].decode("latin1")
        thunk = ilt or iat
        is_iat = ilt == 0
        t_off = rva2off(secs, thunk)
        ordinal_mode = bool(thunk & 0x80000000)
        print(f"\n## {dll}  (thunk rva=0x{thunk:x}{' [ordinal]' if ordinal_mode else ''})")
        if filt and filt not in dll.lower():
            print("   (filtered out)")
            i += 1
            continue
        if ordinal_mode:
            print("   ordinals only")
            i += 1
            continue
        j = 0
        while True:
            entry = struct.unpack_from("<I", b, t_off + 4 * j)[0]
            if entry == 0:
                break
            if entry & 0x80000000:
                print(f"   ord[{entry & 0xFFFF}]")
            else:
                hint = entry & 0xFFFF
                nm_off = rva2off(secs, entry)
                nm = b[nm_off + 2:nm_off + 64].split(b"\0")[0].decode("latin1")
                print(f"   {nm}  (hint={hint}, iat=0x{iat + 4 * j:x})")
            j += 1
        i += 1


if __name__ == "__main__":
    main()