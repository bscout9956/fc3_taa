//@category FC3-TAA
// Phase 3: the GRState/GRQuery name objects have no MSVC RTTI (engine uses its own
// GSF class system), so the vftable path via type_info is dead. Instead find the
// callers of the name accessors -- the GSF API table builder that calls them will
// sit next to the implementation function pointer.
//   Accessors (phase 1): 0x10265450 IsGameInMainMenu, 0x102691c0 IsGameInProgress,
//                        0x105254e0 CFCXGRStatePause name, 0x10038870 registrar.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_state3 extends GhidraScript {
    private static final long[] ACCESSORS = {
        0x10265450L, 0x102691C0L, 0x105254E0L,
    };
    private static final String[] WHO = {
        "CGRQueryIsGameInMainMenu accessor",
        "CGRQueryIsGameInProgress accessor",
        "CFCXGRStatePause name accessor",
    };

    @Override
    protected void run() throws Exception {
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        final var space = currentProgram.getAddressFactory().getDefaultAddressSpace();

        for (int i = 0; i < ACCESSORS.length; i++) {
            println("==============================================================================");
            println(String.format("CALLERS of %s (0x%x)", WHO[i], ACCESSORS[i]));
            int n = 0;
            for (Reference r : currentProgram.getReferenceManager()
                    .getReferencesTo(space.getAddress(ACCESSORS[i]))) {
                n++;
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(r.getFromAddress());
                println(String.format("  from 0x%x in %s",
                    r.getFromAddress().getOffset(),
                    f == null ? "<no func>" : f.getName()));
            }
            if (n == 0) println("  (no callers found)");
        }

        // The registrar itself.
        println("==============================================================================");
        println("FUN_10038870 (registrar) decompile");
        Function reg = currentProgram.getFunctionManager()
            .getFunctionAt(space.getAddress(0x10038870L));
        if (reg != null) {
            try {
                DecompileResults res = dif.decompileFunction(reg, 120, mon);
                if (res != null && res.decompileCompleted()) {
                    String[] lines = res.getDecompiledFunction().getC().split("\n");
                    int m = Math.min(lines.length, 60);
                    for (int l = 0; l < m; l++) println("  | " + lines[l]);
                }
            } catch (Exception e) {
                println("  <error: " + e.getMessage() + ">");
            }
        }
        dif.dispose();
    }
}
