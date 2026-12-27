# Phase 0 research, pass 8 (2026-12-27): the command container.
#
# Pass 7 established:
#   FUN_1163d890(mgr, name, packed{vt,handler}, desc, ...) is a thin wrapper
#   -> FUN_1163c630(mgr, name, packed, desc, ..., &str, x, y) is the real
#      command registration. Which container does it fill - the flat dispatch
#      array mgr+0x8c (read by executor lookup FUN_1163bcd0) or the sorted
#      list mgr+0x54 (used by the cvar get-or-create FUN_1163c8b0)?
#
# This pass: decompile FUN_1163c630 only.
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec8
# Output: logs/ghidra_console_exec8.txt

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec8.txt"
IMG_BASE = 0x10000000

FIXED = [
    ("cmd container FUN_1163c630", 0x1163c630),
]


def run(prog):
    mem = prog.getMemory()
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()

    _fh = open(OUT_PATH, "w", encoding="utf-8")

    def log(s):
        _fh.write(s + "\n")
        _fh.flush()
        try:
            print(s, flush=True)
        except UnicodeEncodeError:
            print(s.encode("ascii", "replace").decode("ascii"), flush=True)

    def get_block(names):
        for n in names:
            b = mem.getBlock(n)
            if b is not None:
                return b
        return None

    text = get_block([".text", "text"])
    TX_S, TX_E = text.getStart().getOffset(), text.getEnd().getOffset()
    log("program=%s imagebase=0x%x text=[0x%x,0x%x)"
        % (prog.getName(), IMG_BASE, TX_S, TX_E))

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

    def decompile_va(va, label, timeout=300):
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
                for line in res.getDecompiledFunction().getC().splitlines():
                    log(line)
            else:
                log("  decompile FAILED: %s" % res.getErrorMessage())
        except Exception as e:
            import traceback
            log("  UNEXPECTED in %s: %s" % (label, e))
            log(traceback.format_exc())

    for label, va in FIXED:
        decompile_va(va, label)
        log("")

    _fh.close()