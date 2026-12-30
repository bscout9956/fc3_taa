//! The TAA resolve pass: offscreen resources + the per-frame resolve draw,
//! driven from `thunk_present` after the game finishes the frame and before
//! DXGI presents. Everything is gated on `FC3_TAA=1` (unset = pass-through).
//!
//! Key hazards: the resolve cannot sample the back buffer and render into it
//! in one draw (simultaneous SRV/RTV), so it ping-pongs two offscreen textures
//! and copies the result back; pipeline state is saved/restored around the
//! draw or the next frame is corrupted; shader bytecode is embedded at build
//! time (`include_bytes!`), so `d3dcompiler_47.dll` is never loaded at runtime.

use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::d3d::{
    BufferDesc, Viewport, transpose_for_hlsl, CreateBufferFn, CreateShaderFn, GetOmBlendFn,
    GetOmDsFn, GetShaderFn, GetTopologyFn, GetViewportsFn, GetVbFn, OmBlendFn, OmDsFn, PsCbFn,
    PsSrvFn, PsSrvSetFn, SetShaderFn, ViewportsFn, VsCbFn,
};

// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
type HRESULT = i32;

// ---------------------------------------------------------------------------
// Vtable slots. Every number was read out of the local Windows SDK
// (10.0.26100.0) with tools/input/vtslot.py — MIDL `typedef struct IXxxVtbl` member
// order IS the vtable order.
// ---------------------------------------------------------------------------

// ID3D11Device (43 slots)
pub(crate) const DEV_CREATE_BUFFER: usize = 3;
pub(crate) const DEV_CREATE_TEXTURE2D: usize = 5;
pub(crate) const DEV_CREATE_SRV: usize = 7;
pub(crate) const DEV_CREATE_RTV: usize = 9;

pub(crate) const DEV_CREATE_VS: usize = 12;
pub(crate) const DEV_CREATE_PS: usize = 15;
pub(crate) const DEV_CREATE_RS: usize = 22;
pub(crate) const DEV_CREATE_SAMPLER: usize = 23;
/// Stage 6 (§1.8): EVENT-query creation for the async validation ring.
pub(crate) const DEV_CREATE_QUERY: usize = 24;
pub(crate) const DEV_GET_IMMEDIATE_CONTEXT: usize = 40;

// ID3D11DeviceContext (115 slots)
pub(crate) const CTX_VS_CB: usize = 7;
pub(crate) const CTX_PS_SRV: usize = 8;
pub(crate) const CTX_PS_SHADER: usize = 9;
pub(crate) const CTX_PS_SAMPLERS: usize = 10;
pub(crate) const CTX_VS_SHADER: usize = 11;
pub(crate) const CTX_DRAW: usize = 13;
pub(crate) const CTX_MAP: usize = 14;
pub(crate) const CTX_UNMAP: usize = 15;
pub(crate) const CTX_PS_CB: usize = 16;
pub(crate) const CTX_IA_SET_IL: usize = 17;
pub(crate) const CTX_IA_SET_VB: usize = 18;
pub(crate) const CTX_TOPOLOGY: usize = 24;
pub(crate) const CTX_OM_RT: usize = 33;
pub(crate) const CTX_OM_BLEND: usize = 35;
pub(crate) const CTX_OM_DS: usize = 36;
pub(crate) const CTX_RS_STATE: usize = 43;
pub(crate) const CTX_RS_VIEWPORTS: usize = 44;
pub(crate) const CTX_RS_SCISSORS: usize = 45;
pub(crate) const CTX_COPY_RESOURCE: usize = 47;
/// Stage 6 (§1.8): `ID3D11DeviceContext::GetData` — EVENT-query poll at
/// Present-time ingestion (§6.1 G3: signals completion, validates no content).
pub(crate) const CTX_GET_DATA: usize = 29;
/// `ID3D11DeviceContext::End` — what signals an EVENT query: EVENT needs only
/// End (no Begin); GetData stays S_FALSE until the stream reaches it.
pub(crate) const CTX_END: usize = 28;
pub(crate) const CTX_VS_GET_CB: usize = 72;
pub(crate) const CTX_PS_GET_SRV: usize = 73;
pub(crate) const CTX_PS_GET_SHADER: usize = 74;
pub(crate) const CTX_PS_GET_SAMPLERS: usize = 75;
pub(crate) const CTX_VS_GET_SHADER: usize = 76;
pub(crate) const CTX_PS_GET_CB: usize = 77;
pub(crate) const CTX_IA_GET_IL: usize = 78;
pub(crate) const CTX_IA_GET_VB: usize = 79;
pub(crate) const CTX_IA_GET_TOPOLOGY: usize = 83;
pub(crate) const CTX_OM_GET_RT: usize = 89;
pub(crate) const CTX_OM_GET_BLEND: usize = 91;
pub(crate) const CTX_OM_GET_DS: usize = 92;
pub(crate) const CTX_RS_GET_STATE: usize = 94;
pub(crate) const CTX_RS_GET_VIEWPORTS: usize = 95;
pub(crate) const CTX_RS_GET_SCISSORS: usize = 96;

// Geometry / hull / domain shader stages. The resolve binds only VS and PS, so
// a stage the game left bound would still run alongside ours: save, unbind for
// the resolve, restore after. ID3D11DeviceContext is a standalone vtable
// hierarchy, so slot = 7 + position (verified against all 30+ anchors above).
pub(crate) const CTX_GS_SHADER: usize = 23;
pub(crate) const CTX_HS_SHADER: usize = 60;
pub(crate) const CTX_DS_SHADER: usize = 64;
pub(crate) const CTX_GS_GET_SHADER: usize = 82;
pub(crate) const CTX_HS_GET_SHADER: usize = 98;
pub(crate) const CTX_DS_GET_SHADER: usize = 102;

/// D3D11 allows eight render targets, sixteen viewports and sixteen scissors;
/// restoring a smaller count silently clears the game's remaining bindings.
const RT_SLOTS: u32 = 8;
const RS_SLOTS: u32 = 16;

/// Constant-buffer slots per shader stage; more runs off the driver's array.
const CB_SLOTS: u32 = 14;

// IDXGISwapChain (18 slots)
pub(crate) const SC_GET_DEVICE: usize = 7;
pub(crate) const SC_GET_BUFFER: usize = 9;

// ID3D11Texture2D (11 slots)
pub(crate) const TEX_GET_DESC: usize = 10;

// ID3D11View (8 slots, inherited by ID3D11DepthStencilView); GetResource is how
// a clear target is traced back to its texture.
pub(crate) const DSV_GET_RESOURCE: usize = 7;

pub(crate) const OBJ_ADDREF: usize = 1;
pub(crate) const OBJ_RELEASE: usize = 2;

// ---------------------------------------------------------------------------
// DXGI_FORMAT / D3D11 constants, all read from the local Windows SDK
// (10.0.26100.0): shared/dxgiformat.h, um/d3d11.h, um/d3dcommon.h.
//
// Two traps: D3D11_BIND_* is NOT DXGI_USAGE_* (BIND_RENDER_TARGET is 0x20,
// DXGI_USAGE_RENDER_TARGET_OUTPUT is 2 — swapping them yields E_INVALIDARG
// from CreateRenderTargetView); and D3D11_RTV_DIMENSION vs D3D_SRV_DIMENSION
// are separate enums whose numbers disagree (1DARRAY is 3 in the SRV enum).
// ---------------------------------------------------------------------------

const FMT_UNKNOWN: u32 = 0;
// SRV-compatible view format for a typeless D24S8 resource: D24_UNORM_S8_UINT
// itself is not a shader-resource format, so probing it never works.
pub(crate) const FMT_R24_UNORM_X8_TYPELESS: u32 = 46;
/// The typeless shape the game's depth-stencil textures are actually created in.
pub(crate) const FMT_R24G8_TYPELESS: u32 = 44;
// shared/dxgiformat.h:29 — 16, not 10 (10 is R16G16B16A16_FLOAT).

// um/d3d11.h:1226 enum D3D11_BIND_FLAG
pub(crate) const BIND_SHADER_RESOURCE: u32 = 0x8;
pub(crate) const BIND_RENDER_TARGET: u32 = 0x20;
pub(crate) const BIND_DEPTH_STENCIL: u32 = 0x40;
const BIND_CONSTANT_BUFFER: u32 = 0x4;

// um/d3d11.h:1217 enum D3D11_USAGE
pub(crate) const USAGE_DEFAULT: u32 = 0;
const USAGE_DYNAMIC: u32 = 2;
pub(crate) const USAGE_STAGING: u32 = 3;

// um/d3d11.h:1193 and um/d3dcommon.h:315 — separate enums, both put 2D at 4.
const RTV_DIM_TEXTURE2D: u32 = 4;
pub(crate) const SRV_DIM_TEXTURE2D: u32 = 4;

// um/d3dcommon.h:132
const TOPOLOGY_TRIANGLELIST: u32 = 4;
const CULL_NONE: u32 = 1;
const FILL_SOLID: u32 = 3;
// D3D11_FILTER is a bitfield (mip=0x01, magnification=0x04, minification=0x10),
// not a simple enumeration; the driver rejects bits outside 0xFFFFFE2A, so the
// shorthand-looking 2 comes back E_INVALIDARG. Measured on this device: 0x00/
// 0x01/0x15 accepted, 0x02/0x03 rejected.
const FILTER_MIN_MAG_MIP_POINT: u32 = 0x00;
const FILTER_MIN_MAG_MIP_LINEAR: u32 = 0x15;
const ADDRESS_CLAMP: u32 = 3;
// um/d3d11.idl:556 D3D11_USAGE: DEFAULT=0, IMMUTABLE=1, DYNAMIC=2, STAGING=3
// um/d3d11.idl:574 D3D11_CPU_ACCESS_FLAG: WRITE=0x10000, READ=0x20000
const CPU_ACCESS_WRITE: u32 = 0x0001_0000;
pub(crate) const CPU_ACCESS_READ: u32 = 0x0002_0000;
// D3D11_MAP: READ=1, WRITE=2, READ_WRITE=3, WRITE_DISCARD=4, WRITE_NO_OVERWRITE=5
pub(crate) const MAP_READ: u32 = 1;
const MAP_WRITE_DISCARD: u32 = 4;
// um/d3d11.h:6442 D3D11_QUERY: EVENT = 0 (signals command completion only,
// §6.1 G3 — validates no content).
pub(crate) const QUERY_EVENT: u32 = 0;
// um/d3d11.h:6439 ASYNC_GETDATA_DONOTFLUSH: poll without flushing — Present-
// time ingestion never waits on the GPU (§1.8 event 3).
pub(crate) const GETDATA_DONOTFLUSH: u32 = 0x1;

/// um/d3d11.h:6469 struct D3D11_QUERY_DESC { D3D11_QUERY Query; UINT MiscFlags; }
#[repr(C)]
pub(crate) struct QueryDesc {
    pub query_type: u32,
    pub misc_flags: u32,
}

/// um/d3d11.h:2228 `D3D11_MAPPED_SUBRESOURCE`: Map's last parameter points here
/// and Map writes all of it unconditionally — a bare `void**` overflows the
/// neighbouring stack slots and throws away `RowPitch`, which readbacks need
/// because pitch is implementation-defined.
#[repr(C)]
pub(crate) struct MappedSubresource {
    pub data: *mut c_void,
    pub row_pitch: u32,
    pub depth_pitch: u32,
}

// The callee writes the whole struct unconditionally, so the layout must match
// um/d3d11.h exactly. Asserts pin the 32-bit layout (the shipped one); other
// pointer widths keep the field order with a pointer-sized pData.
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
// Shader bytecode: compiled at build time by build.rs (tools/shaderc,
// D3DCompile) from src/shaders/*.hlsl into OUT_DIR/shaders/. DXBC is
// architecture-neutral, so x64-compiled blobs load into the 32-bit device.
// ---------------------------------------------------------------------------

static VS_DEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_vs_depth.cso"));
static PS_DEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_ps_depth.cso"));
static VS_NODEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_vs_nodepth.cso"));
static PS_NODEPTH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_ps_nodepth.cso"));
// Post-resolve sharpen (TAA_PLAN M1): its own fullscreen pair. The
// DEPTH_REJECTION variants are identical for a shader that never reads depth;
// the _depth pair is embedded.
static VS_SHARPEN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_sharpen_vs_depth.cso"));
static PS_SHARPEN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_sharpen_ps_depth.cso"));

// ---------------------------------------------------------------------------
// POD structs: field-by-field mirrors of the SDK types, layout-checked below;
// padded to at least the real size so a raw-vtable read never under-allocates.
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

// Byte-for-byte layout guards for descriptors handed straight to the device
// over a raw vtable: a reordered field compiles fine while feeding the runtime
// garbage (how SamplerDesc once passed MaxAnisotropy = 0). Size AND per-field
// offsets are checked — the mis-ordered SamplerDesc was also 52 bytes, so a
// size assert alone would wave it through. Offsets counted by hand from
// um/d3d11.h (Texture2DDesc:2812, SamplerDesc:6034).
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

/// Field order is `D3D11_SAMPLER_DESC`'s verbatim (um/d3d11.h:6034). An earlier
/// version put BorderColor/MinLOD/MaxLOD before `MipLODBias`, feeding
/// `MaxAnisotropy` a zero — outside the legal 1..16 range.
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

/// `DXGI_SCISSOR_RECT`
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ScissorRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}


/// Motion-vector search cost weights: depth dominates over linear-light colour
/// error so a neighbouring surface at a different distance cannot win on colour.
const MV_DEPTH_WEIGHT: f32 = 1.0;
const MV_COLOR_WEIGHT: f32 = 0.5;

