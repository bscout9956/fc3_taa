# Phase 0 research, pass 3 (2026-12-27): the executor + export confirmation.
#
# Pass 2 established:
#   FUN_1163f760(manager, &cmd_string_obj) = THE console command executor
#   FCS_Server_ExecuteConsole(const char*) = named export -> executor
#   FUN_10f9a4d0 = startup queue drain (loops queue items -> executor)
#   FCE_Engine_IsConsoleOpen / FCS_Server_ConsoleAutoComplete /
#   FCS_Server_Create/DeleteConsoleObserver = named exports touching the manager
#
# This pass:
#   Q1  parse the PE export table: is FCS_Server_ExecuteConsole exported?
#       (and at what address? full Console-related export list)
#   Q2  decompile FUN_1163f760 (executor): execution-side developer-only
#       gating? locks? thread requirements? + enumerate .rdata strings it refs
#   Q3  decompile FCS_Server_ExecuteConsole, FUN_100043a0, FUN_1179a340
#       (string object creation), FCE_Engine_IsConsoleOpen, the other
#       FCS_Server console exports
#   Q4  E8 xref FUN_1163f760: every execution call site (who executes commands)
#   Q5  decompile the command vtable targets (FUN_10069510/10069240/10069540/
#       100693f0/100698d0) and list methods FUN_10069160/100691d0/10069310/
#       10069380
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec3
# Output: logs/ghidra_console_exec3.txt

import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec3.txt"
IMG_BASE = 0x10000000

FIXED = [
    ("executor FUN_1163f760",          0x1163f760),
    ("ExecuteConsole str prep",        0x100043a0),
    ("string obj create FUN_1179a340", 0x1179a340),
    ("FCE_Engine_IsConsoleOpen",       0x10cbaf71),
    ("FCS_Server_ExecuteConsole site", 0x10eeb436),
    ("FCS_Server_CreateConsoleObs site", 0x10eeb1ff),
    ("FCS_Server_DeleteConsoleObs site", 0x10eeaf95),
    ("FCS_Server_ConsoleAutoComplete site", 0x10eeb23e),
    ("cmd vtable s0 FUN_10069510",     0x10069510),
    ("cmd vtable s1 FUN_10069240",     0x10069240),
    ("cmd vtable s2 FUN_10069540",     0x10069540),
    ("cmd vtable s3 FUN_100693f0",     0x100693f0),
    ("cmd vtable s4 FUN_100698d0",     0x100698d0),
    ("list method FUN_10069160",       0x10069160),
    ("list method FUN_100691d0",       0x100691d0),
    ("list method FUN_10069310",       0x10069310),
    ("list method FUN_10069380",       0x10069380),
]

# E8 call sites of the executor (target resolved from the fixed entry above)
EXECUTOR_VA = 0x1163f760
MAX_CALLSITE_DECOMPILES = 25


