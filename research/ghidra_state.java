//@category FC3-TAA
// Trace the engine's game-state machinery in FC3_d3d11.dll: the GSF API bindings for
// CGRQueryIsGameInMainMenu / CGRQueryIsGameInProgress, the CFCXGRStatePause push site,
// and the main-menu class registrations. Goal: find a runtime-observable state signal
// (menu / paused / in-game) for the input-automation harness.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_state.java -max-cpu 6
//
// Sites are file offsets converted to Ghidra addresses (image base 0x10000000,
// .text va = file_off + 0xc00). Verified offline: each is a push imm32 of a state
// class/API name string in .rdata (delta 0x1a00), cross-checked against the known
// CInputDriverKeyboard xref.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_state extends GhidraScript {

    // Ghidra addresses (image base + rva). Each site pushes a state-related string.
    private static final long[] SITES = {
        0x10265469L, // push "CGRQueryIsGameInMainMenu"   (file 0x264869)
        0x102691D9L, // push "CGRQueryIsGameInProgress"   (file 0x2685d9)
        0x105254F9L,// push "CFCXGRStatePause"           (file 0x5248f9)
        0x1041C639L,// push "CFCXMainMenu"               (file 0x41ba39)
        0x103A15E9L,// push "CPauseService"              (file 0x3a09e9)
    };
    private static final String[] WHY = {
        "GSF API binding: CGRQueryIsGameInMainMenu",
        "GSF API binding: CGRQueryIsGameInProgress",
        "CFCXGRStatePause registration",
        "CFCXMainMenu registration",
        "CPauseService registration",
    };
    // String RVAs to xref from both directions (who references the name).
    private static final long[] STR_RVAS = {
        0x1F8C030L, // "CGRQueryIsGameInMainMenu"
        0x2014D60L, // "CFCXGRStatePause"
        0x1FB44D4L, // "CFCXMainMenu"
    };

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        final var space = currentProgram.getAddressFactory().getDefaultAddressSpace();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        for (int i = 0; i < SITES.length; i++) {
            println("==============================================================================");
            println(String.format("SITE rva=0x%x  %s", SITES[i] - ib, WHY[i]));
            Function fn = currentProgram.getFunctionManager()
                .getFunctionContaining(space.getAddress(SITES[i]));
            if (fn == null) {
                println("  no containing function");
                continue;
            }
            println(String.format("  function %s entry=0x%x size=%d",
                fn.getName(), fn.getEntryPoint().getOffset(), fn.getBody().getNumAddresses()));
            // Windowed decompile: the function may be huge; decompile a chunk around the site.
            try {
                DecompileResults res = dif.decompileFunction(fn, 120, mon);
                if (res != null && res.decompileCompleted()) {
                    String code = res.getDecompiledFunction().getC();
                    String[] lines = code.split("\n");
                    int siteLine = -1;
                    // find the line mentioning the site address
                    String needle = String.format("0x%x", SITES[i]);
                    for (int l = 0; l < lines.length; l++) {
                        if (lines[l].contains(needle)) { siteLine = l; break; }
                    }
                    if (siteLine < 0) siteLine = 0;
                    int from = Math.max(0, siteLine - 25);
                    int to = Math.min(lines.length, siteLine + 25);
                    for (int l = from; l < to; l++) println("  | " + lines[l]);
                } else {
                    println("  decompile did not complete");
                }
            } catch (Exception e) {
                println("  decompile error: " + e.getMessage());
            }
        }

        for (long rva : STR_RVAS) {
            println("==============================================================================");
            println(String.format("XREF to string rva=0x%x", rva));
            try {
                for (Reference r : currentProgram.getReferenceManager()
                        .getReferencesTo(space.getAddress(ib + rva))) {
                    Function f = currentProgram.getFunctionManager()
                        .getFunctionContaining(r.getFromAddress());
                    println(String.format("  from 0x%x in %s",
                        r.getFromAddress().getOffset(),
                        f == null ? "<no func>" : f.getName()));
                }
            } catch (Exception e) {
                println("  xref error: " + e.getMessage());
            }
        }
        dif.dispose();
    }
}