/// Matches the `TaaParams` cbuffer in `taa_resolve.hlsl` — edit both together.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct TaaParams {
    /// World <- view, current frame. Not inv(VP): cond(VP) is 4.4e7 on this
    /// camera, so the composed float32 inverse is lossy (`camera::inv_view`).
    pub(crate) inv_view_cur: [[f32; 4]; 4],
    pub(crate) view_proj_prev: [[f32; 4]; 4],
    /// m00, m11, m22, m23 of the current projection: lets the shader recover `w`
    /// from depth instead of assuming it.
    pub(crate) proj_cur: [f32; 4],
    pub(crate) jitter_cur: [f32; 4],
    pub(crate) jitter_prev: [f32; 4],
    pub(crate) resolve: [f32; 4],
    pub(crate) inv_res: [f32; 4],
    /// World -> clip of history frames k-1..k-3, transposed on upload like
    /// `view_proj_prev`; only the cyclic accumulation (gCyclic.x) reads these.
    pub(crate) view_proj_m2: [[[f32; 4]; 4]; 3],
    /// Cyclic, fixed grid, motion grid, adaptive static edge trial selector.
    pub(crate) cyclic: [f32; 4],
    pub(crate) motion_static: [f32; 4],
    /// x = skygeom: accept sky-onto-geometry history taps.
    pub(crate) sky: [f32; 4],
    /// Motion-vector stage: x = enable, y = search radius px, z/w = depth/colour
    /// cost weights. See `docs/MOTION_VECTOR.md`.
    pub(crate) motion_vec: [f32; 4],
    pub(crate) sight_slices: [f32; 4],
    /// x = force-accept diagnostic (§14): 1 bypasses the static path's per-pixel
    /// phase-repeat colour check so every pixel takes the four-tap average.
    pub(crate) diag: [f32; 4],
}

impl TaaParams {
    #[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
    fn new(w: u32, h: u32) -> TaaParams {
        TaaParams {
            // Identity until the real matrices arrive; the shader only reads
            // these when gResolve.w > 0.5, so identity is inert, not wrong.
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
            motion_static: [0.0; 4],
            sky: [0.0; 4],
            motion_vec: [0.0; 4],
            sight_slices: [-1.0; 4],
            diag: [0.0; 4],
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

// ---------------------------------------------------------------------------
// Function-pointer types.
// ---------------------------------------------------------------------------

type QiFn = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
pub(crate) type CreateTexture2DFn = unsafe extern "system" fn(
    *mut c_void, *const Tex2DDesc, *const c_void, *mut *mut c_void,
) -> HRESULT;
pub(crate) type CreateSrvFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *const SrvDesc, *mut *mut c_void,
) -> HRESULT;
pub(crate) type CreateRtvFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *const RtvDesc, *mut *mut c_void,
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
type PsSamplersFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
type DrawFn = unsafe extern "system" fn(*mut c_void, u32, u32);
/// The resolve is one oversized fullscreen triangle: (-1,-1) (3,-1) (-1,3).
const RESOLVE_VERT_COUNT: u32 = 3;
// ID3D11DeviceContext::Map — six parameters; stdcall means the callee pops the
// stack, so an extra argument desynchronises esp on return.
pub(crate) type MapFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, u32, u32, u32, *mut MappedSubresource,
) -> HRESULT;
pub(crate) type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
// Stage 6 (§1.8): CreateQuery(This, pQueryDesc, ppQuery) /
// GetData(This, pAsync, pData, DataSize, GetDataFlags). GetData returns S_OK
// once the EVENT query signaled, S_FALSE while not — the poll class the
// no-worker-thread default relies on.
pub(crate) type CreateQueryFn = unsafe extern "system" fn(
    *mut c_void, *const QueryDesc, *mut *mut c_void,
) -> HRESULT;
pub(crate) type GetDataFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *mut c_void, u32, u32,
) -> HRESULT;
pub(crate) type EndFn = unsafe extern "system" fn(*mut c_void, *mut c_void);
type TopologyFn = unsafe extern "system" fn(*mut c_void, u32);
// IASetInputLayout(This, pInputLayout)
type SetIlFn = unsafe extern "system" fn(*mut c_void, *mut c_void);
// IAGetInputLayout(This, ppInputLayout) — two parameters. A declared third
// pushed 12 bytes while the callee's `ret 8` popped 8, drifting esp by 4.
type GetIlFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
// IASetVertexBuffers(This, StartSlot, NumBuffers, ppVertexBuffers, pStrides, pOffsets)
type SetVbFn = unsafe extern "system" fn(
    *mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32,
);
pub(crate) type OmRtFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
type RsStateFn = unsafe extern "system" fn(*mut c_void, *mut c_void);
// CopyResource and ClearRenderTargetView return void; declaring either HRESULT
// logs whatever the callee left in EAX as a failure code (session 44 printed
// pointer-shaped "hr" values that meant nothing). Not every method is void —
// check the header per method: d3d11.h CopyResource 6398 (void), Map 6236
// (HRESULT), Unmap 6243 (void).
pub(crate) type CopyResourceFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);
type GetRsFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
type ScissorsFn = unsafe extern "system" fn(*mut c_void, u32, *const ScissorRect);
type GetScissorsFn = unsafe extern "system" fn(*mut c_void, *mut u32, *mut ScissorRect);
pub(crate) type GetOmRtFn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void);

// ---------------------------------------------------------------------------
// State. Present runs only on the game's render thread; the atomics are for
// the compiler's sake, not real contention.
// ---------------------------------------------------------------------------

static INIT_TRIED: AtomicU32 = AtomicU32::new(0);
static READY: AtomicU32 = AtomicU32::new(0);

static VS_DEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_DEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_OBJECT_VECTORS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_FOLIAGE_VECTORS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_STABLE_CURRENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static STABLE_CURRENT_LAST: AtomicBool = AtomicBool::new(false);
static STABLE_CURRENT_ACTIVE_LOGGED: AtomicBool = AtomicBool::new(false);
static STABLE_CURRENT_INACTIVE_LOGGED: AtomicBool = AtomicBool::new(false);
static VS_NODEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_NODEPTH_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SAMPLER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Linear, for history only: the sub-pixel jitter offsets (rook 2x2 at +-0.25 px
/// or Halton(2,3)) would round to single texels under point sampling, throwing
/// away the information the jitter collects. Current frame and depth stay point.
static SAMPLER_LINEAR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RS_CULL_NONE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

// Post-resolve sharpen (TAA_PLAN M1). SHARPEN_TEX is the pass's output: the
// resolve writes the ping-pong slot, the sharpen pass reads that slot and
// writes SHARPEN_TEX, and the blit to the back buffer presents it. The
// history stays raw — sharpening inside the resolve PS would feed the
// sharpened output back into accumulation. Created lazily, only while the
// flag is on; dimensions tracked so a resize recreates the pair.
static VS_SHARPEN_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PS_SHARPEN_OBJ: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHARPEN_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHARPEN_RTV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// 16-byte CB: x = amount, y = 1/width, z = 1/height (mirrors gSharp).
static SHARPEN_CB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHARPEN_W: AtomicU32 = AtomicU32::new(0);
static SHARPEN_H: AtomicU32 = AtomicU32::new(0);
static SHARPEN_FMT: AtomicU32 = AtomicU32::new(0);

// Two history buffers ping-pong: HIST_TEX[i] is the render target on even frames
// and the history source on odd ones (and vice versa).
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
/// Whether the history holds a real resolve. False after every clear or
/// (re)creation, which holds the next frame at weight 0 instead of blending the
/// cleared black (see `upload_params`).
pub(crate) static HIST_VALID: AtomicBool = AtomicBool::new(false);
/// History clear requested; performed after `save_state` so the ordinary restore
/// repairs the clear's own render-target binding.
static HIST_CLEAR_PENDING: AtomicBool = AtomicBool::new(false);
/// Last Present found no new camera publication (reported in the cam line).
pub(crate) static CAM_STALE: AtomicBool = AtomicBool::new(false);
/// One-shot guard for the [ident] resource-identity line in the resolve.
static IDENT_LOGGED: AtomicBool = AtomicBool::new(false);

// Source cache: our own texture mirroring the swapchain's back buffer plus its
// SRV. The back buffer cannot be sampled directly (see ensure_source), so each
// frame it is copied here first.
static SRC_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SRC_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SRC_W: AtomicU32 = AtomicU32::new(0);
static SRC_H: AtomicU32 = AtomicU32::new(0);
static SRC_FMT: AtomicU32 = AtomicU32::new(0);

// --- Motion-correct cyclic accumulation (gCyclic) -----------------------------
// First three previous colors support the resolve; the adaptive motion grid
// also keeps the four same-phase colors from the preceding rook cycle.
pub(crate) const BASIC_RING_LEN: usize = 3;
pub(crate) const REPEAT_RING_LEN: usize = 7;
static RING_TEX: [AtomicPtr<c_void>; REPEAT_RING_LEN] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; REPEAT_RING_LEN];
static RING_SRV: [AtomicPtr<c_void>; REPEAT_RING_LEN] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; REPEAT_RING_LEN];
pub(crate) static RING_LEN: AtomicUsize = AtomicUsize::new(0);
static RING_W: AtomicU32 = AtomicU32::new(0);
static RING_H: AtomicU32 = AtomicU32::new(0);
static RING_FMT: AtomicU32 = AtomicU32::new(0);
/// Frame counter for the ring; incremented once per present after the resolve copy.
pub(crate) static FRAME_N: AtomicU32 = AtomicU32::new(0);

/// The single monotonic "now" the depth system stamps observations with (§3.1:
/// `FRAME_N` becomes the frame counter the depth system reads).
pub(crate) fn current_frame() -> u64 {
    resolves_now()
}

/// The resolve counter the depth system's capture records stamp with (§3.1:
/// the frame counter the depth system reads, never writes).
pub(crate) fn resolves_now() -> u64 {
    u64::from(RESOLVES.load(Ordering::Relaxed))
}
/// View-projections of frames k-1..k-3 (transposed, newest first). rustc 1.96
/// rejects a `LazyLock` static initializer for this nested-array type.
static VP_HIST: OnceLock<Mutex<[[[f32; 4]; 4]; 3]>> = OnceLock::new();
/// Whether this Present pushed a VP history entry; the ring copy consumes it so
/// a camera-less Present cannot advance `FRAME_N` without pushing a matrix.
static RING_VP_PUSHED: AtomicBool = AtomicBool::new(false);

/// Camera-presented Presents that skipped the ring copy (logged capped).
static RING_SKIP_LOGGED: AtomicU32 = AtomicU32::new(0);
/// Ring frames holding copied content, capped at three: the shader's cyclic
/// branch has no per-slot validity input, so the enable flag stays off until the
/// ring is full (post-(re)creation resolves run the EMA path instead of
/// sampling uninitialized textures).
pub(crate) fn ring_valid_count() -> u32 {
    FRAME_N.load(Ordering::Relaxed).min(3)
}

fn ring_slot(frame: u32) -> usize {
    frame as usize % RING_LEN.load(Ordering::Relaxed)
}

