# Phase G (hidden launch commands): decompile RunGame, the command-line parser,
# and the console-command dispatchers hidden in FC3_d3d11.dll.
#
# Addresses: image base 0x10000000; .rdata rva = file_offset + 0x1a00 (verified
# via PE section parse; see docs/GHIDRA_FINDINGS.md address-correction note).
# Parser region located by .text byte scan: parameter tokens are referenced by
# `push imm32` (0x68) in a dense cluster ~0x1a9fd00..0x1aa3300 (RVA).
#
# Run via research/run_launchcmds.py (pyghidra). Output: logs/ghidra_launchcmds.txt

import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_launchcmds.txt"
IMG_BASE = 0x10000000


def run(prog):
    mem = prog.getMemory()
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()

    out = []

    def log(s):
        out.append(s)
        print(s, flush=True)

    def va_from_file_off(foff):
        return IMG_BASE + (foff + 0x1a00)

    def read_str(addr_off, maxlen=160):
        """Read a NUL-terminated ASCII string starting at byte offset addr_off."""
        b = bytearray()
        chunk = 32
        while len(b) < maxlen:
            try:
                import jpype
                buf = jpype.JArray(jpype.JByte)(chunk)
                mem.getBytes(ds.getAddress(addr_off + len(b)), buf)
                got = bytes(buf)
            except Exception:
                break
            z = got.find(b"\x00")
            if z >= 0:
                b.extend(got[:z])
                break
            b.extend(got)
        return bytes(b[:maxlen]).decode("ascii", "replace")

    def read_range(off, size):
        import jpype
        buf = jpype.JArray(jpype.JByte)(size)
        mem.getBytes(ds.getAddress(off), buf)
        return bytes(buf)

    rdata = mem.getBlock(".rdata")
    RD_START = rdata.getStart().getOffset()
    RD_END = rdata.getEnd().getOffset()
    log("program=%s imagebase=0x%x .rdata=[0x%x,0x%x)" %
        (prog.getName(), IMG_BASE, RD_START, RD_END))

    from ghidra.app.decompiler import DecompInterface
    from ghidra.util.task import ConsoleTaskMonitor

    ifc = DecompInterface()
    ifc.openProgram(prog)
    mon = ConsoleTaskMonitor()

    def decompile_fn(fn):
        try:
            res = ifc.decompileFunction(fn, 240, mon)
        except Exception as e:
            return "; DECOMPILE EXCEPTION: %s" % e
        if res is None:
            return "; DECOMPILE: no result"
        if not res.decompileCompleted():
            try:
                err = res.getErrorMessage()
            except Exception:
                err = "unknown"
            return "; DECOMPILE FAILED: %s" % err
        try:
            return res.getDecompiledFunction().getC()
        except Exception as e:
            return "; DECOMPILE EXCEPTION (getC): %s" % e

    def enum_rdata_strings(fn):
        """Scan the function body bytes for LE VA needles inside .rdata; resolve strings."""
        body = fn.getBody()
        lo = body.getMinAddress().getOffset()
        hi = body.getMaxAddress().getOffset() + 1
        if hi - lo > 0x400000:
            return []
        try:
            data = read_range(lo, hi - lo)
        except Exception as e:
            log("  (string enum failed: %s)" % e)
            return []
        seen = []
        seen_set = set()
        for i in range(0, len(data) - 3):
            v = struct.unpack_from("<I", data, i)[0]
            if RD_START <= v < RD_END:
                fo = v - IMG_BASE - 0x1a00
                if fo in seen_set:
                    continue
                seen_set.add(fo)
                s = read_str(fo)
                if s and len(s) >= 3:
                    seen.append((lo + i, v, s))
        return seen

    # ---- targets -----------------------------------------------------------
    # name -> VA of a code site (string push or known entry point)
    TARGETS = {
        "RunGame entry":               0x106ffb70,
        "parser -quickmatch push":     0x11a9fd15,
        "parser -bfname push":         0x11a9fd70,
        "parser -execline push":       0x11aa3055,
        "parser -exec push":           0x11aa3144,
        "parser -quickstartup push":   0x11aa326a,
        "parser -benchmark push":      0x11aa39d2,
        "parser cheat_GodMode preset": 0x11aa374f,
        "parser -nomouse push":        0x11fdbb88,
        "console cheat_pause_step":    va_from_file_off(0x1fdae74),
        "console SetMaxFrameRate":     va_from_file_off(0x1fdbf24),
        "console load_level":          va_from_file_off(0x1fdb134),
        "skipintro consumer (ee6625)": 0x10ee6625,
    }

    # decompile each unique containing function once
    done = {}
    order = []
    for name, va in TARGETS.items():
        addr = ds.getAddress(va)
        fn = fm.getFunctionContaining(addr)
        if fn is None:
            log("== %s @0x%x : NO FUNCTION" % (name, va))
            continue
        key = fn.getEntryPoint().getOffset()
        if key not in done:
            done[key] = fn
            order.append((name, va, fn))

    log("unique functions to decompile: %d" % len(order))
    for name, va, fn in order:
        log("")
        log("=" * 78)
        log("FUNC %s  entry=%s  size=%d  (site %s @0x%x)" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses(), name, va))
        log("=" * 78)
        strs = enum_rdata_strings(fn)
        if strs:
            log("-- .rdata strings referenced by this function (%d):" % len(strs))
            for site, v, s in strs:
                log("   0x%x -> 0x%x  %r" % (site, v, s))
        code = decompile_fn(fn)
        log("-- pseudocode:")
        log(code)

    with open(OUT_PATH, "w", encoding="utf-8") as f:
        f.write("\n".join(out))
    log("")
    log("WROTE %s (%d lines)" % (OUT_PATH, len(out)))