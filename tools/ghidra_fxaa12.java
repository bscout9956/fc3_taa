//category FC3-TAA
// Round 12: full disassembly of FUN_115c18d0 (the post render entry). Ghidra's
// decompile shows the per-frame post-state buffer as local_98[31] + local_79 +
// local_78, i.e. byte 0x1f and byte 0x20 of the buffer are written HERE, from
// settings offsets 0x390 / 0x38c. Pinning those two stores gives a two-site
// patch that reproduces the engine's FXAA-off state for every consumer, instead
// of patching the nine read sites one by one.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa12.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;

public class ghidra_fxaa12 extends GhidraScript {

    private static final long FN = 0x115c18d0L;

    @Override
    protected void run() throws Exception {
        StringBuilder sb = new StringBuilder();
        Function f = currentProgram.getFunctionManager().getFunctionAt(toAddr(FN));
        sb.append("== FUN_115c18d0 disassembly\n");
        if (f == null) {
            println("no function at " + Long.toHexString(FN));
            return;
        }
        long end = f.getBody().getMaxAddress().getOffset();
        InstructionIterator it = currentProgram.getListing().getInstructions(toAddr(FN), true);
        int guard = 0;
        while (it.hasNext() && guard++ < 500) {
            Instruction ins = it.next();
            if (ins.getAddress().getOffset() > end) {
                break;
            }
            sb.append(Long.toHexString(ins.getAddress().getOffset())).append("  ")
              .append(ins.getBytes().toString()).append("  ").append(ins.toString()).append('\n');
        }
        println(sb.toString());
    }
}
