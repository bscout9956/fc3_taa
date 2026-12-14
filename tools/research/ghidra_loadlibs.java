//@category FC3-TAA
// Which DLLs does FC3_d3d11.dll load, and which entry points does it resolve
// by name? Phase-1 of the hidden-submission investigation: if the renderer
// LoadLibrary's the system d3d11.dll by path and GetProcAddress's
// D3D11CreateDevice from it, its device/contexts bypass every hook the proxy
// installs at its own D3D11CreateDevice export.
//
//   analyzeHeadless /c/vibedev/ghidra_fc3 fc3 -process FC3_d3d11.dll -noanalysis \
//     -scriptPath /c/vibedev/fc3_taa/tools -postScript ghidra_loadlibs.java -max-cpu 6
//
// Addresses include the 0x10000000 image base; file RVA = address - 0x10000000.

import ghidra.app.decompiler.DecompileResults;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.Reference;

import ghidra.util.task.ConsoleTaskMonitor;

public class ghidra_loadlibs extends GhidraScript {
    // IAT RVAs from logs/imports_fc3_d3d11.txt
    static final long IAT_LOADLIBRARYA = 0x1be10b0;
    static final long IAT_GETPROCADDRESS = 0x1be1108;

    @Override
    public void run() throws Exception {
        long base = currentProgram.getImageBase().getOffset();
        DecompInterface dec = new DecompInterface();
        dec.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();

        for (String imp : new String[] { "LoadLibraryA", "GetProcAddress" }) {
            long iat = imp.equals("LoadLibraryA") ? IAT_LOADLIBRARYA : IAT_GETPROCADDRESS;
            Address iatAddr = toAddr(base + iat);
            println("== " + imp + " iat=" + iatAddr);
            // The import stub is the tiny function whose body JMPs through the
            // IAT entry. Identify it by opcode, not by "first reference".
            Address stub = null;
            for (Reference r : getReferencesTo(iatAddr)) {
                Address from = r.getFromAddress();
                String mn = currentProgram.getListing().getInstructionAt(from) == null
                        ? ""
                        : currentProgram.getListing().getInstructionAt(from).getMnemonicString();
                if (mn != null && mn.startsWith("JMP")) {
                    Function f = getFunctionContaining(from);
                    if (f != null) {
                        stub = f.getEntryPoint();
                        break;
                    }
                }
            }
            if (stub == null) {
                println("   no jmp-through-IAT stub found for " + imp);
                continue;
            }
            println("   stub at " + stub);
            int callers = 0;
            for (Reference r : getReferencesTo(stub)) {
                Function f = getFunctionContaining(r.getFromAddress());
                if (f == null || f.getEntryPoint().equals(stub)) {
                    continue;
                }
                if (callers >= 24) {
                    println("   ... caller cap reached");
                    break;
                }
                callers++;
                println("   caller " + f.getEntryPoint() + " (" + f.getName() + ")");
                DecompileResults dr = dec.decompileFunction(f, 60, mon);
                if (dr != null && dr.decompileCompleted()) {
                    String[] lines = dr.getDecompiledFunction().getC().split("\n");
                    int n = Math.min(lines.length, 60);
                    for (int i = 0; i < n; i++) {
                        println("     | " + lines[i]);
                    }
                }
            }
            println("   callers: " + callers);
        }

        // DLL-name-ish strings and what references them (cap raised; the first
        // pass hit the cap before finishing the .rdata scan).
        println("== dll/d3d11/dxgi strings and xrefs");
        var dataIt = currentProgram.getListing().getDefinedData(true);
        int found = 0;
        while (dataIt.hasNext() && found < 200) {
            var d = dataIt.next();
            String v = d.getValue() == null ? "" : d.getValue().toString();
            String lower = v.toLowerCase();
            if (lower.contains(".dll") || lower.contains("d3d11") || lower.contains("dxgi")) {
                found++;
                println("   str @" + d.getAddress() + " = \"" + v + "\"");
                for (Reference r : getReferencesTo(d.getAddress())) {
                    Function f = getFunctionContaining(r.getFromAddress());
                    println("      xref from " + r.getFromAddress()
                            + (f != null ? " in " + f.getEntryPoint() + " (" + f.getName() + ")" : ""));
                }
            }
        }
        println("   strings matched: " + found);
        dec.dispose();
    }
}