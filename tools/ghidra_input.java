//@category FC3-TAA
// Trace FC3's input pipeline in FC3_d3d11.dll — the module farcry3_d3d11.exe actually loads.
//
// Written as a Java script rather than PyGhidra: this box has JDK 17 and JDK 25 only, Ghidra 12.2
// refuses to launch on 17 and PyGhidra fails to initialise on 25 ("Python is not available").
// Java scripts need no Python bridge.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_input.java -max-cpu 6
//
// Targets are RVAs found offline by scanning .text: the single DirectInput8Create call site
// (FF 15 through IAT 0x1be102c) and the push-imm32 sites naming the engine's input classes.
//
// API notes, all three cost a compile cycle to learn: GhidraScript must be imported explicitly,
// Function exposes getEntryPoint() (not getEntry()), and DecompileResults has no decompiled() here —
// the shipped scripts wrap the call in try/catch and null-check instead.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

import java.util.Set;
import java.util.TreeSet;

public class ghidra_input extends GhidraScript {

    private static final long[] RVAS = {
        0x00F9BC10L, // the message pump: TranslateMessage here, DispatchMessageA 11 bytes later
        0x00F9BC1BL  // same loop, DispatchMessageA call
    };

    private static final String[] WHY = {
        "message pump — TranslateMessage call site (IAT 0x1be17f4)",
        "message pump — DispatchMessageA call site (IAT 0x1be17f8)"
    };

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        for (int i = 0; i < RVAS.length; i++) {
            final long rva = RVAS[i];
            println("==============================================================================");
            println(String.format("rva=0x%x  %s", rva, WHY[i]));

            Function fn = currentProgram.getFunctionManager()
                .getFunctionContaining(currentProgram.getAddressFactory()
                    .getDefaultAddressSpace().getAddress(ib + rva));
            if (fn == null) {
                println("  no containing function at this address");
                continue;
            }
            println(String.format("  function: %s  entry=0x%x  bytes=%d",
                fn.getName(), fn.getEntryPoint().getOffset(), fn.getBody().getNumAddresses()));

            Set<String> callers = new TreeSet<String>();
            for (Reference ref : getReferencesTo(fn.getEntryPoint())) {
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(ref.getFromAddress());
                if (f != null && !f.getEntryPoint().equals(fn.getEntryPoint())) {
                    callers.add(String.format("%s@0x%x", f.getName(), f.getEntryPoint().getOffset()));
                }
            }
            println("  callers: " + (callers.isEmpty() ? "none found" : String.join(", ", callers)));

            try {
                DecompileResults res = dif.decompileFunction(fn, 240, mon);
                if (res == null || res.getDecompiledFunction() == null) {
                    println("  decompile returned nothing");
                    continue;
                }
                String code = res.getDecompiledFunction().getC();
                if (code == null) {
                    println("  decompile produced no pseudocode");
                    continue;
                }
                println("  --- pseudocode (" + code.length() + " chars) ---");
                int limit = 6000;
                if (code.length() > limit) {
                    println(code.substring(0, limit));
                    println(String.format("  ... truncated (%d more chars)", code.length() - limit));
                } else {
                    println(code);
                }
            } catch (Exception e) {
                println("  decompile threw: " + e);
            }
        }
        println("==============================================================================");
        println("done");
    }
}