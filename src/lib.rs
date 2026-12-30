//! FC3 TAA proxy: D3D11 + DXGI interception layer, shipped as a single DLL
//! (`d3d11.dll`). Modules: `proxy` (DLL resolution + exports), `dxgi_patch`
//! (in-process detour of the real dxgi.dll's `CreateDXGIFactory*` exports),
//! `hooks` (vtable hook installation + `ORIG_*` statics), `thunks` (the hooked
//! methods), `logger` (leveled log facade + async file backend); this file
//! holds the shared device/context pointers and constant-buffer bind tracking.
//!
//! The temporal resolve lives in `taa` (gated on `FC3_TAA=1`), driven from
//! `thunk_present`. FC3 creates its device via D3D11CreateDevice* but builds
//! its render swapchain through the DXGI factory's `CreateSwapChain` slot 10
//! (reached via the `dxgi_patch` detour); both paths funnel into
//! `thunk_present`. Slots verified from SDK 10.0.26100.0 headers with
//! tools/input/vtslot.py. Note: `ID3D11DeviceContext` has NO `OMSetDepthStencilView`
//! — the DSV arrives via `OMSetRenderTargets` (slot 33).

use std::ffi::{c_void, CStr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};

// taa/camera/cfg/gamestate are pub so the tests/ integration tests can reach
// their pure logic. hud is pub(crate) because the key-poll thread drives it.
pub mod camera;
pub mod cfg;
pub mod console;
pub mod hud;

// Grouped subsystems (see each group's mod.rs).
pub mod resolve;
pub mod game;
pub(crate) mod depth;
pub(crate) mod intercept;
pub(crate) mod vectors;
pub(crate) mod probes;
pub(crate) mod diag;

// Shared Win32/D3D11 interop primitives (types + function-pointer shapes).
pub(crate) mod d3d;

// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
pub(crate) type HRESULT = i32;
#[allow(clippy::upper_case_acronyms)]
pub(crate) type UINT = u32;

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleExA(
        dwFlags: u32,
        lpModuleName: *const c_void,
        phModule: *mut *mut c_void,
    ) -> i32;
    fn GetModuleFileNameA(h: *mut c_void, buf: *mut u8, size: u32) -> u32;
    fn VirtualQuery(
        lpAddress: *const c_void,
        lpBuffer: *mut MEMORY_BASIC_INFORMATION,
        dwLength: u32,
    ) -> usize;
}

// winnt.h: PartitionId exists only on _WIN64; on 32-bit the struct is 28 bytes
// (RegionSize@12, State@16, Protect@20, Type@24). Declaring the field
// unconditionally shifted every later field by 4 bytes on i686 and broke the
// VirtualQuery guard.
#[repr(C)]
struct MEMORY_BASIC_INFORMATION {
    base_address: usize,
    allocation_base: usize,
    allocation_protect: u32,
    #[cfg(target_pointer_width = "64")]
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    #[allow(dead_code)]
    type_: u32,
}

// Offsets counted from winnt.h (MEMORY_BASIC_INFORMATION, um/winnt.h:14870);
// see the note above on the _WIN64-only PartitionId.
const _: () = {
    if cfg!(target_pointer_width = "32") {
        assert!(std::mem::size_of::<MEMORY_BASIC_INFORMATION>() == 28);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, region_size) == 12);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, state) == 16);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, protect) == 20);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, type_) == 24);
    } else {
        let p = std::mem::size_of::<*mut c_void>();
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, region_size) == 2 * p);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, state) == 2 * p + 8);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, protect) == 2 * p + 12);
        assert!(std::mem::offset_of!(MEMORY_BASIC_INFORMATION, type_) == 2 * p + 16);
    }
};

const MEM_COMMIT: u32 = 0x1000;
// R, RW, WC, X, XR, XRW. WRITECOPY (0x08) is a copy-on-write mapping and is
// readable; D3D11 Map hands it out for writable mappings, so it must be here.
const PAGE_READABLE_MASK: u32 = 0x02 | 0x04 | 0x08 | 0x10 | 0x20 | 0x40;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;

// VirtualQuery measurement counters for docs/UNMAP_VQ_OPT.md §5. A relaxed
// atomic is nanoseconds against a VirtualQuery's microseconds, so counting
// cannot measurably distort what it measures. `describe_unreadable` is not
// counted: diagnostics-only, rate-limited to the first eight failures.
static VQ_CALLS: AtomicU64 = AtomicU64::new(0);

