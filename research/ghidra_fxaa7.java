//@category FC3-TAA
// FXAA stub crash investigation (2026-12-15): the ret-8 stub of the AA factory
// FUN_115bc9a0 crashes the game twice at FC3_d3d11.dll rva 0x18a5bf0 (AV,
// `mov ecx,[esi+0x70]` after `mov esi,[esi]` — a release path just before the
// ctor FUN_118a5c20). Questions:
//   1. What does the ctor do when its enabled param is 0 (the engine's own
//      FXAA-off state) — does it still initialize the object?
//   2. What function owns 0x118a5bf0 and who calls it?
//   3. Who calls the ctor (confirm the factory is the only caller)?
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/research -postScript ghidra_fxaa7.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa7 extends GhidraScript {

    private static final long FACTOR  = 0x115bc9a0L; // AA renderer factory
    private static final long CCTOR   = 0x118a5c20L; // AA renderer ctor ("FXAA" name site)
    private static final long FAULT   = 0x118a5bf0L; // crash offset (release path)

    private static final int LIMIT = 30000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        decompile(dif, mon, ib, FACTOR, "AA factory FUN_115bc9a0");
        decompile(dif, mon, ib, CCTOR, "AA ctor FUN_118a5c20");
        decompile(dif, mon, ib, FAULT, "fault-containing function @0x118a5bf0");

        println("=== references to the ctor (callers) ===");
        callers(ib, CCTOR);
        println("=== references to the fault function entry ===");
        Function ff = currentProgram.getFunctionManager().getFunctionContaining(addr(FAULT));
        if (ff != null) {
            callers(ib, ff.getEntryPoint().getOffset());
        }
        dif.dispose();
        println("=== done ===");
    }

    private Address addr(long va) {
        return currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(va);
    }

    private void decompile(DecompileInterface dif, ConsoleTaskMonitor mon,
                           long ib, long va, String label) throws Exception {
        println("==============================================================================");
        println(String.format("[%s] 0x%x (rva 0x%x)", label, va, va - ib));
        Function f = currentProgram.getFunctionManager().getFunctionContaining(addr(va));
        if (f == null) {
            println("  no function contains this address");
            return;
        }
        println(String.format("  function %s entry 0x%x size %d addrs",
            f.getName(), f.getEntryPoint().getOffset(), f.getBody().getNumAddresses()));
        try {
            DecompileResults res = dif.decompileFunction(f, 600, mon);
            if (res == null || res.getDecompiledFunction() == null) {
                println("  decompile returned nothing");
                return;
            }
            String code = res.getDecompiledFunction().getC();
            if (code == null) { println("  no pseudocode"); return; }
            println(code.length() > LIMIT
                ? code.substring(0, LIMIT)
                    + String.format("\n  ... truncated (%d more chars)", code.length() - LIMIT)
                : code);
        } catch (Exception e) {
            println("  decompile threw: " + e);
        }
    }

    private void callers(long ib, long target) {
        java.util.Set<Long> seen = new java.util.TreeSet<>();
        for (Reference r : currentProgram.getReferenceManager().getReferencesTo(addr(target))) {
            long from = r.getFromAddress().getOffset();
            if (!seen.add(from)) continue;
            Function f = currentProgram.getFunctionManager().getFunctionContaining(
                r.getFromAddress());
            String fname = f == null ? "?" : f.getName();
            println(String.format("  ref from 0x%x (rva 0x%x) in %s [%s]",
                from, from - ib, fname, r.getReferenceType()));
        }
        if (seen.isEmpty()) println("  (no references)");
    }
}
