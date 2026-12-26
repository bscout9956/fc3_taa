//! Win32 / D3D11 interop primitives shared across subsystems.
//!
//! These are pure data and function-pointer shapes (no logic, no state) that the
//! resolve pass and the probe / vector modules all need. They live here so those
//! modules do not have to reach into `resolve::taa` for them — the COM vtable
//! plumbing (`vt`, `release`, `qi`) and the resolve runtime stay in `taa`.

use std::ffi::c_void;

use crate::HRESULT;

/// um/d3d11.h:2398-2406 D3D11_BUFFER_DESC — ByteWidth first, 24 bytes on x86.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct BufferDesc {
    pub(crate) byte_width: u32,
    pub(crate) usage: u32,
    pub(crate) bind_flags: u32,
    pub(crate) cpu_access_flags: u32,
    pub(crate) misc_flags: u32,
    pub(crate) structure_byte_stride: u32,
}

/// D3D11_VIEWPORT.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Viewport {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) min_depth: f32,
    pub(crate) max_depth: f32,
}

/// HLSL's `mul(M, v)` is row-vector times matrix, so a cbuffer `float4x4` must
/// hold the *transpose* of the math matrix to act as `M_math * v` — both camera
/// matrices are transposed on the way into the constant buffer for this reason.
pub(crate) fn transpose_for_hlsl(m: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = m[j][i];
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Function-pointer types (subset shared with the probe / vector modules; the
// resolve-only aliases stay in `resolve::taa`).
// ---------------------------------------------------------------------------

pub(crate) type CreateBufferFn = unsafe extern "system" fn(
    *mut c_void, *const BufferDesc, *const c_void, *mut *mut c_void,
) -> HRESULT;
pub(crate) type CreateShaderFn = unsafe extern "system" fn(
    *mut c_void, *const u8, usize, *const *mut c_void, *mut *mut c_void,
) -> HRESULT;
pub(crate) type VsCbFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
pub(crate) type PsCbFn = VsCbFn;
// PSSetShaderResources / PSGetShaderResources: (This, StartSlot, NumViews,
// ppViews) — four parameters, no trailing class-instance count.
pub(crate) type PsSrvFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
pub(crate) type SetShaderFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32);
pub(crate) type PsSrvSetFn = PsSrvFn;
// IAGetVertexBuffers(This, StartSlot, NumBuffers, ppVertexBuffers, pStrides,
// pOffsets); NumBuffers is a UINT passed *by value*, unlike RSSetViewports'
// in/out count.
pub(crate) type GetVbFn = unsafe extern "system" fn(
    *mut c_void, u32, u32, *mut *mut c_void, *mut u32, *mut u32,
);
pub(crate) type OmBlendFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32, u32);
pub(crate) type OmDsFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
pub(crate) type ViewportsFn = unsafe extern "system" fn(*mut c_void, u32, *const Viewport);
// VSGetShader / PSGetShader take (This, ppShader, ppClassInstances,
// pNumClassInstances) — four, not three.
pub(crate) type GetShaderFn = unsafe extern "system" fn(
    *mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32,
);
pub(crate) type GetViewportsFn = unsafe extern "system" fn(*mut c_void, *mut u32, *mut Viewport);
pub(crate) type GetTopologyFn = unsafe extern "system" fn(*mut c_void, *mut u32);
pub(crate) type GetOmBlendFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut f32, *mut u32);
pub(crate) type GetOmDsFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut u32);