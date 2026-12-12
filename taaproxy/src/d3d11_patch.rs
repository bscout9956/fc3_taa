//! In-process detour on the real `d3d11.dll`'s `D3D11CreateDevice*` exports.
//!
//! Phase 2 of the hidden-submission investigation: every device the game
//! creates through our proxy exports is already hooked, but a device created
//! through the *real* d3d11.dll (a caller that resolved it by full path, an
//! internal runtime call, or another module) is invisible. Patching the two
//! creation exports inside the real module makes every such device reach
//! `hooks::on_device_created`, and the log tells the two apart: a detour line
//! with no preceding `call D3D11CreateDevice*` export line is a caller that
//! bypassed the proxy.
//!
//! Both exports start with the classic position-independent prologue
//! `8B FF 55 8B EC` (verified against the local SysWOW64\d3d11.dll), so the
//! trampoline machinery from `dxgi_patch` applies unchanged.
//!
//! Gated on the QIPROBE flag (`FC3_TAA_QIPROBE=1)`: one probe run carries both
//! diagnostics, so there is a single knob to enable.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::hooks::on_device_created;
use crate::{cfg, HRESULT};
use crate::dxgi_patch::{load_system_dll, patch_one};
use crate::proxy::system_dll_path;

static PATCHED: AtomicBool = AtomicBool::new(false);
static TRAMP_CREATE_DEVICE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TRAMP_CREATE_DEVICE_SC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// `D3D11CreateDevice` / `D3D11CreateDeviceAndSwapChain` with the out-params kept
/// opaque; the thunk only needs `pp_device` and `pp_immediate_context`.
type CreateDeviceFn = unsafe extern "system" fn(
    *mut c_void, i32, *mut c_void, u32, *const u32, u32, u32,
    *mut *mut c_void, *mut u32, *mut *mut c_void,
) -> HRESULT;
type CreateDeviceScFn = unsafe extern "system" fn(
    *mut c_void, i32, *mut c_void, u32, *const u32, u32, u32, *const c_void,
    *mut *mut c_void, *mut *mut c_void, *mut u32, *mut *mut c_void,
) -> HRESULT;

#[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
unsafe extern "system" fn thunk_d3d11_create_device(
    p_adapter: *mut c_void,
    driver_type: i32,
    software: *mut c_void,
    flags: u32,
    feature_levels: *const u32,
    feature_levels_count: u32,
    sdk_version: u32,
    pp_device: *mut *mut c_void,
    p_feature_level: *mut u32,
    pp_immediate_context: *mut *mut c_void,
) -> HRESULT {
    let t = TRAMP_CREATE_DEVICE.load(Ordering::Relaxed);
    if t.is_null() {
        return 0x8000_4005_u32 as HRESULT;
    }
    let f: CreateDeviceFn = std::mem::transmute(t);
    let hr = f(
        p_adapter, driver_type, software, flags, feature_levels,
        feature_levels_count, sdk_version, pp_device, p_feature_level, pp_immediate_context,
    );
    log::info!("d3d11 detour D3D11CreateDevice -> hr={hr:#x}");
    if hr == 0 {
        let dev = if pp_device.is_null() { std::ptr::null_mut() } else { *(pp_device) };
        let ctx = if pp_immediate_context.is_null() { std::ptr::null_mut() } else { *(pp_immediate_context) };
        on_device_created(dev, ctx);
    }
    hr
}

#[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
unsafe extern "system" fn thunk_d3d11_create_device_and_swap_chain(
    p_adapter: *mut c_void,
    driver_type: i32,
    software: *mut c_void,
    flags: u32,
    feature_levels: *const u32,
    feature_levels_count: u32,
    sdk_version: u32,
    p_swap_chain_desc: *const c_void,
    pp_swap_chain: *mut *mut c_void,
    pp_device: *mut *mut c_void,
    p_feature_level: *mut u32,
    pp_immediate_context: *mut *mut c_void,
) -> HRESULT {
    let t = TRAMP_CREATE_DEVICE_SC.load(Ordering::Relaxed);
    if t.is_null() {
        return 0x8000_4005_u32 as HRESULT;
    }
    let f: CreateDeviceScFn = std::mem::transmute(t);
    let hr = f(
        p_adapter, driver_type, software, flags, feature_levels, feature_levels_count,
        sdk_version, p_swap_chain_desc, pp_swap_chain, pp_device, p_feature_level,
        pp_immediate_context,
    );
    log::info!("d3d11 detour D3D11CreateDeviceAndSwapChain -> hr={hr:#x}");
    if hr == 0 {
        let dev = if pp_device.is_null() { std::ptr::null_mut() } else { *(pp_device) };
        let ctx = if pp_immediate_context.is_null() { std::ptr::null_mut() } else { *(pp_immediate_context) };
        on_device_created(dev, ctx);
    }
    hr
}

/// Detour the real `d3d11.dll`'s two device-creation exports so every device
/// created anywhere in the process reaches `on_device_created`. Called from
/// `init`; idempotent. No-op unless the QIPROBE flag is set.
pub(crate) unsafe fn patch_d3d11_exports() {
    if PATCHED.swap(true, Ordering::Relaxed) {
        return;
    }
    if !cfg::qiprobe() {
        return;
    }
    let path = system_dll_path("d3d11.dll");
    let Some(h) = load_system_dll(&path) else {
        return;
    };
    log::info!("d3d11 patch: real d3d11.dll module={h:p}");
    patch_one(
        "d3d11 patch", "D3D11CreateDevice", h,
        thunk_d3d11_create_device as *mut c_void, &TRAMP_CREATE_DEVICE,
    );
    patch_one(
        "d3d11 patch", "D3D11CreateDeviceAndSwapChain", h,
        thunk_d3d11_create_device_and_swap_chain as *mut c_void, &TRAMP_CREATE_DEVICE_SC,
    );
}