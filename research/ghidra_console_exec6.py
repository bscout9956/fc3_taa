# Phase 0 research, pass 6 (2026-12-27): settle the registration question.
#
# Pass 5 established:
#   vt[1] handlers FUN_10069240 (int) / FUN_100693f0 (double) call
#     FUN_1163c8b0 / FUN_1163cac0 with (cmd_obj, name, payload_ptr, payload,
#     0, &local_str, 1, 1)   <- registration OR apply? unresolved
#   FUN_11626090 is the value-application target (also the '#' branch)
#   executor dispatch order: flat array (FUN_1163bcd0) -> '#' -> mgr+0x3c BST
#     (FUN_1163f140) -> mgr+0x54 help list -> "Unknown command"
#   screenshot executes via the startup queue but is NOT in the 378-node
#     global list -> registered through a different path (open question)
#
# This pass:
#   Q1  decompile FUN_1163c8b0 / FUN_1163cac0 (what vt[1] handlers call)
#   Q2  decompile FUN_11626090 (value application)
#   Q3  locate 'screenshot' / 'screenshot_with_hud' strings in .rdata and
#       list every code reference to them (the registration site)
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec6
# Output: logs/ghidra_console_exec6.txt

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec6.txt"
IMG_BASE = 0x10000000

FIXED = [
    ("int reg/apply FUN_1163c8b0",  0x1163c8b0),
    ("dbl reg/apply FUN_1163cac0",  0x1163cac0),
    ("value apply FUN_11626090",    0x11626090),
]

NEEDLES = [b"screenshot\x00", b"screenshot_with_hud\x00", b"stats\x00"]


def run(prog):
    mem = prog.getMemory()
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    refman = prog.getReferenceManager()

    _fh = open(OUT_PATH, "w", encoding="utf-8")

    def log(s):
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
    log("program=%s imagebase=0x%x rdata=[0x%x,0x%x) text=[0x%x,0x%x)"
        % (prog.getName(), IMG_BASE, RD_S, RD_E, TX_S, TX_E))

    from ghidra.app.decompiler import DecompInterface
    from ghidra.util.task import ConsoleTaskMonitor
    ifc = DecompInterface()
    ifc.openProgram(prog)
    mon = ConsoleTaskMonitor()

    def fn_at(addr):
        return fm.getFunctionAt(ds.getAddress(addr))

    def fn_containing(addr):
        return fm.getFunctionContaining(ds.getAddress(addr))

    def fn_name(addr):
        try:
            f = fn_at(addr)
            if f:
                return f.getName()
        except Exception:
            pass
        return "0x%x" % addr

    def decompile_va(va, label, timeout=240):
        log("=" * 78)
        log("FUNC %s  va=0x%x  (%s)" % (fn_name(va), va, label))
        log("=" * 78)
        try:
            f = fn_at(va) or fn_containing(va)
            if f is None:
                log("  (no function at/containing 0x%x)" % va)
                return
            try:
                res = ifc.decompileFunction(f, timeout, mon)
            except Exception as e:
                import traceback
                log("  decompile exception: %s" % e)
                log(traceback.format_exc())
                return
            if res.decompileCompleted():
                code = res.getDecompiledFunction().getC()
                for line in code.splitlines():
                    log(line)
            else:
                log("  decompile FAILED: %s" % res.getErrorMessage())
        except Exception as e:
            import traceback
            log("  UNEXPECTED in %s: %s" % (label, e))
            log(traceback.format_exc())

    # ---- Q1/Q2: registration & application callees ----
    for label, va in FIXED:
        decompile_va(va, label)
        log("")

    # ---- Q3: string xrefs ----
    log("=" * 78)
    log("string xrefs")
    log("=" * 78)
    # scan .rdata for the needles (exact, NUL-terminated)
    rd = read_range(RD_S, RD_E - RD_S)
    for needle in NEEDLES:
        log("")
        log("--- needle %r ---" % needle)
        start = 0
        found = 0
        while found < 8:
            i = rd.find(needle, start)
            if i < 0:
                break
            va = RD_S + i
            found += 1
            start = i + 1
            log("string @0x%x" % va)
            # all references to this address
            try:
                refs = refman.getReferencesTo(ds.getAddress(va))
                n = 0
                for r in refs:
                    n += 1
                    frm = r.getFromAddress()
                    fva = frm.getOffset() if frm else 0
                    f = fn_containing(fva) if TX_S <= fva < TX_E else None
                    log("  ref from 0x%x  in %s  (%s)"
                        % (fva, f.getName() if f else "?",
                           r.getReferenceType()))
                    if n > 20:
                        log("  ... (truncated)")
                        break
                if n == 0:
                    log("  (no references)")
            except Exception as e:
                import traceback
                log("  ref scan failed: %s" % e)
                log(traceback.format_exc())

    _fh.close()