//! FC3 TAA proxy: D3D11 + DXGI interception layer.
//!
//! The crate ships as a single DLL (`d3d11.dll`) and splits into six
//! modules:
//!
//! - `proxy`      — native DLL resolution and the `#[no_mangle]` exports;
//! - `dxgi_patch` — in-process detour of the real `dxgi.dll`'s
//!   `CreateDXGIFactory*` exports, the single-DLL replacement
//!   for the old two-image deployment;
//! - `hooks`      — vtable hook installation and the `ORIG_*` statics;
//! - `thunks`     — the hooked methods themselves and their per-hook state;
//! - this file    — the shared device/context pointers and the constant-buffer
//!   bind tracking the camera decode reads; `logger` carries the
//!   leveled log facade and its async file backend;
//!
//! Stage history: pure forwarding first (stage 1), in-place vtable hooks for
//! discovery logging (stage 2a), and the temporal resolve in `taa` (stage 3b),
//! gated on `FC3_TAA=1` and driven from `thunk_present`. FC3 creates its device
//! through D3D11CreateDevice/D3D11CreateDeviceAndSwapChain but builds its
//! render swapchain through the DXGI factory's `CreateSwapChain` slot 10 —
//! reached via the `dxgi_patch` detour — and both paths funnel into
//! `thunk_present`. Slot numbers verified from the local Windows SDK
//! 10.0.26100.0 headers with tools/vtslot.py. Note: `ID3D11DeviceContext` has NO
//! `OMSetDepthStencilView` — the DSV arrives via `OMSetRenderTargets` (slot 33).

use std::ffi::{c_void, CStr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};

// taa/camera/cfg/gamestate are pub so the integration tests under tests/ can reach
// their pure logic (state classification, depth-gate verdict, jitter pattern, shared
// section ABI). gamepatch stays private; nothing outside the crate drives it. hud is
// pub(crate) because the key-poll thread drives it (F10 toggle, test hook).
pub mod taa;
pub mod camera;
pub mod cfg;
pub(crate) mod crashlog;
pub(crate) mod depthsys;
pub(crate) mod hud;
mod gamepatch;
pub mod gamestate;
mod crashdump;
pub(crate) mod logger;
pub(crate) mod proxy;
pub(crate) mod dxgi_patch;
pub(crate) mod hooks;
pub(crate) mod reshade_depth;
pub(crate) mod thunks;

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

// winnt.h: PartitionId exists only on _WIN64; on 32-bit Windows the struct is
// 28 bytes with RegionSize@12, State@16, Protect@20, Type@24. Declaring the
// field unconditionally shifted every later field by 4 bytes on i686, so
// `state` read Protect and `protect` read Type — the guard rejected every
// mapped region (state=0x4, protect=0x20000 in the run-2 VAD lines are the
// real PAGE_READWRITE and MEM_PRIVATE read through the shifted layout).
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

// Offsets counted from winnt.h (MEMORY_BASIC_INFORMATION, um/winnt.h:14870):
// PartitionId is _WIN64-only, so the shipping i686 layout is 28 bytes with
// RegionSize@12, State@16, Protect@20, Type@24.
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

// VirtualQuery measurement counters for docs/UNMAP_VQ_OPT.md §5: every
// `VirtualQuery` invocation `region_readable` consumes. A relaxed atomic is
// nanoseconds against a VirtualQuery's microseconds, so counting cannot
// measurably distort what it measures. `describe_unreadable` is not counted:
// it is diagnostics-only and rate-limited to the first eight failures.
static VQ_CALLS: AtomicU64 = AtomicU64::new(0);

#[must_use]
pub(crate) fn vq_calls() -> u64 {
    VQ_CALLS.load(Ordering::Relaxed)
}

