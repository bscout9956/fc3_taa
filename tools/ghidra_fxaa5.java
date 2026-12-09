//@category FC3-TAA
// Round 5: the five candidate [reg+0x3c] reads in the post-effects region
// (FXAALevel cvar slot = 0x3c). Also re-dump FUN_115bfc00 in full since the
// round-1 dump truncated at 12000 chars.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa5.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa5 extends GhidraScript {

    private static final long[] TARGETS = {
        0x115bada6L, // 8b 41 3c
        0x115bb067L, // 8b 46 3c
        0x115bc532L, // 8b 42 3c
        0x115c1a4fL, // 8b 40 3c
        0x118af4f5L, // 8b 47 3c
        0x115bfc00L  // big post-setup function, FULL dump
    };

    private static final int LIMIT = 40000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        java.util.Set<Long> done = new java.util.TreeSet<>();
        for (int t = 0; t < TARGETS.length; t++) {
            println("==============================================================================");
            println(String.format("[%d] candidate 0x%x", t, TARGETS[t]));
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
                DecompileResults res = dif.decompileFunction(f, 600, mon);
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