import struct

path = r'Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\d3d11.dll'
data = open(path, 'rb').read()
pe = struct.unpack_from('<I', data, 0x3c)[0]
sections = struct.unpack_from('<H', data, pe + 6)[0]
opt = struct.unpack_from('<H', data, pe + 20)[0]
section_table = pe + 24 + opt
section_names = {}
for i in range(sections):
    off = section_table + i * 40
    section_names[i + 1] = data[off:off + 8].rstrip(b'\0').decode(errors='replace')
so = struct.unpack_from('<I', data, pe + 12)[0]
count = struct.unpack_from('<I', data, pe + 16)[0]
strings = so + count * 18
for i in range(count):
    off = so + i * 18
    raw = data[off:off + 8]
    if raw[:2] == b'\0\0':
        string_offset = struct.unpack_from('<I', raw, 4)[0]
        name = data[strings + string_offset:strings + string_offset + 200].split(b'\0')[0].decode(errors='replace')
    else:
        name = raw.rstrip(b'\0').decode(errors='replace')
    value, section, typ, storage, aux = struct.unpack_from('<IHhBB', data, off + 8)
    section_name = section_names.get(section, str(section))
    if section_name == '.text' and 0x6d000 <= value <= 0x6e000:
        print(f'rva=0x{value + 0x1000:x} section_rva=0x{value:x} {name} aux={aux}')
