"""List the import table of a PE, optionally filtered by a substring.

Used to answer "does this module import X?" without a disassembler. Prints the
DLL, the thunk name, and the IAT address as an RVA so it can be turned into a
xref needle (image_base + rva) for the Ghidra scripts.
"""
import struct
import sys


def rva_to_off(rva, sections):
    for s in sections:
        if s["vrva"] <= rva < s["vrva"] + max(s["vsize"], s["rawsize"]):
            return rva - s["vrva"] + s["rawoff"]
    return None


def read(d, off, n):
    return d[off:off + n]


def cstr(d, off):
    end = d.index(b"\0", off)
    # some descriptors point at padding, so the "name" can hold arbitrary bytes
    return d[off:end].decode("latin-1").replace("\x00", "").encode(
        "ascii", "replace").decode("ascii")


def main(path, needle):
    d = open(path, "rb").read()
    e_lfanew = struct.unpack_from("<I", d, 0x3C)[0]
    assert d[e_lfanew:e_lfanew + 4] == b"PE\0\0", "not a PE"
    machine = struct.unpack_from("<H", d, e_lfanew + 4)[0]
    nsec = struct.unpack_from("<H", d, e_lfanew + 6)[0]
    optsz = struct.unpack_from("<H", d, e_lfanew + 20)[0]
    opt = e_lfanew + 24
    magic = struct.unpack_from("<H", d, opt)[0]
    pe32plus = magic == 0x20B
    dd = opt + (112 if pe32plus else 96)
    imp_rva, imp_size = struct.unpack_from("<II", d, dd + 8)

    sec_off = opt + optsz
    sections = []
    for i in range(nsec):
        b = sec_off + i * 40
        name = d[b:b + 8].rstrip(b"\0").decode("latin-1")
        vsize, vrva, rawsize, rawoff = struct.unpack_from("<IIII", d, b + 8)
        sections.append(dict(name=name, vsize=vsize, vrva=vrva,
                             rawsize=rawsize, rawoff=rawoff))

    print(f"# {path}")
    print(f"# machine=0x{machine:x} pe32+={pe32plus} imports_rva=0x{imp_rva:x} "
          f"entries={imp_size // 20}")

    io = rva_to_off(imp_rva, sections)
    idx = 0
    while True:
        b = io + idx * 20
        ilt_rva, _, _, name_rva, first_thunk = struct.unpack_from("<IIIII", d, b)
        if name_rva == 0 and first_thunk == 0:
            break
        no = rva_to_off(name_rva, sections)
        dll = cstr(d, no + 14) if no is not None else "?"
        # Names live in the OriginalFirstThunk chain; the address code actually
        # calls through is the parallel FirstThunk (IAT) slot. Both chains have
        # the same length and order, so walk the ILT for names and index the IAT
        # for the xref address. Reporting the ILT as the IAT yields zero xrefs.
        to = rva_to_off(ilt_rva, sections) if ilt_rva else rva_to_off(first_thunk, sections)
        ibase = first_thunk if ilt_rva else first_thunk
        slot = 0
        if to is not None:
            while True:
                val = struct.unpack_from("<I", d, to + slot * 4)[0]
                if val == 0:
                    break
                if val & 0x80000000:
                    fname = f"<ordinal {val & 0xFFFF}>"
                else:
                    ho = rva_to_off(val, sections)
                    fname = cstr(d, ho + 2) if ho is not None else "?"
                iat = ibase + slot * 4
                if needle.lower() in fname.lower() or needle.lower() in dll.lower():
                    print(f"  {dll:<20} {fname:<40} iat_rva=0x{iat:x} "
                          f"slot={slot}")
                slot += 1
        idx += 1


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else "")