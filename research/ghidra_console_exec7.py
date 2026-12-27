# Phase 0 research, pass 7 (2026-12-27): command registration container.
#
# Pass 6 established:
#   FUN_1163c8b0/cac0 = cvar get-or-create into the manager sorted list
#     (mgr+0x54) - existing name -> return current value; new -> create via
#     FUN_11629850 + insert FUN_10132a30.
#   FUN_1163d890(manager, vtable, handler, name, desc, flags, x) = COMMAND
#     registration (screenshot family + IGE + quit + gfx_disable_* etc).
#     Which container does it fill? flat array mgr+0x8c or BST mgr+0x3c?
#
# This pass:
#   Q1  decompile FUN_1163d890 (command registration)
#   Q2  decompile FUN_10132a30 (sorted-list insert, confirms mgr+0x54)
#   Q3  dump command vtables PTR_FUN_11f39c64 / PTR_FUN_1201a0c4 /
#       PTR_FUN_120412a4 (dispatch slot resolution)
#   Q4  read string at DAT_11fb49b8 ("Quit game." command name)
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec7
# Output: logs/ghidra_console_exec7.txt

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec7.txt"
IMG_BASE = 0x10000000

FIXED = [
    ("cmd register FUN_1163d890",  0x1163d890),
    ("sorted insert FUN_10132a30", 0x10132a30),
]

# vtable pointers are stored as PTR_ labels; resolve their addresses from the
# symbol table / data refs. These are the addresses Ghidra named:
VTABLES = [
    ("PTR_FUN_11f39c64 (screenshot cmd vt)", 0x11f39c64),
    ("PTR_FUN_1201a0c4 (cmd vt B)",          0x1201a0c4),
    ("PTR_FUN_120412a4 (cmd vt C)",          0x120412a4),
]

STR_VA = 0x11fb49b8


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

    def read_range(addr, size):
        import jpype
        buf = jpype.JArray(jpype.JByte)(size)
        mem.getBytes(ds.getAddress(addr), buf)
        return bytes(buf)

    def read_u32(addr):
        import struct
        return struct.unpack("<I", read_range(addr, 4))[0]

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
                for line in res.getDecompiledFunction().getC().splitlines():
                    log(line)
            else:
                log("  decompile FAILED: %s" % res.getErrorMessage())
        except Exception as e:
            import traceback
            log("  UNEXPECTED in %s: %s" % (label, e))
            log(traceback.format_exc())

    # ---- Q1/Q2 ----
    for label, va in FIXED:
        decompile_va(va, label)
        log("")

    # ---- Q3: command vtables ----
    for label, va in VTABLES:
        log("=" * 78)
        log("%s @0x%x" % (label, va))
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
            log("  UNEXPECTED: %s" % e)
            log(traceback.format_exc())
        log("")

    # ---- Q4: quit command name string ----
    log("=" * 78)
    log("string @0x%x" % STR_VA)
    log("=" * 78)
    try:
        log("  %r" % read_str(STR_VA))
    except Exception as e:
        log("  read failed: %s" % e)

    _fh.close()