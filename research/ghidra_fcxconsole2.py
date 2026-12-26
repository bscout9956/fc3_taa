# FCXConsole investigation (Phase 1b, static follow-up):
#  - DoConsoleCommand Lua-native (FUN_106f6940): execution + dev-only gating
#  - consumers of the -editorpc global (DAT_1218852e) and the non-editor global (DAT_12188530)
#  - TogglePause native (FUN_1065ead0) - relevant to the pause-detection problem
#  - mode-name selection probes: references to Single/FCXSingle/FCXEditor mode strings
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_fcxconsole2
# Output: logs/ghidra_fcxconsole2.txt

import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_fcxconsole2.txt"
IMG_BASE = 0x10000000

# data globals to find consumers of (VA in .data/.bss)
DATA_TARGETS = {
    "DAT_1218852e (editorpc on)":  0x1218852e,
    "DAT_12188530 (editorpc off)": 0x12188530,
}

# fixed function entries to decompile
FIXED = [
    ("DoConsoleCommand native", 0x106f6940),
    ("TogglePause native",      0x1065ead0),
]

# mode-name string needles (search .rdata, then .text refs)
NEEDLES = [
    b"FCXSingle\x00",
    b"Single\x00",
    b"FCXEditor\x00",
    b"EditorIGE\x00",
    b"FCXConsole\x00",
    b"Console\x00",
]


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

    def read_str(va, maxlen=120):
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

    text = get_block([".text", "text"])
    TX_S, TX_E = text.getStart().getOffset(), text.getEnd().getOffset()
    text_bytes = read_range(TX_S, TX_E - TX_S)
    log(".text = [0x%x, 0x%x) size=%d" % (TX_S, TX_E, TX_E - TX_S))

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

    site_funcs = {}

    def add_fn(fn, reason):
        key = fn.getEntryPoint().getOffset()
        if key not in site_funcs:
            site_funcs[key] = [fn, []]
        site_funcs[key][1].append(reason)

    # ---- consumers of data globals -----------------------------------------
    for name, va in DATA_TARGETS.items():
        imm = struct.pack("<I", va)
        start = 0
        hits = 0
        while hits < 40:
            i = text_bytes.find(imm, start)
            if i < 0:
                break
            site_va = TX_S + i
            fn = fm.getFunctionContaining(ds.getAddress(site_va))
            if fn is not None:
                add_fn(fn, "%s ref @0x%x" % (name, site_va))
                hits += 1
            start = i + 1
        log("%s : %d code reference(s)" % (name, hits))

    # ---- fixed entries ------------------------------------------------------
    for name, va in FIXED:
        fn = fm.getFunctionContaining(ds.getAddress(va))
        if fn is None:
            log("FIXED %s @0x%x : NO FUNCTION" % (name, va))
        else:
            add_fn(fn, "fixed %s" % name)

    # ---- mode-name needles --------------------------------------------------
    rdata = get_block([".rdata", "rdata"])
    RD_S, RD_E = rdata.getStart().getOffset(), rdata.getEnd().getOffset()
    rdata_bytes = read_range(RD_S, RD_E - RD_S)
    for nd in NEEDLES:
        vas = []
        start = 0
        while len(vas) < 6:
            i = rdata_bytes.find(nd, start)
            if i < 0:
                break
            vas.append(RD_S + i)
            start = i + 1
        if not vas:
            log("needle %r : none in .rdata" % nd.decode("latin-1"))
            continue
        for sva in vas:
            imm = struct.pack("<I", sva)
            start = 0
            n = 0
            while n < 12:
                i = text_bytes.find(imm, start)
                if i < 0:
                    break
                site_va = TX_S + i
                fn = fm.getFunctionContaining(ds.getAddress(site_va))
                if fn is not None:
                    add_fn(fn, "needle %s str=0x%x site=0x%x" %
                           (nd.decode("latin-1"), sva, site_va))
                    n += 1
                start = i + 1
            log("needle %-16r str=0x%x -> %d code ref(s)" %
                (nd.decode("latin-1"), sva, n))

    # ---- decompile ----------------------------------------------------------
    log("")
    log("unique functions: %d" % len(site_funcs))
    for key in sorted(site_funcs):
        fn, reasons = site_funcs[key]
        log("")
        log("=" * 78)
        log("FUNC %s entry=%s size=%d" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        for r in reasons:
            log("  reason: %s" % r)
        log("=" * 78)
        log(decompile_fn(fn))

    log("")
    log("WROTE %s (%d lines)" % (OUT_PATH, len(out)))
    _fh.close()