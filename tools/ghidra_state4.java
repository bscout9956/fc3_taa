//@category FC3-TAA
// Phase 4: decompile the users of the state name objects.
//   FUN_10f69780 -- calls the CGRQueryIsGameInMainMenu accessor
//   FUN_10ee8b50 -- calls the CFCXGRStatePause name accessor (state factory?)
//   FUN_10265570 / FUN_10265660 -- other IsGameInMainMenu accessor callers

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_state4 extends GhidraScript {
    private static final long[] FN = {
        0x10F69780L, 0x10EE8B50L, 0x10265570L, 0x10265660L,
    };

    @Override
    protected void run() throws Exception {
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        final var space = currentProgram.getAddressFactory().getDefaultAddressSpace();
        for (long addr : FN) {
            println("==============================================================================");
            Function f = currentProgram.getFunctionManager()
                .getFunctionAt(space.getAddress(addr));
            if (f == null) { println(String.format("0x%x: no function", addr)); continue; }
            println(String.format("0x%x  %s  size=%d", addr, f.getName(),
                f.getBody().getNumAddresses()));
            try {
                DecompileResults res = dif.decompileFunction(f, 180, mon);
                if (res != null && res.decompileCompleted()) {
                    String[] lines = res.getDecompiledFunction().getC().split("\n");
                    int n = Math.min(lines.length, 100);
                    for (int l = 0; l < n; l++) println("  | " + lines[l]);
                } else {
                    println("  <decompile did not complete>");
                }
            } catch (Exception e) {
                println("  <error: " + e.getMessage() + ">");
            }
        }
        dif.dispose();
    }
}
