# @runtime PyGhidra
# Phase-1 scanner for the FC3 camera CB investigation (CURRENT-ISSUES.md Q1-Q4).
#
# A. IAT xrefs: every call site of the interesting static imports, grouped by caller.
# B. Decompile of the callers of the high-signal imports (D3DX math, D3DReflect, ...).
# C. String scan for RTTI class names and embedded shader source.
# D. Float-constant scan of .text (zn=0.1f, 1280.0f, 720.0f).
#
# Outputs (plain files, safe to grep):
#   logs/ghidra_iat.txt       phase A
#   logs/ghidra_decomp.txt    phase B (decompiled pseudocode)
#   logs/ghidra_strings.txt   phase C
#   logs/ghidra_consts.txt    phase D

import os

OUT_DIR = r"C:\vibedev\fc3_taa\logs"

# imagebase 0x10000000 + IAT RVA, from tools/peimports.py on the real binary.
IAT = {
    "D3D11CreateDevice":            0x1be1944,
    "D3DXMatrixInverse":            0x1be194c,
    "D3DXMatrixTranspose":          0x1be1950,
    "D3DXPlaneNormalize":           0x1be1954,
    "D3DXPlaneTransform":           0x1be1958,
    "D3D11CreateTextureFromMemory": 0x1be1960,
    "D3D11SHProjectCubeMap":        0x1be1964,
    "D3D11FilterTexture":           0x1be1968,
    "D3D11SaveTextureToMemory":     0x1be196c,
    "D3D11GetImageInfoFromMemory":  0x1be1970,
    "D3D11SaveTextureToFileW":      0x1be1974,
    "CreateDXGIFactory1":           0x1be197c,
    "D3DDisassemble":               0x1be1020,
    "D3DReflect":                   0x1be1024,
}

DECOMPILE_IMPORTS = [
    "D3D11CreateDevice",
    "CreateDXGIFactory1",
    "D3DXMatrixInverse",
    "D3DXMatrixTranspose",
    "D3DXPlaneNormalize",
    "D3DXPlaneTransform",
    "D3DReflect",
    "D3DDisassemble",
]
DECOMPILE_MAX_PER_IMPORT = 30
DECOMPILE_TIMEOUT_S = 60

KEYWORDS = [
    "camera", "frustum", "viewproj", "view_proj", "taaparams", "taa", "jitter",
    "temporal", "antialias", "fxaa", "smaa", "msaa", "ssaa", "depthstencil",
    "shadowmap", "cascade", "reflector", "mirror", "probe", "shader",
    "technique", ".hlsl", ".fx", "vs_", "ps_", "cbuffer", "register(b",
    "float4x4", "row_major", "tex2d", "saturate", "lerp", "worldview",
    "invview", "projmatrix", "cameraanim", "screenshot", "watershadow",
]
STRING_MAX_PER_KEYWORD = 300

FLOAT_PATTERNS = {
    "0.1f (zn?)":   b"\xcd\xcc\xcc\x3d",
    "1280.0f":      b"\x00\x00\xa0\x44",
    "720.0f":       b"\x00\x00\x34\x44",
}
CONST_MAX_HITS = 100

prog = currentProgram
imgbase = prog.getImageBase()
fm = prog.getFunctionManager()
refMgr = prog.getReferenceManager()
print("scan: program=%s imagebase=%s" % (prog.getName(), imgbase))

# ---------------- Phase A: IAT xrefs ----------------
iat_lines = []
caller_map = {}  # name -> list of (Function-or-None, fromAddr, refType)

for name, rva in sorted(IAT.items()):
    addr = imgbase.add(rva)
    refs = refMgr.getReferencesTo(addr)
    callers = []
    while refs.hasNext():
        r = refs.next()
        fromAddr = r.getFromAddress()
        fn = fm.getFunctionContaining(fromAddr)
        callers.append((fn, fromAddr, r.getReferenceType().getName()))
    caller_map[name] = callers
    iat_lines.append("== %s  iat=%s  refs=%d" % (name, addr, len(callers)))
    for fn, fromAddr, rtype in callers[:100]:
        if fn is not None:
            iat_lines.append("   caller=%-28s entry=%-14s at=%-14s %s"
                             % (fn.getName(True), fn.getEntryPoint(), fromAddr, rtype))
        else:
            iat_lines.append("   caller=(none)                      at=%-14s %s" % (fromAddr, rtype))
    if len(callers) > 100:
        iat_lines.append("   ... %d more" % (len(callers) - 100))
    print("phase A: %s -> %d refs" % (name, len(callers)))

