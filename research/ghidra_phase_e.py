# @runtime PyGhidra
# Phase E: trace the shader-parameter registry strings into code.
#
# Addresses are authoritative (tools/fix_rva.py: correct PE section parse).
# The earlier raw scan reported file offsets as RVAs; .rdata has
# rva = file_offset + 0x1a00, so every old address was 0x1a00 too low.
#
# Two discovery paths per string:
#   L1a: Ghidra references to the string address (works when auto-analysis made them)
#   L1b: manual byte scan of .text and .rdata for the 4-byte LE absolute address.
#         .text hit  -> instruction loads the address; its function is a candidate
#                       registrant/filler (decompile it).
#         .rdata hit -> pointer slot; walk Ghidra refs to the slot (L2).
# Then decompile the discovered functions.
#
# Output: logs/ghidra_phase_e.txt

import os
import struct

OUT_DIR = r"C:\vibedev\fc3_taa\logs"

# Full Ghidra addresses (imagebase 0x10000000 + authoritative RVA).
TARGETS = {
    "CViewportShaderParameterProvider":       0x11f698c4,
    "CViewportShaderParameterProviderDirect": 0x11f698e8,
    "ViewProjectionMatrix":                   0x11f69910,
    "ViewRotProjectionMatrix":                0x11f69978,
    "CameraRight":                            0x11f69a24,
    "CameraDirection_FOVDeg":                 0x11f69a30,
    "CameraNearPlaneSize":                    0x11f69a70,
    "CullingViewProjectionMatrix":            0x11f69c80,
    "WorldViewProjectionMatrix":              0x11f6d33c,
    "PreviousViewMatrix":                     0x11f6cd90,
    "PreviousViewProjectionMatrix":           0x11f6cdc0,
    "CPostFxMotionBlurParameterProvider":     0x11f6cd14,
    "CAARendererParameterProvider":           0x11f6f004,
    "FXAAParams":                             0x11f6f038,
    "InvViewRotProjectionMatrix":             0x11f664d8,
}

DECOMPILE_MAX_PER_TARGET = 12
DECOMPILE_TIMEOUT_S = 180
MAX_SHOW = 40

prog = currentProgram
imgbase = prog.getImageBase()
fm = prog.getFunctionManager()
refMgr = prog.getReferenceManager()
mem = prog.getMemory()
print("phase E: program=%s imagebase=%s" % (prog.getName(), imgbase))


def read_block(name):
    """Return (start_address, python bytes) for a memory block, or (None, None)."""
    blk = mem.getBlock(name)
    if blk is None:
        return None, None
    start = blk.getStart()
    size = int(blk.getSize())
    try:
        import jpype
        buf = jpype.JArray(jpype.JByte)(size)
        mem.getBytes(start, buf)
        return start, bytes(buf)
    except Exception as e:
        print("phase E: read_block(%s) failed: %s" % (name, e))
        return None, None


text_start, text_bytes = read_block(".text")
rdata_start, rdata_bytes = read_block(".rdata")
print("phase E: .text=%s .rdata=%s" %
      (text_start if text_start else "n/a", rdata_start if rdata_start else "n/a"))


def scan(buf, base, pat, limit):
    hits = []
    if buf is None:
        return hits
    pos = 0
    while len(hits) < limit:
        i = buf.find(pat, pos)
        if i < 0:
            break
        hits.append(base.add(i))
        pos = i + 1
    return hits


out = []
decomp_targets = {}  # entry-str -> (label, Function)

for label, addr in sorted(TARGETS.items(), key=lambda kv: kv[1]):
    pat = struct.pack("<I", int(addr))
    out.append("\n######## %s  str@%s" % (label, addr))

    code_funcs = {}
    data_slots = []

    # L1a: Ghidra references to the string
    ghidra_refs = []
    try:
        refs = refMgr.getReferencesTo(addr)
        while refs.hasNext():
            r = refs.next()
            ghidra_refs.append((r.getFromAddress(), r.getReferenceType().getName()))
    except Exception as e:
        out.append("  L1a error: %s" % e)
    out.append("  L1a ghidra refs: %d" % len(ghidra_refs))
    for fromAddr, rtype in ghidra_refs[:MAX_SHOW]:
        fn = fm.getFunctionContaining(fromAddr)
        fname = fn.getName(True) if fn is not None else "(no function)"
        out.append("    <- %-14s %-16s in %s" % (fromAddr, rtype, fname))
        if fn is not None:
            code_funcs.setdefault(str(fn.getEntryPoint()), fn)

    # L1b: manual scan of .text for the address as a 4-byte immediate
    if text_bytes is not None:
        text_hits = scan(text_bytes, text_start, pat, 200)
        out.append("  L1b .text immediate hits: %d" % len(text_hits))
        for a in text_hits[:MAX_SHOW]:
            fn = fm.getFunctionContaining(a)
            fname = fn.getName(True) if fn is not None else "(no function)"
            out.append("    code@ %-14s in %s" % (a, fname))
            if fn is not None:
                code_funcs.setdefault(str(fn.getEntryPoint()), fn)

        # L1b: manual scan of .rdata for pointer slots
        rdata_hits = scan(rdata_bytes, rdata_start, pat, 200)
        out.append("  L1b .rdata pointer slots: %d" % len(rdata_hits))
        for slot in rdata_hits[:MAX_SHOW]:
            out.append("    slot@ %s" % slot)
            data_slots.append(slot)

    # L2: references to each pointer slot -> functions
    l2_funcs = {}
    for slot in data_slots:
        try:
            refs2 = refMgr.getReferencesTo(slot)
        except Exception:
            continue
        while refs2.hasNext():
            r2 = refs2.next()
            f2 = fm.getFunctionContaining(r2.getFromAddress())
            if f2 is not None:
                l2_funcs.setdefault(str(f2.getEntryPoint()), f2)
    for f2 in l2_funcs.values():
        out.append("    L2 func: %s @ %s" % (f2.getName(True), f2.getEntryPoint()))

    for fn in code_funcs.values():
        decomp_targets.setdefault(str(fn.getEntryPoint()), (label, fn))
    for fn in l2_funcs.values():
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
budget = DECOMPILE_MAX_PER_TARGET * len(TARGETS)
out.append("\n\n================ DECOMPILES (%d candidates, budget %d) ================"
           % (len(decomp_targets), budget))
for entry, (label, fn) in decomp_targets.items():
    if count >= budget:
        out.append("... decompile budget exhausted")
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
    print("phase E: decompiled %d/%d (%s)" % (count, len(decomp_targets), fn.getName(True)))

decomp.dispose()
with open(os.path.join(OUT_DIR, "ghidra_phase_e.txt"), "w") as f:
    f.write("\n".join(out) + "\n")
print("phase E complete: %d functions decompiled" % count)