/// True when every page of [ptr, ptr+len) is committed and readable.
///
/// A mapped pointer can outlive its backing: `res_byte_width` caches `ByteWidth` per
/// resource address and the cache is never invalidated, so when the streaming system
/// frees a buffer and a new resource lands on the same address, the cached width can
/// exceed the real mapping. The `len >= MIN_LEN` guard then passes on the stale width
/// and the 156-float camera read walks off the end — `0xc0000005` at ptr+0x200, first
/// 512 bytes committed (dump `farcry3_d3d11.exe.13164.dmp`, cached width 6276). The
/// check is page-granular, which is exactly the granularity faults happen at, and it
/// costs one `VirtualQuery` per region before any read touches it.
#[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
pub(crate) unsafe fn region_readable(ptr: usize, len: usize) -> bool {
    if ptr == 0 || len == 0 {
        return false;
    }
    // checked_add, not wrapping_add: on i686 `ptr + len` can overflow (a high
    // mapping plus a large cached width), and the wrapped `end < ptr` made the
    // loop body never run — returning `true` for a range that was never
    // verified at all. Overflow means the range is not representable, so the
    // honest answer is "not readable".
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

/// Diagnostic companion to `region_readable`: describe the first region in
/// [ptr, ptr+len) that fails the check (VAD state/protect/size *at the failure
/// moment*, not after the fact). Callers rate-limit it — it allocates.
/// Stage 2 removed its only caller (the synchronous readback); kept for the
/// stage-6 ValidationManager, which guards staging-ring reads with it.
#[allow(dead_code)]  // stage 2: caller removed; kept for stage-6 validation per spec §2.4
pub(crate) unsafe fn describe_unreadable(ptr: usize, len: usize) -> String {
    let mut mbi = std::mem::zeroed::<MEMORY_BASIC_INFORMATION>();
    // Same overflow guard as `region_readable`: a wrapped end would report
    // "all-readable" for a range that was never queried.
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
    logger::log_lines()
}

#[must_use]
pub fn log_exhausted() -> bool {
    logger::log_exhausted()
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

// Hard cap on diagnostic lines. Per-category budgets were not enough: Map and
// constant-buffer calls outnumber frames by orders of magnitude, so a 60 s run
// produced a 45 MB log whose useful tail was past the budget window. Resolve
// lines always pass so a run can still be counted after the cap is hit.
// The budget itself lives in the shared cfg (runtime-settable from the HUD);
// the line count lives in logger.rs because the logger is the only writer.

pub(crate) fn init(first_call: &str) {
    INIT.call_once(|| {
        // The logger must be registered before anything can log: from here on
        // every module uses the log crate's macros (see logger.rs).
        logger::init();
        // Crash hunt (2026-12-14): WER-independent full dumps on the first
        // hardware-class exception, gated on FC3_TAA_DUMP=1 (crashdump.rs).
        if crate::cfg::dump() {
            let dump_dir = std::path::Path::new(logger::LOG_PATH).with_file_name("crashdumps");
            crashdump::install(dump_dir);
        }
        // Panic evidence: the abort class documented at RES_MAP_CAP (rust_oom /
        // int 29h, ~3.5 min into a session) dies with its message on stderr,
        // which a GUI process does not have. Route panics through the logger so
        // a future abort is attributable to file:line in proxy.log, and through
        // the crash trace when FC3_TAA_CRASHLOG is armed.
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
            if crate::crashlog::enabled() && crate::logger::level_enabled(log::Level::Info) {
                crate::crashlog::line(format!("panic: {payload} at {at}"));
            }
        }));
        let dir = our_module_dir();
        log::info!(
            "taaproxy loaded; first export call: {first_call}; module dir: {}",
            dir.display()
        );
        // Detour the real dxgi.dll's CreateDXGIFactory* exports before the
        // first forward to the real d3d11.dll, so the factory hook installs
        // for every caller in the process (see dxgi_patch).
        unsafe { dxgi_patch::patch_dxgi_exports() };
        // Settings come from the shared cfg section, which seeds itself from the
        // FC3_TAA_* environment on first touch (same variables, same defaults as
        // before). The budget atomics below are remaining-count counters; they seed
        // from the cfg values and re-arm when the HUD bumps the budget generation.
        cfg::ensure_initialised();
        // Apply the default overrides before the first game frame. Later
        // changes from the HUD or shared config are synchronized in Present.
        unsafe {
            gamepatch::sync_fxaa();
            gamepatch::apply_post_fx_defaults();
        }
        // F10 (HUD) and F9 (resolve pause) key polling, and the HUDTEST open-at-load
        // hook, live in hud.rs.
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

/// Cap for every diagnostic map keyed by resource pointer. FC3 streams thousands
/// of distinct resource pointers per minute (streaming churn), and pointer-keyed
/// maps grow without bound; on 32-bit the growth hits the address-space ceiling
/// and the failed allocation aborts the process: `0xc0000409` /
/// `FAST_FAIL_FATAL_APP_EXIT`, WER bucket
/// `FAIL_FAST_FATAL_APP_EXIT_c0000409_d3d11.dll!std::alloc::rust_oom`, stack
/// through `hashbrown::RawTable::reserve_rehash` from the Unmap thunk path —
/// ~3.5 min into a world session. Every pointer-keyed map is cap-and-cleared at
/// this size (worst case ~12 maps × ~300 KB ≈ 3–4 MB). Dropping old entries only
/// costs a repeated "first time" log line or a re-counted budget, never
/// correctness.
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
        // The pre-fix `wrapping_add` made `end < ptr`, the loop never ran, and
        // the guard returned `true` for a range it never verified. These tests
        // run on the shipping i686 target (the crate does not compile for
        // 64-bit hosts), where usize is 32-bit.
        assert!(!unsafe { region_readable(usize::MAX - 8, 16) });
        // A u32 ByteWidth cache value against a high mapping pointer: the
        // exact shape the stale-width crash class produced on i686.
        assert!(!unsafe { region_readable(0x4000_0000, usize::MAX) });
        // 32-bit-only overflow: 0x8000_0000 + 0x8000_0000 = 2^32 wraps usize
        // on i686 (checked_add -> None -> false) but is representable on
        // 64-bit, so this case pins the rejection to the 32-bit path.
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
// VSSetConstantBuffers. Verified via join_pscb_unmap.py: every pscb cb pointer
// intersects a type=4 (WRITE_DISCARD) Map/Unmap res — these buffers are the
// camera/matrix upload path. View/projection matrices are typically bound to
// the VS (slot 7), so VS-bound CBs are tracked here too.
static CB_SEEN: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
pub(crate) fn cb_seen() -> &'static Mutex<std::collections::HashSet<usize>> {
    CB_SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Has this resource ever been bound to a shader stage we hook?
///
/// The camera decode finds roughly twenty buffers per frame carrying camera-shaped data,
/// and they are not all the same camera — probes, and more than one projection at the
/// camera's own position. A resource that was bound at `VSSetConstantBuffers` or
/// `PSSetConstantBuffers` is one the driver actually consumed for a draw, which separates
/// the camera the game rendered with from ones it merely uploaded.
#[must_use]
pub fn res_bound_at_stage(res: usize) -> bool {
    cb_seen().lock().is_ok_and(|g| g.contains(&res))
}

// Frame each resource was last bound at a hooked shader stage. `CB_SEEN` answers "ever
// bound", which every camera-shaped buffer stops answering no after its second upload —
// useless for telling apart the cameras that are bound *this* frame from ones that were
// bound once during scene init. Same reason `CB_SEEN` stays a set: it answers the
// lifetime question ("was this buffer ever bound to a hooked stage at all"), which
// the camera decode's provenance logging reports.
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
const IID_ID3D11_BUFFER: taa::Guid = taa::Guid {
    data1: 0x4857_0b85,
    data2: 0xd1ee,
    data3: 0x4fcd,
    data4: [0xa2, 0x50, 0xeb, 0x35, 0x07, 0x22, 0xb0, 0x37],
};

// um/d3d11.h:2398-2406 D3D11_BUFFER_DESC — ByteWidth first, 24 bytes on x86.
#[repr(C)]
#[derive(Default)]
struct BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
    structure_byte_stride: u32,
}
type BufGetDescFn = unsafe extern "system" fn(*mut c_void, *mut BufferDesc);

// um/d3d11.h:2464-2540 ID3D11BufferVtbl, counted from QueryInterface:
// QI=0 AddRef=1 Release=2 GetDevice=3 GetPrivateData=4 SetPrivateData=5
// SetPrivateDataInterface=6 GetType=7 SetEvictionPriority=8 GetEvictionPriority=9
// GetDesc=10.
const OBJ_BUF_GET_DESC: usize = 10;

#[allow(clippy::cast_possible_truncation)]  // elapsed milliseconds are bounded far below u64::MAX
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Microsecond variant of `now_ms` for per-stage timing, where sub-millisecond
/// resolution matters (a resolve is typically well under 1 ms).
#[allow(clippy::cast_possible_truncation)]  // elapsed microseconds are bounded far below u64::MAX
pub(crate) fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

// ByteWidth per resource, so repeated dumps of the same buffer do not re-QI.
static RES_SIZE: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();

/// Exact readable byte count for a mapped D3D11 buffer. None when the resource is
/// not a buffer (textures carry no `ByteWidth`) or the QI/GetDesc fails — callers
/// must then skip the dump rather than guess a length.
pub(crate) unsafe fn res_byte_width(res: *mut c_void) -> Option<u32> {
    if res.is_null() {
        return None;
    }
    let key = res as usize;
    // 0 is the cached "not a buffer" marker: the QueryInterface below is the
    // expensive part, and a texture fails it every single time unless the
    // failure is remembered.
    if let Some(w) = RES_SIZE.get().and_then(|m| m.lock().ok()).and_then(|m| m.get(&key).copied()) {
        return if w == 0 { None } else { Some(w) };
    }
    let buf = taa::qi(res, &IID_ID3D11_BUFFER);
    let mut d = BufferDesc::default();
    let width = if buf.is_null() {
        0
    } else {
        let f: BufGetDescFn = std::mem::transmute(*taa::vt(buf).add(OBJ_BUF_GET_DESC));
        f(buf, &raw mut d);
        taa::release(buf);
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
