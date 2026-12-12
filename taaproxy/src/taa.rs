//! Stage 3b: the TAA resolve pass itself.
//!
//! This module owns the offscreen resources and the per-frame resolve draw. It is
//! driven from `thunk_present` in the parent module, i.e. after the game has
//! finished drawing the frame and before the swapchain hands it to DXGI.
//!
//! Everything here is gated on `FC3_TAA=1` so the shipping configuration (variable
//! unset) keeps the currently-working pass-through behaviour untouched.
//!
//! Design notes that are easy to get wrong:
//!
//! * The resolve cannot sample the back buffer and render into it in the same
//!   draw — that is a simultaneous SRV/RTV hazard on one resource. So the pass
//!   renders into one of two offscreen textures and copies the result into the
//!   back buffer; the two textures ping-pong, each frame one is the render
//!   target and the other is the history source.
//! * Pipeline state is saved and restored around the draw. Leaving our shaders,
//!   render targets or rasteriser bound would corrupt the next frame, and the
//!   goal explicitly forbids broken rendering.
//! * The shader bytecode is embedded at compile time (see the `include_bytes`!
//!   below), so the game never loads `d3dcompiler_47.dll` at runtime.

use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::{cl};

// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
type HRESULT = i32;

// ---------------------------------------------------------------------------
// Vtable slots. Every number below was read out of the local Windows SDK
// (10.0.26100.0) with tools/vtslot.py, which parses the MIDL-generated
// `typedef struct IXxxVtbl` blocks — the member order there IS the vtable order.
// ---------------------------------------------------------------------------

// ID3D11Device (43 slots)
const DEV_CREATE_BUFFER: usize = 3;
pub(crate) const DEV_CREATE_TEXTURE2D: usize = 5;
pub(crate) const DEV_CREATE_SRV: usize = 7;
pub(crate) const DEV_CREATE_RTV: usize = 9;

const DEV_CREATE_INPUT_LAYOUT: usize = 11;
const DEV_CREATE_VS: usize = 12;
const DEV_CREATE_PS: usize = 15;
const DEV_CREATE_RS: usize = 22;
const DEV_CREATE_SAMPLER: usize = 23;
pub(crate) const DEV_GET_IMMEDIATE_CONTEXT: usize = 40;

// ID3D11DeviceContext (115 slots)
const CTX_VS_CB: usize = 7;
const CTX_PS_SRV: usize = 8;
const CTX_PS_SHADER: usize = 9;
const CTX_PS_SAMPLERS: usize = 10;
const CTX_VS_SHADER: usize = 11;
const CTX_DRAW: usize = 13;
const CTX_MAP: usize = 14;
const CTX_UNMAP: usize = 15;
const CTX_PS_CB: usize = 16;
const CTX_IA_SET_IL: usize = 17;
const CTX_IA_SET_VB: usize = 18;
const CTX_TOPOLOGY: usize = 24;
pub(crate) const CTX_OM_RT: usize = 33;
const CTX_OM_BLEND: usize = 35;
const CTX_OM_DS: usize = 36;
const CTX_RS_STATE: usize = 43;
const CTX_RS_VIEWPORTS: usize = 44;
const CTX_RS_SCISSORS: usize = 45;
pub(crate) const CTX_COPY_RESOURCE: usize = 47;
const CTX_CLEAR_RT: usize = 50;
const CTX_VS_GET_CB: usize = 72;
const CTX_PS_GET_SRV: usize = 73;
const CTX_PS_GET_SHADER: usize = 74;
const CTX_PS_GET_SAMPLERS: usize = 75;
const CTX_VS_GET_SHADER: usize = 76;
const CTX_PS_GET_CB: usize = 77;
const CTX_IA_GET_IL: usize = 78;
const CTX_IA_GET_VB: usize = 79;
const CTX_IA_GET_TOPOLOGY: usize = 83;
pub(crate) const CTX_OM_GET_RT: usize = 89;
const CTX_OM_GET_BLEND: usize = 91;
const CTX_OM_GET_DS: usize = 92;
const CTX_RS_GET_STATE: usize = 94;
const CTX_RS_GET_VIEWPORTS: usize = 95;
const CTX_RS_GET_SCISSORS: usize = 96;

// Geometry / hull / domain shader stages. The resolve binds only VS and PS, so a
// stage the game left bound would still run alongside ours and corrupt the
// output. Save them, unbind them for the resolve, restore them after.
//
// Slots derived from ID3D11DeviceContextVtbl in the Windows SDK d3d11.h.
// ID3D11DeviceContext is a standalone hierarchy (IUnknown + ID3D11DeviceChild +
// its own methods, no ID3D10Device in the vtable), so slot = 7 + position.
// Verified: every one of the 30+ anchors already in use above lands on the
// method name the header gives for that index.
const CTX_GS_SHADER: usize = 23;
const CTX_HS_SHADER: usize = 60;
const CTX_DS_SHADER: usize = 64;
const CTX_GS_GET_SHADER: usize = 82;
const CTX_HS_GET_SHADER: usize = 98;
const CTX_DS_GET_SHADER: usize = 102;

/// D3D11 allows eight simultaneous render targets, sixteen viewports and sixteen
/// scissors. Saving fewer than the full count and restoring that smaller count
/// silently clears the game's remaining bindings.
const RT_SLOTS: u32 = 8;
const RS_SLOTS: u32 = 16;

/// Constant-buffer slots per shader stage in D3D11. Asking a setter or getter
/// for more than this runs off the end of the driver's per-stage array.
const CB_SLOTS: u32 = 14;

// IDXGISwapChain (18 slots)
pub(crate) const SC_GET_DEVICE: usize = 7;
pub(crate) const SC_GET_BUFFER: usize = 9;

// ID3D11Texture2D (11 slots)
pub(crate) const TEX_GET_DESC: usize = 10;

// ID3D11View (8 slots). ID3D11DepthStencilView inherits it, and GetResource is
// how a clear target is traced back to the texture it belongs to.
const DSV_GET_RESOURCE: usize = 7;

pub(crate) const OBJ_RELEASE: usize = 2;

// ---------------------------------------------------------------------------
// DXGI_FORMAT / D3D11 constants. Every value below was read out of the local
// Windows SDK (10.0.26100.0), not from memory: formats from shared/dxgiformat.h,
// D3D11_BIND_FLAG / D3D11_RTV_DIMENSION / D3D11_USAGE from um/d3d11.h, and
// D3D_SRV_DIMENSION / D3D_PRIMITIVE_TOPOLOGY from um/d3dcommon.h.
//
// Two traps worth remembering here, both of which cost a debugging cycle:
//   * D3D11_BIND_* is NOT DXGI_USAGE_*. DXGI_USAGE_RENDER_TARGET_OUTPUT is 2,
//     but D3D11_BIND_RENDER_TARGET is 0x20. Swapping them yields a texture that
//     CreateRenderTargetView rejects with E_INVALIDARG.
//   * D3D11_RTV_DIMENSION and D3D_SRV_DIMENSION are separate enums with
//     different numbers. TEXTURE2D is 4 in the RTV enum and 4 in the SRV enum,
//     but 1DARRAY is 3 in the SRV enum, so "3" silently means the wrong thing.
// ---------------------------------------------------------------------------

const FMT_UNKNOWN: u32 = 0;
const FMT_R8G8B8A8_UNORM: u32 = 28;
const FMT_D32_FLOAT: u32 = 40;
const FMT_R32_FLOAT: u32 = 41;
const FMT_R32_UINT: u32 = 42;
const FMT_D24_UNORM_S8_UINT: u32 = 45;
// The SRV-compatible view format for a typeless D24S8 resource. D24_UNORM_S8_UINT
// itself is *not* a shader-resource format, so probing it never works; this is the
// one that does when the game created the buffer typeless.
const FMT_R24_UNORM_X8_TYPELESS: u32 = 46;
/// The typeless shape the game's depth-stencil textures are actually created in.
const FMT_R24G8_TYPELESS: u32 = 44;
// shared/dxgiformat.h:29 — 16, not 10 (10 is R16G16B16A16_FLOAT).
const FMT_R32G32_FLOAT: u32 = 16;

// um/d3d11.h:1226 enum D3D11_BIND_FLAG
const BIND_SHADER_RESOURCE: u32 = 0x8;
pub(crate) const BIND_RENDER_TARGET: u32 = 0x20;
pub(crate) const BIND_DEPTH_STENCIL: u32 = 0x40;
const BIND_CONSTANT_BUFFER: u32 = 0x4;
const BIND_VERTEX_BUFFER: u32 = 0x1;

// um/d3d11.h:1217 enum D3D11_USAGE
const USAGE_DEFAULT: u32 = 0;
const USAGE_DYNAMIC: u32 = 2;
const USAGE_STAGING: u32 = 3;

// um/d3d11.h:1193 and um/d3dcommon.h:315 — separate enums, both put 2D at 4.
const RTV_DIM_TEXTURE2D: u32 = 4;
pub(crate) const SRV_DIM_TEXTURE2D: u32 = 4;

// um/d3dcommon.h:132
const TOPOLOGY_TRIANGLELIST: u32 = 4;
const CULL_NONE: u32 = 1;
const FILL_SOLID: u32 = 3;
// D3D11_FILTER is a bitfield combining a minification, magnification and mip filter, not
// a simple NONE/POINT/LINEAR/ANISOTROPIC enumeration. The driver rejects any value with
// bits outside 0xFFFFFE2A set, so the shorthand-looking 2 comes back E_INVALIDARG.
// Decoded bits: mip=0x01, magnification=0x04, minification=0x10.
//
// Measured against this device rather than assumed: 0x00 and 0x01 are accepted, 0x02 and
// 0x03 are rejected, 0x15 is accepted.
const FILTER_MIN_MAG_MIP_POINT: u32 = 0x00;
const FILTER_MIN_MAG_MIP_LINEAR: u32 = 0x15;
const ADDRESS_CLAMP: u32 = 3;
// um/d3d11.idl:556 D3D11_USAGE: DEFAULT=0, IMMUTABLE=1, DYNAMIC=2, STAGING=3
// um/d3d11.idl:574 D3D11_CPU_ACCESS_FLAG: WRITE=0x10000, READ=0x20000
const CPU_ACCESS_WRITE: u32 = 0x0001_0000;
const CPU_ACCESS_READ: u32 = 0x0002_0000;
// D3D11_MAP: READ=1, WRITE=2, READ_WRITE=3, WRITE_DISCARD=4, WRITE_NO_OVERWRITE=5
const MAP_READ: u32 = 1;
const MAP_READ_WRITE: u32 = 3;
const MAP_WRITE_DISCARD: u32 = 4;

/// um/d3d11.h:2228 struct `D3D11_MAPPED_SUBRESOURCE`. This is what Map's last
/// parameter actually points at, and Map writes all of it unconditionally —
/// passing a bare `void**` to a 4-byte local overflows the struct into the
/// neighbouring stack slots, and it also throws `RowPitch` away, which a texture
/// readback needs because pitch is implementation-defined.
#[repr(C)]
struct MappedSubresource {
    data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

// The callee (real d3d11 Map) writes the whole struct unconditionally, so the
// layout must match um/d3d11.h exactly or every call site over- or
// under-writes its argument. The literal asserts pin the 32-bit layout (the
// only one the proxy ships); other pointer widths keep the same field order
// with a pointer-sized pData.
const _: () = {
    if cfg!(target_pointer_width = "32") {
        assert!(std::mem::size_of::<MappedSubresource>() == 12);
        assert!(std::mem::align_of::<MappedSubresource>() == 4);
        assert!(std::mem::offset_of!(MappedSubresource, data) == 0);
        assert!(std::mem::offset_of!(MappedSubresource, row_pitch) == 4);
        assert!(std::mem::offset_of!(MappedSubresource, depth_pitch) == 8);
    } else {
        let p = std::mem::size_of::<*mut c_void>();
        assert!(std::mem::size_of::<MappedSubresource>() == p + 8);
        assert!(std::mem::offset_of!(MappedSubresource, row_pitch) == p);
        assert!(std::mem::offset_of!(MappedSubresource, depth_pitch) == p + 4);
    }
};

pub(crate) const IID_ID3D11_RESOURCE: Guid = Guid {
    data1: 0xdc8e_63f3,
    data2: 0xd12b,
    data3: 0x4952,
    data4: [0xb4, 0x7b, 0x5e, 0x45, 0x02, 0x6a, 0x86, 0x2d],
};

// um/d3d11.h:15204 DEFINE_GUID(IID_ID3D11Device, ...)
pub(crate) const IID_ID3D11_DEVICE: Guid = Guid {
    data1: 0xdb6f_6ddb,
    data2: 0xac77,
    data3: 0x4e88,
    data4: [0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40],
};

pub(crate) const IID_ID3D11_TEXTURE2D: Guid = Guid {
    data1: 0x6f15_aaf2,
    data2: 0xd208,
    data3: 0x4e89,
    data4: [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c],
};

// ---------------------------------------------------------------------------
// Shader bytecode, compiled at build time by taaproxy/build.rs (tools/shaderc,
// D3DCompile from d3dcompiler_47.dll) from tools/*.hlsl into OUT_DIR/shaders/.
// DXBC is architecture-neutral, so these x64-compiled blobs load fine into the
// 32-bit game's device.
// ---------------------------------------------------------------------------

static VS_DEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_vs_depth.cso"));
static PS_DEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_ps_depth.cso"));
static VS_NODEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_vs_nodepth.cso"));
static PS_NODEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_ps_nodepth.cso"));

// Diagnostic shaders for the black-frame isolation tests. They ignore the
// DEPTH_REJECTION permutation, so only the nodepth blobs are embedded; both
// variants are byte-identical for these sources.
static DIAG_CONST_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/diagconst_vs_nodepth.cso"));
static DIAG_CONST_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/diagconst_ps_nodepth.cso"));
static DIAG_PASS_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/diagpass_vs_nodepth.cso"));
static DIAG_PASS_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/diagpass_ps_nodepth.cso"));
// Same fullscreen triangle as diagconst, but the corners come from a POS vertex
// attribute instead of SV_VertexID, so the vertex fetch is exercised through a
// real vertex buffer and a matching input layout.
static DIAG_VB_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/diagvb_vs_nodepth.cso"));
static DIAG_VB_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/diagvb_ps_nodepth.cso"));

// ---------------------------------------------------------------------------
// POD structs. Layouts were checked against the SDK headers; every one is
// padded out to at least the real size so we never under-allocate a struct the
// runtime reads through a pointer.
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Guid {
    pub(crate) data1: u32,
    pub(crate) data2: u16,
    pub(crate) data3: u16,
    pub(crate) data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Tex2DDesc {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) mip_levels: u32,
    pub(crate) array_size: u32,
    pub(crate) format: u32,
    pub(crate) sample_count: u32,
    pub(crate) sample_quality: u32,
    pub(crate) usage: u32,
    pub(crate) bind_flags: u32,
    pub(crate) cpu_access_flags: u32,
    pub(crate) misc_flags: u32,
}

// Byte-for-byte layout guards for the descriptors we hand straight to the D3D11
// device over a raw vtable. These structs are field-by-field mirrors of the SDK
// types, and a reordered field compiles perfectly while feeding the runtime
// garbage — which is how SamplerDesc ended up passing MaxAnisotropy = 0.
//
// Both size *and* per-field offsets are checked, because size alone is not
// enough: the mis-ordered SamplerDesc was also 52 bytes, so a size assert would
// have waved it through. Offsets come from the field lists in um/d3d11.h
// (Texture2DDesc:2812, SamplerDesc:6034) counted by hand, not from a guess.
const _: () = assert!(std::mem::size_of::<Tex2DDesc>() == 44);
const _: () = assert!(std::mem::offset_of!(Tex2DDesc, misc_flags) == 40);
const _: () = assert!(std::mem::size_of::<SamplerDesc>() == 52);
const _: () = assert!(std::mem::offset_of!(SamplerDesc, mip_lod_bias) == 16);
const _: () = assert!(std::mem::offset_of!(SamplerDesc, max_anisotropy) == 20);
const _: () = assert!(std::mem::offset_of!(SamplerDesc, comparison_func) == 24);
const _: () = assert!(std::mem::offset_of!(SamplerDesc, border_color) == 28);
const _: () = assert!(std::mem::offset_of!(SamplerDesc, min_lod) == 44);
const _: () = assert!(std::mem::offset_of!(SamplerDesc, max_lod) == 48);
const _: () = assert!(std::mem::size_of::<RasterizerDesc>() == 44);
const _: () = assert!(std::mem::offset_of!(RasterizerDesc, consistent_rasterizer) == 40);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
    structure_byte_stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct RtvDesc {
    format: u32,
    view_dimension: u32,
    mip_slice: u32,
    first_array_slice: u32,
    array_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct SrvDesc {
    pub(crate) format: u32,
    pub(crate) view_dimension: u32,
    pub(crate) most_detailed_mip: u32,
    pub(crate) mip_levels: u32,
    pub(crate) resource_min_lod_clamp: u32,
    pub(crate) tail: [u32; 4],
}

/// Field order is `D3D11_SAMPLER_DESC`'s, verbatim (um/d3d11.h:6034): Filter,
/// AddressU/V/W, `MipLODBias`, `MaxAnisotropy`, `ComparisonFunc`, `BorderColor`[4],
/// `MinLOD`, `MaxLOD`. An earlier version here had BorderColor/MinLOD/MaxLOD before
/// `MipLODBias`, which fed `MaxAnisotropy` a zero — outside the legal 1..16 range.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SamplerDesc {
    filter: u32,
    address_u: u32,
    address_v: u32,
    address_w: u32,
    mip_lod_bias: f32,
    max_anisotropy: u32,
    comparison_func: u32,
    border_color: [f32; 4],
    min_lod: f32,
    max_lod: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RasterizerDesc {
    fill_mode: u32,
    cull_mode: u32,
    front_counter_clockwise: i32,
    depth_bias: f32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_clip_enable: i32,
    multisample_enable: i32,
    antialiased_line_enable: i32,
    forced_sample_count: u32,
    consistent_rasterizer: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Viewport {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

/// `DXGI_SCISSOR_RECT`
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ScissorRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// um/d3d11.h struct `D3D11_INPUT_ELEMENT_DESC`. `SemanticName` is an LPCSTR, i.e.
/// a pointer to a NUL-terminated string that D3D11 reads at `CreateInputLayout`
/// time, so the statics it points at must outlive the call — they do, being
/// `&'static [u8]`.
#[repr(C)]
struct InputElementDesc {
    semantic_name: *const i8,
    semantic_index: u32,
    format: u32,
    input_slot: u32,
    aligned_byte_offset: u32,
    input_slot_class: u32,
    instance_data_step_rate: u32,
}

/// Matches the `TaaParams` cbuffer in `taa_resolve.hlsl`, 192 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct TaaParams {
    /// World space <- view space, current frame. Not inv(VP): cond(VP) is 4.4e7 on this
    /// camera, so the composed float32 inverse is lossy. See `camera::inv_view`.
    inv_view_cur: [[f32; 4]; 4],
    view_proj_prev: [[f32; 4]; 4],
    /// m00, m11, m22, m23 of the current projection, so the shader can recover `w`
    /// from the depth buffer instead of assuming it.
    proj_cur: [f32; 4],
    jitter_cur: [f32; 4],
    jitter_prev: [f32; 4],
    resolve: [f32; 4],
    inv_res: [f32; 4],
    /// World -> clip of the history frames k-1, k-2, k-3, transposed on upload like
    /// `view_proj_prev`. Only the cyclic accumulation (gCyclic.x) reads these.
    view_proj_m2: [[[f32; 4]; 4]; 3],
    /// x = 1 enables the cyclic accumulation; 0 keeps the EMA.
    cyclic: [f32; 4],
}

impl TaaParams {
    #[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
    fn new(w: u32, h: u32) -> TaaParams {
        TaaParams {
            // Identity until stage 2b feeds the game's real matrices. The shader
            // only uses these when gResolve.w > 0.5, which stays 0 until then,
            // so an identity here is inert rather than wrong.
            inv_view_cur: identity(),
            view_proj_prev: identity(),
            proj_cur: [1.0, 1.0, -1.0, 0.0],
            jitter_cur: [0.0; 4],
            jitter_prev: [0.0; 4],
            // x = history weight, y = depth-rejection threshold,
            // w = enable the depth reprojection path.
            resolve: [0.0, 0.2, 0.0, 0.0],
            inv_res: [1.0 / w as f32, 1.0 / h as f32, 0.0, 0.0],
            view_proj_m2: [identity(), identity(), identity()],
            cyclic: [0.0; 4],
        }
    }
}

fn identity() -> [[f32; 4]; 4] {
    let mut m = [[0.0f32; 4]; 4];
    for (i, row) in m.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    m
}

/// HLSL's `mul(M, v)` is a **row-vector** times matrix: `result[j] = sum_i v[i]*M[i][j]`.
/// For that to act as the column-vector product `M_math * v`, a cbuffer `float4x4` must
/// hold the *transpose* of the math matrix. Both camera matrices are transposed on the
/// way into the constant buffer for exactly this reason.
fn transpose_for_hlsl(m: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = m[j][i];
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Function-pointer types.
// ---------------------------------------------------------------------------

type QiFn = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type CreateBufferFn = unsafe extern "system" fn(
    *mut c_void, *const BufferDesc, *const c_void, *mut *mut c_void,
) -> HRESULT;
pub(crate) type CreateTexture2DFn = unsafe extern "system" fn(
    *mut c_void, *const Tex2DDesc, *const c_void, *mut *mut c_void,
) -> HRESULT;
pub(crate) type CreateSrvFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *const SrvDesc, *mut *mut c_void,
) -> HRESULT;
pub(crate) type CreateRtvFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *const RtvDesc, *mut *mut c_void,
) -> HRESULT;
type CreateShaderFn = unsafe extern "system" fn(
    *mut c_void, *const u8, usize, *const *mut c_void, *mut *mut c_void,
) -> HRESULT;
type CreateRsFn = unsafe extern "system" fn(
    *mut c_void, *const RasterizerDesc, *mut *mut c_void,
) -> HRESULT;
type CreateSamplerFn = unsafe extern "system" fn(
    *mut c_void, *const SamplerDesc, *mut *mut c_void,
) -> HRESULT;
pub(crate) type GetBufferFn = unsafe extern "system" fn(
    *mut c_void, u32, *const Guid, *mut *mut c_void,
) -> HRESULT;
pub(crate) type TexGetDescFn = unsafe extern "system" fn(*mut c_void, *mut Tex2DDesc);
// IDXGISwapChain::GetDevice — same shape as QueryInterface.
pub(crate) type GetDeviceFn = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
// ID3D11Device::GetImmediateContext(This, ID3D11DeviceContext**)
pub(crate) type GetImmediateContextFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
type VsCbFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
type PsCbFn = VsCbFn;
// PSSetShaderResources / PSGetShaderResources: (This, StartSlot, NumViews,
// ppViews) — four parameters, no trailing class-instance count.
type PsSrvFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
type SetShaderFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32);
type PsSrvSetFn = PsSrvFn;
type PsSamplersFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
type DrawFn = unsafe extern "system" fn(*mut c_void, u32, u32);
/// The resolve is one oversized fullscreen triangle: (-1,-1) (3,-1) (-1,3).
const RESOLVE_VERT_COUNT: u32 = 3;
// ID3D11DeviceContext::Map(This, pResource, Subresource, MapType, MapFlags,
// pMappedResource) — six parameters. Stdcall means the callee pops the stack,
// so an extra argument here desynchronises esp the moment Map returns.
// The last argument is a D3D11_MAPPED_SUBRESOURCE*, typed here as void* so the
// same alias serves both the write path (which only wants pData) and the
// readback path (which needs RowPitch).
type MapFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, u32, u32, u32, *mut c_void,
) -> HRESULT;
type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
type TopologyFn = unsafe extern "system" fn(*mut c_void, u32);
// ID3D11Device::CreateInputLayout(This, pInputElementDescs, NumElements,
// pShaderBytecodeWithInputSignature, BytecodeLength, ppInputLayout)
type CreateIlFn = unsafe extern "system" fn(
    *mut c_void, *const InputElementDesc, u32, *const u8, usize, *mut *mut c_void,
) -> HRESULT;
// IASetInputLayout(This, pInputLayout)
type SetIlFn = unsafe extern "system" fn(*mut c_void, *mut c_void);
// IAGetInputLayout(This, ppInputLayout) — two parameters, no third. Declaring a
// third made the caller push 12 bytes while the stdcall callee's `ret 8` popped
// only 8, drifting esp by 4 for the rest of save_state.
type GetIlFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
// IASetVertexBuffers(This, StartSlot, NumBuffers, ppVertexBuffers, pStrides, pOffsets)
type SetVbFn = unsafe extern "system" fn(
    *mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32,
);
// IAGetVertexBuffers(This, StartSlot, NumBuffers, ppVertexBuffers, pStrides,
// pOffsets). um/d3d11.h:9319 — NumBuffers is a UINT passed *by value*, unlike
// RSSetViewports' in/out count. Declaring it as `*mut u32` made the callee read
// the low 32 bits of the caller's stack address as the count, so it wrote
// NumBuffers entries into three single-element arrays and ran off into unmapped
// memory. That is a segfault inside the resolve, not a bad readback.
type GetVbFn = unsafe extern "system" fn(
    *mut c_void, u32, u32, *mut *mut c_void, *mut u32, *mut u32,
);
pub(crate) type OmRtFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
type OmBlendFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32, u32);
type OmDsFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
type RsStateFn = unsafe extern "system" fn(*mut c_void, *mut c_void);
type ViewportsFn = unsafe extern "system" fn(*mut c_void, u32, *const Viewport);
// CopyResource and ClearRenderTargetView both return void. Declaring either as HRESULT reads
// whatever the callee happened to leave in EAX and logs it as a failure code: session 44 did
// exactly that and printed pointer-shaped "hr" values on every CopyResource, which looked like
// a wall of errors and meant nothing.
//
// Not every context method here is void — Map returns HRESULT and Unmap does not — so check the
// header per method rather than generalising. d3d11.h: CopyResource 6398 (void),
// ClearRenderTargetView 6415 (void), Map 6236 (HRESULT), Unmap 6243 (void).
pub(crate) type CopyResourceFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);
type ClearRtvFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32);
// VSGetShader / PSGetShader take (This, ppShader, ppClassInstances,
// pNumClassInstances) — four, not three.
type GetShaderFn = unsafe extern "system" fn(
    *mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32,
);
type GetRsFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
type GetViewportsFn = unsafe extern "system" fn(*mut c_void, *mut u32, *mut Viewport);
type ScissorsFn = unsafe extern "system" fn(*mut c_void, u32, *const ScissorRect);
type GetScissorsFn = unsafe extern "system" fn(*mut c_void, *mut u32, *mut ScissorRect);
type GetTopologyFn = unsafe extern "system" fn(*mut c_void, *mut u32);

pub(crate) type GetOmRtFn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void);
type GetOmBlendFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut f32, *mut u32);
type GetOmDsFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut u32);

// ---------------------------------------------------------------------------
// State. Present is only ever called from the game's render thread, so the
// atomics are there for the compiler's sake, not for real contention.
// ---------------------------------------------------------------------------

static INIT_TRIED: AtomicU32 = AtomicU32::new(0);
static READY: AtomicU32 = AtomicU32::new(0);

static VS_DEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_DEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static VS_NODEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_NODEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
// Diagnostic shaders: a solid-color draw and a pure texture passthrough.
static DIAG_CONST_VS_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DIAG_CONST_PS_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DIAG_PASS_VS_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DIAG_PASS_PS_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DIAG_VB_VS_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DIAG_VB_PS_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
// Vertex buffer + input layout for the DIAG=vb isolation mode. Created once,
// alongside the diagnostic shaders.
static DIAG_VB_BUF: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DIAG_VB_IL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SAMPLER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Linear, for history only. The jitter pattern is a 2x2 grid at +-0.25 px, so
/// consecutive samples sit half a pixel apart; point-sampling history at those offsets
/// rounds each one to a single texel and throws away exactly the sub-pixel information
/// the jitter exists to collect. Current frame and depth stay point-sampled.
static SAMPLER_LINEAR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RS_CULL_NONE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

// Two history buffers that ping-pong: HIST_TEX[i] is the render target on even
// frames and the history source on odd ones (and vice versa).
static HIST_TEX: [AtomicPtr<c_void>; 2] = [
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
];
static HIST_SRV: [AtomicPtr<c_void>; 2] = [
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
];
static HIST_RTV: [AtomicPtr<c_void>; 2] = [
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
];
static HIST_W: AtomicU32 = AtomicU32::new(0);
static HIST_H: AtomicU32 = AtomicU32::new(0);
static HIST_FMT: AtomicU32 = AtomicU32::new(0);
static HIST_INDEX: AtomicU32 = AtomicU32::new(0);
/// Whether the history texture holds a real resolve. False after every clear or
/// (re)creation, which is what holds the next frame at weight 0 instead of blending
/// the cleared black. See the `HIST_VALID` use in `upload_params`.
static HIST_VALID: AtomicBool = AtomicBool::new(false);
/// Set when history needs clearing; performed after `save_state` so the clear's own
/// render-target binding is repaired by the ordinary restore.
static HIST_CLEAR_PENDING: AtomicBool = AtomicBool::new(false);
/// Whether the last Present found no new camera publication. Reported in the cam line,
/// which previously could not distinguish a live camera from a re-labelled stale one.
static CAM_STALE: AtomicBool = AtomicBool::new(false);
/// One-shot guard for the [ident] resource-identity line in the resolve.
static IDENT_LOGGED: AtomicBool = AtomicBool::new(false);


// --- History role separation (FC3_TAA_HISTCOPY) -----------------------------
// The ping-pong textures are each bound as a render target on one frame and read back
// as an SRV on the next. Every other link in the chain is verified working and the
// history sample still returns the current frame, so that RT-write -> SRV-read handoff
// across frames is the mechanism left standing. This gate gives the two roles to
// different objects instead: the resolve keeps drawing into HIST_TEX (never sampled),
// and a dedicated SRV-only texture carries history, bridged by an explicit
// CopyResource after the draw. Nothing is ever written and sampled as two views.
// Default off: unset leaves the previous behaviour as the reference.
static HIST_COPY_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static HIST_COPY_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static HIST_COPY_W: AtomicU32 = AtomicU32::new(0);
static HIST_COPY_H: AtomicU32 = AtomicU32::new(0);
static HIST_COPY_FMT: AtomicU32 = AtomicU32::new(0);
/// One-shot guard for the history-copy creation line.
static HIST_COPY_LOGGED: AtomicBool = AtomicBool::new(false);

fn histcopy_enabled() -> bool {
    crate::cfg::histcopy()
}

// Source cache: a texture WE own that mirrors the swapchain's current back
// buffer, plus the SRV we made of it. The back buffer cannot be sampled
// directly (see ensure_source), so each frame it is copied here first.
static SRC_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SRC_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SRC_W: AtomicU32 = AtomicU32::new(0);
static SRC_H: AtomicU32 = AtomicU32::new(0);
static SRC_FMT: AtomicU32 = AtomicU32::new(0);

