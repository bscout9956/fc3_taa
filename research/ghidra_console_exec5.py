# Phase 0 research, pass 5 (2026-12-27): what does the executor actually look
# up, and what is registered in retail?
#
# Pass 3/4 established:
#   executor FUN_1163f760(manager, &cmd_obj) starts with:
#       FUN_1179a440(&local_c, cmd_obj)        <- parse?
#       FUN_1163bcd0(manager, &local_c)        <- lookup?  (silent return if 0)
#   node list head DAT_12829bac; static registrations (dumpConsoleCommands,
#   cheat_pause_step) push nodes {vt, name_ptr, .., prev@+0xc, next@+0x10, ..}
#   node dtor calls FUN_1163ccf0(manager, node[1])  <- manager-side removal?
#   manager global DAT_12829ba8 = FUN_1163d160()    <- manager ctor
#
# This pass:
#   Q1  decompile FUN_1163bcd0 (executor lookup candidate)
#   Q2  decompile FUN_1179a440 (executor parse candidate)
#   Q3  decompile FUN_1163ccf0 (manager-side unregister) + FUN_1163d160 (ctor)
#       + FUN_1163c0e0 (touches list head near executor)
#   Q4  decompile FUN_111d5560 (refs screenshot_with_hud - retail registration?)
#       and list its .rdata string refs
#   Q5  dump vtable regions 0x11f3d9e0 / 0x11f3d9e8 / 0x11f3d9f0: resolve each
#       slot pointer to the containing function name
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec5
# Output: logs/ghidra_console_exec5.txt

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec5.txt"
IMG_BASE = 0x10000000

FIXED = [
    ("executor lookup FUN_1163bcd0",   0x1163bcd0),
    ("executor parse FUN_1179a440",    0x1179a440),
    ("mgr unregister FUN_1163ccf0",    0x1163ccf0),
    ("mgr ctor FUN_1163d160",          0x1163d160),
    ("list-head fn FUN_1163c0e0",      0x1163c0e0),
    ("mgr+0x3c list accessor FUN_1014bc70", 0x1014bc70),
    ("mgr+0x54 list accessor FUN_10132b30", 0x10132b30),
    ("dispatch via +0x3c FUN_1163f140",   0x1163f140),
    ("dispatch via +0x54 FUN_1163d710",   0x1163d710),
]

VTABLE_REGIONS = [
    ("vtable A @0x11f3d9e0", 0x11f3d9e0),
    ("vtable B @0x11f3d9e8", 0x11f3d9e8),
    ("vtable C @0x11f3d9f0", 0x11f3d9f0),
]


def run(prog):
    mem = prog.getMemory()
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    symtab = prog.getSymbolTable()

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

    def read_u32(addr):
        import struct
        return struct.unpack("<I", read_range(addr, 4))[0]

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
    log("program=%s imagebase=0x%x rdata=[0x%x,0x%x) text=[0x%x,0x%x)"
        % (prog.getName(), IMG_BASE, RD_S, RD_E, TX_S, TX_E))

    from ghidra.app.decompiler import DecompInterface
    from ghidra.util.task import ConsoleTaskMonitor
    ifc = DecompInterface()
    ifc.openProgram(prog)
    mon = ConsoleTaskMonitor()

    def fn_at(addr):
        f = fm.getFunctionAt(ds.getAddress(addr))
        return f

    def fn_containing(addr):
        return fm.getFunctionContaining(ds.getAddress(addr))

    def decompile_va(va, label):
        log("=" * 78)
        log("FUNC %s  va=0x%x  (%s)" % (fn_name(va), va, label))
        log("=" * 78)
        try:
            f = fn_at(va) or fn_containing(va)
            if f is None:
                log("  (no function at/containing 0x%x)" % va)
                return
            try:
                res = ifc.decompileFunction(f, 240, mon)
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

    def fn_name(addr):
        try:
            syms = list(symtab.getSymbols(ds.getAddress(addr), True))
            if syms:
                return syms[0].getName()
        except Exception:
            pass
        try:
            f = fn_at(addr)
            if f:
                return f.getName()
        except Exception:
            pass
        return "0x%x" % addr

    # Q5 first: vtable contents (cheap, anchors everything else)
    for label, va in VTABLE_REGIONS:
        log("=" * 78)
        log("%s" % label)
        log("=" * 78)
        try:
            for slot in range(8):
                ptr = read_u32(va + slot * 4)
                tgt = fn_containing(ptr) if TX_S <= ptr < TX_E else None
                log("  slot %d [+0x%02x]: 0x%08x  %s"
                    % (slot, slot * 4, ptr,
                       tgt.getName() if tgt else "(not in .text)"))
        except Exception as e:
            import traceback
            log("  UNEXPECTED in %s: %s" % (label, e))
            log(traceback.format_exc())
        log("")

    # Q1-Q4: decompiles
    for label, va in FIXED:
        decompile_va(va, label)
        log("")

    # Q4b: string refs inside FUN_111d5560 (names it registers)
    log("=" * 78)
    log("string refs in FUN_111d5560 (screenshot registrant)")
    log("=" * 78)
    try:
        f = fn_at(0x111d5560)
        if f is not None:
            body = f.getBody()
            # scan the function bytes for .rdata address immediates (push/mov of
            # string pointers) - reliable enough to list the names it references
            import struct
            fb = read_range(f.getEntryPoint().getOffset(), body.getLength())
            for i in range(len(fb) - 4):
                v = struct.unpack("<I", fb[i:i + 4])[0]
                if RD_S <= v < RD_E:
                    s = read_str(v, 64)
                    if s and all(32 <= ord(c) < 127 for c in s) and len(s) >= 3:
                        log("  site=0x%08x str=0x%x %r" % (f.getEntryPoint().getOffset() + i, v, s))
    except Exception as e:
        import traceback
        log("  UNEXPECTED in Q4b: %s" % e)
        log(traceback.format_exc())

    _fh.close()