#[must_use]
pub(crate) fn vq_calls() -> u64 {
    VQ_CALLS.load(Ordering::Relaxed)
}

/// True when every page of [ptr, ptr+len) is committed and readable.
///
/// A mapped pointer can outlive its backing: `res_byte_width` caches
/// `ByteWidth` per resource address and never invalidates it, so a stale
/// cached width can pass the `len >= MIN_LEN` guard and send the camera read
/// off the end of the mapping (0xc0000005 crash class). Page-granular checks
/// cost one `VirtualQuery` per region before any read touches it.
#[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
pub(crate) unsafe fn region_readable(ptr: usize, len: usize) -> bool {
    if ptr == 0 || len == 0 {
        return false;
    }
    // checked_add, not wrapping_add: on i686 `ptr + len` can overflow, and a
    // wrapped `end < ptr` made the loop never run — returning `true` for a
    // range that was never verified. Overflow means "not readable".
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    let mut mbi = std::mem::zeroed::<MEMORY_BASIC_INFORMATION>();
    let mut p = ptr;
    while p < end {
        VQ_CALLS.fetch_add(1, Ordering::Relaxed);
        let got = VirtualQuery(
            p as *const c_void,
            &raw mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>() as u32,
        );
        if got == 0 || mbi.state != MEM_COMMIT || mbi.region_size == 0 {
            return false;
        }
        if mbi.protect & PAGE_NOACCESS != 0 || mbi.protect & PAGE_GUARD != 0 {
            return false;
        }
        if mbi.protect & PAGE_READABLE_MASK == 0 {
            return false;
        }
        // RegionSize starts at the page-aligned BaseAddress returned by VirtualQuery.
        // An unaligned query address would advance past the next page boundary.
        p = match mbi.base_address.checked_add(mbi.region_size) {
            Some(next) => next,
            None => return false,
        };
    }
    true
}

/// Diagnostic companion to `region_readable`: describe the first failing
/// region in [ptr, ptr+len) (VAD state/protect/size at the failure moment).
/// Callers rate-limit it — it allocates. Kept for the stage-6 ValidationManager.
#[allow(dead_code)]  // stage 2: caller removed; kept for stage-6 validation per spec §2.4
pub(crate) unsafe fn describe_unreadable(ptr: usize, len: usize) -> String {
    let mut mbi = std::mem::zeroed::<MEMORY_BASIC_INFORMATION>();
    // Same overflow guard as `region_readable`: a wrapped end would report
    // "all-readable" for a range never queried.
    let Some(end) = ptr.checked_add(len) else {
        return format!("overflow ptr={:x} len={:#x}", ptr, len);
    };
    let mut p = ptr;
    while p < end {
        let got = VirtualQuery(
            p as *const c_void,
            &raw mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>() as u32,
        );
        if got == 0 {
            return format!("VQ-failed at {:x}", p);
        }
        if mbi.state != MEM_COMMIT
            || mbi.region_size == 0
            || mbi.protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
            || mbi.protect & PAGE_READABLE_MASK == 0
        {
            return format!(
                "base={:x} region_size={:#x} state={:#x} protect={:#x} len={:#x}",
                mbi.base_address as usize, mbi.region_size, mbi.state, mbi.protect, len
            );
        }
        p = match mbi.base_address.checked_add(mbi.region_size) {
            Some(next) => next,
            None => return format!("region-overflow at {:x}", p),
        };
    }
    format!("all-readable len={:#x}", len)
}

#[must_use]
pub fn log_lines() -> u32 {
    crate::diag::logger::log_lines()
}

#[must_use]
pub fn log_exhausted() -> bool {
    crate::diag::logger::log_exhausted()
}

const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x2;


static OUR_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static INIT: Once = Once::new();
static OUR_MARKER: u8 = 0;

