//@category FC3-TAA
// Phase 5: FUN_10ee8b50 reads flags at +0x60/0x61/0x62 of an object (likely CGame)
// and calls three name accessors. Identify the other two (FUN_1040b000,
// FUN_1046cfe0) by their registered strings, and find callers of FUN_10ee8b50.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_state5 extends GhidraScript {
    @Override
    protected void run() throws Exception {
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        final var space = currentProgram.getAddressFactory().getDefaultAddressSpace();

        for (long addr : new long[] {0x1040B000L, 0x1046CFE0L}) {
            println("==============================================================================");
            Function f = currentProgram.getFunctionManager()
                .getFunctionAt(space.getAddress(addr));
            if (f == null) { println(String.format("0x%x: no function", addr)); continue; }
            println(String.format("0x%x %s size=%d", addr, f.getName(),
                f.getBody().getNumAddresses()));
            try {
                DecompileResults res = dif.decompileFunction(f, 120, mon);
                if (res != null && res.decompileCompleted()) {
                    String[] lines = res.getDecompiledFunction().getC().split("\n");
                    int n = Math.min(lines.length, 40);
                    for (int l = 0; l < n; l++) println("  | " + lines[l]);
                }
            } catch (Exception e) {
                println("  <error: " + e.getMessage() + ">");
            }
        }

        println("==============================================================================");
        println("CALLERS of FUN_10ee8b50 (pending-state-name query)");
        int n = 0;
        for (Reference r : currentProgram.getReferenceManager()
                .getReferencesTo(space.getAddress(0x10EE8B50L))) {
            n++;
            Function f = currentProgram.getFunctionManager()
                .getFunctionContaining(r.getFromAddress());
            println(String.format("  from 0x%x in %s", r.getFromAddress().getOffset(),
                f == null ? "<no func>" : f.getName()));
            if (n > 15) { println("  ..."); break; }
        }
        if (n == 0) println("  (none)");
        dif.dispose();
    }
}