def run(prog):
    mem = prog.getMemory()
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()

    out = []
    _fh = open(OUT_PATH, "w", encoding="utf-8")

    def log(s):
        out.append(s)
        _fh.write(s + "\n")
        _fh.flush()
        try:
            print(s, flush=True)
        except UnicodeEncodeError:
            print(s.encode("ascii", "replace").decode("ascii"), flush=True)

    def read_range(addr, size):
        import jpype
        buf = jpype.JArray(jpype.JByte)(size)
        mem.getBytes(ds.getAddress(addr), buf)
        return bytes(buf)

    def read_str(va, maxlen=200):
        b = bytearray()
        while len(b) < maxlen:
            chunk = read_range(va + len(b), min(32, maxlen - len(b)))
            z = chunk.find(b"\x00")
            if z >= 0:
                b.extend(chunk[:z])
                break
            b.extend(chunk)
        return bytes(b[:maxlen]).decode("ascii", "replace")

    def get_block(names):
        for n in names:
            b = mem.getBlock(n)
            if b is not None:
                return b
        return None

    rdata = get_block([".rdata", "rdata"])
    text = get_block([".text", "text"])
    if rdata is None or text is None:
        log("FATAL: could not locate .rdata/.text blocks")
        return

    RD_S, RD_E = rdata.getStart().getOffset(), rdata.getEnd().getOffset()
    TX_S, TX_E = text.getStart().getOffset(), text.getEnd().getOffset()
    log("program=%s imagebase=0x%x" % (prog.getName(), IMG_BASE))

    rdata_bytes = read_range(RD_S, RD_E - RD_S)
    text_bytes = read_range(TX_S, TX_E - TX_S)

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

    def fn_at(va):
        return fm.getFunctionContaining(ds.getAddress(va))

    site_funcs = {}

    def add_fn(fn, reason, priority=0):
        key = fn.getEntryPoint().getOffset()
        if key not in site_funcs:
            site_funcs[key] = [fn, [], priority]
        if reason not in site_funcs[key][1]:
            site_funcs[key][1].append(reason)
        site_funcs[key][2] = min(site_funcs[key][2], priority)

    def enum_rdata_strings(fn):
        body = fn.getBody()
        lo = body.getMinAddress().getOffset()
        hi = body.getMaxAddress().getOffset() + 1
        if hi - lo > 0x400000:
            return []
        try:
            data = read_range(lo, hi - lo)
        except Exception:
            return []
        seen, seen_set = [], set()
        for i in range(0, len(data) - 3):
            v = struct.unpack_from("<I", data, i)[0]
            if RD_S <= v < RD_E and v not in seen_set:
                seen_set.add(v)
                s = read_str(v)
                if s and len(s) >= 3:
                    seen.append((lo + i, v, s))
        return seen

    # ---- Q1: PE export table --------------------------------------------------
    log("=== Q1: PE export table ===")
    try:
        dos = read_range(IMG_BASE, 0x40)
        if dos[:2] != b"MZ":
            log("export parse: no MZ at image base")
        else:
            lfanew = struct.unpack_from("<I", dos, 0x3C)[0]
            pe = read_range(IMG_BASE + lfanew, 0x300)
            sizeofopt = struct.unpack_from("<H", pe, 20)[0]
            magic = struct.unpack_from("<H", pe, 24)[0]
            dd_off = 24 + (96 if magic == 0x10B else 112)
            exp_rva = struct.unpack_from("<I", pe, dd_off)[0]
            log("PE magic=0x%x sizeofopt=%d export dir RVA=0x%x" %
                (magic, sizeofopt, exp_rva))
            ed = read_range(IMG_BASE + exp_rva, 0x28)
            name_rva = struct.unpack_from("<I", ed, 12)[0]
            ordinal_base = struct.unpack_from("<I", ed, 16)[0]
            n_funcs = struct.unpack_from("<I", ed, 20)[0]
            n_names = struct.unpack_from("<I", ed, 24)[0]
            addr_rva = struct.unpack_from("<I", ed, 28)[0]
            names_rva = struct.unpack_from("<I", ed, 32)[0]
            ords_rva = struct.unpack_from("<I", ed, 36)[0]
            log("dll name=%r ordinal_base=%d funcs=%d names=%d" %
                (read_str(IMG_BASE + name_rva), ordinal_base, n_funcs, n_names))
            addr_tab = struct.unpack_from("<%dI" % n_funcs, read_range(IMG_BASE + addr_rva, n_funcs * 4), 0)
            name_tab = struct.unpack_from("<%dI" % n_names, read_range(IMG_BASE + names_rva, n_names * 4), 0)
            ord_tab = struct.unpack_from("<%dH" % n_names, read_range(IMG_BASE + ords_rva, n_names * 2), 0)
            exports = []
            for i in range(n_names):
                nm = read_str(IMG_BASE + name_tab[i])
                idx = ord_tab[i]
                fva = IMG_BASE + addr_tab[idx] if idx < n_funcs and addr_tab[idx] else 0
                exports.append((nm, fva, ordinal_base + idx))
            console_exports = [e for e in exports if "console" in e[0].lower()]
            log("console-related exports (%d):" % len(console_exports))
            for nm, fva, ordv in sorted(console_exports):
                log("  0x%08x  ord %d  %s" % (fva, ordv, nm))
            key = [e for e in exports if e[0] in (
                "FCS_Server_ExecuteConsole", "FCS_Server_ConsoleAutoComplete",
                "FCS_Server_CreateConsoleObserver", "FCS_Server_DeleteConsoleObserver",
                "FCE_Engine_IsConsoleOpen")]
            log("bridge-candidate exports:")
            for nm, fva, ordv in key:
                log("  %-38s 0x%08x ord %d" % (nm, fva, ordv))
            log("total exports: %d (first 40: %s)" %
                (len(exports), [e[0] for e in exports[:40]]))
    except Exception as e:
        log("export parse failed: %s" % e)

    # ---- Q2-Q5: fixed decompiles ----------------------------------------------
    log("")
    log("=== Q2-Q5: fixed functions ===")
    for name, va in FIXED:
        fn = fn_at(va)
        if fn is None:
            log("FIXED %s @0x%x : NO FUNCTION" % (name, va))
            continue
        log("")
        log("-" * 78)
        log("FIXED %s : %s entry=%s size=%d" %
            (name, fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        add_fn(fn, "fixed: %s" % name, priority=-100)
        if fn.getEntryPoint().getOffset() == EXECUTOR_VA:
            strs = enum_rdata_strings(fn)
            log("-- .rdata strings referenced (%d):" % len(strs))
            for site, v, s in strs:
                log("   0x%x -> 0x%x  %r" % (site, v, s))
            b = read_range(fn.getEntryPoint().getOffset(), 24)
            log("-- first bytes: %s" % " ".join("%02x" % x for x in b))

    # ---- Q4: E8 call sites of the executor ------------------------------------
    log("")
    log("=== Q4: E8 call sites of executor FUN_1163f760 ===")
    n = 0
    for i in range(len(text_bytes) - 5):
        if text_bytes[i] != 0xE8:
            continue
        rel = struct.unpack_from("<i", text_bytes, i + 1)[0]
        tgt = TX_S + i + 5 + rel
        if tgt == EXECUTOR_VA:
            site_va = TX_S + i
            fn = fn_at(site_va)
            fname = fn.getName() if fn else "NO-FUNCTION"
            log("  site=0x%x fn=%s" % (site_va, fname))
            if fn is not None and fn.getEntryPoint().getOffset() != EXECUTOR_VA:
                add_fn(fn, "calls executor", priority=10)
            n += 1
            if n >= 60:
                log("  (capped at 60)")
                break
    log("call sites found: %d" % n)

    # ---- decompile -------------------------------------------------------------
    log("")
    log("unique functions to decompile: %d" % len(site_funcs))
    order = sorted(site_funcs, key=lambda k: (site_funcs[k][2], len(site_funcs[k][1])))
    for key in order:
        fn, reasons, _prio = site_funcs[key]
        log("")
        log("=" * 78)
        log("FUNC %s  entry=%s  size=%d" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        for r in reasons:
            log("  reason: %s" % r)
        log("=" * 78)
        log(decompile_fn(fn))

    log("")
    log("WROTE %s (%d log entries, %d decompiled)" % (OUT_PATH, len(out), len(site_funcs)))
    _fh.close()