// --- Motion-correct cyclic accumulation (gCyclic) -----------------------------
// A mod-3 ring of raw-frame colour textures. The current frame is gCurTex (identity
// reprojection), so the ring only has to carry frames k-1, k-2, k-3; each present copies
// the raw mirror (SRC_TEX) into RING_TEX[FRAME_N % 3] AFTER the resolve, so at the resolve
// for frame k the three slots hold k-1, k-2, k-3 and the binding order is
// RING_TEX[(FRAME_N - 1 - j) % 3] for slot j. VP_HIST carries the matching view-projections
// (index 0 = k-1, pushed from vp_prev each present). Both are invalidated on resize.
static RING_TEX: [AtomicPtr<c_void>; 3] = [
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
];
static RING_SRV: [AtomicPtr<c_void>; 3] = [
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
    AtomicPtr::new(std::ptr::null_mut()),
];
static RING_W: AtomicU32 = AtomicU32::new(0);
static RING_H: AtomicU32 = AtomicU32::new(0);
static RING_FMT: AtomicU32 = AtomicU32::new(0);
/// Frame counter for the ring; incremented once per present after the resolve copy.
static FRAME_N: AtomicU32 = AtomicU32::new(0);
/// View-projections of frames k-1, k-2, k-3 (transposed, ready to upload), newest first.
/// `OnceLock`<Mutex<..>> matches the `DEPTH_SEEN/ALL_TEX` pattern in this file; rustc 1.96
/// rejects a `LazyLock` static initializer for this nested-array type.
static VP_HIST: OnceLock<Mutex<[[[f32; 4]; 4]; 3]>> = OnceLock::new();

// Readback only: a USAGE_STAGING texture we copy a resource into so we can look
// at its bytes. Created on demand and sized to whatever is read back, because
// CopyResource requires identical format and size on both sides.
static STAGING_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static STAGING_W: AtomicU32 = AtomicU32::new(0);
static STAGING_H: AtomicU32 = AtomicU32::new(0);
static STAGING_FMT: AtomicU32 = AtomicU32::new(0);

// Depth: the game's depth-stencil texture, if we ever see one that can be read
// back as an SRV. DEPTH_MODE: 0 = not decided yet, 1 = no usable depth, 2 = usable.
// DEPTH_TEX holds a reference WE own (taken with QueryInterface), so the pointer
// stays valid even if the game releases its own reference on a resize.
static DEPTH_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DEPTH_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DEPTH_MODE: AtomicU32 = AtomicU32::new(0);
// Dimensions of the texture DEPTH_TEX currently points at. Depth *availability*
// (DEPTH_MODE) and depth *resource validity* are separate questions: a resize or a
// recreated buffer invalidates the resource without changing whether the idea is
// possible at all, so the candidate must be checked against the back buffer rather
// than trusted once.
static DEPTH_W: AtomicU32 = AtomicU32::new(0);
static DEPTH_H: AtomicU32 = AtomicU32::new(0);
// The depth candidate's format, for the raw-byte probe: CopyResource requires an
// identical format, so the staging copy has to be made with whatever the game used.
static DEPTH_FMT: AtomicU32 = AtomicU32::new(0);
// Back-buffer size, refreshed every present. Depth candidate selection needs it:
// FC3 creates a 640x360 helper depth buffer *after* the real 1280x720 one, so a
// "newest candidate wins" policy latches the wrong texture and throws away a probe
// that already succeeded.
static BACK_W: AtomicU32 = AtomicU32::new(0);
static BACK_H: AtomicU32 = AtomicU32::new(0);
// Texture pointers already logged, bounded so a game that recreates depth buffers
// every resize cannot grow this forever.
static DEPTH_SEEN: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
const DEPTH_SEEN_CAP: usize = 64;
// Every depth-bound texture the game creates, with the descriptor it was created
// with: (pointer, format, width, height).
//
// This exists because "newest 1280x720 candidate wins" is a guess, not a measurement.
// One in-world run created nine 1280x720 single-sample D24S8 textures and the held one
// read 0xFFFFFF from both the SRV and the raw bytes, so the world's depth is either a
// different candidate or nowhere in this list. The raw probe reports every candidate
// rather than the one we happened to keep, which turns that guess into a measurement.
// The second field is a reference WE hold, taken with QueryInterface. It has to be
// there: the raw pointer from CreateTexture2D is borrowed, and the game frees these
// textures. CopyResource from a freed resource is an access violation, and it took the
// game down mid-probe — the log simply stops at "[rb] staging texture ... fmt=44".
type DepthCand = (usize, SyncPtr, u32, u32, u32);
static DEPTH_ALL: OnceLock<Mutex<Vec<DepthCand>>> = OnceLock::new();
const DEPTH_ALL_CAP: usize = 32;

/// Every texture the device creates, whatever its bind flags: (pointer, owned ref,
/// width, height, format, sample count, bind flags). The depth-stencil filter is a
/// guess about where the scene depth lives, and every buffer it caught turned out
/// constant; a sweep of everything the device handed us asks the question without
/// the guess. Owned references are the price of reading them safely much later —
/// the engine may release a texture between creation and the sweep.
type AnyTex = (usize, SyncPtr, u32, u32, u32, u32, u32);
static ALL_TEX: OnceLock<Mutex<Vec<AnyTex>>> = OnceLock::new();
const ALL_TEX_CAP: usize = 96;
static ALL_TEX_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Called from the `ID3D11Device::CreateTexture2D` thunk for every texture, not only
/// the depth-stencil ones.
///
/// # Safety
/// `tex` must be a valid, live `ID3D11Texture2D`: the function queries it for
/// `ID3D11Resource` and holds that reference until the entry is evicted.
/// `desc` must describe `tex`. A null `tex` returns early.
///
/// # Panics
/// if the `ALL_TEX` mutex is poisoned (a thread panicked while holding it).
pub(crate) unsafe fn note_any_texture(tex: *mut c_void, desc: &Tex2DDesc) {
    if tex.is_null() {
        return;
    }
    let key = tex as usize;
    let mut all = ALL_TEX.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    if all.iter().any(|c| c.0 == key) {
        return;
    }
    if all.len() >= ALL_TEX_CAP {
        for c in all.drain(..) {
            release(c.1.0);
        }
    }
    let held = SyncPtr(qi(tex, &IID_ID3D11_RESOURCE));
    all.push((
        key, held, desc.width, desc.height, desc.format, desc.sample_count, desc.bind_flags,
    ));
    drop(all);
    let k = ALL_TEX_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 400 {
        log::info!(
            "taa: [alltex] #{} {:p} {}x{} fmt={} samples={} bind={:#x}",
            k, tex, desc.width, desc.height, desc.format, desc.sample_count, desc.bind_flags
        );
    }
}

///
/// # Panics
/// if the `ALL_TEX` mutex is poisoned (a thread panicked while holding it).
pub(crate) fn all_textures() -> Vec<AnyTex> {
    match ALL_TEX.get() {
        Some(m) => m.lock().unwrap().clone(),
        None => Vec::new(),
    }
}
static DEPTH_PROBE_ATTEMPTS: AtomicU32 = AtomicU32::new(0);
static DEPTH_REFUSE_LOGGED: AtomicU32 = AtomicU32::new(0);

static RESOLVES: AtomicU32 = AtomicU32::new(0);
static SKIP_LOGGED: AtomicU32 = AtomicU32::new(0);
static DEV_CTX_LOGGED: AtomicU32 = AtomicU32::new(0);

const DEPTH_PROBE_BUDGET: u32 = 30;

// Before-clear capture. Distinct clear targets are logged once each, so the full
// inventory of what gets cleared is visible without flooding the log every frame.
static CLEAR_SEEN: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
const CLEAR_SEEN_CAP: usize = 64;
static CLEAR_NO_RES_LOGGED: AtomicU32 = AtomicU32::new(0);
static CLEAR_NOT_TEX_LOGGED: AtomicU32 = AtomicU32::new(0);
static CLEAR_EVENTS: AtomicU32 = AtomicU32::new(0);

// The persistent depth capture the resolve actually reads.
//
// The engine clears the scene depth twice per frame and only the second clear's
// pre-state holds it, so the copy has to be issued inside the clear hook — by the
// time Present runs the buffer has been wiped. Same typeless format as the source,
// so CopyResource is a same-format copy, with an SRV in the compatible view format.
static CAPTURE_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CAPTURE_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CAPTURE_W: AtomicU32 = AtomicU32::new(0);
static CAPTURE_H: AtomicU32 = AtomicU32::new(0);
static CAPTURE_SRC: AtomicU64 = AtomicU64::new(0);
static CAPTURE_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);
static CAPTURE_NULL_LOGGED: AtomicU32 = AtomicU32::new(0);
static CAPTURE_FIRST_LOGGED: AtomicU32 = AtomicU32::new(0);

/// One capture slot per attachment size. The rebind snapshots alternate between
/// sizes constantly, and a single capture texture was released and recreated on
/// every change: the log filled with "capture ready" lines and each copy chased a
/// target the next snapshot was about to throw away. The map owns the references
/// for the lifetime of the process; `CAPTURE_TEX/SRV/W/H` describe the slot that was
/// captured most recently and are borrowed aliases into it.
struct CaptureSlot {
    tex: SyncPtr,
    srv: SyncPtr,
}
static CAPTURES: OnceLock<Mutex<std::collections::HashMap<(u32, u32), CaptureSlot>>> =
    OnceLock::new();
/// Diagnostic cap for the unconditional per-clear log in `note_clear_dsv`: a silent
/// gate miss and a hook that never fires must be distinguishable from the log alone.
static CLEAR_CALL_LOGGED: AtomicU32 = AtomicU32::new(0);
/// Set once a capture has been issued for the frame now being presented, and cleared
/// by `on_present`. Without it the resolve would quietly consume the previous frame's
/// depth, which reprojects against the wrong camera and presents as a subtle
/// smearing bug rather than as a missing capture.
static CAPTURED: AtomicU32 = AtomicU32::new(0);

/// Record a texture the game created with the depth-stencil bind flag. Called from
/// the `ID3D11Device::CreateTexture2D` thunk in the parent module.
///
/// A depth texture is only readable as an SRV if it was created TYPELESS, so the
/// format is logged rather than assumed; we keep the most recent single-sample
/// candidate and let `probe_depth` find out whether it works.
/// Snapshot depth immediately before the game clears it.
///
/// Every present-time probe found the depth resources uniform. That establishes the
/// depth is gone by the time Present runs; it does not establish that it was never
/// alive. On the immediate context a copy issued here is ordered ahead of the clear,
/// so the staging copy keeps whatever the scene draws wrote even after the original
/// is cleared.
///
/// The DSV arrives as the clear's own argument, so the target is known without a
/// binding hook — there is no `OMSetDepthStencilView` in D3D11 to hook, and
/// `OMGetDepthStencilState` returns the state object rather than the view.
///
/// `GetResource` and `QueryInterface` each `AddRef`, so both owned references are held by
/// guards and released on every path out of this function.
/// Create the GPU-resident depth capture and its SRV, once, at back-buffer size.
unsafe fn ensure_capture(dev: *mut c_void, w: u32, h: u32) -> bool {
    {
        let slots = CAPTURES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
        if slots.lock().unwrap().contains_key(&(w, h)) {
            return true;
        }
    }

    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let desc = Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: FMT_R24G8_TYPELESS,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_DEFAULT,
        bind_flags: BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let mut new_tex = std::ptr::null_mut();
    let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    cl!("capture CreateTexture2D hr={:#x} tex={:p} {}x{} fmt={}", hr, new_tex, w, h, desc.format);
    if hr != 0 || new_tex.is_null() {
        log::info!("taa: [capture] CreateTexture2D hr={}", hr_name(hr));
        return false;
    }

    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let sdesc = SrvDesc {
        format: FMT_R24_UNORM_X8_TYPELESS,
        view_dimension: SRV_DIM_TEXTURE2D,
        most_detailed_mip: 0,
        mip_levels: u32::MAX,
        ..Default::default()
    };
    let mut srv = std::ptr::null_mut();
    let hr2 = fsrv(dev, new_tex, &raw const sdesc, &raw mut srv);
    cl!("capture CreateSRV hr={:#x} srv={:p} tex={:p}", hr2, srv, new_tex);
    if hr2 != 0 || srv.is_null() {
        log::info!("taa: [capture] CreateSRV hr={}", hr_name(hr2));
        release(new_tex);
        return false;
    }

    {
        let mut slots =
            CAPTURES.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().unwrap();
        slots.insert((w, h), CaptureSlot { tex: SyncPtr(new_tex), srv: SyncPtr(srv) });
    }
    // Borrowed aliases for the slot captured most recently; the map owns both.
    CAPTURE_TEX.store(new_tex, Ordering::Relaxed);
    CAPTURE_SRV.store(srv, Ordering::Relaxed);
    CAPTURE_W.store(w, Ordering::Relaxed);
    CAPTURE_H.store(h, Ordering::Relaxed);
    log::info!("taa: [capture] {w}x{h} depth capture ready");
    true
}

/// Copy the scene depth into the capture, ordered ahead of the clear that is about
/// to destroy it. No mapping, no readback, no CPU work: the copy is queued on the
/// same immediate context and therefore lands before the clear.
unsafe fn capture_depth(ctx: *mut c_void, tex: *mut c_void, w: u32, h: u32) {
    let dev = crate::DEVICE.load(Ordering::Relaxed);
    if dev.is_null() || ctx.is_null() {
        if CAPTURE_NULL_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!(
                "taa: [capture] skipped: dev={dev:p} ctx={ctx:p}"
            );
        }
        return;
    }
    if !ensure_capture(dev, w, h) {
        if CAPTURE_FAIL_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!("taa: [capture] setup failed; depth stays unavailable");
        }
        return;
    }
    // The slot for this size, not whichever size was created last: with a per-size
    // cache those diverge, and copying into the wrong one silently mislabels the
    // capture the resolve goes on to read.
    let (slot_tex, slot_srv) = {
        let slots = CAPTURES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
        match slots.lock().unwrap().get(&(w, h)) {
            Some(s) => (s.tex.0, s.srv.0),
            None => return,
        }
    };
    let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    // Crashlog: the capture's source attachment and destination slot.
    cl!("capture src={:p} dst={:p} {}x{} ctx={:p}", tex, slot_tex, w, h, ctx);
    f_copy(ctx, slot_tex, tex);
    // Ground-truth dumps while the s58cap diagnostic is up: the source attachment
    // and the slot it was copied into, every 120th capture, so the bytes can be
    // inspected offline instead of inferred from statistics.
    if crate::cfg::s58cap() && DUMP_TICK.fetch_add(1, Ordering::Relaxed).is_multiple_of(120) {
        let mut sd = Tex2DDesc::default();
        let fd: TexGetDescFn = std::mem::transmute(*vt(tex).add(TEX_GET_DESC));
        fd(tex, &raw mut sd);
        let mut dd = Tex2DDesc::default();
        let fd2: TexGetDescFn = std::mem::transmute(*vt(slot_tex).add(TEX_GET_DESC));
        fd2(slot_tex, &raw mut dd);
        log::info!(
            "taa: [dump] src fmt={} slot fmt={} src={:p} slot={:p}",
            sd.format, dd.format, tex, slot_tex
        );
        dump_tex_bin(dev, ctx, tex, w, h, sd.format, &format!("src_{w}x{h}"));
        dump_tex_bin(dev, ctx, slot_tex, w, h, dd.format, &format!("slot_{w}x{h}"));
    }
    // Per-event checkpoint: queue a small copy of the slot right behind the main
    // copy so its GPU queue position equals the copy's, and log the event order.
    // Mapped at the next Present (checkpoint C) once every copy has executed.
    if crate::cfg::s58cap() {
        let seq = CAP_EVENT_SEQ.fetch_add(1, Ordering::Relaxed);
        let idx = (SMALL_RING_TICK.fetch_add(1, Ordering::Relaxed) as usize) % SMALL_RING;
        let st = small_stage(dev, idx);
        if !st.is_null() {
            let f_sc: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
            f_sc(ctx, st, slot_tex);
        }
        if seq < 4000 {
            log::info!(
                "taa: [capseq] seq={} frame={} src={:p} {}x{} dst={:p} cand={} ck={}",
                seq,
                RESOLVES.load(Ordering::Relaxed),
                tex,
                w,
                h,
                slot_tex,
                is_depth_candidate(tex),
                idx
            );
        }
    }
    CAPTURE_TEX.store(slot_tex, Ordering::Relaxed);
    // A-E trace: capture executions while a depth marker is up, so "the marker
    // refreshes the snapshot" is observable rather than inferred.
    if marker_depth_mode() {
        let t = MDCAP_TICK.fetch_add(1, Ordering::Relaxed);
        if t.is_multiple_of(120) {
            let n = RESOLVES.load(Ordering::Relaxed);
            log::info!(
                "taa: [mdcap] frame={n} src={tex:p} dst={slot_tex:p} {w}x{h}"
            );
        }
    }
    // Keep the borrowed SRV alias in step with the copied texture. ensure_capture only
    // stores CAPTURE_SRV when the slot is first created, so a later re-copy of a
    // different size would otherwise leave CAPTURE_SRV viewing a stale slot.
    CAPTURE_SRV.store(slot_srv, Ordering::Relaxed);
    CAPTURE_W.store(w, Ordering::Relaxed);
    CAPTURE_H.store(h, Ordering::Relaxed);
    if CAPTURE_FIRST_LOGGED.swap(1, Ordering::Relaxed) == 0 {
        log::info!(
            "taa: [capture] first copy issued {w}x{h} src={tex:p}"
        );
    }
    CAPTURE_SRC.store(tex as usize as u64, Ordering::Relaxed);
    CAPTURED.store(1, Ordering::Relaxed);
    // Publish the freshest capture while a depth-reading marker is up, so the
    // marker-bind path (on_present) copies this capture instead of binding a stale
    // slot. In the merged build the publisher and the consumer are the same image;
    // the capture moment is the chained inner observer ([omic], omic_probe), which
    // runs at the GPU-timeline phase the two-image build's capture image had.
    if marker_depth_mode() {
        crate::cfg::peer_capture_set(slot_tex, w, h);
    }
}

static SNAP_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Per-source cap for the unbind-moment content report, so a texture that leaves the
/// OM stage thousands of times does not turn one diagnostic into thousands of stalls.
static SNAP_STATS: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> =
    OnceLock::new();

/// Cap for the Present-time readback of the proxy's own capture texture.
static CAP_READ_LOGGED: AtomicU32 = AtomicU32::new(0);

// --- content-gated depth capture -------------------------------------------------
//
// The unbind trigger answers "which attachment just left the output merger", not
// "which attachment holds this frame's depth". Measured in-world, the 1280x720
// depth attachments read uniform far at every observable moment while two 640x360
// ones hold written depth that survives to Present — so last-unbind-wins captures
// the wrong one and the resolve samples a cleared buffer.
//
// The fix decides by content: probe an attachment when it leaves the OM stage,
// remember whether it holds real depth, and only capture from the ones that do.
// Verdicts are re-probed on a fixed cadence rather than latched for the run,
// because an attachment that reads cleared during a level transition may well be
// written in the world.
/// Resolves between probes of the same attachment. A verdict latched during world
/// load says nothing about the in-world frame, and the attachments unbind thousands
/// of times a second, so a count-based retry would spend all of its budget before
/// the world ever appears. Spacing by resolved frames keeps every verdict fresh for
/// the whole run at roughly one stall per attachment per two seconds.
const DEPTH_PROBE_SPACING: u32 = 120;

/// attachment -> (holds depth, last probe at resolve #). Keyed by texture pointer,
/// which is stable for the lifetime of the resource.
static DEPTH_VERDICT: OnceLock<Mutex<std::collections::HashMap<usize, (bool, u32)>>> =
    OnceLock::new();
/// attachment -> last probe *attempt* at resolve #. A failed probe leaves no
/// verdict in `DEPTH_VERDICT`, and attachments unbind thousands of times a
/// second, so without this every bind change between resolves re-probes the
/// same texture — the amplification loop measured during the crash-guard
/// rollout (~84 probes/s vs the usual ~7). One attempt per attachment per
/// spacing window, outcome or no outcome.
static PROBE_ATTEMPT: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
static DEPTH_PROBE_LOGGED: AtomicU32 = AtomicU32::new(0);
static DGATE_SKIP_LOGGED: AtomicU32 = AtomicU32::new(0);
/// Cap for the depth-candidate registry drain logs.
static DEPTH_REG_DRAIN_LOGGED: AtomicU32 = AtomicU32::new(0);
/// Call counters for the A-E trace cadence. A call counter keeps the trace at
/// a stable every-120th-callback cadence regardless of which hook path advances
/// the resolve counter.
static MDSNAP_TICK: AtomicU32 = AtomicU32::new(0);
static MDCAP_TICK: AtomicU32 = AtomicU32::new(0);
static MDVERDICT_TICK: AtomicU32 = AtomicU32::new(0);

/// Budget for the fresh per-moment content probes ([mdprobe]) of the
/// back-buffer-sized scene-depth candidate. Each probe is a full readback stall,
/// so the budget bounds the diagnostic's frame-rate cost; when it runs out the
/// verdict cache takes over again.
const MDPROBE_CAP: u32 = 4000;
static MDPROBE_USED: AtomicU32 = AtomicU32::new(0);
/// Serialises fresh probes: `readback_stats` shares one staging texture and OM
/// hooks can fire on several threads, so a probe already in flight makes the
/// caller fall back to the cached verdict instead of racing the staging buffer.
static MDPROBE_BUSY: AtomicU32 = AtomicU32::new(0);
/// The engine re-binds the same depth DSV many times per frame (measured: ~20
/// snapshot moments per frame for the back-buffer-sized candidate), and probing
/// every one of them burned the whole budget in ~100 frames and stalled the
/// frame rate. One fresh probe per texture per this many resolved frames keeps
/// the capture live (the written phase persists across frames) at a sustainable
/// stall cost.
const MDPROBE_FRAME_SPACING: u32 = 2;
/// texture -> frame of its last fresh probe.
static MDPROBE_LAST: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
/// Budget for the chained inner-observer probes ([omic], see `omic_probe`) —
/// independent of the [mdprobe] budget so the two moments never starve each other.
/// Serialisation against mdprobe is shared through `MDPROBE_BUSY` (one staging texture).
const OMIC_CAP: u32 = 4000;
static OMIC_USED: AtomicU32 = AtomicU32::new(0);
/// One fresh [omic] probe per texture per this many resolved frames (same
/// reasoning as `MDPROBE_FRAME_SPACING`: the engine re-binds the same DSV ~20x/frame).
const OMIC_FRAME_SPACING: u32 = 2;
/// texture -> frame of its last fresh [omic] probe.
static OMIC_LAST: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();

/// Sizes of the per-resource TAA maps, for the verbose map-size heartbeat.
pub(crate) fn taa_map_sizes() -> String {
    format!(
        "taa: snap={} verdict={} mdprobe={} omic={}",
        SNAP_STATS.get().map_or(0, |m| m.lock().map_or(0, |g| g.len())),
        DEPTH_VERDICT.get().map_or(0, |m| m.lock().map_or(0, |g| g.len())),
        MDPROBE_LAST.get().map_or(0, |m| m.lock().map_or(0, |g| g.len())),
        OMIC_LAST.get().map_or(0, |m| m.lock().map_or(0, |g| g.len())),
    )
}
/// Per-size frame stamp of the last *written* capture, used by the marker bind
/// to prefer a fresh full-res depth view over a stale one.
static CAP_WRITTEN_FRAME: OnceLock<Mutex<std::collections::HashMap<(u32, u32), u32>>> =
    OnceLock::new();
/// A back-buffer-sized capture counts as fresh for the marker bind this many
/// resolved frames after its last written capture.
const CAP_FRESH_FRAMES: u32 = 240;
/// Cap for the source-vs-capture cross-check readbacks.
static CAP_CMP_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Budget for the Present-time content probe ([mdpres]) of the engine's
/// back-buffer-sized depth attachments. Each probe is a readback stall, so the
/// budget bounds the diagnostic's frame-rate cost.
const MDPRES_CAP: u32 = 120;
static MDPRES_USED: AtomicU32 = AtomicU32::new(0);
/// Probe cadence while a marker is up: one probe sweep every this many resolved
/// frames.
const MDPRES_SPACING: u32 = 30;

/// Read back every back-buffer-sized depth candidate at Present time, where the
/// frame is fully drawn. The OM-moment probes ([mdprobe]) read the attachment
/// cleared at every observable moment at steady frame rate; this answers whether
/// the attachment still holds the frame's depth once rendering is complete,
/// which would make Present the capture moment. Marker-gated, budgeted.
unsafe fn present_depth_probe(dev: *mut c_void, ctx: *mut c_void) {
    if !marker_depth_mode() {
        return;
    }
    let bw = BACK_W.load(Ordering::Relaxed);
    let bh = BACK_H.load(Ordering::Relaxed);
    if bw == 0 || bh == 0 {
        return;
    }
    let now = RESOLVES.load(Ordering::Relaxed);
    if !now.is_multiple_of(MDPRES_SPACING) {
        return;
    }
    if MDPRES_USED.load(Ordering::Relaxed) >= MDPRES_CAP {
        return;
    }
    // DepthCand order is (ptr, held, fmt, w, h) — see the [rawdepth] consumer.
    let cands: Vec<(usize, u32, u32, u32)> = match DEPTH_ALL.get() {
        Some(m) => m
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.3 == bw && c.4 == bh)
            .map(|c| (c.0, c.2, c.3, c.4))
            .collect(),
        None => Vec::new(),
    };
    // Tuple order is (ptr, fmt, w, h) — destructure in that order or the
    // readback gets garbage dimensions and fails silently.
    for (ptr, fmt, w, h) in cands {
        if MDPRES_USED.fetch_add(1, Ordering::Relaxed) >= MDPRES_CAP {
            break;
        }
        let tex = ptr as *mut c_void;
        let stats = readback_stats(
            dev,
            ctx,
            tex,
            w,
            h,
            fmt,
            &format!("mdpres_{ptr:x}"),
            now,
        );
        if let Some(s) = stats {
            log::info!(
                "taa: [mdpres] frame={} tex={:p} {}x{} distinct={} dominant={}/{} good={}",
                now,
                tex,
                w,
                h,
                s.distinct,
                s.dominant,
                s.sampled,
                s.writes_depth()
            );
        }
    }
}

static CAPTURE_GOOD_RANK: AtomicU64 = AtomicU64::new(0);

/// Rank of the best capture taken so far from an attachment proven to hold depth.
/// Screen-shaped attachments rank above every square one regardless of size, so a
/// 512x512 shadow map cannot displace a 640x360 screen depth; within a shape class
/// the larger buffer wins. Zero means nothing proven has been captured yet.
fn capture_rank(w: u32, h: u32) -> u64 {
    let px = u64::from(w) * u64::from(h);
    if screen_shaped(w, h) {
        1 << 40 | px
    } else {
        px
    }
}

/// Does this attachment hold depth, decided by reading it? Returns None when the
/// question is still open (never probed, or the readback failed) and Some(false)
/// only when a probe proved the buffer is cleared or untouched.
unsafe fn depth_verdict(
    ctx: *mut c_void,
    tex: *mut c_void,
    w: u32,
    h: u32,
    fmt: u32,
) -> Option<bool> {
    let key = tex as usize;
    let now = RESOLVES.load(Ordering::Relaxed);
    if let Some((good, last)) = DEPTH_VERDICT
        .get()
        .and_then(|m| m.lock().unwrap().get(&key).copied())
    {
        let fresh = now.wrapping_sub(last) < DEPTH_PROBE_SPACING;
        if fresh {
            return Some(good);
        }
    }
    // Attempt rate limiter (see PROBE_ATTEMPT): a stale cache entry means the
    // last attempt is older than the spacing window; a recent attempt with no
    // cached verdict means it failed and must not be retried until the window
    // expires, however many bind changes intervene.
    {
        let mut g = PROBE_ATTEMPT
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap();
        crate::cap_clear(&mut g);
        if g.get(&key).is_some_and(|&l| now.wrapping_sub(l) < DEPTH_PROBE_SPACING) {
            return None;
        }
        g.insert(key, now);
    }
    let dev = crate::DEVICE.load(Ordering::Relaxed);
    if dev.is_null() || ctx.is_null() {
        return None;
    }
    let label = format!("dgate_{key:x}");
    let stats = readback_stats(dev, ctx, tex, w, h, fmt, &label, now)?;
    let good = stats.writes_depth();
    // A-E trace on the publishing side: the source's stats at probe time, gated on
    // the marker and rate-limited by call count. Compared against [capstats] (the
    // capture's stats at present time) this is the source/capture agreement proof,
    // independent of the 64-line verdict log budget.
    if marker_depth_mode() {
        let t = MDVERDICT_TICK.fetch_add(1, Ordering::Relaxed);
        if t.is_multiple_of(120) {
            log::info!(
                "taa: [mdverdict] frame={now} {:x} {}x{} distinct={} dominant={}/{}",
                key,
                w,
                h,
                stats.distinct,
                stats.dominant,
                stats.sampled
            );
        }
    }
    {
        let mut g = DEPTH_VERDICT
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap();
        crate::cap_clear(&mut g);
        g.insert(key, (good, now));
    }
    let k = DEPTH_PROBE_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 64 {
        log::info!(
            "taa: [dgate] {:x} {}x{} fmt={} {} (dominant {}/{}, distinct {}, painted {})",
            key,
            w,
            h,
            fmt,
            if good { "WRITES DEPTH" } else { "uniform" },
            stats.dominant,
            stats.sampled,
            stats.distinct,
            stats.nz
        );
    }
    Some(good)
}

/// A depth attachment shaped like the screen is a candidate for screen-space
/// reprojection; a square one is a shadow or atlas map and its depth belongs to
/// another camera. Compared against the back buffer, which is the resolution the
/// resolve samples at.
/// Pure core: is (w,h) within 2% aspect of (bw,bh)? A zero-sized back buffer is
/// never screen-shaped; a zero attachment dimension gives a NaN/inf ratio, which
/// fails the comparison.
fn shaped_like_back(w: u32, h: u32, bw: u32, bh: u32) -> bool {
    if bw == 0 || bh == 0 {
        return false;
    }
    let a = f64::from(w) / f64::from(h);
    let b = f64::from(bw) / f64::from(bh);
    (a - b).abs() / b < 0.02
}

fn screen_shaped(w: u32, h: u32) -> bool {
    let (bw, bh) = back_size();
    shaped_like_back(w, h, bw, bh)
}

/// Set while the resolve is installing its own OM state. `set_resolve_om_state`
/// unbinds the game's depth DSV (it draws into a proxy render target with no
/// depth-stencil), and that DSV change looks exactly like a renderer bind change
/// to the `OMSetRenderTargets` observer. Capturing the outgoing attachment at that
/// moment copies the engine's post-clear depth over the valid frame capture right
/// before the resolve samples it — the slot flips valid→cleared one line before the
/// draw. Narrowly scoped: only the resolve's own OM call is suppressed here; the
/// game's 3D-pass DSV observations, capture selection, shader sampling and formats
/// are untouched.
static RESOLVE_OM_ACTIVE: AtomicBool = AtomicBool::new(false);

/// RAII: holds `RESOLVE_OM_ACTIVE` for the duration of the resolve's OM setup, so
/// the flag is reset even if the call panics or returns early.
struct ResolveOmGuard;

impl ResolveOmGuard {
    fn new() -> Self {
        RESOLVE_OM_ACTIVE.store(true, Ordering::Relaxed);
        ResolveOmGuard
    }
}

impl Drop for ResolveOmGuard {
    fn drop(&mut self) {
        RESOLVE_OM_ACTIVE.store(false, Ordering::Relaxed);
    }
}

/// Rebind snapshot: copy the outgoing depth attachment into the proxy-owned
/// capture before the renderer replaces it. Draw-call instrumentation proved the
/// geometry never traverses a hooked context, so workload-based selection is not
/// available; this captures by the only event that is observable, the bind change.
///
/// # Safety
/// `ctx` must be a valid, live device context and `dsv` a valid, live
/// depth-stencil view. Null arguments are checked and return early.
pub unsafe fn snapshot_dsv(ctx: *mut c_void, dsv: *mut c_void) {
    if dsv.is_null() {
        return;
    }
    // The resolve's own OM-state change unbinds the game's depth DSV; capturing it
    // would copy the post-clear attachment over the valid capture immediately before
    // the resolve draws. Skip only this self-inflicted observation.
    if RESOLVE_OM_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    snapshot_tex(ctx, crate::thunks::dsv_texture(dsv), "om");
}

