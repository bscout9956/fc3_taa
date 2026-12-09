//@category FC3-TAA
// Phase 2 (revised): phase 1 showed the name-push sites are GSF *name-object*
// accessors (statically zeroed; built at runtime), so a static vtable walk is dead.
// Instead:
//   a) xref the registered name objects — users of the name object are the code
//      that binds the API name to its implementation;
//   b) decompile the accessors around the enumGameState / IsPaused string sites,
//      which may expose the current game-state pointer/enum directly.
//
// Name objects (from phase 1 return values):
//   0x1287ee5c  CGRQueryIsGameInMainMenu
//   0x1287ef58  CGRQueryIsGameInProgress
//   0x1288bed0  CFCXGRStatePause
// String sites (file off + 0xc00 = rva; +0x10000000 = Ghidra):
//   enumGameState  file 0x11873e2 -> Ghidra 0x111873e2
//   IsPaused       file 0x1382c5c -> Ghidra 0x1138385c (pointer operand)
//   IsPaused       file 0x1604208 -> Ghidra 0x11604208+0xc00 = 0x11604e08? see below

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_state2 extends GhidraScript {

    private static final long[] NAME_OBJS = {
        0x1287EE5CL, // CGRQueryIsGameInMainMenu
        0x1287EF58L, // CGRQueryIsGameInProgress
        0x1288BED0L, // CFCXGRStatePause
    };
    private static final String[] NAME_WHO = {
        "CGRQueryIsGameInMainMenu", "CGRQueryIsGameInProgress", "CFCXGRStatePause",
    };
    // Ghidra addresses of code sites to decompile (rva + 0x10000000).
    private static final long[] SITES = {
        0x11187FE2L, // mov eax, "enumGameState" string ptr (file 0x11873e2 -> rva +0xc00)
        0x1138385CL, // mov eax, "IsPaused" (file 0x1382c5c -> rva +0xc00)
        0x11604E08L, // mov eax, "IsPaused" (file 0x1604208 -> rva +0xc00)
        0x10038870L, // the registrar itself
    };
    private static final String[] SITE_WHO = {
        "enumGameState accessor", "IsPaused accessor #1", "IsPaused accessor #2",
        "FUN_10038870 registrar",
    };

    @Override
    protected void run() throws Exception {
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        final var space = currentProgram.getAddressFactory().getDefaultAddressSpace();

        for (int i = 0; i < NAME_OBJS.length; i++) {
            println("==============================================================================");
            println(String.format("XREFs to name object 0x%x (%s)", NAME_OBJS[i], NAME_WHO[i]));
            int count = 0;
            for (Reference r : currentProgram.getReferenceManager()
                    .getReferencesTo(space.getAddress(NAME_OBJS[i]))) {
                count++;
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(r.getFromAddress());
                println(String.format("  from 0x%x in %s",
                    r.getFromAddress().getOffset(),
                    f == null ? "<no func>" : f.getName()));
                if (count > 12) { println("  ... (truncated)"); break; }
            }
            if (count == 0) println("  (no references)");
        }

        for (int i = 0; i < SITES.length; i++) {
            println("==============================================================================");
            println(String.format("SITE 0x%x  %s", SITES[i], SITE_WHO[i]));
            Function fn = currentProgram.getFunctionManager()
                .getFunctionContaining(space.getAddress(SITES[i]));
            if (fn == null) { println("  no containing function"); continue; }
            println(String.format("  %s entry=0x%x size=%d",
                fn.getName(), fn.getEntryPoint().getOffset(),
                fn.getBody().getNumAddresses()));
            if (fn.getBody().getNumAddresses() > 4000) {
                println("  (function too large to decompile wholesale; skipping)");
                continue;
            }
            try {
                DecompileResults res = dif.decompileFunction(fn, 180, mon);
                if (res != null && res.decompileCompleted()) {
                    String[] lines = res.getDecompiledFunction().getC().split("\n");
                    int n = Math.min(lines.length, 80);
                    for (int l = 0; l < n; l++) println("  | " + lines[l]);
                } else {
                    println("  <decompile did not complete>");
                }
            } catch (Exception e) {
                println("  <decompile error: " + e.getMessage() + ">");
            }
        }
        dif.dispose();
    }
}