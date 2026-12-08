# @runtime PyGhidra
# Phase F: find the code that POPULATES the viewport provider block (Q2) and the
# code around the D3DX math wrapper (matrix construction).
#
# The registration functions (FUN_101aa240 / FUN_101ab6d0) only build the
# name->offset metadata; the per-frame FILL function writes the actual matrices
# into the block whose base pointer lives in _DAT_128bb0e8 (viewport) /
# _DAT_128bb0c0 (Direct). Xrefs to those globals + callers of the D3DX math
# wrapper FUN_11508160 should surface the fill / upload / construction code.
#
# Output: logs/ghidra_phase_f.txt

import os

OUT_DIR = r"C:\vibedev\fc3_taa\logs"

prog = currentProgram
imgbase = prog.getImageBase()
imgoff = imgbase.getOffset()
fm = prog.getFunctionManager()
refMgr = prog.getReferenceManager()


def A(absaddr):
    """Python int absolute address -> real Ghidra Address (JPype overload fix)."""
    return imgbase.add(absaddr - imgoff)


# Globals + functions to trace callers of.
XREF_TARGETS = {
    "_DAT_128bb0e8 (viewport block base)": 0x128bb0e8,
    "_DAT_128bb0c0 (Direct block base)":   0x128bb0c0,
    "FUN_11508160 (D3DX math wrapper)":    0x11508160,
    "FUN_101aa240 (viewport registration)": 0x101aa240,
    "FUN_101ab6d0 (Direct registration)":   0x101ab6d0,
}

DECOMPILE_MAX = 24
DECOMPILE_TIMEOUT_S = 180
MAX_SHOW = 30

out = []
decomp_targets = {}

for label, absaddr in sorted(XREF_TARGETS.items(), key=lambda kv: kv[1]):
    addr = A(absaddr)
    out.append("\n######## %s @ %s" % (label, addr))
    funcs = {}
    n = 0
    try:
        refs = refMgr.getReferencesTo(addr)
        while refs.hasNext():
            r = refs.next()
            n += 1
            fromAddr = r.getFromAddress()
            fn = fm.getFunctionContaining(fromAddr)
            if n <= MAX_SHOW:
                fname = fn.getName(True) if fn is not None else "(no function)"
                out.append("    <- %-14s %-14s in %s" % (fromAddr, r.getReferenceType().getName(), fname))
            if fn is not None:
                funcs.setdefault(str(fn.getEntryPoint()), fn)
    except Exception as e:
        out.append("    error: %s" % e)
    out.append("  total refs: %d, unique functions: %d" % (n, len(funcs)))
    for fn in funcs.values():
        decomp_targets.setdefault(str(fn.getEntryPoint()), (label, fn))

from ghidra.app.decompiler import DecompInterface

try:
    monitor
except NameError:
    from ghidra.util.task import ConsoleTaskMonitor
    monitor = ConsoleTaskMonitor()

decomp = DecompInterface()
decomp.openProgram(prog)

count = 0
out.append("\n\n================ DECOMPILES (%d candidates, max %d) ================"
           % (len(decomp_targets), DECOMPILE_MAX))
for entry, (label, fn) in decomp_targets.items():
    if count >= DECOMPILE_MAX:
        out.append("... decompile budget exhausted (%d more)" % (len(decomp_targets) - count))
        break
    count += 1
    out.append("\n--- [%s] %s @ %s ---" % (label, fn.getName(True), fn.getEntryPoint()))
    try:
        res = decomp.decompileFunction(fn, DECOMPILE_TIMEOUT_S, monitor)
        if res is not None and res.decompileCompleted():
            out.append(res.getDecompiledFunction().getC())
        else:
            out.append("   (decompile failed or timed out)")
    except Exception as e:
        out.append("   (decompile error: %s)" % e)
    print("phase F: decompiled %d/%d (%s)" % (count, len(decomp_targets), fn.getName(True)))

decomp.dispose()
with open(os.path.join(OUT_DIR, "ghidra_phase_f.txt"), "w") as f:
    f.write("\n".join(out) + "\n")
print("phase F complete: %d functions decompiled" % count)