# @runtime PyGhidra
# Trace FC3's input pipeline in FC3_d3d11.dll (the module farcry3_d3d11.exe actually loads).
#
# Targets are RVAs found offline by scanning .text: the one DirectInput8Create call site
# (FF 15 through the IAT), and the push-imm32 sites that name the engine's input classes.
# Run against an already-analyzed project with -noanalysis; analysis is the expensive part.
#
#   AnalyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
#     -scriptPath tools -postScript ghidra_input.py -max-cpu 6

from ghidra.app.decompiler import DecompInterface
from ghidra.util.task import ConsoleTaskMonitor

IB_OFF = currentProgram.getImageBase().getOffset()


def rva2addr(rva):
    return currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(IB_OFF + rva)


# rva -> what it is, so the output says why each address matters
TARGETS = [
    (0x161FA3A, "DirectInput8Create call site (FF 15 via IAT 0x1be102c)"),
    (0x000C03E9, "push \"CInputDriverKeyboard\""),
    (0x00DCC681, "push \"CGSFInputManager\""),
    (0x0011B539, "push \"CMouseInputData\""),
    (0x00050E59, "push \"CInputConfig\""),
]

MON = ConsoleTaskMonitor()
DIF = DecompInterface()
DIF.openProgram(currentProgram)

FM = currentProgram.getFunctionManager()


def show(rva, why, limit=6000):
    a = rva2addr(rva)
    fn = FM.getFunctionContaining(a)
    print("=" * 78)
    print("rva=0x%x  %s" % (rva, why))
    if fn is None:
        print("  no containing function at this address")
        return
    print("  function: %s  entry=0x%x  size=%d" % (fn.getName(), fn.getEntry().getOffset(), fn.getBody().getNumAddresses()))

    callers = []
    for ref in getReferencesTo(fn.getEntry()):
        f = FM.getFunctionContaining(ref.getFromAddress())
        if f is not None and f.getEntryPoint() != fn.getEntry():
            callers.append("%s@0x%x" % (f.getName(), f.getEntryPoint().getOffset()))
    print("  callers: %s" % (", ".join(sorted(set(callers))[:12]) or "none found"))

    res = DIF.decompileFunction(fn, 180, MON)
    if not res.decompiled():
        print("  decompile failed: %s" % res.getErrorMessage())
        return
    dec = res.getDecompiledFunction()
    if dec is None:
        print("  no pseudocode returned")
        return
    code = dec.getC()
    print("  --- pseudocode (%d chars) ---" % len(code))
    if len(code) > limit:
        print(code[:limit])
        print("  ... truncated (%d more chars)" % (len(code) - limit))
    else:
        print(code)


for rva, why in TARGETS:
    try:
        show(rva, why)
    except Exception as e:
        print("=" * 78)
        print("rva=0x%x %s -> ERROR %s" % (rva, why, e))

print("=" * 78)
print("done")