#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
fn our_module_dir() -> PathBuf {
    let mut cached = OUR_DIR.lock().unwrap();
    if let Some(d) = cached.as_ref() {
        return d.clone();
    }
    let mut handle: *mut c_void = std::ptr::null_mut();
    let ok = unsafe {
        GetModuleHandleExA(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            std::ptr::addr_of!(OUR_MARKER).cast(),
            &raw mut handle,
        )
    };
    let mut buf = [0u8; 512];
    let dir = if ok != 0 && !handle.is_null() {
        let len = unsafe { GetModuleFileNameA(handle, buf.as_mut_ptr(), buf.len() as u32) };
        if len > 0 && (len as usize) < buf.len() {
            // len excludes the NUL; buf is zero-initialised so buf[len] is 0.
            let raw = CStr::from_bytes_with_nul(&buf[..=(len as usize)]);
            log::info!(
                "our_module_dir: ok={ok} handle={:p} len={len} raw={:?}",
                handle,
                raw.map(|c| c.to_string_lossy())
            );
            let path = raw
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default();
            PathBuf::from(path)
                .parent().map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf)
        } else {
            log::warn!("WARNING: GetModuleFileNameA failed; assuming cwd");
            PathBuf::from(".")
        }
    } else {
        log::warn!("WARNING: GetModuleHandleExA failed; assuming cwd");
        PathBuf::from(".")
    };
    *cached = Some(dir.clone());
    dir
}

// Hard cap on diagnostic lines: per-category budgets were not enough — Map and
// constant-buffer calls outnumber frames by orders of magnitude. Resolve lines
// always pass so a run can still be counted after the cap is hit. Budget lives
// in the shared cfg (HUD-settable); the line count lives in logger.rs.

pub(crate) fn init(first_call: &str) {
    INIT.call_once(|| {
        // The logger must be registered before anything can log (logger.rs).
        crate::diag::logger::init();
        // WER-independent full dumps on the first hardware-class exception,
        // gated on FC3_TAA_DUMP=1 (crashdump.rs).
        if crate::cfg::dump() {
            let dump_dir = std::path::Path::new(crate::diag::logger::LOG_PATH).with_file_name("crashdumps");
            crate::diag::crashdump::install(dump_dir);
        }
        // Panic evidence: GUI processes have no stderr, so route panics through
        // the logger (file:line in proxy.log) and the crash trace when armed.
        std::panic::set_hook(Box::new(|info| {
            let payload = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "<non-string panic payload>".to_string());
            let at = info.location().map_or_else(
                || "?".to_string(),
                |l| format!("{}:{}", l.file(), l.line()),
            );
            log::error!("panic: {payload} at {at}");
            if crate::diag::crashlog::enabled() && crate::diag::logger::level_enabled(log::Level::Info) {
                crate::diag::crashlog::line(format!("panic: {payload} at {at}"));
            }
        }));
        let dir = our_module_dir();
        log::info!(
            "taamod loaded; first export call: {first_call}; module dir: {}",
            dir.display()
        );
        // Detour the real dxgi.dll's CreateDXGIFactory* exports before the
        // first forward to the real d3d11.dll, so the factory hook installs
        // for every caller in the process (dxgi_patch).
        unsafe { crate::intercept::dxgi_patch::patch_dxgi_exports() };
        // Settings come from the shared cfg section, which seeds itself from the
        // FC3_TAA_* environment on first touch. Budget atomics are
        // remaining-count counters; they re-arm when the HUD bumps the budget
        // generation.
        cfg::ensure_initialised();
        // Default overrides before the first game frame; later HUD/shared-config
        // changes are synchronized in Present.
        unsafe {
            crate::game::gamepatch::sync_fxaa();
            crate::game::gamepatch::apply_post_fx_defaults();
            crate::game::install_native_roll();
        }
        // Home (HUD) and F9 (resolve pause) key polling live in hud.rs.
        hud::spawn_key_thread();
    });
}

#[derive(Clone, Copy)]
pub(crate) struct Ptr(*mut c_void);
unsafe impl Send for Ptr {}
unsafe impl Sync for Ptr {}

pub(crate) static DEVICE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) static LAST_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Cap for every diagnostic map keyed by resource pointer. FC3 streams
/// thousands of distinct resource pointers per minute; on 32-bit unbounded
/// growth hits the address-space ceiling and aborts the process (rust_oom /
/// 0xc0000409). Every pointer-keyed map is cap-and-cleared at this size;
/// dropping old entries only costs a repeated "first time" log line or a
/// re-counted budget, never correctness.
pub(crate) const RES_MAP_CAP: usize = 8192;

/// Cap-and-clear a pointer-keyed map before mutating (see `RES_MAP_CAP`).
pub(crate) fn cap_clear<V>(g: &mut std::collections::HashMap<usize, V>) {
    if g.len() >= RES_MAP_CAP {
        g.clear();
    }
}