with open(os.path.join(OUT_DIR, "ghidra_iat.txt"), "w") as f:
    f.write("\n".join(iat_lines) + "\n")
print("phase A done: total refs=%d" % sum(len(v) for v in caller_map.values()))

# ---------------- Phase B: decompile callers ----------------
from ghidra.app.decompiler import DecompInterface

try:
    monitor
except NameError:
    from ghidra.util.task import ConsoleTaskMonitor
    monitor = ConsoleTaskMonitor()

decomp = DecompInterface()
decomp.openProgram(prog)

out = []
for name in DECOMPILE_IMPORTS:
    callers = caller_map.get(name, [])
    seen = {}  # entry-address string -> Function
    for fn, fromAddr, rtype in callers:
        if fn is None:
            continue
        seen.setdefault(str(fn.getEntryPoint()), fn)
    out.append("\n######## %s: %d refs, %d unique caller functions" % (name, len(callers), len(seen)))
    n = 0
    for fentry, fn in seen.items():
        if n >= DECOMPILE_MAX_PER_IMPORT:
            out.append("   ... %d more caller functions not decompiled" % (len(seen) - n))
            break
        out.append("\n--- %s @ %s ---" % (fn.getName(True), fn.getEntryPoint()))
        try:
            res = decomp.decompileFunction(fn, DECOMPILE_TIMEOUT_S, monitor)
            if res is not None and res.decompileCompleted():
                out.append(res.getDecompiledFunction().getC())
            else:
                out.append("   (decompile failed or timed out)")
        except Exception as e:
            out.append("   (decompile error: %s)" % e)
        n += 1
    print("phase B: %s -> %d functions decompiled" % (name, n))

decomp.dispose()
with open(os.path.join(OUT_DIR, "ghidra_decomp.txt"), "w") as f:
    f.write("\n".join(out) + "\n")
print("phase B done")

# ---------------- Phase C: strings ----------------
str_lines = []
hits = {k: 0 for k in KEYWORDS}
dataIt = prog.getListing().getDefinedData(True)
total = 0
while dataIt.hasNext():
    d = dataIt.next()
    try:
        v = d.getValue()
    except Exception:
        continue
    if not isinstance(v, str) or len(v) < 5:
        continue
    total += 1
    low = v.lower()
    for k in KEYWORDS:
        if k in low and hits[k] < STRING_MAX_PER_KEYWORD:
            hits[k] += 1
            str_lines.append("[%s] %s  %s" % (k, d.getAddress(), v[:200].replace("\n", "\\n")))
            break  # one bucket per string

with open(os.path.join(OUT_DIR, "ghidra_strings.txt"), "w") as f:
    f.write("scanned %d string data objects\n" % total)
    f.write("\n".join(str_lines) + "\n")
print("phase C done: %d strings scanned, %d hits" % (total, len(str_lines)))

# ---------------- Phase D: float constants in .text ----------------
blk = prog.getMemory().getBlock(".text")
if blk is None:
    print("phase D skipped: no .text block")
else:
    start = blk.getStart()
    size = blk.getSize()
    print("phase D: scanning %s %d bytes" % (start, size))
    data = prog.getMemory().getBytes(start, size)
    c_lines = []
    for label, pat in FLOAT_PATTERNS.items():
        pos = 0
        count = 0
        shown = 0
        while True:
            i = data.find(pat, pos)
            if i < 0:
                break
            count += 1
            if shown < CONST_MAX_HITS:
                shown += 1
                a = start.add(i)
                fn = fm.getFunctionContaining(a)
                fname = fn.getName(True) if fn is not None else "(none)"
                c_lines.append("%s  at=%s  func=%s" % (label, a, fname))
            pos = i + 1
        c_lines.append("== %s: %d occurrences" % (label, count))
        print("phase D: %s -> %d occurrences" % (label, count))
    with open(os.path.join(OUT_DIR, "ghidra_consts.txt"), "w") as f:
        f.write("\n".join(c_lines) + "\n")
    print("phase D done")

print("scan complete")