//@category FC3-TAA
// Decompile a list of functions, for reading sibling slots of a dispatch table.
//
// Context: FUN_1160e140 has exactly one reference in the whole module -- a DATA
// reference at file rva 0x1f60b74, inside a pointer table whose following .rdata
// literals are "CInputDriverMouse" and "CInputDriverMouse_e_Win32". Patching the
// anchor stops the keyboard in game, so it is a real input method, but the mouse
// still moves -- so the mouse read must be a different slot in this table (or a
// different driver class altogether). This script reads those slots.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_decomp.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_decomp extends GhidraScript {

    // Slots of the MOUSE driver vtable at file rva 0x1f60c18, stored into the input
    // manager at offset 0x2e78 (param_1[0xb9e]) by the constructor FUN_1161f990.
    // Slot +7 (0x116094c0) is known to call FUN_11608da0, the GetCursorPos poll.
    private static final long[] FN = {
        0x116094C0L, // slot +7 — calls the GetCursorPos poll
        0x11608880L, // slot +5
        0x115F6570L, // slot +6
        0x11609230L, // slot +8
        0x11608FB0L, // slot +9
        0x11608900L, // slot +10
        0x116087F0L  // slot +11
    };

    private static final int LIMIT = 3000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        for (long addr : FN) {
            println("==============================================================================");
            println(String.format("0x%x  (file rva 0x%x)", addr, addr - ib));
            Function fn = currentProgram.getFunctionManager()
                .getFunctionAt(currentProgram.getAddressFactory()
                    .getDefaultAddressSpace().getAddress(addr));
            if (fn == null) {
                println("  no function at this address");
                continue;
            }
            println(String.format("  %s  bytes=%d", fn.getName(), fn.getBody().getNumAddresses()));
            try {
                DecompileResults res = dif.decompileFunction(fn, 240, mon);
                if (res == null || res.getDecompiledFunction() == null) {
                    println("  decompile returned nothing");
                    continue;
                }
                String code = res.getDecompiledFunction().getC();
                if (code == null) {
                    println("  decompile produced no pseudocode");
                    continue;
                }
                println(code.length() > LIMIT
                    ? code.substring(0, LIMIT)
                        + String.format("\n  ... truncated (%d more chars)", code.length() - LIMIT)
                    : code);
            } catch (Exception e) {
                println("  decompile threw: " + e);
            }
        }
        dif.dispose();
        println("=== done ===");
    }
}