//@category FC3-TAA
import ghidra.app.script.GhidraScript;
import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_diag extends GhidraScript {
    @Override
    protected void run() throws Exception {
        println("program: " + currentProgram.getName());
        println("imageBase: 0x" + Long.toHexString(currentProgram.getImageBase().getOffset()));
        println("minAddress: 0x" + currentProgram.getAddressFactory().getDefaultAddressSpace()
            .getMinimumAddress());
        println("maxAddress: 0x" + currentProgram.getAddressFactory().getDefaultAddressSpace()
            .getMaximumAddress());
        println("functionCount: " + currentProgram.getFunctionManager().getFunctionCount());
        var fm = currentProgram.getFunctionManager();
        var space = currentProgram.getAddressFactory().getDefaultAddressSpace();
        long[] probes = {0x1265469L, 0x11f8c030L, 0x12014d60L, 0x11fb44d4L};
        for (long p : probes) {
            var fn = fm.getFunctionContaining(space.getAddress(p));
            println(String.format("probe 0x%x -> %s", p,
                fn == null ? "none" : fn.getName() + " @0x" + Long.toHexString(fn.getEntryPoint().getOffset())));
            // what bytes are there?
            try {
                byte[] b = currentProgram.getMemory().getBytes(space.getAddress(p), 8);
                StringBuilder sb = new StringBuilder();
                for (byte x : b) sb.append(String.format("%02x ", x));
                println("   bytes: " + sb);
            } catch (Exception e) {
                println("   bytes: <unmapped> " + e.getMessage());
            }
        }
        // memory blocks
        currentProgram.getMemory().getBlocks(null).forEachRemaining(b ->
            println(String.format("block %s 0x%x-0x%x", b.getName(), b.getStart(), b.getEnd())));
    }
}