/// Release the ring and restart its bookkeeping (textures, SRVs, FRAME_N,
/// VP_HIST) together, so re-enabling cyclic mode cannot consume stale history.
unsafe fn invalidate_ring() {
    for i in 0..REPEAT_RING_LEN {
        release(RING_SRV[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
        release(RING_TEX[i].swap(std::ptr::null_mut(), Ordering::Relaxed));
    }
    RING_W.store(0, Ordering::Relaxed);
    RING_H.store(0, Ordering::Relaxed);
    RING_FMT.store(0, Ordering::Relaxed);
    RING_LEN.store(0, Ordering::Relaxed);
    FRAME_N.store(0, Ordering::Relaxed);
    if let Some(h) = VP_HIST.get() {
        *h.lock().unwrap() = [identity(), identity(), identity()];
    }
    log::info!("taa: cyclic ring invalidated (counter and VP history reset)");
}

// Readback only: a USAGE_STAGING texture to copy a resource into for byte
// inspection; created on demand, sized to what is read back (CopyResource
// requires identical format and size). Sole remaining consumer: the reason-map
// histogram diagnostic ([hist], SHOWDEPTH=5), outside the depth system.
pub(crate) static STAGING_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static STAGING_W: AtomicU32 = AtomicU32::new(0);
static STAGING_H: AtomicU32 = AtomicU32::new(0);
static STAGING_FMT: AtomicU32 = AtomicU32::new(0);

// Stage 7: the legacy depth publication statics (DEPTH_TEX/SRV/MODE/W/H/FMT),
// the tracker's hold logic and `publish_depth_source` are deleted — `depthsys`
// is the sole depth authority, policy = `DepthPolicy` (REVIEW.md A11).
// Back-buffer size, refreshed every present. Depth candidate selection needs it:
// FC3 creates a 640x360 helper depth buffer *after* the real one, so a
// "newest candidate wins" policy latches the wrong texture.
static BACK_W: AtomicU32 = AtomicU32::new(0);
static BACK_H: AtomicU32 = AtomicU32::new(0);
// Stage 3: the candidate registry moved to `depthsys` (§2.1/§3.1) — structural
// identities, owned references, policy eviction replace the old wipe-at-cap
// pointer scan (REVIEW.md A1).

static RESOLVES: AtomicU32 = AtomicU32::new(0);
static SKIP_LOGGED: AtomicU32 = AtomicU32::new(0);
static DEV_CTX_LOGGED: AtomicU32 = AtomicU32::new(0);

static CLEAR_NO_RES_LOGGED: AtomicU32 = AtomicU32::new(0);
static CLEAR_NOT_TEX_LOGGED: AtomicU32 = AtomicU32::new(0);

// Stage 4 (§2.1): the borrowed-alias capture group and the (w,h)-keyed stamp
// map are gone; capture state lives in `depthsys::CaptureManager` (budgeted
// slot pool + per-capture `CaptureRecord`s, §1.3), read directly by consumers.

/// Diagnostic cap for the unconditional per-clear log in `note_clear_dsv`: a silent
/// gate miss and a hook that never fires must be distinguishable from the log alone.
static CLEAR_CALL_LOGGED: AtomicU32 = AtomicU32::new(0);

#[allow(dead_code)]  // stage 2: capture-attempt path removed; [snap] vocabulary kept for stage 4/6 observation
static SNAP_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Validation state, logged once per run so a stopped probe is never mistaken
/// for one that found nothing (§5.2). With `FC3_TAA_VALIDATE` on, the stage-6
/// async ValidationManager runs; with it off, the disabled line is emitted.
fn note_validation_disabled() {
    static NOTED: AtomicBool = AtomicBool::new(false);
    if !NOTED.swap(true, Ordering::Relaxed) {
        if crate::cfg::validation() {
            log::info!(
                "taa: [dgate] validation: stage-6 async validation active (staging ring + EVENT queries, Present-time ingestion, FC3_TAA_VALIDATE=1)"
            );
        } else {
            log::info!(
                "taa: [dgate] validation: disabled (stage-6 async validation implemented; FC3_TAA_VALIDATE=1 enables it)"
            );
        }
    }
}

// --- depth acquisition and validation state (migration stage 2) -------------------
//
// Stage 2 (§7) removed the synchronous production readbacks (`depth_verdict`
// re-probe, `[mdprobe]`/`[omic]` content probes, `[mdpres]` sweep, `readback_stats`,
// verdict/attempt caches, shared staging serialization). The proven acquisition
// path — the async GPU-to-GPU copy at the OM unbind moment (F5/s73–s74) — stays.
/// Call counters for the A-E trace cadence: stable every-120th-callback cadence
/// regardless of which hook path advances the resolve counter.
static MDSNAP_TICK: AtomicU32 = AtomicU32::new(0);
static MDCAP_TICK: AtomicU32 = AtomicU32::new(0);

/// Budget for the chained inner-observer census ([omic], see `omic_probe`).
const OMIC_CAP: u32 = 4000;
static OMIC_USED: AtomicU32 = AtomicU32::new(0);
/// One [omic] census line per texture per this many resolved frames (the engine
/// re-binds the same DSV ~20x/frame, so spacing keeps the census readable).
const OMIC_FRAME_SPACING: u32 = 2;
/// texture -> frame of its last [omic] census line.
static OMIC_LAST: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();

/// Freshness window (resolved frames): a capture counts as fresh this long after
/// its last capture. Freshness is the capture record's own frame (§1.5 rule 5),
/// read via `depthsys::last_capture_frame`; the same window gates selector
/// eligibility (§1.5) and the publication read (§1.9).
const CAP_FRESH_FRAMES: u32 = 240;
static FULL_DEPTH_OM_BIND: AtomicU32 = AtomicU32::new(0);
static FULL_DEPTH_OM_UNBIND: AtomicU32 = AtomicU32::new(0);
static FULL_DEPTH_PS_READ: AtomicU32 = AtomicU32::new(0);

// Stage 5 (§2.1): the rank accumulator is deleted; the screen-shape-then-size
// preference survives as predicates inside `depthsys`' DepthSelector (§1.5).

/// Set while the resolve installs its own OM state. `set_resolve_om_state`
/// unbinds the game's depth DSV (it draws into a proxy render target), and that
/// DSV change looks like a renderer bind change to the observer — capturing the
/// outgoing attachment would copy post-clear depth over the valid capture right
/// before the resolve samples it. Narrowly scoped: only the resolve's own OM call
/// is suppressed; the game's DSV observations are untouched.
static RESOLVE_OM_ACTIVE: AtomicBool = AtomicBool::new(false);

/// RAII: holds `RESOLVE_OM_ACTIVE` for the resolve's OM setup, reset even on
/// panic or early return.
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
/// capture before the renderer replaces it. Geometry never traverses a hooked
/// context, so the bind change is the only observable capture event.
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
    snapshot_tex(ctx, crate::intercept::thunks::dsv_texture(dsv), "om");
}

// Compare the actual context state against the OM hooks when full-size copies stop.
unsafe fn trace_depth_sources(ctx: *mut c_void, native_dsv: *mut c_void, frame: u32, size: (u32, u32)) {
    let tracked_dsv = crate::LAST_DSV.load(Ordering::Relaxed);
    let cached_resource = crate::depth::depthsys::dsv_view_texture(native_dsv);
    let mut resource = std::ptr::null_mut();
    if !native_dsv.is_null() {
        let get_resource: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
            std::mem::transmute(*vt(native_dsv).add(DSV_GET_RESOURCE));
        get_resource(native_dsv, &raw mut resource);
    }
    let _resource = OwnedRef(resource);
    let mut desc = Tex2DDesc::default();
    if !resource.is_null() {
        let texture = qi(resource, &IID_ID3D11_TEXTURE2D);
        let _texture = OwnedRef(texture);
        if !texture.is_null() {
            let get_desc: TexGetDescFn = std::mem::transmute(*vt(texture).add(TEX_GET_DESC));
            get_desc(texture, &raw mut desc);
        }
    }
    log::info!(
        "taa: [depth-sources] frame={frame} ctx={ctx:p} native_dsv={native_dsv:p} native_resource={resource:p} native_size={}x{} tracked_dsv={tracked_dsv:p} cached_resource={cached_resource:p} full_bind={} full_unbind={} full_ps_read={} full_capture={:?}",
        desc.width,
        desc.height,
        FULL_DEPTH_OM_BIND.load(Ordering::Relaxed),
        FULL_DEPTH_OM_UNBIND.load(Ordering::Relaxed),
        FULL_DEPTH_PS_READ.load(Ordering::Relaxed),
        crate::depth::depthsys::last_capture_frame(size.0, size.1),
    );
}

/// Second, phase-shifted observation moment: snapshot the depth-candidate DSV on
/// every OM call where it is *bound*, not only on bind changes. The unbind moment
/// ("om") always reads the attachment after the engine's depth clear in the merged
/// single-image build; the bind moment lands at a different point of the GPU
/// timeline and is the phase that can hold written depth. Stage 2 removed the
/// verdict-gated capture path (with the synchronous readbacks), so this moment is
/// observation-only until stage 4 rebuilds acquisition around the single
/// proven capture mechanism.
///
/// # Safety
/// `ctx` must be a valid, live device context and `dsv` a valid, live
/// depth-stencil view. Null arguments are checked and return early.
pub unsafe fn bind_snapshot(ctx: *mut c_void, dsv: *mut c_void) {
    if dsv.is_null() {
        return;
    }
    snapshot_tex(ctx, crate::intercept::thunks::dsv_texture(dsv), "omi");
}

/// Chained inner-observer moment (`[omic]`): a census of the back-buffer-sized
/// depth candidate bound at this OM call, executed from the second chained
/// callback (`thunk_omset_rt_cap`) AFTER the outer callback's snapshot GPU work
/// has been queued — the GPU-timeline phase shift the two-image build had by
/// accident, and the phase that read written scene depth. Stage 2 removed the
/// synchronous content probe and the re-capture it drove; the chained observer
/// stays as a marker-gated census (budgeted, spaced) until stage 6 restores
/// async validation. Marker-gated, so normal resolves pay nothing.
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
    let tex = crate::intercept::thunks::dsv_texture(dsv);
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
    OMIC_USED.fetch_add(1, Ordering::Relaxed);
    log::info!(
        "taa: [omic] frame={now} ctx={:p} tex={:p} {}x{} bound (content probe removed: validation disabled)",
        ctx, tex, d.width, d.height
    );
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
    let tex = crate::intercept::thunks::srv_texture(srv);
    if tex.is_null() || !is_depth_candidate(tex) {
        return;
    }
    snapshot_tex(ctx, tex, "psr");
}

