"""List direct callers of the native camera setup and matrix builder."""

from ghidra.app.decompiler import DecompInterface


def run(program):
    space = program.getAddressFactory().getDefaultAddressSpace()
    refs = program.getReferenceManager()
    functions = program.getFunctionManager()
    for target in (0x118AC710, 0x11503F60):
        print(f"=== {target:08x} ===")
        for ref in refs.getReferencesTo(space.getAddress(target)):
            if ref.getReferenceType().isCall():
                address = ref.getFromAddress()
                print(address, functions.getFunctionContaining(address))
    decompiler = DecompInterface()
    try:
        decompiler.openProgram(program)
        for address in (0x1175CFAD, 0x11502020):
            function = functions.getFunctionContaining(space.getAddress(address))
            if function is not None:
                result = decompiler.decompileFunction(function, 30, None)
                if result.decompileCompleted():
                    print(result.getDecompiledFunction().getC())
    finally:
        decompiler.dispose()
