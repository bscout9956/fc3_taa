//@category FC3-TAA
// Find the callers of FC3_d3d11.dll's polled-input imports.
//
// The HUD swallows window messages at the game's WndProc, yet keyboard AND mouse
// still drive the player. That only makes sense if input arrives by polling rather
// than by dispatch, so this lists every call site of the imported pollers and
// decompiles the functions that use them.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_poll.java -max-cpu 6
//
// IAT RVAs come from tools/peimports.py. References must be looked up at
// image_base + rva, not at the bare rva.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;
import ghidra.util.task.ConsoleTaskMonitor;

import java.util.LinkedHashMap;
import java.util.Map;

public class ghidra_poll extends GhidraScript {

    // FirstThunk/IAT addresses from tools/peimports.py — NOT the
    // OriginalFirstThunk slots next to the import directory, which carry no
    // code references and silently return zero xrefs.
    private static final long[] RVAS = {
        0x01BE1794L, // GetKeyState   (user32) slot 25
        0x01BE17A8L, // GetCursorPos  (user32) slot 30
        0x01BE17B4L, // ClipCursor    (user32) slot 33
        0x01BE178CL  // ShowCursor    (user32) slot 23
    };

    private static final String[] WHY = {
        "GetKeyState IAT",
        "GetCursorPos IAT",
        "ClipCursor IAT",
        "ShowCursor IAT"
    };

    private static final int MAX_DECOMPILE = 2;
    private static final int MAX_FN_BYTES = 6000;
    private static final int CODE_LIMIT = 3500;

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        DecompInterface dif = new DecompInterface();
        dif.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        for (int i = 0; i < RVAS.length; i++) {
            final long rva = RVAS[i];
            println("==============================================================================");
            println(String.format("%s  rva=0x%x", WHY[i], rva));

            Map<String, Integer> byFn = new LinkedHashMap<String, Integer>();
            int refCount = 0;
            for (Reference ref : getReferencesTo(
                    currentProgram.getAddressFactory().getDefaultAddressSpace()
                        .getAddress(ib + rva))) {
                refCount++;
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(ref.getFromAddress());
                String key = (f == null)
                    ? String.format("<nofunc @0x%x>", ref.getFromAddress().getOffset())
                    : String.format("%s@0x%x", f.getName(), f.getEntryPoint().getOffset());
                Integer n = byFn.get(key);
                byFn.put(key, (n == null ? 0 : n) + 1);
            }

            println(String.format("  references: %d across %d function(s)", refCount, byFn.size()));
            for (Map.Entry<String, Integer> e : byFn.entrySet()) {
                println(String.format("    %-60s x%d", e.getKey(), e.getValue()));
            }
            if (byFn.isEmpty()) {
                println("  (no references — import may be unused or reached indirectly)");
                continue;
            }

            int shown = 0;
            for (Map.Entry<String, Integer> e : byFn.entrySet()) {
                if (shown >= MAX_DECOMPILE) {
                    println("  ... further callers not decompiled");
                    break;
                }
                String[] parts = e.getKey().split("@0x");
                if (parts.length != 2) {
                    continue;
                }
                long entry = Long.parseLong(parts[1], 16);
                Function fn = currentProgram.getFunctionManager()
                    .getFunctionAt(currentProgram.getAddressFactory()
                        .getDefaultAddressSpace().getAddress(entry));
                if (fn == null) {
                    continue;
                }
                long bytes = fn.getBody().getNumAddresses();
                if (bytes > MAX_FN_BYTES) {
                    println(String.format("  -- %s skipped (%d bytes, too large)", fn.getName(), bytes));
                    continue;
                }
                shown++;
                println(String.format("  -- decompiling %s (%d bytes)", fn.getName(), bytes));
                try {
                    DecompileResults res = dif.decompileFunction(fn, 240, mon);
                    if (res == null || res.getDecompiledFunction() == null) {
                        println("     decompile returned nothing");
                        continue;
                    }
                    String code = res.getDecompiledFunction().getC();
                    if (code == null) {
                        println("     no pseudocode");
                        continue;
                    }
                    if (code.length() > CODE_LIMIT) {
                        println(code.substring(0, CODE_LIMIT));
                        println(String.format("     ... truncated (%d more chars)",
                            code.length() - CODE_LIMIT));
                    } else {
                        println(code);
                    }
                } catch (Exception ex) {
                    println("     decompile threw: " + ex);
                }
            }
        }
        // Second phase: who drives these? A per-frame input update shows up as a
        // small number of callers inside the engine's tick, not as one-shot init.
        long[] fnEntry = { 0x01160E140L, 0x011608DA0L, 0x0116085A0L };
        String[] fnWhy = {
            "FUN_1160e140 — device-buffer input read (+ GetKeyState)",
            "FUN_11608da0 — GetCursorPos/ScreenToClient mouse poll",
            "FUN_116085a0 — ClipCursor x3 (cursor clamp for mouse look)"
        };
        for (int i = 0; i < fnEntry.length; i++) {
            println("==============================================================================");
            println(String.format("%s  entry=0x%x", fnWhy[i], fnEntry[i]));
            Map<String, Integer> byFn = new LinkedHashMap<String, Integer>();
            for (Reference ref : getReferencesTo(
                    currentProgram.getAddressFactory().getDefaultAddressSpace()
                        .getAddress(ib + fnEntry[i]))) {
                Function f = currentProgram.getFunctionManager()
                    .getFunctionContaining(ref.getFromAddress());
                String key = (f == null)
                    ? String.format("<nofunc @0x%x>", ref.getFromAddress().getOffset())
                    : String.format("%s@0x%x", f.getName(), f.getEntryPoint().getOffset());
                Integer n = byFn.get(key);
                byFn.put(key, (n == null ? 0 : n) + 1);
            }
            println(String.format("  callers: %d", byFn.size()));
            for (Map.Entry<String, Integer> e : byFn.entrySet()) {
                println(String.format("    %-60s x%d", e.getKey(), e.getValue()));
            }
        }
        println("==============================================================================");
        println("done");
    }
}