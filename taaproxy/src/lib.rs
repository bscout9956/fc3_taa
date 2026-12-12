//! FC3 TAA proxy: D3D11 + DXGI interception layer.
//!
//! The crate ships as a single DLL (`d3d11.dll`) and splits into six
//! modules:
//!
//! - `proxy`      — native DLL resolution and the `#[no_mangle]` exports;
//! - `dxgi_patch` — in-process detour of the real `dxgi.dll`'s
//!   `CreateDXGIFactory*` exports, the single-DLL replacement
//!   for the old two-image deployment;
//! - `d3d11_patch` — in-process detour of the real `d3d11.dll`'s
//!   `D3D11CreateDevice*` exports (QIPROBE-gated diagnostic):
//!   catches devices created bypassing the proxy's exports;
//! - `hooks`      — vtable hook installation and the `ORIG_*` statics;
//! - `thunks`     — the hooked methods themselves and their per-hook state;
//! - this file    — the shared device/context pointers, and the
//!   constant-buffer diagnostic state; `logger` carries the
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
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::collections::HashSet;
use std::sync::{Mutex, Once, OnceLock};

// taa/camera/cfg/gamestate are pub so the integration tests under tests/ can reach
// their pure logic (state classification, depth-gate verdict, jitter pattern, shared
// section ABI). gamepatch stays private; nothing outside the crate drives it. hud is
// pub(crate) because the diag marker thread drives it (F10 toggle, test hook).
pub mod taa;
pub mod camera;
pub mod cfg;
pub(crate) mod crashlog;
pub(crate) mod diag;
pub(crate) mod hud;
mod gamepatch;
pub mod gamestate;
pub(crate) mod logger;
pub(crate) mod proxy;
pub(crate) mod dxgi_patch;
pub(crate) mod d3d11_patch;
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

#[repr(C)]
struct MEMORY_BASIC_INFORMATION {
    base_address: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    #[allow(dead_code)]
    _type: u32,
}

const MEM_COMMIT: u32 = 0x1000;
const PAGE_READABLE_MASK: u32 = 0x02 | 0x04 | 0x10 | 0x20 | 0x40; // R, WC, X, XR, XRW
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;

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
    let mut mbi = std::mem::zeroed::<MEMORY_BASIC_INFORMATION>();
    let end = ptr.wrapping_add(len);
    let mut p = ptr;
    while p < end {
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
        p = p.wrapping_add(mbi.region_size);
    }
    true
}

