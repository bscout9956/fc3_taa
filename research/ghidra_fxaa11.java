//category FC3-TAA
// Round 11: context for the remaining +0x1f read sites and the factory-gate skip
// target, so the consumer-side patch set can be written byte-exact.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa11.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;

public class ghidra_fxaa11 extends GhidraScript {

    private static final long[] AT = {
        0x115bccb3L, // byte scan: cmp byte [esi+0x1f],0 ; jz
        0x115bcce9L, // byte scan: cmp byte [esi+0x1f],0 ; jz
        0x115c0560L, // byte scan: cmp byte [esi+0x1f],0 (FXAASrc material selection)
        0x115c1541L, // the factory-gate skip target (je destination)
        0x115bea5fL, // the AA-source-swap skip target
        0x115be9a5L, // the +0x1f==0 fall-through path in the draw
    };

    @Override
    protected void run() throws Exception {
        StringBuilder sb = new StringBuilder();
        for (long va : AT) {
            Function f = currentProgram.getFunctionManager().getFunctionContaining(toAddr(va));
            sb.append("== AT ").append(Long.toHexString(va)).append(" in ")
              .append(f == null ? "<none>" : f.getName()).append('\n');
            Instruction start = currentProgram.getListing().getInstructionAt(toAddr(va));
            if (start == null) {
                sb.append("  <no instruction at this address>\n\n");
                continue;
            }
            Instruction it = start;
            for (int i = 0; i < 10 && it != null; i++) {
                sb.append("  ").append(Long.toHexString(it.getAddress().getOffset()))
                  .append("  ").append(it.toString()).append('\n');
                it = it.getNext();
            }
            sb.append('\n');
        }
        println(sb.toString());
    }
}
