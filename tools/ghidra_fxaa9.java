//category FC3-TAA
// Round 9: the shipped ctor-enabled-byte patch (rva 0x15bc9ad) does not change
// rendered pixels in-world. Two hypotheses to separate:
//   H1: the composite call FUN_11569490's LAST argument (the per-frame
//       post-state byte +0x20, read in FUN_115be8b0) is the real FXAA enable,
//       and the factory path is irrelevant to the drawn result.
//   H2: the AA ctor FUN_118a5c20 does not actually early-return on param_8 == 0,
//       so zeroing that argument arms FXAA anyway.
//
// Output: full disassembly of FUN_115be8b0 and FUN_115bc9a0 (to pin exact
// patch bytes), plus decompiles of the composite FUN_11569490 and the AA ctor
// FUN_118a5c20.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa9.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa9 extends GhidraScript {

    private static final long[] DISASM = {
        0x115be8b0L, // per-frame post draw: reads +0x1f / +0x20
        0x115bc9a0L, // AA renderer factory: reads +0x20, calls the ctor
    };
    private static final long[] DECOMPILE = {
        0x11569490L, // composite call: does the last arg gate FXAA?
        0x118a5c20L, // AA ctor: does param_8 == 0 bail out?
    };
    private static final long[] CTX = {
        0x115c1473L, // create gate cmp/je (context only)
        0x115c14a5L, // the single direct E8 call site of the factory
    };

    private static final int LIMIT = 40000;

    @Override
    protected void run() throws Exception {
        DecompInterface ifc = new DecompInterface();
        ifc.openProgram(currentProgram);
        StringBuilder sb = new StringBuilder();
        for (long va : DISASM) {
            disassemble(sb, va);
        }
        for (long va : CTX) {
            context(sb, va);
        }
        for (long va : DECOMPILE) {
            decompile(sb, ifc, va);
        }
        println(sb.toString());
    }

    private void disassemble(StringBuilder sb, long va) throws Exception {
        Function f = currentProgram.getFunctionManager().getFunctionContaining(toAddr(va));
        sb.append("== DISASM ").append(Long.toHexString(va)).append(" in ")
          .append(f == null ? "<none>" : f.getName()).append('\n');
        if (f == null) {
            return;
        }
        long end = f.getBody().getMaxAddress().getOffset();
        InstructionIterator it = currentProgram.getListing().getInstructions(toAddr(va), true);
        int guard = 0;
        while (it.hasNext() && guard++ < 4000) {
            Instruction ins = it.next();
            long off = ins.getAddress().getOffset();
            if (off > end) {
                break;
            }
            sb.append(Long.toHexString(off)).append("  ").append(ins.getBytes().toString())
              .append("  ").append(ins.toString()).append('\n');
        }
        sb.append('\n');
    }

    private void context(StringBuilder sb, long va) throws Exception {
        sb.append("== CTX ").append(Long.toHexString(va)).append('\n');
        Instruction it = currentProgram.getListing().getInstructionAt(toAddr(va));
        if (it == null) {
            sb.append("  <no instruction>\n\n");
            return;
        }
        for (int i = -6; i <= 6; i++) {
            Instruction ins = currentProgram.getListing().getInstructionAt(
                toAddr(it.getAddress().getOffset() + (long) i * 4));
            if (ins != null) {
                sb.append("  ").append(Long.toHexString(ins.getAddress().getOffset()))
                  .append("  ").append(ins.getBytes().toString()).append("  ")
                  .append(ins.toString()).append('\n');
            }
        }
        sb.append('\n');
    }

    private void decompile(StringBuilder sb, DecompInterface ifc, long va) throws Exception {
        Function f = currentProgram.getFunctionManager().getFunctionContaining(toAddr(va));
        sb.append("== DECOMPILE ");
        if (f == null) {
            sb.append(Long.toHexString(va)).append(" <no function>\n\n");
            return;
        }
        sb.append(f.getName()).append(' ').append(Long.toHexString(f.getEntryPoint().getOffset()))
          .append('\n');
        DecompileResults r = ifc.decompileFunction(f, 300, new ConsoleTaskMonitor());
        String c = r.getDecompiledFunction() == null ? "<decompile failed>"
                                                    : r.getDecompiledFunction().getC();
        if (c.length() > LIMIT) {
            c = c.substring(0, LIMIT) + "\n... TRUNCATED ...\n";
        }
        sb.append(c).append('\n');
    }
}