/// Second, phase-shifted observation moment: snapshot the depth-candidate DSV on
/// every OM call where it is *bound*, not only on bind changes. The unbind moment
/// ("om") always reads the attachment after the engine's depth clear in the merged
/// single-image build; the bind moment lands at a different point of the GPU
/// timeline and is the phase that can hold written depth. Marker-gated and
/// verdict-gated inside `snapshot_tex`, so normal resolves pay nothing.
///
/// # Safety
/// `ctx` must be a valid, live device context and `dsv` a valid, live
/// depth-stencil view. Null arguments are checked and return early.
pub unsafe fn bind_snapshot(ctx: *mut c_void, dsv: *mut c_void) {
    if dsv.is_null() || !marker_depth_mode() {
        return;
    }
    snapshot_tex(ctx, crate::thunks::dsv_texture(dsv), "omi");
}

/// Chained inner-observer moment (`[omic]`): a fresh content probe of the
/// back-buffer-sized depth candidate bound at this OM call, executed from the
/// second chained callback (`thunk_omset_rt_cap`) AFTER the outer callback's
/// snapshot/probe GPU work has been queued — the GPU-timeline phase shift the
/// two-image build had by accident, and the phase that read written scene depth.
/// On a written verdict it re-captures: `capture_depth` refreshes the capture
/// slot and publishes the peer words, and the `CAP_WRITTEN_FRAME` stamp lets the
/// marker bind prefer the full-res capture. Independent budget/spacing state;
/// serialised against [mdprobe] via `MDPROBE_BUSY` (shared staging texture).
/// Marker-gated, so normal resolves pay nothing.
///
/// # Safety
/// `ctx` must be a valid, live device context and `dsv` a valid, live
/// depth-stencil view. Null arguments are checked and return early.
///
/// # Panics
/// if the `OMIC_LAST` mutex is poisoned (a thread panicked while holding it).
pub unsafe fn omic_probe(ctx: *mut c_void, dsv: *mut c_void) {
    if dsv.is_null() || !marker_depth_mode() {
        return;
    }
    let tex = crate::thunks::dsv_texture(dsv);
    if tex.is_null() || ctx.is_null() {
        return;
    }
    let bw = BACK_W.load(Ordering::Relaxed);
    let bh = BACK_H.load(Ordering::Relaxed);
    if bw == 0 {
        return;
    }
    let mut d = Tex2DDesc::default();
    let f_desc: TexGetDescFn = std::mem::transmute(*vt(tex).add(TEX_GET_DESC));
    f_desc(tex, &raw mut d);
    if d.width != bw || d.height != bh || !is_depth_candidate(tex) {
        return;
    }
    if OMIC_USED.load(Ordering::Relaxed) >= OMIC_CAP {
        return;
    }
    let now = RESOLVES.load(Ordering::Relaxed);
    {
        let mut last =
            OMIC_LAST.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().unwrap();
        crate::cap_clear(&mut last);
        let due = last
            .get(&(tex as usize))
            .is_none_or(|&l| now.wrapping_sub(l) >= OMIC_FRAME_SPACING);
        if !due {
            return;
        }
        last.insert(tex as usize, now);
    }
    if MDPROBE_BUSY.swap(1, Ordering::Relaxed) != 0 {
        return;
    }
    OMIC_USED.fetch_add(1, Ordering::Relaxed);
    let dev = crate::DEVICE.load(Ordering::Relaxed);
    if dev.is_null() {
        MDPROBE_BUSY.store(0, Ordering::Relaxed);
        return;
    }
    let stats = readback_stats(
        dev,
        ctx,
        tex,
        d.width,
        d.height,
        d.format,
        &format!("omic_{:x}", tex as usize),
        now,
    );
    if let Some(s) = stats {
        let good = s.writes_depth();
        log::info!(
            "taa: [omic] frame={} ctx={:p} tex={:p} {}x{} distinct={} dominant={}/{} good={}",
            now, ctx, tex, d.width, d.height, s.distinct, s.dominant, s.sampled, good
        );
        if good {
            capture_depth(ctx, tex, d.width, d.height);
            let mut m = CAP_WRITTEN_FRAME
                .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
                .lock()
                .unwrap();
            if m.len() < 16 {
                m.insert((d.width, d.height), now);
            }
        }
    }
    MDPROBE_BUSY.store(0, Ordering::Relaxed);
}

/// Snapshot a depth candidate texture by content moment rather than by bind: the
/// engine sampling its own depth is the one point in the frame where the scene
/// depth is provably present, and it is observable without draw-call hooks.
///
/// # Safety
/// `ctx` must be a valid, live device context and `srv` a valid, live shader
/// resource view. Null arguments are checked and return early.
pub unsafe fn psr_snapshot(ctx: *mut c_void, srv: *mut c_void) {
    if srv.is_null() {
        return;
    }
    let tex = crate::thunks::srv_texture(srv);
    if tex.is_null() || !is_depth_candidate(tex) {
        return;
    }
    snapshot_tex(ctx, tex, "psr");
}

fn is_depth_candidate(tex: *mut c_void) -> bool {
    match DEPTH_ALL.get() {
        Some(m) => m.lock().unwrap().iter().any(|c| c.0 == tex as usize),
        None => false,
    }
}

static S58CAP_LOGGED: AtomicU32 = AtomicU32::new(0);
static S58CAP_SRC: AtomicU64 = AtomicU64::new(0);

#[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
unsafe fn snapshot_tex(ctx: *mut c_void, tex: *mut c_void, src: &str) {
    if tex.is_null() || ctx.is_null() {
        return;
    }
    let mut d = Tex2DDesc::default();
    let f_desc: TexGetDescFn = std::mem::transmute(*vt(tex).add(TEX_GET_DESC));
    f_desc(tex, &raw mut d);
    if d.width == 0 || d.height == 0 {
        return;
    }
    // Marker-mode full-res capture (integrated from the s58cap PoC, run s73): copy
    // the back-buffer-sized depth candidate at EVERY unbind, persistent, with no
    // content verdict and no sync on this path. The s73 run proved the unbind
    // moment is the phase that lands inside the engine's written window — the
    // async CopyResource queued here reads fresh scene depth continuously in-world
    // (distinct ~77k, s58 range), while the synchronous probes read cleared. The
    // stamp marks the capture fresh for the marker bind, which then prefers the
    // full-res slot ("capture_full") over the half-res fallback. Returns early, so
    // the verdict/mdprobe path below is bypassed for the back-buffer-sized slot;
    // marker mode is HUD-gated (showdepth), so normal resolves pay nothing.
    if marker_depth_mode() && src == "om" {
        let bw = BACK_W.load(Ordering::Relaxed);
        let bh = BACK_H.load(Ordering::Relaxed);
        if bw != 0 && d.width == bw && d.height == bh && is_depth_candidate(tex) {
            capture_depth(ctx, tex, d.width, d.height);
            let now = RESOLVES.load(Ordering::Relaxed);
            let mut m = CAP_WRITTEN_FRAME
                .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
                .lock()
                .unwrap();
            if m.len() < 16 {
                m.insert((d.width, d.height), now);
            }
            drop(m);
            S58CAP_SRC.store(tex as usize as u64, Ordering::Relaxed);
            if crate::cfg::s58cap() {
                let k = S58CAP_LOGGED.fetch_add(1, Ordering::Relaxed);
                if k < 400 {
                    log::info!(
                        "taa: [s58cap] capture #{} frame={} src={:p} tex={:p} {}x{}",
                        k, now, ctx, tex, d.width, d.height
                    );
                }
            }
            return;
        }
    }
    // Decide by content before copying. Capturing first and judging afterwards is
    // what shipped the broken behaviour: every unbind overwrote the capture, and
    // the last one before Present was always a cleared attachment.
    let mut good = depth_verdict(ctx, tex, d.width, d.height, d.format);
    // Fresh content probe for the back-buffer-sized scene-depth candidate while a
    // marker is up. The verdict cache can mask the attachment's written phase:
    // the merged build's cached verdicts all read cleared, while the two-image
    // build's fresh readbacks caught the same size written about half the time at
    // unbind moments. Probe fresh (budgeted, serialised) and let the fresh verdict
    // drive the take decision; [mdprobe] logs every probe so the written phase is
    // observable per moment instead of inferred from a stale cache.
    let bw = BACK_W.load(Ordering::Relaxed);
    let bh = BACK_H.load(Ordering::Relaxed);
    // Probe only at the unbind moment (src="om"), never at the bind moment.
    // Measured: the bind moment fires at the frame's start, before the geometry
    // pass, so it systematically reads the cleared phase (a spaced run that was
    // allowed to probe at bind moments read cleared 1240/1240 times). The unbind
    // happens after the geometry pass has written the attachment and caught it
    // written ~53% of the time in the every-moment run.
    if marker_depth_mode()
        && src == "om"
        && bw != 0
        && d.width == bw
        && d.height == bh
        && is_depth_candidate(tex)
        && MDPROBE_USED.load(Ordering::Relaxed) < MDPROBE_CAP
        && MDPROBE_BUSY.swap(1, Ordering::Relaxed) == 0
    {
        let now = RESOLVES.load(Ordering::Relaxed);
        let mut last = MDPROBE_LAST
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap();
        crate::cap_clear(&mut last);
        let due = last
            .get(&(tex as usize))
            .is_none_or(|&l| now.wrapping_sub(l) >= MDPROBE_FRAME_SPACING);
        if due {
            last.insert(tex as usize, now);
            drop(last);
            MDPROBE_USED.fetch_add(1, Ordering::Relaxed);
            let dev = crate::DEVICE.load(Ordering::Relaxed);
            if dev.is_null() || ctx.is_null() {
                // No device/context: keep the cached verdict.
            } else {
                let stats = readback_stats(
                    dev,
                    ctx,
                    tex,
                    d.width,
                    d.height,
                    d.format,
                    &format!("mdprobe_{:x}", tex as usize),
                    now,
                );
                if let Some(s) = stats {
                    let verdict = s.writes_depth();
                    log::info!(
                        "taa: [mdprobe] frame={} src={} ctx={:p} imm={} tex={:p} {}x{} distinct={} dominant={}/{} good={}",
                        now,
                        src,
                        ctx,
                        ctx == crate::CTX.load(Ordering::Relaxed),
                        tex,
                        d.width,
                        d.height,
                        s.distinct,
                        s.dominant,
                        s.sampled,
                        verdict
                    );
                    good = Some(verdict);
                }
            }
        } else {
            drop(last);
        }
        MDPROBE_BUSY.store(0, Ordering::Relaxed);
    }
    let rank = capture_rank(d.width, d.height);
    let best = CAPTURE_GOOD_RANK.load(Ordering::Relaxed);
    let take = match good {
        // Proven cleared: never overwrite a capture with it.
        Some(false) => false,
        // Undecided: only while nothing proven has been captured, so a failed probe
        // can never throw away depth we already have.
        None => best == 0,
        // Marker mode: any freshly written screen-shaped attachment updates the
        // capture, so the view follows whichever depth field is actually live.
        // The rank gate would otherwise freeze the display on whichever screen
        // attachment was proven first — the stale-entry-depth symptom — when the
        // larger one later goes stale and the smaller live one is outranked.
        // Squares (shadow/atlas) never capture. Normal resolves (and the pulse
        // mode) keep the one-shot rank rule.
        Some(true) => {
            if marker_depth_mode() {
                screen_shaped(d.width, d.height)
            } else {
                rank > best
            }
        }
    };
    // A-E trace: which attachment this image sees unbind/sampler events for while a
    // depth-reading marker is up, and what the gate decided. Per image and per frame
    // cadence: every 120 resolved frames.
    if marker_depth_mode() {
        let t = MDSNAP_TICK.fetch_add(1, Ordering::Relaxed);
        if t.is_multiple_of(120) {
            let n = RESOLVES.load(Ordering::Relaxed);
            log::info!(
                "taa: [mdsnap] frame={n} src={src} ctx={:p} tex={:p} {}x{} fmt={} good={:?} rank={} best={} take={}",
                ctx, tex, d.width, d.height, d.format, good, rank, best, take
            );
        }
        // Per-context activity summary: which contexts issue OM state changes and
        // which actually issue geometry. Answers "is the scene-rendering context
        // hooked at all" without guessing from rate-limited single-event traces.
        if t.is_multiple_of(600) {
            let om = crate::thunks::om_per_ctx();
            let (seen, with_dsv, ctxs) = crate::thunks::draw_stats();
            let (w_di, w_dii, w_omrt, w_ecl, w_cdc, w_gic) = crate::thunks::wrap_stats();
            log::info!(
                "taa: [mdctx] frame={} om_per_ctx={:?} draws seen={} with_dsv={} ecl={} draw_ctxs={:?} wrap di={} dii={} omrt={} ecl={} cdc={} gic={}",
                RESOLVES.load(Ordering::Relaxed),
                om,
                seen,
                with_dsv,
                crate::thunks::ecl_count(),
                ctxs,
                w_di,
                w_dii,
                w_omrt,
                w_ecl,
                w_cdc,
                w_gic
            );
        }
    }
    if !take {
        let k = DGATE_SKIP_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 24 {
            log::info!(
                "taa: [dgate] skip capture {:x} {}x{} fmt={} good={:?} rank={} best={}",
                tex as usize, d.width, d.height, d.format, good, rank, best
            );
        }
        return;
    }
    capture_depth(ctx, tex, d.width, d.height);
    if good == Some(true) && rank > best {
        CAPTURE_GOOD_RANK.store(rank, Ordering::Relaxed);
    }
    // Stamp the size of this written capture so the marker bind can prefer a
    // fresh full-res view and fall back when it goes stale. get_or_init, not
    // get: the map is otherwise never created and the stamp would never exist.
    if good == Some(true) {
        let mut m = CAP_WRITTEN_FRAME
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .unwrap();
        if m.len() < 16 {
            m.insert((d.width, d.height), RESOLVES.load(Ordering::Relaxed));
        }
    }
    // Cross-check: read the source and the capture back-to-back and compare their
    // shape statistics. This is the evidence that what the resolve samples is what
    // the attachment held — the capture is a bare CopyResource, so if the copy were
    // landing in the wrong slot or failing silently the two would diverge.
    //
    // It lives here rather than in the resolve because the resolve's diagnostic block
    // sits behind early returns that the dxgi image does take, and because readbacks
    // from this image are the ones proven not to destabilise the driver.
    if crate::cfg::diag_rawdepth() && !crate::cfg::diag_readback() {
        let cap = CAPTURES
            .get()
            .and_then(|m| m.lock().unwrap().get(&(d.width, d.height)).map(|s| s.tex.0));
        if let Some(cap) = cap {
            let dev = crate::DEVICE.load(Ordering::Relaxed);
            if !dev.is_null() {
                let k = CAP_CMP_LOGGED.fetch_add(1, Ordering::Relaxed);
                if k < 8 {
                    let src = readback_stats(
                        dev, ctx, tex, d.width, d.height, d.format,
                        &format!("xchk_src{k}"), RESOLVES.load(Ordering::Relaxed),
                    );
                    let cp = readback_stats(
                        dev, ctx, cap, d.width, d.height, FMT_R24G8_TYPELESS,
                        &format!("xchk_cap{k}"), RESOLVES.load(Ordering::Relaxed),
                    );
                    match (src, cp) {
                        (Some(a), Some(b)) => log::info!(
                            "taa: [xchk] {} src={:x} cap={:p} distinct {} vs {} dominant {}/{} vs {}/{} -> {}",
                            format_args!("{}x{}", d.width, d.height),
                            tex as usize, cap, a.distinct, b.distinct,
                            a.dominant, a.sampled, b.dominant, b.sampled,
                            if a.writes_depth() == b.writes_depth() { "AGREE" } else { "DIVERGE" },
                        ),
                        _ => log::info!("taa: [xchk] readback unavailable"),
                    }
                }
            }
        }
    }
    let k = SNAP_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 2000 {
        log::info!(
            "taa: [snap] snapshot #{} src={:p} {}x{} fmt={} samples={}",
            k, tex, d.width, d.height, d.format, d.sample_count
        );
    }
    // ReShade's generic depth addon resets its bookkeeping at three kinds of event,
    // not one: ClearDepthStencilView, a fullscreen draw, and unbinding the DSV. FC3
    // never calls ClearDepthStencilView per frame, so the unbind is the only reset we
    // can observe without draw hooks — and until now it only recorded *which* texture
    // left the OM stage, never what it held. Reporting the contents here separates
    // "the engine never wrote scene depth" from "it wrote depth and something wiped
    // it before the end-of-frame read", which are different bugs with different fixes.
    // capture_depth above bails when either handle is null, and so must this: in the
    // resolve image DEVICE can be unset, and readback_stats dereferences it through
    // ensure_staging without a guard. Passing null here is an access violation inside
    // OMSetRenderTargets, which is what took the previous run down.
    let dev = crate::DEVICE.load(Ordering::Relaxed);
    if crate::cfg::diag_rawdepth() && !dev.is_null() && !ctx.is_null() {
        let seen = SNAP_STATS.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
        let count = {
            let mut guard = seen.lock().unwrap();
            crate::cap_clear(&mut guard);
            let slot = guard.entry(tex as usize).or_insert(0);
            *slot += 1;
            *slot
        };
        if count <= 3 {
            let label = format!("snap{}_{:x}", k, tex as usize);
            readback_stats(
                dev,
                ctx,
                tex,
                d.width,
                d.height,
                d.format,
                &label,
                RESOLVES.load(Ordering::Relaxed),
            );
        }
    }
}

/// Diagnostic: read back the depth-stencil the game actually bound this frame
/// (`LAST_DSV`, tracked by the `OMSetRenderTargets` hook) and report its contents.
/// The held `DEPTH_TEX` is a guess ("newest back-buffer-sized"); `LAST_DSV` is what
/// the renderer really used, so if it holds scene depth while `DEPTH_TEX` reads
/// cleared, the resolve is pointed at the wrong buffer.
unsafe fn readback_last_dsv(dev: *mut c_void, ctx: *mut c_void, frame: u32) {
    // Prefer the DSV published via the shared section — the canonical record of
    // what the renderer bound — and fall back to the local static when the
    // section is unavailable.
    let mut dsv = crate::camera::read_dsv();
    let mut src = "shared";
    if dsv.is_null() {
        // OFF_DSV also records null unbinds; the scene pass may have bound a real
        // DSV moments before an unbind, so fall back to the last non-null word.
        dsv = crate::camera::read_dsv_nonnull();
        src = "shared-nonnull";
    }
    if dsv.is_null() {
        dsv = crate::LAST_DSV.load(Ordering::Relaxed);
        src = "local";
    }
    if dsv.is_null() {
        log::info!(
            "taa: [dsv] frame={frame} LAST_DSV is null (no DSV bound yet)"
        );
        return;
    }
    let mut res: *mut c_void = std::ptr::null_mut();
    let f_res: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(*vt(dsv).add(DSV_GET_RESOURCE));
    f_res(dsv, &raw mut res);
    if res.is_null() {
        log::info!("taa: [dsv] frame={frame} GetResource null");
        return;
    }
    let _res = OwnedRef(res);
    let tex = qi(res, &IID_ID3D11_TEXTURE2D);
    if tex.is_null() {
        log::info!("taa: [dsv] frame={frame} resource is not ID3D11Texture2D");
        return;
    }
    let _tex = OwnedRef(tex);
    let mut desc = Tex2DDesc::default();
    let f_desc: unsafe extern "system" fn(*mut c_void, *mut Tex2DDesc) =
        std::mem::transmute(*vt(tex).add(TEX_GET_DESC));
    f_desc(tex, &raw mut desc);
    let held = DEPTH_TEX.load(Ordering::Relaxed);
    log::info!(
        "taa: [dsv] frame={} tex={:p} fmt={} {}x{} samples={} held={:?} same={} src={}",
        frame, tex, desc.format, desc.width, desc.height, desc.sample_count,
        held, tex == held, src
    );
    readback_stats(dev, ctx, tex, desc.width, desc.height, desc.format, "dsv", frame);
}

///
/// # Safety
/// `ctx` must be a valid, live context and `dsv` a valid, live depth-stencil
/// view; a null `dsv` returns early. The function dereferences `dsv`'s vtable.
///
/// # Panics
/// if the `CLEAR_SEEN` mutex is poisoned (a thread panicked while holding it).
pub unsafe fn note_clear_dsv(
    ctx: *mut c_void,
    dsv: *mut c_void,
    flags: u32,
    depth: f32,
    stencil: u32,
) {
    if dsv.is_null() {
        return;
    }
    let mut res: *mut c_void = std::ptr::null_mut();
    let f_res: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(*vt(dsv).add(DSV_GET_RESOURCE));
    f_res(dsv, &raw mut res);
    if res.is_null() {
        if CLEAR_NO_RES_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!("taa: [clear] GetResource returned null");
        }
        return;
    }
    let _res = OwnedRef(res);
    let tex = qi(res, &IID_ID3D11_TEXTURE2D);
    if tex.is_null() {
        if CLEAR_NOT_TEX_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!("taa: [clear] clear target is not ID3D11Texture2D");
        }
        return;
    }
    let _tex = OwnedRef(tex);

    let mut desc = Tex2DDesc::default();
    let f_desc: unsafe extern "system" fn(*mut c_void, *mut Tex2DDesc) =
        std::mem::transmute(*vt(tex).add(TEX_GET_DESC));
    f_desc(tex, &raw mut desc);

    // Diagnostic: the first clears this image sees, with the gate inputs, so a hook
    // that never fires and a gate that silently misses are tellable apart.
    let n = CLEAR_CALL_LOGGED.fetch_add(1, Ordering::Relaxed);
    if n < 10 {
        log::info!(
            "taa: [clear-dbg] #{} tex={:p} fmt={} {}x{} samples={} bind={:#x} back={}x{} ctx={:p}",
            n, tex, desc.format, desc.width, desc.height, desc.sample_count, desc.bind_flags,
            BACK_W.load(Ordering::Relaxed), BACK_H.load(Ordering::Relaxed), ctx
        );
    }

    // Production path. Only a typeless, single-sample, back-buffer-sized depth
    // texture can serve as a reprojection source, so everything else is ignored
    // rather than copied into the capture.
    if desc.sample_count == 1
        && desc.format == FMT_R24G8_TYPELESS
        && desc.width == BACK_W.load(Ordering::Relaxed)
        && desc.height == BACK_H.load(Ordering::Relaxed)
    {
        capture_depth(ctx, tex, desc.width, desc.height);
    }

    if !diag_clear() {
        return;
    }

    let key = tex as usize;
    let mut seen = CLEAR_SEEN.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    let fresh = !seen.contains(&key);
    if fresh {
        if seen.len() >= CLEAR_SEEN_CAP {
            seen.clear();
        }
        seen.push(key);
    }
    drop(seen);

    // RESOLVES is stored as n+1 when present #n completes, so during frame n+1 it
    // already reads n+1. It needs no adjustment.
    let frame = RESOLVES.load(Ordering::Relaxed);

    if fresh {
        // Logging the context alongside CTX answers whether this is the immediate
        // context: a deferred context would record for later execution and its
        // staging readback would need different handling.
        log::info!(
            "taa: [clear] target tex={:p} fmt={} {}x{} samples={} bind={:#x} ctx={:p} immediate={:?}",
            tex, desc.format, desc.width, desc.height, desc.sample_count, desc.bind_flags,
            ctx, crate::CTX.load(Ordering::Relaxed)
        );
    }

    if CLEAR_BURST.load(Ordering::Relaxed) == 0 {
        return;
    }
    CLEAR_BURST.fetch_sub(1, Ordering::Relaxed);
    let ev = CLEAR_EVENTS.fetch_add(1, Ordering::Relaxed);
    let label = format!(
        "clear{}_ev{} {}x{} tex={:p} flags={:#x} d={} s={}",
        frame, ev, desc.width, desc.height, tex, flags, depth, stencil
    );
    readback_stats(
        crate::DEVICE.load(Ordering::Relaxed),
        ctx,
        tex,
        desc.width,
        desc.height,
        desc.format,
        &label,
        frame,
    );
}

///
/// # Safety
/// `tex` must be a valid, live `ID3D11Texture2D` and `desc` must describe it;
/// a null `tex` returns early.
///
/// # Panics
/// if the `DEPTH_ALL` mutex is poisoned (a thread panicked while holding it).
pub(crate) unsafe fn note_depth_texture(tex: *mut c_void, desc: &Tex2DDesc) {
    // Depth *availability* is not the same question as depth *resource validity*.
    // Returning early once DEPTH_MODE is decided used to mean three separate
    // failures: a resolution change kept the old depth SRV, a recreated depth buffer
    // never replaced it, and the 30-present fallback disabled discovery permanently.
    // A new single-sample candidate therefore always replaces the previous one.
    if tex.is_null() {
        return;
    }
    if DEPTH_TEX.load(Ordering::Relaxed) == tex {
        // Same texture the game is still using; nothing to re-probe.
        return;
    }
    // Dedup on the texture pointer, not on the format. Keying on format alone hid
    // every later depth texture that shared a format with an earlier one, which made
    // "was this texture ever seen?" unanswerable from the log.
    // Candidate selection is a preference, not a race. A texture the size of the
    // back buffer can reproject onto it; anything else cannot. So a held candidate
    // that already matches the back buffer is only evicted by another that also
    // matches. FC3's half-resolution helper depth is created last, and under a
    // plain "newest wins" rule it displaced the real buffer and discarded an SRV
    // probe that had already succeeded.
    let bw = BACK_W.load(Ordering::Relaxed);
    let bh = BACK_H.load(Ordering::Relaxed);
    if bw != 0 {
        let held_matches = !DEPTH_TEX.load(Ordering::Relaxed).is_null()
            && DEPTH_W.load(Ordering::Relaxed) == bw
            && DEPTH_H.load(Ordering::Relaxed) == bh;
        let new_matches = desc.width == bw && desc.height == bh;
        if held_matches && !new_matches {
            if DEPTH_REFUSE_LOGGED.fetch_add(1, Ordering::Relaxed) < 3 {
                log::info!(
                    "taa: keeping {}x{} depth over new {}x{} (back buffer {}x{})",
                    DEPTH_W.load(Ordering::Relaxed), DEPTH_H.load(Ordering::Relaxed),
                    desc.width, desc.height, bw, bh
                );
            }
            return;
        }
    }

    let mut all = DEPTH_ALL.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    let key = tex as usize;
    if !all.iter().any(|c| c.0 == key) {
        if all.len() >= DEPTH_ALL_CAP {
            let k = DEPTH_REG_DRAIN_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!(
                    "taa: [mdcapall] frame={} registry full at {}, draining oldest",
                    RESOLVES.load(Ordering::Relaxed),
                    DEPTH_ALL_CAP
                );
            }
            for c in all.drain(..) {
                release(c.1.0);
            }
        }
        // Borrowed pointer for identity, owned reference for the probe to dereference.
        all.push((key, SyncPtr(qi(tex, &IID_ID3D11_RESOURCE)), desc.format, desc.width, desc.height));
        // Sample count is measured, not assumed: a multisampled depth attachment
        // cannot be copied into a single-sample staging texture, and guessing that
        // branch was wrong would hide the one buffer that holds the scene depth.
        log::info!(
            "taa: [depthcand] {:p} {}x{} fmt={} samples={} usage={:#x} bind={:#x}",
            tex, desc.width, desc.height, desc.format, desc.sample_count, desc.usage, desc.bind_flags
        );
    }
    drop(all);

    let mut seen = DEPTH_SEEN.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    if !seen.contains(&key) {
        if seen.len() >= DEPTH_SEEN_CAP {
            seen.clear();
        }
        seen.push(key);
        drop(seen);
        log::info!(
            "taa: depth-bound texture tex={:p} fmt={} {}x{} samples={} bind={:#x}",
            tex, desc.format, desc.width, desc.height, desc.sample_count, desc.bind_flags
        );
    }
    if desc.sample_count != 1 {
        // Multisampled depth cannot be SRV'd; keep looking.
        return;
    }
    let held = qi(tex, &IID_ID3D11_RESOURCE);
    if held.is_null() {
        log::info!("taa: depth texture QI(ID3D11Resource) failed");
        return;
    }
    release(DEPTH_TEX.swap(held, Ordering::Relaxed));
    // The SRV belongs to the texture being replaced, so it goes with it.
    release(DEPTH_SRV.swap(std::ptr::null_mut(), Ordering::Relaxed));
    DEPTH_W.store(desc.width, Ordering::Relaxed);
    DEPTH_H.store(desc.height, Ordering::Relaxed);
    DEPTH_FMT.store(desc.format, Ordering::Relaxed);
    // A fresh texture means the old probe result no longer applies.
    DEPTH_MODE.store(0, Ordering::Relaxed);
    DEPTH_PROBE_ATTEMPTS.store(0, Ordering::Relaxed);
}

/// Publish a depth source for the resolve: the sample texture, its SRV, its
/// dimensions and format. Used by the ReShade-style path (`reshade_depth.rs`),
/// which selects the depth-stencil statistically instead of by candidate order;
/// the classic `probe_depth` keeps its own inline updates. `tex` gets an owned
/// reference here, so the resolve can dereference it after the game releases it.
///
/// # Safety
/// `tex` and `srv` must be valid, live COM objects.
pub(crate) unsafe fn publish_depth_source(tex: *mut c_void, srv: *mut c_void, w: u32, h: u32, fmt: u32) {
    release(DEPTH_TEX.swap(qi(tex, &IID_ID3D11_RESOURCE), Ordering::Relaxed));
    release(DEPTH_SRV.swap(srv, Ordering::Relaxed));
    DEPTH_W.store(w, Ordering::Relaxed);
    DEPTH_H.store(h, Ordering::Relaxed);
    DEPTH_FMT.store(fmt, Ordering::Relaxed);
    DEPTH_MODE.store(2, Ordering::Relaxed);
    DEPTH_PROBE_ATTEMPTS.store(0, Ordering::Relaxed);
}

/// Diagnostic split for the black-frame bug. With the resolve enabled the frame
/// comes out black, and the halves that could cause it are the copy path, the
/// state save/restore and the shader's temporal math. Env vars, all read once:
///
///   `FC3_TAA_PASS=1`  run the full resolve draw but force history weight 0, so
///                   the shader reduces to `lerp(cur, hist, 0) == cur`. Still
///                   exercises copy-in, every state change and the copy-back.
///   `FC3_TAA_BLIT=1`  copy the back buffer into the mirror and straight back
///                   again, touching no pipeline state and drawing nothing.
///   `FC3_TAA_RB=1`    log the mean of every byte lane of three resources on a few
///                   sampled frames: the mirror after copy-in, the render target
///                   after the draw, and the back buffer after copy-back.
///
/// PASS black => the copy or the state save/restore is at fault.
/// BLIT black => `CopyResource` against the swapchain back buffer is at fault.
/// Both clean => the temporal math (history, clamp, blend) is at fault.
///
/// The readback is the decisive one: a screenshot cannot tell "the copy never
/// landed" from "the shader produced black", but the mean of the mirror's bytes
/// can. All-zero mirror mean with a visible game frame means `CopyResource` is not
/// bringing the back buffer's pixels into our texture at all.
fn diag_pass() -> bool {
    crate::cfg::diag_pass()
}

fn diag_blit() -> bool {
    crate::cfg::diag_blit()
}

