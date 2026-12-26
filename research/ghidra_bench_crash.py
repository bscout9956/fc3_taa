# Symbolize the WER fault offsets from the benchmark-mode crash runs
# (docs/LAUNCH_COMMANDS.md, sweep 2026-12-26):
#   -benchmark spawnpoints  -> AV 0xc0000005 @ RVA 0x1579136 (PID 0x43B0, 14:39:18)
#   -benchmark playback     -> AV 0xc0000005 @ RVA 0x16fd3d6 (PID 0x5490, 14:43:59)
# Faulting module FC3_d3d11.dll; WER fault offset is module-relative (image base 0x10000000).
# Run via research/run_launchcmds.py ghidra_bench_crash

import struct
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

IMG_BASE = 0x10000000
RVAS = (0x1579136, 0x16fd3d6)


def _strings_in_body(prog, fn):
    """Referenced .rdata strings inside fn's body (same trick as addr_lookup.py)."""
    mem = prog.getMemory()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    rdata = mem.getBlock(".rdata")
    body = fn.getBody()
    lo = body.getMinAddress().getOffset()
    hi = body.getMaxAddress().getOffset() + 1
    buf = __import__("jpype").JArray(__import__("jpype").JByte)(hi - lo)
    mem.getBytes(ds.getAddress(lo), buf)
    b = bytes(buf)
    RD_S, RD_E = rdata.getStart().getOffset(), rdata.getEnd().getOffset()
    seen = set()
    for i in range(0, len(b) - 3):
        v = struct.unpack_from("<I", b, i)[0]
        if RD_S <= v < RD_E and v not in seen:
            seen.add(v)
            fo = v - IMG_BASE - 0x1a00
            s = bytearray()
            try:
                while True:
                    cb = __import__("jpype").JArray(__import__("jpype").JByte)(16)
                    mem.getBytes(ds.getAddress(IMG_BASE + fo + len(s)), cb)
                    got = bytes(cb)
                    z = got.find(b"\x00")
                    s.extend(got[:z] if z >= 0 else got)
                    if z >= 0 or len(s) > 80:
                        break
            except Exception as e:  # one bad pointer must not kill the pass
                print("  0x%x -> <unreadable: %s>" % (v, e), flush=True)
                continue
            if not s:
                continue
            print("  0x%x -> %r" % (v, bytes(s).decode("ascii", "replace")), flush=True)


def run(prog):
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    from ghidra.app.decompiler import DecompInterface
    from ghidra.util.task import ConsoleTaskMonitor
    ifc = DecompInterface()
    ifc.openProgram(prog)
    for rva in RVAS:
        va = IMG_BASE + rva
        fn = fm.getFunctionContaining(ds.getAddress(va))
        print("=" * 78)
        print("RVA 0x%x (VA 0x%x) -> %s" % (rva, va, fn.getName() if fn else "NO FUNCTION"))
        print("=" * 78)
        if fn is None:
            continue
        print("entry=0x%x" % fn.getEntryPoint().getOffset())
        res = ifc.decompileFunction(fn, 60, ConsoleTaskMonitor())
        d = res.getDecompiledFunction()
        if d is not None:
            print(d.getC(), flush=True)
        _strings_in_body(prog, fn)
