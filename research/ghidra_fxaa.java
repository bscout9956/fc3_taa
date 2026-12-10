//@category FC3-TAA
// Trace the FXAA decision in FC3_d3d11.dll.
//
// Offline byte-scan (absolute VA needle = 0x10000000 + string rva, confirmed by
// the preceding 0x68 push opcode) found these code references:
//   rva 0x1515535  push "FXAALevel"            (XML profile attribute)
//   rva 0x151551e  "FXAA quality level (0=off, 1=normal, 2=ultra)." (cvar help)
//   rva 0x151521e  push "GameDepthOfField"
//   rva 0x151528f  push "CinematicDepthOfField"
//   rva 0x15111b1  push "PostFxQuality"
//   rva 0x150deef  push "MSAALevel"
//   rva 0x150dfd7  push "SSAOLevel"
//   rva 0x1ce700   push "FXAAParams"           (AA param provider registration)
//   rva 0x15c05af  push "FXAASrc"
//   rva 0x18a5e24  data ref to "FXAA" @0x11f6f118 (prev bytes 00 00 -> not a push; treat as data)
//
// This script decompiles the functions containing those RVAs and also walks
// references to the FXAA console-variable strings.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.FunctionManager;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa extends GhidraScript {

    private static final long ib_default = 0x10000000L;

    private static final long[] REFS = {
        0x11515535L, // push "FXAALevel"
        0x1151551eL, // cvar help string ref
        0x1151521eL, // push "GameDepthOfField"
        0x1151528fL, // push "CinematicDepthOfField"
        0x115111b1L, // push "PostFxQuality"
        0x1150deefL, // push "MSAALevel"
        0x1150dfd7L, // push "SSAOLevel"
        0x11ce700L, // push "FXAAParams"
        0x115c05afL, // push "FXAASrc"
        0x118a5e24L  // data ref to "FXAA" @0x11f6f118
    };

    private static final String[] WHY = {
        "push \"FXAALevel\"",
        "ref to FXAA cvar help text",
        "push \"GameDepthOfField\"",
        "push \"CinematicDepthOfField\"",
        "push \"PostFxQuality\"",
        "push \"MSAALevel\"",
        "push \"SSAOLevel\"",
        "push \"FXAAParams\"",
        "push \"FXAASrc\"",
        "data ref \"FXAA\" @0x11f6f118"
    };

    // strings whose references we also walk (Ghidra ref manager; may be empty
    // for immediates-only refs — the byte scan above is the authoritative one)
    private static final long[] STRINGS = {
        0x11f72facL, // "FXAALevel"
        0x11f72f7cL, // "FXAA quality level ..."
        0x11f6f118L  // "FXAA"
    };

    private static final int LIMIT = 12000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        FunctionManager fm = currentProgram.getFunctionManager();

        java.util.Set<Long> done = new java.util.TreeSet<>();

        for (int t = 0; t < REFS.length; t++) {
            long addr = REFS[t];
            println("==============================================================================");
            println(String.format("[%d] %s  ref 0x%x (file rva 0x%x)", t, WHY[t], addr, addr - ib));
            Function f = fm.getFunctionContaining(
                currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(addr));
            if (f == null) {
                println("  no function contains this address (data/thunk)");
                continue;
            }
            if (!done.add(f.getEntryPoint().getOffset())) {
                println(String.format("  (function %s already decompiled above)", f.getName()));
                continue;
            }
            println(String.format("  function %s  entry 0x%x (rva 0x%x)  size %d bytes  callers:",
                f.getName(), f.getEntryPoint().getOffset(),
                f.getEntryPoint().getOffset() - ib, f.getBody().getNumAddresses()));
            int nc = 0;
            for (ghidra.program.model.listing.Function call : getFunctionsCalling(f)) {
                println(String.format("    caller %s @0x%x", call.getName(),
                    call.getEntryPoint().getOffset()));
                nc++;
                if (nc > 8) { println("    ... more callers truncated"); break; }
            }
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

        for (long s : STRINGS) {
            println("==============================================================================");
            println(String.format("refs to string 0x%x (rva 0x%x):", s, s - ib));
            int n = 0;
            for (Reference ref : getReferencesTo(
                    currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(s))) {
                Function f = fm.getFunctionContaining(ref.getFromAddress());
                println(String.format("  from 0x%x (rva 0x%x) type=%s in %s",
                    ref.getFromAddress().getOffset(),
                    ref.getFromAddress().getOffset() - ib,
                    ref.getReferenceType(), f == null ? "?" : f.getName()));
                n++;
            }
            if (n == 0) println("  (ref manager has none — immediates-only, see byte scan)");
        }
        dif.dispose();
        println("=== done ===");
    }

    private java.util.List<Function> getFunctionsCalling(Function f) {
        java.util.List<Function> out = new java.util.ArrayList<>();
        for (Reference ref : getReferencesTo(f.getEntryPoint())) {
            Function caller = currentProgram.getFunctionManager()
                .getFunctionContaining(ref.getFromAddress());
            if (caller != null && !out.contains(caller)) out.add(caller);
        }
        return out;
    }
}