/// Structural bisection for the present-path fault. When `FC3_TAA_NOSTATE=1`,
/// `save_state` is not called at all and both `restore_state` calls are skipped, so
/// nothing between those two points runs. A crash that disappears here lives in
/// that pair; one that survives is somewhere earlier in `on_present`.
/// Known cost: the game's pipeline state is left as our resolve left it, which is
/// fine for answering "does it still crash" and wrong for judging rendering.
fn nostate() -> bool {
    crate::cfg::nostate()
}

fn diag_readback() -> bool {
    crate::cfg::diag_readback()
}

/// Dump the depth resource's raw bytes instead of reading it through the SRV.
///
/// The grayscale diagnostic showed the SRV reads 1.0 across the whole in-world frame,
/// which has two causes that call for opposite fixes: the resource genuinely holds the
/// cleared value and is never written, or it is written and the typeless view does not
/// expose the depth bits. `CopyResource` into a staging texture of the same format and
/// reading the bytes bypasses the SRV, the sampler and the shader, so it separates them.
fn diag_rawdepth() -> bool {
    crate::cfg::diag_rawdepth()
}

/// Snapshot depth immediately before the game clears it.
///
/// Every present-time probe found the depth resources uniform. That says the depth
/// is gone by the time Present runs; it does not say it was never alive. This is the
/// interception point that separates the two.
#[must_use]
pub fn diag_clear() -> bool {
    crate::cfg::diag_clear()
}

/// Pre-clear snapshots are armed by F10 rather than by frame number. The operator
/// cannot reliably time a press to a frame, and the frame arithmetic needed to align
/// a clear with a present is easy to get off by one. Arming a countdown instead means
/// "capture the next N clears", which is what the question actually needs.
pub(crate) static CLEAR_BURST: AtomicU32 = AtomicU32::new(0);
const CLEAR_BURST_LEN: u32 = 40;

/// Called from the F10 marker thread. Each press re-arms, so several bursts can be
/// taken across a session.
pub fn arm_clear_burst() {
    CLEAR_BURST.store(CLEAR_BURST_LEN, Ordering::Relaxed);
    log::info!(
        "### CLEAR BURST ARMED — next {CLEAR_BURST_LEN} depth clears snapshotted"
    );
}

/// Depth-rejection threshold, `gResolve.y`. The shader rejects history whose depth
/// differs by more than this fraction of the current depth. A large value disables
/// rejection, which matters for one test: with rejection on, a *wrong* reprojection
/// samples depth from the wrong place, gets rejected, and falls back to the current
/// frame — so a broken reprojection looks clean and the test proves nothing.
fn depth_threshold() -> f32 {
    crate::cfg::depth_threshold()
}

/// History blend weight. Shipping default is 0.0: without a verified reprojection
/// any accumulation smears. `FC3_TAA_HW=<float>` raises it for a test run, which is
/// the only way to exercise the temporal path — the shader gates the reprojection
/// on `gResolve.w` and blends by `gResolve.x`, and neither was ever non-zero.
fn history_weight() -> f32 {
    crate::cfg::history_weight()
}

/// Which isolation shader to draw, if any. `FC3_TAA_DIAG=const` paints the back
/// buffer solid magenta (does a draw write anything at all?); `=pass` blits the
/// mirror through Texture2D.Load with no sampler/CB/history (does the copy chain
/// and RT binding work?). Unset or any other value means the real TAA resolve.
fn diag_mode() -> &'static str {
    crate::cfg::diag_mode()
}



/// The frames to read back, from the shared cfg (seeded from `FC3_TAA_RBFRAMES`,
/// comma-separated, or the default spread; the HUD can edit the list at runtime).
///
/// The default list only reaches frame 299, which in-game is a couple of seconds in —
/// the splash screen, not the world. A diagnostic that asks about in-world state needs
/// frames thousands of presents out, and guessing one exact frame number is fragile
/// because boot length varies. A spread covers splash and world in a single run.
///
/// Readback stalls the pipeline, so it is bounded and spread out: the first few
/// resolves show whether anything ever lands, later ones show whether it survives
/// accumulation. Callers gate on `diag_readback()` first, so the small per-call
/// allocation only happens when readback is on.
/// Frame at which a HUD-triggered readback window opens, and the value readback
/// had when it was last checked. The compiled default list only reaches the splash
/// screen, so ticking "Render-resource readback" in the world has to produce data
/// without frame numbers being typed into six HUD fields.
static RB_ARM_AT: AtomicU32 = AtomicU32::new(0);
static RB_ARM_WAS: AtomicU32 = AtomicU32::new(0);

fn rb_wanted(n: u32) -> bool {
    if crate::cfg::rb_frames().contains(&n) {
        return true;
    }
    let at = RB_ARM_AT.load(Ordering::Relaxed);
    if at == 0 {
        return false;
    }
    // Three short windows after arming, not a continuous run: readback stalls the
    // pipeline, and three moments answer "is it alive, is it stable, does it
    // survive accumulation" without stalling every frame for two hundred of them.
    let d = n.wrapping_sub(at);
    d <= 2 || (120..=122).contains(&d) || (240..=242).contains(&d)
}

/// Log every distinct swapchain pointer that reaches us. If the game creates more
/// than one and we hook a secondary one, the resolve would run against a surface
/// that never reaches the screen, which would look exactly like a broken resolve.
fn note_swapchain(swapchain: *mut c_void) {
    static SEEN: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    let ptr = swapchain as usize;
    if !seen.contains(&ptr) {
        seen.push(ptr);
        log::info!("taa: swapchain #{} obj={ptr:#x}", seen.len());
    }
}

/// The pause state itself lives in the shared section (camera.rs `OFF_TAA_OFF`), because
/// the jitter patcher and the resolve sit on different hook paths and must not disagree
/// about it. Kept apart from ENABLED, whose value is also what the startup log reports,
/// so that line cannot come to lie about how the run was launched.
///
/// What stays local is the request to clear history on resume: the clear has to happen
/// on the render thread, and only the resolve runs there, so a local flag is the
/// right scope for it.
static CLEAR_REQUESTED: AtomicU32 = AtomicU32::new(0);

#[must_use]
pub fn runtime_paused() -> bool {
    crate::camera::taa_paused()
}

// ---------------------------------------------------------------------------
// HUD status reads.
//
// The HUD shows what the resolve actually believes right now, so these are plain
// snapshots of the same atomics the resolve writes. They are read from the Present
// thread between the resolve and the original Present, which is the one point where
// every value below is coherent for the frame just drawn.
// ---------------------------------------------------------------------------

/// Resolves completed so far. Stored as n+1 when present #n finishes, so this is
/// the number of the next resolve, not the last one.
pub fn resolve_count() -> u32 {
    RESOLVES.load(Ordering::Relaxed)
}

pub fn history_valid() -> bool {
    HIST_VALID.load(Ordering::Relaxed)
}

/// `DEPTH_MODE`: 0 undecided, 1 no usable depth, 2 usable. Kept as the raw number
/// plus a name so the HUD can show both without re-deriving the mapping.
pub fn depth_mode() -> u32 {
    DEPTH_MODE.load(Ordering::Relaxed)
}

#[must_use]
pub fn depth_mode_name() -> &'static str {
    match depth_mode() {
        2 => "usable",
        1 => "none",
        _ => "undecided",
    }
}

pub fn back_size() -> (u32, u32) {
    (
        BACK_W.load(Ordering::Relaxed),
        BACK_H.load(Ordering::Relaxed),
    )
}

pub fn camera_stale() -> bool {
    CAM_STALE.load(Ordering::Relaxed)
}

/// Flip the runtime pause. Returns the new paused state.
pub fn toggle_runtime() -> bool {
    let paused = crate::camera::toggle_taa_paused();
    // Resuming onto history written before the pause would blend two different
    // renderings, so ask for a clear rather than letting it converge from stale data.
    if !paused {
        CLEAR_REQUESTED.store(1, Ordering::Relaxed);
    }
    log::info!(
        "taa: runtime toggle -> TAA {}",
        if paused { "OFF (F9)" } else { "ON (F9)" }
    );
    paused
}

#[must_use]
pub fn enabled() -> bool {
    env_enabled() && !runtime_paused()
}

fn env_enabled() -> bool {
    // The value is live (HUD-settable); the explanatory line is still logged once
    // so the log format tools parse stays stable.
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let on = crate::cfg::taa_enabled();
    if !LOGGED.swap(true, Ordering::Relaxed) {
        let mode = if diag_blit() {
            "BLIT (copy-only)"
        } else if diag_pass() {
            "PASS (history weight forced to 0)"
        } else {
            "FULL"
        };
        log::info!(
            "taa: FC3_TAA={} -> resolve pass {} [mode={}] readback={}",
            if on { "1" } else { "0" },
            if on { "ENABLED" } else { "disabled (default)" },
            mode,
            diag_readback()
        );
    }
    on
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(crate) unsafe fn vt(obj: *mut c_void) -> *mut *mut c_void {
    *obj.cast::<*mut *mut c_void>()
}

/// Crashlog resolve-span marker: logs "resolve begin" on construction and
/// "resolve end" on drop, so every early return in `on_present` still closes the
/// span and the trace shows how far each frame's resolve got. Returns None when
/// the trace is off, so a disabled build pays nothing beyond the check.
struct ResolveSpan;

impl ResolveSpan {
    fn new() -> Option<ResolveSpan> {
        if !crate::crashlog::enabled() {
            return None;
        }
        crate::crashlog::line(format!(
            "resolve begin sc_resolves={}",
            RESOLVES.load(Ordering::Relaxed)
        ));
        Some(ResolveSpan)
    }
}

impl Drop for ResolveSpan {
    fn drop(&mut self) {
        crate::crashlog::line("resolve end");
    }
}

pub(crate) unsafe fn release(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let f: ReleaseFn = std::mem::transmute(*vt(p).add(OBJ_RELEASE));
    f(p);
}

/// Owns one COM reference and releases it exactly once when it leaves scope.
/// `on_present` has many early returns between taking the back buffer and
/// copying back over it, so releasing per path would be easy to get wrong in
/// either direction; a guard makes "once, on every path" structural. Deliberately
/// holds the reference until the function returns: the copies that read and write
/// the surface must all happen while it is alive.
struct OwnedRef(*mut c_void);

/// A COM reference that is allowed to live in a `static`. Raw pointers are not
/// `Sync`, so the depth enumeration list needs an explicit wrapper to say that
/// this particular pointer is only ever touched under its mutex.
#[derive(Clone, Copy)]
pub(crate) struct SyncPtr(pub *mut c_void);

unsafe impl Send for SyncPtr {}
unsafe impl Sync for SyncPtr {}

impl Drop for OwnedRef {
    fn drop(&mut self) {
        unsafe {
            release(self.0);
        }
    }
}

pub(crate) unsafe fn qi(obj: *mut c_void, iid: &Guid) -> *mut c_void {
    if obj.is_null() {
        return std::ptr::null_mut();
    }
    let f: QiFn = std::mem::transmute(*vt(obj));
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = f(obj, iid, &raw mut out);
    if hr != 0 || out.is_null() {
        std::ptr::null_mut()
    } else {
        out
    }
}

fn hr_name(hr: HRESULT) -> String {
    format!("{hr:#010x}")
}

// ---------------------------------------------------------------------------
// One-time object creation.
// ---------------------------------------------------------------------------

unsafe fn create_shaders(dev: *mut c_void) -> bool {
    let fvs: CreateShaderFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_VS));
    let fps: CreateShaderFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_PS));
    let nulls: [*mut c_void; 1] = [std::ptr::null_mut()];

    let mut vs = std::ptr::null_mut();
    let hr = fvs(dev, VS_DEPTH.as_ptr(), VS_DEPTH.len(), nulls.as_ptr(), &raw mut vs);
    log::info!("taa: CreateVertexShader(depth) hr={} {}", hr_name(hr), if vs.is_null() { "null" } else { "ok" });
    if hr != 0 || vs.is_null() {
        return false;
    }
    VS_DEPTH_OBJ.store(vs, Ordering::Relaxed);

    let mut ps = std::ptr::null_mut();
    let hr = fps(dev, PS_DEPTH.as_ptr(), PS_DEPTH.len(), nulls.as_ptr(), &raw mut ps);
    log::info!("taa: CreatePixelShader(depth) hr={} {}", hr_name(hr), if ps.is_null() { "null" } else { "ok" });
    if hr != 0 || ps.is_null() {
        return false;
    }
    PS_DEPTH_OBJ.store(ps, Ordering::Relaxed);

    let mut vs = std::ptr::null_mut();
    let hr = fvs(dev, VS_NODEPTH.as_ptr(), VS_NODEPTH.len(), nulls.as_ptr(), &raw mut vs);
    if hr != 0 || vs.is_null() {
        log::info!("taa: CreateVertexShader(nodepth) hr={}", hr_name(hr));
        return false;
    }
    VS_NODEPTH_OBJ.store(vs, Ordering::Relaxed);

    let mut ps = std::ptr::null_mut();
    let hr = fps(dev, PS_NODEPTH.as_ptr(), PS_NODEPTH.len(), nulls.as_ptr(), &raw mut ps);
    log::info!("taa: CreatePixelShader(nodepth) hr={}", hr_name(hr));
    if hr != 0 || ps.is_null() {
        return false;
    }
    PS_NODEPTH_OBJ.store(ps, Ordering::Relaxed);

    create_diag_shaders(dev);
    true
}

/// Diagnostic shaders are optional: if one fails to create, the real resolve is
/// still usable and the diag mode simply falls back to it. So this never makes
/// `create_shaders` fail.
unsafe fn create_diag_shaders(dev: *mut c_void) {
    let fvs: CreateShaderFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_VS));
    let fps: CreateShaderFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_PS));
    let nulls: [*mut c_void; 1] = [std::ptr::null_mut()];

    for (name, blob_vs, blob_ps, slot_vs, slot_ps) in [
        ("diagconst", DIAG_CONST_VS, DIAG_CONST_PS, &DIAG_CONST_VS_OBJ, &DIAG_CONST_PS_OBJ),
        ("diagpass", DIAG_PASS_VS, DIAG_PASS_PS, &DIAG_PASS_VS_OBJ, &DIAG_PASS_PS_OBJ),
        ("diagvb", DIAG_VB_VS, DIAG_VB_PS, &DIAG_VB_VS_OBJ, &DIAG_VB_PS_OBJ),
    ] {
        let mut vs = std::ptr::null_mut();
        let hr = fvs(dev, blob_vs.as_ptr(), blob_vs.len(), nulls.as_ptr(), &raw mut vs);
        if hr != 0 || vs.is_null() {
            log::info!("taa: {} VS hr={} null={}", name, hr_name(hr), vs.is_null());
        } else {
            slot_vs.store(vs, Ordering::Relaxed);
        }

        let mut ps = std::ptr::null_mut();
        let hr = fps(dev, blob_ps.as_ptr(), blob_ps.len(), nulls.as_ptr(), &raw mut ps);
        if hr != 0 || ps.is_null() {
            log::info!("taa: {} PS hr={} null={}", name, hr_name(hr), ps.is_null());
        } else {
            slot_ps.store(ps, Ordering::Relaxed);
        }
    }
    log::info!(
        "taa: diag shaders vs=({},{},{}) ps=({},{})",
        !DIAG_CONST_VS_OBJ.load(Ordering::Relaxed).is_null(),
        !DIAG_PASS_VS_OBJ.load(Ordering::Relaxed).is_null(),
        !DIAG_VB_VS_OBJ.load(Ordering::Relaxed).is_null(),
        !DIAG_CONST_PS_OBJ.load(Ordering::Relaxed).is_null(),
        !DIAG_PASS_PS_OBJ.load(Ordering::Relaxed).is_null()
    );

    create_diag_vb(dev);
}

/// Vertex buffer + input layout for the DIAG=vb isolation mode: the same
/// fullscreen triangle as diagconst, but with the corners fetched as a POS
/// attribute instead of generated from `SV_VertexID`.
///
/// The input signature is taken from the diagvb VS bytecode itself. An earlier
/// attempt built a layout from a 64-byte all-zero dummy blob, which produced a
/// zero-element signature and crashed the driver on the following draw; using
/// the real bytecode is what the API asks for and cannot mismatch.
#[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
unsafe fn create_diag_vb(dev: *mut c_void) {
    // (-1,-1) (3,-1) (-1,3) as R32G32_FLOAT — the oversized triangle that covers
    // all of [-1,1]^2, identical to the SV_VertexID version's output.
    const CORNERS: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
    const STRIDE: u32 = 8;
    static POS_NAME: &[u8] = b"POS\0";

    let fbuf: CreateBufferFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_BUFFER));
    let bdesc = BufferDesc {
        byte_width: std::mem::size_of_val(&CORNERS) as u32,
        usage: USAGE_DYNAMIC,
        bind_flags: BIND_VERTEX_BUFFER,
        cpu_access_flags: CPU_ACCESS_WRITE,
        misc_flags: 0,
        structure_byte_stride: 0,
    };
    let mut vb = std::ptr::null_mut();
    // pInitialData stays null: an earlier driver build crashed inside CreateBuffer
    // when a 24-byte initial-data blob was passed. The vertices go up through Map
    // instead, which is the path the constant buffer already proves works.
    let hr = fbuf(dev, &raw const bdesc, std::ptr::null(), &raw mut vb);
    log::info!(
        "taa: CreateBuffer(diagvb {} bytes vertex, dynamic) hr={} obj={:p}",
        bdesc.byte_width,
        hr_name(hr),
        vb
    );
    if hr != 0 || vb.is_null() {
        return;
    }

    let mut ctx = std::ptr::null_mut();
    let f_get_ctx: GetImmediateContextFn =
        std::mem::transmute(*vt(dev).add(DEV_GET_IMMEDIATE_CONTEXT));
    f_get_ctx(dev, &raw mut ctx);
    // Map writes a full D3D11_MAPPED_SUBRESOURCE (12 bytes on i686) into its
    // last argument; handing it a pointer to a bare 4-byte local overflows
    // into the neighbouring stack slots (this is what corrupted `ctx` and
    // crashed the diagnostic build). Pass the struct itself.
    let mut msr = MappedSubresource {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    if ctx.is_null() {
        log::info!("taa: diagvb: no immediate context, vertices left uninitialised");
        return;
    }
    let f_map: MapFn = std::mem::transmute(*vt(ctx).add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(CTX_UNMAP));
    let hr = f_map(
        ctx,
        vb,
        0,
        MAP_WRITE_DISCARD,
        0,
        std::ptr::addr_of_mut!(msr).cast::<c_void>(),
    );
    if hr == 0 && !msr.data.is_null() {
        std::ptr::copy_nonoverlapping(
            CORNERS.as_ptr(),
            msr.data.cast::<f32>(),
            std::mem::size_of_val(&CORNERS),
        );
        f_unmap(ctx, vb, 0);
        log::info!(
            "taa: diagvb vertices uploaded hr=0x0 data={:p}",
            msr.data
        );
    } else {
        log::info!(
            "taa: diagvb Map(hr={}) data={:p} — vertices left uninitialised",
            hr_name(hr),
            msr.data
        );
        return;
    }
    DIAG_VB_BUF.store(vb, Ordering::Relaxed);

    let element = InputElementDesc {
        semantic_name: POS_NAME.as_ptr().cast::<i8>(),
        semantic_index: 0,
        format: FMT_R32G32_FLOAT,
        input_slot: 0,
        aligned_byte_offset: 0,
        input_slot_class: 0, // D3D11_INPUT_PER_VERTEX_DATA
        instance_data_step_rate: 0,
    };
    let fil: CreateIlFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_INPUT_LAYOUT));
    let mut il = std::ptr::null_mut();
    let hr = fil(
        dev,
        &raw const element,
        1,
        DIAG_VB_VS.as_ptr(),
        DIAG_VB_VS.len(),
        &raw mut il,
    );
    log::info!(
        "taa: CreateInputLayout(POS/R32G32_FLOAT stride {}) hr={} obj={:p}",
        STRIDE,
        hr_name(hr),
        il
    );
    if hr == 0 && !il.is_null() {
        DIAG_VB_IL.store(il, Ordering::Relaxed);
    }
}

#[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
unsafe fn create_state_objects(dev: *mut c_void) -> bool {
    let fs: CreateSamplerFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SAMPLER));
    let sdesc = SamplerDesc {
        filter: FILTER_MIN_MAG_MIP_POINT,
        address_u: ADDRESS_CLAMP,
        address_v: ADDRESS_CLAMP,
        address_w: ADDRESS_CLAMP,
        mip_lod_bias: 0.0,
        max_anisotropy: 1,
        comparison_func: 0,
        border_color: [0.0; 4],
        min_lod: -f32::from_bits(0x7f7f_ffff), // -FLT_MAX
        max_lod: f32::from_bits(0x7f7f_ffff),  // FLT_MAX
    };
    let mut sampler = std::ptr::null_mut();
    let hr = fs(dev, &raw const sdesc, &raw mut sampler);
    log::info!("taa: CreateSamplerState hr={}", hr_name(hr));
    if hr != 0 || sampler.is_null() {
        return false;
    }
    SAMPLER.store(sampler, Ordering::Relaxed);

    // Same descriptor with the fully-linear filter. MinLOD becomes 0: the point sampler
    // tolerates -FLT_MAX because it never computes an LOD, and a filtering sampler that
    // does has no use for a negative one.
    //
    // Best-effort on purpose. If this fails the resolve still works -- it just samples
    // history at the point sampler instead -- so aborting the whole init here would trade
    // a quality regression for a dead mod. Logged loudly either way.
    let mut ldesc = sdesc;
    ldesc.filter = FILTER_MIN_MAG_MIP_LINEAR;
    ldesc.min_lod = 0.0;
    let mut sampler_lin = std::ptr::null_mut();
    let hr = fs(dev, &raw const ldesc, &raw mut sampler_lin);
    log::info!("taa: CreateSamplerState(linear) hr={}", hr_name(hr));
    if hr == 0 && !sampler_lin.is_null() {
        SAMPLER_LINEAR.store(sampler_lin, Ordering::Relaxed);
    } else {
        SAMPLER_LINEAR.store(sampler, Ordering::Relaxed);
        log::warn!("taa: WARNING linear history sampler unavailable; history falls back to point");
    }

    // Cull NONE: the fullscreen triangle is wound clockwise on screen, and with
    // culling on it would be back-facing and disappear.
    let frs: CreateRsFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_RS));
    let rdesc = RasterizerDesc {
        fill_mode: FILL_SOLID,
        cull_mode: CULL_NONE,
        front_counter_clockwise: 1,
        depth_clip_enable: 1,
        multisample_enable: 0,
        antialiased_line_enable: 0,
        ..Default::default()
    };
    let mut rs = std::ptr::null_mut();
    let hr = frs(dev, &raw const rdesc, &raw mut rs);
    log::info!("taa: CreateRasterizerState(cull=none) hr={}", hr_name(hr));
    if hr != 0 || rs.is_null() {
        return false;
    }
    RS_CULL_NONE.store(rs, Ordering::Relaxed);

    // Dynamic constant buffer for TaaParams (192 bytes).
    let fbuf: CreateBufferFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_BUFFER));
    let bdesc = BufferDesc {
        byte_width: std::mem::size_of::<TaaParams>() as u32,
        usage: USAGE_DYNAMIC,
        bind_flags: BIND_CONSTANT_BUFFER,
        cpu_access_flags: CPU_ACCESS_WRITE,
        misc_flags: 0,
        structure_byte_stride: 0,
    };
    let mut cb = std::ptr::null_mut();
    let hr = fbuf(dev, &raw const bdesc, std::ptr::null_mut(), &raw mut cb);
    log::info!(
        "taa: CreateBuffer(cb {} bytes) hr={}",
        bdesc.byte_width,
        hr_name(hr)
    );
    if hr != 0 || cb.is_null() {
        return false;
    }
    CB.store(cb, Ordering::Relaxed);
    true
}

/// Try to get an SRV of the game's depth texture. Only TYPELESS depth formats
/// can be read back, so this usually fails for a plain `D24_UNORM_S8_UINT` or
/// `D32_FLOAT` buffer — that is expected, not an error.
unsafe fn probe_depth(dev: *mut c_void, bw: u32, bh: u32) {
    if DEPTH_MODE.load(Ordering::Relaxed) != 0 {
        return;
    }
    // The pre-clear capture is preferred: the game's own depth texture reads cleared
    // by the time Present runs, because the engine clears it a second time after the
    // scene has written to it.
    let using_capture =
        CAPTURED.load(Ordering::Relaxed) != 0 && !CAPTURE_TEX.load(Ordering::Relaxed).is_null();
    // Depth source selection: capture first (same-frame copy), then the held
    // candidate, then every registered candidate; the first back-buffer-shaped one
    // wins. Choosing on the most recent candidate alone is order-dependent -- FC3
    // creates a half-resolution helper depth last under some loads, and the probe
    // then called the whole run unusable while back-buffer-shaped candidates sat
    // registered in DEPTH_ALL (2026-12-10 cold-start matrix: depth=undecided for
    // every frame while 20 shaped candidates existed). DEPTH_ALL entries carry
    // owned references, so the pointers stay valid for the probe to dereference.
    let mut cands: Vec<(*mut c_void, u32, u32)> = Vec::new();
    if using_capture {
        let t = CAPTURE_TEX.load(Ordering::Relaxed);
        cands.push((t, CAPTURE_W.load(Ordering::Relaxed), CAPTURE_H.load(Ordering::Relaxed)));
    }
    cands.push((
        DEPTH_TEX.load(Ordering::Relaxed),
        DEPTH_W.load(Ordering::Relaxed),
        DEPTH_H.load(Ordering::Relaxed),
    ));
    if let Some(m) = DEPTH_ALL.get() {
        for c in m.lock().unwrap().iter() {
            cands.push((c.1.0, c.3, c.4));
        }
    }
    let tex: *mut c_void = if let Some((t, _, _)) = cands.iter().find(|(_, w, h)| *w == bw && *h == bh) { *t } else {
        // No shaped candidate yet: keep the old single-source accounting so the
        // null budget and the size-mismatch log behave exactly as before.
        let t = if using_capture {
            CAPTURE_TEX.load(Ordering::Relaxed)
        } else {
            DEPTH_TEX.load(Ordering::Relaxed)
        };
        if t.is_null() {
            // The game has not created a depth texture yet (menu screens often do
            // not). Try again on a later present, up to a bounded budget.
            let n = DEPTH_PROBE_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
            if n + 1 == DEPTH_PROBE_BUDGET {
                log::info!("taa: no depth-stencil texture after 30 presents; jitter-only variant");
                DEPTH_MODE.store(1, Ordering::Relaxed);
            }
            return;
        }
        let (dw, dh) = if using_capture {
            (CAPTURE_W.load(Ordering::Relaxed), CAPTURE_H.load(Ordering::Relaxed))
        } else {
            (DEPTH_W.load(Ordering::Relaxed), DEPTH_H.load(Ordering::Relaxed))
        };
        if SKIP_LOGGED.load(Ordering::Relaxed) < 5 {
            log::info!(
                "taa: depth {dw}x{dh} != back buffer {bw}x{bh}; not using it this frame"
            );
        }
        return;
    };
    // A depth buffer that is not the size of the back buffer cannot reproject onto
    // it. Note that this does NOT latch DEPTH_MODE: the game may still be creating
    // the real one, and note_depth_texture resets the mode when it does.

    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    // R24_UNORM_X8_TYPELESS is the compatible SRV view of a typeless D24S8 buffer,
    // which is the shape most games create depth in. D24_UNORM_S8_UINT is kept last
    // as a cheap no-op probe, not as a substitute for it.
    let tried_formats = [
        FMT_R32_FLOAT,
        FMT_R24_UNORM_X8_TYPELESS,
        FMT_R32_UINT,
        FMT_D32_FLOAT,
        FMT_D24_UNORM_S8_UINT,
    ];

    for &fmt in &tried_formats {
        let desc = SrvDesc {
            format: fmt,
            view_dimension: SRV_DIM_TEXTURE2D,
            most_detailed_mip: 0,
            mip_levels: u32::MAX,
            ..Default::default()
        };
        let mut srv = std::ptr::null_mut();
        let hr = fsrv(dev, tex, &raw const desc, &raw mut srv);
        log::info!("taa: depth SRV probe fmt={fmt} hr={}", hr_name(hr));
        if hr == 0 && !srv.is_null() {
            DEPTH_SRV.store(srv, Ordering::Relaxed);
            DEPTH_MODE.store(2, Ordering::Relaxed);
            log::info!(
                "taa: depth reprojection AVAILABLE via SRV format {fmt} src={} tex={:p} {}x{}",
                if using_capture { "capture" } else { "live" },
                tex,
                bw,
                bh
            );
            return;
        }
    }
    log::info!("taa: depth buffer is not SRV-readable; falling back to the jitter-only variant");
    DEPTH_MODE.store(1, Ordering::Relaxed);
}

unsafe fn ensure_init(dev: *mut c_void) -> bool {
    if READY.load(Ordering::Relaxed) != 0 {
        return true;
    }
    if INIT_TRIED.swap(1, Ordering::Relaxed) != 0 {
        return false;
    }
    log::info!("taa: initialising resolve pass");
    if !create_shaders(dev) {
        log::info!("taa: shader creation failed; resolve disabled");
        return false;
    }
    if !create_state_objects(dev) {
        log::info!("taa: state object creation failed; resolve disabled");
        return false;
    }
    if diag_readback() {
        map_selftest(dev);
    }
    READY.store(1, Ordering::Relaxed);
    log::info!("taa: resolve pass initialised");
    true
}

// ---------------------------------------------------------------------------
// History buffers.
// ---------------------------------------------------------------------------

unsafe fn ensure_history(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
    let cw = HIST_W.load(Ordering::Relaxed);
    let ch = HIST_H.load(Ordering::Relaxed);
    let cf = HIST_FMT.load(Ordering::Relaxed);
    // Both the texture and its view must exist: a failed creation can leave the
    // texture stored with a null RTV, and the release loop at the top of the
    // retry cleans that up. Dimensions are only stored on full success, so a
    // half-built pair can never satisfy this guard.
    if cw == w
        && ch == h
        && cf == fmt
        && !HIST_TEX[0].load(Ordering::Relaxed).is_null()
        && !HIST_RTV[0].load(Ordering::Relaxed).is_null()
        && !HIST_SRV[0].load(Ordering::Relaxed).is_null()
    {
        return true;
    }
    log::info!(
        "taa: (re)creating history buffers {w}x{h} fmt={fmt} (was {cw}x{ch} fmt={cf})"
    );

    for i in 0..2 {
        release(HIST_RTV[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
        release(HIST_SRV[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
        release(HIST_TEX[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
    }
    // The parity index refers to these textures; the new pair is cleared below,
    // so start from slot 0 rather than reading a stale parity.
    HIST_INDEX.store(0, Ordering::Relaxed);

    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let frtv: CreateRtvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_RTV));
    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));

    let desc = Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_DEFAULT,
        bind_flags: BIND_RENDER_TARGET | BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };

    for i in 0..2 {
        let mut tex = std::ptr::null_mut();
        let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut tex);
        if hr != 0 || tex.is_null() {
            log::info!("taa: CreateTexture2D(history {i}) hr={}", hr_name(hr));
            return false;
        }
        HIST_TEX[i].store(tex, Ordering::Relaxed);

        let mut rtv = std::ptr::null_mut();
        let rdesc = RtvDesc {
            format: FMT_UNKNOWN,
            view_dimension: RTV_DIM_TEXTURE2D,
            ..Default::default()
        };
        let hr = frtv(dev, tex, &raw const rdesc, &raw mut rtv);
        if hr != 0 || rtv.is_null() {
            log::info!("taa: CreateRenderTargetView(history {i}) hr={}", hr_name(hr));
            return false;
        }
        HIST_RTV[i].store(rtv, Ordering::Relaxed);

        let mut srv = std::ptr::null_mut();
        let sdesc = SrvDesc {
            format: FMT_UNKNOWN,
            view_dimension: SRV_DIM_TEXTURE2D,
            most_detailed_mip: 0,
            mip_levels: u32::MAX,
            ..Default::default()
        };
        let hr = fsrv(dev, tex, &raw const sdesc, &raw mut srv);
        if hr != 0 || srv.is_null() {
            log::info!("taa: CreateSRV(history {i}) hr={}", hr_name(hr));
            return false;
        }
        HIST_SRV[i].store(srv, Ordering::Relaxed);
    }

    HIST_W.store(w, Ordering::Relaxed);
    HIST_H.store(h, Ordering::Relaxed);
    HIST_FMT.store(fmt, Ordering::Relaxed);

    // Deferred, not done here. `clear_history` binds its own render targets and leaves the
    // OM target null, and `ensure_history` runs before `save_state` in `on_present`, so
    // clearing here would have `save_state` snapshot the nulled OM and `restore_state`
    // put the nulled state back over the game's. Requested instead, and performed after
    // the snapshot so the ordinary restore repairs it.
    HIST_CLEAR_PENDING.store(true, Ordering::Relaxed);
    true
}

