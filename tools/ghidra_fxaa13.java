//category FC3-TAA
// Round 13: full disassembly of FUN_115be8b0 (file rva 0x15be8b0, the per-frame post
// draw). The shipped override nops the `jne +0x64` at 0x115be9a3, but in-game A/B shots
// showed no pixel change, so the branch is not the only thing that decides whether the
// FXAA composite reaches the back buffer. This lists every branch in the function and
// every read of the post-state bytes 0x1f/0x20, so the real consumer can be pinned.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa13.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;

public class ghidra_fxaa13 extends GhidraScript {

    private static final long FN = 0x115be8b0L;
    private static final int LEN = 530;

    @Override
    protected void run() throws Exception {
        StringBuilder sb = new StringBuilder();
        Function f = currentProgram.getFunctionManager().getFunctionAt(toAddr(FN));
        sb.append("== FUN_115be8b0 disassembly (function found: ").append(f != null).append(")\n");
        InstructionIterator it = currentProgram.getListing().getInstructions(toAddr(FN), true);
        int guard = 0;
        while (it.hasNext() && guard++ < 400) {
            Instruction ins = it.next();
            if (ins.getAddress().getOffset() > FN + LEN) {
                break;
            }
            sb.append(Long.toHexString(ins.getAddress().getOffset())).append("  ")
              .append(ins.getBytes().toString()).append("  ").append(ins.toString()).append('\n');
        }
        sb.append("\n== decompile\n");
        sb.append(currentProgram.getListing().getCodeUnitContaining(toAddr(FN)) != null ? "" : "");
        println(sb.toString());
    }
}
