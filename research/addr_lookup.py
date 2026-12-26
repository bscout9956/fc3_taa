# Resolve a VA to its containing function in the analyzed FC3_d3d11.dll program.
# Usage: research/run_launchcmds.py addr_lookup
# Addresses: image base 0x10000000.

def run(prog):
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    for va in (0x10000000 + 0x15d0ba6,):
        fn = fm.getFunctionContaining(ds.getAddress(va))
        print("VA 0x%x -> %s" % (va, fn.getName() if fn else "NO FUNCTION"))
    if fn is not None:
        from ghidra.app.decompiler import DecompInterface
        from ghidra.util.task import ConsoleTaskMonitor
        ifc = DecompInterface()
        ifc.openProgram(prog)
        res = ifc.decompileFunction(fn, 60, ConsoleTaskMonitor())
        print(res.getDecompiledFunction().getC())
        body = fn.getBody()
        # referenced strings in .rdata
        import struct
        mem = prog.getMemory()
        rdata = mem.getBlock(".rdata")
        lo = body.getMinAddress().getOffset()
        hi = body.getMaxAddress().getOffset() + 1
        buf = __import__("jpype").JArray(__import__("jpype").JByte)(hi - lo)
        mem.getBytes(ds.getAddress(lo), buf)
        b = bytes(buf)
        RD_S, RD_E = rdata.getStart().getOffset(), rdata.getEnd().getOffset()
        for i in range(0, len(b) - 3):
            v = struct.unpack_from("<I", b, i)[0]
            if RD_S <= v < RD_E:
                fo = v - 0x10000000 - 0x1a00
                s = bytearray()
                while True:
                    cb = __import__("jpype").JArray(__import__("jpype").JByte)(16)
                    mem.getBytes(ds.getAddress(fo + len(s)), cb)
                    got = bytes(cb)
                    z = got.find(b"\x00")
                    s.extend(got[:z] if z >= 0 else got)
                    if z >= 0 or len(s) > 80:
                        break
                print("  0x%x -> %r" % (v, bytes(s).decode("ascii", "replace")))