# Map the four WER fault offsets (FC3_d3d11.dll, 0xc0000005) to containing
# functions, to see whether the teleport-poke crashes cluster in one subsystem.
# Run via: <ghidra venv python> research/run_launchcmds.py ghidra_crashsites
# (research/run_launchcmds.py takes the module name as argv[1].)

IMG_BASE = 0x10000000
FAULTS = [0x015a4c7f, 0x0163a08b, 0x008a97d9, 0x014219a9]


def run(prog):
    fm = prog.getFunctionManager()
    ds = prog.getAddressFactory().getDefaultAddressSpace()
    from ghidra.app.decompiler import DecompInterface
    iface = DecompInterface()
    iface.openProgram(prog)
    for off in FAULTS:
        va = IMG_BASE + off
        addr = ds.getAddress(va)
        f = fm.getFunctionContaining(addr)
        if f is None:
            print(f"{off:#010x} va={va:#010x}: NO FUNCTION (data/thunk?)")
            continue
        entry = f.getEntryPoint()
        size = f.getBody().getNumAddresses()
        off_in = va - int(entry.getOffset())
        print(f"{off:#010x} va={va:#010x}: {f.getName()} "
              f"entry={entry.getOffset():#010x} size={size} off_in_func={off_in:#x}")
        try:
            res = iface.decompileFunction(f, 120, None)
            code = res.getDecompiledFunction()
            print(code.getC() if code else "<no decompile>")
        except Exception as e:  # decompile is best-effort
            print(f"  <decompile failed: {e}>")
        print("-" * 60)