/// Clear both history buffers. Render thread only.
unsafe fn clear_history() {
    let ctx = crate::CTX.load(Ordering::Relaxed);
    if ctx.is_null() {
        return;
    }
    let fclear: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32) =
        std::mem::transmute(*vt(ctx).add(50));
    let fset_rt: OmRtFn = std::mem::transmute(*vt(ctx).add(CTX_OM_RT));
    let zero = [0.0f32; 4];
    // RTV goes in the render-target array, not the depth-stencil argument:
    // OMSetRenderTargets(NumViewports, ppRenderTargetViews, pDepthStencilView).
    // An earlier version passed the history RTV as the DSV, which briefly
    // bound a colour view where a depth view belongs while it was cleared.
    for cell in &HIST_RTV {
        let rtv = cell.load(Ordering::Relaxed);
        let rtvs: [*mut c_void; 1] = [rtv];
        fset_rt(ctx, 1, rtvs.as_ptr(), std::ptr::null_mut());
        fclear(ctx, rtv, zero.as_ptr());
    }
    let null_rt: [*mut c_void; 1] = [std::ptr::null_mut()];
    fset_rt(ctx, 1, null_rt.as_ptr(), std::ptr::null_mut());
    // HIST_COPY_TEX is SRV-only, so it cannot be cleared through a render target. Propagate
    // the clear into it by copying from the slot just cleared above, or a pause/reset would
    // leave the history the shader samples holding the pre-pause frame.
    seed_hist_copy(ctx);
    // The buffers now hold cleared black, which is not history. `upload_params` holds the
    // next frame at weight 0 rather than blending it in.
    HIST_VALID.store(false, Ordering::Relaxed);
    log::info!("taa: history buffers cleared");
}

/// Copy the freshly-cleared ping-pong slot 0 into the SRV-only history texture. Render thread
/// only. No-op when either texture is absent, which is the case before the gate's texture
/// exists and after a release.
unsafe fn seed_hist_copy(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let dst = HIST_COPY_TEX.load(Ordering::Relaxed);
    let src = HIST_TEX[0].load(Ordering::Relaxed);
    if dst.is_null() || src.is_null() {
        return;
    }
    let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    f_copy(ctx, dst, src);
}

/// Make sure we have an SRV-able mirror of the swapchain's back buffer and
/// return it, so the resolve shader can sample the current frame.
///
/// We cannot make an SRV of the back buffer itself. The swapchain creates its
/// buffers with `D3D11_BIND_RENDER_TARGET` only and no `D3D11_BIND_SHADER_RESOURCE`,
/// and `CreateShaderResourceView` validates the bind flags, so it answers
/// `E_INVALIDARG` (0x80070057) however correct the view descriptor is. The
/// history textures here use a byte-identical descriptor and succeed, which is
/// what isolates the cause to the resource rather than the descriptor.
///
/// So we own the source instead: a plain texture carrying the SRV bind flag,
/// copied into from the back buffer once per frame. The copy is a full-screen
/// blit, which is negligible next to the scene render it is protecting.
unsafe fn ensure_source(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
    let tex = SRC_TEX.load(Ordering::Relaxed);
    if !tex.is_null()
        && SRC_W.load(Ordering::Relaxed) == w
        && SRC_H.load(Ordering::Relaxed) == h
        && SRC_FMT.load(Ordering::Relaxed) == fmt
        && !SRC_SRV.load(Ordering::Relaxed).is_null()
    {
        return true;
    }

    release(SRC_SRV.swap(std::ptr::null_mut(), Ordering::Relaxed));
    release(SRC_TEX.swap(std::ptr::null_mut(), Ordering::Relaxed));

    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));

    let desc = Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_DEFAULT,
        bind_flags: BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let mut new_tex = std::ptr::null_mut();
    let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    if hr != 0 || new_tex.is_null() {
        log::info!("taa: CreateTexture2D(source) hr={}", hr_name(hr));
        return false;
    }
    SRC_TEX.store(new_tex, Ordering::Relaxed);

    let sdesc = SrvDesc {
        format: FMT_UNKNOWN,
        view_dimension: SRV_DIM_TEXTURE2D,
        most_detailed_mip: 0,
        mip_levels: u32::MAX,
        ..Default::default()
    };
    let mut srv = std::ptr::null_mut();
    let hr = fsrv(dev, new_tex, &raw const sdesc, &raw mut srv);
    if hr != 0 || srv.is_null() {
        log::info!("taa: CreateSRV(source) hr={}", hr_name(hr));
        return false;
    }
    SRC_SRV.store(srv, Ordering::Relaxed);

    SRC_W.store(w, Ordering::Relaxed);
    SRC_H.store(h, Ordering::Relaxed);
    SRC_FMT.store(fmt, Ordering::Relaxed);
    log::info!("taa: source mirror {w}x{h} fmt={fmt}");
    true
}

/// The mod-3 raw-frame ring for the cyclic accumulation. `BIND_SHADER_RESOURCE` only (never
/// a render target), byte-identical descriptor to the source mirror; released and
/// recreated whenever size/format change, matching `ensure_source`'s invalidation.
unsafe fn ensure_ring(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
    if RING_W.load(Ordering::Relaxed) == w
        && RING_H.load(Ordering::Relaxed) == h
        && RING_FMT.load(Ordering::Relaxed) == fmt
        && !RING_TEX[0].load(Ordering::Relaxed).is_null()
    {
        return true;
    }
    for i in 0..3 {
        release(RING_SRV[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
        release(RING_TEX[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
    }
    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let desc = Tex2DDesc {
        width: w, height: h, mip_levels: 1, array_size: 1, format: fmt,
        sample_count: 1, sample_quality: 0, usage: USAGE_DEFAULT,
        bind_flags: BIND_SHADER_RESOURCE, cpu_access_flags: 0, misc_flags: 0,
    };
    let sdesc = SrvDesc {
        format: FMT_UNKNOWN,
        view_dimension: SRV_DIM_TEXTURE2D,
        most_detailed_mip: 0,
        mip_levels: u32::MAX,
        ..Default::default()
    };
    for i in 0..3 {
        let mut t = std::ptr::null_mut();
        let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut t);
        if hr != 0 || t.is_null() {
            log::info!("taa: CreateTexture2D(ring{i}) hr={}", hr_name(hr));
            return false;
        }
        RING_TEX[i].store(t, Ordering::Relaxed);
        let mut s = std::ptr::null_mut();
        let hr = fsrv(dev, t, &raw const sdesc, &raw mut s);
        if hr != 0 || s.is_null() {
            log::info!("taa: CreateSRV(ring{i}) hr={}", hr_name(hr));
            return false;
        }
        RING_SRV[i].store(s, Ordering::Relaxed);
    }
    RING_W.store(w, Ordering::Relaxed);
    RING_H.store(h, Ordering::Relaxed);
    RING_FMT.store(fmt, Ordering::Relaxed);
    log::info!("taa: cyclic ring {w}x{h} fmt={fmt}");
    true
}

/// Push this present's previous-frame view-projection (transposed) into the ring history,
/// newest first, so `VP_HIST`[0..3] describes frames k-1, k-2, k-3.
fn push_vp_hist(vp_prev: &[[f32; 4]; 4]) {
    let t = transpose_for_hlsl(*vp_prev);
    let mut h = VP_HIST
        .get_or_init(|| Mutex::new([identity(), identity(), identity()]))
        .lock()
        .unwrap();
    h[2] = h[1];
    h[1] = h[0];
    h[0] = t;
}

fn cyclic_enabled() -> bool {
    crate::cfg::cyclic()
}

/// The SRV-only texture that carries history when `FC3_TAA_HISTCOPY` is on. Created
/// with `BIND_SHADER_RESOURCE` alone, so it can never be bound as a render target and the
/// driver never has to reconcile a write with a read of the same resource.
unsafe fn ensure_hist_copy(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
    let tex = HIST_COPY_TEX.load(Ordering::Relaxed);
    if !tex.is_null()
        && HIST_COPY_W.load(Ordering::Relaxed) == w
        && HIST_COPY_H.load(Ordering::Relaxed) == h
        && HIST_COPY_FMT.load(Ordering::Relaxed) == fmt
        && !HIST_COPY_SRV.load(Ordering::Relaxed).is_null()
    {
        return true;
    }

    release(HIST_COPY_SRV.swap(std::ptr::null_mut(), Ordering::Relaxed));
    release(HIST_COPY_TEX.swap(std::ptr::null_mut(), Ordering::Relaxed));

    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));

    let desc = Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_DEFAULT,
        bind_flags: BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let mut new_tex = std::ptr::null_mut();
    let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    if hr != 0 || new_tex.is_null() {
        log::info!("taa: CreateTexture2D(histcopy) hr={}", hr_name(hr));
        return false;
    }
    HIST_COPY_TEX.store(new_tex, Ordering::Relaxed);

    let sdesc = SrvDesc {
        format: FMT_UNKNOWN,
        view_dimension: SRV_DIM_TEXTURE2D,
        most_detailed_mip: 0,
        mip_levels: u32::MAX,
        ..Default::default()
    };
    let mut srv = std::ptr::null_mut();
    let hr = fsrv(dev, new_tex, &raw const sdesc, &raw mut srv);
    if hr != 0 || srv.is_null() {
        log::info!("taa: CreateSRV(histcopy) hr={}", hr_name(hr));
        return false;
    }
    HIST_COPY_SRV.store(srv, Ordering::Relaxed);
    // Defined contents before the first resolve samples it. The ping-pong pair was
    // cleared by ensure_history earlier in this same resolve, so this seeds zeros
    // rather than whatever VRAM the allocation happened to reuse.
    seed_hist_copy(crate::CTX.load(Ordering::Relaxed));

    HIST_COPY_W.store(w, Ordering::Relaxed);
    HIST_COPY_H.store(h, Ordering::Relaxed);
    HIST_COPY_FMT.store(fmt, Ordering::Relaxed);
    if !HIST_COPY_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!(
            "taa: histcopy SRV-only history {w}x{h} fmt={fmt} tex={new_tex:p} srv={srv:p}"
        );
    }
    true
}

/// Map a tiny texture two different ways and report both HRESULTs.
///
/// Readback on the real staging texture answers `E_INVALIDARG` for both
/// `D3D11_MAP_READ` and `D3D11_MAP_READ_WRITE` even though `GetDesc` confirms a valid
/// `USAGE_STAGING` descriptor, and Map's vtable slot and signature are both
/// verified against d3d11.h. So the question is no longer "is my call right" but
/// "which kind of texture can this device map at all". A 4x4 `USAGE_STAGING`
/// texture and a 4x4 `USAGE_DEFAULT` texture with `CPU_ACCESS_READ` separate those
/// two answers without touching the game.
unsafe fn map_selftest(dev: *mut c_void) {
    let mut ctx = std::ptr::null_mut();
    let f_get_ctx: GetImmediateContextFn =
        std::mem::transmute(*vt(dev).add(DEV_GET_IMMEDIATE_CONTEXT));
    f_get_ctx(dev, &raw mut ctx);
    if ctx.is_null() {
        log::info!("taa: [maptest] no immediate context");
        return;
    }

    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let v = vt(ctx);
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));

    for (name, usage, cpu) in [
        ("staging", USAGE_STAGING, 0u32),
        ("default+cpu_read", USAGE_DEFAULT, CPU_ACCESS_READ),
        ("default+no_cpu", USAGE_DEFAULT, 0),
    ] {
        let desc = Tex2DDesc {
            width: 4,
            height: 4,
            mip_levels: 1,
            array_size: 1,
            format: FMT_R8G8B8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage,
            bind_flags: 0,
            cpu_access_flags: cpu,
            misc_flags: 0,
        };
        let mut tex = std::ptr::null_mut();
        let chr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut tex);
        if chr != 0 || tex.is_null() {
            log::info!(
                "taa: [maptest] {name} CreateTexture2D hr={}",
                hr_name(chr)
            );
            continue;
        }
        let mut msr = MappedSubresource {
            data: std::ptr::null_mut(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        let mhr = f_map(
            ctx,
            tex,
            0,
            MAP_READ,
            0,
            (&raw mut msr).cast::<c_void>(),
        );
        log::info!(
            "taa: [maptest] {name} create=0x0 Map(READ) hr={} data={} pitch={}",
            hr_name(mhr),
            if msr.data.is_null() {
                "null".to_string()
            } else {
                format!("{:?}", msr.data)
            },
            msr.row_pitch
        );
        if mhr == 0 && !msr.data.is_null() {
            f_unmap(ctx, tex, 0);
        }
        release(tex);
    }
}

/// Ground-truth CPU dump (diagnostics only, `FC3_TAA_S58CAP)`: copy `tex` through
/// a staging texture in its own format and write the raw bytes to a .bin next
/// to the format meta, for offline inspection. The distinct/dominant statistics
/// proved not trustworthy enough to judge capture content by themselves, so the
/// bytes go to disk and get looked at.
unsafe fn dump_tex_bin(
    dev: *mut c_void,
    ctx: *mut c_void,
    tex: *mut c_void,
    w: u32,
    h: u32,
    fmt: u32,
    name: &str,
) {
    let dir = std::env::var("FC3_TAA_DUMPDIR")
        .unwrap_or_else(|_| "C:\\vibedev\\fc3_taa\\evidence\\s76_dump".to_string());
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if !ensure_staging(dev, w, h, fmt) {
        log::info!("taa: [dump] {name} staging unavailable");
        return;
    }
    let staging = STAGING_TEX.load(Ordering::Relaxed);
    let v = vt(ctx);
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    f_copy(ctx, staging, tex);
    let mut msr = MappedSubresource {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));
    let hr = f_map(
        ctx,
        staging,
        0,
        MAP_READ,
        0,
        (&raw mut msr).cast::<c_void>(),
    );
    if hr != 0 || msr.data.is_null() {
        log::info!("taa: [dump] {name} map hr={}", hr_name(hr));
        return;
    }
    let pitch = msr.row_pitch as usize;
    let len = pitch * h as usize;
    // Page-check before reading, same class as the probe guard in readback_stats.
    if !crate::region_readable(msr.data as usize, len) {
        log::info!(
            "taa: [dump] {name} mapped region not readable (data={:p} len={len})",
            msr.data
        );
        f_unmap(ctx, staging, 0);
        return;
    }
    let bytes = std::slice::from_raw_parts(msr.data as *const u8, len);
    let path = format!("{dir}\\{name}.bin");
    match std::fs::write(&path, bytes) {
        Ok(()) => log::info!(
            "taa: [dump] {name} {w}x{h} fmt={fmt} pitch={pitch} -> {path}"
        ),
        Err(e) => log::info!("taa: [dump] {name} write failed: {e}"),
    }
    // The read must finish before the mapping goes away: Unmap first leaves
    // `bytes` pointing at decommitted memory (use-after-unmap on i686).
    f_unmap(ctx, staging, 0);
}

static DUMP_TICK: AtomicU32 = AtomicU32::new(0);

// --- capture-overwrite attribution (diagnostics only, FC3_TAA_S58CAP) -----------
//
// The CPU dump proved the copy lands but not what the resolve later samples.
// These statics attribute a slot-content change to a specific copy event: every
// copy into the slot queues a small async checkpoint copy right behind it (same
// queue position), and the checkpoints are mapped once at the next Present,
// after all of the frame's copies have executed. No stall lands on the capture
// path itself.
static CAP_EVENT_SEQ: AtomicU32 = AtomicU32::new(0);
static SMALL_RING_TICK: AtomicU32 = AtomicU32::new(0);
/// Number of checkpoint slots in the ring; more copies per frame than this would
/// alias, so the ring depth is logged alongside.
const SMALL_RING: usize = 8;
static SMALL_TEX: OnceLock<Vec<AtomicPtr<c_void>>> = OnceLock::new();

/// One small staging texture for checkpoint `idx`, created on first use.
unsafe fn small_stage(dev: *mut c_void, idx: usize) -> *mut c_void {
    let ring = SMALL_TEX.get_or_init(|| {
        (0..SMALL_RING)
            .map(|_| AtomicPtr::new(std::ptr::null_mut()))
            .collect()
    });
    let t = ring[idx].load(Ordering::Relaxed);
    if !t.is_null() {
        return t;
    }
    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let desc = Tex2DDesc {
        width: 64,
        height: 36,
        mip_levels: 1,
        array_size: 1,
        format: FMT_R24G8_TYPELESS,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_STAGING,
        bind_flags: 0,
        cpu_access_flags: CPU_ACCESS_READ,
        misc_flags: 0,
    };
    let mut new_tex = std::ptr::null_mut();
    let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    if hr != 0 || new_tex.is_null() {
        log::info!("taa: [capseq] small stage {idx} create hr={}", hr_name(hr));
        return std::ptr::null_mut();
    }
    ring[idx].store(new_tex, Ordering::Relaxed);
    new_tex
}

/// Distinct 24-bit depth values over a mapped small checkpoint, for the
/// per-event content report.
fn small_distinct(bytes: &[u8], pitch: usize, w: usize, h: usize) -> usize {
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for row in bytes.chunks(pitch).take(h) {
        for px in row[..w * 4].chunks_exact(4) {
            seen.insert((u32::from(px[0])) | ((u32::from(px[1])) << 8) | ((u32::from(px[2])) << 16));
        }
    }
    seen.len()
}

/// A `USAGE_STAGING` texture matching `fmt` at `w`x`h`, for readback only.
unsafe fn ensure_staging(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
    let tex = STAGING_TEX.load(Ordering::Relaxed);
    if !tex.is_null()
        && STAGING_W.load(Ordering::Relaxed) == w
        && STAGING_H.load(Ordering::Relaxed) == h
        && STAGING_FMT.load(Ordering::Relaxed) == fmt
    {
        return true;
    }

    release(STAGING_TEX.swap(std::ptr::null_mut(), Ordering::Relaxed));
    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let mut desc = Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_STAGING,
        bind_flags: 0,
        cpu_access_flags: CPU_ACCESS_READ,
        misc_flags: 0,
    };
    let mut new_tex = std::ptr::null_mut();
    let mut hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    if hr != 0 || new_tex.is_null() {
        // Whether a USAGE_STAGING texture may carry CPU_ACCESS_READ is not settled
        // by the docs we have locally, so ask the device: retry without it and log
        // both HRESULTs. The next run's log then answers it instead of a guess.
        log::info!(
            "taa: [rb] staging with CPU_ACCESS_READ rejected hr={}, retrying cpu=0",
            hr_name(hr)
        );
        desc.cpu_access_flags = 0;
        new_tex = std::ptr::null_mut();
        hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    }
    if hr != 0 || new_tex.is_null() {
        log::info!(
            "taa: [rb] CreateTexture2D(staging) hr={}",
            hr_name(hr)
        );
        return false;
    }
    STAGING_TEX.store(new_tex, Ordering::Relaxed);
    STAGING_W.store(w, Ordering::Relaxed);
    STAGING_H.store(h, Ordering::Relaxed);
    STAGING_FMT.store(fmt, Ordering::Relaxed);
    log::info!(
        "taa: [rb] staging texture {w}x{h} fmt={fmt}"
    );
    true
}

/// Copy `tex` into the staging texture and log the mean and maximum of each of
/// its four byte lanes.
///
/// This exists because `CopyResource` returns void: a normal return proves nothing
/// about whether pixels moved. A frame that looks black on screen can only be
/// localised by reading bytes — an all-zero mirror while the game is visibly
/// rendering means the copy never landed, while a non-zero mirror with a black
/// frame means the draw did.
/// What a staging readback says about a buffer's *contents*, as opposed to its
/// geometry. `dominant` is the largest run of identical pixels among the sampled
/// ones: a cleared or untouched buffer is one run, a written one is many. That
/// single number is what lets the capture choose a depth attachment by content
/// instead of by which one happened to unbind last.
#[derive(Clone, Copy)]
pub struct ProbeVerdict {
    pub sampled: u64,
    pub dominant: u32,
    pub distinct: usize,
    pub nz: u64,
    pub total: u64,
}

impl ProbeVerdict {
    /// True when the buffer holds a written depth field rather than a clear value.
    ///
    /// Two tests, because either alone misfires. A clear value repeats, so the
    /// distinct count collapses; but a buffer that is 98% sky still passes the
    /// distinct test while carrying almost no information, so the share of pixels
    /// that differ from the mode has to clear a floor too. Measured in-world, a
    /// real 1280x720 scene depth read 70648 distinct values with 46% off-mode,
    /// while cleared attachments read 1 or 2 distinct values.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]  // pixel counts are far below 2^53, exact in f64
    pub fn writes_depth(&self) -> bool {
        if self.sampled == 0 || self.distinct < DEPTH_MIN_DISTINCT {
            return false;
        }
        let off = (self.sampled - u64::from(self.dominant)) as f64 / self.sampled as f64;
        off >= 0.02
    }
}

/// Fewest distinct pixel values a buffer may hold and still be called written.
/// A cleared depth-stencil is one value; a nearly cleared one is two or three.
const DEPTH_MIN_DISTINCT: usize = 32;

/// Ceiling on distinct words recorded per probe histogram (`hist` and `reg_hist`).
/// On i686 an uncapped histogram is an address-space bomb: a 2560x1440 probe
/// samples ~737k pixels and can grow a hashbrown table toward 10-20 MB per call,
/// several calls per second — the allocation-failure abort class documented at
/// `crate::RES_MAP_CAP` (rust_oom / int 29h, dumps 8456/17792 era). Verdict-safe:
/// a buffer that reaches 16384 distinct values is far past `DEPTH_MIN_DISTINCT`
/// and overwhelmingly written, so the cap only turns `distinct` into a lower
/// bound and freezes `dominant` — which can only push the off-mode share up,
/// never flip a written verdict to uniform or vice versa. Capped buffers keep
/// exact `sampled`/`nz`/spatial counts; only the distinct tallies saturate.
const PROBE_HIST_CAP: usize = 16384;

/// Rate-limit for the VAD detail on guard fires (`describe_unreadable` allocates).
static UNREADABLE_LOGGED: AtomicU32 = AtomicU32::new(0);

#[allow(clippy::many_single_char_names)]  // w/h are conventional width/height; short names in the dense readback loop
#[allow(clippy::cast_sign_loss)]  // qi is a literal quad index in 0..=3
#[allow(clippy::cast_precision_loss)]  // pixel counts are far below 2^53, exact in f64
#[allow(clippy::cast_possible_truncation)]  // i686 indices fit u32; channel means bounded 0..255
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]  // diagnostic readback with distinct stats per dimension; splitting would be a restructure
unsafe fn readback_stats(
    dev: *mut c_void,
    ctx: *mut c_void,
    tex: *mut c_void,
    w: u32,
    h: u32,
    fmt: u32,
    label: &str,
    frame: u32,
) -> Option<ProbeVerdict> {
    cl!("readback begin label={label} tex={:p} {}x{} fmt={fmt} frame={frame}", tex, w, h);
    if !ensure_staging(dev, w, h, fmt) {
        cl!("readback staging-failed label={label} {}x{} fmt={}", w, h, fmt);
        return None;
    }
    let staging = STAGING_TEX.load(Ordering::Relaxed);
    let v = vt(ctx);
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    f_copy(ctx, staging, tex);

    let mut msr = MappedSubresource {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));

    // Echo what the staging texture actually ended up as, and try both readable
    // map types. Map answered E_INVALIDARG for D3D11_MAP_READ on a texture we
    // created USAGE_STAGING, and CopyResource returns void so there is no other
    // way to tell a bad descriptor from a bad map type.
    let mut sdesc = Tex2DDesc::default();
    let f_tex_desc: TexGetDescFn = std::mem::transmute(*vt(staging).add(TEX_GET_DESC));
    f_tex_desc(staging, &raw mut sdesc);
    log::info!(
        "taa: [rb] staging desc {}x{} fmt={} usage={} bind={:#x} cpu={:#x} misc={:#x}",
        sdesc.width,
        sdesc.height,
        sdesc.format,
        sdesc.usage,
        sdesc.bind_flags,
        sdesc.cpu_access_flags,
        sdesc.misc_flags
    );

    let mut hr = f_map(
        ctx,
        staging,
        0,
        MAP_READ,
        0,
        (&raw mut msr).cast::<c_void>(),
    );
    if hr != 0 || msr.data.is_null() {
        let hr_read = hr;
        msr = MappedSubresource {
            data: std::ptr::null_mut(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        hr = f_map(
            ctx,
            staging,
            0,
            MAP_READ_WRITE,
            0,
            (&raw mut msr).cast::<c_void>(),
        );
        log::info!(
            "taa: [rb] {label} Map(READ) hr={} Map(READ_WRITE) hr={}",
            hr_name(hr_read),
            hr_name(hr)
        );
    }
    // Crashlog: the readback's outcome — HRESULT and mapped geometry — on every
    // attempt, success or failure, so a failed probe is attributable.
    cl!("readback map label={label} hr={hr:#x} row_pitch={} staging={}x{} data={:p} frame={frame}",
        msr.row_pitch, sdesc.width, sdesc.height, msr.data);
    if hr != 0 || msr.data.is_null() {
        log::info!(
            "taa: [rb] {label} unmappable frame={frame}",
        );
        return None;
    }

    let stride = (w as usize) * 4;
    let pitch = msr.row_pitch as usize;
    let rows = h as usize;
    if pitch < stride || msr.data.is_null() {
        log::info!(
            "taa: [rb] {label} frame={frame} unusable pitch={pitch} stride={stride}"
        );
        f_unmap(ctx, staging, 0);
        return None;
    }
    let len = pitch * rows;
    // On i686 a Map can answer success over a region that is not fully committed
    // or readable (address-space pressure; the scan then faults at the commit
    // cliff — dump farcry3_d3d11.exe.17792.dmp died mid-scan at a page-aligned
    // mapped address). Same guard class as the camera reads: check pages before
    // any read touches them, and skip the probe instead of dying.
    if !crate::region_readable(msr.data as usize, len) {
        cl!("readback unreadable label={label} frame={frame} data={:p} len={len}", msr.data);
        let k = UNREADABLE_LOGGED.fetch_add(1, Ordering::Relaxed);
        let vad = if k < 8 {
            format!(" vad=[{}]", crate::describe_unreadable(msr.data as usize, len))
        } else {
            String::new()
        };
        log::info!(
            "taa: [rb] {label} frame={frame} mapped region not fully readable (data={:p} pitch={pitch} rows={rows}){vad} — probe skipped",
            msr.data
        );
        f_unmap(ctx, staging, 0);
        return None;
    }
    let bytes = std::slice::from_raw_parts(msr.data as *const u8, len);

    let mut sum = [0u64; 4];
    let mut max = [0u8; 4];
    // Pixel geometry, not just colour statistics. A mean that is exactly max/4
    // says a quarter of the pixels are painted, but not *which* quarter, and
    // that distinction decides between rasteriser state (one quadrant), the copy
    // chain (a band, or a stride problem) and geometry (scattered).
    let mut nz: u64 = 0;
    let mut min_row = h;
    let mut max_row = 0u32;
    let mut min_col = w;
    let mut max_col = 0u32;
    let mut quads = [0u64; 4]; // TL, TR, BL, BR
    // Uniformity sample: every 5th pixel, keyed by its packed word. Depth-stencil
    // bytes are little-endian here (a far clear reads 0xFFFFFFFF in all four lanes
    // and an untouched buffer reads zero), so the word is comparable across frames
    // without knowing which lane holds which depth bits.
    let mut hist: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    // Spatial report: the same every-fifth-pixel stride, keyed by (region, word) so
    // each region gets its own distinct count and its own mode. The question this
    // answers is spatial, not global: a whole-buffer verdict says "written", but the
    // open defect is that the band above the horizon — where the distant ridges are
    // drawn — carries nothing in the captured attachment. Eight regions: four row
    // bands by quarter height (r0 = top quarter, the sky band; r1 = the horizon/ridge
    // band; r2, r3 below) times two column halves. For a buffer that carries ridge
    // depth, r0/r1 show distinct values and off-mode pixels; a cleared or ridge-free
    // buffer reads one value and ~0% off-mode there.
    let mut reg_hist: std::collections::HashMap<u64, u32> = std::collections::HashMap::new();
    let mut reg_sampled = [0u64; 8];
    let mut sampled: u64 = 0;
    let mut idx: u64 = 0;
    for (row_i, row) in bytes.chunks(pitch).enumerate() {
        let r = row_i as u32;
        for (col_i, px) in row[..stride].chunks_exact(4).enumerate() {
            let c = col_i as u32;
            let mut painted = false;
            // Walk every pixel but histogram every fifth, and count only the
            // histogrammed ones. Both counters matter: using the running total as
            // the stride made the histogram hold a single entry and read every
            // attachment as uniform, and using the total as the divisor made every
            // cleared attachment look written.
            if idx.is_multiple_of(5) {
                let word = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                if hist.len() < PROBE_HIST_CAP {
                    *hist.entry(word).or_insert(0) += 1;
                }
                sampled += 1;
                let band = if r < h / 4 {
                    0
                } else if r < h / 2 {
                    1
                } else if r < h * 3 / 4 {
                    2
                } else {
                    3
                };
                let reg = (band * 2 + u64::from(c >= w / 2)) as usize;
                reg_sampled[reg] += 1;
                if reg_hist.len() < PROBE_HIST_CAP {
                    *reg_hist.entry(((reg as u64) << 32) | u64::from(word)).or_insert(0) += 1;
                }
            }
            idx += 1;
            for (lane, &b) in px.iter().enumerate() {
                sum[lane] += u64::from(b);
                if b > max[lane] {
                    max[lane] = b;
                }
                if b != 0 {
                    painted = true;
                }
            }
            if painted {
                nz += 1;
                if r < min_row {
                    min_row = r;
                }
                if r > max_row {
                    max_row = r;
                }
                if c < min_col {
                    min_col = c;
                }
                if c > max_col {
                    max_col = c;
                }
                let qi = if r < h / 2 {
                    i32::from(c >= w / 2)
                } else if c < w / 2 {
                    2
                } else {
                    3
                };
                quads[qi as usize] += 1;
            }
        }
    }
    f_unmap(ctx, staging, 0);

    // sum[lane] holds one byte per *pixel* for that lane, so the divisor is the
    // pixel count. It used to be w*h*4 (bytes across all four lanes), which made
    // every mean read as exactly max/4 and looked like only a quarter of the
    // pixels were painted. The pixel geometry below is the ground truth.
    let count = (u64::from(w) * u64::from(h)).max(1);
    let mean = [
        (sum[0] / count) as u32,
        (sum[1] / count) as u32,
        (sum[2] / count) as u32,
        (sum[3] / count) as u32,
    ];
    // Lane order follows the format's byte layout; fmt 87 is B8G8R8A8_UNORM, so
    // lane 0 is blue and lane 3 is alpha.
    log::info!(
        "taa: [rb] {label} frame={frame} {}x{} fmt={} pitch={pitch} \
         mean=({},{},{},{}) max=({},{},{},{})",
        w,
        h,
        fmt,
        mean[0], mean[1], mean[2], mean[3],
        max[0], max[1], max[2], max[3]
    );
    let total = u64::from(w) * u64::from(h).max(1);
    let bbox = if nz == 0 {
        "none".to_string()
    } else {
        format!(
            "rows {min_row}..={max_row} cols {min_col}..={max_col}"
        )
    };
    log::info!(
        "taa: [rb] {label} frame={frame} painted={nz}/{total} ({:.1}%) bbox={} quads=TL:{} TR:{} BL:{} BR:{}",
        (nz as f64) * 100.0 / (total as f64),
        bbox,
        quads[0], quads[1], quads[2], quads[3]
    );
    let dominant = hist.values().max().copied().unwrap_or(0);
    let mut reg_distinct = [0u32; 8];
    let mut reg_dom = [0u32; 8];
    for (&key, &cnt) in &reg_hist {
        let reg = (key >> 32) as usize;
        reg_distinct[reg] += 1;
        if cnt > reg_dom[reg] {
            reg_dom[reg] = cnt;
        }
    }
    let mut spat = String::new();
    for reg in 0..8usize {
        let s = reg_sampled[reg];
        let off = if s == 0 {
            0.0
        } else {
            (s - u64::from(reg_dom[reg])) as f64 * 100.0 / s as f64
        };
        let _ = write!(
            spat,
            " b{}{}:d={},off={:.1}%",
            reg / 2,
            if reg % 2 == 0 { 'L' } else { 'R' },
            reg_distinct[reg],
            off
        );
    }
    log::info!("taa: [spatial] {label} frame={frame} bands:{spat}");
    Some(ProbeVerdict {
        sampled,
        dominant,
        distinct: hist.len(),
        nz,
        total,
    })
}

/// Count the rejection-reason map (SHOWDEPTH=5) and log the histogram.
///
/// The shader paints every pixel with the colour of its first rejection reason, so the
/// buckets are mutually exclusive and reconcile against the pixel count. That is the
/// whole point: an accept/reject tally cannot tell "no depth" from "off screen", and
/// those two need opposite fixes.
///
/// Byte-exact matching against pure primaries, not a nearest-colour search: the resolve
/// runs with blending disabled (`OMSetBlendState` is passed a null state), so a written
/// pixel is exactly the colour the shader returned and 8-bit rounding cannot merge two
/// reasons. Anything matching no reason is reported as `unmatched` rather than folded
/// into a bucket, which is what keeps an undrawn render target from being misread as
/// "every pixel is sky".
///
/// Reads `tex` (the resolve's render target, after the copy-back has already read it)
/// through a same-format staging copy. Same bounded, delayed, mapped-once readback the
/// other diagnostics use -- no synchronous per-pixel work in the render path.
#[allow(clippy::many_single_char_names)]  // w/h conventional dimensions; r/g/b are conventional color components
#[allow(clippy::cast_precision_loss)]  // pixel counts are far below 2^53, exact in f64
unsafe fn readback_reason_hist(
    dev: *mut c_void,
    ctx: *mut c_void,
    tex: *mut c_void,
    w: u32,
    h: u32,
    fmt: u32,
    frame: u32,
) {
    // Reason colours, from ReasonColor in taa_resolve.hlsl, as (r, g, b).
    const NAMES: [&str; 9] = [
        "accept", "sky", "recon", "prevw", "oob", "prevsky", "depth", "skydir", "skyhit",
    ];
    const COLORS: [(u8, u8, u8); 9] = [
        (0, 255, 0),     // accept  green
        (0, 0, 0),       // sky     black
        (255, 0, 255),   // recon   magenta
        (255, 0, 0),     // prevw   red
        (0, 0, 255),     // oob     blue
        (0, 255, 255),   // prevsky cyan
        (255, 255, 0),   // depth   yellow
        (255, 255, 255), // skydir  white   -- sky accumulated, not rejected
        (255, 102, 0),   // skyhit  orange  -- sky direction landed on geometry
    ];
    if !ensure_staging(dev, w, h, fmt) {
        return;
    }
    let staging = STAGING_TEX.load(Ordering::Relaxed);
    let v = vt(ctx);
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    f_copy(ctx, staging, tex);

    let mut msr = MappedSubresource {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));
    let hr = f_map(
        ctx,
        staging,
        0,
        MAP_READ,
        0,
        (&raw mut msr).cast::<c_void>(),
    );
    if hr != 0 || msr.data.is_null() {
        log::info!("taa: [hist] frame={frame} Map(READ) hr={} — no histogram", hr_name(hr));
        return;
    }

    let stride = (w as usize) * 4;
    let pitch = msr.row_pitch as usize;
    let rows = h as usize;
    if pitch < stride {
        log::info!(
            "taa: [hist] frame={frame} unusable pitch={pitch} stride={stride}"
        );
        f_unmap(ctx, staging, 0);
        return;
    }
    let len = pitch * rows;
    if !crate::region_readable(msr.data as usize, len) {
        log::info!(
            "taa: [hist] frame={frame} mapped region not readable (data={:p} len={len}) — no histogram",
            msr.data
        );
        f_unmap(ctx, staging, 0);
        return;
    }
    let bytes = std::slice::from_raw_parts(msr.data as *const u8, len);

    // Byte order follows the format: 87 is B8G8R8A8_UNORM so lane 0 is blue, 28 is
    // R8G8B8A8_UNORM so lane 0 is red. Guessing either way would swap red and blue,
    // which is exactly the pair that separates R_PREVW from R_OOB.
    let (b_idx, r_idx) = match fmt {
        28 => (0usize, 2usize),
        _ => (2usize, 0usize),
    };

    let mut counts = [0u64; 9];
    let mut unmatched = 0u64;
    let mut first_other = [0u8; 3];
    let mut other_n = 0u64;

    for row in bytes.chunks(pitch).take(rows) {
        for px in row[..stride].chunks_exact(4) {
            let (r, g, b) = (px[r_idx], px[1], px[b_idx]);
            let mut hit = None;
            for (i, &(cr, cg, cb)) in COLORS.iter().enumerate() {
                if (r, g, b) == (cr, cg, cb) {
                    hit = Some(i);
                    break;
                }
            }
            if let Some(i) = hit { counts[i] += 1 } else {
                unmatched += 1;
                if other_n == 0 {
                    first_other = [r, g, b];
                }
                other_n += 1;
            }
        }
    }
    f_unmap(ctx, staging, 0);

    let total = (u64::from(w) * u64::from(h)).max(1);
    let parts: Vec<String> = NAMES
        .iter()
        .zip(counts.iter())
        .map(|(name, c)| format!("{}={}({:.1}%)", name, c, (*c as f64) * 100.0 / (total as f64)))
        .collect();
    log::info!(
        "taa: [hist] frame={frame} {}x{} fmt={} {} unmatched={} other={}x({},{},{}) total={}",
        w, h, fmt, parts.join(" "), unmatched, other_n,
        first_other[0], first_other[1], first_other[2], total
    );
}

