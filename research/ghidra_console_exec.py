# Phase 0 research (2026-12-27): find a runtime-callable console command
# executor in retail FC3_d3d11.dll. Questions:
#   Q1  What is the startup command queue? (globals touched by the helpers
#       FUN_10002a50 strlen / FUN_10001ec0 queue-copy / FUN_10037dc0 append)
#   Q2  Who consumes the queue - one-shot drain at init, or a per-tick
#       consumer that a runtime append could ride on?
#   Q3  Where is the per-command executor behind the Game:<Fn>(%%) /
#       System:<Fn>(%%) dispatch table (CDominoConsoleCommandManager)?
#   Q4  Is the stubbed Lua native DoConsoleCommand (FUN_106f6940, 33 c0 c3)
#       referenced by anything?
#   Q5  Is there execution-side developer-only gating?
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec
# Output: logs/ghidra_console_exec.txt

import re
import struct

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec.txt"

# Console command manager / dispatch needles (exact, null-terminated where
# it disambiguates; substring matches are reported as-is).
NEEDLES = [
    b"CDominoConsoleCommandManager\x00",
    b"ConsoleCommandManager\x00",
    b"RegisterConsoleCommand\x00",
    b"UnregisterConsoleCommand\x00",
    b"DoConsoleCommand\x00",
    b"RunBatch\x00",
    b"dumpConsoleCommands\x00",
    b"console_execute_buffer\x00",
    b"toggle_console\x00",
    b"LogConsoleRetail\x00",
    b"LogConsole\x00",
    b"ConsoleDeveloperOnly\x00",
    b"UseInConsole\x00",
    b"CFCXGRConsole\x00",
    b"cheat_pause_step\x00",
    b"SetMaxFrameRate\x00",
    b"screenshot_with_hud\x00",
    b"Game:",
    b"System:",
]

# Fixed entry points (VAs from docs/LAUNCH_COMMANDS.md / FCXCONSOLE.md).
FIXED = [
    ("queue strlen helper",        0x10002a50),
    ("queue copy helper",          0x10001ec0),
    ("queue append helper",        0x10037dc0),
    ("lua stub DoConsoleCommand",  0x106f6940),
    ("native registration table",  0x11b31fc0),
    ("startup dispatcher",         0x11aa2fe0),
]

# Call-scan targets: functions we want all E8 callers of.
CALL_TARGETS = [
    ("queue append helper",       0x10037dc0),
    ("lua stub DoConsoleCommand", 0x106f6940),
]

