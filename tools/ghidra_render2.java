//@category FC3-TAA
// Disassembly-accurate vtable-call census for FC3_d3d11.dll (Ghidra 12.2 API).
//
// Byte scan produced false positives; this walks real disassembly instead.
// Census 1: every CALL/JMP whose single operand is [reg+disp] -> histogram of disp.
// Census 2: MOV reg,[base+disp] restricted to vtable-slot disps of interest
//           (catches the "mov eax,[eax+0x50]; call eax" indirect pattern).
// Census 3: CALL/JMP with a register operand (top registers).
// Attribution: nearest preceding MSVC prologue (55 8B EC) within 8 KB, plus the
//           Ghidra function if one exists.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_render2.java -max-cpu 6

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.listing.InstructionIterator;
import ghidra.program.model.mem.MemoryBlock;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

public class ghidra_render2 extends GhidraScript {

    private static final Map<Integer, String> DISP_NAMES = new HashMap<>();
    static {
        DISP_NAMES.put(0x30, "DrawIndexed(12)");
        DISP_NAMES.put(0x34, "Draw(13)");
        DISP_NAMES.put(0x50, "DrawIndexedInstanced(20)");
        DISP_NAMES.put(0x54, "DrawInstanced(21)");
        DISP_NAMES.put(0x84, "OMSetRenderTargets(33)");
        DISP_NAMES.put(0x90, "OMSetDepthStencilState(36)");
        DISP_NAMES.put(0x98, "DrawAuto(38)");
        DISP_NAMES.put(0x9C, "DrawIIIndirect(39)");
        DISP_NAMES.put(0xA0, "DrawIIndirect(40)");
        DISP_NAMES.put(0xB0, "RSSetViewports(44)");
        DISP_NAMES.put(0xC0, "UpdateSubresource(48)");
        DISP_NAMES.put(0xC4, "ClearRTV(49)?");
        DISP_NAMES.put(0xD4, "ClearDepthStencilView(53)");
        DISP_NAMES.put(0xE8, "ExecuteCommandList(58)");
    }

    // [eax+0x84] / [eax+84]; may carry a "dword ptr " prefix. Base must start with a
    // letter so absolute "[0x11be1628]" forms are rejected.
    private static final Pattern MEM = Pattern.compile(
        "\\[\\s*([A-Za-z][A-Za-z0-9]*)\\s*\\+\\s*(0x[0-9a-fA-F]+)\\s*\\]");

    private static final int SITE_LIMIT = 40; // sites recorded per displacement

