//@category FC3-TAA
// Approach 3 Phase 1: find how FC3 acquires its D3D11 device/context.
//
// 1. Decompile the two renderer cvar readers found earlier:
//    FUN_11b5eb70 (gfx_D3D11useMainDeferredContext), FUN_1150DE60 (UseD3D11 /
//    D3D11MultithreadedRendering).
// 2. Locate the dynamic-loader string table containing "D3D11CreateDevice" /
//    "d3d11.dll" (strings ~0x120b1810, xrefs unresolved earlier), scan for
//    pointer-table entries pointing at them, and decompile any code that
//    references the table.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_scene.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.address.AddressSpace;
import ghidra.program.model.listing.Function;
import ghidra.program.model.mem.Memory;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

import java.util.HashSet;
import java.util.Set;
import java.util.TreeSet;

public class ghidra_scene extends GhidraScript {

    private static final long[] CVAR_READERS = {
        0x11B5EB70L, // reader of gfx_D3D11useMainDeferredContext
        0x1150DE60L, // reader of UseD3D11 / D3D11MultithreadedRendering
    };

    // String addresses reported by the earlier loadlibs scan.
    private static final long[] LOADER_STRINGS = {
        0x120B1810L, // "D3D11CreateDevice"
        0x120B1822L, // "d3d11.dll"
        0x120B1948L, // "CreateDXGIFactory1"
        0x120B195CL, // "dxgi.dll"
    };

    private static final int LIMIT = 4000;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        final Memory mem = currentProgram.getMemory();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        // ---- Part 1: cvar readers ----
        for (long addr : CVAR_READERS) {
            decompile(dif, mon, addr, ib);
        }

        // ---- Part 2: pointer table referencing the loader strings ----
        Set<Long> tableHits = new TreeSet<>();
        for (long s : LOADER_STRINGS) {
            Address sa = currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(s);
            byte[] needle = {
                (byte) (s & 0xff), (byte) ((s >> 8) & 0xff),
                (byte) ((s >> 16) & 0xff), (byte) ((s >> 24) & 0xff)
            };
            for (var b : mem.getBlocks()) {
                if (!b.isInitialized() || !b.isRead()) continue;
                long start = b.getStart().getOffset();
                long len = b.getEnd().getOffset() - start;
                if (len <= 0 || len > 64L * 1024 * 1024) continue;
                byte[] buf = new byte[(int) len];
                mem.getBytes(b.getStart(), buf);
                for (int i = 0; i + 4 <= buf.length; i++) {
                    if (buf[i] == needle[0] && buf[i + 1] == needle[1]
                            && buf[i + 2] == needle[2] && buf[i + 3] == needle[3]) {
                        long hit = start + i;
                        tableHits.add(hit);
                        println(String.format("string 0x%x referenced by data at 0x%x (rva 0x%x)",
                                s, hit, hit - ib));
                    }
                }
            }
            for (Reference ref : getReferencesTo(sa)) {
                println(String.format("string 0x%x ref from %s (%s)", s,
                        ref.getFromAddress(), ref.getReferenceType()));
            }
        }

        // ---- Part 3: decompile functions referencing the table region ----
        Set<Function> todo = new HashSet<>();
        for (long h : tableHits) {
            AddressSpace space = currentProgram.getAddressFactory().getDefaultAddressSpace();
            for (long a = h - 0x200; a <= h + 0x200; a++) {
                for (Reference ref : currentProgram.getReferenceManager()
                        .getReferencesTo(space.getAddress(a))) {
                    Function f = getFunctionContaining(ref.getFromAddress());
                    if (f != null) todo.add(f);
                }
            }
        }
        println("functions referencing loader table: " + todo.size());
        for (Function f : todo) {
            decompile(dif, mon, f.getEntryPoint().getOffset(), ib);
        }
    }

    private void decompile(DecompInterface dif, ConsoleTaskMonitor mon,
                           long addr, long ib) throws Exception {
        println("==============================================================================");
        println(String.format("0x%x  (file rva 0x%x)", addr, addr - ib));
        Function fn = currentProgram.getFunctionManager()
            .getFunctionAt(currentProgram.getAddressFactory()
                .getDefaultAddressSpace().getAddress(addr));
        if (fn == null) {
            println("  no function at this address");
            return;
        }
        try {
            DecompileResults res = dif.decompileFunction(fn, 240, mon);
            if (res == null || res.getDecompiledFunction() == null) {
                println("  decompile returned nothing");
                return;
            }
            String text = res.getDecompiledFunction().getC();
            if (text.length() > LIMIT) text = text.substring(0, LIMIT) + "\n... [truncated]";
            println(text);
        } catch (Exception e) {
            println("  decompile failed: " + e);
        }
    }
}
