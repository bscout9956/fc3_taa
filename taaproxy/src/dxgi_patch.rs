//! In-process detour on the real `dxgi.dll`'s `CreateDXGIFactory*` exports.
//!
//! FC3 builds its render swapchain through `factory->CreateSwapChain`, not
//! through `D3D11CreateDeviceAndSwapChain` (the game calls that with a null
//! swapchain out-param), so the factory hook is the only route to the
//! swapchain object — and export interception used to require a DLL named
//! `dxgi.dll` beside the game. The proxy now ships as a single `d3d11.dll`:
//! at init it loads the real `dxgi.dll` by full path and replaces the first
//! five bytes of each `CreateDXGIFactory*` export with a jmp to the thunk
//! below. Each thunk runs the original prologue from a trampoline, forwards
//! to the native export, and hooks the returned factory's `CreateSwapChain`
//! slot via `hooks::hook_factory`.
//!
//! All three exports start with the classic position-independent prologue
//! `8B FF 55 8B EC` (mov edi,edi; push ebp; mov ebp,esp), verified against
//! the local SysWOW64\dxgi.dll (10.0.26100.x, md5 matches the `WinSxS` copy).
//! The prologue is copied verbatim into the trampoline, so nothing needs
//! relocation. Any other prologue is refused with a log line and that export
//! stays unpatched — the factory hook then never installs, which the in-game
//! verification would catch as a dead resolve.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::hooks::hook_factory;
use crate::proxy::system_dll_path;
use crate::{HRESULT};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
    fn VirtualAlloc(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_alloc_type: u32,
        fl_protect: u32,
    ) -> *mut c_void;
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    fn GetLastError() -> u32;
}

const MEM_COMMIT_RESERVE: u32 = 0x3000;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

/// mov edi,edi / push ebp / mov ebp,esp — five bytes, fully position-
/// independent, ending exactly at an instruction boundary. The only prologue
/// this module knows how to steal safely.
const EXPECTED_PROLOGUE: [u8; 5] = [0x8B, 0xFF, 0x55, 0x8B, 0xEC];

static PATCHED: AtomicBool = AtomicBool::new(false);
static TRAMP_FACTORY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TRAMP_FACTORY1: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TRAMP_FACTORY2: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

type CreateFactoryFn = unsafe extern "system" fn(*const u8, *mut *mut c_void) -> HRESULT;
type CreateFactory2Fn = unsafe extern "system" fn(u32, *const u8, *mut *mut c_void) -> HRESULT;

