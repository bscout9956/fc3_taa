# Phase 0 research, pass 2 (2026-12-27): locate the console command EXECUTOR.
#
# Pass 1 (ghidra_console_exec.py) established:
#   DAT_12829ba8 = console command manager object (1st arg of FUN_1163d910)
#   DAT_12829bac = static command-list head (commands registered by
#                  FUN_11b72b60 / FUN_11b72d00 / ... with vtable PTR_FUN_11f3d9e0)
#   FUN_1163d910 = RegisterConsoleCommand(manager, name, "Game:<Fn>(%%)", desc, 1, 1)
#   manager Lua natives: FUN_10107980 (GetInstance), FUN_10107990, FUN_101079f0,
#                        FUN_10108000, FUN_10108010
#   FUN_11681d70 = hook installed at FUN_10265600()+4 during manager init
#
# This pass:
#   Q1  xref DAT_12829ba8 / DAT_12829bac in .text -> executor + queue consumer
#   Q2  decompile FUN_1163d910 (registration) and the five manager Lua natives
#   Q3  dump the command vtable at 0x11f3d9e0 and decompile each target
#   Q4  decompile FUN_11681d70, FUN_11633740, FUN_11633850, FUN_10265600
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec2
# Output: logs/ghidra_console_exec2.txt

import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec2.txt"

# globals to xref (LE imm32 scan over .text)
XREF_GLOBALS = [
    ("manager DAT_12829ba8", 0x12829ba8),
    ("cmd list head DAT_12829bac", 0x12829bac),
]

# fixed functions to decompile
FIXED = [
    ("register cmd FUN_1163d910",  0x1163d910),
    ("lua GetInstance FUN_10107980", 0x10107980),
    ("lua native FUN_10107990",     0x10107990),
    ("lua native FUN_101079f0",     0x101079f0),
    ("lua native FUN_10108000",     0x10108000),
    ("lua native FUN_10108010",     0x10108010),
    ("manager hook FUN_11681d70",   0x11681d70),
    ("lua reg helper FUN_11633740", 0x11633740),
    ("class lookup FUN_11633850",   0x11633850),
    ("object alloc FUN_10265600",   0x10265600),
]

# command vtable (from PTR_FUN_11f3d9e0 used by the static command objects)
VTABLE_VA = 0x11f3d9e0
VTABLE_SLOTS = 16

MAX_XREF_DECOMPILES = 70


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
    log("program=%s imagebase=0x%x" % (prog.getName(), 0x10000000))
    log(".text = [0x%x, 0x%x)  size=%d" % (TX_S, TX_E, TX_E - TX_S))
    log(".rdata= [0x%x, 0x%x)  size=%d" % (RD_S, RD_E, RD_E - RD_S))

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

    # ---- Q1: xref the manager globals ---------------------------------------
    log("=== Q1: .text references to manager / command-list globals ===")
    for name, gav in XREF_GLOBALS:
        imm = struct.pack("<I", gav)
        start = 0
        n = 0
        while True:
            i = text_bytes.find(imm, start)
            if i < 0:
                break
            site_va = TX_S + i
            fn = fn_at(site_va)
            fname = fn.getName() if fn else "NO-FUNCTION(data?)"
            log("  %s  site=0x%x  fn=%s" % (name, site_va, fname))
            if fn is not None:
                add_fn(fn, "xref %s" % name, priority=0)
            start = i + 1
            n += 1
            if n >= 120:
                log("  %s : (capped at 120 sites)" % name)
                break
        log("  %s : %d site(s)" % (name, n))

    # ---- Q2/Q4: fixed functions ----------------------------------------------
    log("")
    log("=== Q2/Q4: fixed functions ===")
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

    # ---- Q3: command vtable ---------------------------------------------------
    log("")
    log("=== Q3: command vtable at 0x%x ===" % VTABLE_VA)
    try:
        vt = struct.unpack_from("<%dI" % VTABLE_SLOTS, rdata_bytes, VTABLE_VA - RD_S)
    except Exception as e:
        vt = ()
        log("vtable read failed: %s" % e)
    for i, ptr in enumerate(vt):
        if ptr == 0:
            log("  slot %2d @0x%x : NULL" % (i, VTABLE_VA + i * 4))
            continue
        in_text = TX_S <= ptr < TX_E
        fn = fn_at(ptr) if in_text else None
        fname = fn.getName() if fn else ("(not in .text)" if not in_text else "NO-FUNCTION")
        log("  slot %2d @0x%x -> 0x%x  %s" % (i, VTABLE_VA + i * 4, ptr, fname))
        if fn is not None:
            add_fn(fn, "cmd vtable slot %d" % i, priority=-50)

    # ---- decompile -------------------------------------------------------------
    log("")
    log("unique functions to decompile: %d (cap %d)" %
        (len(site_funcs), MAX_XREF_DECOMPILES))
    order = sorted(site_funcs, key=lambda k: (site_funcs[k][2], len(site_funcs[k][1])))
    done = 0
    for key in order:
        if done >= MAX_XREF_DECOMPILES:
            log("SKIP (cap reached): %s reasons=%s" %
                (site_funcs[key][0].getName(), site_funcs[key][1]))
            continue
        fn, reasons, _prio = site_funcs[key]
        log("")
        log("=" * 78)
        log("FUNC %s  entry=%s  size=%d" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        for r in reasons:
            log("  reason: %s" % r)
        log("=" * 78)
        log(decompile_fn(fn))
        done += 1

    log("")
    log("WROTE %s (%d log entries, %d decompiled)" % (OUT_PATH, len(out), done))
    _fh.close()