fn is_depth_candidate(tex: *mut c_void) -> bool {
    // Stage 3: registry membership (§2.1) — the pointer scan over the deleted
    // `DEPTH_ALL` vec is replaced by the owned-reference candidate registry.
    crate::depth::depthsys::is_candidate(tex as usize)
}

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
    // The one capture mechanism (stage 4, §2.1): the async GPU-to-GPU copy at
    // the OM-unbind moment (K1, F5/s73–s74) runs through `depthsys::CaptureManager`
    // (budgeted pool §1.6, `CaptureRecord`s §1.3). Stage 7 deleted the
    // `FC3_TAA_DEPTHSEL` switch with the legacy path: normal mode always issues
    // the proven K1 capture (same gate/context/ordering, §1.7) to feed the
    // selector; freshness is the record's own frame (§1.5 rule 5).
    let bw = BACK_W.load(Ordering::Relaxed);
    let bh = BACK_H.load(Ordering::Relaxed);
    let full_size = bw != 0 && d.width == bw && d.height == bh;
    if full_size && crate::cfg::diag() {
        let stamp = match src {
            "om" => &FULL_DEPTH_OM_UNBIND,
            "omi" => &FULL_DEPTH_OM_BIND,
            _ => &FULL_DEPTH_PS_READ,
        };
        stamp.store(RESOLVES.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    if src == "om" {
        if full_size && is_depth_candidate(tex) {
            if let Some(record) = crate::depth::depthsys::capture(ctx, tex, d.width, d.height) {
                // A-E trace: capture executions while a depth marker is up, so
                // "the marker refreshes the snapshot" is observable, not inferred.
                let t = MDCAP_TICK.fetch_add(1, Ordering::Relaxed);
                if t.is_multiple_of(120) {
                    let n = RESOLVES.load(Ordering::Relaxed);
                    log::info!(
                        "taa: [mdcap] frame={} src={:p} dst={:p} {}x{}",
                        n,
                        tex,
                        record.slot_tex as *mut c_void,
                        d.width,
                        d.height
                    );
                }
            }
            return;
        }
    }
    // Stage 2: the verdict-gated capture path is gone with the synchronous
    // readbacks — without content validation there is no decide-before-copy
    // input, and capturing every unbind would restore the cleared-overwrites
    // defect. The proven async capture above is the only capture; issuance policy
    // belongs to the selector (§1.7). What remains here is marker-gated
    // observation: the per-context activity census.
    if marker_depth_mode() {
        let t = MDSNAP_TICK.fetch_add(1, Ordering::Relaxed);
        // Per-context activity summary: which contexts issue OM state changes and
        // which actually issue geometry. Answers "is the scene-rendering context
        // hooked at all" without guessing from rate-limited single-event traces.
        if t.is_multiple_of(600) {
            let om = crate::intercept::thunks::om_per_ctx();
            let (seen, with_dsv, ctxs) = crate::intercept::thunks::draw_stats();
            log::info!(
                "taa: [mdctx] frame={} om_per_ctx={:?} draws seen={} with_dsv={} ecl={} draw_ctxs={:?}",
                RESOLVES.load(Ordering::Relaxed),
                om,
                seen,
                with_dsv,
                crate::intercept::thunks::ecl_count(),
                ctxs
            );
        }
    }
}

/// # Safety
/// `ctx` must be a valid, live context and `dsv` a valid, live depth-stencil
/// view; a null `dsv` returns early. The function dereferences `dsv`'s vtable.
pub unsafe fn note_clear_dsv(ctx: *mut c_void, dsv: *mut c_void) {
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

    // Diagnostic: first clears this image sees with their gate inputs, so a hook
    // that never fires and a gate that silently misses are tellable apart.
    let n = CLEAR_CALL_LOGGED.fetch_add(1, Ordering::Relaxed);
    if n < 10 {
        log::info!(
            "taa: [clear-dbg] #{} tex={:p} fmt={} {}x{} samples={} bind={:#x} back={}x{} ctx={:p}",
            n, tex, desc.format, desc.width, desc.height, desc.sample_count, desc.bind_flags,
            BACK_W.load(Ordering::Relaxed), BACK_H.load(Ordering::Relaxed), ctx
        );
    }

    // Stage 4 (§2.1 KEEP-AS-OBSERVATION): the clear hook records clear
    // observations only — its capture trigger is gone; the one capture mechanism
    // fires at the OM-unbind moment (K1).
}

/// # Safety
/// `tex` must be a valid, live `ID3D11Texture2D` and `desc` must describe it;
/// a null `tex` returns early.
pub(crate) unsafe fn note_depth_texture(dev: *mut c_void, tex: *mut c_void, desc: &Tex2DDesc) {
    // Stage 3/7: discovery and ownership belong to the registry (§2.1) — fresh
    // identity per registration, owned reference, policy eviction at the cap.
    crate::depth::depthsys::register_from_create(dev, tex, desc);
}

/// Depth-rejection threshold, `gResolve.y`: the shader rejects history whose depth
/// differs by more than this fraction. A large value disables rejection — with it
/// on, a *wrong* reprojection gets rejected and falls back to the current frame,
/// so a broken reprojection would look clean and the test would prove nothing.
fn depth_threshold() -> f32 {
    crate::cfg::depth_threshold()
}

/// History blend weight. Shipping default 0.5: measured softening grows with
/// weight over jittered FXAA'd frames (`TAA_AUDIT.md` §3). The shader gates on
/// `gResolve.w` and blends by `gResolve.x`.
fn history_weight() -> f32 {
    crate::cfg::history_weight()
}

/// Log every distinct swapchain pointer that reaches us: if the game creates more
/// than one and we hook a secondary, the resolve runs against a surface that never
/// reaches the screen — indistinguishable from a broken resolve.
fn note_swapchain(swapchain: *mut c_void) {
    static SEEN: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    let ptr = swapchain as usize;
    if !seen.contains(&ptr) {
        seen.push(ptr);
        log::info!("taa: swapchain #{} obj={ptr:#x}", seen.len());
    }
}

/// Pause state lives in the shared section (camera.rs `OFF_TAA_OFF`): the jitter
/// patcher and the resolve sit on different hook paths and must not disagree.
/// Kept apart from ENABLED so the startup log cannot lie about how the run launched.
/// The local flag here is only the request to clear history on resume — the clear
/// must happen on the render thread, where only the resolve runs.
static CLEAR_REQUESTED: AtomicU32 = AtomicU32::new(0);

#[must_use]
pub fn runtime_paused() -> bool {
    crate::camera::taa_paused()
}

// ---------------------------------------------------------------------------
// HUD status reads: plain snapshots of the atomics the resolve writes, read from
// the Present thread between the resolve and the original Present — the one point
// where every value is coherent for the frame just drawn.
// ---------------------------------------------------------------------------

/// Resolves completed so far, stored as n+1 — the number of the NEXT resolve.
pub fn resolve_count() -> u32 {
    RESOLVES.load(Ordering::Relaxed)
}

pub fn history_valid() -> bool {
    HIST_VALID.load(Ordering::Relaxed)
}

/// Depth-availability readout: the selector's policy (§2.1 `DEPTH_MODE`
/// REPLACED row).
#[must_use]
pub fn depth_mode_name() -> &'static str {
    match crate::depth::depthsys::policy() {
        crate::depth::depthsys::DepthPolicy::Published => "published",
        crate::depth::depthsys::DepthPolicy::None => "none",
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
    // Resuming onto pre-pause history would blend two different renderings: ask
    // for a clear rather than converging from stale data.
    if !paused {
        request_history_clear();
    }
    log::info!(
        "taa: runtime toggle -> TAA {}",
        if paused { "OFF (F9)" } else { "ON (F9)" }
    );
    paused
}

/// Queue a history reset for the render thread before the next enabled resolve.
pub(crate) fn request_history_clear() {
    CLEAR_REQUESTED.store(1, Ordering::Relaxed);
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
        log::info!(
            "taa: FC3_TAA={} -> resolve pass {} [mode=FULL]",
            if on { "1" } else { "0" },
            if on { "ENABLED" } else { "disabled (default)" }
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

/// Crashlog resolve-span marker: "resolve begin"/"resolve end" on
/// construction/drop, so every early return still closes the span. Returns None
/// when the trace is off (a disabled build pays nothing beyond the check).
struct ResolveSpan;

impl ResolveSpan {
    fn new() -> Option<ResolveSpan> {
        if !crate::diag::crashlog::enabled() {
            return None;
        }
        crate::diag::crashlog::line(format!(
            "resolve begin sc_resolves={}",
            RESOLVES.load(Ordering::Relaxed)
        ));
        Some(ResolveSpan)
    }
}

impl Drop for ResolveSpan {
    fn drop(&mut self) {
        crate::diag::crashlog::line("resolve end");
    }
}

pub(crate) unsafe fn release(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let f: ReleaseFn = std::mem::transmute(*vt(p).add(OBJ_RELEASE));
    f(p);
}

/// IUnknown::AddRef — the owned-reference counterpart of `release`; the
/// `PublishedDepthSlot` uses it so the publication owns its SRV reference (§1.4).
pub(crate) unsafe fn addref(p: *mut c_void) -> *mut c_void {
    if p.is_null() {
        return p;
    }
    let f: AddRefFn = std::mem::transmute(*vt(p).add(OBJ_ADDREF));
    f(p);
    p
}

/// Owns one COM reference, released exactly once on scope exit. `on_present`'s
/// many early returns make per-path release error-prone; the guard makes
/// "once, on every path" structural. Holds the reference until the function
/// returns: every copy that reads/writes the surface needs it alive.
pub(crate) struct OwnedRef(pub(crate) *mut c_void);

/// A COM reference allowed to live in a `static`: raw pointers are not `Sync`,
/// so this wrapper says the pointer is only touched under its mutex.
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

pub(crate) fn hr_name(hr: HRESULT) -> String {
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
    // Create once so the HUD/console can enable reconstruction without a relaunch.
    {
        let code = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_stable_current_ps_depth.cso"));
        let mut shader = std::ptr::null_mut();
        let hr = fps(dev, code.as_ptr(), code.len(), nulls.as_ptr(), &raw mut shader);
        if hr >= 0 && !shader.is_null() {
            PS_STABLE_CURRENT.store(shader, Ordering::Relaxed);
        } else {
            log::warn!("stable current resolve unavailable: {}", hr_name(hr));
        }
    }
    if crate::vectors::foliage_vectors::available() {
        let code = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_foliage_resolve_ps_depth.cso"));
        let mut foliage = std::ptr::null_mut();
        let hr = fps(dev, code.as_ptr(), code.len(), nulls.as_ptr(), &raw mut foliage);
        if hr >= 0 && !foliage.is_null() { PS_FOLIAGE_VECTORS.store(foliage, Ordering::Relaxed); }
        else { log::warn!("[foliage vectors] resolve shader unavailable: {}", hr_name(hr)); }
    }
    // Always created: auto-NPC vectors are a runtime HUD toggle, so this resolve
    // shader must exist even when no object-vector mode is armed at init. The
    // per-frame objects_bound gate decides when it is actually bound.
    {
        let code = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_object_vectors_ps_depth.cso"));
        let mut shader = std::ptr::null_mut();
        let hr = fps(dev, code.as_ptr(), code.len(), nulls.as_ptr(), &raw mut shader);
        if hr >= 0 && !shader.is_null() {
            PS_OBJECT_VECTORS.store(shader, Ordering::Relaxed);
        } else {
            log::warn!("[object vectors] live resolve shader unavailable: {}", hr_name(hr));
        }
    }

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

    // Sharpen pair (M1): best-effort. A null object makes sharpen_pass bail
    // and the blit fall back to the unsharpened resolve, so a failure here
    // must not sink the resolve itself.
    let mut vs = std::ptr::null_mut();
    let hr = fvs(dev, VS_SHARPEN.as_ptr(), VS_SHARPEN.len(), nulls.as_ptr(), &raw mut vs);
    if hr != 0 || vs.is_null() {
        log::warn!("taa: CreateVertexShader(sharpen) hr={} — sharpen disabled", hr_name(hr));
    } else {
        VS_SHARPEN_OBJ.store(vs, Ordering::Relaxed);
    }
    let mut ps = std::ptr::null_mut();
    let hr = fps(dev, PS_SHARPEN.as_ptr(), PS_SHARPEN.len(), nulls.as_ptr(), &raw mut ps);
    if hr != 0 || ps.is_null() {
        log::warn!("taa: CreatePixelShader(sharpen) hr={} — sharpen disabled", hr_name(hr));
    } else {
        PS_SHARPEN_OBJ.store(ps, Ordering::Relaxed);
    }

    true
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
    // Both texture and views must exist: a failed creation can leave the texture
    // stored with a null RTV (the retry's release loop cleans that up).
    // Dimensions are stored only on full success, so a half-built pair never
    // satisfies this guard.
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
    // Parity index refers to these textures; start from slot 0 — the new pair is
    // cleared below and a stale parity would be wrong.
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

    // Deferred, not done here: `clear_history` binds its own render targets and
    // leaves the OM target null, and `ensure_history` runs before `save_state`, so
    // clearing here would snapshot the nulled OM and restore it over the game's.
    // Requested instead, performed after the snapshot so the ordinary restore repairs it.
    HIST_CLEAR_PENDING.store(true, Ordering::Relaxed);
    true
}

/// Clear both history buffers. Render thread only.
unsafe fn clear_history(ctx: *mut c_void) {
    let fclear: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32) =
        std::mem::transmute(*vt(ctx).add(50));
    let fset_rt: OmRtFn = std::mem::transmute(*vt(ctx).add(CTX_OM_RT));
    let zero = [0.0f32; 4];
    // RTV goes in the render-target array, not the depth-stencil argument of
    // OMSetRenderTargets: an earlier version passed the history RTV as the DSV,
    // briefly binding a colour view where a depth view belongs.
    for cell in &HIST_RTV {
        let rtv = cell.load(Ordering::Relaxed);
        let rtvs: [*mut c_void; 1] = [rtv];
        fset_rt(ctx, 1, rtvs.as_ptr(), std::ptr::null_mut());
        fclear(ctx, rtv, zero.as_ptr());
    }
    let null_rt: [*mut c_void; 1] = [std::ptr::null_mut()];
    fset_rt(ctx, 1, null_rt.as_ptr(), std::ptr::null_mut());
    // The buffers now hold cleared black, which is not history: `upload_params`
    // holds the next frame at weight 0 rather than blending it in.
    HIST_VALID.store(false, Ordering::Relaxed);
    log::info!("taa: history buffers cleared");
}

/// Ensure an SRV-able mirror of the swapchain's back buffer so the resolve
/// shader can sample the current frame.
///
/// The back buffer itself cannot carry an SRV: the swapchain creates its buffers
/// with `D3D11_BIND_RENDER_TARGET` only, and `CreateShaderResourceView` validates
/// bind flags, answering `E_INVALIDARG` (0x80070057) however correct the descriptor
/// is (byte-identical history descriptors succeed, isolating the cause to the
/// resource). So we own the source instead: a plain texture with the SRV bind
/// flag, copied into from the back buffer each frame — a full-screen blit,
/// negligible next to the scene render it protects.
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

/// The raw-frame ring for the cyclic accumulation. `BIND_SHADER_RESOURCE` only
/// (never a render target), byte-identical descriptor to the source mirror;
/// released and recreated whenever size/format change.
unsafe fn ensure_ring(dev: *mut c_void, w: u32, h: u32, fmt: u32, len: usize) -> bool {
    if RING_W.load(Ordering::Relaxed) == w
        && RING_H.load(Ordering::Relaxed) == h
        && RING_FMT.load(Ordering::Relaxed) == fmt
        && RING_LEN.load(Ordering::Relaxed) == len
        && !RING_TEX[0].load(Ordering::Relaxed).is_null()
    {
        return true;
    }
    invalidate_ring();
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
    for i in 0..len {
        let mut t = std::ptr::null_mut();
        let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut t);
        if hr != 0 || t.is_null() {
            log::info!("taa: CreateTexture2D(ring{i}) hr={}", hr_name(hr));
            invalidate_ring();
            return false;
        }
        RING_TEX[i].store(t, Ordering::Relaxed);
        let mut s = std::ptr::null_mut();
        let hr = fsrv(dev, t, &raw const sdesc, &raw mut s);
        if hr != 0 || s.is_null() {
            log::info!("taa: CreateSRV(ring{i}) hr={}", hr_name(hr));
            invalidate_ring();
            return false;
        }
        RING_SRV[i].store(s, Ordering::Relaxed);
    }
    RING_W.store(w, Ordering::Relaxed);
    RING_H.store(h, Ordering::Relaxed);
    RING_FMT.store(fmt, Ordering::Relaxed);
    RING_LEN.store(len, Ordering::Relaxed);
    log::info!("taa: cyclic ring {w}x{h} fmt={fmt} slots={len}");
    true
}

/// Push this present's previous-frame view-projection (transposed) into the ring,
/// newest first, so `VP_HIST`[0..3] describes frames k-1..k-3.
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

/// A `USAGE_STAGING` texture matching `fmt` at `w`x`h`, for readback only.
pub(crate) unsafe fn ensure_staging(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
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
        // Whether USAGE_STAGING may carry CPU_ACCESS_READ is not settled by the
        // local docs: ask the device — retry without it and log both HRESULTs.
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

/// What a staging readback says about a buffer's *contents*: `dominant` is the
/// largest run of identical sampled pixels — a cleared buffer is one run, a
/// written one many. This is what lets validation choose a depth attachment by
/// content instead of by which one unbound last.
///
/// Stage 2 removed its only producer (the synchronous probe); kept per
/// `REDESIGN_SPEC` §2.1 for the stage-6 `ValidationManager`, which constructs it
/// from staging-ring samples.
#[allow(dead_code)]  // producer removed stage 2; kept for stage-6 ValidationManager (§2.1)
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
    /// Two tests, because either alone misfires: a clear value collapses the
    /// distinct count, but a 98%-sky buffer passes it while carrying almost no
    /// information, so the off-mode share must clear a floor too. Measured in-world:
    /// a real 1280x720 scene depth read 70648 distinct at 46% off-mode; cleared
    /// attachments read 1–2 distinct.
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

/// Count the rejection-reason map (SHOWDEPTH=5) and log the histogram.
///
/// The shader paints every pixel with its first rejection reason's colour, so the
/// buckets are mutually exclusive and reconcile against the pixel count — an
/// accept/reject tally cannot tell "no depth" from "off screen", which need opposite
/// fixes. Byte-exact matching against pure primaries (blending is off, so a written
/// pixel is exactly the shader's colour and 8-bit rounding cannot merge reasons);
/// anything unmatched is reported as `unmatched`, keeping an undrawn render target
/// from being misread as "every pixel is sky". Reads `tex` through a same-format
/// staging copy — bounded, delayed, mapped-once, no synchronous render-path work.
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
        &raw mut msr,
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

/// Depth-reading diagnostic markers (`FC3_TAA_SHOWDEPTH` = 1 grayscale, 2 validity
/// mask, 4 linearised depth, 5 rejection reason). They present a marker and read
/// live depth, but must NOT seed it into the ping-pong history (it would ghost back
/// when the mode turns off). `SHOWDEPTH=3` (history-feedback pulse) is excluded: it
/// exists to show the marker decaying through history, so it feeds back.
pub(crate) fn marker_depth_mode() -> bool {
    let sd = crate::cfg::showdepth();
    (sd > 0.5 && sd < 2.5) || sd > 3.5
}

/// Camera frame indices of the matrices the last upload used, for the `cam #N` line:
/// recorded here because `frame_index()` advances inside `take_for_present` before
/// the log line runs.
pub(crate) static CAMF_CUR: AtomicU32 = AtomicU32::new(u32::MAX);
pub(crate) static CAMF_PREV: AtomicU32 = AtomicU32::new(u32::MAX);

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
    ps_srvs: [*mut c_void; 19],
    ps_samplers: [*mut c_void; 16],
    ps_cbs: [*mut c_void; CB_SLOTS as usize],
    vs_cbs: [*mut c_void; CB_SLOTS as usize],
}

/// Step marker for `save_state`: the resolve died inside here with no further log
/// line and every slot verified correct, so naming each step on the way through is
/// the only way to tell "crashed" from "returned garbage". Gated on `trace`
/// (save_state runs every frame; the log has a hard line budget).
unsafe fn step(trace: bool, tag: &str) {
    if trace {
        log::info!("taa: [save] {tag}");
        // stderr mirror: the log file has stopped being trustworthy about the crash
        // site (adjacent markers vanish), so an unbuffered stream records it too.
        eprintln!("[save] {tag}");
    }
}

#[allow(clippy::similar_names, clippy::many_single_char_names)]  // bindings mirror D3D11 context-method abbreviations and SavedState fields
unsafe fn save_state(ctx: *mut c_void, trace: bool) -> SavedState {
    let mut s = SavedState::default();
    let v = vt(ctx);
    step(trace, "om_get_rt");
    let f_get_rt: GetOmRtFn = std::mem::transmute(*v.add(CTX_OM_GET_RT));
    // All eight slots: a proxy that promises not to disturb the host pipeline
    // cannot assume FC3 binds only one or two — restoring a shorter array would
    // clear whatever occupied the rest.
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

    // The resolve binds only VS and PS: any of these the game had bound would
    // still run on our draw, so save/unbind/restore them. Their SRVs/samplers/CBs
    // stay alone — inert with no shader attached to the stage.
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
    f_get_srv(ctx, 0, s.ps_srvs.len() as u32, s.ps_srvs.as_mut_ptr());

    step(trace, "ps_get_samplers");
    let f_get_samp: PsSamplersFn = std::mem::transmute(*v.add(CTX_PS_GET_SAMPLERS));
    f_get_samp(ctx, 0, 16, s.ps_samplers.as_mut_ptr());

    step(trace, "ps_get_cb");
    let f_get_pscb: PsCbFn = std::mem::transmute(*v.add(CTX_PS_GET_CB));
    f_get_pscb(ctx, 0, CB_SLOTS, s.ps_cbs.as_mut_ptr());

    // Slot 72, not 7: slot 7 is VSSetConstantBuffers, so reaching for it here
    // would *bind* CBVs over the game's instead of reading them back. (Slot 72's
    // suspected crash-on-return was a stale DLL, not this call — TAA_MOD_NOTES.md.)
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

    // Vertex buffer slot 0 (the slot DIAG=vb overwrites). Unlike the input
    // layout, IASetVertexBuffers(NULL) is routine, so restore unconditionally —
    // an unbind is a legal, meaningful value here (assumption flagged in
    // TAA_MOD_NOTES.md: the IL precedent shows the driver can be fragile).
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

    // Mirror the pre-draw unbind; only stages the game actually had bound are
    // touched (no NULL bind where nothing was bound — the IASetInputLayout caution).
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
    f_srv(ctx, 0, s.ps_srvs.len() as u32, s.ps_srvs.as_ptr());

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

unsafe fn upload_params(
    ctx: *mut c_void,
    w: u32,
    h: u32,
    history_weight: f32,
    capture: Option<&mut TaaParams>,
    fixed_grid_eligible: Option<bool>,
    motion: Option<bool>,
    present: u32,
) -> bool {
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
    let mut mapped = MappedSubresource { data: std::ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
    let hr = f_map(
        ctx,
        cb,
        0,
        MAP_WRITE_DISCARD,
        0,
        &raw mut mapped,
    );
    if hr != 0 {
        log::info!("taa: Map(cb) hr={}", hr_name(hr));
        return false;
    }
    if mapped.data.is_null() {
        f_unmap(ctx, cb, 0);
        return false;
    }
    let mut p = TaaParams::new(w, h);
    // A VP history entry is pushed only when a camera provider is present this
    // Present; the ring copy below consumes this flag so a camera-less Present
    // cannot advance FRAME_N without pushing a matrix (audit fix).
    RING_VP_PUSHED.store(false, Ordering::Relaxed);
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
    if p.resolve[2] == 0.0 {
        p.diag[2] = crate::cfg::motion_debug() as f32;
        p.diag[3] = if p.diag[2] == 0.0 && crate::vectors::fan_clip::edge_history_armed() {
            2.0
        } else if p.diag[2] == 3.0 && crate::vectors::fan_clip::motion_history_armed() {
            1.0
        } else {
            0.0
        };
    }
    p.sky[0] = crate::cfg::skygeom();
    // Motion-vector stage. The search only runs inside the Motion Grid geometry
    // path, so the flag is inert on the EMA and fixed-grid modes.
    p.motion_vec[0] = if crate::cfg::motion_vector() { 1.0 } else { 0.0 };
    p.motion_vec[1] = crate::cfg::motion_radius();
    p.motion_vec[2] = MV_DEPTH_WEIGHT;
    p.motion_vec[3] = MV_COLOR_WEIGHT;
    if p.resolve[2] == 4.0 {
        p.inv_res[2] = crate::cfg::depth_debug_range();
    }
    // Stage 2b: the game's own camera, decoded from its per-frame upload buffer. With no
    // decode the fields stay identity, and `resolve[3]` stays 0, so the shader takes
    // the jitter-only branch and nothing reads them — inert rather than wrong.
    let prov = crate::camera::take_for_present();
    // Borrowed, not moved: `PresentMatrices` is not Copy.
    if let Some(ref m) = prov {
        p.inv_view_cur = transpose_for_hlsl(m.inv_view_cur);
        p.view_proj_prev = transpose_for_hlsl(m.vp_prev);
        if fixed_grid_eligible.is_none() && motion.is_none() {
            push_vp_hist(&m.vp_prev);
            RING_VP_PUSHED.store(true, Ordering::Relaxed);
        }
        p.proj_cur = m.proj_cur;
        p.jitter_cur = m.jitter_cur;
        p.jitter_prev[2..4].copy_from_slice(&m.prior_raster_jitter);
        // Cyclic accumulation: upload the ring's view-projections (frames k-1..k-3) and the
        // enable flag. VP_HIST was just pushed, so [0..3] describes k-1..k-3.
        // The shader has no per-slot validity input, so the enable flag stays off
        // until the ring holds three copied frames: the first resolves after any
        // (re)creation or re-enable run the EMA path instead of sampling
        // uninitialized textures (audit fix).
        p.cyclic[0] = if fixed_grid_eligible.is_none() && motion.is_none() && cyclic_enabled() && ring_valid_count() == 3 {
            1.0
        } else {
            0.0
        };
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
    if let Some(eligible) = fixed_grid_eligible {
        let decision = crate::resolve::fixed_grid::advance(prov.as_ref(), present, eligible);
        RING_VP_PUSHED.store(decision.record, Ordering::Relaxed);
        p.cyclic[1] = if decision.ready { 1.0 } else { 0.0 };
        if decision.drop_feedback {
            p.resolve[0] = 0.0;
            if marker_depth_mode() {
                HIST_VALID.store(false, Ordering::Relaxed);
            }
        }
    }
    if let Some(eligible) = motion {
        let record = crate::resolve::motion_grid::advance(prov.as_ref(), present, eligible, &mut p);
        RING_VP_PUSHED.store(record, Ordering::Relaxed);
        if p.cyclic[2] > 0.5 {
            p.sight_slices = crate::probes::sight_probe::slices(ctx, present);
        }
    }
    if p.resolve[2] > 2.5 {
        let n = PULSE_N.fetch_add(1, Ordering::Relaxed);
        p.jitter_cur[2] = if n.is_multiple_of(PULSE_PERIOD) { 1.0 } else { 0.0 };
    }
    // One element: copy_nonoverlapping's count is in elements of T, not bytes.
    std::ptr::copy_nonoverlapping(&raw const p, mapped.data.cast::<TaaParams>(), 1);
    if let Some(capture) = capture {
        *capture = p;
    }

    f_unmap(ctx, cb, 0);
    true
}

/// Resolve the device and immediate context for this call.
///
/// FC3 builds its device through the `D3D11CreateDevice` exports but its swapchain
/// through the DXGI factory (`dxgi_patch`), so the DEVICE/CTX statics cannot be
/// assumed filled by the same call path (the smoketest is exactly that split).
/// Instead derive both from the swapchain already held: `GetDevice` (slot 7) and
/// `GetImmediateContext` (slot 40). Both return `AddRef`'d pointers kept for the
/// process lifetime, so the cache can never dangle.
pub(crate) unsafe fn device_and_context(swapchain: *mut c_void) -> (*mut c_void, *mut c_void) {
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
        crate::intercept::hooks::ensure_device_hooks(dev);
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
    // [dsv2] The resolve image needs its own observation chain: a DSV bound on a
    // context this image never hooked leaves LAST_DSV null and the readback
    // reports "no DSV bound yet" even though the game binds one.
    crate::intercept::hooks::ensure_obs_hooks(ctx);
    // This image runs the resolve, so it needs its own clear hook: the depth capture
    // is only usable here, where BACK_W is known and the SRV can be bound.
    crate::intercept::hooks::ensure_clear_hook(ctx);
    (dev, ctx)
}

// ---------------------------------------------------------------------------
// on_present phases: each helper below is one phase of the resolve; on_present
// is the orchestrator that owns the ordering and the early returns.
// ---------------------------------------------------------------------------

/// The temporal-path resources this frame's resolve draws with, gathered once.
pub(crate) struct ResolveRes {
    pub(crate) idx: usize,
    pub(crate) other: usize,
    pub(crate) render_tex: *mut c_void,
    pub(crate) render_rtv: *mut c_void,
    pub(crate) history_srv: *mut c_void,
    pub(crate) src_tex: *mut c_void,
    pub(crate) cur_srv: *mut c_void,
}

/// Pick the resolve shader pair for the active mode. Returns (vs, ps, `n_srvs`).
unsafe fn pick_resolve_shaders(use_depth: bool) -> (*mut c_void, *mut c_void, usize) {
    if use_depth {
        (
            VS_DEPTH_OBJ.load(Ordering::Relaxed),
            PS_DEPTH_OBJ.load(Ordering::Relaxed),
            3usize,
        )
    } else {
        (
            VS_NODEPTH_OBJ.load(Ordering::Relaxed),
            PS_NODEPTH_OBJ.load(Ordering::Relaxed),
            2usize,
        )
    }
}

/// Gather the history/source resources for this frame's ping-pong slot. None if
/// any of them is missing — the caller then has nothing to draw with.
unsafe fn gather_resolve_resources() -> Option<ResolveRes> {
    let idx = (HIST_INDEX.load(Ordering::Relaxed) & 1) as usize;
    let other = 1 - idx;
    let render_tex = HIST_TEX[idx].load(Ordering::Relaxed);
    let render_rtv = HIST_RTV[idx].load(Ordering::Relaxed);
    let history_srv = HIST_SRV[other].load(Ordering::Relaxed);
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

/// Identity of the temporal path's resources, logged once: the mode-3 pulse proved
/// every other gate checks out (SRV readback, ping-pong parity, cbuffer layout,
/// draw state), so pointers settle whether these are actually distinct objects.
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

/// OM state for the resolve: bind the render target, blend off, depth test off.
///
/// # Safety
/// `ctx` must be a valid, live context and `render_rtv` a live RTV for the
/// history slot the resolve draws into.
pub(crate) unsafe fn set_resolve_om_state(ctx: *mut c_void, render_rtv: *mut c_void) {
    set_resolve_targets(ctx, &[render_rtv]);
}

unsafe fn set_resolve_targets(ctx: *mut c_void, targets: &[*mut c_void]) {
    // Suppress the capture observer for this OM-state change only: binding the
    // proxy RT with a NULL depth-stencil unbinds the game's (post-clear) DSV,
    // which would re-capture cleared depth over the valid slot.
    let _om_guard = ResolveOmGuard::new();
    let v = vt(ctx);
    let f_set_rt: OmRtFn = std::mem::transmute(*v.add(CTX_OM_RT));
    f_set_rt(ctx, targets.len() as u32, targets.as_ptr(), std::ptr::null_mut());

    // Blend off: the resolve writes whole pixels, it does not composite.
    let f_blend: OmBlendFn = std::mem::transmute(*v.add(CTX_OM_BLEND));
    let disabled_blend: *mut c_void = std::ptr::null_mut();
    let factor = [0.0f32; 4];
    f_blend(ctx, disabled_blend, factor.as_ptr(), 0xffff_ffff);

    // Depth test off: we are writing colour into our own texture.
    let f_ds: OmDsFn = std::mem::transmute(*v.add(CTX_OM_DS));
    f_ds(ctx, std::ptr::null_mut(), 0);
}

/// Bind the RS state and the VS/PS pair; unbind tessellation/geometry stages the
/// game left on — they would still run on our draw, and `restore_state` re-binds
/// them afterwards. Their SRVs/samplers/CBs stay alone (inert without a shader),
/// and only stages the game actually had bound are touched (no NULL binds where
/// nothing was bound).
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

static NDBIND_TICK: AtomicU32 = AtomicU32::new(0);

/// Edge-triggered transition log for the normal-mode depth state, so a run can
/// see exactly when validation became unavailable and came back.
fn log_depth_state(capture_bound: bool) {
    static STATE: AtomicU32 = AtomicU32::new(u32::MAX);
    let cur = u32::from(capture_bound);
    let prev = STATE.swap(cur, Ordering::Relaxed);
    if prev != cur {
        log::info!(
            "taa: [depthstate] normal mode -> {}",
            if capture_bound {
                "capture-bound (fresh validated capture at t2)"
            } else {
                "no-depth (nodepth permutation, t2 unbound, jitter-only reprojection)"
            }
        );
    }
}

/// t0 = current frame, t1 = history, t2 = depth (depth variant only).
#[allow(clippy::cast_possible_truncation)]  // bounded SRV counts; ring-index wrap arithmetic is by design
unsafe fn bind_resolve_srvs(
    ctx: *mut c_void,
    r: &ResolveRes,
    use_depth: bool,
    n_srvs: usize,
    published: Option<crate::depth::depthsys::PublishedDepth>,
    ring: bool,
    motion_depth: bool,
) {
    let v = vt(ctx);
    // t0=current, t1=history, t2=depth; the cyclic ring adds t3..t5 (raw frames k-1..k-3,
    // bound newest-first). Only when the cyclic branch will actually run.
    let mut srvs = [std::ptr::null_mut(); 13];
    srvs[0] = r.cur_srv;
    srvs[1] = r.history_srv;
    if use_depth {
        // Marker modes present a live depth view sourced from the capture pool
        // (stage 7: the legacy DEPTH_SRV probe static is deleted). Normal
        // resolves bind the selector's publication snapshot.
        let mut depth = std::ptr::null_mut();
        let mut origin = "none";
        let mut full_fresh = false;
        // Stage 4: the pool's most recent capture replaces the deleted
        // CAPTURE_SRV/CAPTURE_W/H borrowed-alias group (§2.1).
        let latest = crate::depth::depthsys::latest_slot();
        if marker_depth_mode() {
            // The most recent capture is the marker's depth source at any size:
            // in the merged build the engine leaves the attachment cleared
            // in-world, while the written scene depth is a half-res field.
            if let Some((_, srv, _, _)) = latest {
                depth = srv as *mut c_void;
                origin = "capture";
            }
            // Prefer a freshly captured back-buffer-sized view (full-res scene
            // depth while live), falling back to the most recent capture when it
            // has gone stale. Freshness is the capture record's own frame (§1.5
            // rule 5) — a (w,h) match could not inherit another source's stamp.
            let bw = BACK_W.load(Ordering::Relaxed);
            let bh = BACK_H.load(Ordering::Relaxed);
            if bw != 0 {
                let now = resolves_now();
                full_fresh = crate::depth::depthsys::last_capture_frame(bw, bh)
                    .is_some_and(|s| crate::depth::depthsys::capture_fresh(s, now, CAP_FRESH_FRAMES));
                if full_fresh {
                    if let Some((_, srv)) = crate::depth::depthsys::slot_ptrs(bw, bh) {
                        depth = srv as *mut c_void;
                        origin = "capture_full";
                    }
                }
            }
        } else if let Some(p) = published {
            // Normal mode binds the selector's publication (§2.1 KEEP-adapted
            // row). The caller gated use_depth on this same snapshot, so it is
            // non-null whenever the depth variant is active.
            depth = p.srv.0;
            origin = "published";
        }
        srvs[2] = depth;
        // A-E trace: which depth resource the diagnostic shader binds and where it
        // came from, every 120 resolved frames so the marker window stays readable.
        if marker_depth_mode() {
            let n = RESOLVES.load(Ordering::Relaxed);
            if n.is_multiple_of(120) {
                let (cap, cw, ch) =
                    latest.map_or((0usize, 0u32, 0u32), |(_t, s, w, h)| (s, w, h));
                log::info!(
                    "taa: [mdbind] frame={n} bound={:p} origin={} cap={:p} ({}x{}) back={}x{} full_fresh={}",
                    depth,
                    origin,
                    cap as *mut c_void,
                    cw,
                    ch,
                    BACK_W.load(Ordering::Relaxed),
                    BACK_H.load(Ordering::Relaxed),
                    full_fresh,
                );
            }
        } else {
            // Normal-mode proof of what the depth variant binds: every 120
            // resolved frames — slot SRV, size, capture provenance, record age.
            let t = NDBIND_TICK.fetch_add(1, Ordering::Relaxed);
            if t.is_multiple_of(120) {
                let n = RESOLVES.load(Ordering::Relaxed);
                let (cw, ch) = latest.map_or((0, 0), |(_, _, w, h)| (w, h));
                let rec = crate::depth::depthsys::capture_record(cw, ch);
                let src = rec.map_or(0u64, |r| r.src as u64);
                let age = rec.map(|r| u64::from(n).wrapping_sub(r.frame));
                // §5.2: on the published path the origin's provenance is the
                // `PublishedDepth` snapshot itself (candidate, validation,
                // confidence, capture frame ride the log line).
                let prov = published.map(|p| format!(
                    "cand={} val={} conf={} capframe={}",
                    p.candidate.key(),
                    p.validation.name(),
                    p.source_confidence.name(),
                    p.frame
                ));
                log::info!(
                    "taa: [ndbind] frame={n} bound={:p} origin={} cap={}x{} CAPTURE_SRC={:x} stamp_age={:?} {}",
                    depth,
                    origin,
                    cw,
                    ch,
                    src,
                    age,
                    prov.unwrap_or_default(),
                );
            }
        }
    }
    let repeat = motion_depth && RING_LEN.load(Ordering::Relaxed) == REPEAT_RING_LEN;
    let depth_views = crate::resolve::motion_grid::views();
    let n = if repeat { 13 } else if motion_depth { 9 } else if ring { 6 } else { n_srvs };
    if ring {
        let k = FRAME_N.load(Ordering::Relaxed);
        for j in 0..3usize {
            let frame = k.wrapping_sub(1 + j as u32);
            srvs[3 + j] = RING_SRV[ring_slot(frame)].load(Ordering::Relaxed);
            if motion_depth {
                srvs[6 + j] = depth_views[frame as usize % BASIC_RING_LEN].0;
            }
        }
        if repeat {
            for (i, srv) in srvs[9..13].iter_mut().enumerate() {
                *srv = RING_SRV[ring_slot(k.wrapping_sub(4 + i as u32))].load(Ordering::Relaxed);
            }
        }
    }
    if n > 0 {
        let f_set_srv: PsSrvSetFn = std::mem::transmute(*v.add(CTX_PS_SRV));
        f_set_srv(ctx, 0, n as u32, srvs.as_ptr());
    }
}

/// D3D11 nulls shader-resource slots automatically when a resource is bound as a
/// render target or UAV, so "we set the SRV" is not proof it survived: read the
/// slots back and log what did (caller gates on n < 3). The getter hands back
/// `AddRef`'d references, released again here.
#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
unsafe fn trace_srv_bind(
    ctx: *mut c_void,
    r: &ResolveRes,
    use_depth: bool,
    n_srvs: usize,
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
        "taa: [trace] PS slots after bind: n_srvs={n_srvs} wanted=({:p},{:p},{}) bound=({flags})",
        r.cur_srv,
        r.history_srv,
        if use_depth { "depth" } else { "unused" },
    );
    for b in &bound {
        release(*b);
    }
}

/// Bind the linear samplers and the pixel constant buffer.
unsafe fn bind_resolve_samplers_cb(ctx: *mut c_void) {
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

/// Viewport and scissor are asserted *last*, immediately before the draw, so no
/// intermediate call can clobber them. A degenerate scissor rect clips every pixel
/// of a Draw while leaving `ClearRenderTargetView` untouched — the "clear paints,
/// draw does not" symptom.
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

/// Read the pipeline state back *after* setting it (caller gates on trace): a
/// setter that silently rejects its argument looks identical to a draw that ran.
#[allow(clippy::similar_names)]  // binding names deliberately parallel the COM stage abbreviations they wrap
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]  // traced state readback mirrors the D3D11 stage bindings it inspects
unsafe fn trace_state_readback(
    ctx: *mut c_void,
    r: &ResolveRes,
    vs: *mut c_void,
    ps: *mut c_void,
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

/// `ID3D11DeviceContext::Draw(VertexCount, StartVertexLocation)`. Both the diag
/// and resolve shaders are a single oversized fullscreen triangle, so the count
/// is 3 and there is no base offset.
///
/// Lesson from an earlier session: reading "`SV_VertexID` became 3, 4, 5" as proof
/// the second argument was not a vertex count is wrong — `BaseVertexLocation` is
/// *added* to the vertex index, so (0, 3) feeds 3, 4, 5 while drawing nothing
/// because the count was 0. State read back perfect, draw painted nothing, no
/// error logged, and `ClearRenderTargetView` was unaffected — "clear paints, draw
/// does not" survived because of it.
pub(crate) unsafe fn draw_resolve(ctx: *mut c_void, trace: bool) {
    let v = vt(ctx);
    let f_draw: DrawFn = std::mem::transmute(*v.add(CTX_DRAW));
    f_draw(ctx, RESOLVE_VERT_COUNT, 0);
    if trace {
        log::debug!(
            "taa: [trace] draw returned (VertexCount={RESOLVE_VERT_COUNT} StartVertexLocation=0)"
        );
    }
}

/// Copy this frame's resolved texture into the back buffer so the game's frame
/// is what actually gets presented.
unsafe fn copy_resolve_out(ctx: *mut c_void, surface: *mut c_void, render_tex: *mut c_void, trace: bool) {
    let v = vt(ctx);
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    f_copy(ctx, surface, render_tex);
    if trace {
        log::debug!("taa: [trace] copied back");
    }
}

// ---------------------------------------------------------------------------
// Post-resolve sharpen (TAA_PLAN M1).
// ---------------------------------------------------------------------------

/// Create (or recreate on size change) the sharpen output texture + RTV and the
/// amount CB. Returns false on any failure — the caller falls back to the
/// unsharpened blit, so nothing here may poison the resolve.
unsafe fn ensure_sharpen(dev: *mut c_void, w: u32, h: u32, fmt: u32) -> bool {
    if SHARPEN_CB.load(Ordering::Relaxed).is_null() {
        let fbuf: CreateBufferFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_BUFFER));
        let bdesc = BufferDesc {
            byte_width: 16,
            usage: USAGE_DYNAMIC,
            bind_flags: BIND_CONSTANT_BUFFER,
            cpu_access_flags: CPU_ACCESS_WRITE,
            misc_flags: 0,
            structure_byte_stride: 0,
        };
        let mut cb = std::ptr::null_mut();
        let hr = fbuf(dev, &raw const bdesc, std::ptr::null_mut(), &raw mut cb);
        if hr != 0 || cb.is_null() {
            log::warn!("taa: CreateBuffer(sharpen cb) hr={} — sharpen disabled", hr_name(hr));
            return false;
        }
        SHARPEN_CB.store(cb, Ordering::Relaxed);
    }

    // The output is only ever a render target — nothing samples it back — so
    // it gets BIND_RENDER_TARGET alone (the history pair needs both).
    let cw = SHARPEN_W.load(Ordering::Relaxed);
    let ch = SHARPEN_H.load(Ordering::Relaxed);
    if SHARPEN_TEX.load(Ordering::Relaxed).is_null() || cw != w || ch != h
        || SHARPEN_FMT.load(Ordering::Relaxed) != fmt {
        release(SHARPEN_RTV.swap(std::ptr::null_mut(), Ordering::Relaxed));
        release(SHARPEN_TEX.swap(std::ptr::null_mut(), Ordering::Relaxed));

        let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
        let desc = Tex2DDesc {
            width: w,
            height: h,
            mip_levels: 1,
            array_size: 1,
            format: fmt,
            sample_count: 1,
            sample_quality: 0,
            usage: USAGE_DEFAULT,
            bind_flags: BIND_RENDER_TARGET,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let mut tex = std::ptr::null_mut();
        let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut tex);
        if hr != 0 || tex.is_null() {
            log::warn!(
                "taa: CreateTexture2D(sharpen {}x{} fmt={}) hr={} — sharpen disabled",
                w, h, fmt, hr_name(hr)
            );
            SHARPEN_W.store(0, Ordering::Relaxed);
            SHARPEN_H.store(0, Ordering::Relaxed);
            return false;
        }

        let frtv: CreateRtvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_RTV));
        let rdesc = RtvDesc {
            format: FMT_UNKNOWN,
            view_dimension: RTV_DIM_TEXTURE2D,
            ..Default::default()
        };
        let mut rtv = std::ptr::null_mut();
        let hr = frtv(dev, tex, &raw const rdesc, &raw mut rtv);
        if hr != 0 || rtv.is_null() {
            release(tex);
            log::warn!("taa: CreateRenderTargetView(sharpen) hr={} — sharpen disabled", hr_name(hr));
            SHARPEN_W.store(0, Ordering::Relaxed);
            SHARPEN_H.store(0, Ordering::Relaxed);
            return false;
        }

        SHARPEN_TEX.store(tex, Ordering::Relaxed);
        SHARPEN_RTV.store(rtv, Ordering::Relaxed);
        SHARPEN_W.store(w, Ordering::Relaxed);
        SHARPEN_FMT.store(fmt, Ordering::Relaxed);
        SHARPEN_H.store(h, Ordering::Relaxed);
    }
    true
}

/// Write the current amount + inverse resolution into the sharpen CB.
unsafe fn upload_sharpen_amount(ctx: *mut c_void, w: u32, h: u32) -> bool {
    let cb = SHARPEN_CB.load(Ordering::Relaxed);
    if cb.is_null() {
        return false;
    }
    let v = vt(ctx);
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));
    let mut mapped = MappedSubresource { data: std::ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
    let hr = f_map(ctx, cb, 0, MAP_WRITE_DISCARD, 0, &raw mut mapped);
    if hr != 0 {
        log::info!("taa: Map(sharpen cb) hr={}", hr_name(hr));
        return false;
    }
    if mapped.data.is_null() {
        f_unmap(ctx, cb, 0);
        return false;
    }
    #[repr(C)]
    struct SharpParams {
        amount: f32,
        inv_w: f32,
        inv_h: f32,
        pad: f32,
    }
    let p = SharpParams {
        amount: crate::cfg::sharpen_amount(),
        inv_w: 1.0 / w as f32,
        inv_h: 1.0 / h as f32,
        pad: 0.0,
    };
    // One element: copy_nonoverlapping's count is in elements of T, not bytes.
    std::ptr::copy_nonoverlapping(&raw const p, mapped.data.cast::<SharpParams>(), 1);
    f_unmap(ctx, cb, 0);
    true
}

