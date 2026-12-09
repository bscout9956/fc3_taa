//@category FC3-TAA
// Map FC3's input region to find the in-game mouse-look producer.
//
// Why this script exists: three mouse-suppression strategies have now failed in game.
//   - WH_MOUSE_LL hook: locked the desktop, deleted.
//   - parking GetCursorPos (IAT stub): blocked the MENU pointer, camera still moved.
//   - swallowing every WM_MOUSEMOVE while the HUD is open: 2246/2246 swallowed,
//     camera STILL moved (logs/proxy.log "HUD closed ... mouse=2246 swallowed=2246").
// So neither window messages nor the cursor poll feed gameplay look. The keyboard
// reader patch at 0x1160e140 DID work in game, which means the input module is here
// and a sibling function reads the mouse by some other route.
//
// A byte search for every DirectInput RID GUID (tools/rid_search.py) returned zero
// hits, so devices are not created by RID either -- this has to be read out of the
// call graph instead.
//
// DirectInput/D3D calls are COM vtable invocations, so xrefs to the API will never
// find them. What does show up is (a) intra-region call edges and (b) the vtable slot
// offsets used by `call dword ptr [reg+0xNN]`. Those two lists together identify the
// reader and its device.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_mouse.java -max-cpu 6
//
// Addresses here are Ghidra addresses and include the 0x10000000 image base;
// file RVA = Ghidra address - 0x10000000.

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.address.AddressSetView;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.FunctionIterator;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;
import ghidra.program.model.symbol.Reference;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

public class ghidra_mouse extends GhidraScript {

    private static final long LO = 0x11600000L;
    private static final long HI = 0x11620000L;

    // Functions already identified; used to anchor the call graph.
    private static final long[] ANCHORS = { 0x1160E140L, 0x11608DA0L, 0x116085A0L };
    private static final String[] ANCHOR_WHY = {
        "keyboard reader (patched -> ret 4, verified in game)",
        "cursor poll: GetCursorPos + ScreenToClient (parked, menu-only effect)",
        "ClipCursor x3"
    };

    private static final int VT_MAX = 24;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        final Address lo = currentProgram.getAddressFactory()
            .getDefaultAddressSpace().getAddress(LO);
        final Address hi = currentProgram.getAddressFactory()
            .getDefaultAddressSpace().getAddress(HI);
        final AddressSetView region =
            new ghidra.program.model.address.AddressSet(lo, hi);

        println(String.format("region 0x%x..0x%x (file rva 0x%x..0x%x)", LO, HI, LO - ib, HI - ib));

        // --- A. functions in the region -------------------------------------
        println("=== A. functions in region ===");
        int nf = 0;
        FunctionIterator fit = currentProgram.getFunctionManager().getFunctions(region, true);
        while (fit.hasNext()) {
            Function fn = fit.next();
            println(String.format("  0x%x (rva 0x%x)  bytes=%d  %s",
                fn.getEntryPoint().getOffset(), fn.getEntryPoint().getOffset() - ib,
                fn.getBody().getNumAddresses(), fn.getName()));
            nf++;
            if (nf > 400) {
                println("  ... (truncated at 400)");
                break;
            }
        }
        println("  total functions listed: " + nf);

        // --- B. anchors and their callers -----------------------------------
        println("=== B. anchors and callers ===");
        for (int i = 0; i < ANCHORS.length; i++) {
            Address a = currentProgram.getAddressFactory()
                .getDefaultAddressSpace().getAddress(ANCHORS[i]);
            Function fn = currentProgram.getFunctionManager().getFunctionAt(a);
            println(String.format("-- 0x%x (rva 0x%x)  %s",
                ANCHORS[i], ANCHORS[i] - ib, ANCHOR_WHY[i]));
            if (fn == null) {
                println("   no function here");
                continue;
            }
            List<String> callers = new ArrayList<String>();
            for (Reference ref : getReferencesTo(a)) {
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(ref.getFromAddress());
                if (f != null && !f.getEntryPoint().equals(fn.getEntryPoint())) {
                    callers.add(String.format("0x%x(rva 0x%x)", f.getEntryPoint().getOffset(),
                        f.getEntryPoint().getOffset() - ib));
                }
            }
            println("   callers: " + (callers.isEmpty() ? "NONE" : String.join(", ", callers)));
        }

        // --- C. intra-region call edges + vtable slots ----------------------
        println("=== C. call edges and vtable slots ===");
        Map<Long, List<Long>> edges = new LinkedHashMap<Long, List<Long>>();
        Map<Long, List<String>> slots = new TreeMap<Long, List<String>>();
        InstructionIterator it = currentProgram.getListing().getInstructions(region, true);
        int ncall = 0;
        while (it.hasNext()) {
            Instruction ins = it.next();
            String mnem = ins.getMnemonicString();
            if (!mnem.equalsIgnoreCase("call")) {
                continue;
            }
            ncall++;
            Address from = ins.getAddress();
            boolean direct = false;
            for (Reference ref : getReferencesFrom(from)) {
                Address to = ref.getToAddress();
                if (to != null && to.getOffset() >= LO && to.getOffset() < HI) {
                    Long c = from.getOffset();
                    List<Long> l = edges.get(c);
                    if (l == null) {
                        l = new ArrayList<Long>();
                        edges.put(c, l);
                    }
                    l.add(to.getOffset());
                    direct = true;
                }
            }
            if (direct) {
                continue;
            }
            // Indirect (vtable) call: record the slot offset.
            String txt = ins.toString();
            int p = txt.indexOf("+0x");
            if (p < 0) {
                continue;
            }
            String num = txt.substring(p + 3);
            int q = 0;
            while (q < num.length() && (Character.isDigit(num.charAt(q))
                || num.charAt(q) >= 'a' && num.charAt(q) <= 'f'
                || num.charAt(q) >= 'A' && num.charAt(q) <= 'F')) {
                q++;
            }
            if (q == 0) {
                continue;
            }
            long off;
            try {
                off = Long.parseLong(num.substring(0, q), 16);
            } catch (NumberFormatException e) {
                continue;
            }
            if (off > 0x400) {
                continue;
            }
            List<String> l = slots.get(off);
            if (l == null) {
                l = new ArrayList<String>();
                slots.put(off, l);
            }
            if (l.size() < VT_MAX) {
                l.add(String.format("%s@0x%x(rva 0x%x)", mnem, from.getOffset(),
                    from.getOffset() - ib));
            }
        }
        println("  call instructions in region: " + ncall);

        println("-- direct intra-region edges (caller -> callees) --");
        for (Map.Entry<Long, List<Long>> e : edges.entrySet()) {
            StringBuilder sb = new StringBuilder();
            for (Long t : e.getValue()) {
                sb.append(String.format(" -> 0x%x(rva 0x%x)", t, t - ib));
            }
            println(String.format("  0x%x(rva 0x%x)%s", e.getKey(), e.getKey() - ib, sb));
        }

        println("-- indirect (vtable) call slot offsets --");
        for (Map.Entry<Long, List<String>> e : slots.entrySet()) {
            println(String.format("  slot +0x%x  x%d: %s", e.getKey(), e.getValue().size(),
                String.join(", ", e.getValue())));
        }

        println("=== done ===");
    }
}