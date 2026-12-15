//category FC3-TAA
// Round 10: find the WRITER of the per-frame post-state gate bytes +0x1f/+0x20.
// The shipped patch forces the value the AA factory/ctor receive to 0, but the
// pixels do not change: the engine's real off state (FXAALevel=0, proven by the
// XML runs) must leave +0x1f/+0x20 at 0 in the buffer itself, so every consumer
// gate falls through. Byte scans found no C6/88 store to [reg+1F]/[reg+20]
// inside the post module, so the fill is either a wider store (e.g. a dword at
// +0x1c/+0x1d covering 0x1f) or happens in a callee.
//
// This script lists, for the post-module functions, every instruction that
// mentions offsets 0x19..0x23 or 0x3c (FXAALevel's cvar slot), so the fill site
// can be read directly.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa10.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;

public class ghidra_fxaa10 extends GhidraScript {

    private static final long[] FUNCS = {
        0x115bfc00L, // big post setup — fills and consumes the buffer
        0x115be8b0L, // per-frame post draw
        0x115c18d0L, // post render entry
        0x115bc9a0L, // AA renderer factory
    };

    private static final String[] NEEDLES = {
        "+ 0x19", "+ 0x1a", "+ 0x1b", "+ 0x1c", "+ 0x1d", "+ 0x1e",
        "+ 0x1f", "+ 0x20", "+ 0x21", "+ 0x22", "+ 0x23", "+ 0x3c",
        "[0x19]", "[0x1a]", "[0x1c]", "[0x1d]", "[0x1e]", "[0x1f]", "[0x20]", "[0x3c]",
    };

    @Override
    protected void run() throws Exception {
        StringBuilder sb = new StringBuilder();
        for (long va : FUNCS) {
            Function f = currentProgram.getFunctionManager().getFunctionAt(toAddr(va));
            if (f == null) {
                f = currentProgram.getFunctionManager().getFunctionContaining(toAddr(va));
            }
            sb.append("== ").append(f == null ? "<none>" : f.getName()).append(' ')
              .append(Long.toHexString(va)).append('\n');
            if (f == null) {
                continue;
            }
            long end = f.getBody().getMaxAddress().getOffset();
            InstructionIterator it =
                currentProgram.getListing().getInstructions(toAddr(va), true);
            int guard = 0;
            while (it.hasNext() && guard++ < 6000) {
                Instruction ins = it.next();
                if (ins.getAddress().getOffset() > end) {
                    break;
                }
                String t = ins.toString();
                for (String n : NEEDLES) {
                    if (t.contains(n)) {
                        sb.append("  ").append(Long.toHexString(ins.getAddress().getOffset()))
                          .append("  ").append(ins.getBytes().toString()).append("  ")
                          .append(t).append('\n');
                        break;
                    }
                }
            }
            sb.append('\n');
        }
        println(sb.toString());
    }
}
