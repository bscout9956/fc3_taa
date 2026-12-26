"""Print the raw bytes at the FXAA post-state patch sites, plus a scan of the
post module for the two state bytes (offsets 0x1f/0x20 off a frame-buffer base)."""
import sys

DLL = r"Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\FC3_d3d11.dll"
data = open(DLL, "rb").read()

# .text: rva 0x1000 -> file offset 0x400, so file_offset = rva - 0xC00
def at(rva, n=8):
    off = rva - 0xC00
    return data[off:off + n]

sites = {
    0x15BC9AD: "factory enabled-byte load (0F B6 52 20)",
    0x15C1987: "CMP [EDI+0x390],0",
    0x15C198E: "SETA AL",
    0x15C1991: "CMP [0x1284a9dc],0",
    0x15C1998: "MOV [EBP-0x75],AL",
    0x15C199B: "JZ",
    0x15C19A1: "CMP [0x121878ac],0",
    0x15C19AA: "CMP [EDI+0x38C],0",
    0x15C19B1: "MOV [EBP-0x74],1",
    0x15C19B5: "JNZ",
    0x15C19B7: "MOV [EBP-0x74],0",
}
for rva, label in sorted(sites.items()):
    print(f"{rva:08x}  {at(rva, 10).hex(' ')}   {label}")

# Which patch-length window does the SETA site leave? 3 bytes: 198E..1990
print("\nproposed 3-byte patch at 0x15c198e:",
      at(0x15C198E, 3).hex(' '), "-> 31 C0 90 (xor eax,eax; nop)")
