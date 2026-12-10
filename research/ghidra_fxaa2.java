//@category FC3-TAA
// Round 2: the <Post> XML parser, the AA-creation caller, the Post-cvar
// registration wrapper, and the cvar-register helper itself.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa2.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa2 extends GhidraScript {

    private static final long[] TARGETS = {
        0x101eb98aL, // push "Post" — the <Post> XML element parser
        0x101eb991L, // second ref to "Post" (same function likely)
        0x115bc9a0L, // caller of the AA renderer ctor FUN_118a5c20
        0x115157b0L, // caller of the Post-cvar registration FUN_115150b0
        0x11acb320L  // the cvar-register helper itself
    };
    private static final String[] WHY = {
        "push \"Post\" @0x101eb98a (<Post> parser)",
        "second \"Post\" ref @0x101eb991",
        "caller of AA ctor FUN_118a5c20",
        "caller of Post-cvar register FUN_115150b0",
        "cvar-register helper FUN_11acb320"
    };

    private static final int LIMIT = 16000;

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