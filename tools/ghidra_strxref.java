//@category FC3-TAA
// Follow the "CInputDriverMouse" literals to the code that uses them.
//
// Context so far:
//   - FUN_1160e140 (rva 0x160e140) is the keyboard reader: buffered GetDeviceData on
//     the DirectInput device at param_1+0x2e28, walking a 256-slot key table at
//     param_1+8 with stride 0x2c. Patched to `ret 4`; operator confirmed the keyboard
//     stops in game.
//   - Its address is referenced exactly once, as DATA at rva 0x1f60b74, inside a
//     pointer table starting at rva 0x1f60b50.
//   - Immediately after that table sit the literals "CInputDriverMouse" (rva 0x1f60ba0)
//     and "CInputDriverMouse_e_Win32" (rva 0x1f60bb4).
//   - The mouse still moves in game despite swallowing every WM_MOUSEMOVE and parking
//     GetCursorPos, so the mouse read is a different code path.
//
// The literals are the handle: whoever pushes their address is the mouse driver's
// factory, constructor or type registration, and the device it creates is what the
// mouse reader dereferences.
//
// Encoding note that cost a wasted byte-search: the vtable call here is emitted as
// `mov edx,[eax]; mov edx,[edx+0x28]; call edx` (8B 10 / 8B 52 28 / FF D2), NOT
// `call dword ptr [reg+0x28]`, so scanning for FF 5x 28 finds almost nothing.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_strxref.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_strxref extends GhidraScript {

    private static final long[] TARGETS = {
        0x11F60BA0L, // "CInputDriverMouse"
        0x11F60BB4L, // "CInputDriverMouse_e_Win32"
        0x11F60B50L  // start of the pointer table holding the keyboard reader
    };
    private static final String[] WHY = {
        "literal \"CInputDriverMouse\"",
        "literal \"CInputDriverMouse_e_Win32\"",
        "pointer table start (vtable base candidate)"
    };

    private static final int LIMIT = 4000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        for (int t = 0; t < TARGETS.length; t++) {
            final long target = TARGETS[t];
            println("==============================================================================");
            println(String.format("%s  target 0x%x (file rva 0x%x)", WHY[t], target, target - ib));

            int n = 0;
            for (Reference ref : getReferencesTo(
                    currentProgram.getAddressFactory().getDefaultAddressSpace()
                        .getAddress(target))) {
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(ref.getFromAddress());
                println(String.format("  ref from 0x%x (file rva 0x%x) type=%s in %s",
                    ref.getFromAddress().getOffset(), ref.getFromAddress().getOffset() - ib,
                    ref.getReferenceType(), f == null ? "?" : f.getName()));
                n++;
                if (f == null || n > 6) {
                    continue;
                }
                try {
                    DecompileResults res = dif.decompileFunction(f, 240, mon);
                    if (res == null || res.getDecompiledFunction() == null) {
                        println("    decompile returned nothing");
                        continue;
                    }
                    String code = res.getDecompiledFunction().getC();
                    if (code == null) {
                        println("    decompile produced no pseudocode");
                        continue;
                    }
                    println(code.length() > LIMIT
                        ? code.substring(0, LIMIT)
                            + String.format("\n    ... truncated (%d more chars)",
                                code.length() - LIMIT)
                        : code);
                } catch (Exception e) {
                    println("    decompile threw: " + e);
                }
            }
            if (n == 0) {
                println("  NO references");
            }
        }
        dif.dispose();
        println("=== done ===");
    }
}