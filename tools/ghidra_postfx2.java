//@category FC3-TAA
// Round 8: linear disassembly of the two quality-id reference clusters
// (they have no Function entry in the -noanalysis db).
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_postfx2.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.address.AddressSet;
import ghidra.program.model.listing.Instruction;

public class ghidra_postfx2 extends GhidraScript {

    private static final long[] RANGES = {
        0x1cd9d00L, 0x1cd9d70L,   // cluster A: mov eax, veryhigh / ultrahigh
        0x1cd9f60L, 0x1cd9fc0L,   // cluster A: push pairs
        0x17b5300L, 0x17b5380L,   // cluster B: push pairs
    };

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        for (int i = 0; i + 1 < RANGES.length; i += 2) {
            Address a = currentProgram.getAddressFactory().getDefaultAddressSpace()
                .getAddress(RANGES[i]);
            Address b = currentProgram.getAddressFactory().getDefaultAddressSpace()
                .getAddress(RANGES[i + 1]);
            println(String.format("=== range 0x%x .. 0x%x (rva 0x%x)",
                RANGES[i], RANGES[i + 1], RANGES[i] - ib));
            for (Instruction ins : currentProgram.getListing()
                     .getInstructions(new AddressSet(a, b), true)) {
                println(String.format("  0x%-10x %s",
                    ins.getAddress().getOffset(), ins.toString()));
            }
        }
        println("=== done ===");
    }
}