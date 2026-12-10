//@category FC3-TAA
// Disassemble the two input functions before patching them.
//
// Two things a decompiler does not tell you and a patch absolutely needs:
//   1. the raw bytes at the entry, so the patch knows what it is overwriting;
//   2. every `ret` and its operand. A __thiscall with stack arguments cleans up with
//      `ret N`; replacing the prologue with a bare `ret` would leak N bytes of stack
//      per call and crash the game some minutes later rather than immediately.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_patch.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.mem.Memory;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_patch extends GhidraScript {

    // Ghidra addresses include the 0x10000000 image base; file RVAs are these minus it.
    private static final long[] FN = { 0x116094C0L };
    private static final String[] WHY = {
        "FUN_116094c0 — mouse driver update (vtable slot +7 at rva 0x1f60c18): "
        + "buffered GetDeviceData on the device at param_1+0x2c. This is the in-game "
        + "mouse-look producer; GetCursorPos here is only the cursor-position path."
    };

    private static final int HEAD = 24;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        final Memory mem = currentProgram.getMemory();

        for (int i = 0; i < FN.length; i++) {
            println("==============================================================================");
            println(String.format("%s", WHY[i]));
            println(String.format("  ghidra=0x%x  file_rva=0x%x", FN[i], FN[i] - ib));

            Function fn = currentProgram.getFunctionManager()
                .getFunctionAt(currentProgram.getAddressFactory()
                    .getDefaultAddressSpace().getAddress(FN[i]));
            if (fn == null) {
                println("  no function at this address");
                continue;
            }
            println(String.format("  %s  bytes=%d", fn.getName(), fn.getBody().getNumAddresses()));

            // Raw entry bytes, straight from the file image.
            byte[] head = new byte[HEAD];
            mem.getBytes(currentProgram.getAddressFactory()
                .getDefaultAddressSpace().getAddress(FN[i]), head);
            StringBuilder sb = new StringBuilder();
            for (byte b : head) {
                sb.append(String.format("%02X ", b));
            }
            println("  entry bytes: " + sb.toString().trim());

            int n = 0;
            int rets = 0;
            ghidra.program.model.listing.InstructionIterator it =
                currentProgram.getListing().getInstructions(fn.getBody(), true);
            while (it.hasNext()) {
                Instruction ins = it.next();
                String mnem = ins.getMnemonicString();
                if (mnem.equalsIgnoreCase("ret")) {
                    Object[] ops = ins.getOpObjects(0);
                    String op = (ops != null && ops.length > 0) ? ops[0].toString() : "";
                    println(String.format("  RET at 0x%x  operand=%s", ins.getAddress().getOffset(),
                        op.isEmpty() ? "(bare)" : op));
                    rets++;
                }
                if (n < HEAD) {
                    println(String.format("    0x%x  %-22s %s", ins.getAddress().getOffset(),
                        mnem, ins.toString().substring(Math.min(mnem.length(), ins.toString().length()))));
                    n++;
                }
            }
            println(String.format("  total ret instructions: %d", rets));

            // Full body: what the deltas do when the cursor poll is skipped is the
            // difference between a fix and a camera that drifts on its own.
            ghidra.app.decompiler.DecompInterface dif =
                new ghidra.app.decompiler.DecompInterface();
            dif.openProgram(currentProgram);
            try {
                ghidra.app.decompiler.DecompileResults res =
                    dif.decompileFunction(fn, 240, new ConsoleTaskMonitor());
                if (res != null && res.getDecompiledFunction() != null) {
                    String code = res.getDecompiledFunction().getC();
                    if (code != null) {
                        println(code);
                    }
                }
            } catch (Exception e) {
                println("  decompile threw: " + e);
            } finally {
                dif.dispose();
            }
        }
        println("==============================================================================");
        println("done");
    }
}