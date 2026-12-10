//@category FC3-TAA
// Decompile the functions in the 0x161fXXX cluster — the only mouse-adjacent code found.
//
// Why this cluster and not the others:
//   - The pointer table at rva 0x1f60b50 turned out to be the KEYBOARD driver's vtable
//     (its members are ToUnicodeEx / scan-code helpers), so the "CInputDriverMouse"
//     literals sitting after it were a red herring.
//   - A byte scan for every [reg+disp32] reference into the input manager's device
//     fields (0x2c00..0x3000) shows two clusters: the keyboard one at 0x1609XXX-0x160EXXX
//     using fields 0x2e18/0x2e1c/0x2e20/0x2e28, and a second one at 0x161f3e0-0x161fa95
//     using DIFFERENT fields 0x2e30/0x2e5c/0x2e60/0x2e78/0x2e98/0x2ea0/0x2eb0.
//   - 0x1161f620 is one of only five ClipCursor callers in the module, and ClipCursor is
//     mouse-capture territory.
//
// So this cluster touches mouse-capture state and a separate set of device fields.
// It is the best remaining candidate for the in-game mouse-look producer.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_mouse2.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.util.task.ConsoleTaskMonitor;

import java.util.LinkedHashSet;
import java.util.Set;

public class ghidra_mouse2 extends GhidraScript {

    // File RVAs of the device-field references inside the 0x161fXXX cluster.
    private static final long[] RVAS = {
        0x0161F3E0L, 0x0161F517L, 0x0161F620L, 0x0161F70DL,
        0x0161F780L, 0x0161F9AAL, 0x0161FA95L
    };

    private static final int LIMIT = 5000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        final ghidra.program.model.address.AddressSpace space =
            currentProgram.getAddressFactory().getDefaultAddressSpace();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        Set<Long> seen = new LinkedHashSet<Long>();
        for (long rva : RVAS) {
            Function fn = currentProgram.getFunctionManager()
                .getFunctionContaining(space.getAddress(ib + rva));
            if (fn == null) {
                println(String.format("rva 0x%x: no containing function", rva));
                continue;
            }
            long entry = fn.getEntryPoint().getOffset();
            if (!seen.add(entry)) {
                continue;
            }
            println("==============================================================================");
            println(String.format("0x%x (file rva 0x%x)  bytes=%d  %s  [hit rva 0x%x]",
                entry, entry - ib, fn.getBody().getNumAddresses(), fn.getName(), rva));
            try {
                DecompileResults res = dif.decompileFunction(fn, 240, mon);
                if (res == null || res.getDecompiledFunction() == null) {
                    println("  decompile returned nothing");
                    continue;
                }
                String code = res.getDecompiledFunction().getC();
                if (code == null) {
                    println("  decompile produced no pseudocode");
                    continue;
                }
                println(code.length() > LIMIT
                    ? code.substring(0, LIMIT)
                        + String.format("\n  ... truncated (%d more chars)", code.length() - LIMIT)
                    : code);
            } catch (Exception e) {
                println("  decompile threw: " + e);
            }
        }
        dif.dispose();
        println("=== done ===");
    }
}