//@category FC3-TAA
// Debug: dump block layout + mnemonic histogram + raw operand reps for CALL/JMP.

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;
import ghidra.program.model.mem.MemoryBlock;

import java.util.TreeMap;
import java.util.Map;

public class ghidra_dbg extends GhidraScript {
    @Override
    protected void run() throws Exception {
        for (MemoryBlock blk : currentProgram.getMemory().getBlocks()) {
            println(String.format("block %s start=0x%x end=0x%x len=0x%x exec=%b init=%b read=%b",
                blk.getName(), blk.getStart().getOffset(), blk.getEnd().getOffset(),
                blk.getSize(), blk.isExecute(), blk.isInitialized(), blk.isRead()));
        }
        Map<String, Integer> hist = new TreeMap<>();
        long n = 0;
        int printed = 0;
        for (MemoryBlock blk : currentProgram.getMemory().getBlocks()) {
            if (!blk.isInitialized() || !blk.isExecute()) continue;
            InstructionIterator it = currentProgram.getListing()
                .getInstructions(blk.getStart(), true);
            while (it.hasNext()) {
                Instruction ins = it.next();
                n++;
                String m = ins.getMnemonicString();
                hist.merge(m, 1, Integer::sum);
                if ((m.equals("CALL") || m.equals("JMP")) && printed < 30) {
                    printed++;
                    StringBuilder sb = new StringBuilder();
                    sb.append(String.format("0x%x %s nops=%d", ins.getAddress().getOffset(), m,
                        ins.getNumOperands()));
                    for (int i = 0; i < ins.getNumOperands(); i++) {
                        sb.append(String.format(" | op%d='%s'", i, ins.getDefaultOperandRepresentation(i)));
                    }
                    println(sb.toString());
                }
                if (n >= 1000000) break;
            }
            if (n >= 1000000) break;
        }
        println(String.format("scanned %d instructions", n));
        println("== mnemonic histogram (top 25) ==");
        hist.entrySet().stream()
            .sorted((a, b) -> b.getValue() - a.getValue())
            .limit(25)
            .forEach(e -> println(String.format("  %-10s %d", e.getKey(), e.getValue())));
    }
}
