"""Compare declared x86 stdcall signatures in the taamod crate against d3d11.h.

Ground truth comes from the SDK's own macro wrappers, e.g.
    #define ID3D11DeviceContext_IAGetInputLayout(This,ppInputLayout) \
        ( (This)->lpVtbl -> IAGetInputLayout(This,ppInputLayout) )
which enumerate every argument including This. On x86 stdcall the callee pops
exactly as many bytes as it pushed, so a declared arity that disagrees with the
real one leaves esp drifted and corrupts the caller's epilogue.
"""
import re
import sys

HEADER = r"C:\Program Files (x86)\Windows Kits\10\Include\10.0.26100.0\um\d3d11.h"

# method name -> (declared fn type, arg count *including* This, source location)
DECLARED = [
    ("QueryInterface", 3, "taa.rs:410 QiFn"),
    ("Release", 1, "taa.rs:411 ReleaseFn"),
    ("GetDevice", 3, "taa.rs:438 GetDeviceFn"),
    ("GetImmediateContext", 2, "taa.rs:440 GetImmediateContextFn"),
    ("VSGetConstantBuffers", 4, "taa.rs:441 VsCbFn"),
    ("PSGetConstantBuffers", 4, "taa.rs:441 PsCbFn=VsCbFn"),
    ("PSGetShaderResources", 4, "taa.rs:445 PsSrvFn"),
    ("VSSetShader", 4, "taa.rs:446 SetShaderFn"),
    ("PSSetShader", 4, "taa.rs:446 SetShaderFn"),
    ("PSSetSamplers", 4, "taa.rs:448 PsSamplersFn"),
    ("Draw", 3, "taa.rs:449 DrawFn"),
    ("Map", 6, "taa.rs:456 MapFn / lib.rs:273"),
    ("Unmap", 3, "taa.rs:459 / lib.rs:274"),
    ("IASetPrimitiveTopology", 2, "taa.rs:460 TopologyFn"),
    ("IASetInputLayout", 2, "taa.rs:467 SetIlFn"),
    ("IAGetInputLayout", 3, "taa.rs:469 GetIlFn"),
    ("IASetVertexBuffers", 6, "taa.rs:471 SetVbFn"),
    ("IAGetVertexBuffers", 6, "taa.rs:480 GetVbFn"),
    ("OMSetRenderTargets", 4, "taa.rs:483 OmRtFn / lib.rs:275"),
    ("OMSetBlendState", 4, "taa.rs:484 OmBlendFn"),
    ("OMSetDepthStencilState", 3, "taa.rs:485 OmDsFn"),
    ("RSSetState", 2, "taa.rs:486 RsStateFn"),
    ("RSSetViewports", 3, "taa.rs:487 ViewportsFn / lib.rs:277"),
    ("CopyResource", 3, "taa.rs:488 CopyResourceFn"),
    ("ClearRenderTargetView", 3, "taa.rs:489 ClearRtvFn"),
    ("VSGetShader", 4, "taa.rs:492 GetShaderFn"),
    ("PSGetShader", 4, "taa.rs:492 GetShaderFn"),
    ("RSGetState", 2, "taa.rs:495 GetRsFn"),
    ("RSGetViewports", 3, "taa.rs:496 GetViewportsFn"),
    ("RSSetScissorRects", 3, "taa.rs:497 ScissorsFn"),
    ("RSGetScissorRects", 3, "taa.rs:498 GetScissorsFn"),
    ("IAGetPrimitiveTopology", 2, "taa.rs:499 GetTopologyFn"),
    ("OMGetRenderTargets", 4, "taa.rs:501 GetOmRtFn"),
    ("OMGetBlendState", 4, "taa.rs:502 GetOmBlendFn"),
    ("OMGetDepthStencilState", 3, "taa.rs:503 GetOmDsFn"),
    ("OMSetRenderTargetsAndUnorderedAccessViews", 8, "lib.rs:276 OmSetRtUavFn"),
    ("UpdateSubresource", 7, "lib.rs:278 UpdateSubresFn"),
    ("Present", 3, "lib.rs:280 PresentFn"),
]


def arity_from_macros(text):
    """method -> set of arities seen in the SDK macro wrappers."""
    out = {}
    pat = re.compile(r"#define\s+ID3D11(?:Device|DeviceContext|Texture2D|Buffer|SamplerState|RenderTargetView|Shader|InputLayout|RasterizerState|BlendState|DepthStencilState|DeviceContext1)?_(\w+)\s*\(([^)]*)\)")
    for m in pat.finditer(text):
        name, args = m.group(1), m.group(2).strip()
        if not args:
            continue
        n = len([a for a in args.split(",") if a.strip()])
        out.setdefault(name, set()).add(n)
    return out


def main():
    with open(HEADER, encoding="utf-8", errors="replace") as f:
        text = f.read()
    arities = arity_from_macros(text)

    bad = 0
    for name, declared, where in DECLARED:
        seen = arities.get(name)
        if not seen:
            print(f"  ?? {name:38} declared={declared}  (no SDK macro found)  {where}")
            continue
        if len(seen) > 1:
            print(f"  ?? {name:38} declared={declared}  SDK arities={sorted(seen)}  {where}")
            continue
        real = seen.pop()
        if real != declared:
            print(f"  XX {name:38} declared={declared}  real={real}   MISMATCH  {where}")
            bad += 1
    print(f"\n{bad} arity mismatch(es)")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
