//@category FC3-TAA
// Find the vtable that dispatches FUN_1160e140, and read its siblings.
//
// Why: the keyboard reader at 0x1160e140 has ZERO callers anywhere in the program,
// yet neutralising it with `ret 4` verifiably stopped keyboard movement in game.
// A function with no callers that nonetheless runs must be reached indirectly --
// its address is stored in a vtable (or a callback table) and invoked through a
// pointer. That table is the map of the whole input interface, and the mouse reader
// is almost certainly a sibling slot in it.
//
// Confirmed context for why this is worth one more run:
//   - WH_MOUSE_LL: locked the desktop, removed.
//   - GetCursorPos IAT parked: menu pointer blocked, camera still moved.
//   - every WM_MOUSEMOVE swallowed while the HUD was open: 2246/2246 swallowed,
//     camera STILL moved.
//   - DirectInput RID GUID byte search: zero hits, so no RID-based CreateDevice.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_vtable.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.mem.Memory;
import ghidra.program.model.symbol.Reference;

public class ghidra_vtable extends GhidraScript {

    private static final long[] TARGETS = { 0x11F60C18L, 0x11F60C24L };
    private static final String[] WHY = {
        "vtable stored at input-manager offset 0x2e78 (param_1[0xb9e] in FUN_1161f990)",
        "vtable stored at input-manager offset 0x2e30 (param_1[0xb8c] in FUN_1161f990)"
    };

    // How many pointer slots either side of the anchor to dump.
    private static final int BACK = 24;
    private static final int FWD = 40;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        final Memory mem = currentProgram.getMemory();
        final ghidra.program.model.address.AddressSpace space =
            currentProgram.getAddressFactory().getDefaultAddressSpace();

        for (int t = 0; t < TARGETS.length; t++) {
            final long target = TARGETS[t];
            println("==============================================================================");
            println(String.format("%s  (target 0x%x, file rva 0x%x)", WHY[t], target, target - ib));

            // 1. Every place the target's address is stored or referenced.
            println("-- references to the target address --");
            int nref = 0;
            for (Reference ref : getReferencesTo(space.getAddress(target))) {
                Address from = ref.getFromAddress();
                Function ff = currentProgram.getFunctionManager()
                    .getFunctionContaining(from);
                println(String.format("  0x%x (file rva 0x%x)  refType=%s  fromFn=%s",
                    from.getOffset(), from.getOffset() - ib, ref.getReferenceType(),
                    ff == null ? "?" : ff.getName()));
                nref++;
                if (nref > 40) {
                    println("  ... (truncated)");
                    break;
                }
            }
            if (nref == 0) {
                println("  NONE — the address is not stored anywhere Ghidra can see");
            }

            // 2. For each site that looks like a table, dump the surrounding pointers.
            for (Reference ref : getReferencesTo(space.getAddress(target))) {
                Address site = ref.getFromAddress();
                println(String.format("-- pointer window around 0x%x (file rva 0x%x) --",
                    site.getOffset(), site.getOffset() - ib));
                for (long i = -BACK; i <= FWD; i++) {
                    Address p = site.add(i * 4);
                    byte[] b = new byte[4];
                    try {
                        mem.getBytes(p, b);
                    } catch (Exception e) {
                        continue;
                    }
                    int val = (b[0] & 0xFF) | ((b[1] & 0xFF) << 8)
                        | ((b[2] & 0xFF) << 16) | ((b[3] & 0xFF) << 24);
                    long ptr = ib + val;
                    StringBuilder tag = new StringBuilder();
                    if (val >= ib && val < ib + 0x2c00000) {
                        Function fn = currentProgram.getFunctionManager()
                            .getFunctionAt(space.getAddress(ptr));
                        if (fn != null) {
                            tag.append(String.format(" fn=0x%x(rva 0x%x) bytes=%d %s",
                                fn.getEntryPoint().getOffset(),
                                fn.getEntryPoint().getOffset() - ib,
                                fn.getBody().getNumAddresses(), fn.getName()));
                        } else {
                            tag.append(String.format(" code? 0x%x(rva 0x%x)", ptr, ptr - ib));
                        }
                    }
                    String mark = (i == 0) ? "  <== ANCHOR" : "";
                    println(String.format("  [%+3d] 0x%x (rva 0x%x) = 0x%08x%s%s",
                        i, p.getOffset(), p.getOffset() - ib, val, tag, mark));
                }
            }
        }
        println("=== done ===");
    }
}