/// Diagnostic companion to `region_readable`: describe the first region in
/// [ptr, ptr+len) that fails the check (VAD state/protect/size *at the failure
/// moment*, not after the fact). Callers rate-limit it — it allocates.
pub(crate) unsafe fn describe_unreadable(ptr: usize, len: usize) -> String {
    let mut mbi = std::mem::zeroed::<MEMORY_BASIC_INFORMATION>();
    let end = ptr.wrapping_add(len);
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
        p = p.wrapping_add(mbi.region_size);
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
// Dump budgets keep their own generation watch here; the log budget's
// generation watch lives in logger.rs.
static DUMP_GEN_SEEN: AtomicU32 = AtomicU32::new(u32::MAX);

/// Call tracing (map / `omset_rt` / vscbs / pscbs / present). Off by default: in a
/// 60 s run these outnumbered the constant-buffer dumps about 9:1 and spent the
/// whole line budget in the menu, leaving the in-game window empty. Set
/// `FC3_TAA_VERBOSE=1` to trace them; the hex dumps are unaffected.
pub(crate) fn verbose() -> bool {
    cfg::verbose()
}

/// Whether Map/Unmap byte tracing is on. Off by default: Far Cry 3 Unmaps
/// textures constantly while streaming, and each such Unmap used to cost a
/// mutex pair plus a COM `QueryInterface` that always failed (a texture is not an
/// `ID3D11Buffer`), and the failure was never cached. Measured on the native
/// chain: hooks on = 7.7 FPS mean, Map/Unmap skipped = 127.1, no-proxy
/// baseline = 126.3. Set `FC3_TAA_DUMP=1` to restore the dumps used to hunt
/// camera matrices.
pub(crate) fn dump_trace() -> bool {
    cfg::dump_trace()
}


pub(crate) fn init(first_call: &str) {
    INIT.call_once(|| {
        // The logger must be registered before anything can log: from here on
        // every module uses the log crate's macros (see logger.rs).
        logger::init();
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
        // Diagnostic detour on the real d3d11.dll's creation exports (gated on
        // QIPROBE): catches devices built through the real module, bypassing
        // the proxy's own exports. Needs cfg, so it runs after ensure_initialised.
        unsafe { d3d11_patch::patch_d3d11_exports() };
        reseed_dump_budgets("startup");
        diag::spawn_marker_thread();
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

/// Sizes of the per-resource diagnostic maps, for the verbose map-size heartbeat.
pub(crate) fn res_map_sizes() -> String {
    format!(
        "cb_seen={} cb_bind={} static_run={} supp_logged={} cb_dump={} usr={} matrix={}",
        cb_seen().lock().map_or(0, |g| g.len()),
        cb_bind_frame().lock().map_or(0, |g| g.len()),
        cb_static_run().lock().map_or(0, |g| g.len()),
        CB_SUPPRESSED_LOGGED.get().map_or(0, |m| m.lock().map_or(0, |g| g.len())),
        cb_dump_count().lock().map_or(0, |g| g.len()),
        USR_BUDGET.get().map_or(0, |m| m.lock().map_or(0, |g| g.len())),
        matrix_res().lock().map_or(0, |g| g.len()),
    )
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
// bound once during scene init. Same reason `CB_SEEN` stays a set: six other call sites
// gate dump budgets on it and mean the lifetime question.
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
// Per-res hex-dump budget for CB uploads (content changes every frame; caps log size).
static CB_DUMP_COUNT: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
pub(crate) fn cb_dump_count() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    CB_DUMP_COUNT.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
// Each dump is a 1 KB hex string, so this dominates log volume on its own.
// Raised from 400: types 2/4/5 are all dumped now, and 400 dumps ran out before
// a gameplay frame's geometry passes were covered.
pub(crate) static CB_DUMP_TOTAL: AtomicU32 = AtomicU32::new(8000);
/// Separate reserve for the widened set — buffers CB-sized but never seen bound at a
/// hooked stage. Kept apart from `CB_DUMP_TOTAL` so the known CBs cannot starve it.
pub(crate) static CAND_DUMP_TOTAL: AtomicU32 = AtomicU32::new(6000);
/// Dumps permitted before the operator presses F10, so startup and resize constant
/// buffers — where the projection matrix is written — are not skipped by the gate.
pub(crate) static EARLY_DUMP_TOTAL: AtomicU32 = AtomicU32::new(4000);
/// Bitmask of map types observed reaching a CB-shaped buffer, logged once per type so a
/// run reveals the real distribution instead of leaving it to assumption.
pub(crate) static MAP_TYPE_SEEN: AtomicU32 = AtomicU32::new(0);
/// Reserve for promoted ("hot") buffers — those already seen carrying matrix structure.
pub(crate) static HOT_DUMP_TOTAL: AtomicU32 = AtomicU32::new(20000);
/// `UpdateSubresource` dumps per destination resource. At 8 the per-frame camera
/// update of a long-lived CB is visible only for its first eight uploads, which all
/// land during load; a gameplay capture then sees no CB uploads whatsoever.
pub(crate) static USR_DUMP_PER_RES: AtomicU32 = AtomicU32::new(8);
/// Seed (or re-seed) the remaining-count dump budgets from the shared cfg.
/// Called at startup and whenever the HUD bumps the budget generation — the
/// "reset diagnostic counters and start a fresh capture" half of a budget change.
fn reseed_dump_budgets(why: &str) {
    CB_DUMP_TOTAL.store(cfg::cb_budget(), Ordering::Relaxed);
    CAND_DUMP_TOTAL.store(cfg::cand_budget(), Ordering::Relaxed);
    EARLY_DUMP_TOTAL.store(cfg::early_budget(), Ordering::Relaxed);
    HOT_DUMP_TOTAL.store(cfg::hot_budget(), Ordering::Relaxed);
    USR_DUMP_PER_RES.store(cfg::usr_budget(), Ordering::Relaxed);
    log::info!(
        "diag: dump budgets ({why}) cb={} cand={} early={} hot={} usr={}",
        cfg::cb_budget(),
        cfg::cand_budget(),
        cfg::early_budget(),
        cfg::hot_budget(),
        cfg::usr_budget()
    );
}

/// The HUD can change dump budgets and reset the counters; this code consumes
/// them from its own atomics. Watch the generation and re-arm on change.
/// Cheap: one volatile word read per dump decision.
pub(crate) fn check_budget_gen() {
    let g = cfg::budget_gen();
    if g != DUMP_GEN_SEEN.load(Ordering::Relaxed) {
        DUMP_GEN_SEEN.store(g, Ordering::Relaxed);
        reseed_dump_budgets("hud reset");
    }
}

/// Resources promoted to hot. Promotion is what redirects the dump budget away from
/// one-shot buffers toward the few that can actually hold a camera matrix.
static MATRIX_RES: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

pub(crate) fn matrix_res() -> &'static Mutex<HashSet<usize>> {
    MATRIX_RES.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Stop dumping a resource after this many consecutive byte-identical payloads.
static STATIC_REPEAT_LIMIT: u32 = 24;
/// Per-resource (last payload signature, consecutive-identical run length).
static CB_STATIC_RUN: OnceLock<Mutex<std::collections::HashMap<usize, (u64, u32)>>> = OnceLock::new();
/// Resources already reported as suppressed, so the notice appears once each.
static CB_SUPPRESSED_LOGGED: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn cb_static_run() -> &'static Mutex<std::collections::HashMap<usize, (u64, u32)>> {
    CB_STATIC_RUN.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub(crate) unsafe fn fnv1a(ptr: *const u8, n: usize) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < n {
        h ^= u64::from(*ptr.add(i));
        h = h.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    h
}

/// True when this resource has now repeated the same bytes `STATIC_REPEAT_LIMIT` times
/// in a row. Any change resets the run, so a buffer that alternates keeps dumping.
pub(crate) fn repeat_static(res: usize, sig: u64) -> bool {
    let mut run = cb_static_run().lock().unwrap();
    cap_clear(&mut run);
    let entry = run.entry(res).or_insert((sig, 0));
    if entry.0 == sig {
        entry.1 += 1;
    } else {
        entry.0 = sig;
        entry.1 = 0;
    }
    entry.1 >= STATIC_REPEAT_LIMIT
}

pub(crate) fn log_once_static_suppressed(res: usize) {
    let mut seen = CB_SUPPRESSED_LOGGED.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    cap_clear_set(&mut seen);
    if seen.insert(res) {
        log::info!(
            "diag: res=0x{res:x} suppressed after {STATIC_REPEAT_LIMIT} identical payloads"
        );
    }
}

/// True when any 4x4 window in the buffer carries view or projection structure.
/// Deliberately permissive: this decides only whether to keep *sampling* a buffer, not
/// whether a candidate is genuine, so a false positive costs budget instead of hiding
/// a matrix — the failure mode that made earlier runs unreadable.
#[allow(clippy::float_cmp)]  // exact zero/one translation-row check is part of the classifier heuristic
#[allow(clippy::cast_ptr_alignment)]  // diagnostic scanner over arbitrary memory; x86 tolerates unaligned f32 reads
pub(crate) unsafe fn looks_like_matrix(ptr: *const u8, n: usize) -> bool {
    let mut f = [0f32; 16];
    let mut off = 0usize;
    while off + 64 <= n {
        for (i, slot) in f.iter_mut().enumerate() {
            *slot = *ptr.add(off + i * 4).cast::<f32>();
        }
        if f.iter().all(|v| v.is_finite() && v.abs() <= 1e6) {
            let rows = [[f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]];
            let mut ortho = true;
            for row in &rows {
                let s = row[0] * row[0] + row[1] * row[1] + row[2] * row[2];
                if (s - 1.0).abs() > 0.02 {
                    ortho = false;
                    break;
                }
            }
            'pairs: for i in 0..3 {
                for j in (i + 1)..3 {
                    let d = rows[i][0] * rows[j][0] + rows[i][1] * rows[j][1] + rows[i][2] * rows[j][2];
                    if d.abs() > 0.02 {
                        ortho = false;
                        break 'pairs;
                    }
                }
            }
            if ortho && f[12] == 0.0 && f[13] == 0.0 && f[14] == 0.0 && f[15] == 1.0
                && (0..12).any(|k| f[k].abs() > 1e-3)
            {
                return true;
            }
            // projection: the w-producing vector is [0,0,±1,0] in the last row or last
            // column, with plausible x/y scales and a non-degenerate depth row.
            for wv in [[f[12], f[13], f[14], f[15]], [f[3], f[7], f[11], f[15]]] {
                if (wv[2].abs() - 1.0).abs() > 1e-3 {
                    continue;
                }
                if wv[0].abs() > 1e-3 || wv[1].abs() > 1e-3 || wv[3].abs() > 1e-3 {
                    continue;
                }
                if !(f[0].abs() >= 0.2 && f[0].abs() <= 6.0 && f[5].abs() >= 0.2 && f[5].abs() <= 6.0) {
                    continue;
                }
                if f[0].abs() < 1.05 && f[5].abs() < 1.05 {
                    continue;
                }
                if f[10].abs() <= 1e-4 && f[14].abs() <= 1e-4 {
                    continue;
                }
                return true;
            }
        }
        off += 4;
    }
    false
}
// Per-dst-resource UpdateSubresource dump budget.
pub(crate) static USR_BUDGET: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
pub(crate) fn usr_budget() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    USR_BUDGET.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn hexn(p: *const u8, n: usize) -> String {
    use std::fmt::Write;
    if p.is_null() {
        return "<null>".to_string();
    }
    let bytes = unsafe { std::slice::from_raw_parts(p, n) };
    let mut s = String::with_capacity(n * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

// ---------------------------------------------------------------------------
// Bounding the diagnostic hex dumps
//
// The CB and UpdateSubresource dumps used to read a fixed 1024 / 256 bytes with
// no relation to the resource's real size, so dumping a small constant buffer
// read past its allocation. Both dumps now read only a provably in-bounds
// prefix, and are skipped outright when no bound can be established.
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