DAT_RE = re.compile(r"DAT_([0-9a-fA-F]{6,})")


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

    def fn_at(va):
        return fm.getFunctionContaining(ds.getAddress(va))

    # ---- decompile set ------------------------------------------------------
    site_funcs = {}   # entry-offset -> [fn, [reasons]]

    def add_fn(fn, reason):
        key = fn.getEntryPoint().getOffset()
        if key not in site_funcs:
            site_funcs[key] = [fn, []]
        if reason not in site_funcs[key][1]:
            site_funcs[key][1].append(reason)

    # ---- Q1: fixed helpers + DAT_ global extraction --------------------------
    log("")
    log("=== Q1/Q4: fixed entry points ===")
    dat_hits = {}     # dat_va -> [reasons]
    for name, va in FIXED:
        fn = fn_at(va)
        if fn is None:
            log("FIXED %s @0x%x : NO FUNCTION" % (name, va))
            continue
        log("")
        log("-" * 78)
        log("FIXED %s : %s entry=%s size=%d" %
            (name, fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        add_fn(fn, "fixed: %s" % name)
        code = decompile_fn(fn)
        log("-- pseudocode:")
        log(code)
        for m in set(DAT_RE.findall(code)):
            try:
                dat = int(m, 16)
            except ValueError:
                continue
            if RD_S <= dat < RD_E:
                why = "rdata string/data"
            else:
                why = "data global (queue candidate)"
            dat_hits.setdefault(dat, []).append("%s: %s" % (name, why))
            log("  DAT_ reference: 0x%x (%s)" % (dat, why))
        # byte dump for stub verification
        if va == 0x106f6940:
            b = read_range(va, 16)
            log("  stub bytes: %s" % " ".join("%02x" % x for x in b))

    # hexdump every non-rdata DAT_ candidate (queue globals live in .data/.bss)
    log("")
    log("=== queue global candidates (non-.rdata DAT_ from helpers) ===")
    for dat in sorted(dat_hits):
        if RD_S <= dat < RD_E:
            continue
        log("")
        log("DAT 0x%x  reasons: %s" % (dat, "; ".join(dat_hits[dat])))
        try:
            dump = read_range(dat, 64)
            log("  bytes: %s" % " ".join("%02x" % x for x in dump))
        except Exception as e:
            log("  (unreadable: %s)" % e)

    # ---- Q2: xref scan for queue globals in .text ---------------------------
    log("")
    log("=== Q2: .text references to queue global candidates ===")
    queue_dat = [d for d in dat_hits if not (RD_S <= d < RD_E)]
    for dat in queue_dat:
        imm = struct.pack("<I", dat)
        start = 0
        n = 0
        while True:
            i = text_bytes.find(imm, start)
            if i < 0:
                break
            site_va = TX_S + i
            fn = fn_at(site_va)
            fname = fn.getName() if fn else "NO-FUNCTION"
            log("  DAT 0x%x  site=0x%x  fn=%s" % (dat, site_va, fname))
            if fn is not None:
                add_fn(fn, "xref queue global DAT_0x%x" % dat)
            start = i + 1
            n += 1
            if n >= 60:
                log("  DAT 0x%x : (capped at 60 sites)" % dat)
                break

    # ---- needle scan ---------------------------------------------------------
    log("")
    log("=== needle strings in .rdata ===")
    needle_vas = {}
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
        log("needle %-40r -> %d occurrence(s): %s" %
            (nd.decode("latin-1"), len(vas), [hex(v) for v in vas[:8]]))

    log("")
    log("=== .text references to needle strings ===")
    for nd, vas in needle_vas.items():
        for sva in vas:
            imm = struct.pack("<I", sva)
            start = 0
            n = 0
            while True:
                i = text_bytes.find(imm, start)
                if i < 0:
                    break
                site_va = TX_S + i
                fn = fn_at(site_va)
                fname = fn.getName() if fn else "NO-FUNCTION(data?)"
                log("  %-40r str=0x%x site=0x%x fn=%s" %
                    (nd.decode("latin-1"), sva, site_va, fname))
                if fn is not None:
                    add_fn(fn, "needle %r" % nd.decode("latin-1"))
                start = i + 1
                n += 1
                if n >= 40:
                    log("  needle %r str=0x%x : (capped at 40 sites)" %
                        (nd.decode("latin-1"), sva))
                    break
            # pointer tables in .rdata (registration tables / vtables)
            ptrs = []
            start = 0
            while len(ptrs) < 8:
                i = rdata_bytes.find(imm, start)
                if i < 0:
                    break
                ptrs.append(RD_S + i)
                start = i + 1
            if ptrs:
                log("  needle %r str=0x%x also in .rdata table(s): %s" %
                    (nd.decode("latin-1"), sva, [hex(p) for p in ptrs]))

    # ---- Q4: E8 call-scan for stub + append helper ---------------------------
    log("")
    log("=== E8 call sites (callers) ===")
    for name, tva in CALL_TARGETS:
        callers = []
        for i in range(len(text_bytes) - 5):
            if text_bytes[i] != 0xE8:
                continue
            rel = struct.unpack_from("<i", text_bytes, i + 1)[0]
            tgt = TX_S + i + 5 + rel
            if tgt == tva:
                site_va = TX_S + i
                fn = fn_at(site_va)
                callers.append((site_va, fn))
        log("callers of %s @0x%x : %d" % (name, tva, len(callers)))
        for site_va, fn in callers[:30]:
            log("  site=0x%x fn=%s" % (site_va, fn.getName() if fn else "NO-FUNCTION"))
            if fn is not None:
                add_fn(fn, "calls %s" % name)

    # ---- dispatch table region dump ------------------------------------------
    log("")
    log("=== dispatch table region around screenshot_with_hud (strings) ===")
    hits = needle_vas.get(b"screenshot_with_hud\x00", [])
    if hits:
        base = hits[0]
        lo = max(RD_S, base - 0x6000)
        hi = min(RD_E, base + 0x6000)
        data = read_range(lo, hi - lo)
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
        log("region [0x%x, 0x%x): %d strings" % (lo, hi, len(toks)))
        for va, t in toks:
            log("  0x%x  %s" % (va, t))

    # ---- decompile unique functions ------------------------------------------
    log("")
    log("unique functions to decompile: %d" % len(site_funcs))
    order = sorted(site_funcs, key=lambda k: -len(site_funcs[k][1]))
    for key in order:
        fn, reasons = site_funcs[key]
        log("")
        log("=" * 78)
        log("FUNC %s  entry=%s  size=%d" %
            (fn.getName(), fn.getEntryPoint(), fn.getBody().getNumAddresses()))
        for r in reasons:
            log("  reason: %s" % r)
        log("=" * 78)
        log(decompile_fn(fn))

    log("")
    log("WROTE %s (%d lines)" % (OUT_PATH, len(out)))
    _fh.close()