//@category FC3-TAA
// Approach 3 Phase 1: how does FC3_d3d11.dll submit geometry?
//
// Runtime facts this probes: every ID3D11DeviceContext the process creates is
// vtable-hooked (creation paths all hooked), OMSetRenderTargets fires ~60x/frame
// on one context, yet all 9 geometry slots fire ~zero times process-wide, and
// every 1280x720 depth attachment reads back uniform even at Present time.
// So either the engine calls context methods through something other than the
// vtable we patched, or through code we have not identified.
//
// This script:
//  1. Xrefs to the d3d11.dll import D3D11CreateDevice and the dxgi.dll import
//     CreateDXGIFactory1 -> decompile the callers (device acquisition).
//  2. Byte-scans .text for `call dword ptr [reg+disp]` vtable-call patterns at
//     the slot byte offsets of interest:
//       0x30 DrawIndexed(12)  0x34 Draw(13)        0x50 DrawII(20)
//       0x54 DrawInstanced(21) 0x84 OMSetRT(33)    0x90 OMSetDSS(36)
//       0x98 DrawAuto(38)     0x9C DrawIIInd(39)   0xA0 DrawIInd(40)
//       0xB0 RSSetViewports(44) 0xC0 UpdateSubresource(48)
//       0xD4 ClearDSV(53)     0xE8 ExecuteCommandList(58)
//     and reports counts per displacement plus call-site addresses with their
//     containing functions.
//  3. Decompiles the hottest OMSetRT and Draw-containing functions.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_render.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.FunctionIterator;
import ghidra.program.model.mem.Memory;
import ghidra.program.model.mem.MemoryBlock;
import ghidra.program.model.symbol.Reference;
import ghidra.program.model.symbol.Symbol;
import ghidra.program.model.symbol.SymbolIterator;
import ghidra.util.task.ConsoleTaskMonitor;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

public class ghidra_render extends GhidraScript {

    // slot byte offsets of interest (slot * 4)
    private static final int[] DISPS = {
        0x30, 0x34, 0x50, 0x54, 0x84, 0x90, 0x98, 0x9C, 0xA0, 0xB0, 0xC0, 0xD4, 0xE8
    };
    private static final Map<Integer, String> DISP_NAMES = new HashMap<>();
    static {
        DISP_NAMES.put(0x30, "DrawIndexed(12)");
        DISP_NAMES.put(0x34, "Draw(13)");
        DISP_NAMES.put(0x50, "DrawIndexedInstanced(20)");
        DISP_NAMES.put(0x54, "DrawInstanced(21)");
        DISP_NAMES.put(0x84, "OMSetRenderTargets(33)");
        DISP_NAMES.put(0x90, "OMSetDepthStencilState(36)");
        DISP_NAMES.put(0x98, "DrawAuto(38)");
        DISP_NAMES.put(0x9C, "DrawIndexedInstancedIndirect(39)");
        DISP_NAMES.put(0xA0, "DrawInstancedIndirect(40)");
        DISP_NAMES.put(0xB0, "RSSetViewports(44)");
        DISP_NAMES.put(0xC0, "UpdateSubresource(48)");
        DISP_NAMES.put(0xD4, "ClearDepthStencilView(53)");
        DISP_NAMES.put(0xE8, "ExecuteCommandList(58)");
    }