/// Show the reason map instead of resolving. `FC3_TAA_SHOWDEPTH=5`.
fn show_reason_map() -> bool {
    crate::cfg::showdepth() > 4.5
}

/// The depth-reading diagnostic markers (`FC3_TAA_SHOWDEPTH` = 1 grayscale, 2
/// validity mask, 4 linearised depth, 5 rejection reason). These present a
/// marker and read live depth, but must NOT seed the marker into the TAA
/// ping-pong history (it would ghost back when the mode turns off), and they
/// want the depth capture kept fresh so the view is live, not a one-shot.
/// `SHOWDEPTH=3` (history-feedback pulse) is deliberately excluded: it exists to
/// show the marker decaying through history, so it feeds back and does not need
/// a live depth capture.
fn marker_depth_mode() -> bool {
    let sd = crate::cfg::showdepth();
    (sd > 0.5 && sd < 2.5) || sd > 3.5
}

/// Camera frame indices of the matrices the last upload used, for the `cam #N` line.
/// Recorded here rather than recomputed because `frame_index()` advances inside
/// `take_for_present`, so by the time the log line runs the index has already moved on.
static CAMF_CUR: AtomicU32 = AtomicU32::new(u32::MAX);
static CAMF_PREV: AtomicU32 = AtomicU32::new(u32::MAX);

// ---------------------------------------------------------------------------
// Saved pipeline state.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SavedState {
    rtvs: [*mut c_void; RT_SLOTS as usize],
    dsv: *mut c_void,
    blend: *mut c_void,
    blend_factor: [f32; 4],
    sample_mask: u32,
    ds_state: *mut c_void,
    stencil_ref: u32,
    rs_state: *mut c_void,
    viewports: [Viewport; RS_SLOTS as usize],
    num_viewports: u32,
    scissors: [ScissorRect; RS_SLOTS as usize],
    num_scissors: u32,
    topology: u32,
    il: *mut c_void,
    vb: *mut c_void,
    vb_stride: u32,
    vb_offset: u32,
    vs: *mut c_void,
    ps: *mut c_void,
    gs: *mut c_void,
    hs: *mut c_void,
    ds_shader: *mut c_void,
    ps_srvs: [*mut c_void; 16],
    ps_samplers: [*mut c_void; 16],
    ps_cbs: [*mut c_void; CB_SLOTS as usize],
    vs_cbs: [*mut c_void; CB_SLOTS as usize],
}

/// Step marker for `save_state`. The resolve died somewhere inside here with no
/// further log line, and every slot it touches is verified correct, so the only
/// way to tell "the call crashed" from "the call returned garbage" is to name
/// each one on the way through. Gated on `trace` because `save_state` runs every
/// frame and the log has a hard line budget.
unsafe fn step(trace: bool, tag: &str) {
    if trace {
        log::info!("taa: [save] {tag}");
        // stderr channel: the log file has stopped being trustworthy about the
        // crash site (adjacent markers vanish while the binary provably contains
        // them), so mirror the trace where an unbuffered stream records it.
        eprintln!("[save] {tag}");
    }
}

#[allow(clippy::similar_names, clippy::many_single_char_names)]  // bindings mirror D3D11 context-method abbreviations and SavedState fields
unsafe fn save_state(ctx: *mut c_void, trace: bool) -> SavedState {
    let mut s = SavedState::default();
    let v = vt(ctx);
    step(trace, "om_get_rt");
    let f_get_rt: GetOmRtFn = std::mem::transmute(*v.add(CTX_OM_GET_RT));
    // All eight slots. FC3 almost certainly binds one or two, but a proxy that
    // promises not to disturb the host pipeline cannot assume that: restoring a
    // shorter array would clear whatever occupied the rest.
    let mut r: [*mut c_void; RT_SLOTS as usize] = [std::ptr::null_mut(); RT_SLOTS as usize];
    let mut d: *mut c_void = std::ptr::null_mut();
    f_get_rt(ctx, RT_SLOTS, r.as_mut_ptr(), &raw mut d);
    s.rtvs = r;
    s.dsv = d;

    step(trace, "om_get_blend");
    let f_get_blend: GetOmBlendFn = std::mem::transmute(*v.add(CTX_OM_GET_BLEND));
    let mut b: *mut c_void = std::ptr::null_mut();
    let mut mask: u32 = 0;
    f_get_blend(ctx, &raw mut b, s.blend_factor.as_mut_ptr(), &raw mut mask);
    s.blend = b;
    s.sample_mask = mask;

    step(trace, "om_get_ds");
    let f_get_ds: GetOmDsFn = std::mem::transmute(*v.add(CTX_OM_GET_DS));
    let mut dss: *mut c_void = std::ptr::null_mut();
    f_get_ds(ctx, &raw mut dss, &raw mut s.stencil_ref);
    s.ds_state = dss;

    step(trace, "rs_get_state");
    let f_get_rs: GetRsFn = std::mem::transmute(*v.add(CTX_RS_GET_STATE));
    let mut rs: *mut c_void = std::ptr::null_mut();
    f_get_rs(ctx, &raw mut rs);
    s.rs_state = rs;

    step(trace, "rs_get_viewports");
    let f_get_vp: GetViewportsFn = std::mem::transmute(*v.add(CTX_RS_GET_VIEWPORTS));
    let mut n: u32 = RS_SLOTS;
    f_get_vp(ctx, &raw mut n, s.viewports.as_mut_ptr());
    s.num_viewports = n.min(RS_SLOTS);

    step(trace, "rs_get_scissors");
    let f_get_sc: GetScissorsFn = std::mem::transmute(*v.add(CTX_RS_GET_SCISSORS));
    let mut sn: u32 = RS_SLOTS;
    f_get_sc(ctx, &raw mut sn, s.scissors.as_mut_ptr());
    s.num_scissors = sn.min(RS_SLOTS);

    step(trace, "ia_get_vb0");
    // Slot 0 only, which is the slot the resolve overwrites in DIAG=vb mode.
    let f_get_vb: GetVbFn = std::mem::transmute(*v.add(CTX_IA_GET_VB));
    let mut vb: *mut c_void = std::ptr::null_mut();
    let mut vb_stride = 0u32;
    let mut vb_off = 0u32;
    f_get_vb(ctx, 0, 1, &raw mut vb, &raw mut vb_stride, &raw mut vb_off);
    s.vb = vb;
    s.vb_stride = vb_stride;
    s.vb_offset = vb_off;

    step(trace, "ia_get_topology");
    let f_get_topo: GetTopologyFn = std::mem::transmute(*v.add(CTX_IA_GET_TOPOLOGY));
    let mut t: u32 = 0;
    f_get_topo(ctx, &raw mut t);
    s.topology = t;

    step(trace, "ia_get_il");
    let f_get_il: GetIlFn = std::mem::transmute(*v.add(CTX_IA_GET_IL));
    let mut il: *mut c_void = std::ptr::null_mut();
    f_get_il(ctx, &raw mut il);
    s.il = il;

    step(trace, "vs_get_shader");
    let f_get_vs: GetShaderFn = std::mem::transmute(*v.add(CTX_VS_GET_SHADER));
    let mut vs: *mut c_void = std::ptr::null_mut();
    f_get_vs(ctx, &raw mut vs, std::ptr::null_mut(), std::ptr::null_mut());
    s.vs = vs;

    step(trace, "ps_get_shader");
    let f_get_ps: GetShaderFn = std::mem::transmute(*v.add(CTX_PS_GET_SHADER));
    let mut ps: *mut c_void = std::ptr::null_mut();
    f_get_ps(ctx, &raw mut ps, std::ptr::null_mut(), std::ptr::null_mut());
    s.ps = ps;

    // The resolve binds only VS and PS. Any of these the game had bound would
    // still run on our draw, so they are saved here, unbound before it, and
    // restored after. Their SRVs/samplers/constant buffers are deliberately left
    // alone: with no shader attached to the stage they are inert.
    step(trace, "gs_get_shader");
    let f_get_gs: GetShaderFn = std::mem::transmute(*v.add(CTX_GS_GET_SHADER));
    let mut gs: *mut c_void = std::ptr::null_mut();
    f_get_gs(ctx, &raw mut gs, std::ptr::null_mut(), std::ptr::null_mut());
    s.gs = gs;

    step(trace, "hs_get_shader");
    let f_get_hs: GetShaderFn = std::mem::transmute(*v.add(CTX_HS_GET_SHADER));
    let mut hs: *mut c_void = std::ptr::null_mut();
    f_get_hs(ctx, &raw mut hs, std::ptr::null_mut(), std::ptr::null_mut());
    s.hs = hs;

    step(trace, "ds_get_shader");
    let f_get_dsh: GetShaderFn = std::mem::transmute(*v.add(CTX_DS_GET_SHADER));
    let mut dsh: *mut c_void = std::ptr::null_mut();
    f_get_dsh(ctx, &raw mut dsh, std::ptr::null_mut(), std::ptr::null_mut());
    s.ds_shader = dsh;

    step(trace, "ps_get_srv");
    let f_get_srv: PsSrvFn = std::mem::transmute(*v.add(CTX_PS_GET_SRV));
    f_get_srv(ctx, 0, 16, s.ps_srvs.as_mut_ptr());

    step(trace, "ps_get_samplers");
    let f_get_samp: PsSamplersFn = std::mem::transmute(*v.add(CTX_PS_GET_SAMPLERS));
    f_get_samp(ctx, 0, 16, s.ps_samplers.as_mut_ptr());

    step(trace, "ps_get_cb");
    let f_get_pscb: PsCbFn = std::mem::transmute(*v.add(CTX_PS_GET_CB));
    f_get_pscb(ctx, 0, CB_SLOTS, s.ps_cbs.as_mut_ptr());

    // Slot 72, not 7: slot 7 is VSSetConstantBuffers, so reaching for it here
    // would *bind* CBVs over the game's instead of reading them back.
    // Slot 72 was once suspected of dying on return; that was a stale DLL, not
    // this call — see TAA_MOD_NOTES.md. Skipping it left VS CBVs null, so
    // restore_state unbound the game's buffers instead of rebinding them.
    step(trace, "vs_get_cb");
    let f_get_vscb: VsCbFn = std::mem::transmute(*v.add(CTX_VS_GET_CB));
    f_get_vscb(ctx, 0, CB_SLOTS, s.vs_cbs.as_mut_ptr());
    step(trace, "vs_get_cb.ret");
    s
}

#[allow(clippy::similar_names)]  // binding names deliberately mirror the D3D11 context methods they wrap
unsafe fn restore_state(ctx: *mut c_void, s: &SavedState) {
    let v = vt(ctx);
    let f_set_rt: OmRtFn = std::mem::transmute(*v.add(CTX_OM_RT));
    // All eight slots, matching the getter. Restoring fewer would silently clear
    // whatever the game had bound above the last restored slot.
    f_set_rt(ctx, RT_SLOTS, s.rtvs.as_ptr(), s.dsv);

    let f_blend: OmBlendFn = std::mem::transmute(*v.add(CTX_OM_BLEND));
    f_blend(ctx, s.blend, s.blend_factor.as_ptr(), s.sample_mask);

    let f_ds: OmDsFn = std::mem::transmute(*v.add(CTX_OM_DS));
    f_ds(ctx, s.ds_state, s.stencil_ref);

    let f_rs: RsStateFn = std::mem::transmute(*v.add(CTX_RS_STATE));
    f_rs(ctx, s.rs_state);

    let f_vp: ViewportsFn = std::mem::transmute(*v.add(CTX_RS_VIEWPORTS));
    f_vp(ctx, s.num_viewports, s.viewports.as_ptr());

    let f_sc: ScissorsFn = std::mem::transmute(*v.add(CTX_RS_SCISSORS));
    f_sc(ctx, s.num_scissors, s.scissors.as_ptr());

    let f_topo: TopologyFn = std::mem::transmute(*v.add(CTX_TOPOLOGY));
    f_topo(ctx, s.topology);

    // Only re-bind when the game actually had one: IASetInputLayout(NULL) crashed
    // the driver in earlier testing.
    if !s.il.is_null() {
        let f_il: SetIlFn = std::mem::transmute(*v.add(CTX_IA_SET_IL));
        f_il(ctx, s.il);
    }

    // Vertex buffer slot 0, which is the slot the resolve overwrites in DIAG=vb
    // mode. Unlike the input layout, IASetVertexBuffers(NULL) is routine and games
    // call it, so restore unconditionally -- an unbind is a legal, meaningful
    // value here. Flagged as an assumption in TAA_MOD_NOTES.md: the IL precedent
    // above shows the driver can be fragile about NULL binds.
    {
        let f_set_vb: SetVbFn = std::mem::transmute(*v.add(CTX_IA_SET_VB));
        let vbs: [*mut c_void; 1] = [s.vb];
        let stride: [u32; 1] = [s.vb_stride];
        let offset: [u32; 1] = [s.vb_offset];
        f_set_vb(ctx, 0, 1, vbs.as_ptr(), stride.as_ptr(), offset.as_ptr());
    }

    let f_vs: SetShaderFn = std::mem::transmute(*v.add(CTX_VS_SHADER));
    f_vs(ctx, s.vs, std::ptr::null_mut(), 0);

    let f_ps: SetShaderFn = std::mem::transmute(*v.add(CTX_PS_SHADER));
    f_ps(ctx, s.ps, std::ptr::null_mut(), 0);

    // Mirror the unbind done before the draw. Only stages the game actually had
    // bound are touched, so no NULL bind is issued on a stage that was already
    // empty -- the same caution as IASetInputLayout.
    if !s.gs.is_null() {
        let f_set_gs: SetShaderFn = std::mem::transmute(*v.add(CTX_GS_SHADER));
        f_set_gs(ctx, s.gs, std::ptr::null_mut(), 0);
    }
    if !s.hs.is_null() {
        let f_set_hs: SetShaderFn = std::mem::transmute(*v.add(CTX_HS_SHADER));
        f_set_hs(ctx, s.hs, std::ptr::null_mut(), 0);
    }
    if !s.ds_shader.is_null() {
        let f_set_dsh: SetShaderFn = std::mem::transmute(*v.add(CTX_DS_SHADER));
        f_set_dsh(ctx, s.ds_shader, std::ptr::null_mut(), 0);
    }

    let f_srv: PsSrvSetFn = std::mem::transmute(*v.add(CTX_PS_SRV));
    f_srv(ctx, 0, 16, s.ps_srvs.as_ptr());

    let f_samp: PsSamplersFn = std::mem::transmute(*v.add(CTX_PS_SAMPLERS));
    f_samp(ctx, 0, 16, s.ps_samplers.as_ptr());

    let f_pscb: PsCbFn = std::mem::transmute(*v.add(CTX_PS_CB));
    f_pscb(ctx, 0, CB_SLOTS, s.ps_cbs.as_ptr());

    let f_vscb: VsCbFn = std::mem::transmute(*v.add(CTX_VS_CB));
    f_vscb(ctx, 0, CB_SLOTS, s.vs_cbs.as_ptr());
}

// ---------------------------------------------------------------------------
// The resolve itself.
// ---------------------------------------------------------------------------

unsafe fn upload_params(ctx: *mut c_void, w: u32, h: u32, history_weight: f32) -> bool {
    // History feedback pulse (mode 3). The flag rides in jitter_cur.z, which the shader
    // never reads — only .xy reach the jitter maths.
    //
    // It repeats rather than firing once. At 120 FPS a single pulse decays over roughly
    // 17 frames, about 0.14 s: shorter than a screenshot round trip, so a one-shot marker
    // would be missed and "no marker seen" would prove nothing. Every 45 frames (~0.37 s)
    // gives a fresh pulse often enough to catch the fade across a burst of captures.
    static PULSE_N: AtomicU32 = AtomicU32::new(0);
    const PULSE_PERIOD: u32 = 45;
    let cb = CB.load(Ordering::Relaxed);
    if cb.is_null() {
        return false;
    }
    let f_map: MapFn = std::mem::transmute(*vt(ctx).add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(CTX_UNMAP));
    let mut data: *mut c_void = std::ptr::null_mut();
    let hr = f_map(
        ctx,
        cb,
        0,
        MAP_WRITE_DISCARD,
        0,
        std::ptr::addr_of_mut!(data).cast::<c_void>(),
    );
    if hr != 0 || data.is_null() {
        log::info!("taa: Map(cb) hr={}", hr_name(hr));
        return false;
    }
    let mut p = TaaParams::new(w, h);
    // The render size travels through the shared section so every reader sees the
    // same value. It is what turns a pixel offset into the NDC offset the
    // projection matrix works in.
    crate::camera::set_size_shared(w, h);
    // A cleared history is black, and the shader blends whatever it samples as soon as
    // reprojection succeeds. Blending that black on the first frame after a clear,
    // resize or resume renders geometry at roughly (1 - history_weight) brightness and
    // then converges over several frames. Spend exactly one frame at weight 0 so the
    // first sample written after a clear is a real resolve, and let the next frame blend.
    if HIST_VALID.swap(true, Ordering::Relaxed) {
        p.resolve[0] = history_weight;
    } else {
        p.resolve[0] = 0.0;
    }
    p.resolve[1] = depth_threshold();
    // Diagnostic mode, carried in the reserved gResolve.z slot so it needs no second
    // shader. FC3_TAA_SHOWDEPTH: 0 = off, 1 = depth as grayscale, 2 = reprojection
    // validity mask, 3 = history feedback pulse, 4 = linearised depth, 5 = rejection
    // reason map. The branches live in taa_resolve.hlsl and are selected descending, so
    // mode 5 has to be tested first there.
    // Parsed as a number rather than a bool because three modes now share the slot.
    p.resolve[2] = crate::cfg::showdepth();
    // Stage 2b: the game's own camera, decoded from its per-frame upload buffer. With no
    // decode the fields stay identity, and `resolve[3]` stays 0, so the shader takes
    // the jitter-only branch and nothing reads them — inert rather than wrong.
    let prov = crate::camera::take_for_present();
    // Borrowed, not moved: the provenance block below reads `prov` after this one, and
    // PresentMatrices is not Copy.
    if let Some(ref m) = prov {
        p.inv_view_cur = transpose_for_hlsl(m.inv_view_cur);
        p.view_proj_prev = transpose_for_hlsl(m.vp_prev);
        push_vp_hist(&m.vp_prev);
        p.proj_cur = m.proj_cur;
        p.jitter_cur = m.jitter_cur;
        // Cyclic accumulation: upload the ring's view-projections (frames k-1..k-3) and the
        // enable flag. VP_HIST was just pushed, so [0..3] describes k-1..k-3.
        p.cyclic[0] = if cyclic_enabled() { 1.0 } else { 0.0 };
        {
            let h = VP_HIST
                .get_or_init(|| Mutex::new([identity(), identity(), identity()]))
                .lock()
                .unwrap();
            for j in 0..3 {
                p.view_proj_m2[j] = h[j];
            }
        }
        // Which two frames these matrices belong to. The resolve reprojects the current
        // frame onto the previous one, so prev == cur - 1 is what adjacency looks like;
        // anything else means history is being drawn from a frame the camera does not
        // describe, and no amount of shader fixing would help.
        CAMF_CUR.store(m.cam_frame, Ordering::Relaxed);
        CAMF_PREV.store(m.prev_frame, Ordering::Relaxed);
        // The shader reads the reprojection matrices only when gResolve.w > 0.5, so this
        // is what actually turns the temporal path on. Inert while the weight is 0.
        p.resolve[3] = 1.0;
        // No new camera since the previous Present: `vp_prev` then describes a camera the
        // game has not rendered with, and reprojecting against it blends history from a
        // frame this camera does not describe. Drop accumulation for this frame and force
        // the next one back through the weight-0 gate too.
        CAM_STALE.store(m.stale, Ordering::Relaxed);
        if m.stale {
            p.resolve[0] = 0.0;
            HIST_VALID.store(false, Ordering::Relaxed);
        }
    }
    if p.resolve[2] > 2.5 {
        let n = PULSE_N.fetch_add(1, Ordering::Relaxed);
        p.jitter_cur[2] = if n.is_multiple_of(PULSE_PERIOD) { 1.0 } else { 0.0 };
    }
    // One element: copy_nonoverlapping's count is in elements of T, not bytes.
    std::ptr::copy_nonoverlapping(&raw const p, data.cast::<TaaParams>(), 1);

    // --- Camera provenance (FC3_TAA_CAMPROV) ---------------------------------
    // The last link before the shader. Comparing the struct against itself proves nothing,
    // so this reads the bytes back out of the mapped buffer and checks those: it is what
    // establishes that what the GPU will read is what the decoder produced, including the
    // transpose. Everything here is deliberately a *cross* check rather than a restatement.
    if let Some(m) = prov.as_ref() {
        static PROV_N: AtomicU32 = AtomicU32::new(0);
        let n = PROV_N.fetch_add(1, Ordering::Relaxed);
        if crate::camera::camprov_enabled() && n.is_multiple_of(300) {
            // SAFETY: `data` was just mapped for size_of::<TaaParams> and fully written.
            let back = unsafe { &*data.cast::<TaaParams>() };
            let mut maxdiff = 0.0f32;
            for i in 0..4 {
                for j in 0..4 {
                    maxdiff = maxdiff
                        .max((back.inv_view_cur[i][j] - p.inv_view_cur[i][j]).abs())
                        .max((back.view_proj_prev[i][j] - p.view_proj_prev[i][j]).abs());
                }
            }
            for k in 0..4 {
                maxdiff = maxdiff.max((back.proj_cur[k] - p.proj_cur[k]).abs());
            }
            log::info!(
                "taa: prov #{n} res={:#x} camframe={}/{} \
                 m=({:.6},{:.6},{:.6},{:.6}) pos=({:.1},{:.1},{:.1}) \
                 cb_vs_struct_maxdiff={:.3e} invVxV_minus_I={:.3e} \
                 VP_at_pos=({:.2e},{:.2e},{:.6},{:.2e}) finite={} temporal={}",
                // `{n}` above is an implicit named capture, so it consumes no positional
                // argument — passing `n` here would be an extra one.
                m.cam_res, m.cam_frame, m.prev_frame,
                m.cam_m[0], m.cam_m[1], m.cam_m[2], m.cam_m[3],
                m.cam_pos[0], m.cam_pos[1], m.cam_pos[2],
                maxdiff, m.inv_residual,
                m.vp_at_pos[0], m.vp_at_pos[1], m.vp_at_pos[2], m.vp_at_pos[3],
                m.finite,
                if p.resolve[3] > 0.5 { "on" } else { "off" },
            );
        }
    }

    f_unmap(ctx, cb, 0);
    true
}

/// Resolve the device and immediate context for this call.
///
/// FC3 builds its device through the `D3D11CreateDevice` exports, but its render
/// swapchain comes through the DXGI factory (see `dxgi_patch`), so the code that
/// already holds a swapchain must not assume the DEVICE/CTX statics were filled
/// by the same call path — the smoketest builds the device through
/// `D3D11CreateDevice` and the swapchain through the factory, which is exactly
/// that split.
///
/// Rather than rely on the statics, derive both from the swapchain we are
/// already holding: `IDXGISwapChain::GetDevice` (slot 7) hands back the
/// `ID3D11Device`, and `ID3D11Device::GetImmediateContext` (slot 40) the context.
/// Both return `AddRef`'d pointers, which we keep for the lifetime of the
/// process so the cache can never dangle.
unsafe fn device_and_context(swapchain: *mut c_void) -> (*mut c_void, *mut c_void) {
    let mut dev = crate::DEVICE.load(Ordering::Relaxed);
    if dev.is_null() && !swapchain.is_null() {
        let f_get_device: GetDeviceFn =
            std::mem::transmute(*vt(swapchain).add(SC_GET_DEVICE));
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f_get_device(swapchain, &IID_ID3D11_DEVICE, &raw mut out);
        if hr != 0 || out.is_null() {
            DEV_CTX_LOGGED.fetch_add(1, Ordering::Relaxed);
            if DEV_CTX_LOGGED.load(Ordering::Relaxed) <= 3 {
                log::info!(
                    "taa: swapchain GetDevice failed hr={} — resolve skipped",
                    hr_name(hr)
                );
            }
            return (std::ptr::null_mut(), std::ptr::null_mut());
        }
        log::info!("taa: device from swapchain GetDevice = {out:p}");
        dev = out;
        crate::DEVICE.store(dev, Ordering::Relaxed);
        // Depth discovery has to happen in this image, not just in the one that
        // saw D3D11CreateDevice.
        crate::hooks::ensure_device_hooks(dev);
    }
    let mut ctx = crate::CTX.load(Ordering::Relaxed);
    if ctx.is_null() && !dev.is_null() {
        let f_get_ctx: GetImmediateContextFn =
            std::mem::transmute(*vt(dev).add(DEV_GET_IMMEDIATE_CONTEXT));
        let mut out: *mut c_void = std::ptr::null_mut();
        f_get_ctx(dev, &raw mut out);
        ctx = out;
        if ctx.is_null() {
            log::info!("taa: GetImmediateContext returned null — resolve skipped");
            return (dev, std::ptr::null_mut());
        }
        crate::CTX.store(ctx, Ordering::Relaxed);
    }
    // [dsv2] The resolve image needs its own observation chain too: if the scene
    // binds a DSV on a context this image never hooked, LAST_DSV stays null here
    // and the readback reports "no DSV bound yet" even though the game binds one.
    crate::hooks::ensure_obs_hooks(ctx);
    // This image runs the resolve, so it needs its own clear hook: the depth capture
    // is only usable here, where BACK_W is known and the SRV can be bound.
    crate::hooks::ensure_clear_hook(ctx);
    (dev, ctx)
}

