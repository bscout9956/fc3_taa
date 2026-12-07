import struct, sys


def pe_exports(path, wanted=None):
    with open(path, 'rb') as f:
        data = f.read()
    if data[:2] != b'MZ':
        print('not a PE')
        return
    pe_off = struct.unpack_from('<I', data, 0x3c)[0]
    if data[pe_off:pe_off + 4] != b'PE\0\0':
        print('no PE signature')
        return
    machine = struct.unpack_from('<H', data, pe_off + 4)[0]
    nsec = struct.unpack_from('<H', data, pe_off + 6)[0]
    opt_size = struct.unpack_from('<H', data, pe_off + 20)[0]
    opt = pe_off + 24
    magic = struct.unpack_from('<H', data, opt)[0]
    is32 = magic == 0x10b
    dd_off = opt + (96 if is32 else 112)
    # export directory is data directory index 0
    exp_rva, exp_size = struct.unpack_from('<II', data, dd_off + 8 * 0)
    if exp_rva == 0:
        print('no export directory')
        return
    nsec_off = opt + opt_size
    secs = []
    for i in range(nsec):
        b = nsec_off + i * 40
        name = data[b:b + 8].rstrip(b'\0').decode('latin1')
        vsize, vaddr, rawsize, rawptr = struct.unpack_from('<IIII', data, b + 8)
        secs.append((vaddr, vsize, rawptr, rawsize, name))

    def rva2off(rva):
        for vaddr, vsize, rawptr, rawsize, _ in secs:
            if vaddr <= rva < vaddr + max(vsize, rawsize):
                return rawptr + (rva - vaddr)
        return None

    def cstr(off):
        return data[off:data.index(b'\0', off)].decode('latin1')

    eo = rva2off(exp_rva)
    _chars, _ts, _maj, _min = struct.unpack_from('<IHHH', data, eo)
    name_rva, ordinal_base, n_funcs, n_names, addr_rva, nameptr_rva, ordptr_rva = \
        struct.unpack_from('<IIIIIII', data, eo + 12)
    print(f'== {path} ({"32" if is32 else "64"}-bit) machine=0x{machine:x} ==')
    print(f'dllname={cstr(rva2off(name_rva)) if name_rva else "?"} '
          f'ordbase={ordinal_base} nfuncs={n_funcs} nnames={n_names}')
    noff = rva2off(nameptr_rva)
    aoff = rva2off(addr_rva)
    ooff = rva2off(ordptr_rva)
    out = []
    for i in range(n_names):
        name_off = struct.unpack_from('<I', data, noff + 4 * i)[0]
        ordinal = struct.unpack_from('<H', data, ooff + 2 * i)[0]
        fn_rva = struct.unpack_from('<I', data, aoff + 4 * ordinal - 4 * ordinal_base)[0]
        out.append((cstr(rva2off(name_off)), ordinal + ordinal_base, rva2off(fn_rva)))
    out.sort()
    for nm, ordn, addr in out:
        if wanted is None or wanted in nm.lower():
            print(f'  {nm}  ord={ordn} rva=0x{addr:x}' if addr is not None else f'  {nm}  ord={ordn} FORWARD')
    if wanted is not None and not any(wanted in nm.lower() for nm, _, _ in out):
        print(f'  (no export matching {wanted!r})')


if __name__ == '__main__':
    path = sys.argv[1]
    pe_exports(path, sys.argv[2].lower() if len(sys.argv) > 2 else None)