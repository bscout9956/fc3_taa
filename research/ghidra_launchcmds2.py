# Phase G-2: benchmark launcher, world/spawn launcher, param consumer, input-param
# handler, console entry points, and console-command registrars (found by needle scan).
#
# Addresses: image base 0x10000000; .rdata rva = file_offset + 0x1a00.
# Run via research/run_launchcmds.py ghidra_launchcmds2.
# Output: logs/ghidra_launchcmds2.txt

import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_launchcmds2.txt"
IMG_BASE = 0x10000000


def run(prog):
    mem = prog.getMemory()
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    listing = prog.getListing()

    out = []

    def log(s):
        out.append(s)
        print(s, flush=True)

    def va_from_file_off(foff):
        return IMG_BASE + (foff + 0x1a00)

    def read_str(addr_off, maxlen=160):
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
        rdata = mem.getBlock(".rdata")
        RD_START = rdata.getStart().getOffset()
        RD_END = rdata.getEnd().getOffset()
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

    # ---- needle scan: find code referencing console-command strings ---------
    text = mem.getBlock(".text")
    T_F = text.getStart().getOffset()
    T_RVA = text.getStart().getOffset()  # .text vaddr == file+0xC00; use vaddr space
    tbytes = read_range(T_F, int(text.getSize()))
    T_VA_START = text.getStart().getOffset()  # vaddr of .text start = 0x1000

    needle_strings = {
        "cheat_pause_step":    va_from_file_off(0x1fdae74),
        "cheat_pause_toggle":  va_from_file_off(0x1fdae5c),
        "SetMaxFrameRate":     va_from_file_off(0x1fdbf24),
        "load_level":          va_from_file_off(0x1fdb134),
        "draw_method":         va_from_file_off(0x1fdb3a8),
        "dumpConsoleCommands": va_from_file_off(0x1fdaeec),
        "activate_log":        va_from_file_off(0x1fdb400),
    }

    scan_funcs = {}
    for name, va in needle_strings.items():
        needle = struct.pack("<I", va)
        hits = []
        start = 0
        while True:
            i = tbytes.find(needle, start)
            if i < 0:
                break
            rva = T_VA_START + i
            prev = tbytes[i - 1] if i > 0 else 0
            hits.append((rva, prev))
            fn = fm.getFunctionContaining(ds.getAddress(va_of(rva)))
            start = i + 1
        log("needle %-20s va=0x%x hits=%d %s" % (name, va, len(hits),
            [(hex(r), hex(p)) for r, p in hits[:8]]))
        for rva, prev in hits:
            fn = fm.getFunctionContaining(ds.getAddress(IMG_BASE + rva))
            if fn is not None:
                key = fn.getEntryPoint().getOffset()
                if key not in scan_funcs:
                    scan_funcs[key] = (fn, "console needle %s @0x%x" % (name, rva))

    # ---- explicit code targets ----------------------------------------------
    TARGETS = {
        "param consumer FUN_11a1b940":        0x11a1b940,
        "benchmark launcher FUN_11aa14b0":    0x11aa14b0,
        "world/spawn launcher FUN_11aa2630":  0x11aa2630,
        "normal launcher FUN_11aa2540":       0x11aa2540,
        "-load launcher FUN_11aa2af0":        0x11aa2af0,
        "host/client launcher FUN_11aa1260":  0x11aa1260,
        "input-param handler (-nomouse)":     0x11aa06ca,
        "input-param handler (-runscriptindebug 0x1aa0ab2)": 0x11aa0ab2,
        "input-param handler (0x1aa0e23)":    0x11aa0e23,
        "input-param handler (0x1aa2993)":    0x11aa2993,
        "FCS_Server_ExecuteConsole":          0x10eea4c0,
        "FCE_Engine_IsConsoleOpen":           0x10cba350,
        "cvar helper FUN_10002a50":           0x10002a50,
        "cvar helper FUN_10001ec0":           0x10001ec0,
        "queue helper FUN_10037dc0":          0x10037dc0,
    }

    done = set(scan_funcs.keys())
    order = [(name, va, None) for name, va in TARGETS.items()]

    log("")
    log("=== explicit targets ===")
    for name, va in TARGETS.items():
        fn = fm.getFunctionContaining(ds.getAddress(va))
        if fn is None:
            log("== %s @0x%x : NO FUNCTION" % (name, va))
            continue
        key = fn.getEntryPoint().getOffset()
        log("%-46s @0x%x -> %s (entry 0x%x, %d B)%s" %
            (name, va, fn.getName(), key, fn.getBody().getNumAddresses(),
             "  [already queued via needle]" if key in done else ""))
        if key not in done:
            done.add(key)
            order.append((name, va, fn))

    # needle-discovered functions first, then explicit
    all_fns = []
    for key, (fn, why) in scan_funcs.items():
        all_fns.append((fn, why))
    for name, va, fn in order:
        if fn is not None:
            all_fns.append((fn, name))

    log("")
    log("=== decompiling %d functions ===" % len(all_fns))
    for fn, why in all_fns:
        log("")
        log("=" * 78)
        log("FUNC %s  entry=%s  size=%d  (%s)" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses(), why))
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
    log("WROTE %s (%d entries)" % (OUT_PATH, len(out)))


def va_of(rva):
    return IMG_BASE + rva