# FCXConsole investigation (Phase 1, static): what selects the game mode, what
# -editorpc does, and how the console UI / developer-only gating work.
#
# Method: locate needle strings inside .rdata (VA space), scan .text for LE
# VA references (push/mov imm32) to those strings, decompile every containing
# function once, plus a fixed set of known startup entry points. Also dumps the
# second launch-parameter string region around "-editorpc".
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_fcxconsole
# Output: logs/ghidra_fcxconsole.txt

import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_fcxconsole.txt"
IMG_BASE = 0x10000000

# needle strings (null-terminated exact match searched in .rdata)
NEEDLES = [
    b"-editorpc\x00",
    b"CFCXConsole\x00",              # game-mode class (standalone, not ...Service)
    b"CFCXConsoleService\x00",
    b"CFCXGRConsole",
    b"DoConsoleCommand",
    b"ConsoleDeveloperOnly",
    b"engine\\gamemodes\\GameModesConfig.xml\x00",
    b"SetGameMode",
    b"GameModeName",
    b"IGameModeService\x00",
    b"CGameSettingsService\x00",
]

# known startup entry points (Ghidra VAs from docs/LAUNCH_COMMANDS.md)
FIXED = [
    ("startup dispatcher",        0x11aa2fe0),
    ("default world launcher",    0x11aa2630),
    ("input param handler",       0x11aa0670),
    ("world start consumer",      0x10ee6510),
    ("host handler",              0x11aa0c50),
    ("benchmark launcher",        0x11aa14b0),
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

    # ---- locate blocks -----------------------------------------------------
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
    log(".text = [0x%x, 0x%x)  size=%d" % (TX_S, TX_E, TX_E - TX_S))
    log(".rdata= [0x%x, 0x%x)  size=%d" % (RD_S, RD_E, RD_E - RD_S))

    rdata_bytes = read_range(RD_S, RD_E - RD_S)
    text_bytes = read_range(TX_S, TX_E - TX_S)
    log("read .rdata %d bytes, .text %d bytes" % (len(rdata_bytes), len(text_bytes)))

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
        """Scan a function body for LE VA needles inside .rdata; resolve strings."""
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
        seen, seen_set = [], set()
        for i in range(0, len(data) - 3):
            v = struct.unpack_from("<I", data, i)[0]
            if RD_S <= v < RD_E:
                idx = v - RD_S
                if idx in seen_set:
                    continue
                seen_set.add(idx)
                s = read_str(v)
                if s and len(s) >= 3:
                    seen.append((lo + i, v, s))
        return seen

    # ---- find needle strings in .rdata -------------------------------------
    needle_vas = {}   # needle -> list of VAs
    for nd in NEEDLES:
        vas = []
        start = 0
        while True:
            i = rdata_bytes.find(nd, start)
            if i < 0:
                break
            vas.append(RD_S + i)
            start = i + 1
        needle_vas[nd] = vas
        log("needle %-42r -> %d occurrence(s) in .rdata: %s" %
            (nd.decode("latin-1"), len(vas), [hex(v) for v in vas[:8]]))

    # ---- scan .text for LE references to each needle VA ---------------------
    site_funcs = {}   # entry-offset -> (fn, [reasons])

    def add_fn(fn, reason):
        key = fn.getEntryPoint().getOffset()
        if key not in site_funcs:
            site_funcs[key] = [fn, []]
        site_funcs[key][1].append(reason)

    ref_sites = []    # (needle, string_va, site_va)
    for nd, vas in needle_vas.items():
        for sva in vas:
            imm = struct.pack("<I", sva)
            start = 0
            while True:
                i = text_bytes.find(imm, start)
                if i < 0:
                    break
                site_va = TX_S + i
                ref_sites.append((nd, sva, site_va))
                fn = fm.getFunctionContaining(ds.getAddress(site_va))
                if fn is not None:
                    add_fn(fn, "ref %s str=0x%x site=0x%x" %
                           (nd.decode("latin-1"), sva, site_va))
                else:
                    log("  site 0x%x refs %s : NO containing function (data?)" %
                        (site_va, nd.decode("latin-1")))
                start = i + 1
            # pointer tables in .rdata (report only)
            ptr_hits = []
            start = 0
            while len(ptr_hits) < 6:
                i = rdata_bytes.find(imm, start)
                if i < 0:
                    break
                ptr_hits.append(RD_S + i)
                start = i + 1
            if ptr_hits:
                log("  needle %s also referenced from .rdata at %s" %
                    (nd.decode("latin-1"), [hex(p) for p in ptr_hits]))

    log("")
    log("=== reference sites (%d) ===" % len(ref_sites))
    for nd, sva, site in ref_sites:
        log("  %-42r str=0x%x  site=0x%x" % (nd.decode("latin-1"), sva, site))

    # ---- fixed entry points -------------------------------------------------
    for name, va in FIXED:
        fn = fm.getFunctionContaining(ds.getAddress(va))
        if fn is None:
            log("FIXED %s @0x%x : NO FUNCTION" % (name, va))
        else:
            add_fn(fn, "fixed entry %s" % name)

    # ---- decompile unique functions ----------------------------------------
    log("")
    log("unique functions to decompile: %d" % len(site_funcs))
    for key in sorted(site_funcs):
        fn, reasons = site_funcs[key]
        log("")
        log("=" * 78)
        log("FUNC %s  entry=%s  size=%d" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        for r in reasons:
            log("  reason: %s" % r)
        log("=" * 78)
        strs = enum_rdata_strings(fn)
        if strs:
            log("-- .rdata strings referenced (%d):" % len(strs))
            for site, v, s in strs:
                log("   0x%x -> 0x%x  %r" % (site, v, s))
        log("-- pseudocode:")
        log(decompile_fn(fn))

    # ---- dump the second launch-param region around "-editorpc" ------------
    if needle_vas.get(b"-editorpc\x00"):
        base = needle_vas[b"-editorpc\x00"][0]
        lo = base - 0x900
        log("")
        log("=== second launch-param region around -editorpc (0x%x -0x900) ===" % base)
        data = read_range(lo, 0x1400)
        i = 0
        toks = []
        while i < len(data):
            j = data.find(b"\x00", i)
            if j < 0:
                break
            t = data[i:j]
            if len(t) >= 3 and all(32 <= c < 127 for c in t):
                toks.append((lo + i, t.decode("ascii")))
            i = j + 1
        for va, t in toks:
            log("  0x%x  %s" % (va, t))

    log("")
    log("WROTE %s (%d lines)" % (OUT_PATH, len(out)))
    _fh.close()