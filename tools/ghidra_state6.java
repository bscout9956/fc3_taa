//@category FC3-TAA
// Phase 6: decompile FUN_10525560, FUN_10525480, FUN_105254D0 (vtable slots of the
// state-controller class, each paired with a state-name accessor call). If these are
// constructors, they store the class vtable pointer -- that gives vtable RVAs for
// runtime instance scanning.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_state6 extends GhidraScript {
    private static final long[] FN = { 0x10525560L, 0x10525480L, 0x105254D0L };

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
            println(String.format("0x%x %s size=%d", addr, f.getName(),
                f.getBody().getNumAddresses()));
            try {
                DecompileResults res = dif.decompileFunction(f, 120, mon);
                if (res != null && res.decompileCompleted()) {
                    String[] lines = res.getDecompiledFunction().getC().split("\n");
                    int n = Math.min(lines.length, 70);
                    for (int l = 0; l < n; l++) println("  | " + lines[l]);
                }
            } catch (Exception e) {
                println("  <error: " + e.getMessage() + ">");
            }
        }
        dif.dispose();
    }
}