// ---------------------------------------------------------------------------
// on_present phases. Each helper below is one phase of the resolve, extracted
// verbatim from the single-function form; on_present is the orchestrator that
// owns the ordering and the early returns.
// ---------------------------------------------------------------------------

/// The temporal-path resources this frame's resolve draws with, gathered once.
struct ResolveRes {
    idx: usize,
    other: usize,
    render_tex: *mut c_void,
    render_rtv: *mut c_void,
    history_srv: *mut c_void,
    src_tex: *mut c_void,
    cur_srv: *mut c_void,
}

/// Pick the resolve shader pair for the active mode. Isolation modes swap the
/// resolve shader for a trivial one and drop everything the trivial one does not
/// need: `const` binds no SRV, no sampler and no constant buffer; `pass` binds
/// only the mirror at t0. The RT, blend, depth, rasteriser, viewport and scissor
/// setup in the caller is identical in every mode, so a failure there narrows the
/// cause to the copy chain or the state path rather than the temporal math.
/// Returns (vs, ps, `n_srvs`, mode, diag).
unsafe fn pick_resolve_shaders(use_depth: bool) -> (*mut c_void, *mut c_void, usize, &'static str, bool) {
    let mode = diag_mode();
    let diag = mode != "off";
    let (vs, ps, n_srvs) = if mode == "const" {
        (
            DIAG_CONST_VS_OBJ.load(Ordering::Relaxed),
            DIAG_CONST_PS_OBJ.load(Ordering::Relaxed),
            0usize,
        )
    } else if mode == "pass" {
        (
            DIAG_PASS_VS_OBJ.load(Ordering::Relaxed),
            DIAG_PASS_PS_OBJ.load(Ordering::Relaxed),
            1usize,
        )
    } else if mode == "vb" {
        (
            DIAG_VB_VS_OBJ.load(Ordering::Relaxed),
            DIAG_VB_PS_OBJ.load(Ordering::Relaxed),
            0usize,
        )
    } else if use_depth {
        (VS_DEPTH_OBJ.load(Ordering::Relaxed), PS_DEPTH_OBJ.load(Ordering::Relaxed), 3usize)
    } else {
        (VS_NODEPTH_OBJ.load(Ordering::Relaxed), PS_NODEPTH_OBJ.load(Ordering::Relaxed), 2usize)
    };
    (vs, ps, n_srvs, mode, diag)
}

/// Gather the history/source resources for this frame's ping-pong slot. None if
/// any of them is missing — the caller then has nothing to draw with.
unsafe fn gather_resolve_resources() -> Option<ResolveRes> {
    let idx = (HIST_INDEX.load(Ordering::Relaxed) & 1) as usize;
    let other = 1 - idx;
    let render_tex = HIST_TEX[idx].load(Ordering::Relaxed);
    let render_rtv = HIST_RTV[idx].load(Ordering::Relaxed);
    // With the gate on, history comes from the SRV-only texture and the ping-pong
    // pair is never sampled — `other` then only selects which texture to draw into.
    let history_srv = if histcopy_enabled() {
        HIST_COPY_SRV.load(Ordering::Relaxed)
    } else {
        HIST_SRV[other].load(Ordering::Relaxed)
    };
    let src_tex = SRC_TEX.load(Ordering::Relaxed);
    let cur_srv = SRC_SRV.load(Ordering::Relaxed);
    if render_tex.is_null()
        || render_rtv.is_null()
        || history_srv.is_null()
        || cur_srv.is_null()
        || src_tex.is_null()
    {
        return None;
    }
    Some(ResolveRes {
        idx,
        other,
        render_tex,
        render_rtv,
        history_srv,
        src_tex,
        cur_srv,
    })
}

/// Opening the readback diagnostic in the HUD arms a window a few frames ahead,
/// so an in-world click yields data on its own. The transition is what matters,
/// not the level: a checkbox left on for the whole session arms once.
unsafe fn arm_readback_window(n: u32) {
    let rb_on = diag_readback();
    if rb_on != (RB_ARM_WAS.load(Ordering::Relaxed) != 0) {
        RB_ARM_WAS.store(u32::from(rb_on), Ordering::Relaxed);
        if rb_on {
            RB_ARM_AT.store(n.wrapping_add(1), Ordering::Relaxed);
            log::info!(
                "taa: [rb] readback armed at frame {} (windows {}+, {}+, {}+)",
                n + 1, n + 1, n + 120, n + 240
            );
        }
    }
}

/// Identity of the resources the temporal path depends on, logged once. The
/// mode-3 pulse proved the history sample hands back the current frame while every
/// other gate checks out (SRV bind readback, ping-pong parity, cbuffer layout, draw
/// state), so what is left is whether these are actually distinct objects. Pointers
/// settle it without another instrument.
unsafe fn log_resource_identity(r: &ResolveRes) {
    if !IDENT_LOGGED.swap(true, Ordering::Relaxed) {
        let hist_tex = HIST_TEX[r.other].load(Ordering::Relaxed);
        log::info!(
            "taa: [ident] render_tex={:p} hist_tex={:p} src_tex={:p} cur_srv={:p} hist_srv={:p} \
             render_ne_hist={} hist_eq_src={}",
            r.render_tex,
            hist_tex,
            r.src_tex,
            r.cur_srv,
            r.history_srv,
            r.render_tex != hist_tex,
            hist_tex == r.src_tex,
        );
    }
}

/// Opening the vtdump window: dump the raw context slots around the getter block
/// (caller gates on n < 3). `VSGetConstantBuffers` (72) is the one call in `save_state`
/// that dies on return, while its immediate neighbours 73..77 all return fine, so
/// either the slot holds something that is not that function or the callee pops a
/// different amount than we pushed. Pointers settle which: a data/zero slot vs a
/// code slot next to the ones that work.
unsafe fn vtdump_trace(ctx: *mut c_void) {
    log::debug!("taa: [trace] params uploaded, saving state");
    eprintln!("[trace] params uploaded, vtdump-begin");
    log::debug!("taa: [trace] vtdump-begin");
    // Dump the raw slots around the getter block. VSGetConstantBuffers (72)
    // is the one call in save_state that dies on return, while its immediate
    // neighbours 73..77 all return fine, so either the slot holds something
    // that is not that function or the callee pops a different amount than we
    // pushed. Pointers settle which: a data/zero slot vs a code slot next to
    // the ones that work.
    let dv = vt(ctx);
    let mut d = format!(
        "taa: [vtdump] vt={:p} ref_psssetshader={:p}",
        dv,
        *dv.add(CTX_PS_SHADER)
    );
    for i in 64..100 {
        let _ = write!(d, " {}={:p}", i, *dv.add(i));
    }
    eprintln!("[trace] vtdump-built len={}", d.len());
    log::debug!("taa: [trace] vtdump-built");
    match std::fs::write("C:/vibedev/fc3_taa/vtdump.log", format!("{d}\n")) {
        Ok(()) => log::info!("taa: [vtdump] direct write ok"),
        Err(e) => log::info!("taa: [vtdump] direct write failed: {e}"),
    }
    eprintln!("[trace] vtdump-file-written");
    log::debug!("{d}");
    eprintln!("[trace] vtdump-logged");
    log::debug!("taa: [trace] vtdump-logged");
}

/// Discriminator for the black-frame question (caller gates on n < 3). The
/// readback after the setters reports zero viewports; reading them *before* we
/// touch anything separates two very different stories:
///   `vp_before` non-zero, `vp_after` zero -> our `RSSetViewports` is actively
///                                        clearing the state, so stop fighting.
///   `vp_before` also zero               -> the game reaches Present with no
///                                        viewport at all; setting one is
///                                        correct and the fault is elsewhere.
unsafe fn trace_vp_before(ctx: *mut c_void) {
    let v = vt(ctx);
    // Capacity must be 2, not 0: RSGetViewports/RSGetScissorRects take an
    // in/out count that is clamped to the array capacity, so passing 0 returns
    // 0 no matter what is actually bound and says nothing. save_state uses 2
    // and demonstrably gets real data back from the same state.
    let f_get_vp0: GetViewportsFn = std::mem::transmute(*v.add(CTX_RS_GET_VIEWPORTS));
    let mut vp0_n = 2u32;
    let mut vp0 = [Viewport::default(), Viewport::default()];
    f_get_vp0(ctx, &raw mut vp0_n, vp0.as_mut_ptr());
    let cnt = (vp0_n as usize).min(2);
    let mut s = String::from("taa: [trace] vp_before n=");
    s.push_str(&vp0_n.to_string());
    for (i, vp) in vp0.iter().enumerate().take(cnt) {
        let _ = write!(
            s,
            " [{}]=({},{}) {}x{} d{}..{}",
            i,
            vp.x,
            vp.y,
            vp.width,
            vp.height,
            vp.min_depth,
            vp.max_depth
        );
    }
    log::debug!("{s}");
}

/// OM state for the resolve: bind the render target, the isolation clear for
/// `const`/`vb` modes, blend off, depth test off.
///
/// Isolation: in `const` mode clear the render target to green *before* the
/// magenta triangle draws over it, so the two colours separate the causes:
///   all green            -> RT bind, clear and copy-back all work; the draw does not.
///   all magenta          -> both work; the earlier all-black was the bad triangle.
///   green + magenta wedge-> both work, but the geometry still misses part.
///   black                -> the RT binding or the copy-back is broken, and the
///                           draw is irrelevant.
/// `ClearRenderTargetView` is immune to culling, topology, vertex shaders and
/// input layout, so a green screen cannot be explained by any of those.
unsafe fn set_resolve_om_state(ctx: *mut c_void, render_rtv: *mut c_void, mode: &str) {
    // Suppress the capture observer for this OM-state change only: binding the proxy
    // render target with a NULL depth-stencil unbinds the game's (post-clear) depth
    // DSV, which would otherwise re-capture cleared depth over the valid slot.
    let _om_guard = ResolveOmGuard::new();
    let v = vt(ctx);
    let f_set_rt: OmRtFn = std::mem::transmute(*v.add(CTX_OM_RT));
    let one_rt: [*mut c_void; 1] = [render_rtv];
    f_set_rt(ctx, 1, one_rt.as_ptr(), std::ptr::null_mut());

    if mode == "const" || mode == "vb" {
        let f_clear: ClearRtvFn = std::mem::transmute(*v.add(CTX_CLEAR_RT));
        let green = [0.0f32, 1.0f32, 0.0f32, 1.0f32];
        f_clear(ctx, render_rtv, green.as_ptr());
    }

    // Blend off: the resolve writes whole pixels, it does not composite.
    let f_blend: OmBlendFn = std::mem::transmute(*v.add(CTX_OM_BLEND));
    let disabled_blend: *mut c_void = std::ptr::null_mut();
    let factor = [0.0f32; 4];
    f_blend(ctx, disabled_blend, factor.as_ptr(), 0xffff_ffff);

    // Depth test off: we are writing colour into our own texture.
    let f_ds: OmDsFn = std::mem::transmute(*v.add(CTX_OM_DS));
    f_ds(ctx, std::ptr::null_mut(), 0);
}

/// Raw depth diagnostics, placed after the OM state is set because the
/// depth-stencil is unbound at this point, so the copy is not reading a resource
/// that is simultaneously bound for writing.
///
/// The lane means are not per-channel colour: `R24G8_TYPELESS` has an
/// implementation-defined byte layout, so read them as "is any of this 0xFF" rather
/// than as R/G/B. A cleared D24S8 gives 0xFF in every depth byte; a buffer the game
/// actually wrote has structure and lower means.
unsafe fn diag_rawdepth_pass(dev: *mut c_void, ctx: *mut c_void, n: u32) {
    // Does the copy the resolve actually reads hold depth? The capture is proxy-owned and
    // is never bound as a DSV, so reading it here is the safe half of the readback — the
    // unsafe half was copying DSV-bound attachments from inside OMSetRenderTargets, which
    // took a driver down. Gated off diag_readback so it runs without the wide sweep.
    if diag_rawdepth() && !diag_readback() {
        let cap = CAPTURE_TEX.load(Ordering::Relaxed);
        if !cap.is_null() && CAPTURED.load(Ordering::Relaxed) != 0 {
            let k = CAP_READ_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 6 {
                readback_stats(
                    crate::DEVICE.load(Ordering::Relaxed),
                    ctx,
                    cap,
                    CAPTURE_W.load(Ordering::Relaxed),
                    CAPTURE_H.load(Ordering::Relaxed),
                    FMT_R24G8_TYPELESS,
                    &format!("capread{k}"),
                    n,
                );
            }
        }
    }
    if diag_rawdepth() && diag_readback() && rb_wanted(n) {
        // Every candidate, not just the held one. The held candidate is what the resolve
        // actually reads, but "newest wins" is a guess; the rest answer the question that
        // guess cannot: is there *any* buffer here the game writes scene depth into?
        //
        // Only back-buffer-sized ones are reported. A depth buffer of another size cannot
        // reproject onto the frame, so its contents are interesting but not actionable.
        let bw = BACK_W.load(Ordering::Relaxed);
        let bh = BACK_H.load(Ordering::Relaxed);
        let cands: Vec<DepthCand> = DEPTH_ALL
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap()
            .clone();
        let matching: Vec<&DepthCand> =
            cands.iter().filter(|c| !c.1.0.is_null() && c.3 == bw && c.4 == bh).collect();
        log::info!(
            "taa: [rawdepth] frame={n} held={:?} fmt={} candidates={} matching {}x{} = {}",
            DEPTH_TEX.load(Ordering::Relaxed),
            DEPTH_FMT.load(Ordering::Relaxed),
            cands.len(),
            bw,
            bh,
            matching.len()
        );
        // Every candidate, any size — the scene depth may not be back-buffer-sized,
        // and a cleared/wrong-size buffer is exactly what we are trying to rule out.
        for (i, c) in cands.iter().enumerate() {
            if c.1.0.is_null() {
                continue;
            }
            let label = format!("depthall{i}_{:p}_{}x{}", c.1.0, c.3, c.4);
            readback_stats(dev, ctx, c.1.0, c.3, c.4, c.2, &label, n);
        }
        // Wide sweep: every texture the device created, any bind flags, any size.
        // The depth-stencil filter caught twenty buffers and every one read constant
        // at every frame, so the question is no longer "which depth buffer" but "is
        // there any buffer here the game writes scene depth into at all".
        let all = all_textures();
        log::info!(
            "taa: [allsweep] frame={n} tracked={} cap={}",
            all.len(),
            ALL_TEX_CAP
        );
        let mut swept = 0;
        for (i, c) in all.iter().enumerate() {
            if c.2 == 0 || c.3 == 0 || c.2 > 1920 || c.3 > 1080 || swept >= 48 {
                continue;
            }
            swept += 1;
            let label = format!("all{i}_{:x}_{}x{}", c.0, c.2, c.3);
            readback_stats(dev, ctx, c.0 as *mut c_void, c.2, c.3, c.4, &label, n);
        }
        readback_last_dsv(dev, ctx, n);
        // Which DSV actually received geometry this frame, grouped by workload.
        // Binding is not proof of writes: the attachment that gets the scene may
        // not be the one bound at Present, and a bound DSV with depth writes off
        // never receives any.
        let work = crate::thunks::dsv_work_snapshot();
        log::info!("taa: [dsvwork] frame={n} entries={}", work.len());
        for &(dsv, draws, verts) in work.iter().take(16) {
            log::info!("taa: [dsvwork] dsv={dsv:#x} draws={draws} verts={verts}");
        }
        crate::thunks::dsv_work_reset();
        let (ds, dw, ctxs) = crate::thunks::draw_stats();
        log::info!(
            "taa: [drawstats] frame={n} seen={ds} with_dsv={dw} ctxs={ctxs:?}"
        );
        for &(c, d, t) in crate::thunks::draw_per_ctx().iter().take(12) {
            log::info!("taa: [drawctx] ctx={c:#x} with_dsv={d} draws={t}");
        }
        // The rebind snapshot: what the outgoing attachment held at the moment it
        // was replaced. If this reads real depth while the Present-time reads read
        // cleared, the wipe happens between the scene and Present.
        let cap = CAPTURE_TEX.load(Ordering::Relaxed);
        if !cap.is_null() {
            readback_stats(
                dev, ctx, cap,
                CAPTURE_W.load(Ordering::Relaxed),
                CAPTURE_H.load(Ordering::Relaxed),
                FMT_R24G8_TYPELESS, "capture", n,
            );
        }
    }
}

/// Bind the RS state and the VS/PS pair; unbind tessellation/geometry stages the
/// game left on for the duration of the resolve.
///
/// The resolve binds only VS and PS, so a tessellation or geometry stage the
/// game left bound would still run on our draw. Unbind those stages for the
/// duration of the resolve; `restore_state` re-binds them afterwards. Their
/// SRVs, samplers and constant buffers are deliberately left alone: with no
/// shader attached, they are inert. Only stages the game actually had bound are
/// touched, so no NULL bind is issued where nothing was bound.
#[allow(clippy::similar_names)]  // binding names deliberately mirror the D3D11 context methods they wrap
unsafe fn bind_resolve_shaders(ctx: *mut c_void, vs: *mut c_void, ps: *mut c_void, saved: &SavedState) {
    let v = vt(ctx);
    let f_rs: RsStateFn = std::mem::transmute(*v.add(CTX_RS_STATE));
    f_rs(ctx, RS_CULL_NONE.load(Ordering::Relaxed));

    let f_set_vs: SetShaderFn = std::mem::transmute(*v.add(CTX_VS_SHADER));
    let f_set_ps: SetShaderFn = std::mem::transmute(*v.add(CTX_PS_SHADER));
    let nulls: [*mut c_void; 1] = [std::ptr::null_mut()];
    f_set_vs(ctx, vs, nulls.as_ptr(), 0);
    f_set_ps(ctx, ps, nulls.as_ptr(), 0);

    if !nostate() {
        let null_shader: *mut c_void = std::ptr::null_mut();
        if !saved.gs.is_null() {
            let f_set_gs: SetShaderFn = std::mem::transmute(*v.add(CTX_GS_SHADER));
            f_set_gs(ctx, null_shader, nulls.as_ptr(), 0);
        }
        if !saved.hs.is_null() {
            let f_set_hs: SetShaderFn = std::mem::transmute(*v.add(CTX_HS_SHADER));
            f_set_hs(ctx, null_shader, nulls.as_ptr(), 0);
        }
        if !saved.ds_shader.is_null() {
            let f_set_dsh: SetShaderFn = std::mem::transmute(*v.add(CTX_DS_SHADER));
            f_set_dsh(ctx, null_shader, nulls.as_ptr(), 0);
        }
    }
}

/// t0 = current frame, t1 = history, t2 = depth (depth variant only). The
/// diag `pass` shader wants t0 alone; `const` wants no textures at all.
#[allow(clippy::cast_possible_truncation)]  // bounded SRV counts; ring-index wrap arithmetic is by design
unsafe fn bind_resolve_srvs(ctx: *mut c_void, r: &ResolveRes, use_depth: bool, diag: bool, n_srvs: usize) {
    let v = vt(ctx);
    // t0=current, t1=history, t2=depth; the cyclic ring adds t3..t5 (raw frames k-1..k-3,
    // bound newest-first). Only when the cyclic branch will actually run.
    let cyclic = cyclic_enabled() && use_depth && !diag;
    let mut srvs: [*mut c_void; 6] = [
        r.cur_srv, r.history_srv, std::ptr::null_mut(),
        std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
    ];
    if use_depth && !diag {
        // Marker modes present a live depth view. DEPTH_SRV is a one-time probe and can
        // hold a stale attachment (the probe ran before any capture existed); the
        // per-frame capture - refreshed by the marker-mode capture gate - is the fresh
        // source and wins at any size while a marker is up. Normal resolves keep
        // DEPTH_SRV untouched.
        let mut depth = DEPTH_SRV.load(Ordering::Relaxed);
        let mut origin = "depthsrv";
        let mut full_fresh = false;
        if marker_depth_mode() {
            // The live capture beats the one-time probe whenever it exists, at any
            // size: in the merged build the probe latches an attachment the engine
            // leaves cleared in-world, while the written scene depth is a half-res
            // field. Back-buffer-sized captures still win by the rank gate upstream,
            // so this only relaxes the size veto for the diagnostic.
            let cap = CAPTURE_SRV.load(Ordering::Relaxed);
            if !cap.is_null() {
                depth = cap;
                origin = "capture";
            }
            // Prefer a freshly written back-buffer-sized capture: the marker view
            // should show the full-res scene depth while it is live, and fall back
            // to the most recent capture (e.g. the half-res field) when the
            // full-res one has gone stale. The stamp is written only on captures
            // whose source was proven written, so a cleared first capture can never
            // pose as fresh.
            let bw = BACK_W.load(Ordering::Relaxed);
            let bh = BACK_H.load(Ordering::Relaxed);
            if bw != 0 {
                let now = RESOLVES.load(Ordering::Relaxed);
                full_fresh = CAP_WRITTEN_FRAME
                    .get()
                    .and_then(|m| m.lock().unwrap().get(&(bw, bh)).copied())
                    .is_some_and(|s| now.wrapping_sub(s) < CAP_FRESH_FRAMES);
                if full_fresh {
                    if let Some(slots) = CAPTURES.get() {
                        if let Some(slot) = slots.lock().unwrap().get(&(bw, bh)) {
                            depth = slot.srv.0;
                            origin = "capture_full";
                        }
                    }
                }
            }
        }
        srvs[2] = depth;
        // A-E trace: which depth resource the diagnostic shader actually binds and
        // where it came from. Every 120 resolved frames so the marker window stays
        // readable.
        if marker_depth_mode() {
            let n = RESOLVES.load(Ordering::Relaxed);
            if n.is_multiple_of(120) {
                let cap = CAPTURE_SRV.load(Ordering::Relaxed);
                log::info!(
                    "taa: [mdbind] frame={n} bound={:p} origin={} cap={:p} ({}x{}) depsrv={:p} back={}x{} full_fresh={}",
                    depth,
                    origin,
                    cap,
                    CAPTURE_W.load(Ordering::Relaxed),
                    CAPTURE_H.load(Ordering::Relaxed),
                    DEPTH_SRV.load(Ordering::Relaxed),
                    BACK_W.load(Ordering::Relaxed),
                    BACK_H.load(Ordering::Relaxed),
                    full_fresh,
                );
            }
        }
    }
    let n = if cyclic { 6 } else { n_srvs };
    if cyclic {
        let k = FRAME_N.load(Ordering::Relaxed);
        for j in 0..3usize {
            srvs[3 + j] = RING_SRV[(k.wrapping_sub(1).wrapping_sub(j as u32) as usize) % 3]
                .load(Ordering::Relaxed);
        }
    }
    if n > 0 {
        let f_set_srv: PsSrvSetFn = std::mem::transmute(*v.add(CTX_PS_SRV));
        f_set_srv(ctx, 0, n as u32, srvs.as_ptr());
    }
}

/// D3D11 nulls shader-resource slots automatically when a resource is bound as
/// a render target or UAV, so "we set the SRV" is not proof it is still set.
/// Read the slots back and log what actually survived (caller gates on n < 3).
/// The getter hands back `AddRef`'d references, so they are released again here.
#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
unsafe fn trace_srv_bind(
    ctx: *mut c_void,
    r: &ResolveRes,
    use_depth: bool,
    diag: bool,
    n_srvs: usize,
    mode: &str,
) {
    let v = vt(ctx);
    let f_get_srv: PsSrvFn = std::mem::transmute(*v.add(CTX_PS_GET_SRV));
    let mut bound: [*mut c_void; 3] = [std::ptr::null_mut(); 3];
    if n_srvs > 0 {
        f_get_srv(ctx, 0, n_srvs as u32, bound.as_mut_ptr());
    }
    // Report only the slots this mode actually declares, so a "0" always
    // means "the binding did not survive" rather than "we never asked".
    let mut flags = String::new();
    for (i, b) in bound.iter().enumerate().take(n_srvs) {
        if i > 0 {
            flags.push(',');
        }
        flags.push(if b.is_null() { '0' } else { '1' });
    }
    log::debug!(
        "taa: [trace] PS slots after bind: mode={mode} n_srvs={n_srvs} wanted=({:p},{:p},{}) bound=({flags})",
        r.cur_srv,
        r.history_srv,
        if use_depth && !diag { "depth" } else { "unused" },
    );
    for b in &bound {
        release(*b);
    }
}

/// Bind the linear samplers and the pixel constant buffer. Diag shaders declare
/// neither a sampler nor a constant buffer, so this is skipped for them.
unsafe fn bind_resolve_samplers_cb(ctx: *mut c_void, diag: bool) {
    if diag {
        return;
    }
    let v = vt(ctx);
    let f_set_samp: PsSamplersFn = std::mem::transmute(*v.add(CTX_PS_SAMPLERS));
    let samp = SAMPLER.load(Ordering::Relaxed);
    let samp_lin = SAMPLER_LINEAR.load(Ordering::Relaxed);
    let samplers: [*mut c_void; 2] = [samp, samp_lin];
    f_set_samp(ctx, 0, 2, samplers.as_ptr());

    let f_set_pscb: PsCbFn = std::mem::transmute(*v.add(CTX_PS_CB));
    let cb = CB.load(Ordering::Relaxed);
    let cbs: [*mut c_void; 1] = [cb];
    f_set_pscb(ctx, 0, 1, cbs.as_ptr());
}

/// `vb` mode replaces the whole vertex stage: our own vertex buffer and our own
/// input layout, so the game's stale IL/VB bindings cannot influence the fetch.
/// This is the one stage no getter readback has covered yet — every other stage
/// (RT, blend, depth, RS, viewport, scissor, topology, both shaders) has been
/// read back correct while the draw still painted nothing.
/// False when the vertex buffer or input layout is missing; the caller then
/// restores and bails.
unsafe fn bind_vb_il(ctx: *mut c_void, vb: *mut c_void, il: *mut c_void) -> bool {
    if vb.is_null() || il.is_null() {
        log::info!("taa: DIAG=vb requested but the vertex buffer or input layout is missing — resolve skipped");
        return false;
    }
    let v = vt(ctx);
    let f_set_vb: SetVbFn = std::mem::transmute(*v.add(CTX_IA_SET_VB));
    let vbs: [*mut c_void; 1] = [vb];
    let stride: [u32; 1] = [8];
    let offset: [u32; 1] = [0];
    f_set_vb(ctx, 0, 1, vbs.as_ptr(), stride.as_ptr(), offset.as_ptr());

    let f_set_il: SetIlFn = std::mem::transmute(*v.add(CTX_IA_SET_IL));
    f_set_il(ctx, il);
    true
}

/// Viewport and scissor are asserted *last*, immediately before the draw, so no
/// intermediate call can clobber them. A degenerate scissor rect clips every
/// pixel of a Draw while leaving `ClearRenderTargetView` untouched, which is
/// exactly the "clear paints, draw does not" symptom being chased here.
#[allow(clippy::cast_possible_wrap)]  // viewport dimensions are screen-bounded, far below i32::MAX
#[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
unsafe fn set_viewport_scissor(ctx: *mut c_void, w: u32, h: u32) {
    let v = vt(ctx);
    let vp = Viewport {
        x: 0.0,
        y: 0.0,
        width: w as f32,
        height: h as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    let f_vp: ViewportsFn = std::mem::transmute(*v.add(CTX_RS_VIEWPORTS));
    f_vp(ctx, 1, &raw const vp);

    let f_sc: ScissorsFn = std::mem::transmute(*v.add(CTX_RS_SCISSORS));
    let full = ScissorRect {
        left: 0,
        top: 0,
        right: w as i32,
        bottom: h as i32,
    };
    let scissors = [full, full];
    f_sc(ctx, 1, scissors.as_ptr());
}

/// Read the pipeline state back *after* setting it (caller gates on trace). A
/// setter that silently rejects its argument would otherwise look identical to a
/// draw that ran.
#[allow(clippy::similar_names)]  // binding names deliberately parallel the COM stage abbreviations they wrap
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]  // traced state readback mirrors the D3D11 stage bindings it inspects
unsafe fn trace_state_readback(
    ctx: *mut c_void,
    r: &ResolveRes,
    vs: *mut c_void,
    ps: *mut c_void,
    il: *mut c_void,
    vb: *mut c_void,
    mode: &str,
    w: u32,
    h: u32,
) {
    let v = vt(ctx);
    let f_get_topo: GetTopologyFn = std::mem::transmute(*v.add(CTX_IA_GET_TOPOLOGY));
    let mut topo = 0u32;
    f_get_topo(ctx, &raw mut topo);

    let f_get_vp: GetViewportsFn = std::mem::transmute(*v.add(CTX_RS_GET_VIEWPORTS));
    let mut vp_n = 2u32;
    let mut vp_back = [Viewport::default(), Viewport::default()];
    f_get_vp(ctx, &raw mut vp_n, vp_back.as_mut_ptr());
    let vp_cnt = (vp_n as usize).min(2);

    let f_get_rt: GetOmRtFn = std::mem::transmute(*v.add(CTX_OM_GET_RT));
    let mut rt0: *mut c_void = std::ptr::null_mut();
    let mut ds0: *mut c_void = std::ptr::null_mut();
    f_get_rt(ctx, 1, &raw mut rt0, &raw mut ds0);

    let f_get_rs: GetRsFn = std::mem::transmute(*v.add(CTX_RS_GET_STATE));
    let mut rs_back: *mut c_void = std::ptr::null_mut();
    f_get_rs(ctx, &raw mut rs_back);

    let rs_wanted = RS_CULL_NONE.load(Ordering::Relaxed);
    let mut vp_desc = String::new();
    for (i, vp) in vp_back.iter().enumerate().take(vp_cnt) {
        let _ = write!(
            vp_desc,
            "[{}]=({},{}) {}x{} d{}..{} ",
            i,
            vp.x,
            vp.y,
            vp.width,
            vp.height,
            vp.min_depth,
            vp.max_depth
        );
    }
    log::debug!(
        "taa: [trace] state readback topo={} (want {}) vp={} {}rt=({}) rs=({}) rs_want=({}) ds=({})",
        topo,
        TOPOLOGY_TRIANGLELIST,
        vp_n,
        vp_desc,
        if rt0 == r.render_rtv {
            "matches"
        } else {
            "MISMATCH"
        },
        if rs_back.is_null() { "null" } else { "set" },
        if rs_wanted.is_null() { "null" } else { "set" },
        if ds0.is_null() { "null" } else { "set" },
    );
    // A null VS or PS makes Draw a no-op regardless of viewport, so prove the
    // shaders stuck on the context instead of only proving they were created.
    let f_get_vs: GetShaderFn = std::mem::transmute(*v.add(CTX_VS_GET_SHADER));
    let mut vs_back: *mut c_void = std::ptr::null_mut();
    let f_get_ps: GetShaderFn = std::mem::transmute(*v.add(CTX_PS_GET_SHADER));
    let mut ps_back: *mut c_void = std::ptr::null_mut();
    let mut cls: *mut c_void = std::ptr::null_mut();
    let mut ncls = 0u32;
    f_get_vs(ctx, &raw mut vs_back, &raw mut cls, &raw mut ncls);
    f_get_ps(ctx, &raw mut ps_back, &raw mut cls, &raw mut ncls);
    log::debug!(
        "taa: [trace] shaders vs=({} want {}) ps=({} want {})",
        if vs_back.is_null() {
            "null"
        } else if vs_back == vs {
            "matches"
        } else {
            "MISMATCH"
        },
        if vs.is_null() { "null" } else { "set" },
        if ps_back.is_null() {
            "null"
        } else if ps_back == ps {
            "matches"
        } else {
            "MISMATCH"
        },
        if ps.is_null() { "null" } else { "set" },
    );
    // The vertex fetch is the one stage no getter used to cover. Prove the VB
    // and IL actually stuck on the context, not merely that we asked for them.
    let f_get_il: GetIlFn = std::mem::transmute(*v.add(CTX_IA_GET_IL));
    let mut il_back: *mut c_void = std::ptr::null_mut();
    f_get_il(ctx, &raw mut il_back);

    let f_get_vb: GetVbFn = std::mem::transmute(*v.add(CTX_IA_GET_VB));
    let mut vb_back: *mut c_void = std::ptr::null_mut();
    let mut vb_stride = 0u32;
    let mut vb_off = 0u32;
    f_get_vb(ctx, 0, 1, &raw mut vb_back, &raw mut vb_stride, &raw mut vb_off);

    log::debug!(
        "taa: [trace] ia mode={} il=({} want {}) vb=({} stride={} off={} want {})",
        mode,
        if il_back.is_null() {
            "null"
        } else if il_back == il {
            "matches"
        } else {
            "MISMATCH"
        },
        if il.is_null() { "null" } else { "set" },
        if vb_back.is_null() {
            "null"
        } else if vb_back == vb {
            "matches"
        } else {
            "MISMATCH"
        },
        vb_stride,
        vb_off,
        if vb.is_null() { "null" } else { "set" },
    );

    // A stale sub-rectangle scissor would also clip the triangle away.
    let f_get_sc: GetScissorsFn = std::mem::transmute(*v.add(CTX_RS_GET_SCISSORS));
    let mut sc_n = 2u32;
    let mut sc_back = [ScissorRect::default(), ScissorRect::default()];
    f_get_sc(ctx, &raw mut sc_n, sc_back.as_mut_ptr());
    let sc_cnt = (sc_n as usize).min(2);
    let mut sc_desc = String::new();
    for (i, sc) in sc_back.iter().enumerate().take(sc_cnt) {
        let _ = write!(
            sc_desc,
            "[{}]=({},{})-({},{}) ",
            i,
            sc.left,
            sc.top,
            sc.right,
            sc.bottom
        );
    }
    log::debug!(
        "taa: [trace] scissors n={} {} want (0,0)-({},{}); vp_back n={} (0,0) {}x{}",
        sc_n,
        sc_desc,
        w,
        h,
        vp_n,
        vp_back[0].width,
        vp_back[0].height,
    );

    release(rt0);
    release(ds0);
    release(rs_back);
    release(vs_back);
    release(ps_back);
}

