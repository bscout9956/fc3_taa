"""List instructions containing controller angle-field displacements."""
import struct


def run(prog):
    path = r"Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\FC3_d3d11.dll"
    data = open(path, "rb").read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    count = struct.unpack_from("<H", data, pe + 6)[0]
    section = pe + 24 + struct.unpack_from("<H", data, pe + 20)[0]
    listing = prog.getListing()
    functions = prog.getFunctionManager()
    space = prog.getAddressFactory().getDefaultAddressSpace()
    for field in (0x450, 0x454, 0x45C, 0x461, 0x462):
        print("=== field %x ===" % field)
        pattern = struct.pack("<I", field)
        for index in range(count):
            p = section + 40 * index
            virtual_size, rva, size, raw = struct.unpack_from("<IIII", data, p + 8)
            flags = struct.unpack_from("<I", data, p + 36)[0]
            if not flags & 0x20000000:
                continue
            offset = raw
            while True:
                offset = data.find(pattern, offset, raw + size)
                if offset < 0:
                    break
                address = space.getAddress(0x10000000 + rva + offset - raw)
                instruction = listing.getInstructionContaining(address)
                if instruction:
                    func = functions.getFunctionContaining(instruction.getAddress())
                    print("%s %s %s" % (instruction.getAddress(), instruction, func))
                offset += 1
