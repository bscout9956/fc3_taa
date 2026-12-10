//@category FC3-TAA
// Round 7: what each PostFX quality level sets the hidden <Post> options to.
// Code sites referencing the quality-id strings "ultrahigh"/"veryhigh":
//   cluster A rva 0xcd9d18/0xcd9d38 (mov eax, imm32) and 0xcd9f79/89/98/a8 (push)
//   cluster B rva 0x17b532a/3a (push veryhigh) and 0x17b5349/59 (push ultrahigh)
// Plus re-decompile the Post-cvar registration FUN_115150b0 to read the DEFAULT
// value passed per cvar (the "nothing in the XML" state).
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_postfx.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_postfx extends GhidraScript {

    private static final long[] TARGETS = {
        0x1cd9d18L,  // cluster A: mov eax, veryhigh
        0x1cd9f79L,  // cluster A: push veryhigh (x2)
        0x1cd9f98L,  // cluster A: push ultrahigh (x2)
        0x17b532aL,  // cluster B: push veryhigh (x2)
        0x17b5349L,  // cluster B: push ultrahigh (x2)
        0x115150b0L  // Post-cvar registration (defaults per cvar)
    };

    private static final int LIMIT = 12000;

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