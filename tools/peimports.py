import struct, sys

def pe_imports(path, wanted=None):
    with open(path, 'rb') as f:
        data = f.read()
    if data[:2] != b'MZ':
        print('not a PE'); return
    pe_off = struct.unpack_from('<I', data, 0x3c)[0]
    if data[pe_off:pe_off+4] != b'PE\0\0':
        print('no PE signature'); return
    machine = struct.unpack_from('<H', data, pe_off+4)[0]
    nsec = struct.unpack_from('<H', data, pe_off+6)[0]
    opt_size = struct.unpack_from('<H', data, pe_off+20)[0]
    opt = pe_off + 24
    magic = struct.unpack_from('<H', data, opt)[0]
    is32 = magic == 0x10b
    # data directories: import dir is index 1
    dd_off = opt + (96 if is32 else 112)
    imp_rva, imp_size = struct.unpack_from('<II', data, dd_off + 8*1)
    secs = []
    sec_off = opt + opt_size
    for i in range(nsec):
        b = sec_off + i*40
        name = data[b:b+8].rstrip(b'\0').decode('latin1')
        vsize, vaddr, rawsize, rawptr = struct.unpack_from('<IIII', data, b+8)
        secs.append((vaddr, vsize, rawptr, rawsize, name))
    def rva2off(rva):
        for vaddr, vsize, rawptr, rawsize, _ in secs:
            if vaddr <= rva < vaddr + max(vsize, rawsize):
                return rawptr + (rva - vaddr)
        return None
    off = rva2off(imp_rva)
    while True:
        ilt_rva, ts, fwd, name_rva, iat_rva = struct.unpack_from('<IIIII', data, off)
        if ilt_rva == 0 and name_rva == 0:
            break
        noff = rva2off(name_rva)
        dll = data[noff:data.index(b'\0', noff)].decode('latin1')
        if wanted is None or dll.lower() in wanted:
            thunk = ilt_rva or iat_rva
            toff = rva2off(thunk)
            fmt = '<I' if is32 else '<Q'
            sz = 4 if is32 else 8
            funcs = []
            while True:
                v = struct.unpack_from(fmt, data, toff)[0]
                if v == 0: break
                if v & (1 << (31 if is32 else 63)):
                    funcs.append(f'ord#{v & 0x7fffffff}')
                else:
                    no = rva2off(v)
                    funcs.append(data[no+2:data.index(b'\0', no+2)].decode('latin1'))
                toff += sz
            print(f'== {dll} ({"32" if is32 else "64"}-bit) ==')
            for fn in funcs:
                print('  ', fn)
        off += 20

if __name__ == '__main__':
    path = sys.argv[1]
    wanted = {w.lower() for w in sys.argv[2:]} or None
    pe_imports(path, wanted)