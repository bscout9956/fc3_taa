//@category FC3-TAA
// Round 4: the quality-attribute appliers (FUN_101ed4f0, FUN_10052590),
// the cvar object vtable (PTR_FUN_11f5dcb4) members, and the string-hash
// resolver FUN_11798fc0.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa4.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa4 extends GhidraScript {

    private static final long[] TARGETS = {
        0x101ed4f0L, // vtable[0] applier (int quality?)
        0x10052590L, // vtable[1] applier (string value?)
        0x10052680L, // vtable[4] applier (Member)
        0x11f5dcb4L, // cvar object vtable (data — dump members)
        0x11798fc0L  // string->id resolver
    };
    private static final String[] WHY = {
        "FUN_101ed4f0 quality applier",
        "FUN_10052590 string applier",
        "FUN_10052680 Member applier",
        "cvar vtable PTR_FUN_11f5dcb4 (dump)",
        "string resolver FUN_11798fc0"
    };

    private static final int LIMIT = 14000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        java.util.Set<Long> done = new java.util.TreeSet<>();
        for (int t = 0; t < TARGETS.length; t++) {
            println("==============================================================================");
            println(String.format("[%d] %s", t, WHY[t]));
            if (TARGETS[t] == 0x11f5dcb4L) {
                // data dump: 16 pointer members
                println("  cvar vtable members (data dump):");
                long base = TARGETS[t];
                for (int k = 0; k < 16; k++) {
                    long v = currentProgram.getMemory()
                        .getInt(currentProgram.getAddressFactory()
                            .getDefaultAddressSpace().getAddress(base + 4L * k)) & 0xFFFFFFFFL;
                    if (v == 0) break;
                    Function f = currentProgram.getFunctionManager().getFunctionContaining(
                        currentProgram.getAddressFactory().getDefaultAddressSpace()
                            .getAddress(v));
                    println(String.format("    [%d] 0x%08x  %s", k, v,
                        f == null ? "(no function)" : f.getName()));
                }
                continue;
            }
            Function f = currentProgram.getFunctionManager().getFunctionContaining(
                currentProgram.getAddressFactory().getDefaultAddressSpace()
                    .getAddress(TARGETS[t]));
            if (f == null) {
                println("  no function contains this address");
                continue;
            }
            if (!done.add(f.getEntryPoint().getOffset())) {
                println(String.format("  (function %s already decompiled above)", f.getName()));
                continue;
            }
            println(String.format("  function %s entry 0x%x (rva 0x%x) size %d addrs",
                f.getName(), f.getEntryPoint().getOffset(),
                f.getEntryPoint().getOffset() - ib, f.getBody().getNumAddresses()));
            try {
                DecompileResults res = dif.decompileFunction(f, 300, mon);
                if (res == null || res.getDecompiledFunction() == null) {
                    println("  decompile returned nothing");
                    continue;
                }
                String code = res.getDecompiledFunction().getC();
                if (code == null) { println("  no pseudocode"); continue; }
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