/// `ID3D11DeviceContext::Draw(VertexCount`, `StartVertexLocation`). Both the
/// diag and resolve shaders are a single oversized fullscreen triangle, so
/// the count is 3 and there is no base offset.
///
/// An earlier session passed (0, 0) after reading "`SV_VertexID` became 3, 4, 5"
/// as proof that the second argument was not a vertex count. That observation
/// is exactly correct D3D11 behaviour, not an anomaly: `BaseVertexLocation` is
/// *added* to the vertex index, so (0, 3) feeds 3, 4, 5 while drawing nothing,
/// because the count was 0. The count was simply never set, which is why the
/// context state read back perfect while the draw painted nothing and no error
/// was logged. `ClearRenderTargetView` is unaffected by any of this, which
/// is what made "clear paints, draw does not" the surviving symptom.
unsafe fn draw_resolve(ctx: *mut c_void, trace: bool) {
    let v = vt(ctx);
    let f_draw: DrawFn = std::mem::transmute(*v.add(CTX_DRAW));
    f_draw(ctx, RESOLVE_VERT_COUNT, 0);
    if trace {
        log::debug!(
            "taa: [trace] draw returned (VertexCount={RESOLVE_VERT_COUNT} StartVertexLocation=0)"
        );
    }
}

/// With the gate on, hand this frame's result to the SRV-only history texture now,
/// before anything samples it. This is the whole of the fix: the resolve keeps
/// drawing into `HIST_TEX`, which is never sampled, and the next frame reads a texture
/// that was only ever written by `CopyResource` and only ever sampled as an SRV.
/// Then copy the resolved texture into the back buffer so the game's frame is
/// what actually gets presented.
unsafe fn copy_resolve_out(ctx: *mut c_void, surface: *mut c_void, render_tex: *mut c_void, trace: bool) {
    let v = vt(ctx);
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    if histcopy_enabled() {
        let hist_tex = HIST_COPY_TEX.load(Ordering::Relaxed);
        if hist_tex.is_null() {
            log::info!("taa: histcopy enabled but the history texture is missing — resolve skipped");
        } else {
            f_copy(ctx, hist_tex, render_tex);
        }
    }
    f_copy(ctx, surface, render_tex);
    if trace {
        log::debug!("taa: [trace] copied back");
    }
}

/// Post-restore readbacks (caller gates on rb). The copy-back only reads the
/// render target, so its bytes are still the post-draw contents; reading now
/// means our RT binding is already gone.
///
/// In mode 5 the render target *is* the reason map, so its byte-lane means say
/// nothing the histogram cannot say exactly. One readback, one stall.
unsafe fn post_resolve_readbacks(
    dev: *mut c_void,
    ctx: *mut c_void,
    r: &ResolveRes,
    w: u32,
    h: u32,
    fmt: u32,
    n: u32,
) {
    if show_reason_map() {
        readback_reason_hist(dev, ctx, r.render_tex, w, h, fmt, n);
    } else {
        readback_stats(dev, ctx, r.render_tex, w, h, fmt, "resolved", n);
        // The texture the shader actually sampled for history. Comparing this line
        // against "in" and "resolved" separates the three stories the pulse test
        // cannot: history holding the current frame (aliasing), holding nothing
        // (never written), or holding a genuine previous resolve (feeding).
        // Read back the texture the shader actually sampled. With the gate on that is
        // the SRV-only copy, not the ping-pong slot, or this line reports a resource
        // nothing ever looked at.
        let hist_rb = if histcopy_enabled() {
            HIST_COPY_TEX.load(Ordering::Relaxed)
        } else {
            HIST_TEX[r.other].load(Ordering::Relaxed)
        };
        readback_stats(dev, ctx, hist_rb, w, h, fmt, "hist", n);
    }
}

/// The camera self-check, on the same cadence (caller gates on
/// n < 3 || (n + 1) % 300 == 0). It reports the decode's own numbers in-game
/// rather than trusting the offline analysis: vp*pos must come out as
/// (0, 0, m23, 0), and decodes/rejects say whether the Unmap hook is seeing the
/// buffer at all. Without this line a silent no-op is indistinguishable from a
/// working decode.
unsafe fn report_camera(n: u32) {
    // The frame indices ride on this line rather than in camera::report(), which
    // runs after the index has already advanced and so can only report the wrong
    // pair. u32::MAX prints as none: no camera decode yet, so no matrices either.
    let camf = |v: u32| if v == u32::MAX { "none".to_string() } else { v.to_string() };
    let frames = format!(
        " camframe={}/{} (cur/prev) stale={}",
        camf(CAMF_CUR.load(Ordering::Relaxed)),
        camf(CAMF_PREV.load(Ordering::Relaxed)),
        if CAM_STALE.load(Ordering::Relaxed) { "yes" } else { "no" }
    );
    // Jitter patch outcomes, counted in the section by the image that hooks Unmap.
    // The rate between two of these lines is the answer to "is the offset actually
    // changing every frame": ~1 per present is right, ~0 means the sequence is stuck,
    // ~2 means it is applied twice.
    let (pok, pskip) = crate::camera::patch_stats();
    let patches = format!(" patch=ok:{pok} skip={pskip}");
    match crate::camera::report() {
        Some(r) => log::info!("taa: cam #{} {}{}{}", n + 1, r, frames, patches),
        // Log the reason too. An absent line is ambiguous; this says whether the
        // decode ran, whether the shared section is available, and how many
        // buffers were rejected on the way.
        None => log::info!(
            "taa: cam #{} none ({}){}{}",
            n + 1, crate::camera::diagnose(), frames, patches
        ),
    }
}

/// Called from `thunk_present`, before the frame is handed to DXGI.
///
/// # Safety
/// `swapchain` must be a valid, live `IDXGISwapChain`.
///
/// # Panics
/// if the CAPTURES mutex is poisoned (a thread panicked while holding it).
#[allow(clippy::cast_possible_truncation)]  // i686 target: index fits u32
#[allow(clippy::too_many_lines)]  // per-present pipeline orchestration; splitting it would be a restructure (out of scope)
pub unsafe fn on_present(swapchain: *mut c_void) {
    if !enabled() {
        return;
    }
    note_swapchain(swapchain);
    // Crashlog: begin/end bracket for this frame's resolve pass (see ResolveSpan).
    let _span = ResolveSpan::new();

    let (dev, ctx) = device_and_context(swapchain);
    if dev.is_null() || ctx.is_null() {
        return;
    }
    if !ensure_init(dev) {
        return;
    }
    present_depth_probe(dev, ctx);

    // Back buffer as a texture, straight out of the swapchain.
    let f_get_buffer: GetBufferFn = std::mem::transmute(*vt(swapchain).add(SC_GET_BUFFER));
    let mut surface: *mut c_void = std::ptr::null_mut();
    let hr = f_get_buffer(swapchain, 0, &IID_ID3D11_TEXTURE2D, &raw mut surface);
    if hr != 0 || surface.is_null() {
        if SKIP_LOGGED.load(Ordering::Relaxed) < 5 {
            SKIP_LOGGED.store(SKIP_LOGGED.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
            log::info!("taa: GetBuffer(ID3D11Texture2D) hr={} — resolve skipped", hr_name(hr));
        }
        return;
    }
    // GetBuffer handed us an owned reference; `_surf_ref` drops it when this
    // function returns, whatever path that is. `surface` stays as the raw alias
    // the rest of the resolve uses.
    let _surf_ref = OwnedRef(surface);

    let mut desc = Tex2DDesc::default();
    let f_tex_desc: TexGetDescFn = std::mem::transmute(*vt(surface).add(TEX_GET_DESC));
    f_tex_desc(surface, &raw mut desc);

    if desc.sample_count > 1 {
        if SKIP_LOGGED.load(Ordering::Relaxed) < 5 {
            SKIP_LOGGED.store(SKIP_LOGGED.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
            log::info!(
                "taa: back buffer is {}x MSAA; 2D resolve not applicable — skipped",
                desc.sample_count
            );
        }
        return;
    }
    if desc.width == 0 || desc.height == 0 {
        return;
    }

    // Depth is probed on the first presents after the game creates a depth
    // texture; probe_depth retries within a bounded budget, and needs the back
    // buffer dimensions to reject a depth texture that belongs to another size.
    BACK_W.store(desc.width, Ordering::Relaxed);
    BACK_H.store(desc.height, Ordering::Relaxed);
    // ReShade-style depth detection (`-reshade-depth`): the ported tracker
    // commits the frame's statistics, selects the scene depth-stencil by draw
    // workload and publishes its SRV. Without the switch, the classic candidate
    // probe runs exactly as before.
    if crate::cfg::reshade_depth() {
        crate::reshade_depth::run(dev, ctx, desc.width, desc.height);
    } else {
        probe_depth(dev, desc.width, desc.height);
    }
    // The capture described this frame and has now been consumed. Clearing it here
    // rather than at the end keeps every early return below from leaving a stale
    // frame's depth available to the next present.
    CAPTURED.store(0, Ordering::Relaxed);

    // A-E trace: while a depth-reading marker is up, read back what this image's
    // capture slot and its held live reference contain at present time. Compared
    // against the [mdsnap]/[dgate] source stats this separates "source already
    // cleared", "capture lost it" and "binding picks the wrong resource".
    if marker_depth_mode() {
        // Peer handoff: copy the depth the peer image captured while scene depth was
        // still written. This image's own OM hook fires after the engine's second
        // clear, so it can never refresh its slot from the live attachment; the peer
        // (d3d11 image) sees the written moment and publishes its capture pointer.
        // Marker-only: normal resolves never take this path.
        if let Some((peer, pw, ph)) = crate::cfg::peer_capture_get() {
            if pw == desc.width && ph == desc.height {
                let own = CAPTURE_TEX.load(Ordering::Relaxed);
                if !own.is_null()
                    && peer != own
                    && CAPTURE_W.load(Ordering::Relaxed) == pw
                    && CAPTURE_H.load(Ordering::Relaxed) == ph
                {
                    let f_copy_peer: CopyResourceFn =
                        std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
                    f_copy_peer(ctx, own, peer);
                    CAPTURE_SRC.store(peer as usize as u64, Ordering::Relaxed);
                    let n = RESOLVES.load(Ordering::Relaxed);
                    if n.is_multiple_of(120) {
                        log::info!(
                            "taa: [peerdepth] frame={n} peer={peer:p} -> own={own:p} {pw}x{ph}"
                        );
                    }
                }
            }
        }
        let n = RESOLVES.load(Ordering::Relaxed);
        if n.is_multiple_of(120) {
            let cap = CAPTURE_TEX.load(Ordering::Relaxed);
            if !cap.is_null() {
                if let Some(s) = readback_stats(
                    dev,
                    ctx,
                    cap,
                    CAPTURE_W.load(Ordering::Relaxed),
                    CAPTURE_H.load(Ordering::Relaxed),
                    FMT_R24G8_TYPELESS,
                    &format!("caprb{n}"),
                    n,
                ) {
                    log::info!(
                        "taa: [capstats] frame={n} cap distinct={} dominant={}/{}",
                        s.distinct, s.dominant, s.sampled
                    );
                }
            }
            let live = DEPTH_TEX.load(Ordering::Relaxed);
            if !live.is_null() {
                readback_stats(
                    dev,
                    ctx,
                    live,
                    DEPTH_W.load(Ordering::Relaxed),
                    DEPTH_H.load(Ordering::Relaxed),
                    DEPTH_FMT.load(Ordering::Relaxed),
                    &format!("livedepth{n}"),
                    n,
                );
            }
        }
    }

    // s58cap PoC: read back what the back-buffer-sized capture slot contains at
    // Present time, so the [s58cap] capture events can be judged for content
    // (fresh scene depth vs cleared). This runs after the frame's queued copies
    // have executed, so it cannot shift the unbind-moment timing under test, and
    // it adds no readback to the capture path itself.
    if crate::cfg::s58cap() {
        let bw = BACK_W.load(Ordering::Relaxed);
        let bh = BACK_H.load(Ordering::Relaxed);
        let n = RESOLVES.load(Ordering::Relaxed);
        if bw != 0 && n.is_multiple_of(60) {
            let slot = {
                let slots =
                    CAPTURES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
                slots.lock().unwrap().get(&(bw, bh)).map(|s| s.tex.0)
            };
            if let Some(slot) = slot {
                if let Some(s) = readback_stats(
                    dev,
                    ctx,
                    slot,
                    bw,
                    bh,
                    FMT_R24G8_TYPELESS,
                    &format!("s58cap{n}"),
                    n,
                ) {
                    log::info!(
                        "taa: [s58cap] present frame={} cap={:p} {}x{} distinct={} dominant={}/{} src={:p}",
                        n,
                        slot,
                        bw,
                        bh,
                        s.distinct,
                        s.dominant,
                        s.sampled,
                        S58CAP_SRC.load(Ordering::Relaxed) as *mut c_void
                    );
                }
            }
            // Checkpoint C: the resource identity the resolve binds, plus the
            // per-event checkpoint contents — each checkpoint's queue position
            // equals its copy's, so a changed checkpoint pinpoints the copy that
            // replaced the slot content.
            let csrv = CAPTURE_SRV.load(Ordering::Relaxed);
            let stex = if csrv.is_null() {
                std::ptr::null_mut()
            } else {
                crate::thunks::srv_texture(csrv)
            };
            if let Some(ring) = SMALL_TEX.get() {
                let mut parts = String::new();
                for (i, cell) in ring.iter().enumerate() {
                    let t = cell.load(Ordering::Relaxed);
                    if t.is_null() {
                        continue;
                    }
                    let v = vt(ctx);
                    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
                    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));
                    let mut msr = MappedSubresource {
                        data: std::ptr::null_mut(),
                        row_pitch: 0,
                        depth_pitch: 0,
                    };
                    let hr = f_map(
                        ctx,
                        t,
                        0,
                        MAP_READ,
                        0,
                        (&raw mut msr).cast::<c_void>(),
                    );
                    if hr != 0 || msr.data.is_null() {
                        let _ = write!(parts, " {}=map{}", i, hr_name(hr));
                        continue;
                    }
                    let len = msr.row_pitch as usize * 36;
                    if !crate::region_readable(msr.data as usize, len) {
                        let _ = write!(parts, " {}=unrd", i);
                        f_unmap(ctx, t, 0);
                        continue;
                    }
                    let bytes = std::slice::from_raw_parts(msr.data as *const u8, len);
                    let d = small_distinct(bytes, msr.row_pitch as usize, 64, 36);
                    f_unmap(ctx, t, 0);
                    let _ = write!(parts, " {i}={d}");
                }
                let slot_tex = slot.unwrap_or(std::ptr::null_mut());
                log::info!(
                    "taa: [capseq] checkpointC frame={} bound_srv={:p} bound_tex={:p} slot_tex={:p} match={} ck{}",
                    n, csrv, stex, slot_tex, stex == slot_tex, parts
                );
            }
        }
    }

    if !ensure_history(dev, desc.width, desc.height, desc.format) {
        return;
    }
    // A pause lifted while the pass was off left history holding a pre-pause
    // rendering. Requested here and performed after `save_state`, on the thread that
    // owns the context, still before the first resolve reads it.
    if CLEAR_REQUESTED.swap(0, Ordering::Relaxed) != 0 {
        HIST_CLEAR_PENDING.store(true, Ordering::Relaxed);
    }
    if !ensure_source(dev, desc.width, desc.height, desc.format) {
        return;
    }
    if histcopy_enabled() && !ensure_hist_copy(dev, desc.width, desc.height, desc.format) {
        return;
    }
    if cyclic_enabled() && !ensure_ring(dev, desc.width, desc.height, desc.format) {
        return;
    }

    let use_depth = DEPTH_MODE.load(Ordering::Relaxed) == 2;

    let (vs, ps, n_srvs, mode, diag) = pick_resolve_shaders(use_depth);
    if vs.is_null() || ps.is_null() {
        if diag {
            log::info!("taa: diag mode {mode} requested but its shaders are missing — resolve skipped");
        }
        return;
    }

    let Some(r) = gather_resolve_resources() else {
        return;
    };

    // Pull this frame's pixels into our own mirror before touching the pipeline:
    // the resolve draws into render_tex and then copies back over `surface`, so
    // the back buffer must be sampled before that happens.
    let f_copy_in: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    f_copy_in(ctx, r.src_tex, surface);
    let n = RESOLVES.load(Ordering::Relaxed);

    arm_readback_window(n);

    log_resource_identity(&r);

    if diag_readback() && rb_wanted(n) {
        readback_stats(dev, ctx, r.src_tex, desc.width, desc.height, desc.format, "in", n);
    }

    // Test 1: copy the back buffer into the mirror and straight back out again,
    // touching no pipeline state and drawing nothing. If the frame is black here
    // the copies themselves are, and nothing downstream can be the cause.
    if diag_blit() {
        f_copy_in(ctx, surface, r.src_tex);
        RESOLVES.store(n + 1, Ordering::Relaxed);
        return;
    }

    // Diagnostic modes read no constant buffer at all, so nothing is uploaded.
    let history_weight = history_weight();
    if !diag && !upload_params(ctx, desc.width, desc.height, history_weight) {
        return;
    }

    if n < 3 {
        vtdump_trace(ctx);
    }
    eprintln!("[trace] entering save_state");
    let saved = if nostate() {
        eprintln!("[trace] NOSTATE: save_state skipped");
        SavedState::default()
    } else {
        save_state(ctx, n < 3)
    };
    eprintln!("[trace] save_state returned");
    if n < 3 {
        log::debug!("taa: [trace] state saved");
    }
    // History clear, deferred from earlier in this Present. It binds its own render
    // targets and leaves the OM target null; running it after the snapshot means the
    // restore below puts the game's own OM state back over it.
    if HIST_CLEAR_PENDING.swap(false, Ordering::Relaxed) {
        clear_history();
    }
    let v = vt(ctx);

    if n < 3 {
        trace_vp_before(ctx);
    }

    set_resolve_om_state(ctx, r.render_rtv, mode);

    diag_rawdepth_pass(dev, ctx, n);

    bind_resolve_shaders(ctx, vs, ps, &saved);

    bind_resolve_srvs(ctx, &r, use_depth, diag, n_srvs);

    if n < 3 {
        trace_srv_bind(ctx, &r, use_depth, diag, n_srvs, mode);
    }

    bind_resolve_samplers_cb(ctx, diag);

    let f_topo: TopologyFn = std::mem::transmute(*v.add(CTX_TOPOLOGY));
    f_topo(ctx, TOPOLOGY_TRIANGLELIST);

    let vb = DIAG_VB_BUF.load(Ordering::Relaxed);
    let il = DIAG_VB_IL.load(Ordering::Relaxed);
    if mode == "vb" && !bind_vb_il(ctx, vb, il) {
        if !nostate() {
            restore_state(ctx, &saved);
        }
        return;
    }

    set_viewport_scissor(ctx, desc.width, desc.height);

    let trace = n < 3;
    if trace {
        trace_state_readback(ctx, &r, vs, ps, il, vb, mode, desc.width, desc.height);
    }
    if trace {
        log::debug!("taa: [trace] state set, drawing");
    }
    draw_resolve(ctx, trace);

    copy_resolve_out(ctx, surface, r.render_tex, trace);
    // Cyclic ring: store this frame's RAW pixels (the mirror, not the resolved output that
    // copy_resolve_out just wrote over `surface`) for the next three resolves, then advance
    // the frame counter. Done after the draw so the ring still held k-1..k-3 while this
    // frame's resolve read it.
    if cyclic_enabled() && !diag {
        let slot = FRAME_N.load(Ordering::Relaxed) as usize % 3;
        let f_copy_ring: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
        f_copy_ring(ctx, RING_TEX[slot].load(Ordering::Relaxed), r.src_tex);
        FRAME_N.store(FRAME_N.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    }
    let rb = diag_readback() && rb_wanted(n);
    if rb {
        // This is what actually gets presented.
        readback_stats(dev, ctx, surface, desc.width, desc.height, desc.format, "back", n);
    }

    if !nostate() {
        restore_state(ctx, &saved);
    }
    if trace {
        log::debug!("taa: [trace] state restored");
    }
    if rb {
        post_resolve_readbacks(dev, ctx, &r, desc.width, desc.height, desc.format, n);
    }

    // Marker-only depth modes (SHOWDEPTH 1/2/4/5) present a diagnostic marker but
    // must not seed it into the ping-pong history, or the marker ghosts back as
    // history when the mode turns off. Freezing the index keeps the history pinned
    // to the last normal frame. Mode 3 (pulse) deliberately feeds back to show
    // decay, and normal resolves advance as usual, so only marker modes skip this.
    if !marker_depth_mode() {
        HIST_INDEX.store(r.idx as u32 + 1, Ordering::Relaxed);
    }
    RESOLVES.store(n + 1, Ordering::Relaxed);
    if n < 5 || (n + 1).is_multiple_of(300) {
        log::info!(
            "taa: resolve #{} {}x{} fmt={} mode={mode} depth={} history_w={history_weight} (hr deferred)",
            n + 1, desc.width, desc.height, desc.format, use_depth
        );
    }
    if n < 3 || (n + 1).is_multiple_of(300) {
        report_camera(n);
    }
}

// ---------------------------------------------------------------------------
// Unit tests: the pure helpers behind the resolve's constant-buffer upload and
// capture selection. No D3D calls, no shared section.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    // Serializes the tests that drive back_size() through the BACK_W/BACK_H
    // atomics; cargo runs unit tests in parallel threads.
    static BACK_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn identity_is_the_multiplicative_unit() {
        let i = identity();
        for (r, row) in i.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                assert_eq!(*v, if r == c { 1.0 } else { 0.0 });
            }
        }
    }

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn transpose_for_hlsl_swaps_rows_and_columns_and_is_an_involution() {
        let m = [
            [1.0, 2.0, 3.0, 4.0],
            [5.0, 6.0, 7.0, 8.0],
            [9.0, 10.0, 11.0, 12.0],
            [13.0, 14.0, 15.0, 16.0],
        ];
        let t = transpose_for_hlsl(m);
        for i in 0..4 {
            for j in 0..4 {
                assert_eq!(t[i][j], m[j][i]);
            }
        }
        // Transposing twice returns the original — the cbuffer layout must be
        // recoverable, and the identity default must survive the round trip.
        assert_eq!(transpose_for_hlsl(t), m);
        assert_eq!(transpose_for_hlsl(identity()), identity());
    }

    #[test]
    fn capture_rank_prefers_screen_shape_then_size() {
        // Drive back_size() through the private atomics, then restore the
        // previous values so parallel tests never inherit them.
        let _guard = BACK_LOCK.lock().unwrap();
        let (ow, oh) = back_size();
        BACK_W.store(640, Ordering::Relaxed);
        BACK_H.store(360, Ordering::Relaxed);

        // Screen-shaped outranks every square attachment regardless of size:
        // a 512x512 shadow map (262k px) must not displace a 640x360 screen
        // depth (230k px).
        assert!(capture_rank(640, 360) > capture_rank(512, 512));
        // Within the screen-shaped class the larger buffer wins.
        assert!(capture_rank(1280, 720) > capture_rank(640, 360));
        // Within the square class the larger wins too.
        assert!(capture_rank(1024, 1024) > capture_rank(256, 256));
        // A zero-sized attachment never outranks a real one.
        assert!(capture_rank(640, 360) > capture_rank(0, 0));

        BACK_W.store(ow, Ordering::Relaxed);
        BACK_H.store(oh, Ordering::Relaxed);
    }

    #[test]
    #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
    fn hr_name_is_the_twos_complement_32bit_hex_form() {
        // hr_name is a formatter, not a name table: HRESULT is i32 and the log
        // shows the canonical 32-bit two's-complement hex — "0x" prefix,
        // lowercase digits, zero-padded to 8 (width 10 including the prefix).
        // The table pins the codes as the loader/DXGI reports them.
        assert_eq!(hr_name(0), "0x00000000"); // S_OK
        assert_eq!(hr_name(1), "0x00000001"); // S_FALSE
        assert_eq!(hr_name(0x8000_4005_u32 as i32), "0x80004005"); // E_FAIL
        assert_eq!(hr_name(0x8000_0005_u32 as i32), "0x80000005"); // E_UNEXPECTED
        assert_eq!(hr_name(0x8007_0057_u32 as i32), "0x80070057"); // E_INVALIDARG
        assert_eq!(hr_name(0x8007_000E_u32 as i32), "0x8007000e"); // E_OUTOFMEMORY
        assert_eq!(hr_name(0x887A_0001_u32 as i32), "0x887a0001"); // DXGI_ERROR_INVALID_CALL
        assert_eq!(hr_name(i32::MIN), "0x80000000");
    }

    #[test]
    fn screen_shaped_boundaries_and_ties() {
        // Exact aspect tie: same ratio as the back buffer at any scale.
        assert!(shaped_like_back(640, 360, 640, 360)); // same size
        assert!(shaped_like_back(1280, 720, 640, 360)); // 2x
        assert!(shaped_like_back(320, 180, 640, 360)); // half
        // Equal w/h ties only when the back buffer is square too.
        assert!(shaped_like_back(1000, 1000, 800, 800));
        assert!(!shaped_like_back(1000, 1000, 640, 360)); // square vs 16:9
        // Near-16:9 inside the 2% band: 1366x768 is ~0.05% off 1920x1080.
        assert!(shaped_like_back(1366, 768, 1920, 1080));
        assert!(shaped_like_back(1280, 720, 1920, 1080));
        // Band edge is strict: exactly 2% off is OUT, just under is IN.
        assert!(shaped_like_back(101, 100, 100, 100)); // 1% off -> in
        assert!(!shaped_like_back(102, 100, 100, 100)); // exactly 2% -> out
        // Degenerate back sizes: never screen-shaped (guarded before the divide).
        assert!(!shaped_like_back(640, 360, 0, 360));
        assert!(!shaped_like_back(640, 360, 640, 0));
        // Degenerate attachment dims: NaN/inf ratios are never "close".
        assert!(!shaped_like_back(0, 0, 640, 360));
        assert!(!shaped_like_back(640, 0, 640, 360));
    }

    #[test]
    fn capture_rank_edges() {
        let _guard = BACK_LOCK.lock().unwrap();
        let (ow, oh) = back_size();
        BACK_W.store(640, Ordering::Relaxed);
        BACK_H.store(360, Ordering::Relaxed);

        // Equal pixel count, different shape class: shape decides, not size.
        // 480x480 and 640x360 are both 230400 px; screen-shaped wins.
        assert_eq!(480 * 480, 640 * 360);
        assert!(capture_rank(640, 360) > capture_rank(480, 480));

        // Ties inside the screen class rank by pixel count exactly.
        assert_eq!(capture_rank(640, 360), capture_rank(640, 360));
        assert_eq!(
            capture_rank(1280, 720),
            capture_rank(640, 360) + (1280 * 720 - 640 * 360) as u64
        );

        // Zero-sized attachments rank 0 — the same value that means "nothing
        // proven captured yet", so they can never displace a real capture.
        assert_eq!(capture_rank(0, 0), 0);
        assert_eq!(capture_rank(0, 360), 0);
        assert!(capture_rank(1, 1) > capture_rank(0, 0));

        // The pixel term is u64: large sizes do not wrap.
        assert!(capture_rank(1 << 20, 1 << 20) > capture_rank((1 << 20) - 1, (1 << 20) - 1));

        // Documented arithmetic edge: the shape bit is 1<<40, so a square
        // attachment with more than ~2^40 pixels outranks a small screen-shaped
        // one. Unreachable in practice, but the ranking is pure arithmetic.
        assert!(capture_rank((1 << 20) + 1, (1 << 20) + 1) > capture_rank(640, 360));

        BACK_W.store(ow, Ordering::Relaxed);
        BACK_H.store(oh, Ordering::Relaxed);
    }

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn taa_wrappers_forward_to_the_shared_cfg() {
        // The resolve reads these three through taa.rs's private wrappers; pin
        // that they forward to the shared section instead of re-deriving
        // defaults locally. Values are restored: the section is process-wide.
        let dt0 = crate::cfg::depth_threshold();
        let hw0 = crate::cfg::history_weight();
        let dm0 = crate::cfg::diag_mode_code();

        crate::cfg::set_depth_threshold(0.75);
        crate::cfg::set_history_weight(0.25);
        crate::cfg::set_diag_mode(2);

        assert_eq!(depth_threshold(), 0.75);
        assert_eq!(history_weight(), 0.25);
        assert_eq!(diag_mode(), "pass");

        crate::cfg::set_depth_threshold(dt0);
        crate::cfg::set_history_weight(hw0);
        crate::cfg::set_diag_mode(dm0);
    }
}

