import re
p = r"C:/Program Files (x86)/Windows Kits/10/Include/10.0.26100.0/um/d3d11.h"
src = open(p, encoding="utf-8", errors="replace").read()

def order(iface):
    return re.findall(r'DECLSPEC_XFGVIRT\(' + iface + r',\s*([A-Za-z0-9_]+)\)', src)

ctx = order("ID3D11DeviceContext")
dev = order("ID3D11Device")
print("ID3D11DeviceContext methods:", len(ctx))
print("ID3D11Device methods:", len(dev))

known_ctx = {7:"VSSetConstantBuffers",8:"PSSetShaderResources",9:"PSSetShader",10:"PSSetSamplers",
 11:"VSSetShader",13:"Draw",14:"Map",15:"Unmap",16:"PSSetConstantBuffers",17:"IASetInputLayout",
 18:"IASetVertexBuffers",24:"IASetPrimitiveTopology",33:"OMSetRenderTargets",35:"OMSetBlendState",
 36:"OMSetDepthStencilState",43:"RSSetState",44:"RSSetViewports",45:"RSSetScissorRects",
 47:"CopyResource",50:"ClearRenderTargetView",72:"VSGetConstantBuffers",73:"PSGetShaderResources",
 74:"PSGetShader",75:"PSGetSamplers",76:"VSGetShader",77:"PSGetConstantBuffers",
 83:"IAGetPrimitiveTopology",89:"OMGetRenderTargets",91:"OMGetBlendState",92:"OMGetDepthStencilState",
 94:"RSGetState",95:"RSGetViewports",96:"RSGetScissorRects"}
print("--- calibrate ID3D11DeviceContext (base offset = slot - index) ---")
offs = {}
for slot, name in sorted(known_ctx.items()):
    try:
        idx = ctx.index(name)
    except ValueError:
        print(f"  slot {slot} {name}: NOT FOUND in header order")
        continue
    print(f"  slot {slot:3d} idx {idx:3d}  {name}  -> base {slot-idx}")
    offs.setdefault(slot-idx, []).append(name)
print("base histogram:", {k: len(v) for k, v in offs.items()})

print()
print("--- the IA getters around the disputed region ---")
for i, n in enumerate(ctx):
    if 70 <= i <= 90:
        mark = ""
        if n in ("IAGetInputLayout", "IAGetVertexBuffers", "IAGetPrimitiveTopology"):
            mark = "   <<<"
        print(f"  idx {i:3d} -> slot {i+7:3d}  {n}{mark}")

print()
known_dev = {"CreateBuffer": None}
print("--- ID3D11Device: locate known-good slots (taa.rs says SRV=7 RTV=9 IL=11 VS=12 PS=15 SAMPLER=23 GET_IMM_CTX=40) ---")
for i, n in enumerate(dev):
    if i < 45:
        print(f"  idx {i:3d} -> slot {i+7:3d}  {n}")
