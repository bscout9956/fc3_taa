"""Dump the vtable slot index of every method in a MIDL-generated Vtbl struct.

The Windows SDK headers under
  C:\\Program Files (x86)\\Windows Kits\\10\\Include\\<ver>\\um\\*.h
are MIDL output: each COM interface gets a `typedef struct IXxxVtbl { BEGIN_INTERFACE
<one function pointer per line> ... }` whose member order IS the vtable order.
That is authoritative -- far better than recalling slot numbers.

Usage: python tools/input/vtslot.py <header.d>... -- <InterfaceName>...
       (interfaces default to all Vtbl structs whose name matches)

Simpler form:  python tools/input/vtslot.py d3d11.h ID3D11DeviceContext ID3D11Device
"""
import re
import sys
from pathlib import Path

# A MIDL function-pointer member looks like:
#   HRESULT ( STDMETHODCALLTYPE *QueryInterface )(
#       ID3D11DeviceContext * This, ... );
# or the single-line form. We only need the name inside `*Name)(`.
MEMBER = re.compile(r"\*\s*([A-Za-z_][A-Za-z0-9_]*)\s*\)\s*\(")
VTBL = re.compile(r"typedef\s+struct\s+(\w+Vtbl)\s*\{", re.I)


def dump(path: Path, wanted):
    text = path.read_text(encoding="utf-8", errors="replace")
    found = {}
    for m in VTBL.finditer(text):
        name = m.group(1)
        base = name[:-4]
        if wanted and base not in wanted:
            continue
        # slice from the brace to the matching close of the struct
        start = m.end()
        depth = 1
        i = start
        while i < len(text) and depth:
            if text[i] == "{":
                depth += 1
            elif text[i] == "}":
                depth -= 1
            i += 1
        body = text[start:i]
        # drop the BEGIN_INTERFACE / END_INTERFACE markers
        body = re.sub(r"(BEGIN|END)_INTERFACE", "", body)
        methods = MEMBER.findall(body)
        # de-duplicate while keeping order (macros can repeat a token)
        seen, ordered = set(), []
        for meth in methods:
            if meth not in seen:
                seen.add(meth)
                ordered.append(meth)
        found[base] = ordered

    if not found:
        print(f"{path.name}: no Vtbl struct matched {wanted}")
        return 1

    for base, methods in found.items():
        print(f"\n=== {base} ({len(methods)} slots) [{path.name}] ===")
        for idx, meth in enumerate(methods):
            print(f"  {idx:3d}  {meth}")
    return 0


def main():
    argv = sys.argv[1:]
    if "--" in argv:
        cut = argv.index("--")
        headers, wanted = argv[:cut], argv[cut + 1:]
    else:
        headers, wanted = argv[:-1], argv[-1:] if len(argv) > 1 else []
    if not headers:
        print(__doc__)
        return 2
    rc = 0
    for h in headers:
        rc |= dump(Path(h), set(wanted))
    return rc


if __name__ == "__main__":
    sys.exit(main())