    @Override
    protected void run() throws Exception {
        final long ib = currentProgram.getImageBase().getOffset();
        Map<Integer, Integer> callCounts = new TreeMap<>();
        Map<Integer, List<Address>> callSites = new HashMap<>();
        Map<Integer, Integer> movCounts = new TreeMap<>();
        Map<Integer, List<Address>> movSites = new HashMap<>();
        Map<String, Integer> regCallCounts = new TreeMap<>();
        long totalInstr = 0;
        long totalBlocks = 0;

        for (MemoryBlock blk : currentProgram.getMemory().getBlocks()) {
            if (!blk.isInitialized() || !blk.isExecute()) continue;
            totalBlocks++;
            InstructionIterator it = currentProgram.getListing()
                .getInstructions(blk.getStart(), true);
            while (it.hasNext()) {
                Instruction ins = it.next();
                totalInstr++;
                String m = ins.getMnemonicString();
                int nops;
                try { nops = ins.getNumOperands(); } catch (Exception e) { continue; }

                if ((m.equals("CALL") || m.equals("JMP")) && nops == 1) {
                    String rep = safeRep(ins, 0);
                    if (rep == null) continue;
                    Matcher mt = MEM.matcher(rep.trim());
                    if (mt.find()) {
                        long off = Long.decode(mt.group(2));
                        if (off >= 0 && off <= 0x200) {
                            int key = (int) off;
                            callCounts.merge(key, 1, Integer::sum);
                            callSites.computeIfAbsent(key, k -> new ArrayList<>())
                                .add(ins.getAddress());
                        }
                    } else if (rep.trim().matches("^[A-Za-z0-9]+$")) {
                        regCallCounts.merge(rep.trim().toUpperCase(), 1, Integer::sum);
                    }
                } else if (m.equals("MOV") && nops == 2) {
                    String src = safeRep(ins, 1);
                    if (src == null) continue;
                    Matcher mt = MEM.matcher(src.trim());
                    if (mt.find()) {
                        long off = Long.decode(mt.group(2));
                        if (off >= 0 && off <= 0x200 && DISP_NAMES.containsKey((int) off)) {
                            int key = (int) off;
                            movCounts.merge(key, 1, Integer::sum);
                            movSites.computeIfAbsent(key, k -> new ArrayList<>())
                                .add(ins.getAddress());
                        }
                    }
                }
            }
        }

        println(String.format("blocks=%d disassembled=%d instructions", totalBlocks, totalInstr));
        println("image base 0x" + Long.toHexString(ib));

        println("== census 1: CALL/JMP [reg+disp] (disp -> name: count) ==");
        for (Map.Entry<Integer, Integer> e : callCounts.entrySet()) {
            String name = DISP_NAMES.getOrDefault(e.getKey(), "");
            if (e.getValue() >= 3 || !name.isEmpty()) {
                println(String.format("disp %#04x %-26s count=%d", e.getKey(), name, e.getValue()));
            }
        }

        println("== census 2: MOV reg,[base+disp] at vtable disps ==");
        if (movCounts.isEmpty()) println("  (none)");
        for (Map.Entry<Integer, Integer> e : movCounts.entrySet()) {
            println(String.format("disp %#04x %-26s count=%d", e.getKey(),
                DISP_NAMES.get(e.getKey()), e.getValue()));
        }

        println("== census 3: CALL/JMP reg-operand (top 12) ==");
        regCallCounts.entrySet().stream()
            .sorted((a, b) -> b.getValue() - a.getValue())
            .limit(12)
            .forEach(e -> println(String.format("  %-8s count=%d", e.getKey(), e.getValue())));

        println("== sites per interesting disp (up to " + SITE_LIMIT + ", with prologue attribution) ==");
        for (int disp : new int[] { 0x30, 0x34, 0x50, 0x54, 0x84, 0x90, 0x98, 0x9C, 0xA0,
                                    0xB0, 0xC0, 0xC4, 0xD4, 0xE8 }) {
            List<Address> sites = callSites.get(disp);
            if (sites == null || sites.isEmpty()) continue;
            println(String.format("-- %#04x (%s): %d call sites", disp, DISP_NAMES.get(disp),
                sites.size()));
            int n = 0;
            for (Address a : sites) {
                if (n++ >= SITE_LIMIT) { println("   ..."); break; }
                Function f = getFunctionContaining(a);
                String fn = f == null ? "?" : f.getName();
                String pro = findPrologue(a, ib);
                println(String.format("   site 0x%x (rva 0x%x) fn=%s prologue=%s",
                    a.getOffset(), a.getOffset() - ib, fn, pro));
            }
        }
        println("== done ==");
    }

    private String safeRep(Instruction ins, int idx) {
        try { return ins.getDefaultOperandRepresentation(idx); }
        catch (Exception e) { return null; }
    }

    // Nearest preceding MSVC prologue 55 8B EC within 8 KB.
    private String findPrologue(Address site, long ib) {
        try {
            long start = Math.max(currentProgram.getMemory().getBlocks()[0].getStart().getOffset(),
                site.getOffset() - 8192);
            byte[] buf = new byte[(int) (site.getOffset() - start)];
            currentProgram.getMemory().getBytes(
                currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(start), buf);
            for (int i = buf.length - 3; i >= 0; i--) {
                if (buf[i] == 0x55 && buf[i + 1] == (byte) 0x8B && buf[i + 2] == (byte) 0xEC) {
                    long p = start + i;
                    return String.format("0x%x (rva 0x%x, %d bytes back)", p, p - ib,
                        (int) (site.getOffset() - p));
                }
            }
        } catch (Exception e) { /* ignore */ }
        return "?";
    }
}
