//category FC3-TAA
// Round 8: what fills the per-frame post-state gate bytes (+0x1f/+0x20) and what the
// draw side does with them. Decompiles the post render entry, per-frame post draw,
// the create-gate function, and the functions containing the byte-scan store sites.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_fxaa8.java -max-cpu 6

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_fxaa8 extends GhidraScript {

    private static final long[] DIRECT = {
        0x115c18d0L, // post render entry
        0x115be8b0L, // per-frame post draw (read gate)
    };
    private static final long[] CONTAINING = {
        0x115c1473L, // create gate cmp/je inside FUN_115bfc00
        0x115cb49eL, // mov [rax+0x1f], cl
        0x115cd81fL, // mov byte ptr [rax+0x20], 0
        0x115b6c6cL, // mov byte ptr [rax+0x20], 1
    };

    private static final int LIMIT = 45000;

    @Override
    protected void run() throws Exception {
        DecompInterface ifc = new DecompInterface();
        ifc.openProgram(currentProgram);
        StringBuilder sb = new StringBuilder();
        for (long va : DIRECT) {
            Function f = currentProgram.getFunctionManager().getFunctionAt(toAddr(va));
            dump(sb, ifc, f, "at");
        }
        for (long va : CONTAINING) {
            Function f = currentProgram.getFunctionManager().getFunctionContaining(toAddr(va));
            dump(sb, ifc, f, "containing");
        }
        println(sb.toString());
    }

    private void dump(StringBuilder sb, DecompInterface ifc, Function f, String how) {
        if (f == null) {
            sb.append("== no function ").append(how).append('\n');
            return;
        }
        DecompileResults r = ifc.decompileFunction(f, 180, new ConsoleTaskMonitor());
        String c = r.getDecompiledFunction() == null ? "<decompile failed>" : r.getDecompiledFunction().getC();
        if (c.length() > LIMIT) {
            c = c.substring(0, LIMIT) + "\n... TRUNCATED ...\n";
        }
        sb.append("== ").append(f.getName()).append(' ').append(how).append(' ')
          .append(Long.toHexString(f.getEntryPoint().getOffset())).append('\n')
          .append(c).append('\n');
    }
}