    @Override
    protected void run() throws Exception {
        final Memory mem = currentProgram.getMemory();
        final long ib = currentProgram.getImageBase().getOffset();

        // ---- 1. import xrefs ------------------------------------------------
        println("== import xrefs ==");
        importXrefs("D3D11CreateDevice");
        importXrefs("CreateDXGIFactory1");

        // ---- 2. byte scan for vtable calls ----------------------------------
        println("== vtable-call byte scan ==");
        // FF /2 = call r/m32. Modrm: mod=00 reg=010 rm=000..111 (except 100=SIB,
        // 101=disp32-only for rm=101 [ebp]/[rip-relative]). We accept rm in
        // {000,001,010,011,101,110,111} = eax,ecx,edx,ebx,[ebp],esi,edi.
        Map<Integer, Integer> counts = new TreeMap<>();
        Map<Integer, List<Address>> sites = new HashMap<>();
        for (MemoryBlock blk : mem.getBlocks()) {
            if (!blk.isInitialized() || !blk.isExecute()) continue;
            long len = blk.getSize();
            byte[] buf = new byte[(int) Math.min(len, 64L * 1024 * 1024)];
            blk.getBytes(blk.getStart(), buf);
            for (long i = 0; i + 6 <= buf.length; i++) {
                if (buf[(int) i] != (byte) 0xFF) continue;
                int b1 = buf[(int) i + 1] & 0xFF;
                if (((b1 >> 3) & 7) != 2) continue; // reg=010: call r/m32
                int mod = (b1 >> 6) & 3;
                int rm = b1 & 7;
                if (rm == 4) continue; // SIB
                if (mod == 3) continue; // register direct
                Address a = blk.getStart().add(i);
                int disp;
                int consumed;
                if (mod == 1) { // disp8
                    disp = buf[(int) i + 2] & 0xFF;
                    consumed = 3;
                    if (disp > 0x7F) continue; // compiler would use disp32 for larger
                } else if (mod == 2) { // disp32
                    if (i + 6 > buf.length) continue;
                    disp = ((buf[(int) i + 2] & 0xFF)) | ((buf[(int) i + 3] & 0xFF) << 8)
                         | ((buf[(int) i + 4] & 0xFF) << 16) | ((buf[(int) i + 5] & 0xFF) << 24);
                    consumed = 6;
                } else { // mod == 0
                    if (rm == 5) continue; // [disp32] absolute - not a vtable call
                    continue; // [reg] base with no disp: cannot carry a slot offset here
                }
                String name = DISP_NAMES.get(disp);
                if (name == null) continue;
                counts.merge(disp, 1, Integer::sum);
                sites.computeIfAbsent(disp, k -> new ArrayList<>()).add(a);
            }
        }
        for (Map.Entry<Integer, Integer> e : counts.entrySet()) {
            println(String.format("disp %#04x %-32s count=%d", e.getKey(),
                DISP_NAMES.get(e.getKey()), e.getValue()));
        }

        // ---- 3. decompile hottest functions ----------------------------------
        println("== decompiles ==");
        DecompInterface dec = new DecompInterface();
        dec.openProgram(currentProgram);
        // Pick up to 3 distinct functions per hot displacement.
        for (int disp : new int[] { 0x84, 0x30, 0x34, 0x50, 0xE8 }) {
            List<Address> s = sites.get(disp);
            if (s == null || s.isEmpty()) continue;
            Map<String, Integer> perFunc = new TreeMap<>();
            Map<String, Address> firstAddr = new HashMap<>();
            for (Address a : s) {
                Function f = getFunctionContaining(a);
                String key = f == null ? "?" : f.getName();
                perFunc.merge(key, 1, Integer::sum);
                firstAddr.putIfAbsent(key, a);
            }
            println(String.format("-- calls to %#04x (%s) in %d functions",
                disp, DISP_NAMES.get(disp), perFunc.size()));
            int shown = 0;
            for (Map.Entry<String, Integer> fe : perFunc.entrySet()) {
                if (shown++ >= 3) break;
                println(String.format("   %s: %d sites, first %s",
                    fe.getKey(), fe.getValue(), firstAddr.get(fe.getKey())));
            }
            // decompile the top function by site count
            String top = null; int topN = 0;
            for (Map.Entry<String, Integer> fe : perFunc.entrySet()) {
                if (fe.getValue() > topN) { topN = fe.getValue(); top = fe.getKey(); }
            }
            if (top != null && !top.equals("?")) {
                Address fa = firstAddr.get(top);
                if (fa != null) {
                    Function f = getFunctionContaining(fa);
                    if (f != null) {
                        DecompileResults r = dec.decompileFunction(f, 120, new ConsoleTaskMonitor());
                        if (r.decompileCompleted()) {
                            String code = r.getDecompiledFunction().getC();
                            if (code.length() > 9000) code = code.substring(0, 9000) + "\n...[truncated]";
                            println(code);
                        } else {
                            println("   [decompile failed]");
                        }
                    }
                }
            }
        }
        dec.dispose();
        println("== done ==");
    }

    private void importXrefs(String name) throws Exception {
        SymbolIterator it = currentProgram.getSymbolTable().getSymbols(name);
        boolean any = false;
        while (it.hasNext()) {
            Symbol sym = it.next();
            any = true;
            println(String.format("symbol %s @ %s (%s)", name, sym.getAddress(), sym.getParentNamespace()));
            for (Reference ref : getReferencesTo(sym.getAddress())) {
                Address from = ref.getFromAddress();
                Function f = getFunctionContaining(from);
                println(String.format("  xref from %s in %s", from,
                    f == null ? "?" : f.getName()));
            }
        }
        if (!any) println("symbol " + name + " NOT FOUND");
    }
}