/// Post-resolve sharpen (TAA_PLAN M1): one fullscreen unsharp pass that reads
/// the slot the resolve just wrote and produces the image to present, while
/// the ping-pong history stays raw. Returns the texture to blit; None on any
/// failure, and the caller blits the unsharpened resolve instead.
///
/// Ordering constraint: this must run AFTER the fan-clip capture. fan_clip's
/// baseline redraw relies on the resolve's own SRV/CB/sampler bindings, which
/// this pass overwrites (slot 0 SRV, CB slot 0, one sampler).
unsafe fn sharpen_pass(
    dev: *mut c_void,
    ctx: *mut c_void,
    r: &ResolveRes,
    w: u32,
    h: u32,
    fmt: u32,
    trace: bool,
) -> Option<*mut c_void> {
    let vs = VS_SHARPEN_OBJ.load(Ordering::Relaxed);
    let ps = PS_SHARPEN_OBJ.load(Ordering::Relaxed);
    // The just-resolved slot: its SRV was created alongside its RTV in
    // ensure_history, and binding it after the resolve draw is a legal
    // RTV->SRV transition within one context (the simultaneous-bind hazard
    // the ping-pong exists for is per-draw, not per-frame).
    let srv = HIST_SRV[r.idx].load(Ordering::Relaxed);
    if vs.is_null() || ps.is_null() || srv.is_null() || !ensure_sharpen(dev, w, h, fmt) {
        return None;
    }
    let rtv = SHARPEN_RTV.load(Ordering::Relaxed);
    let cb = SHARPEN_CB.load(Ordering::Relaxed);
    let tex = SHARPEN_TEX.load(Ordering::Relaxed);
    if rtv.is_null() || cb.is_null() || tex.is_null() {
        return None;
    }
    if !upload_sharpen_amount(ctx, w, h) {
        return None;
    }

    // Same OM state as the resolve: one RT, blend off, depth off. Viewport,
    // scissor and triangle topology are still the resolve's (nothing between
    // the two draws changes them).
    set_resolve_om_state(ctx, rtv);

    let v = vt(ctx);
    let f_set_srv: PsSrvSetFn = std::mem::transmute(*v.add(CTX_PS_SRV));
    let srvs = [srv];
    f_set_srv(ctx, 0, 1, srvs.as_ptr());

    let f_set_samp: PsSamplersFn = std::mem::transmute(*v.add(CTX_PS_SAMPLERS));
    let samp = SAMPLER.load(Ordering::Relaxed);
    let samplers = [samp];
    f_set_samp(ctx, 0, 1, samplers.as_ptr());

    let f_set_pscb: PsCbFn = std::mem::transmute(*v.add(CTX_PS_CB));
    let cbs = [cb];
    f_set_pscb(ctx, 0, 1, cbs.as_ptr());

    let f_set_vs: SetShaderFn = std::mem::transmute(*v.add(CTX_VS_SHADER));
    let f_set_ps: SetShaderFn = std::mem::transmute(*v.add(CTX_PS_SHADER));
    let nulls: [*mut c_void; 1] = [std::ptr::null_mut()];
    f_set_vs(ctx, vs, nulls.as_ptr(), 0);
    f_set_ps(ctx, ps, nulls.as_ptr(), 0);

    draw_resolve(ctx, trace);
    if trace {
        log::debug!("taa: [trace] sharpen draw returned");
    }
    Some(tex)
}

