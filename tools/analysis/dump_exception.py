"""Minimal minidump reader: exception code/address + module list.

Usage: python tools/analysis/dump_exception.py <dump.dmp> [--all]

Parses the MINIDUMP header, the module list stream (4) and the exception
stream (6). Enough to answer "which module, which offset faulted, with what
exception code" without a debugger. --all prints every module.
"""
import struct
import sys

STREAM_EXCEPTION = 6
STREAM_MODULE_LIST = 4


def read_name(data: bytes, name_rva: int) -> str:
    name_len = struct.unpack_from("<I", data, name_rva)[0]
    if name_len == 0 or name_len > 1024 or name_rva + 4 + name_len > len(data):
        return "<bad name rva>"
    raw = data[name_rva + 4: name_rva + 4 + name_len]
    # The length field includes the NUL terminator.
    text = raw[: max(len(raw) - 2, 0)].decode("utf-16-le", "replace")
    return "".join(c if c.isprintable() else "?" for c in text)


def main(path: str) -> None:
    show_all = "--all" in sys.argv
    with open(path, "rb") as f:
        data = f.read()

    if data[:4] != b"MDMP":
        sys.exit("not a minidump")
    version, num_streams, dir_rva = struct.unpack_from("<III", data, 4)
    print(f"dump version=0x{version:X} streams={num_streams}")

    streams = {}
    for i in range(num_streams):
        stype, size, rva = struct.unpack_from("<III", data, dir_rva + i * 12)
        streams[stype] = (size, rva)
    print(f"stream types present: {sorted(streams)}")

    # --- exception stream ---
    # MINIDUMP_EXCEPTION_STREAM: EXCEPTION_RECORD first, ThreadId after.
    # EXCEPTION_RECORD (32-bit): code@0 flags@4 next@8 address@12 nparams@16
    # unused@20 info[15]@24 -> 84 bytes; ThreadId at +84.
    addr = None
    if STREAM_EXCEPTION in streams:
        size, rva = streams[STREAM_EXCEPTION]
        print(f"exception stream: size={size} rva=0x{rva:X}")
        code, flags, _next, addr, nparams = struct.unpack_from("<IIIII", data, rva)
        params = struct.unpack_from("<15I", data, rva + 24)
        tid = struct.unpack_from("<I", data, rva + 84)[0]
        print(f"exception: code=0x{code:08X} addr=0x{addr:08X} flags=0x{flags:X} "
              f"nparams={nparams} tid={tid}")
        if nparams and nparams <= 15:
            print(f"params: {[hex(p) for p in params[:nparams]]}")
    else:
        print("exception stream: absent")

    # --- module list ---
    # MINIDUMP_MODULE: BaseOfImage ULONG64@0, SizeOfImage@8, ModuleNameRva@12,
    # VersionInfo@16 (52), CvRecord@68, MiscRecord@76, Reserved0@84,
    # Reserved1@92 -> 100-byte records.
    if STREAM_MODULE_LIST in streams:
        _, rva = streams[STREAM_MODULE_LIST]
        nmods = struct.unpack_from("<I", data, rva)[0]
        print(f"modules: {nmods}")
        off = rva + 4
        for i in range(nmods):
            base, size, name_rva = struct.unpack_from("<QII", data, off)
            off += 100
            name = read_name(data, name_rva)
            hit = addr is not None and base <= addr < base + size
            if hit or show_all:
                extra = f"  <== FAULT (offset 0x{addr - base:X})" if hit else ""
                print(f"  [{i}] base=0x{base:08X} size=0x{size:08X} {name}{extra}")


if __name__ == "__main__":
    main(sys.argv[1])