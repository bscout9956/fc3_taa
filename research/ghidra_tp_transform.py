"""Decompile functions reached by the live teleport position trace."""

from ghidra.app.decompiler import DecompInterface


def run(prog):
    fm = prog.getFunctionManager()
    space = prog.getAddressFactory().getDefaultAddressSpace()
    dec = DecompInterface()
    dec.openProgram(prog)
    for va in (0x11503EAB, 0x118AC820, 0x118AC88E):
        function = fm.getFunctionContaining(space.getAddress(va))
        print("\n=== %08x %s ===" % (va, function))
        if function is not None:
            result = dec.decompileFunction(function, 120, None)
            text = result.getDecompiledFunction()
            print(text.getC() if text else "<decompilation failed>")