pub(crate) fn cap_clear_set(g: &mut std::collections::HashSet<usize>) {
    if g.len() >= RES_MAP_CAP {
        g.clear();
    }
}

#[cfg(test)]
mod region_readable_tests {
    use super::*;

    #[test]
    fn null_and_zero_length_are_rejected() {
        assert!(!unsafe { region_readable(0, 16) });
        assert!(!unsafe { region_readable(0x1234_0000, 0) });
    }

    #[test]
    fn overflowing_range_is_rejected_not_passed() {
        // The pre-fix `wrapping_add` made `end < ptr` and the guard returned
        // `true` for a range it never verified. These run on the shipping i686
        // target, where usize is 32-bit.
        assert!(!unsafe { region_readable(usize::MAX - 8, 16) });
        // A u32 ByteWidth cache value against a high mapping pointer: the exact
        // shape the stale-width crash class produced on i686.
        assert!(!unsafe { region_readable(0x4000_0000, usize::MAX) });
        // 32-bit-only overflow: wraps usize on i686 (checked_add -> None ->
        // false) but is representable on 64-bit.
        assert!(!unsafe { region_readable(0x8000_0000, 0x8000_0000) });
    }

    #[test]
    fn unaligned_range_crossing_into_a_reserved_page_is_rejected() {
        const PAGE_SIZE: usize = 4096; // Windows x86 and x64.
        const MEM_RESERVE: u32 = 0x2000;
        const MEM_RELEASE: u32 = 0x8000;
        const PAGE_READWRITE: u32 = 0x04;

        #[link(name = "kernel32")]
        extern "system" {
            fn VirtualAlloc(
                address: *mut c_void,
                size: usize,
                allocation_type: u32,
                protect: u32,
            ) -> *mut c_void;
            fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32;
        }

        struct Reservation(*mut c_void);

        impl Drop for Reservation {
            fn drop(&mut self) {
                unsafe { VirtualFree(self.0, 0, MEM_RELEASE) };
            }
        }

        let base = unsafe {
            VirtualAlloc(std::ptr::null_mut(), 2 * PAGE_SIZE, MEM_RESERVE, PAGE_NOACCESS)
        };
        assert!(!base.is_null(), "reserve two virtual pages");
        let reservation = Reservation(base);
        let committed = unsafe { VirtualAlloc(reservation.0, PAGE_SIZE, MEM_COMMIT, PAGE_READWRITE) };
        assert_eq!(committed, reservation.0, "commit only the first page");

        // Match the crash: the buffer starts 512 bytes before the boundary.
        let ptr = reservation.0 as usize + PAGE_SIZE - 0x200;
        assert!(unsafe { region_readable(ptr, 0x200) });
        assert!(!unsafe { region_readable(ptr, 0x900) });
        let diagnostic = unsafe { describe_unreadable(ptr, 0x900) };
        assert!(diagnostic.contains("state=0x2000"), "{diagnostic}");
    }

