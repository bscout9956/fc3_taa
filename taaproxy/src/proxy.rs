//! Proxy loading and the exported entry points.
//!
//! The two halves of "trampoline": resolving the native system DLL by full path
//! (a bare name would resolve back to this proxy and recurse), and the
//! `#[no_mangle]` exports the loader calls. Each export forwards to the native
//! function and then installs hooks on whatever came back — device, context,
//! swapchain, factory — via `hooks`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use crate::hooks::{hook_factory, install_swapchain_hooks, on_device_created, SC_HOOKED, SWAPCHAIN};
use crate::{hud, init, log, Ptr, HRESULT, UINT};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetModuleFileNameA(h: *mut c_void, buf: *mut u8, size: u32) -> u32;
    fn GetEnvironmentVariableA(lp_name: *const u8, lp_buffer: *mut u8, n_size: u32) -> u32;
}

/// Full path to a native system DLL. The proxy is i686, so on 64-bit Windows its
/// 32-bit counterparts live in %SystemRoot%\SysWOW64 and on 32-bit Windows in
/// System32. A bare name would resolve to this proxy in the app directory and
/// recurse, so the load is always by full path.
fn system_dll_path(dll: &str) -> PathBuf {
    let mut root = [0u8; 512];
    let n = unsafe { GetEnvironmentVariableA(b"SystemRoot\0".as_ptr(), root.as_mut_ptr(), 512) };
    let root = if n > 0 && (n as usize) < root.len() {
        String::from_utf8_lossy(&root[..n as usize]).into_owned()
    } else {
        "C:\\Windows".to_string()
    };
    let wow = PathBuf::from(&root).join("SysWOW64").join(dll);
    if wow.exists() {
        wow
    } else {
        PathBuf::from(&root).join("System32").join(dll)
    }
}

