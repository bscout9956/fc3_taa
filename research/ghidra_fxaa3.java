//@category FC3-TAA
// Round 3: the <Post><quality> XML handler vtable (PTR_FUN_11f76430),
// the AA factory callers, and the cvar value-storage allocator FUN_10638fb0.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa3.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa3 extends GhidraScript {

    private static final long[] TARGETS = {
        0x101eba00L, // vtable[0] of the Post/quality handler
        0x101eb840L, // vtable[1] — likely the attribute/quality apply handler
        0x101ebd00L, // vtable[4]
        0x10097db0L, // vtable[5]
        0x10316060L, // vtable[6]
        0x10455370L, // vtable[10]
        0x10638fb0L  // cvar value allocator (returns the storage object)
    };
    private static final String[] WHY = {
        "Post/quality handler vtable[0]",
        "Post/quality handler vtable[1] (attribute apply?)",
        "Post/quality handler vtable[4]",
        "Post/quality handler vtable[5]",
        "Post/quality handler vtable[6]",
        "Post/quality handler vtable[10]",
        "cvar value allocator FUN_10638fb0"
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
            // callers (excluding data refs)
            int nc = 0;
            for (Reference ref : getReferencesTo(f.getEntryPoint())) {
                Function caller = currentProgram.getFunctionManager()
                    .getFunctionContaining(ref.getFromAddress());
                if (caller != null && !caller.getEntryPoint().equals(f.getEntryPoint())) {
                    println(String.format("    caller %s @0x%x via %s", caller.getName(),
                        caller.getEntryPoint().getOffset(), ref.getReferenceType()));
                    nc++;
                    if (nc > 6) { println("    ... truncated"); break; }
                }
            }
            if (nc == 0) println("    (no code callers — indirect dispatch)");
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