/// Allocate a slab holding the stolen five-byte prologue followed by a jmp
/// back to `export + 5`. The prologue is position-independent, so a verbatim
/// copy needs no relocation; the jmp back is computed at runtime.
#[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]  // x86 jump displacements are mod-2^32 by definition; wrapping_sub makes the intent explicit
unsafe fn make_trampoline(prefix: &str, export: *mut c_void) -> *mut c_void {
    let slab = VirtualAlloc(std::ptr::null_mut(), 32, MEM_COMMIT_RESERVE, PAGE_EXECUTE_READWRITE);
    if slab.is_null() {
        log::info!("{prefix}: VirtualAlloc failed ({})", GetLastError());
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(export as *const u8, slab.cast::<u8>(), 5);
    let jmp_at = (slab as usize + 5) as *mut u8;
    *jmp_at = 0xE9;
    let rel: i32 = (export as usize + 5).wrapping_sub(jmp_at as usize + 5) as i32;
    std::ptr::copy_nonoverlapping((&raw const rel).cast::<u8>(), jmp_at.add(1), 4);
    let mut old = 0u32;
    VirtualProtect(slab, 32, PAGE_EXECUTE_READ, &raw mut old);
    slab
}

/// Replace the first five bytes of `export` with a jmp to `thunk`, returning
/// the trampoline that runs the original prologue, or null on any failure.
/// Refuses to patch when the prologue is not the expected one.
#[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]  // x86 jump displacements are mod-2^32 by definition; wrapping_sub makes the intent explicit
unsafe fn patch_export(prefix: &str, name: &str, export: *mut c_void, thunk: *mut c_void) -> *mut c_void {
    let mut old = 0u32;
    if VirtualProtect(export, 5, PAGE_EXECUTE_READWRITE, &raw mut old) == 0 {
        log::info!("{prefix}: {name}: VirtualProtect failed ({})", GetLastError());
        return std::ptr::null_mut();
    }
    let mut prologue = [0u8; 5];
    std::ptr::copy_nonoverlapping(export as *const u8, prologue.as_mut_ptr(), 5);
    if prologue != EXPECTED_PROLOGUE {
        log::info!("{prefix}: {name}: unexpected prologue, refusing to patch");
        VirtualProtect(export, 5, old, &raw mut old);
        return std::ptr::null_mut();
    }
    let tramp = make_trampoline(prefix, export);
    if tramp.is_null() {
        VirtualProtect(export, 5, old, &raw mut old);
        return std::ptr::null_mut();
    }
    std::ptr::write(export.cast::<u8>(), 0xE9);
    let rel: i32 = (thunk as usize).wrapping_sub(export as usize + 5) as i32;
    std::ptr::copy_nonoverlapping((&raw const rel).cast::<u8>(), export.cast::<u8>().add(1), 4);
    VirtualProtect(export, 5, old, &raw mut old);
    log::info!("{prefix}: {name} export={export:p} -> thunk, trampoline={tramp:p}");
    tramp
}

/// Load a system DLL by full path (a bare name would resolve back to this
/// proxy in the game directory). Shared with `d3d11_patch`.
pub(crate) unsafe fn load_system_dll(path: &std::path::Path) -> Option<*mut c_void> {
    let Ok(cname) = std::ffi::CString::new(path.to_string_lossy().as_bytes()) else {
        return None;
    };
    let h = LoadLibraryA(cname.as_bytes().as_ptr());
    if h.is_null() {
        log::info!("patch: LoadLibraryA({}) failed ({})", path.display(), GetLastError());
        return None;
    }
    Some(h)
}

/// Resolve one export of a loaded module, detour it to `thunk`, and store the
/// trampoline in `slot`. Logs and leaves the export untouched on any failure.
/// `prefix` labels the log lines ("dxgi patch", "d3d11 patch", ...).
pub(crate) unsafe fn patch_one(
    prefix: &str,
    name: &str,
    h: *mut c_void,
    thunk: *mut c_void,
    slot: &AtomicPtr<c_void>,
) {
    let Ok(cname) = std::ffi::CString::new(name) else {
        return;
    };
    let export = GetProcAddress(h, cname.as_bytes().as_ptr());
    if export.is_null() {
        log::info!("{prefix}: GetProcAddress({name}) failed");
        return;
    }
    let tramp = patch_export(prefix, name, export, thunk);
    if tramp.is_null() {
        return;
    }
    slot.store(tramp, Ordering::Relaxed);
}

#[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
unsafe extern "system" fn thunk_dxgi_create_factory(
    riid: *const u8,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    let t = TRAMP_FACTORY.load(Ordering::Relaxed);
    if t.is_null() {
        return 0x8000_4005_u32 as HRESULT;
    }
    let f: CreateFactoryFn = std::mem::transmute(t);
    let hr = f(riid, pp_factory);
    if hr == 0 && !pp_factory.is_null() {
        hook_factory(*(pp_factory));
    }
    log::info!("call CreateDXGIFactory -> hr={hr:#x}");
    hr
}

#[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
unsafe extern "system" fn thunk_dxgi_create_factory1(
    riid: *const u8,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    let t = TRAMP_FACTORY1.load(Ordering::Relaxed);
    if t.is_null() {
        return 0x8000_4005_u32 as HRESULT;
    }
    let f: CreateFactoryFn = std::mem::transmute(t);
    let hr = f(riid, pp_factory);
    if hr == 0 && !pp_factory.is_null() {
        hook_factory(*(pp_factory));
    }
    log::info!("call CreateDXGIFactory1 -> hr={hr:#x}");
    hr
}

#[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
unsafe extern "system" fn thunk_dxgi_create_factory2(
    flags: u32,
    riid: *const u8,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    let t = TRAMP_FACTORY2.load(Ordering::Relaxed);
    if t.is_null() {
        return 0x8000_4005_u32 as HRESULT;
    }
    let f: CreateFactory2Fn = std::mem::transmute(t);
    let hr = f(flags, riid, pp_factory);
    if hr == 0 && !pp_factory.is_null() {
        hook_factory(*(pp_factory));
    }
    log::info!("call CreateDXGIFactory2 -> hr={hr:#x}");
    hr
}

/// Detour the real `dxgi.dll`'s three factory-creation exports so every
/// caller in the process — the game, the real d3d11.dll's internals, any
/// overlay — reaches `hook_factory`. Called once from `init`, before the
/// first forward to the real d3d11.dll. Idempotent; failures are logged and
/// leave the corresponding export untouched.
pub(crate) unsafe fn patch_dxgi_exports() {
    if PATCHED.swap(true, Ordering::Relaxed) {
        return;
    }
    let path = system_dll_path("dxgi.dll");
    let Some(h) = load_system_dll(&path) else {
        return;
    };
    log::info!("dxgi patch: real dxgi.dll module={h:p}");
    patch_one("dxgi patch", "CreateDXGIFactory", h, thunk_dxgi_create_factory as *mut c_void, &TRAMP_FACTORY);
    patch_one("dxgi patch", "CreateDXGIFactory1", h, thunk_dxgi_create_factory1 as *mut c_void, &TRAMP_FACTORY1);
    patch_one("dxgi patch", "CreateDXGIFactory2", h, thunk_dxgi_create_factory2 as *mut c_void, &TRAMP_FACTORY2);
}