/// The actual file behind a module handle — logged so the proxy's own log shows
/// which DLL each export really resolved from.
fn module_path(h: *mut c_void) -> String {
    let mut buf = [0u8; 520];
    let n = unsafe { GetModuleFileNameA(h, buf.as_mut_ptr(), 520) };
    if n == 0 || n as usize >= buf.len() {
        return "?".to_string();
    }
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

fn forward(name: &str, dll: &str) -> *mut c_void {
    static CACHE: Mutex<Vec<(&'static str, Ptr)>> = Mutex::new(Vec::new());
    let mut guard = CACHE.lock().unwrap();
    for (n, p) in guard.iter() {
        if *n == name {
            return p.0;
        }
    }
    let path = system_dll_path(dll);
    let cname = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap();
    let h = unsafe { LoadLibraryA(cname.as_bytes().as_ptr()) };
    if h.is_null() {
        log(format!("FATAL: LoadLibraryA({}) failed", path.display()));
        return std::ptr::null_mut();
    }
    let cname2 = std::ffi::CString::new(name).unwrap();
    let p = unsafe { GetProcAddress(h, cname2.as_bytes().as_ptr()) };
    if p.is_null() {
        log(format!("FATAL: GetProcAddress({} from {}) failed", name, dll));
    }
    log(format!("resolved {name} from {} [{}]", dll, module_path(h)));
    guard.push((Box::leak(Box::new(name.to_owned())) as &'static str, Ptr(p)));
    p
}

// HRESULT D3D11CreateDevice(IDXGIAdapter*, D3D_DRIVER_TYPE, HMODULE, UINT,
//   const D3D_FEATURE_LEVEL*, UINT, UINT, ID3D11Device**, D3D_FEATURE_LEVEL*, ID3D11DeviceContext**)
#[no_mangle]
pub unsafe extern "system" fn D3D11CreateDevice(
    p_adapter: *mut c_void,
    driver_type: i32,
    software: *mut c_void,
    flags: UINT,
    feature_levels: *const u32,
    feature_levels_count: UINT,
    sdk_version: UINT,
    pp_device: *mut *mut c_void,
    p_feature_level: *mut u32,
    pp_immediate_context: *mut *mut c_void,
) -> HRESULT {
    init("D3D11CreateDevice");
    let p = forward("D3D11CreateDevice", "d3d11.dll");
    if p.is_null() {
        return 0x80004005u32 as i32;
    }
    type CreateFn = unsafe extern "system" fn(
        *mut c_void, i32, *mut c_void, UINT, *const u32, UINT, UINT,
        *mut *mut c_void, *mut u32, *mut *mut c_void,
    ) -> HRESULT;
    let f: CreateFn = std::mem::transmute(p);
    let hr = f(
        p_adapter, driver_type, software, flags, feature_levels,
        feature_levels_count, sdk_version, pp_device, p_feature_level, pp_immediate_context,
    );
    log(format!("call D3D11CreateDevice -> hr={hr:#x}"));
    if hr == 0 {
        let dev = if pp_device.is_null() { std::ptr::null_mut() } else { *(pp_device) };
        let ctx = if pp_immediate_context.is_null() { std::ptr::null_mut() } else { *(pp_immediate_context) };
        on_device_created(dev, ctx);
    }
    hr
}

// HRESULT D3D11CreateDeviceAndSwapChain(..., DXGI_SWAP_CHAIN_DESC*, IDXGISwapChain**,
//   ID3D11Device**, D3D_FEATURE_LEVEL*, ID3D11DeviceContext**)
#[no_mangle]
pub unsafe extern "system" fn D3D11CreateDeviceAndSwapChain(
    p_adapter: *mut c_void,
    driver_type: i32,
    software: *mut c_void,
    flags: UINT,
    feature_levels: *const u32,
    feature_levels_count: UINT,
    sdk_version: UINT,
    p_swap_chain_desc: *const c_void,
    pp_swap_chain: *mut *mut c_void,
    pp_device: *mut *mut c_void,
    p_feature_level: *mut u32,
    pp_immediate_context: *mut *mut c_void,
) -> HRESULT {
    init("D3D11CreateDeviceAndSwapChain");
    // Same reason as thunk_create_swapchain: this is the other path the game can
    // take to build its swapchain, and it carries the window handle too.
    unsafe { hud::note_hwnd(p_swap_chain_desc) };
    let p = forward("D3D11CreateDeviceAndSwapChain", "d3d11.dll");
    if p.is_null() {
        return 0x80004005u32 as i32;
    }
    type CreateScFn = unsafe extern "system" fn(
        *mut c_void, i32, *mut c_void, UINT, *const u32, UINT, UINT, *const c_void,
        *mut *mut c_void, *mut *mut c_void, *mut u32, *mut *mut c_void,
    ) -> HRESULT;
    let f: CreateScFn = std::mem::transmute(p);
    let hr = f(
        p_adapter, driver_type, software, flags, feature_levels, feature_levels_count,
        sdk_version, p_swap_chain_desc, pp_swap_chain, pp_device, p_feature_level,
        pp_immediate_context,
    );
    log(format!(
        "call D3D11CreateDeviceAndSwapChain -> hr={hr:#x}"
    ));
    if hr == 0 {
        let dev = if pp_device.is_null() { std::ptr::null_mut() } else { *(pp_device) };
        let ctx = if pp_immediate_context.is_null() { std::ptr::null_mut() } else { *(pp_immediate_context) };
        on_device_created(dev, ctx);
        if !pp_swap_chain.is_null() {
            let sc = *(pp_swap_chain);
            SWAPCHAIN.store(sc, Ordering::Relaxed);
            log(format!("swapchain={:p}", sc));
            if SC_HOOKED.load(Ordering::Relaxed) == 0 && install_swapchain_hooks(sc) {
                SC_HOOKED.store(1, Ordering::Relaxed);
            }
        }
    }
    hr
}

// Factory creation exports: forward to the native DXGI, then hook the returned
// factory's CreateSwapChain slot (v3.3). These replace the plain forward_call!
// wrappers.

// HRESULT CreateDXGIFactory1(REFIID, void**)
#[no_mangle]
pub unsafe extern "system" fn CreateDXGIFactory1(
    riid: *const u8,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    init("CreateDXGIFactory1");
    let p = forward("CreateDXGIFactory1", "dxgi.dll");
    if p.is_null() {
        return 0x80004005u32 as i32;
    }
    type Fn = unsafe extern "system" fn(*const u8, *mut *mut c_void) -> HRESULT;
    let f: Fn = std::mem::transmute(p);
    let hr = f(riid, pp_factory);
    if hr == 0 && !pp_factory.is_null() {
        hook_factory(*(pp_factory));
    }
    log(format!("call CreateDXGIFactory1 -> hr={hr:#x}"));
    hr
}

// HRESULT CreateDXGIFactory(REFIID, void**)
#[no_mangle]
pub unsafe extern "system" fn CreateDXGIFactory(
    riid: *const u8,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    init("CreateDXGIFactory");
    let p = forward("CreateDXGIFactory", "dxgi.dll");
    if p.is_null() {
        return 0x80004005u32 as i32;
    }
    type Fn = unsafe extern "system" fn(*const u8, *mut *mut c_void) -> HRESULT;
    let f: Fn = std::mem::transmute(p);
    let hr = f(riid, pp_factory);
    if hr == 0 && !pp_factory.is_null() {
        hook_factory(*(pp_factory));
    }
    log(format!("call CreateDXGIFactory -> hr={hr:#x}"));
    hr
}

// HRESULT CreateDXGIFactory2(UINT Flags, REFIID, void**)
#[no_mangle]
pub unsafe extern "system" fn CreateDXGIFactory2(
    flags: u32,
    riid: *const u8,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    init("CreateDXGIFactory2");
    let p = forward("CreateDXGIFactory2", "dxgi.dll");
    if p.is_null() {
        return 0x80004005u32 as i32;
    }
    type Fn = unsafe extern "system" fn(u32, *const u8, *mut *mut c_void) -> HRESULT;
    let f: Fn = std::mem::transmute(p);
    let hr = f(flags, riid, pp_factory);
    if hr == 0 && !pp_factory.is_null() {
        hook_factory(*(pp_factory));
    }
    log(format!("call CreateDXGIFactory2 -> hr={hr:#x}"));
    hr
}