    #[test]
    fn a_live_heap_address_reads_as_readable() {
        let v: Vec<u8> = vec![0xAB; 64];
        let ptr = v.as_ptr() as usize;
        assert!(unsafe { region_readable(ptr, v.len()) });
    }
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    #[test]
    fn cap_clear_keeps_the_map_under_the_cap() {
        let mut m: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
        // Below the cap: untouched.
        for i in 0..RES_MAP_CAP - 1 {
            cap_clear(&mut m);
            m.insert(i, i as u32);
        }
        assert_eq!(m.len(), RES_MAP_CAP - 1);
        // Reach the cap, then the next cap_clear empties it.
        m.insert(RES_MAP_CAP - 1, 0);
        assert_eq!(m.len(), RES_MAP_CAP);
        cap_clear(&mut m);
        assert!(m.is_empty());
        m.insert(RES_MAP_CAP, 1);
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn cap_clear_set_keeps_the_set_under_the_cap() {
        let mut s: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for i in 0..RES_MAP_CAP {
            cap_clear_set(&mut s);
            s.insert(i);
        }
        assert_eq!(s.len(), RES_MAP_CAP);
        cap_clear_set(&mut s);
        assert!(s.is_empty());
    }
}

// Constant-buffer resources observed in PSSetConstantBuffers or
// VSSetConstantBuffers (camera/matrix upload path; verified via
// join_pscb_unmap.py — every pscb cb pointer intersects a type=4 Map/Unmap
// res). View/projection matrices are typically VS-bound (slot 7).
static CB_SEEN: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
pub(crate) fn cb_seen() -> &'static Mutex<std::collections::HashSet<usize>> {
    CB_SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Has this resource ever been bound to a shader stage we hook?
///
/// The camera decode finds ~20 buffers per frame carrying camera-shaped data
/// that are not all the same camera. A resource bound at
/// `VSSetConstantBuffers`/`PSSetConstantBuffers` is one the driver actually
/// consumed for a draw, separating the rendered camera from ones merely
/// uploaded.
#[must_use]
pub fn res_bound_at_stage(res: usize) -> bool {
    cb_seen().lock().is_ok_and(|g| g.contains(&res))
}

// Frame each resource was last bound at a hooked shader stage. `CB_SEEN`
// answers "ever bound" (the lifetime question, reported by provenance
// logging); this answers "bound *this* frame", which the camera decode needs
// to tell apart live cameras from scene-init binds.
static CB_BIND_FRAME: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
fn cb_bind_frame() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    CB_BIND_FRAME.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn cb_note_bind(res: usize) {
    if let Ok(mut g) = cb_bind_frame().lock() {
        cap_clear(&mut g);
        g.insert(res, unsafe { crate::camera::frame_index() });
    }
}

/// The frame this resource was last bound at a hooked stage, if ever.
#[must_use]
pub fn res_bound_frame(res: usize) -> Option<u32> {
    cb_bind_frame().lock().map_or(None, |g| g.get(&res).copied())
}

// ---------------------------------------------------------------------------
// Bounded buffer reads
// ---------------------------------------------------------------------------

// um/d3d11.h:15169 DEFINE_GUID(IID_ID3D11Buffer, ...)
const IID_ID3D11_BUFFER: crate::resolve::taa::Guid = crate::resolve::taa::Guid {
    data1: 0x4857_0b85,
    data2: 0xd1ee,
    data3: 0x4fcd,
    data4: [0xa2, 0x50, 0xeb, 0x35, 0x07, 0x22, 0xb0, 0x37],
};

type BufGetDescFn = unsafe extern "system" fn(*mut c_void, *mut d3d::BufferDesc);

// um/d3d11.h:2464-2540 ID3D11BufferVtbl, counted from QueryInterface:
// QI=0 … GetDesc=10.
const OBJ_BUF_GET_DESC: usize = 10;

#[allow(clippy::cast_possible_truncation)]  // elapsed milliseconds are bounded far below u64::MAX
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Microsecond variant of `now_ms` for per-stage timing (a resolve is
/// typically well under 1 ms).
#[allow(clippy::cast_possible_truncation)]  // elapsed microseconds are bounded far below u64::MAX
pub(crate) fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

// ByteWidth per resource, so repeated dumps of the same buffer do not re-QI.
static RES_SIZE: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();

/// Exact readable byte count for a mapped D3D11 buffer. None when the resource
/// is not a buffer or the QI/GetDesc fails — callers must then skip the dump
/// rather than guess a length.
pub(crate) unsafe fn res_byte_width(res: *mut c_void) -> Option<u32> {
    if res.is_null() {
        return None;
    }
    let key = res as usize;
    // 0 is the cached "not a buffer" marker: the QueryInterface below is the
    // expensive part, and a texture fails it every time unless remembered.
    if let Some(w) = RES_SIZE.get().and_then(|m| m.lock().ok()).and_then(|m| m.get(&key).copied()) {
        return if w == 0 { None } else { Some(w) };
    }
    let buf = crate::resolve::taa::qi(res, &IID_ID3D11_BUFFER);
    let mut d = d3d::BufferDesc::default();
    let width = if buf.is_null() {
        0
    } else {
        let f: BufGetDescFn = std::mem::transmute(*crate::resolve::taa::vt(buf).add(OBJ_BUF_GET_DESC));
        f(buf, &raw mut d);
        crate::resolve::taa::release(buf);
        d.byte_width
    };
    RES_SIZE
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .ok()
        .map(|mut m| {
            cap_clear(&mut m);
            m.insert(key, width);
        })?;
    if width == 0 {
        None
    } else {
        Some(width)
    }
}
