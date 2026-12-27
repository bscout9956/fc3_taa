# Phase 0 research, pass 4 (2026-12-27): prologue bytes for the bridge's
# fail-closed signature check. No decompilation - bytes only (fast).
#
# Targets:
#   FCS_Server_ExecuteConsole @ 0x10eeb400 (export ord 455) - 32 bytes
#   FCE_Engine_IsConsoleOpen  @ 0x10cbaf70 (export ord 162) - 16 bytes
#   executor FUN_1163f760     @ 0x1163f760 - 24 bytes (re-dump for the record)
#
# Run via research/run_launchcmds.py (pyghidra):
#   <ghidra venv python> research/run_launchcmds.py ghidra_console_exec4
# Output: logs/ghidra_console_exec4.txt

OUT_PATH = r"C:\vibedev\fc3_taa\logs\ghidra_console_exec4.txt"

TARGETS = [
    ("FCS_Server_ExecuteConsole", 0x10eeb400, 32),
    ("FCE_Engine_IsConsoleOpen",  0x10cbaf70, 16),
    ("executor FUN_1163f760",     0x1163f760, 24),
]


def run(prog):
    mem = prog.getMemory()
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

    for name, va, size in TARGETS:
        try:
            b = read_range(va, size)
            log("%s @0x%x (%d bytes):" % (name, va, size))
            log("  %s" % ", ".join("0x%02x" % x for x in b))
        except Exception as e:
            log("%s @0x%x : read failed: %s" % (name, va, e))

    log("WROTE %s (%d lines)" % (OUT_PATH, len(out)))
    _fh.close()