/// Camera self-check (caller gates on n < 3 || (n + 1) % 300 == 0): reports the
/// decode's own numbers in-game — vp*pos must come out as (0, 0, m23, 0), and
/// decodes/rejects say whether the Unmap hook sees the buffer at all. Without it
/// a silent no-op is indistinguishable from a working decode.
unsafe fn report_camera(n: u32) {
    // Frame indices ride on this line, not in camera::report(), which runs after
    // the index advanced and could only report the wrong pair. u32::MAX prints
    // "none": no camera decode yet.
    let camf = |v: u32| if v == u32::MAX { "none".to_string() } else { v.to_string() };
    let frames = format!(
        " camframe={}/{} (cur/prev) stale={}",
        camf(CAMF_CUR.load(Ordering::Relaxed)),
        camf(CAMF_PREV.load(Ordering::Relaxed)),
        if CAM_STALE.load(Ordering::Relaxed) { "yes" } else { "no" }
    );
    // Jitter patch outcomes, counted in the section by the image that hooks Unmap.
    // Rate between two lines answers "is the offset changing every frame": ~1/present
    // right, ~0 stuck, ~2 applied twice.
    let (pok, pskip) = crate::camera::patch_stats();
    let patches = format!(" patch=ok:{pok} skip={pskip}");
    match crate::camera::report() {
        Some(r) => log::info!("taa: cam #{} {}{}{}", n + 1, r, frames, patches),
        // Log the reason too: an absent line is ambiguous; this says whether the
        // decode ran, the shared section is available, and how many buffers were
        // rejected on the way.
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
#[allow(clippy::cast_possible_truncation)]  // i686 target: index fits u32
#[allow(clippy::too_many_lines)]  // per-present pipeline orchestration; splitting it would be a restructure (out of scope)
pub unsafe fn on_present(swapchain: *mut c_void, present: u32) {
    crate::game::daylight::on_present(swapchain, present);
    crate::probes::roof_trace::on_present(swapchain);
    let pre_ui_handled = crate::resolve::ui_boundary::at_present(swapchain, present);
    crate::vectors::viewmodel_vectors::advance(swapchain, present);
    if pre_ui_handled {
        return;
    }
    if crate::probes::static_capture::present(swapchain) {
        return;
    }
    resolve(swapchain, present, false);
}

#[allow(clippy::too_many_lines)]
pub(crate) unsafe fn resolve(swapchain: *mut c_void, present: u32, pre_ui: bool) {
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
    // V1 census: the context the resolve actually issues on, correlated
    // against the OM-hook contexts in the census dump.
    crate::depth::depthsys::note_resolve_ctx(ctx);
    if !ensure_init(dev) {
        return;
    }
    note_validation_disabled();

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
    // GetBuffer handed us an owned reference; `_surf_ref` drops it on every return
    // path. `surface` stays as the raw alias the rest of the resolve uses.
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

    // Depth selection needs the back-buffer dimensions to reject a depth texture
    // that belongs to another size.
    BACK_W.store(desc.width, Ordering::Relaxed);
    BACK_H.store(desc.height, Ordering::Relaxed);
    // Stage 7 (§5.1): the selector runs at Present — evaluate the capture records
    // and publish the winner through `depthsys::PublishedDepthSlot`, the sole
    // publication boundary (§1.4).
    crate::depth::depthsys::select_and_publish(ctx, (desc.width, desc.height), resolves_now(), CAP_FRESH_FRAMES);

    if !ensure_history(dev, desc.width, desc.height, desc.format) {
        return;
    }
    // Mode changes and resumes must start with new color and depth history.
    // The physical clear runs after `save_state`, before uploading the new weights.
    if CLEAR_REQUESTED.swap(0, Ordering::Relaxed) != 0 {
        FRAME_N.store(0, Ordering::Relaxed);
        HIST_CLEAR_PENDING.store(true, Ordering::Relaxed);
        log::info!("taa: history reset requested, starting empty at present={present}");
    }
    if !ensure_source(dev, desc.width, desc.height, desc.format) {
        return;
    }
    let motion_mode = crate::resolve::motion_grid::active();
    let fixed_mode = !motion_mode && crate::resolve::fixed_grid::requested() && crate::probes::static_capture::fixed_grid_active();
    let cyclic = !motion_mode && !fixed_mode && cyclic_enabled();
    let mut grid_eligible = (fixed_mode || motion_mode)
        && matches!(desc.format, 28 | 87 | 88)
        && crate::cfg::showdepth() == 0.0
        && crate::cfg::jitter_pattern() == crate::cfg::JPAT_ROOK
        && crate::camera::jitter_enabled()
        && crate::game::gamestate::poll() == Some(crate::game::gamestate::STATE_IN_GAME);
    if cyclic || grid_eligible {
        let len = if motion_mode && !crate::cfg::motion_clarity() { REPEAT_RING_LEN } else { BASIC_RING_LEN };
        if !ensure_ring(dev, desc.width, desc.height, desc.format, len) {
            if fixed_mode || motion_mode {
                invalidate_ring();
                grid_eligible = false;
            } else {
                return;
            }
        }
    } else if RING_W.load(Ordering::Relaxed) != 0 {
        // Cyclic disabled mid-session: drop the ring so re-enabling cannot consume
        // stale history (audit fix); ensure_ring recreates it fresh on re-enable.
        invalidate_ring();
    }

    // Normal-mode depth input (stage 7: one consumer, one source): the resolve
    // consumes the selector's publication, one coherent snapshot (§1.9:
    // `read_published` re-checks device identity per §1.4 and freshness). Marker
    // mode keeps its capture-pool binding inside bind_resolve_srvs. With nothing
    // eligible and fresh the resolve runs the no-depth permutation (nodepth
    // shader, t2 unbound) instead of a null or stale SRV (§1.5 rule 4) — verified
    // against taa_resolve.hlsl: DEPTH_REJECTION=0 declares no t2 and blends history
    // through jitter-only reprojection + the 3x3 clamp, so stale history never
    // depends on unavailable depth.
    let published = if marker_depth_mode() {
        None
    } else {
        crate::depth::depthsys::read_published(ctx, resolves_now(), CAP_FRESH_FRAMES)
    };
    // Marker view gate: the capture pool must hold a slot for the marker to
    // present — the pool's own contents are the honest gate (stage 7 deleted the
    // legacy `DEPTH_MODE == 2` tracker state).
    let use_depth = if marker_depth_mode() {
        crate::depth::depthsys::latest_slot().is_some()
    } else {
        published.is_some()
    };
    let motion_source = if motion_mode && grid_eligible {
        crate::resolve::motion_grid::source(dev, &desc, published)
    } else {
        None
    };
    if motion_mode && !grid_eligible {
        crate::resolve::motion_grid::release_ring();
    }
    // Edge semantics belong to normal mode only: with the marker up, `use_depth`
    // describes the marker view, not the publication, and logging the conjunction
    // made every SHOWDEPTH toggle print a spurious "no-depth" edge (2026-12-14
    // "stuck depth" run).
    if !marker_depth_mode() {
        log_depth_state(use_depth);
    }

    let (vs, ps, n_srvs) = pick_resolve_shaders(use_depth);
    if vs.is_null() || ps.is_null() {
        return;
    }

    let Some(r) = gather_resolve_resources() else {
        return;
    };

    // Pull this frame's pixels into our own mirror before touching the pipeline:
    // the resolve draws into render_tex then copies back over `surface`, so the
    // back buffer must be sampled first.
    let f_copy_in: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    f_copy_in(ctx, r.src_tex, surface);
    if pre_ui {
        crate::probes::roof_trace::scene_color(ctx, r.src_tex);
    }
    let n = RESOLVES.load(Ordering::Relaxed);

    log_resource_identity(&r);

    let history_weight = history_weight();
    let comparison = crate::probes::static_capture::comparison_start(present);
    let foliage_shader = PS_FOLIAGE_VECTORS.load(Ordering::Relaxed);
    let foliage_depth = if pre_ui && !foliage_shader.is_null() && !cyclic && !grid_eligible
        && crate::vectors::foliage_vectors::enabled() {
        crate::vectors::foliage_vectors::depth_source(published, (desc.width, desc.height))
    } else { None };
    // Sample the runtime marker once for the whole resolve. Otherwise a marker
    // change between the allocation and shader-selection checks can leave the
    // selected path without its captured parameters for this frame.
    let stable_wanted = crate::cfg::stable_current() || crate::vectors::fan_clip::stable_current_enabled();
    let mut captured_params = (comparison.is_some() || crate::vectors::object_vector_rules::live()
        || foliage_depth.is_some() || stable_wanted || STABLE_CURRENT_LAST.load(Ordering::Relaxed))
        .then(|| TaaParams::new(desc.width, desc.height));
    let saved = save_state(ctx, n < 3);
    if crate::cfg::diag() && n.is_multiple_of(120) {
        trace_depth_sources(ctx, saved.dsv, n, (desc.width, desc.height));
    }
    if n < 3 {
        log::debug!("taa: [trace] state saved");
    }
    // History clear, deferred from earlier in this Present: it binds its own render
    // targets and leaves the OM target null, so running it after the snapshot lets
    // the restore below put the game's own OM state back over it.
    if HIST_CLEAR_PENDING.swap(false, Ordering::Relaxed) {
        clear_history(ctx);
    }
    if !upload_params(ctx, desc.width, desc.height, history_weight, captured_params.as_mut(),
                      fixed_mode.then_some(grid_eligible), motion_mode.then_some(motion_source.is_some()), present) {
        restore_state(ctx, &saved);
        return;
    }
    let v = vt(ctx);

    let motion_debug = crate::cfg::motion_debug() != 0 && crate::cfg::showdepth() == 0.0
        && ensure_sharpen(dev, desc.width, desc.height, desc.format);
    let edge_debug = pre_ui && crate::cfg::motion_debug() == 0
        && crate::vectors::fan_clip::edge_history_armed()
        && ensure_sharpen(dev, desc.width, desc.height, desc.format);
    if motion_debug || edge_debug {
        let debug_rtv = SHARPEN_RTV.load(Ordering::Relaxed);
        set_resolve_targets(ctx, &[r.render_rtv, debug_rtv]);
        let viewmodel = crate::vectors::viewmodel_vectors::debug_viewmodel(ctx, present, (desc.width, desc.height));
        let bind: PsSrvSetFn = std::mem::transmute(*v.add(CTX_PS_SRV));
        bind(ctx, 18, 1, &viewmodel.0);
    } else {
        set_resolve_om_state(ctx, r.render_rtv);
    }

    bind_resolve_srvs(ctx, &r, use_depth, n_srvs, published,
                      grid_eligible || (cyclic && use_depth), motion_source.is_some());
    let object_shader = PS_OBJECT_VECTORS.load(Ordering::Relaxed);
    let objects_bound = pre_ui && motion_source.is_some() && use_depth && !object_shader.is_null()
        && crate::cfg::weapon_mask()
        && captured_params.as_ref().is_some_and(|params| params.cyclic[2] > 0.5 && params.resolve[2] == 0.0)
        && (desc.width, desc.height) == (2560, 1440) && crate::vectors::viewmodel_vectors::bind_world(ctx, present);
    let foliage_valid = foliage_depth.is_some() && captured_params.as_ref().is_some_and(|p| p.resolve[3] > 0.5);
    let foliage_bound = foliage_valid && captured_params.as_ref().is_some_and(|p| p.resolve[0] > 0.0)
        && crate::vectors::foliage_vectors::bind(ctx, present);
    if pre_ui && !foliage_shader.is_null() && crate::vectors::foliage_vectors::enabled() {
        crate::vectors::foliage_vectors::log_capture_status(present, foliage_depth.is_some(), captured_params.as_ref());
    }
    let stable_shader = PS_STABLE_CURRENT.load(Ordering::Relaxed);
    let stable_current = pre_ui && use_depth && !stable_shader.is_null()
        && crate::cfg::jitter_pattern() == crate::cfg::JPAT_HALTON
        && captured_params.as_ref().is_some_and(|p| p.resolve[2] == 0.0 && p.resolve[3] > 0.5
            && p.cyclic[0] < 0.5 && p.cyclic[2] < 0.5)
        && stable_wanted && !objects_bound && !foliage_bound;
    // Stable and raster-grid histories have different coordinate systems.
    // On either transition, discard feedback for this draw, so the next frame
    // samples a history produced in the selected coordinate system.
    let previous_stable = STABLE_CURRENT_LAST.load(Ordering::Relaxed);
    if stable_current != previous_stable {
        let Some(params) = captured_params.as_mut() else {
            HIST_VALID.store(false, Ordering::Relaxed);
            restore_state(ctx, &saved);
            return;
        };
        params.resolve[0] = 0.0;
        let cb = CB.load(Ordering::Relaxed);
        let map: MapFn = std::mem::transmute(*vt(ctx).add(CTX_MAP));
        let unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(CTX_UNMAP));
        let mut mapped = MappedSubresource { data: std::ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
        let hr = map(ctx, cb, 0, MAP_WRITE_DISCARD, 0, &raw mut mapped);
        if hr != 0 || mapped.data.is_null() {
            if hr == 0 { unmap(ctx, cb, 0); }
            HIST_VALID.store(false, Ordering::Relaxed);
            restore_state(ctx, &saved);
            return;
        }
        std::ptr::copy_nonoverlapping(&raw const *params, mapped.data.cast::<TaaParams>(), 1);
        unmap(ctx, cb, 0);
        STABLE_CURRENT_LAST.store(stable_current, Ordering::Relaxed);
    }
    let logged = if stable_current { &STABLE_CURRENT_ACTIVE_LOGGED } else { &STABLE_CURRENT_INACTIVE_LOGGED };
    if stable_wanted && !logged.swap(true, Ordering::Relaxed) {
        log::info!(
            "taa: [stable current] active={} pre_ui={} use_depth={} shader={} jpat={} params={:?}",
            stable_current, pre_ui, use_depth, !stable_shader.is_null(),
            crate::cfg::jitter_pattern_name(),
            captured_params.as_ref().map(|p| (p.resolve[2], p.resolve[3], p.cyclic[0], p.cyclic[2]))
        );
    }
    let active_ps = if objects_bound { object_shader } else if foliage_bound { foliage_shader }
        else if stable_current { stable_shader } else { ps };
    bind_resolve_shaders(ctx, vs, active_ps, &saved);

    if n < 3 {
        trace_srv_bind(ctx, &r, use_depth, n_srvs);
    }

    bind_resolve_samplers_cb(ctx);

    let f_topo: TopologyFn = std::mem::transmute(*v.add(CTX_TOPOLOGY));
    f_topo(ctx, TOPOLOGY_TRIANGLELIST);

    set_viewport_scissor(ctx, desc.width, desc.height);

    let trace = n < 3;
    if trace {
        trace_state_readback(ctx, &r, vs, active_ps, desc.width, desc.height);
        log::debug!("taa: [trace] state set, drawing");
    }
    draw_resolve(ctx, trace);

    // The fan-clip capture runs before the sharpen pass: its baseline redraw
    // relies on the resolve's own SRV/CB/sampler bindings, which sharpen_pass
    // overwrites. It crops r.render_tex, so the blit order below is free.
    if (pre_ui && crate::vectors::fan_clip::raw_resolve_armed())
        || foliage_valid || (pre_ui && !object_shader.is_null() && (desc.width, desc.height) == (2560, 1440)
        && captured_params.as_ref().is_some_and(|params| params.cyclic[2] > 0.5 && params.inv_res[3] > 0.0))
    {
        let vector_history = objects_bound || (foliage_bound && crate::vectors::foliage_vectors::history_bound());
        let history_debug = (edge_debug || (motion_debug && crate::cfg::motion_debug() == 3))
            .then(|| SHARPEN_TEX.load(Ordering::Relaxed));
        crate::vectors::fan_clip::capture(dev, ctx, &r, &desc, ps, present, vector_history, history_debug);
    }
    let probe = match (comparison.as_ref(), captured_params.as_ref()) {
        (Some(comparison), Some(params)) if comparison.depth_probe_enabled(pre_ui, params.cyclic[2] > 0.5) => {
            Some(crate::probes::depth_probe::draw(dev, ctx, &desc, use_depth, published, params))
        }
        _ => None,
    };
    // Post-resolve sharpen (TAA_PLAN M1): a separate fullscreen pass keeps the
    // ping-pong history raw; the blit presents the sharpened image. Any failure
    // falls back to the unsharpened resolve output.
    let out_tex = if motion_debug {
        SHARPEN_TEX.load(Ordering::Relaxed)
    } else if crate::cfg::sharpen() {
        sharpen_pass(dev, ctx, &r, desc.width, desc.height, desc.format, trace)
            .unwrap_or(r.render_tex)
    } else {
        r.render_tex
    };
    copy_resolve_out(ctx, surface, out_tex, trace);
    // Cyclic ring: store this frame's RAW pixels (the mirror, not the resolved output
    // copy_resolve_out just wrote over `surface`) for the next three resolves, then
    // advance the counter — after the draw, so the ring still held k-1..k-3 while
    // this frame's resolve read it.
    if cyclic || grid_eligible {
        if RING_VP_PUSHED.swap(false, Ordering::Relaxed) {
            let n = FRAME_N.load(Ordering::Relaxed);
            let f_copy_ring: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
            f_copy_ring(ctx, RING_TEX[ring_slot(n)].load(Ordering::Relaxed), r.src_tex);
            if let Some(depth) = motion_source {
                f_copy_ring(ctx, crate::resolve::motion_grid::texture(n).0, depth.0);
            }
            FRAME_N.store(n + 1, Ordering::Relaxed);
        } else if cyclic {
            // No camera this Present: no VP entry pushed, temporal path off anyway
            // (gResolve.w=0). Leave the ring untouched — copies and pushes both
            // happen once per camera-presented Present, so slot/VP correspondence
            // survives camera gaps without invalidation (an earlier version churned
            // create/destroy every frame during the menu).
            let c = RING_SKIP_LOGGED.fetch_add(1, Ordering::Relaxed);
            if c < 5 {
                log::info!("taa: ring copy skipped - camera absent this Present (#{})", c + 1);
            } else {
                log::debug!("taa: ring copy skipped - camera absent (#{}), ring untouched", c + 1);
            }
        }
    }

    restore_state(ctx, &saved);
    if let Some(depth) = foliage_depth.as_ref().filter(|_| foliage_valid) {
        crate::vectors::foliage_vectors::save_depth(ctx, present, depth);
    } else if pre_ui && !foliage_shader.is_null() {
        crate::vectors::foliage_vectors::invalidate_history(ctx);
    }
    if let (Some(comparison), Some(params)) = (comparison, captured_params) {
        if pre_ui {
            crate::resolve::ui_boundary::queue_comparison(comparison, r.src_tex, r.render_tex, params, present,
                                          n, r.idx, use_depth, published, probe);
        } else {
            comparison.save(dev, ctx, r.src_tex, surface, &desc, n, r.idx, use_depth, published,
                            &params, probe, None);
        }
    }
    if trace {
        log::debug!("taa: [trace] state restored");
    }
    // Stage 6 (§1.9 step 4): validation ingestion happens here — Present is the
    // single ingestion point (§5.1), keeping Map/GetData off the hooked threads —
    // then the contract-I copy is enqueued AFTER this frame's draws, never
    // mid-frame (F6 lesson: observation must not perturb the measured).
    if crate::cfg::validation() {
        crate::depth::depthsys::ingest_validation(ctx);
        crate::depth::depthsys::contract_i_enqueue(dev, ctx);
        crate::depth::depthsys::contract_r::note_gate();
    }
    // Mode 5 (reason map): the render target *is* the reason map, so report its
    // byte-lane histogram. One readback, one stall, opt-in with the marker view.
    if show_reason_map() {
        readback_reason_hist(dev, ctx, r.render_tex, desc.width, desc.height, desc.format, n);
    }

    // Marker-only depth modes (SHOWDEPTH 1/2/4/5) must not seed the marker into
    // the ping-pong history or it ghosts back when the mode turns off; freezing the
    // index pins history to the last normal frame. Mode 3 (pulse) deliberately
    // feeds back to show decay, and normal resolves advance as usual.
    if !marker_depth_mode() {
        HIST_INDEX.store(r.idx as u32 + 1, Ordering::Relaxed);
    }
    RESOLVES.store(n + 1, Ordering::Relaxed);
    // One-shot startup summary at the first successful resolve (n == 0 happens
    // once per process, so no extra latch): depth source, usability, mode, and the
    // settings that matter.
    if n == 0 {
        log::info!(
            "taa: [summary] depth_src={} resolve=FULL jitter={} jpat={} cyclic={} hw={} dt={} posw={} showdepth={} sharpen={} sharpen_amt={}",
            // The selector's policy (§2.1 DEPTH_MODE REPLACED row): whether the
            // publication boundary actually holds a published slot.
            match crate::depth::depthsys::policy() {
                crate::depth::depthsys::DepthPolicy::Published => "published",
                crate::depth::depthsys::DepthPolicy::None => "published-none",
            },
            crate::cfg::jitter(),
            crate::cfg::jitter_pattern_name(),
            crate::cfg::cyclic(),
            crate::cfg::history_weight(),
            crate::cfg::depth_threshold(),
            crate::cfg::pos_w_tol(),
            crate::cfg::showdepth(),
            crate::cfg::sharpen(),
            crate::cfg::sharpen_amount()
        );
    }
    if n < 5 || (n + 1).is_multiple_of(300) {
        log::info!(
            "taa: resolve #{} {}x{} fmt={} depth={} history_w={history_weight} (hr deferred)",
            n + 1, desc.width, desc.height, desc.format, use_depth
        );
    }
    if n < 3 || (n + 1).is_multiple_of(300) {
        report_camera(n);
    }
}

// ---------------------------------------------------------------------------
// Unit tests: pure helpers behind the constant-buffer upload. No D3D calls, no
// shared section.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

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

    // Stage 5: the `capture_rank` ordering tests moved to `depthsys`' DepthSelector
    // tests (§2.1: the preference survives as selector predicates).

    #[test]
    #[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
    fn hr_name_is_the_twos_complement_32bit_hex_form() {
        // hr_name is a formatter, not a name table: HRESULT is i32 shown as the
        // canonical 32-bit two's-complement hex ("0x" prefix, lowercase, zero-
        // padded to 8). The table pins the codes as the loader/DXGI reports them.
        assert_eq!(hr_name(0), "0x00000000"); // S_OK
        assert_eq!(hr_name(1), "0x00000001"); // S_FALSE
        assert_eq!(hr_name(0x8000_4005_u32 as i32), "0x80004005"); // E_FAIL
        assert_eq!(hr_name(0x8000_0005_u32 as i32), "0x80000005"); // E_UNEXPECTED
        assert_eq!(hr_name(0x8007_0057_u32 as i32), "0x80070057"); // E_INVALIDARG
        assert_eq!(hr_name(0x8007_000E_u32 as i32), "0x8007000e"); // E_OUTOFMEMORY
        assert_eq!(hr_name(0x887A_0001_u32 as i32), "0x887a0001"); // DXGI_ERROR_INVALID_CALL
        assert_eq!(hr_name(i32::MIN), "0x80000000");
    }

    // Stage 5: `screen_shaped_boundaries_and_ties` moved verbatim to
    // `depthsys` (the predicate lives with the selector now, §2.1 KEEP row).

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn taa_wrappers_forward_to_the_shared_cfg() {
        // Pin that taa.rs's private wrappers forward to the shared section instead
        // of re-deriving defaults locally. Values are restored: process-wide.
        let dt0 = crate::cfg::depth_threshold();
        let hw0 = crate::cfg::history_weight();

        crate::cfg::set_depth_threshold(0.75);
        crate::cfg::set_history_weight(0.25);

        assert_eq!(depth_threshold(), 0.75);
        assert_eq!(history_weight(), 0.25);

        crate::cfg::set_depth_threshold(dt0);
        crate::cfg::set_history_weight(hw0);
    }
}

