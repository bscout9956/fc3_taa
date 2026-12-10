//! FC3 TAA proxy: D3D11 + DXGI interception layer.
//! Stage 1: pure forwarding to the native system D3D11/DXGI DLLs (resolved by
//! full path under SysWOW64/System32 — loading by name would re-enter the proxy)
//! + logging, to validate the injection chain.
//! Stage 2a: in-place vtable hooks on the immediate context + swapchain for
//! discovery logging (DSV, viewports, UpdateSubresource, Map/Unmap, Present).
//! Stage 2a-fix (v3.3): the swapchain hook has two paths. FC3 creates its
//! swapchain through D3D11CreateDeviceAndSwapChain (exported below, hooked via
//! SWAPCHAIN), and the legacy path goes through the factory object returned by
//! CreateDXGIFactory1/2, whose CreateSwapChain slot 10 gets hooked so every
//! swapchain it hands out has Present (slot 8) wrapped. Both funnel into
//! thunk_present. Slot numbers verified from the local Windows SDK 10.0.26100.0
//! headers with tools/vtslot.py: IDXGISwapChain.Present=8, GetBuffer=9;
//! IDXGIFactory.CreateSwapChain=10.
//! Note: ID3D11DeviceContext has NO OMSetDepthStencilView — the DSV arrives via
//! OMSetRenderTargets (slot 33), which is hooked for LAST_DSV tracking.
//!
//! Stage 3b (v3.6): the `taa` module does the actual temporal resolve. It is
//! entirely gated on FC3_TAA=1 and driven from thunk_present.

use std::ffi::{c_void, CStr};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::collections::HashSet;
use std::sync::{Mutex, Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

// taa/camera/cfg/gamestate are pub so the integration tests under tests/ can reach
// their pure logic (state classification, depth-gate verdict, jitter pattern, shared
// section ABI). hud/gamepatch stay private; nothing outside the crate drives them.
pub mod taa;
pub mod camera;
pub mod cfg;
mod hud;
mod gamepatch;
pub mod gamestate;

type HRESULT = i32;
type UINT = u32;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetModuleHandleExA(
        dwFlags: u32,
        lpModuleName: *const c_void,
        phModule: *mut *mut c_void,
    ) -> i32;
    fn GetModuleFileNameA(h: *mut c_void, buf: *mut u8, size: u32) -> u32;
    fn GetEnvironmentVariableA(lp_name: *const u8, lp_buffer: *mut u8, n_size: u32) -> u32;
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    fn Sleep(dw_ms: u32);
}

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn MessageBeep(u_type: u32) -> i32;
}

// In-world boundary marker. The camera view-projection matrix only changes while
// the camera moves, and menu vs world is not otherwise distinguishable in the log,
// so a keypress writes an explicit delimiter the scanner can split on. Polled
// rather than hotkey-registered: no message loop needed, and it works regardless
// of which window has focus.
const HUD_VK: i32 = 0x79; // VK_F10 — the HUD toggle, and nothing else
const TOGGLE_VK: i32 = 0x78; // VK_F9

/// Arm the dump gate and the CB readback burst. Shared by the F10 press and the timed
/// arm below: the two paths must do exactly the same thing, or a run that cannot
/// deliver a keypress is instrumented differently from one that can.
fn marker(why: &str) {
    log(format!(
        "### MARKER {why} ts_ms={}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
}

fn open_dump_gate() {
    if dump_gate_enabled() && !DUMP_OPEN.swap(true, Ordering::Relaxed) {
        log("### DUMP GATE OPEN — CB dumps now sampling");
    }
}

/// Every arm at once. Only `FC3_TAA_DUMPARM_MS` uses this: an unattended run has nobody
/// to press the buttons, so it gets all of them. The HUD deliberately does not, because
/// each arm costs something different and one button that did all three would make the
/// cost impossible to attribute.
fn arm_dump_burst(why: &str) {
    marker(why);
    if taa::diag_clear() {
        taa::arm_clear_burst();
    }
    open_dump_gate();
    fire_cbread_burst(why);
}

/// Marker line and dump gate only.
fn arm_gate_only(why: &str) {
    marker(why);
    open_dump_gate();
}

/// Pre-clear depth burst only.
fn arm_preclear_only(why: &str) {
    marker(why);
    if taa::diag_clear() {
        taa::arm_clear_burst();
    } else {
        log(format!(
            "### MARKER {why}: pre-clear disabled (FC3_TAA_CLEARDEPTH), nothing armed"
        ));
    }
}

/// The CB readback burst on its own, extracted so the HUD's dedicated button and the
/// full dump burst share one body. Re-arms on every call, not only the first: the gate
/// is one-way, so a second burst would otherwise be unreachable. Arming happens here
/// rather than at load because Map(READ) forces a GPU sync, so it must only run once
/// the world is on screen.
fn fire_cbread_burst(why: &str) {
    if !cbread_enabled() {
        log(format!("### MARKER {why}: CB readback disabled (FC3_TAA_CBREAD), nothing armed"));
        return;
    }
    let burst = CBREAD_BURST.fetch_add(1, Ordering::Relaxed) + 1;
    CBREAD_FRAMES.store(CBREAD_SAMPLE_FRAMES, Ordering::Relaxed);
    CBREAD_HOOK_READS.store(0, Ordering::Relaxed);
    let slots = |a: &[std::sync::atomic::AtomicPtr<c_void>]| -> String {
        a.iter()
            .enumerate()
            .filter(|(_, s)| !s.load(Ordering::Relaxed).is_null())
            .map(|(i, _)| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    log(format!(
        "### MARKER {why} CB readback burst #{burst} armed for {CBREAD_SAMPLE_FRAMES} frames \
         vs_slots=[{}] ps_slots=[{}]",
        slots(&VS_CB_SLOTS),
        slots(&PS_CB_SLOTS)
    ));
}

/// Start a fresh dense CB scan. The reset comes *before* the marker line, so nothing
/// can slip through the gate against the previous scan's deadline; a scan that already
/// closed has to be restartable, which is the whole reason this exists as an action
/// rather than as a checkbox.
fn start_cbcan_scan() {
    cfg::set_cbcan(true);
    CBCAN_CLOSED.store(false, Ordering::Relaxed);
    CBCAN_BINDS.store(0, Ordering::Relaxed);
    CBCAN_READS.store(0, Ordering::Relaxed);
    CBCAN_DEADLINE_MS.store(0, Ordering::Relaxed);
    CBCAN_OPENED_MS.store(0, Ordering::Relaxed);
    log(format!(
        "### MARKER cbcan-scan armed ts_ms={} binds={} ms={} (GPU-synchronising)",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        cbcan_binds(),
        cbcan_window_ms()
    ));
}

/// Dense-scan status for the HUD: closed, reads taken, hook-site bind calls seen, and
/// the deadline in epoch milliseconds.
pub fn cbcan_status() -> (bool, u32, u32, u64) {
    (
        CBCAN_CLOSED.load(Ordering::Relaxed),
        CBCAN_READS.load(Ordering::Relaxed),
        CBCAN_BINDS.load(Ordering::Relaxed),
        CBCAN_DEADLINE_MS.load(Ordering::Relaxed),
    )
}

/// Lines written so far, and whether the budget has been spent. The HUD shows both,
/// because "the log went quiet" is otherwise indistinguishable from "nothing happened".
pub fn log_lines() -> u32 {
    LOG_LINES.load(Ordering::Relaxed)
}

pub fn log_exhausted() -> bool {
    TRUNCATED_LOGGED.load(Ordering::Relaxed)
}

/// Startup-only hook configuration, for the read-only HUD section. Both are read from
/// the environment at load and cannot change afterwards: hooks are installed once, at
/// DllMain time, and there is no path back.
pub fn nohooks_enabled() -> bool {
    nohooks()
}

pub fn skip_hooks_list() -> String {
    std::env::var("FC3_TAA_SKIP_HOOKS").unwrap_or_default()
}

/// Milliseconds after load at which to arm the dump gate without a keypress. Injected
/// keypresses do not register with the F10 poll (verified: an injected 0x79 produced no
/// MARKER line), so a run driven without a person at the keyboard would otherwise be
/// impossible to instrument at all.
fn dump_arm_ms() -> Option<u64> {
    static V: OnceLock<Option<u64>> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("FC3_TAA_DUMPARM_MS")
            .ok()
            .and_then(|v| v.parse().ok())
    })
}

fn spawn_marker_thread() {
    std::thread::spawn(|| {
        // TEMPORARY verification hook — remove with hud::test_force_open.
        hud::test_force_open();
        if let Some(ms) = dump_arm_ms() {
            unsafe { Sleep(ms.min(u32::MAX as u64) as u32) };
            arm_dump_burst("timed");
        }
        let mut was_down = false;
        let mut was_toggled = false;
        // HUD action requests. The HUD writes a generation into the shared settings
        // section; the dump gate, the readback burst and the dense-scan counters are
        // per-image statics, so *both* images watch and each arms locally. Seeded at
        // thread start rather than to zero, or the first press after load would be
        // read as a change from whatever the environment left behind.
        let mut seen_arm = cfg::arm_gen();
        let mut seen_cbread = cfg::cbread_arm_gen();
        let mut seen_scan = cfg::cbcan_gen();
        let mut seen_preclear = cfg::preclear_arm_gen();
        loop {
            let g = cfg::arm_gen();
            if g != seen_arm {
                seen_arm = g;
                arm_gate_only("hud");
            }
            let g = cfg::preclear_arm_gen();
            if g != seen_preclear {
                seen_preclear = g;
                arm_preclear_only("hud");
            }
            let g = cfg::cbread_arm_gen();
            if g != seen_cbread {
                seen_cbread = g;
                fire_cbread_burst("hud");
            }
            let g = cfg::cbcan_gen();
            if g != seen_scan {
                seen_scan = g;
                start_cbcan_scan();
            }
            // F10 opens and closes the diagnostics HUD. The dump gate it used to arm
            // is now a HUD button, and FC3_TAA_DUMPARM_MS remains the unattended
            // equivalent of pressing that button.
            //
            // Only the resolve image polls it. Both DLL images load into this process
            // and both would see the press; two pollers toggling one flag would
            // cancel out and the HUD would silently never appear. [dxgi.dll] owns
            // Present, and therefore the HUD.
            if inst_tag() == "dxgi.dll" {
                let pressed = (unsafe { GetAsyncKeyState(HUD_VK) } as u16 & 0x8000) != 0;
                if pressed && !was_down {
                    hud::toggle();
                    // Audible confirmation: the operator cannot read the log, so the
                    // beep is what tells them the marker thread is alive and the press
                    // registered. MB_OK = 0.
                    unsafe { MessageBeep(0) };
                }
                was_down = pressed;
            }

            // F9 toggles the resolve at runtime. Same polling as F10, so an injected
            // keypress will not register here either -- drive it from a real keyboard.
            //
            // Only the resolve image polls it. The pause is shared, so a press has to
            // be counted once: two pollers flipping one flag would cancel out and the
            // toggle would silently do nothing. [dxgi.dll] is the image that publishes
            // the camera and runs the resolve; [d3d11.dll] only patches jitter and
            // reads the shared flag.
            if inst_tag() == "dxgi.dll" {
                let tog = (unsafe { GetAsyncKeyState(TOGGLE_VK) } as u16 & 0x8000) != 0;
                if tog && !was_toggled {
                    let paused = taa::toggle_runtime();
                    unsafe { MessageBeep(if paused { 0x1001 } else { 0x1000 }) };
                }
                was_toggled = tog;
            }

            unsafe { Sleep(20) };
        }
    });
}

const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x2;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

static LOG: Mutex<Option<File>> = Mutex::new(None);
static OUR_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static INIT: Once = Once::new();
static OUR_MARKER: u8 = 0;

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
            &mut handle,
        )
    };
    let mut buf = [0u8; 512];
    let dir = if ok != 0 && !handle.is_null() {
        let len = unsafe { GetModuleFileNameA(handle, buf.as_mut_ptr(), buf.len() as u32) };
        if len > 0 && (len as usize) < buf.len() {
            // len excludes the NUL; buf is zero-initialised so buf[len] is 0.
            let raw = unsafe { CStr::from_bytes_with_nul(&buf[..len as usize + 1]) };
            log(format!(
                "our_module_dir: ok={ok} handle={:p} len={len} raw={:?}",
                handle,
                raw.map(|c| c.to_string_lossy())
            ));
            let path = raw
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default();
            PathBuf::from(path)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        } else {
            log("WARNING: GetModuleFileNameA failed; assuming cwd");
            PathBuf::from(".")
        }
    } else {
        log("WARNING: GetModuleHandleExA failed; assuming cwd");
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
// the line count stays per-image because each image writes its own lines.
static LOG_LINES: AtomicU32 = AtomicU32::new(0);
static TRUNCATED_LOGGED: AtomicBool = AtomicBool::new(false);
/// cfg budget generation last seen by this image. A HUD "reset counters" bumps
/// the generation; log() clears the line count and the exhausted flag, and the
/// dump path re-arms the tier budgets (check_budget_gen).
static LOG_GEN_SEEN: AtomicU32 = AtomicU32::new(u32::MAX);
static DUMP_GEN_SEEN: AtomicU32 = AtomicU32::new(u32::MAX);

/// Call tracing (map / omset_rt / vscbs / pscbs / present). Off by default: in a
/// 60 s run these outnumbered the constant-buffer dumps about 9:1 and spent the
/// whole line budget in the menu, leaving the in-game window empty. Set
/// FC3_TAA_VERBOSE=1 to trace them; the hex dumps are unaffected.
fn verbose() -> bool {
    cfg::verbose()
}

/// Whether Map/Unmap byte tracing is on. Off by default: Far Cry 3 Unmaps
/// textures constantly while streaming, and each such Unmap used to cost a
/// mutex pair plus a COM QueryInterface that always failed (a texture is not an
/// ID3D11Buffer), and the failure was never cached. Measured on the native
/// chain: hooks on = 7.7 FPS mean, Map/Unmap skipped = 127.1, no-proxy
/// baseline = 126.3. Set FC3_TAA_DUMP=1 to restore the dumps used to hunt
/// camera matrices.
fn dump_trace() -> bool {
    cfg::dump_trace()
}

/// Name of the DLL this instance was loaded as. The same crate ships as both
/// d3d11.dll and dxgi.dll, so two instances share one log file; without this
/// tag their output interleaves and cannot be attributed. Deliberately avoids
/// log() and our_module_dir() — both would re-enter this call.
static INST_TAG: OnceLock<String> = OnceLock::new();

fn inst_tag() -> &'static str {
    INST_TAG.get_or_init(|| {
        let mut handle: *mut c_void = std::ptr::null_mut();
        let ok = unsafe {
            GetModuleHandleExA(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                std::ptr::addr_of!(OUR_MARKER).cast(),
                &mut handle,
            )
        };
        let mut buf = [0u8; 512];
        if ok != 0 && !handle.is_null() {
            let len = unsafe { GetModuleFileNameA(handle, buf.as_mut_ptr(), buf.len() as u32) };
            if len > 0 && (len as usize) < buf.len() {
                if let Ok(raw) = unsafe { CStr::from_bytes_with_nul(&buf[..len as usize + 1]) } {
                    let p = PathBuf::from(raw.to_string_lossy().as_ref());
                    if let Some(name) = p.file_name() {
                        return name.to_string_lossy().into_owned();
                    }
                }
            }
        }
        "?".to_string()
    })
}

pub(crate) fn log(line: impl AsRef<str>) {
    let line = line.as_ref();
    // A HUD budget reset re-opens the line counter: "reset diagnostic counters
    // and start a fresh capture" applies to the log as well.
    let gen = cfg::budget_gen();
    if gen != LOG_GEN_SEEN.load(Ordering::Relaxed) {
        LOG_GEN_SEEN.store(gen, Ordering::Relaxed);
        LOG_LINES.store(0, Ordering::Relaxed);
        TRUNCATED_LOGGED.store(false, Ordering::Relaxed);
    }
    // Marker lines are exempt from the budget: they delimit the in-game window
    // and must survive a log that has already spent its lines.
    if !line.starts_with("taa: resolve") && !line.starts_with("### ") {
        let n = LOG_LINES.fetch_add(1, Ordering::Relaxed);
        if n >= cfg::log_budget() {
            // Say so once, past the cap, so a run is never silently silent.
            if !TRUNCATED_LOGGED.swap(true, Ordering::Relaxed) {
                let mut g = LOG.lock().unwrap();
                if let Some(f) = g.as_mut() {
                    let _ = writeln!(f, "### LOG BUDGET EXHAUSTED at {n} lines");
                }
            }
            return;
        }
    }
    let mut guard = LOG.lock().unwrap();
    if guard.is_none() {
        let path = PathBuf::from("C:/vibedev/fc3_taa/logs/proxy.log");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        *guard = OpenOptions::new().create(true).append(true).open(path).ok();
    }
    if let Some(f) = guard.as_mut() {
        // Milliseconds, not seconds. Whole-second resolution made every temporal
        // correlation inconclusive: a whole frame's worth of buffer writes collapsed
        // into one timestamp, so "written by the same call" was indistinguishable
        // from "written at the same time".
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "[{t}] [{}] {line}", inst_tag());
    }
}

fn init(first_call: &str) {
    INIT.call_once(|| {
        let dir = our_module_dir();
        log(format!(
            "taaproxy loaded; first export call: {first_call}; module dir: {}",
            dir.display()
        ));
        // Settings come from the shared cfg section, which seeds itself from the
        // FC3_TAA_* environment on first touch (same variables, same defaults as
        // before). The budget atomics below are remaining-count counters; they seed
        // from the cfg values and re-arm when the HUD bumps the budget generation.
        cfg::ensure_initialised();
        LOG_GEN_SEEN.store(cfg::budget_gen(), Ordering::Relaxed);
        reseed_dump_budgets("startup");
        spawn_marker_thread();
    });
}

#[derive(Clone, Copy)]
struct Ptr(*mut c_void);
unsafe impl Send for Ptr {}
unsafe impl Sync for Ptr {}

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

// ---------------------------------------------------------------------------
// Stage 2a: in-place vtable hooks (discovery logging only, no jitter yet).
// ---------------------------------------------------------------------------

pub(crate) static DEVICE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SWAPCHAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static ORIG_MAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_UNMAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_OMSET_RT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_OMSET_RTUAV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_VIEWPORTS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_UPDATE_SUBRES: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PSCB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_VSCB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_SC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static FACTORY_HOOKED: AtomicU32 = AtomicU32::new(0);
// vtable of a swapchain whose Present slot is already hooked — swapchains of one
// class share a vtable, so re-hooking it would overwrite ORIG_PRESENT with the
// thunk itself (infinite recursion). The SC_VTABLE guard + the hook_slot re-hook
// guard below together make double-hooking impossible.
static SC_VTABLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) static LAST_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static FRAME_COUNT: AtomicU32 = AtomicU32::new(0);
static CTX_HOOKED: AtomicU32 = AtomicU32::new(0);
static DEV_HOOKED: AtomicU32 = AtomicU32::new(0);
static SC_HOOKED: AtomicU32 = AtomicU32::new(0);
static ORIG_CREATE_TEX2D: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
// [dsv2] discovery hooks for the native depth-read investigation: the game never
// calls OMSetRenderTargets on the hooked immediate context, so we log every DSV
// the device creates and observation-hook every context it hands out.
static ORIG_CREATE_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_DEFERRED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_GET_IMM_CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OBS_SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static DSVCREATE_LOGGED: AtomicU32 = AtomicU32::new(0);
static GETIMM_LOGGED: AtomicU32 = AtomicU32::new(0);
static DEFERRED_LOGGED: AtomicU32 = AtomicU32::new(0);
static OMSET_NONULL_LOGGED: AtomicU32 = AtomicU32::new(0);
static OMSET_NULL_LOGGED: AtomicU32 = AtomicU32::new(0);
static PSCB_BUDGET: AtomicU32 = AtomicU32::new(5000);
static VSCB_BUDGET: AtomicU32 = AtomicU32::new(5000);
// Map lines are logged once each; the menu run produced 12.9M of them (1.27 GB
// log). The map_info record stays unconditional, only the log line is budgeted.
static MAP_LOG_BUDGET: AtomicU32 = AtomicU32::new(50000);
// Per-resource Map record: res -> (data ptr, map type). Replaces the old global
// LAST_MAP_PTR, which misattributed Unmaps when Maps were interleaved.
#[derive(Clone, Copy)]
struct MapRec {
    data: Ptr,
    map_type: u32,
}
unsafe impl Send for MapRec {}
unsafe impl Sync for MapRec {}
static MAP_INFO: OnceLock<Mutex<std::collections::HashMap<usize, MapRec>>> = OnceLock::new();
fn map_info() -> &'static Mutex<std::collections::HashMap<usize, MapRec>> {
    MAP_INFO.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
// Constant-buffer resources observed in PSSetConstantBuffers or
// VSSetConstantBuffers. Verified via join_pscb_unmap.py: every pscb cb pointer
// intersects a type=4 (WRITE_DISCARD) Map/Unmap res — these buffers are the
// camera/matrix upload path. View/projection matrices are typically bound to
// the VS (slot 7), so VS-bound CBs are tracked here too.
static CB_SEEN: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
fn cb_seen() -> &'static Mutex<std::collections::HashSet<usize>> {
    CB_SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Has this resource ever been bound to a shader stage we hook?
///
/// The camera decode finds roughly twenty buffers per frame carrying camera-shaped data,
/// and they are not all the same camera — probes, and more than one projection at the
/// camera's own position. A resource that was bound at VSSetConstantBuffers or
/// PSSetConstantBuffers is one the driver actually consumed for a draw, which separates
/// the camera the game rendered with from ones it merely uploaded.
pub fn res_bound_at_stage(res: usize) -> bool {
    cb_seen().lock().map_or(false, |g| g.contains(&res))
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

fn cb_note_bind(res: usize) {
    if let Ok(mut g) = cb_bind_frame().lock() {
        g.insert(res, unsafe { crate::camera::frame_index() });
    }
}

/// The frame this resource was last bound at a hooked stage, if ever.
pub fn res_bound_frame(res: usize) -> Option<u32> {
    cb_bind_frame().lock().map_or(None, |g| g.get(&res).copied())
}
// Per-res hex-dump budget for CB uploads (content changes every frame; caps log size).
static CB_DUMP_COUNT: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
fn cb_dump_count() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    CB_DUMP_COUNT.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
// Each dump is a 1 KB hex string, so this dominates log volume on its own.
// Raised from 400: types 2/4/5 are all dumped now, and 400 dumps ran out before
// a gameplay frame's geometry passes were covered.
static CB_DUMP_TOTAL: AtomicU32 = AtomicU32::new(8000);
/// Separate reserve for the widened set — buffers CB-sized but never seen bound at a
/// hooked stage. Kept apart from CB_DUMP_TOTAL so the known CBs cannot starve it.
static CAND_DUMP_TOTAL: AtomicU32 = AtomicU32::new(6000);
/// Dumps permitted before the operator presses F10, so startup and resize constant
/// buffers — where the projection matrix is written — are not skipped by the gate.
static EARLY_DUMP_TOTAL: AtomicU32 = AtomicU32::new(4000);
/// Bitmask of map types observed reaching a CB-shaped buffer, logged once per type so a
/// run reveals the real distribution instead of leaving it to assumption.
static MAP_TYPE_SEEN: AtomicU32 = AtomicU32::new(0);
/// Reserve for promoted ("hot") buffers — those already seen carrying matrix structure.
static HOT_DUMP_TOTAL: AtomicU32 = AtomicU32::new(20000);
/// UpdateSubresource dumps per destination resource. At 8 the per-frame camera
/// update of a long-lived CB is visible only for its first eight uploads, which all
/// land during load; a gameplay capture then sees no CB uploads whatsoever.
static USR_DUMP_PER_RES: AtomicU32 = AtomicU32::new(8);
/// Seed (or re-seed) the remaining-count dump budgets from the shared cfg.
/// Called at startup and whenever the HUD bumps the budget generation — the
/// "reset diagnostic counters and start a fresh capture" half of a budget change.
fn reseed_dump_budgets(why: &str) {
    CB_DUMP_TOTAL.store(cfg::cb_budget(), Ordering::Relaxed);
    CAND_DUMP_TOTAL.store(cfg::cand_budget(), Ordering::Relaxed);
    EARLY_DUMP_TOTAL.store(cfg::early_budget(), Ordering::Relaxed);
    HOT_DUMP_TOTAL.store(cfg::hot_budget(), Ordering::Relaxed);
    USR_DUMP_PER_RES.store(cfg::usr_budget(), Ordering::Relaxed);
    log(format!(
        "diag: dump budgets ({why}) cb={} cand={} early={} hot={} usr={}",
        cfg::cb_budget(),
        cfg::cand_budget(),
        cfg::early_budget(),
        cfg::hot_budget(),
        cfg::usr_budget()
    ));
}

/// The HUD (dxgi.dll image) can change dump budgets and reset the counters; this
/// image consumes them from its own atomics. Watch the generation and re-arm on
/// change. Cheap: one volatile word read per dump decision.
fn check_budget_gen() {
    let g = cfg::budget_gen();
    if g != DUMP_GEN_SEEN.load(Ordering::Relaxed) {
        DUMP_GEN_SEEN.store(g, Ordering::Relaxed);
        reseed_dump_budgets("hud reset");
    }
}

/// Resources promoted to hot. Promotion is what redirects the dump budget away from
/// one-shot buffers toward the few that can actually hold a camera matrix.
static MATRIX_RES: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

fn matrix_res() -> &'static Mutex<HashSet<usize>> {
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

unsafe fn fnv1a(ptr: *const u8, n: usize) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut i = 0;
    while i < n {
        h ^= *ptr.add(i) as u64;
        h = h.wrapping_mul(0x100000001b3);
        i += 1;
    }
    h
}

/// True when this resource has now repeated the same bytes STATIC_REPEAT_LIMIT times
/// in a row. Any change resets the run, so a buffer that alternates keeps dumping.
fn repeat_static(res: usize, sig: u64) -> bool {
    let mut run = cb_static_run().lock().unwrap();
    let entry = run.entry(res).or_insert((sig, 0));
    if entry.0 == sig {
        entry.1 += 1;
    } else {
        entry.0 = sig;
        entry.1 = 0;
    }
    entry.1 >= STATIC_REPEAT_LIMIT
}

fn log_once_static_suppressed(res: usize) {
    let mut seen = CB_SUPPRESSED_LOGGED.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    if seen.insert(res) {
        log(format!(
            "diag: res=0x{:x} suppressed after {} identical payloads",
            res, STATIC_REPEAT_LIMIT
        ));
    }
}

/// True when any 4x4 window in the buffer carries view or projection structure.
/// Deliberately permissive: this decides only whether to keep *sampling* a buffer, not
/// whether a candidate is genuine, so a false positive costs budget instead of hiding
/// a matrix — the failure mode that made earlier runs unreadable.
unsafe fn looks_like_matrix(ptr: *const u8, n: usize) -> bool {
    let mut f = [0f32; 16];
    let mut off = 0usize;
    while off + 64 <= n {
        for i in 0..16 {
            f[i] = *(ptr.add(off + i * 4) as *const f32);
        }
        if f.iter().all(|v| v.is_finite() && v.abs() <= 1e6) {
            let rows = [[f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]];
            let mut ortho = true;
            for r in 0..3 {
                let s = rows[r][0] * rows[r][0] + rows[r][1] * rows[r][1] + rows[r][2] * rows[r][2];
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
            if ortho && f[12] == 0.0 && f[13] == 0.0 && f[14] == 0.0 && f[15] == 1.0 {
                if (0..12).any(|k| f[k].abs() > 1e-3) {
                    return true;
                }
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
/// Constant-buffer dumps only begin once the operator presses F10. The menu
/// consumed an entire dump budget before the world loaded, so the in-game
/// window — the only region where the camera actually moves — was sampled zero
/// times. Gating on the marker spends the budget on gameplay instead. Set
/// FC3_TAA_DUMPGATE=0 to sample from startup regardless.
static DUMP_OPEN: AtomicBool = AtomicBool::new(false);

fn dump_gate_enabled() -> bool {
    cfg::dump_gate()
}
// Per-dst-resource UpdateSubresource dump budget.
static USR_BUDGET: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
fn usr_budget() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    USR_BUDGET.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
// State-changing calls (viewports, OMSetRenderTargets) were logged on every
// change, but the game alternates between a large set of configs, so "changed"
// fired thousands of times a second and produced a 1 GB log that buried the CB
// dumps. Logging each distinct config once instead keeps every transition that
// matters and drops the repeats.
static SEEN_VP: OnceLock<Mutex<std::collections::HashSet<([u32; 24], u32)>>> = OnceLock::new();
static SEEN_DSV: OnceLock<Mutex<std::collections::HashSet<(usize, u32)>>> = OnceLock::new();
const SEEN_MAX: usize = 8192;
fn seen_vp(key: ([u32; 24], u32)) -> bool {
    let set = SEEN_VP.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let mut s = set.lock().unwrap();
    if s.len() >= SEEN_MAX {
        return false;
    }
    s.insert(key)
}
fn seen_dsv(key: (usize, u32)) -> bool {
    let set = SEEN_DSV.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let mut s = set.lock().unwrap();
    if s.len() >= SEEN_MAX {
        return false;
    }
    s.insert(key)
}
// Last (start_slot, cb_ptr) pair for PSSetConstantBuffers dedup.
static LAST_PSCB: Mutex<Option<(u32, usize)>> = Mutex::new(None);
// Last (start_slot, cb_ptr) pair for VSSetConstantBuffers dedup.
static LAST_VSCB: Mutex<Option<(u32, usize)>> = Mutex::new(None);

// Return types follow um/d3d11.h exactly: Map returns HRESULT (8693) and every
// method below it that we hook returns void — Unmap (8707),
// PSSetConstantBuffers (8715), OMSetRenderTargets (8878),
// OMSetRenderTargetsAndUnorderedAccessViews (8888), RSSetViewports (8978),
// UpdateSubresource (9022). Declaring these as HRESULT does not break stdcall
// cleanup, so it cannot cause stack drift, but it misstates the COM ABI.
type MapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut *mut c_void) -> HRESULT;
type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
type OmSetRtFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
type OmSetRtUavFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void, u32, u32, *const *mut c_void, *const u32);
type SetViewportsFn = unsafe extern "system" fn(*mut c_void, u32, *const f32);
type UpdateSubresFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const c_void, *const u8, u32, u32);
type PscbFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;

fn hexn(p: *const u8, n: usize) -> String {
    if p.is_null() {
        return "<null>".to_string();
    }
    let bytes = unsafe { std::slice::from_raw_parts(p, n) };
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join("")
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
    data1: 0x48570b85,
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

// --- draw-time constant-buffer readback -------------------------------------
// Map/Unmap and UpdateSubresource only show what the CPU last *uploaded*. A
// buffer whose contents the game changes by some other route is invisible to
// both, which is exactly the gap the camera view matrix fell into. Reading the
// CB the shader is actually bound to closes that gap: it sees the bytes the
// vertex shader receives, whatever produced them.
const DEV_CREATE_BUFFER: usize = 3;
const CTX_MAP: usize = 14;
const CTX_COPY_RESOURCE: usize = 47;
const CTX_UNMAP: usize = 15;
const USAGE_STAGING: u32 = 3;
const CPU_ACCESS_READ: u32 = 0x0002_0000;
const MAP_READ: u32 = 1;
/// d3d11.h:1283 D3D11_MAP_FLAG_DO_NOT_WAIT. A flag OR'd into the map type, not a type
/// of its own, so it has to be masked off before comparing against D3D11_MAP values.
const D3D11_MAP_DO_NOT_WAIT: u32 = 0x0010_0000;
/// One-shot log for a camera-shaped buffer that arrived through a read-only mapping.
static READMAP_LOGGED: AtomicBool = AtomicBool::new(false);

type CreateBufferFn =
    unsafe extern "system" fn(*mut c_void, *const BufferDesc, *const c_void, *mut *mut c_void) -> HRESULT;
type CopyResourceFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);
/// For a buffer, only pData is meaningful; row/depth pitch belong to textures.
#[repr(C)]
struct MappedBuf {
    data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

/// Last CB bound to each VS and PS slot. Written by the two SetConstantBuffers
/// thunks and read back once per frame at Present.
static VS_CB_SLOTS: [AtomicPtr<c_void>; 16] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 16];
static PS_CB_SLOTS: [AtomicPtr<c_void>; 16] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 16];
/// Reads taken from inside a SetConstantBuffers hook during the current burst.
/// Bind time is the only moment the world's own CBs are known to be bound, and
/// at Present the game has already moved on to UI buffers — every one of which
/// read back as all zeros.
static CBREAD_HOOK_READS: AtomicU32 = AtomicU32::new(0);
/// Monotonic readback counter, stamped on every logged payload as `seq=`.
///
/// `frame=` alone cannot order reads: `camera::frame_index()` is advanced by Present and
/// stalled at 9933 for a whole 715-second run, which left 1914 readbacks carrying only
/// two distinct stamps. `seq=` is a plain local counter, so the reads stay orderable and
/// their spacing measurable even when that counter does not move.
static CBREAD_SEQ: AtomicU32 = AtomicU32::new(0);
/// Hard ceiling on reads per burst. The binding constraint used to be this: the
/// world binds six slots on each stage, so a count-based cap was exhausted inside
/// a couple of frames and the burst never spanned enough frames to show a matrix
/// changing. Rate limiting (below) now spreads the reads; this only bounds damage.
/// Hard ceiling on reads per burst. A menu-phase run burns the whole allowance before
/// the world loads, which leaves an in-world run sampling nothing — so it is settable
/// rather than fixed.
fn cbread_hook_max() -> u32 {
    cfg::cbread_max()
}
/// Minimum milliseconds between two reads. Map(READ) forces a GPU sync, so the
/// throttle, not the count, is what keeps the cost sane. At the world's ~5 FPS a
/// 120 ms gap lands roughly one read per frame, which is exactly what spotting a
/// per-frame camera matrix needs.
static CBREAD_MIN_GAP_MS: AtomicU64 = AtomicU64::new(120);
/// Wall-clock ms of the last read, per dedup key. Keyed per slot rather than
/// globally: the world binds a dozen buffers per frame, so a single global
/// throttle would sample whichever slot happened to bind first and almost never
/// revisit the one carrying the camera. Keys are 256+slot (VS) and 512+slot (PS),
/// so 1024 entries cover both ranges with room to spare.
static CBREAD_SLOT_LAST_MS: [AtomicU64; 1024] =
    [const { AtomicU64::new(0) }; 1024];

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// True when this slot has not been read within the minimum gap.
fn cbread_throttle_ok(key: usize) -> bool {
    let gap = CBREAD_MIN_GAP_MS.load(Ordering::Relaxed);
    let now = now_ms();
    let cell = CBREAD_SLOT_LAST_MS.get(key % 1024);
    let last = match cell {
        Some(c) => c.load(Ordering::Relaxed),
        None => return true,
    };
    if now.saturating_sub(last) < gap {
        return false;
    }
    if let Some(c) = cell {
        c.store(now, Ordering::Relaxed);
    }
    true
}

/// Frames left to sample. Map(READ) forces a GPU sync, so this is deliberately
/// small — enough to see per-frame change, not enough to cost framerate.
static CBREAD_FRAMES: AtomicU32 = AtomicU32::new(0);
/// Enough frames to see whether a CB changes every frame and to accumulate real
/// camera motion, few enough that the forced GPU syncs do not dominate the run.
/// Per-slot dedup keeps the log small even when every frame differs.
static CBREAD_SAMPLE_FRAMES: u32 = 120;
/// One CPU-readable staging buffer, resized on demand.
static CBREAD_STAGING: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CBREAD_STAGING_SIZE: AtomicU32 = AtomicU32::new(0);
/// Which F10 press armed the current burst, so log lines say which burst they
/// belong to.
static CBREAD_BURST: AtomicU32 = AtomicU32::new(0);
/// Last logged payload per CB slot, so an unchanged buffer is logged once
/// instead of once per frame. Index 0..15 = VS slots, 16..31 = PS slots.
/// Last logged payload per dedup key, so an unchanged buffer is logged once
/// instead of once per frame. A map, not a fixed array: the key used to be a
/// slot index, and a caller that passed a resource pointer instead indexed far
/// past the table and took an access violation in the game's render thread.
static CBREAD_LAST: OnceLock<Mutex<std::collections::HashMap<usize, u64>>> = OnceLock::new();

fn cbread_last() -> &'static Mutex<std::collections::HashMap<usize, u64>> {
    CBREAD_LAST.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Handing the constant-buffer slot table from the d3d11 copy of this crate to
/// the dxgi copy, which is the one that sees Present.
///
/// They are separate loaded images with separate statics. SetConstantBuffers
/// runs in the d3d11 copy, so only it ever has CB pointers; Present runs in the
/// dxgi copy, which found an empty table and skipped every CB — hence zero
/// readback lines ever, despite the burst arming correctly.
///
/// A named file mapping was tried first and does not work here: both copies ask
/// for the byte-identical name inside the same process and OpenFileMappingW
/// still returns ERROR_FILE_NOT_FOUND. A small binary file sidesteps the name
/// lookup entirely, and because both sides only touch it while the F10 burst is
/// armed, the I/O stays bounded to the burst rather than every frame.
///
/// Bind-time readback is live, not deferred to Present: the two SetConstantBuffers
/// thunks call `readback_cb` directly (thunk_vscb / thunk_pscb). This paragraph used to
/// claim the readback stays at Present because copying from inside the hook re-entered
/// the context and faulted; that is no longer true and the logs disprove it — several
/// runs carry thousands of successful `hook vsslot`/`hook psslot` reads with no fault.
/// The Present-side pass still exists and is kept as a cross-check, but it reads
/// whatever was bound last, which is UI buffers.
const CBSLOTS_PATH: &str = "C:/vibedev/fc3_taa/logs/cbslots.bin";
const CBSLOTS_MAGIC: usize = 0x43425331; // "CBS1"
/// magic, dev, ctx, then 16 VS pointers and 16 PS pointers.
// Trailing 4 bytes hold the PID of the image that wrote the table. The file outlives
// the process, and a reader that trusted it would hand CopyResource and Map pointers
// belonging to a dead process — which is what ended two CBCAN runs about a second
// after the dump gate opened. Growing the record also rejects old 140-byte files on
// the length check alone.
const CBSLOTS_PID_OFF: usize = 4 + 2 * 4 + 32 * 4;
const CBSLOTS_SIZE: usize = CBSLOTS_PID_OFF + 4;

/// The CB slot table serialises pointers as u32. That is lossless only on the i686
/// target this crate ships as; a 64-bit build would silently truncate every pointer it
/// publishes and hand the other image a set of addresses that mean nothing. Fail at
/// compile time rather than debugging it as garbage pointers at runtime.
const _: () = assert!(std::mem::size_of::<usize>() == 4);

fn cbslots_write(
    dev: *mut c_void,
    ctx: *mut c_void,
    vs: &[AtomicPtr<c_void>],
    ps: &[AtomicPtr<c_void>],
) {
    let mut b = vec![0u8; CBSLOTS_SIZE];
    let mut w = |off: usize, v: u32| {
        let n = v.to_le_bytes();
        b[off..off + 4].copy_from_slice(&n);
    };
    w(0, CBSLOTS_MAGIC as u32);
    w(4, dev as usize as u32);
    w(8, ctx as usize as u32);
    for i in 0..16 {
        w(12 + i * 4, vs[i].load(Ordering::Relaxed) as usize as u32);
    }
    for i in 0..16 {
        w(12 + 64 + i * 4, ps[i].load(Ordering::Relaxed) as usize as u32);
    }
    w(CBSLOTS_PID_OFF, std::process::id());
    let _ = std::fs::write(CBSLOTS_PATH, b);
}

/// Read the table the d3d11 copy last published. None when the file is absent,
/// short, or not ours, so the caller falls back to its own (empty) table.
fn cbslots_read() -> Option<(*mut c_void, *mut c_void, [*mut c_void; 16], [*mut c_void; 16])> {
    let b = std::fs::read(CBSLOTS_PATH).ok()?;
    if b.len() < CBSLOTS_SIZE {
        return None;
    }
    let g = |off: usize| u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]) as usize;
    if g(0) != CBSLOTS_MAGIC {
        return None;
    }
    // Both copies of the crate live in this process, so the writer's PID must be ours.
    // A table from an earlier run passes the magic and length checks and would otherwise
    // hand this process pointers into memory it no longer owns.
    if g(CBSLOTS_PID_OFF) != std::process::id() as usize {
        return None;
    }
    let mut vs = [std::ptr::null_mut(); 16];
    let mut ps = [std::ptr::null_mut(); 16];
    for i in 0..16 {
        vs[i] = g(12 + i * 4) as *mut c_void;
    }
    for i in 0..16 {
        ps[i] = g(12 + 64 + i * 4) as *mut c_void;
    }
    Some((g(4) as *mut c_void, g(8) as *mut c_void, vs, ps))
}

fn cbread_enabled() -> bool {
    cfg::cbread()
}

/// Dense per-frame constant-buffer scan.
///
/// The throttled CBREAD path allows roughly one read per fourteen frames at 120 FPS
/// (CBREAD_MIN_GAP_MS=120 against an 8.3 ms frame), which is far too sparse to answer
/// "does any bound buffer decode as a camera, every frame". This mode drops the
/// throttle for a bounded window so every bind is read and logged, and
/// tools/camdecode.py decodes the payloads offline. Every read is still a forced GPU
/// sync, so the window is fixed-length rather than open-ended.
fn cbcscan_enabled() -> bool {
    cfg::cbcan()
}

fn cbcan_binds() -> u32 {
    cfg::cbcan_binds()
}

fn cbcan_window_ms() -> u64 {
    cfg::cbcan_ms()
}

static CBCAN_CLOSED: AtomicBool = AtomicBool::new(false);
/// Reads taken while the dense window is open, so a negative result is attributable.
static CBCAN_READS: AtomicU32 = AtomicU32::new(0);
/// Hook-site calls seen while the window is open. Both the VS and the PS site ask the
/// gate for the same bind, so this runs about twice per bind; it is a bound, not a count.
static CBCAN_BINDS: AtomicU32 = AtomicU32::new(0);
static CBCAN_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
static CBCAN_OPENED_MS: AtomicU64 = AtomicU64::new(0);

/// True while the dense scan window is open. The window opens on the first hook-site
/// call after the dump gate armed and closes on a bind budget or a wall-clock deadline,
/// whichever lands first.
///
/// It used to close on `camera::frame_index()`, which Present advances through
/// `advance_frame()`. That counter stalled at 9933 for a whole 715-second run, so the
/// window never closed and the throttle was silently off: 1914 readbacks in half a
/// second, every one a forced GPU sync. A window has to be bounded by something that
/// cannot stall, so it is bounded here by a local bind counter and the clock instead.
/// `frame_index()` is still logged on both edges, because a stalled counter is itself
/// worth seeing and the old design hid it.
fn cbcan_gate() -> bool {
    if !cbcscan_enabled() || CBCAN_CLOSED.load(Ordering::Relaxed) {
        return false;
    }
    let binds = CBCAN_BINDS.fetch_add(1, Ordering::Relaxed);
    let now = now_ms();
    if binds == 0 {
        CBCAN_OPENED_MS.store(now, Ordering::Relaxed);
        CBCAN_DEADLINE_MS.store(now + cbcan_window_ms(), Ordering::Relaxed);
        log(format!(
            "taa: [cbcan] window open for {} binds / {} ms at frame={}",
            cbcan_binds(),
            cbcan_window_ms(),
            unsafe { camera::frame_index() }
        ));
    }
    let budget = cbcan_binds();
    if binds >= budget || now >= CBCAN_DEADLINE_MS.load(Ordering::Relaxed) {
        if !CBCAN_CLOSED.swap(true, Ordering::Relaxed) {
            let reason = if binds >= budget { "binds" } else { "deadline" };
            log(format!(
                "taa: [cbcan] window closed after {} binds / {} ms at frame={} reads={} reason={reason}",
                binds,
                now - CBCAN_OPENED_MS.load(Ordering::Relaxed),
                unsafe { camera::frame_index() },
                CBCAN_READS.load(Ordering::Relaxed)
            ));
        }
        return false;
    }
    true
}

/// Bisect switch for the framerate regression: load and forward the proxy but
/// install no vtable hooks at all. Separates "a hooked call is expensive" from
/// "the proxy's mere presence is expensive", which reading the code could not.
fn nohooks() -> bool {
    std::env::var("FC3_TAA_NOHOOKS").map(|v| v == "1").unwrap_or(false)
}

/// Comma-separated hook names to leave uninstalled, e.g.
/// `FC3_TAA_SKIP_HOOKS=VSSetConstantBuffers,PSSetConstantBuffers`. Used to bisect
/// the framerate regression one hook group at a time: NOHOOKS=1 proved the hooks
/// are the cost, this narrows it to which.
fn hook_skipped(name: &str) -> bool {
    static SKIP: OnceLock<String> = OnceLock::new();
    let s = SKIP.get_or_init(|| std::env::var("FC3_TAA_SKIP_HOOKS").unwrap_or_default());
    if s.is_empty() {
        return false;
    }
    // Exact match, not substring: `Map` must not also skip `Unmap`, or a
    // bisect that names one silently drops both.
    s.split(',').any(|n| !n.trim().is_empty() && name.trim() == n.trim())
}

/// Copy `cb` into the staging buffer and log its bytes. Returns false if any
/// step failed; the caller has already checked that CopyResource returns void
/// and therefore proves nothing on its own, so the mapped bytes are the evidence.
unsafe fn readback_cb(
    dev: *mut c_void,
    ctx: *mut c_void,
    cb: *mut c_void,
    label: &str,
    dedup_key: Option<usize>,
) -> bool {
    let Some(width) = res_byte_width(cb) else {
        log(format!("taa: [cbread] {label} res_byte_width unknown — skipped"));
        return false;
    };
    // CopyResource copies the resource's whole ByteWidth, so the staging buffer
    // must be at least that large. Clamping the width without clamping the copy
    // would write past the end of an undersized buffer, so anything bigger than
    // the readback cap is refused instead.
    const CBREAD_MAX_BYTES: u32 = 4096;
    if width > CBREAD_MAX_BYTES {
        log(format!(
            "taa: [cbread] {label} res_byte_width={width} exceeds {CBREAD_MAX_BYTES} — skipped"
        ));
        return false;
    }
    if CBREAD_STAGING_SIZE.load(Ordering::Relaxed) < width {
        let old = CBREAD_STAGING.swap(std::ptr::null_mut(), Ordering::Relaxed);
        if !old.is_null() {
            taa::release(old);
        }
        let desc = BufferDesc {
            byte_width: width,
            usage: USAGE_STAGING,
            bind_flags: 0,
            cpu_access_flags: CPU_ACCESS_READ,
            misc_flags: 0,
            structure_byte_stride: 0,
        };
        let fbuf: CreateBufferFn = std::mem::transmute(*taa::vt(dev).add(DEV_CREATE_BUFFER));
        let mut staging = std::ptr::null_mut();
        let hr = fbuf(dev, &desc, std::ptr::null_mut(), &mut staging);
        log(format!(
            "taa: [cbread] CreateBuffer(staging {} bytes cpu={:#x}) hr={}",
            width, desc.cpu_access_flags, hr
        ));
        if hr != 0 || staging.is_null() {
            CBREAD_STAGING.store(std::ptr::null_mut(), Ordering::Relaxed);
            return false;
        }
        CBREAD_STAGING.store(staging, Ordering::Relaxed);
        CBREAD_STAGING_SIZE.store(width, Ordering::Relaxed);
    }
    let staging = CBREAD_STAGING.load(Ordering::Relaxed);
    let v = taa::vt(ctx);
    // Map(READ) on a staging buffer is a full sync point, so wall time across the copy
    // and the map is the real cost of one readback. The camera work's next phase is a
    // cost measurement and this is where that number comes from.
    let t0 = now_ms();
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    f_copy(ctx, staging, cb);

    let mut mb = MappedBuf {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));
    let hr = f_map(ctx, staging, 0, MAP_READ, 0, &mut mb.data as *mut *mut c_void);
    if hr != 0 || mb.data.is_null() {
        log(format!("taa: [cbread] {label} Map(READ) failed hr={hr} — CopyResource into a CPU-readable buffer may be rejected"));
        return false;
    }
    let elapsed = now_ms().saturating_sub(t0);
    let n = width as usize;
    // Log a slot only when its bytes actually differ from the last logged payload.
    // A buffer that never changes is noise; a buffer that changes every frame is
    // the per-frame camera candidate, and that is what we are looking for.
    let h = fnv1a(mb.data as *const u8, n);
    let changed = match dedup_key {
        Some(k) => {
            let mut m = match cbread_last().lock() {
                Ok(g) => g,
                Err(_) => return true,
            };
            let e = m.entry(k).or_insert(0);
            let old = *e;
            *e = h;
            old != h
        }
        None => true,
    };
    if changed {
        let hex = hexn(mb.data as *const u8, n);
        // frame= says which frame this bind belongs to. Without it a readback cannot be
        // tied to the image it was taken for, which is the actual question. seq= orders
        // the reads independently, because frame= can stall.
        let fr = unsafe { camera::frame_index() };
        let seq = CBREAD_SEQ.fetch_add(1, Ordering::Relaxed);
        log(format!(
            "taa: [cbread] {label} frame={fr} seq={seq} ms={elapsed} bytes={n} hex={hex}"
        ));
    }
    f_unmap(ctx, staging, 0);
    true
}

// um/d3d11.h:1333 D3D11_BOX — field order as laid out in memory.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct D3D11Box {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

// ByteWidth per resource, so repeated dumps of the same buffer do not re-QI.
static RES_SIZE: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
// Resources whose size we could not establish. The dump is skipped each time;
// this keeps that visible in the log without repeating a line per frame.
static NO_SIZE_LOGGED: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();

/// Exact readable byte count for a mapped D3D11 buffer. None when the resource is
/// not a buffer (textures carry no ByteWidth) or the QI/GetDesc fails — callers
/// must then skip the dump rather than guess a length.
unsafe fn res_byte_width(res: *mut c_void) -> Option<u32> {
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
        f(buf, &mut d);
        taa::release(buf);
        d.byte_width
    };
    RES_SIZE
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .ok()?
        .insert(key, width);
    if width == 0 {
        None
    } else {
        Some(width)
    }
}

/// Byte count the caller's source array must hold for an UpdateSubresource,
/// derived from the box extents and row pitch (d3d11.h UpdateSubresource layout:
/// `depth` slices of `rows` rows, row_pitch bytes each). None when the box is
/// null (whole subresource, extents unknown), the row pitch is zero (tightly
/// packed, pixel size unknown), or the extents are empty.
///
/// A null box is recoverable for buffers: the whole subresource is copied
/// tightly packed, so the source array is exactly ByteWidth long. That case is
/// handled by the caller via res_byte_width, not here — the box alone cannot
/// tell us the element size.
fn subresource_byte_bound(p_dst_box: *const c_void, row_pitch: u32) -> Option<usize> {
    if p_dst_box.is_null() || row_pitch == 0 {
        return None;
    }
    let b = unsafe { *(p_dst_box as *const D3D11Box) };
    // D3D11_BOX right/bottom/back are EXCLUSIVE, not inclusive: MSDN states "the values
    // for right, bottom, and back are each one pixel past the end of the pixels that are
    // included in the box region". The +1 here therefore overestimated by a row and a
    // depth slice, and this value sizes a slice built straight from p_src_data — so it
    // could read past the caller's array.
    let rows = b.bottom.saturating_sub(b.top);
    let depth = b.back.saturating_sub(b.front);
    if rows == 0 || depth == 0 {
        return None;
    }
    let n = (row_pitch as usize)
        .saturating_mul(rows as usize)
        .saturating_mul(depth as usize);
    if n == 0 {
        return None;
    }
    Some(n)
}

/// Logs `why` once per resource and reports false, so a skipped dump stays
/// visible without printing per frame.
fn log_no_size_once(res: usize, why: &str) -> bool {
    let mut seen = NO_SIZE_LOGGED
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap();
    if seen.contains(&res) {
        return false;
    }
    seen.insert(res);
    log(format!("diag: {why} res={res:#x} — hex dump skipped"));
    true
}

/// Patch one vtable slot to `new_fn`, keeping the previous pointer in `orig`.
///
/// Returns true only when the slot is confirmed to hold `new_fn` afterwards, so a
/// failed VirtualProtect or a write that did not stick can never leave a caller's
/// "already hooked" guard set — which would permanently block a retry. The page
/// protection is restored on every exit path.
unsafe fn hook_slot(
    name: &str,
    obj: *mut c_void,
    slot: usize,
    new_fn: *mut c_void,
    orig: &AtomicPtr<c_void>,
) -> bool {
    if nohooks() || hook_skipped(name) {
        log(format!("hook {name}: skipped (NOHOOKS={} SKIP={:?})", nohooks(), hook_skipped(name)));
        return false;
    }
    if obj.is_null() {
        log(format!("hook {name}: null object"));
        return false;
    }
    let vtable = *(obj as *mut *mut c_void);
    if vtable.is_null() {
        log(format!("hook {name}: null vtable"));
        return false;
    }
    let slot_addr = (vtable as *mut *mut c_void).add(slot);
    let mut old_prot: u32 = 0;
    if VirtualProtect(slot_addr as *mut c_void, 4, PAGE_EXECUTE_READWRITE, &mut old_prot) == 0 {
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
        log(format!("hook {name}: VirtualProtect failed err={err}"));
        return false;
    }
    let mut p2: u32 = 0;
    let old = *slot_addr;
    if old == new_fn {
        // Already hooked (shared vtable, second object): do NOT overwrite orig,
        // which would replace the real function with our thunk and recurse.
        let restored = VirtualProtect(slot_addr as *mut c_void, 4, old_prot, &mut p2);
        log(format!(
            "hook {name} slot={slot}: already hooked on vtable={vtable:p}, skipping (prot_restored={})",
            restored != 0
        ));
        // The slot does hold our thunk, so callers may still set their guard.
        return true;
    }
    *slot_addr = new_fn;
    if *slot_addr != new_fn {
        *slot_addr = old;
        VirtualProtect(slot_addr as *mut c_void, 4, old_prot, &mut p2);
        log(format!("hook {name} slot={slot}: write did not stick, rolled back"));
        return false;
    }
    let restored = VirtualProtect(slot_addr as *mut c_void, 4, old_prot, &mut p2);
    if restored == 0 {
        log(format!("hook {name} slot={slot}: could not restore page protection"));
    }
    orig.store(old, Ordering::Relaxed);
    log(format!(
        "hook {name} slot={slot} obj={:p} vtable={:p} old={:p}",
        obj, vtable, old
    ));
    true
}

unsafe extern "system" fn thunk_map(
    this: *mut c_void,
    p_resource: *mut c_void,
    sub_resource: u32,
    map_type: u32,
    map_flags: u32,
    pp_data: *mut *mut c_void,
) -> HRESULT {
    let f: MapFn = std::mem::transmute(ORIG_MAP.load(Ordering::Relaxed));
    let hr = f(this, p_resource, sub_resource, map_type, map_flags, pp_data);
    // Unmap needs this record to attribute a dump, so with tracing off there is
    // nothing to record and no lock is taken at all — unless the camera watch is on,
    // which needs the mapped pointer too and must work in the shipping configuration.
    if !dump_trace() {
        if camera::watch_enabled() && hr == 0 && !pp_data.is_null() {
            let data = *(pp_data);
            map_info()
                .lock()
                .unwrap()
                .insert(p_resource as usize, MapRec { data: Ptr(data), map_type });
            unsafe {
                ml_map(p_resource as usize, data, map_type);
                ml_summary();
            }
        }
        return hr;
    }
    if hr == 0 && !pp_data.is_null() {
        let data = *(pp_data);
        map_info().lock().unwrap().insert(
            p_resource as usize,
            MapRec { data: Ptr(data), map_type },
        );
        unsafe {
            ml_map(p_resource as usize, data, map_type);
            ml_summary();
        }
        let mb = MAP_LOG_BUDGET.load(Ordering::Relaxed);
        if mb > 0 && verbose() {
            MAP_LOG_BUDGET.store(mb - 1, Ordering::Relaxed);
            log(format!(
                "map res={:p} sub={sub_resource} type={map_type} flags={map_flags} data={:p}",
                p_resource, data
            ));
        }
    }
    hr
}

// ---------------------------------------------------------------------------
// Map/Unmap lifecycle for shader-bound constant buffers
// ---------------------------------------------------------------------------
//
// One question only: does Unmap fire once the game is up, or does the resource stay
// mapped? The persistent-map probe found the camera resource still in `map_info()` on
// 155 of 517 scans with a changing data pointer, which is *consistent with* "never
// unmapped" but does not prove it — a Map immediately followed by its Unmap would also
// be caught sometimes. This measures the lifecycle instead of inferring it.
//
// Keyed by resource identity rather than data pointer, and it records a Map that arrives
// before the previous mapping was closed: that is precisely the ambiguity a data-pointer
// key hides, and it is one of the two explanations still open.
//
// Note what `cb_seen()` does and does not mean. It says a resource was bound to a shader
// stage at some point; it does not say it is still bound when the mapping happens. The
// stage and slot are recorded separately so the two facts are not conflated.
#[derive(Default, Clone, Copy)]
struct MapLife {
    maps: u64,
    unmaps: u64,
    /// Maps that arrived while a previous mapping of the same resource was still open.
    remap_before_unmap: u64,
    open: bool,
    last_data: usize,
    last_type: u32,
    width: usize,
    /// 0 = never seen bound. 1 = vertex stage, 2 = pixel stage.
    stage: u32,
    slot: u32,
}

static MAPLIFE: OnceLock<Mutex<std::collections::HashMap<usize, MapLife>>> = OnceLock::new();
fn maplife() -> &'static Mutex<std::collections::HashMap<usize, MapLife>> {
    MAPLIFE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Counts are kept even when the per-event lines are rate-limited.
static ML_MAPS: AtomicU64 = AtomicU64::new(0);
static ML_UNMAPS: AtomicU64 = AtomicU64::new(0);
static ML_REMAP: AtomicU64 = AtomicU64::new(0);
/// Distinct resources that have had a detailed line written.
static ML_DETAIL: AtomicU64 = AtomicU64::new(0);

/// Menu and gameplay are separated in analysis rather than by a flag: the log interleaves
/// `present #N` lines from the resolve image, so any lifecycle line can be placed against
/// the present count at the moment it was written.
unsafe fn ml_map(res: usize, data: *mut c_void, map_type: u32) {
    if !cb_seen().lock().map_or(false, |s| s.contains(&res)) {
        return;
    }
    let mut g = match maplife().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let e = g.entry(res).or_insert_with(MapLife::default);
    e.maps += 1;
    ML_MAPS.fetch_add(1, Ordering::Relaxed);
    let w = res_byte_width(res as *mut c_void).unwrap_or(0) as usize;
    e.width = w;
    if let Ok(mut g) = WIDTH_HIST.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock() {
        *g.entry(w as u64).or_insert(0) += 1;
    }
    if e.open {
        e.remap_before_unmap += 1;
        ML_REMAP.fetch_add(1, Ordering::Relaxed);
    }
    e.open = true;
    e.last_data = data as usize;
    e.last_type = map_type;
    if ML_DETAIL.fetch_add(1, Ordering::Relaxed) < 6 {
        log(format!(
            "ml: MAP res={res:#x} data={:p} type={map_type} width={w} stage={} slot={} maps={}",
            data, e.stage, e.slot, e.maps
        ));
    }
}

unsafe fn ml_unmap(res: usize) {
    if !cb_seen().lock().map_or(false, |s| s.contains(&res)) {
        return;
    }
    let mut g = match maplife().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if let Some(e) = g.get_mut(&res) {
        e.unmaps += 1;
        e.open = false;
        ML_UNMAPS.fetch_add(1, Ordering::Relaxed);
        if ML_DETAIL.fetch_add(1, Ordering::Relaxed) < 12 {
            log(format!(
                "ml: UNMAP res={res:#x} tracked_data={:p} type={} width={} stage={} slot={} maps={} unmaps={}",
                e.last_data as *mut c_void,
                e.last_type,
                e.width,
                e.stage,
                e.slot,
                e.maps,
                e.unmaps
            ));
        }
    }
}

/// Record a shader-stage binding. Separate from the mapping lifecycle on purpose.
unsafe fn ml_bind(res: usize, stage: u32, slot: u32) {
    let mut g = match maplife().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if let Some(e) = g.get_mut(&res) {
        if e.stage == 0 {
            e.stage = stage;
            e.slot = slot;
        }
    }
}

/// Width histogram of the mapped shader-bound buffers. `note()` is only reached when
/// `w >= camera::MIN_LEN`, so a camera that arrives in a smaller buffer is silently
/// dropped and the decode counter freezes without any error. This is what would show it.
static WIDTH_HIST: OnceLock<Mutex<std::collections::HashMap<u64, u64>>> = OnceLock::new();

unsafe fn ml_summary() {
    if ML_MAPS.load(Ordering::Relaxed) % 100_000 != 0 || ML_MAPS.load(Ordering::Relaxed) == 0 {
        return;
    }
    let hist = WIDTH_HIST.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut top: Vec<(u64, u64)> = match hist.lock() {
        Ok(mut g) => {
            let v: Vec<(u64, u64)> = g.iter().map(|(k, v)| (*k, *v)).collect();
            g.clear();
            v
        }
        Err(_) => return,
    };
    top.sort_by(|a, b| b.1.cmp(&a.1));
    top.truncate(10);
    let parts: Vec<String> = top
        .iter()
        .map(|(w, n)| format!("{w}:{n}"))
        .collect();
    log(format!(
        "ml: totals maps={} unmaps={} remap={} widths[min_len={}] {}",
        ML_MAPS.load(Ordering::Relaxed),
        ML_UNMAPS.load(Ordering::Relaxed),
        ML_REMAP.load(Ordering::Relaxed),
        camera::MIN_LEN,
        parts.join(" ")
    ));
}

/// Budget for the "mapped buffer we could not size" probe in thunk_unmap.
static PROBE_NOSIZE: AtomicU64 = AtomicU64::new(0);
/// Budget for the UpdateSubresource camera probe in thunk_update_subresource.
static PROBE_USR: AtomicU64 = AtomicU64::new(0);
/// Proof the UpdateSubresource probe's filter is actually reached.
static PROBE_USR_SEEN: AtomicU64 = AtomicU64::new(0);
/// Budget for the "why was this 896-byte buffer rejected" explanation in thunk_unmap.
static EXPLAIN_N: AtomicU64 = AtomicU64::new(0);
/// Unmap calls since the last persistent-mapping scan.
static PROBE_SCAN: AtomicU64 = AtomicU64::new(0);

/// A constant buffer that is mapped once and never unmapped never reaches `note()`, so
/// the decode counter would freeze exactly as observed while the camera keeps moving.
/// Those records survive in `map_info()`; scan them and see whether one is the camera.
unsafe fn probe_persistent() {
    let Ok(g) = map_info().lock() else { return };
    let mut shown = 0usize;
    for (&res, r) in g.iter() {
        if r.data.0.is_null() || shown >= 8 {
            continue;
        }
        let w = res_byte_width(res as *mut c_void).unwrap_or(0) as usize;
        if w < camera::MIN_LEN || w > 4096 {
            continue;
        }
        shown += 1;
        let slice: &[u8] = unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) };
        log(format!(
            "probe: persistent res={res:#x} len={w} type={} data={:p} {}",
            r.map_type, r.data.0, camera::explain(slice)
        ));
        camera::note(res, r.map_type, r.data.0 as usize, unsafe {
            std::slice::from_raw_parts(r.data.0 as *const u8, w)
        });
    }
}

unsafe extern "system" fn thunk_unmap(
    this: *mut c_void,
    p_resource: *mut c_void,
    sub_resource: u32,
) {
    let f: UnmapFn = std::mem::transmute(ORIG_UNMAP.load(Ordering::Relaxed));
    if camera::watch_enabled() && PROBE_SCAN.fetch_add(1, Ordering::Relaxed) % 20000 == 0 {
        unsafe { probe_persistent() };
    }
    if camera::watch_enabled() {
        unsafe { ml_unmap(p_resource as usize) };
    }
    // The camera watch is deliberately independent of the dump machinery. It needs only
    // the mapped pointer, which is still valid here because the original Unmap runs at
    // the very end of this function — so the decode can run with tracing off, which is
    // the configuration that has to keep full framerate.
    // The record is peeked rather than removed when tracing is on, so the diagnostic
    // path below still finds it.
    if camera::watch_enabled() {
        let rec = map_info()
            .lock()
            .ok()
            .and_then(|mut m| {
                if dump_trace() {
                    m.get(&(p_resource as usize)).copied()
                } else {
                    m.remove(&(p_resource as usize))
                }
            });
        if let Some(r) = rec {
            let w = res_byte_width(p_resource).unwrap_or(0) as usize;
            // A mapped buffer whose size we never learned is dropped here without a word.
            // The camera freeze has exactly this shape if the in-world camera CB is a
            // resource this image never registered, so make the drop visible rather than
            // leaving it as an unexplained silence.
            // The first twelve all landed before the first present, so a plain budget
            // hides every in-world skip. Report the running count instead: the rate says
            // whether this path is carrying anything once the game is up.
            let n = PROBE_NOSIZE.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 12 || n % 500 == 0 {
                log(format!(
                    "probe: unmap res={:p} type={} skipped, width unknown, skip #{}",
                    p_resource, r.map_type, n
                ));
            }
            if !r.data.0.is_null() {
                if w >= camera::MIN_LEN {
                    // The width histogram shows 896-byte shader-bound buffers mapped and
                    // unmapped in-world — the camera's own size — while the decode counter
                    // stays frozen. So they arrive and are rejected. `note()` logs a
                    // rejection only once per resource, which hides exactly this case.
                    if EXPLAIN_N.fetch_add(1, Ordering::Relaxed) < 30 {
                        let sl: &[u8] =
                            unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) };
                        let why = camera::explain(sl);
                        log(format!(
                            "ml: explain res={:p} w={w} type={} {}",
                            p_resource, r.map_type, why
                        ));
                    }
                    camera::note(
                        p_resource as usize,
                        r.map_type,
                        r.data.0 as usize,
                        unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) },
                    );
                    // Jitter goes in after the decode, so the camera the resolve is
                    // handed is the unjittered one and the offset cannot leak into the
                    // reprojection's own matrices. No-op unless FC3_TAA_JITTER is set.
                    //
                    // Only a writable mapping may be modified in place. D3D11_MAP
                    // (d3d11.h:1273) is READ=1 WRITE=2 READ_WRITE=3 WRITE_DISCARD=4
                    // WRITE_NO_OVERWRITE=5, and D3D11_MAP_FLAG_DO_NOT_WAIT=0x100000 is
                    // OR'd in as a flag rather than a type, so the flag has to be masked
                    // off before the comparison — a WRITE_DISCARD|DO_NOT_WAIT mapping is
                    // writable and must not be mistaken for a read-only one.
                    let map_kind = r.map_type & !D3D11_MAP_DO_NOT_WAIT;
                    if matches!(map_kind, 2 | 3 | 4 | 5) {
                        camera::patch_jitter(p_resource as usize, r.data.0 as usize, w);
                    } else if !READMAP_LOGGED.swap(true, Ordering::Relaxed) {
                        // A camera arriving through a read-only map would be silently
                        // un-jittered, so make that visible rather than leaving it as a
                        // puzzle about why the offset never lands.
                        log(format!(
                            "cam: jitter patch refused res={:p} type={} — not a writable \
                             mapping (first of many)",
                            p_resource, r.map_type
                        ));
                    }
                }
            }
        }
    }
    // Everything below is diagnostic. With tracing off this hook is a bare
    // forward, which is what restored full framerate (127.1 FPS vs 7.7).
    if !dump_trace() {
        f(this, p_resource, sub_resource);
        return;
    }
    // D3D11_MAP: 1=READ 2=WRITE 3=READ_WRITE 4=WRITE_DISCARD 5=WRITE_NO_OVERWRITE.
    // Type 4 is the CB upload path (verified against pscb pointers). Types 2/5 are
    // dumped too: the earlier "they carry font/UI text" verdict came from menu-only
    // runs, and the camera matrix is absent from every type=4 dump (20400 of them
    // across two logs), so types 2/5 are the only untested upload channel.
    // Data pointer is looked up per-resource (no global misattribution).
    // Remove rather than read: the record is stale the moment Unmap runs, and
    // leaving it behind grows the map with pointers into an unmapped buffer.
    let rec = map_info().lock().unwrap().remove(&(p_resource as usize));
    if let Some(r) = rec {
        // D3D11_MAP (d3d11.h:1273): 1=READ 2=WRITE 3=READ_WRITE 4=WRITE_DISCARD
        // 5=WRITE_NO_OVERWRITE. DO_NOT_WAIT is a separate flag (0x100000), not a type.
        // No map-type filter. Type 4 (WRITE_DISCARD) is the verified CB upload path, but
        // the 2/3/4/5 whitelist was chosen without any evidence about which other types
        // occur — the `map res=` line that would show it is verbose-gated and the game run
        // does not set FC3_TAA_VERBOSE. A camera CB mapped WRITE_NO_OVERWRITE (5), or
        // WRITE_DISCARD with the DO_NOT_WAIT flag set, would have been invisible.
        // The CB-shaped/gate/budget checks below are what bound the volume, not the type.
        let cb_upload = true;
        let type_bit = 1u32 << r.map_type.min(31);
        if type_bit != 0 && MAP_TYPE_SEEN.fetch_or(type_bit, Ordering::Relaxed) & type_bit == 0 {
            log(format!("diag: map type {} seen (first CB-shaped unmap)", r.map_type));
        }
        // A constant buffer is often smaller than the old fixed 1 KB read, so
        // establish the real size first and consume no budget when it is unknown.
        let width = res_byte_width(p_resource);
        // CB_SEEN only learns about buffers bound at the two hooked stages
        // (VSSetConstantBuffers, PSSetConstantBuffers), so a camera CB bound at a
        // stage we do not hook would be invisible forever. Map/Unmap is
        // stage-agnostic, so also accept any CB-shaped buffer — the only channel
        // that can see every upload. Non-CB-sized buffers are skipped so staging
        // and vertex data cannot crowd the dump budget out.
        let cb_sized = width.map_or(false, |w| w >= 64 && w <= 4096);
        let in_cb = cb_seen().lock().unwrap().contains(&(p_resource as usize));
        let w = match width {
            Some(w) => w,
            None => {
                if cb_upload && !r.data.0.is_null() {
                    log_no_size_once(p_resource as usize, "mapped resource is not an ID3D11Buffer");
                }
                0
            }
        };
        // A resource is "hot" once any dump of it has been seen carrying view or
        // projection structure. Blanket dumping spread ~9500 dumps over 1509 resources
        // (~6 each) and capped the interesting ones, so the camera view matrix was
        // sampled 8 times — too few to establish per-frame continuity. Promotion spends
        // the budget on buffers that already proved matrix-bearing instead.
        let hot = matrix_res().lock().unwrap().contains(&(p_resource as usize));
        let tag = if hot {
            "hot"
        } else if in_cb {
            "cb"
        } else {
            "cand"
        };
        // Each tier draws on its own reserve. Sharing one counter let the 20 known CBs
        // drain the whole budget before a single widened-set resource was sampled,
        // which turned the experiment into a silent no-op rather than a negative result.
        check_budget_gen();
        let total = if hot {
            HOT_DUMP_TOTAL.load(Ordering::Relaxed)
        } else if in_cb {
            CB_DUMP_TOTAL.load(Ordering::Relaxed)
        } else {
            CAND_DUMP_TOTAL.load(Ordering::Relaxed)
        };
        // The F10 gate exists to spend the budget on gameplay, but the projection matrix
        // is written only at startup and on resize — long before the operator reaches the
        // world — so a gated dump can never observe it. View matrices *were* found in
        // gated in-world dumps, which makes a missing projection look like absence rather
        // than an unsampled window. An ungated early allowance covers boot and resize.
        let gate_open = !dump_gate_enabled() || DUMP_OPEN.load(Ordering::Relaxed);
        let early_left = EARLY_DUMP_TOTAL.load(Ordering::Relaxed);
        let allowed = gate_open || early_left > 0;
        if cb_upload && !r.data.0.is_null() && (in_cb || cb_sized) && w > 0 {
            let n = (1024usize).min(w as usize);
            // A buffer that keeps handing back identical bytes cannot carry a per-frame
            // camera matrix, and one constant buffer burned 1000 dumps of the cb budget
            // for a single distinct payload. Checked before any budget is spent.
            if repeat_static(p_resource as usize, fnv1a(r.data.0 as *const u8, n)) {
                log_once_static_suppressed(p_resource as usize);
            } else if total > 0 && allowed {
                let mut counts = cb_dump_count().lock().unwrap();
                // Known CBs keep the full budget; the widened set gets a small
                // per-resource allowance so the dumps spread across many resources
                // instead of exhausting on the first few.
                // 8 was tried for the widened set and starved it: the buffers that
                // carried view matrices in an earlier run were cand-tier and were
                // dropped below the threshold needed to sample them at all.
                let cap = if hot { 3000u32 } else if in_cb { 1000u32 } else { 128u32 };
                let entry = counts.entry(p_resource as usize).or_insert(cap);
                if *entry > 0 {
                    *entry -= 1;
                    drop(counts);
                    if hot {
                        HOT_DUMP_TOTAL.store(total - 1, Ordering::Relaxed);
                    } else if in_cb {
                        CB_DUMP_TOTAL.store(total - 1, Ordering::Relaxed);
                    } else {
                        CAND_DUMP_TOTAL.store(total - 1, Ordering::Relaxed);
                    }
                    if !gate_open {
                        EARLY_DUMP_TOTAL.store(early_left - 1, Ordering::Relaxed);
                    }
                    let hex = hexn(r.data.0 as *const u8, n);
                    if !hot && looks_like_matrix(r.data.0 as *const u8, n) {
                        matrix_res().lock().unwrap().insert(p_resource as usize);
                        log(format!("diag: res={:p} promoted to hot (matrix structure seen)", p_resource));
                    }
                    log(format!(
                        "unmap {tag} res={:p} sub={sub_resource} type={} data={:p} bytes={n}/{w} hex={hex}",
                        p_resource, r.map_type, r.data.0
                    ));
                }
            }
        }
    }
    f(this, p_resource, sub_resource)
}

unsafe extern "system" fn thunk_omset_rt(
    this: *mut c_void,
    num_views: u32,
    pp_rtvs: *const *mut c_void,
    p_dsv: *mut c_void,
) {
    let f: OmSetRtFn = std::mem::transmute(ORIG_OMSET_RT.load(Ordering::Relaxed));
    let last = LAST_DSV.load(Ordering::Relaxed);
    LAST_DSV.store(p_dsv, Ordering::Relaxed);
    // ReShade's unbind trigger: whatever the outgoing attachment held is gone the
    // moment the renderer moves on, so copy it out while it is still readable.
    if last != p_dsv {
        crate::taa::snapshot_dsv(this, last);
    }
    // Share the bound DSV with the resolve image: this context hook runs in
    // `[d3d11.dll]`, but the readback/resolve runs in `[dxgi.dll]`, whose own
    // LAST_DSV static is never set. See camera.rs OFF_DSV.
    crate::camera::publish_dsv(p_dsv);
    // [dsv2] unconditional (capped) bind log: on native the verbose gate hid
    // whether this thunk fires at all, and LAST_DSV staying null was ambiguous
    // between "never called" and "shared section broken".
    if p_dsv.is_null() {
        let k = OMSET_NULL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 10 {
            log(format!("omset_rt-null#{k} this={:p} num={} prev={:p}", this, num_views, last));
        }
    } else {
        crate::camera::publish_dsv_nonnull(p_dsv);
        let k = OMSET_NONULL_LOGGED.fetch_add(1, Ordering::Relaxed);
        // High cap on purpose: the in-world bind sequence is the evidence for which
        // attachment the scene draws into, and a 40-line budget was exhausted at
        // world load before any in-world bind was ever logged.
        if k < 4000 {
            log(format!("omset_rt#{k} this={:p} num={} dsv={:p} prev={:p}", this, num_views, p_dsv, last));
        }
    }
    if verbose() && seen_dsv((p_dsv as usize, num_views)) {
        log(format!(
            "omset_rt num={num_views} dsv={:p} prev={:p}",
            p_dsv, last
        ));
    }
    f(this, num_views, pp_rtvs, p_dsv)
}

unsafe extern "system" fn thunk_omset_rt_uav(
    this: *mut c_void,
    num_rtvs: u32,
    pp_rtvs: *const *mut c_void,
    p_dsv: *mut c_void,
    uav_start: u32,
    num_uavs: u32,
    pp_uavs: *const *mut c_void,
    p_uav_initial_counts: *const u32,
) {
    let f: OmSetRtUavFn = std::mem::transmute(ORIG_OMSET_RTUAV.load(Ordering::Relaxed));
    let last = LAST_DSV.load(Ordering::Relaxed);
    // Unconditional, matching thunk_omset_rt: a null DSV must clear the tracked
    // pointer, otherwise depth tracking keeps reporting a view that is no longer
    // bound and the TAA resolve reprojects against a dead depth buffer.
    LAST_DSV.store(p_dsv, Ordering::Relaxed);
    crate::camera::publish_dsv(p_dsv);
    if last != p_dsv {
        crate::taa::snapshot_dsv(this, last);
    }
    if p_dsv != last && !p_dsv.is_null() {
        log(format!(
            "omset_rt_uav numRTV={num_rtvs} dsv={:p} uavStart={uav_start} numUAV={num_uavs} prev={:p}",
            p_dsv, last
        ));
    }
    f(this, num_rtvs, pp_rtvs, p_dsv, uav_start, num_uavs, pp_uavs, p_uav_initial_counts)
}

unsafe extern "system" fn thunk_set_viewports(
    this: *mut c_void,
    num_viewports: u32,
    p_viewports: *const f32,
) {
    let f: SetViewportsFn = std::mem::transmute(ORIG_SET_VIEWPORTS.load(Ordering::Relaxed));
    if !p_viewports.is_null() && num_viewports >= 1 {
        let n = (num_viewports.min(4)) as usize;
        let mut arr = [0u32; 24];
        for i in 0..n {
            let vp: [f32; 6] = unsafe { std::ptr::read(p_viewports.add(i * 6) as *const [f32; 6]) };
            for j in 0..6 {
                arr[i * 6 + j] = vp[j].to_bits();
            }
        }
        if seen_vp((arr, num_viewports)) {
            let mut s = format!("set_viewports n={num_viewports}");
            for i in 0..n {
                let vp: [f32; 6] = unsafe { std::ptr::read(p_viewports.add(i * 6) as *const [f32; 6]) };
                s.push_str(&format!(" [{i}]={vp:?}"));
            }
            log(s);
        }
    }
    f(this, num_viewports, p_viewports)
}

unsafe extern "system" fn thunk_update_subresource(
    this: *mut c_void,
    p_dst_resource: *mut c_void,
    dst_sub_resource: u32,
    p_dst_box: *const c_void,
    p_src_data: *const u8,
    src_row_pitch: u32,
    src_depth_pitch: u32,
) {
    let f: UpdateSubresFn = std::mem::transmute(ORIG_UPDATE_SUBRES.load(Ordering::Relaxed));
    if !p_src_data.is_null() {
        // Per-dst-resource budget (~8 dumps each) so one busy resource can't
        // exhaust a global budget before CB-sized (sub=0) updates are seen.
        // The source array only has to hold the box extents at row pitch, which is
        // frequently far under the old fixed 256-byte read.
        // Two tiers: the box/row-pitch bound when the box is present, else the
        // buffer's own ByteWidth (a null box copies the whole subresource tightly
        // packed). Which tier resolves decides whether the skipped set is buffers
        // or textures — textures carry no ByteWidth and still skip.
        let by_box = subresource_byte_bound(p_dst_box, src_row_pitch);
        let mut bound_tier = "box";
        let bound = match by_box {
            Some(b) => Some(b),
            None if p_dst_box.is_null() => {
                bound_tier = "desc";
                res_byte_width(p_dst_resource).map(|w| w as usize)
            }
            None => {
                bound_tier = "box";
                None
            }
        };
        let mut budgets = usr_budget().lock().unwrap();
        let entry = budgets
            .entry(p_dst_resource as usize)
            .or_insert_with(|| USR_DUMP_PER_RES.load(Ordering::Relaxed));
        let dump = *entry > 0;
        if dump {
            *entry -= 1;
        }
        drop(budgets);
        // Probe: once in-world the camera stops arriving through Map/Unmap (the decode
        // counter froze around present 2040 while the view kept moving), so UpdateSubresource
        // is the remaining candidate for how the camera reaches the GPU. Restricted to
        // CB-sized sources that are actually bound to a shader stage, which keeps this a
        // narrow scan instead of a decode of every upload in the frame.
        if camera::watch_enabled()
            && cb_seen().lock().map_or(false, |s| s.contains(&(p_dst_resource as usize)))
        {
            // A probe that never fires proves nothing, so record that it ran.
            if PROBE_USR_SEEN.fetch_add(1, Ordering::Relaxed) < 6 {
                log(format!(
                    "probe: usr candidate res={:p} bound={:?} row={}",
                    p_dst_resource, bound, src_row_pitch
                ));
            }
        }
        if camera::watch_enabled()
            && cb_seen().lock().map_or(false, |s| s.contains(&(p_dst_resource as usize)))
            && PROBE_USR.fetch_add(1, Ordering::Relaxed) < 4096
        {
            if let Some(b) = bound {
                let n = b.min(4096);
                if n >= camera::MIN_LEN {
                    camera::note(
                        p_dst_resource as usize,
                        4,
                        p_src_data as usize,
                        unsafe { std::slice::from_raw_parts(p_src_data, n) },
                    );
                }
            }
        }
        if dump {
            match bound {
                Some(b) => {
                    let n = (256usize).min(b);
                    log(format!(
                        "usr dst={:p} sub={dst_sub_resource} row={src_row_pitch} depth={src_depth_pitch} bound={bound_tier} bytes={n}/{b} hex={}",
                        p_dst_resource,
                        hexn(p_src_data, n)
                    ));
                }
                None => {
                    log_no_size_once(
                        p_dst_resource as usize,
                        match bound_tier {
                            "desc" => "UpdateSubresource byte bound unknown (null box and resource is not a buffer / no ByteWidth)",
                            _ => "UpdateSubresource byte bound unknown (non-null box with zero row pitch)",
                        },
                    );
                }
            }
        }
    }
    f(this, p_dst_resource, dst_sub_resource, p_dst_box, p_src_data, src_row_pitch, src_depth_pitch)
}

unsafe extern "system" fn thunk_pscb(
    this: *mut c_void,
    start_slot: u32,
    num_buffers: u32,
    pp_cbs: *const *mut c_void,
) {
    let f: PscbFn = std::mem::transmute(ORIG_PSCB.load(Ordering::Relaxed));
    if !pp_cbs.is_null() {
        // Track every CB bound to a PS slot, regardless of log budget: these
        // are the resources whose type=4 uploads we want to dump.
        let n = num_buffers.min(16);
        for i in 0..n {
            let cb = unsafe { *pp_cbs.add(i as usize) };
            if !cb.is_null() {
                cb_seen().lock().unwrap().insert(cb as usize);
                cb_note_bind(cb as usize);
                let slot = (start_slot + i) as usize;
                unsafe { ml_bind(cb as usize, 2, slot as u32) };
                if slot < 16 {
                    PS_CB_SLOTS[slot].store(cb, Ordering::Relaxed);
                }
                // Same reason as the VS hook: bind time is the only moment these
                // bytes are the frame's own. Sampling only the VS hook missed every
                // buffer bound to the pixel stage alone, which is where a camera
                // matrix would hide if the world shaders own it.
                // 512+ keeps these keys clear of the VS range at 256+.
                let key = 512 + slot;
                let dump_open = DUMP_OPEN.load(Ordering::Relaxed);
                // Only ask the gate once the dump gate is open. It counts frames, and
                // asking it first burns the entire window on binds that read nothing —
                // which is exactly what happened on the first CBCAN run: window open and
                // closed, 0 reads.
                let scan = dump_open && cbcan_gate();
                if cbread_enabled()
                    && dump_open
                    && CBREAD_HOOK_READS.load(Ordering::Relaxed) < cbread_hook_max()
                    && (scan || cbread_throttle_ok(key))
                {
                    let hd = DEVICE.load(Ordering::Relaxed);
                    let hc = CTX.load(Ordering::Relaxed);
                    if !hd.is_null() && !hc.is_null() {
                        CBREAD_HOOK_READS.fetch_add(1, Ordering::Relaxed);
                        if scan {
                            CBCAN_READS.fetch_add(1, Ordering::Relaxed);
                        }
                        let hb = CBREAD_BURST.load(Ordering::Relaxed);
                        readback_cb(
                            hd,
                            hc,
                            cb,
                            &format!("b{hb} hook psslot{slot} cb={:p}", cb),
                            // The dense scan needs per-frame coverage, so it skips dedup:
                            // a buffer that never changes still has to be seen each frame.
                            if scan { None } else { Some(key) },
                        );
                    }
                }
            }
        }
    }
    // Gated on the dump gate, not merely on CBREAD being enabled. cbslots_write does a
    // full file create-and-write, and this runs once per bind: with CBREAD on and the
    // gate closed it was dozens of disk writes per frame, which alone held the game at
    // about 1 FPS. The comment on CBSLOTS_PATH has always claimed the I/O stays bounded
    // to the burst; until now nothing enforced it.
    if cbread_enabled() && DUMP_OPEN.load(Ordering::Relaxed) {
        // Device and context are different objects. Passing the context for both
        // made the reader call CreateBuffer through an ID3D11DeviceContext, whose
        // slot 3 is GetDevice, so the call returned garbage and took the process
        // down. The published dev==ctx in the log is what gave it away.
        cbslots_write(
            DEVICE.load(Ordering::Relaxed),
            CTX.load(Ordering::Relaxed),
            &VS_CB_SLOTS,
            &PS_CB_SLOTS,
        );
    }
    let budget = PSCB_BUDGET.load(Ordering::Relaxed);
    if budget > 0 && verbose() && !pp_cbs.is_null() {
        let cb = unsafe { *pp_cbs };
        let key = (start_slot, cb as usize);
        let mut last = LAST_PSCB.lock().unwrap();
        if last.as_ref() != Some(&key) {
            *last = Some(key);
            drop(last);
            PSCB_BUDGET.store(budget - 1, Ordering::Relaxed);
            log(format!(
                "pscbs slot={start_slot} n={num_buffers} cb={:p}",
                cb
            ));
        }
    }
    f(this, start_slot, num_buffers, pp_cbs)
}

// VSSetConstantBuffers (slot 7, verified from d3d11.h ID3D11DeviceContextVtbl).
// View/projection matrices are typically bound here, not to the PS — this hook
// was missing in v3, which is why the menu-only run captured no FOV matrix.
unsafe extern "system" fn thunk_vscb(
    this: *mut c_void,
    start_slot: u32,
    num_buffers: u32,
    pp_cbs: *const *mut c_void,
) {
    let f: PscbFn = std::mem::transmute(ORIG_VSCB.load(Ordering::Relaxed));
    if !pp_cbs.is_null() {
        // Track every CB bound to a VS slot, regardless of log budget: these
        // are the resources whose type=4 uploads we want to dump.
        let n = num_buffers.min(16);
        for i in 0..n {
            let cb = unsafe { *pp_cbs.add(i as usize) };
            if !cb.is_null() {
                cb_seen().lock().unwrap().insert(cb as usize);
                cb_note_bind(cb as usize);
                let slot = (start_slot + i) as usize;
                unsafe { ml_bind(cb as usize, 1, slot as u32) };
                if slot < 16 {
                    VS_CB_SLOTS[slot].store(cb, Ordering::Relaxed);
                }
                // Bind time is where the world's CBs are live. Reading here rather
                // than at Present is the only way to see them; at Present the game
                // has rebound UI buffers and every one read back as zeros.
                let key = 256 + slot;
                let dump_open = DUMP_OPEN.load(Ordering::Relaxed);
                // See the PS hook: the gate counts frames and must not be asked before
                // the dump gate is open, or the window is spent without a single read.
                let scan = dump_open && cbcan_gate();
                if cbread_enabled()
                    && dump_open
                    && CBREAD_HOOK_READS.load(Ordering::Relaxed) < cbread_hook_max()
                    && (scan || cbread_throttle_ok(key))
                {
                    let hd = DEVICE.load(Ordering::Relaxed);
                    let hc = CTX.load(Ordering::Relaxed);
                    if !hd.is_null() && !hc.is_null() {
                        CBREAD_HOOK_READS.fetch_add(1, Ordering::Relaxed);
                        if scan {
                            CBCAN_READS.fetch_add(1, Ordering::Relaxed);
                        }
                        let hb = CBREAD_BURST.load(Ordering::Relaxed);
                        readback_cb(
                            hd,
                            hc,
                            cb,
                            &format!("b{hb} hook vsslot{slot} cb={:p}", cb),
                            if scan { None } else { Some(key) },
                        );
                    }
                }
            }
        }
    }
    // Gated on the dump gate, not merely on CBREAD being enabled. cbslots_write does a
    // full file create-and-write, and this runs once per bind: with CBREAD on and the
    // gate closed it was dozens of disk writes per frame, which alone held the game at
    // about 1 FPS. The comment on CBSLOTS_PATH has always claimed the I/O stays bounded
    // to the burst; until now nothing enforced it.
    if cbread_enabled() && DUMP_OPEN.load(Ordering::Relaxed) {
        // Device and context are different objects. Passing the context for both
        // made the reader call CreateBuffer through an ID3D11DeviceContext, whose
        // slot 3 is GetDevice, so the call returned garbage and took the process
        // down. The published dev==ctx in the log is what gave it away.
        cbslots_write(
            DEVICE.load(Ordering::Relaxed),
            CTX.load(Ordering::Relaxed),
            &VS_CB_SLOTS,
            &PS_CB_SLOTS,
        );
    }
    let budget = VSCB_BUDGET.load(Ordering::Relaxed);
    if budget > 0 && verbose() && !pp_cbs.is_null() {
        let cb = unsafe { *pp_cbs };
        let key = (start_slot, cb as usize);
        let mut last = LAST_VSCB.lock().unwrap();
        if last.as_ref() != Some(&key) {
            *last = Some(key);
            drop(last);
            VSCB_BUDGET.store(budget - 1, Ordering::Relaxed);
            log(format!(
                "vscbs slot={start_slot} n={num_buffers} cb={:p}",
                cb
            ));
        }
    }
    f(this, start_slot, num_buffers, pp_cbs)
}

unsafe extern "system" fn thunk_present(
    this: *mut c_void,
    sync_interval: u32,
    flags: u32,
) -> HRESULT {
    let f: PresentFn = std::mem::transmute(ORIG_PRESENT.load(Ordering::Relaxed));
    let n = FRAME_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if verbose() && (n <= 10 || n % 120 == 0) {
        log(format!("present #{n} sync={sync_interval} flags={flags}"));
    }
    // Diagnostic: read the constant buffers the shader was actually bound to at
    // the end of the frame. This sees GPU-side contents, so it answers the one
    // question Map/Unmap dumps cannot: whether any bound CB carries a per-frame
    // camera matrix regardless of how the game got the bytes in there.
    if cbread_enabled() && DUMP_OPEN.load(Ordering::Relaxed) && CBREAD_FRAMES.load(Ordering::Relaxed) > 0 {
        CBREAD_FRAMES.store(CBREAD_FRAMES.load(Ordering::Relaxed) - 1, Ordering::Relaxed);
        let mut dev = DEVICE.load(Ordering::Relaxed);
        let mut ctx = CTX.load(Ordering::Relaxed);
        // This copy hooks Present but not SetConstantBuffers, so its own table is
        // empty. Take the one the d3d11 copy published; the pointers are valid
        // because both copies live in this process.
        let mut pvs = [std::ptr::null_mut(); 16];
        let mut pps = [std::ptr::null_mut(); 16];
        if let Some((d2, c2, v2, p2)) = cbslots_read() {
            dev = d2;
            ctx = c2;
            pvs = v2;
            pps = p2;
            log(format!(
                "taa: [cbread] took published slots dev={dev:p} ctx={ctx:p} vs={} ps={}",
                pvs.iter().filter(|p| !p.is_null()).count(),
                pps.iter().filter(|p| !p.is_null()).count()
            ));
        }
        if !dev.is_null() && !ctx.is_null() {
            let burst = CBREAD_BURST.load(Ordering::Relaxed);
            let published = !pvs.iter().all(|p| p.is_null()) || !pps.iter().all(|p| p.is_null());
            for (base, name) in [(0usize, "vs"), (16usize, "ps")] {
                let own = if base == 0 { &VS_CB_SLOTS } else { &PS_CB_SLOTS };
                for i in 0..16 {
                    let cb = if published {
                        if base == 0 { pvs[i] } else { pps[i] }
                    } else {
                        own[i].load(Ordering::Relaxed)
                    };
                    if cb.is_null() {
                        continue;
                    }
                    readback_cb(
                        dev,
                        ctx,
                        cb,
                        &format!("b{burst} frame={n} {name}slot{i} cb={:p}", cb),
                        Some(base + i),
                    );
                }
            }
        }
    }
    // Stage 3b: the frame is fully drawn at this point, so the resolve pass can
    // read the back buffer and write the result back into it before DXGI takes it.
    taa::on_present(this);
    // Publish where the game is (main menu vs world) into the shared section, so an
    // external automation harness can read it without opening the game. Throttled:
    // five volatile reads per present is needless, and the words only change a
    // handful of times per session.
    if n % 30 == 0 {
        gamestate::poll();
    }
    // The HUD goes after the resolve and before the original Present, so it lands
    // on top of the resolved output rather than under it.
    unsafe { hud::render_frame(this) };
    f(this, sync_interval, flags)
}

// HRESULT ID3D11Device::CreateTexture2D(This, const D3D11_TEXTURE2D_DESC*,
//   const D3D11_SUBRESOURCE_DATA*, ID3D11Texture2D**) — slot 5.
// Only purpose: find the game's depth-stencil texture so the TAA resolve can
// decide whether depth-based reprojection is possible (taa.rs).
unsafe extern "system" fn thunk_create_texture2d(
    this: *mut c_void,
    p_desc: *const taa::Tex2DDesc,
    p_initial_data: *const c_void,
    pp_texture: *mut *mut c_void,
) -> HRESULT {
    let f: unsafe extern "system" fn(
        *mut c_void, *const taa::Tex2DDesc, *const c_void, *mut *mut c_void,
    ) -> HRESULT = std::mem::transmute(ORIG_CREATE_TEX2D.load(Ordering::Relaxed));
    let hr = f(this, p_desc, p_initial_data, pp_texture);
    if hr == 0 && !p_desc.is_null() && !pp_texture.is_null() {
        let desc = *p_desc;
        let tex = *pp_texture;
        // Every texture, not only the depth-stencil ones: the bind-flag filter is a
        // guess about where the scene depth lives, and the wide sweep needs the rest.
        taa::note_any_texture(tex, &desc);
        if desc.bind_flags & taa::BIND_DEPTH_STENCIL != 0 {
            taa::note_depth_texture(tex, &desc);
        }
    }
    hr
}

// IDXGIFactory::CreateSwapChain(This, IUnknown* pDevice, const DXGI_SWAP_CHAIN_DESC*,
// IDXGISwapChain**) — vtable slot 10 (verified from SDK dxgi.h: IUnknown 0-2,
// IDXGIObject 3-6, EnumAdapters 7, MakeWindowAssociation 8, GetWindowAssociation 9,
// CreateSwapChain 10; IDXGIFactory2::CreateSwapChainForHwnd is slot 15, no clash).
//
// The thunk forwards to the native legacy CreateSwapChain first. Native DXGI is
// strict about the desc: BufferUsage must carry real DXGI_USAGE bits
// (RENDER_TARGET_OUTPUT = 0x20, dxgi.h) — a bogus value like 0x2 comes back
// E_INVALIDARG — and DXGI_MODE_DESC puts Format BEFORE ScanlineOrdering/Scaling
// (dxgitype.h). If the native legacy call ever fails, the thunk performs the
// legacy->DESC1 conversion itself and calls IDXGIFactory2::CreateSwapChainForHwnd,
// obtained by QueryInterface rather than by assuming the raw object's slot 15 is
// that method. Verified in-game: FC3's desc (1280x720 fmt=87 usage=0x60) succeeds
// through the native legacy path with hr=0x0.
type CreateScFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT;

// Legacy DXGI_SWAP_CHAIN_DESC (slot 10) and the DESC1/DESCFs it converts to.
#[repr(C)]
#[derive(Clone, Copy)]
// DXGI_MODE_DESC (dxgitype.h): Width, Height, RefreshRate, Format,
// ScanlineOrdering, Scaling — Format comes BEFORE the ordering/scaling fields.
struct LegacyModeDesc {
    width: u32, height: u32,
    refresh_num: u32, refresh_den: u32,
    format: i32, scanline: i32, scaling: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct LegacySampleDesc { count: u32, quality: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct LegacySwapChainDesc {
    buffer: LegacyModeDesc,       // @0, 28 bytes
    sample: LegacySampleDesc,     // @28, 8 bytes
    usage: u32,                   // @36
    buffer_count: u32,            // @40
    output_window: *mut c_void,   // @44 (HWND)
    windowed: i32,                // @48
    effect: i32,                  // @52
    scaling: i32,                 // @56
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Desc1 {
    width: u32, height: u32, format: i32, stereo: i32,
    sample_count: u32, sample_quality: u32,
    buffer_usage: u32, buffer_count: u32,
    scaling: i32, swap_effect: i32, alpha_mode: i32, flags: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct DescFs { refresh_num: u32, refresh_den: u32, scanline: i32, scaling: i32, windowed: i32 }

type CreateScHwndFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *mut c_void, *const Desc1, *const DescFs,
    *mut c_void, *mut *mut c_void) -> HRESULT;

// IID_IDXGIFactory2 — dxgi1_2.h: DEFINE_GUID(IID_IDXGIFactory2, 0x50c83a1c, 0xe072,
// 0x4c48, 0x87,0xb0,0x36,0x30,0xfa,0x36,0xa6,0xd0).
const IID_IDXGIFACTORY2: taa::Guid = taa::Guid {
    data1: 0x50c83a1c,
    data2: 0xe072,
    data3: 0x4c48,
    data4: [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0],
};

// dxgi1_2.h IDXGIFactory2Vtbl: ... IsCurrent=13, IsWindowedStereoEnabled=14,
// CreateSwapChainForHwnd=15. Verified two ways — the vtbl member order in the
// header and the winapi IDXGIFactory2Vtbl field order — and independently by the
// runtime log where slot 15 succeeded with these exact parameters.
const FAC_CREATE_SWAP_CHAIN_FOR_HWND: usize = 15;

static SC_DESC_DUMPED: AtomicBool = AtomicBool::new(false);

/// Record a freshly created swapchain and make sure its Present slot is wrapped.
unsafe fn adopt_swapchain(sc: *mut c_void) {
    SWAPCHAIN.store(sc, Ordering::Relaxed);
    let vtable = *(sc as *mut *mut c_void);
    if !vtable.is_null() && SC_VTABLE.load(Ordering::Relaxed) != vtable {
        // Record the vtable only once the slot is verified hooked; otherwise a
        // failed patch would mark this vtable done and never retry it.
        if hook_slot("Present(factory)", sc, 8, thunk_present as *mut c_void, &ORIG_PRESENT) {
            SC_VTABLE.store(vtable, Ordering::Relaxed);
        }
    }
    log(format!("factory CreateSwapChain -> sc={:p}", sc));
}

unsafe extern "system" fn thunk_create_swapchain(
    this: *mut c_void,
    p_device: *mut c_void,
    p_desc: *const c_void,
    pp_swap_chain: *mut *mut c_void,
) -> HRESULT {
    if p_desc.is_null() || pp_swap_chain.is_null() {
        return 0x80070057u32 as i32; // E_INVALIDARG
    }
    // The creation description is the only place the game window is guaranteed to
    // appear: IDXGISwapChain has no GetWindow. The HUD needs it to subclass.
    unsafe { hud::note_hwnd(p_desc) };
    // The device behind this swapchain is the first place this image sees the game's
    // D3D11 device, and it is early: CreateSwapChain runs inside
    // D3D11CreateDeviceAndSwapChain, before the renderer caches vtable entries.
    // Hooking here puts this image's CreateTexture2D / CreateDSV / CreateSRV /
    // GetImmediateContext thunks in the call chain for everything the game does
    // afterwards. Hooking later instead — at the first Present, via
    // swapchain GetDevice — misses every resource created before that, which is
    // why the diagnostic sweep in this image saw only the HUD's own textures.
    unsafe { ensure_device_hooks(p_device) };
    // One-shot raw dump: DXGI_SWAP_CHAIN_DESC is 64 bytes and DESC1 is 48, so 48
    // covers either and stays inside both. Lets the layout above be checked
    // against real bytes instead of inferred.
    if !SC_DESC_DUMPED.swap(true, Ordering::Relaxed) {
        let bytes = unsafe { std::slice::from_raw_parts(p_desc as *const u8, 48) };
        let mut s = String::with_capacity(48 * 3);
        for (i, b) in bytes.iter().enumerate() {
            s.push_str(&format!("{:02x} ", b));
            if i % 16 == 15 {
                s.push('\n');
            }
        }
        log(format!("thunk CreateSwapChain desc[0..48]:\n{s}"));
    }

    // Forward to the native legacy CreateSwapChain first, and only reach for the
    // DESC1 conversion if that call really fails. The game's own desc succeeds
    // through the native path (hr=0x0 in-game), so the fallback stays just that:
    // a fallback.
    let orig = ORIG_CREATE_SC.load(Ordering::Relaxed);
    if !orig.is_null() {
        let f: CreateScFn = std::mem::transmute(orig);
        let mut sc: *mut c_void = std::ptr::null_mut();
        let hr = f(this, p_device, p_desc, &mut sc);
        if hr == 0 && !sc.is_null() {
            log(format!("thunk CreateSwapChain legacy-orig hr=0x0"));
            *(pp_swap_chain) = sc;
            unsafe { adopt_swapchain(sc) };
            return hr;
        }
        log(format!(
            "thunk CreateSwapChain legacy-orig hr={hr:#x}; falling back to slot15"
        ));
    }
    let legacy: LegacySwapChainDesc =
        unsafe { std::ptr::read(p_desc as *const LegacySwapChainDesc) };
    let desc1 = Desc1 {
        width: legacy.buffer.width,
        height: legacy.buffer.height,
        format: legacy.buffer.format,
        stereo: 0,
        sample_count: legacy.sample.count,
        sample_quality: legacy.sample.quality,
        buffer_usage: legacy.usage,
        buffer_count: legacy.buffer_count,
        scaling: 0, // DXGI_SCALING_STRETCH
        swap_effect: legacy.effect,
        alpha_mode: 0, // DXGI_ALPHA_MODE_IGNORE
        flags: 0,
    };
    let desc_fs = DescFs {
        refresh_num: legacy.buffer.refresh_num,
        refresh_den: legacy.buffer.refresh_den,
        scanline: legacy.buffer.scanline,
        scaling: legacy.buffer.scaling,
        windowed: legacy.windowed,
    };
    let hwnd = legacy.output_window;
    // Ask the factory for IDXGIFactory2 explicitly instead of assuming that slot
    // 15 of whatever object handed us the call happens to be
    // CreateSwapChainForHwnd. The QI proves the interface, so the slot index is
    // meaningful rather than a guess.
    let fac2 = taa::qi(this, &IID_IDXGIFACTORY2);
    if fac2.is_null() {
        log("thunk CreateSwapChain: factory does not QI to IDXGIFactory2; cannot convert");
        return 0x80004002u32 as i32; // E_NOINTERFACE
    }
    let orig15 = *taa::vt(fac2).add(FAC_CREATE_SWAP_CHAIN_FOR_HWND);
    if orig15.is_null() {
        log("thunk CreateSwapChain: IDXGIFactory2 slot15 null; cannot convert");
        taa::release(fac2);
        return 0x80070057u32 as i32; // E_INVALIDARG
    }
    let f15: CreateScHwndFn = std::mem::transmute(orig15);
    let mut sc1: *mut c_void = std::ptr::null_mut();
    let hr = f15(fac2, p_device, hwnd, &desc1, &desc_fs, std::ptr::null_mut(), &mut sc1);
    log(format!(
        "thunk CreateSwapChain legacy({}x{} fmt={} win={} eff={}) -> factory2.CreateSwapChainForHwnd hr={hr:#x}",
        desc1.width, desc1.height, desc1.format, desc_fs.windowed, desc1.swap_effect
    ));
    if hr == 0 && !sc1.is_null() {
        *(pp_swap_chain) = sc1;
        unsafe { adopt_swapchain(sc1) };
    }
    taa::release(fac2);
    hr
}

// Hook the factory's CreateSwapChain slot once per process. The factory vtable is
// shared by all factory instances of that class, so one hook covers them all.
unsafe fn hook_factory(factory: *mut c_void) {
    if factory.is_null() || FACTORY_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    if hook_slot(
        "CreateSwapChain",
        factory,
        10,
        thunk_create_swapchain as *mut c_void,
        &ORIG_CREATE_SC,
    ) {
        FACTORY_HOOKED.store(1, Ordering::Relaxed);
    }
}

static ORIG_CLEAR_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CLEAR_HOOKED: AtomicU32 = AtomicU32::new(0);

// void ID3D11DeviceContext::ClearDepthStencilView(This, ID3D11DepthStencilView*,
//   UINT, FLOAT, UINT8) — slot 53.
//
// The snapshot has to be taken before the original call. On the same immediate
// context a copy issued here is ordered ahead of the clear, so it preserves the scene
// depth the clear is about to destroy; the clear does not retroactively change it.
// UINT8 occupies a full slot under the x86 ABI, so it is carried as u32 to keep the
// pass-through bit-identical to whatever the game passed.
unsafe extern "system" fn thunk_clear_dsv(
    this: *mut c_void,
    dsv: *mut c_void,
    clear_flags: u32,
    depth: f32,
    stencil: u32,
) {
    taa::note_clear_dsv(this, dsv, clear_flags, depth, stencil);
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, f32, u32) =
        std::mem::transmute(ORIG_CLEAR_DSV.load(Ordering::Relaxed));
    f(this, dsv, clear_flags, depth, stencil);
}

/// Install the ClearDepthStencilView hook on `ctx`.
///
/// Both proxy images need this, not only the one that saw D3D11CreateDevice. The
/// resolve runs in the image that hooked Present, and that is the image whose BACK_W
/// gets set; a capture taken in the other image has no back-buffer size to validate
/// against, and its capture texture would be invisible to the resolve regardless.
/// Hooking the same context twice chains through, so each image captures once.
///
/// Kept out of install_context_hooks on purpose: that function is all-or-nothing and
/// leaves its guard unset when any slot fails, which would make the next device
/// creation retry and double-hook the slots that already succeeded.
pub(crate) unsafe fn ensure_clear_hook(ctx: *mut c_void) {
    if ctx.is_null() || CLEAR_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    if hook_slot(
        "ClearDepthStencilView",
        ctx,
        53,
        thunk_clear_dsv as *mut c_void,
        &ORIG_CLEAR_DSV,
    ) {
        CLEAR_HOOKED.store(1, Ordering::Relaxed);
    }
}

/// [dsv2] Observation hooks on a context: OMSetRT (33), OMSetRTUAV (34),
/// ClearDepthStencilView (53). The immediate context returned by
/// D3D11CreateDevice never sees OMSetRenderTargets in the native run, so every
/// context the game obtains — from any device, immediate or deferred — gets the
/// same observation set. Deduped per image; hook_slot's already-hooked guard
/// keeps shared vtables from being patched twice.
pub(crate) unsafe fn ensure_obs_hooks(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let key = ctx as usize;
    {
        let mut seen = OBS_SEEN.lock().unwrap();
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
    }
    log(format!(
        "obs: hooking context {:p} vtable={:p}",
        ctx,
        *(ctx as *mut *mut c_void)
    ));
    hook_slot("obs OMSetRenderTargets", ctx, 33, thunk_omset_rt as *mut c_void, &ORIG_OMSET_RT);
    hook_slot("obs OMSetRTUAV", ctx, 34, thunk_omset_rt_uav as *mut c_void, &ORIG_OMSET_RTUAV);
    hook_slot("obs ClearDepthStencilView", ctx, 53, thunk_clear_dsv as *mut c_void, &ORIG_CLEAR_DSV);
    // Geometry workload hooks belong here, not in install_context_hooks: FC3
    // creates several devices and the world renders on a later immediate context
    // that only ever gets the observation hooks, so draw-call instrumentation on
    // the first context saw zero calls while OMSetRenderTargets kept firing.
    hook_slot("obs DrawIndexed", ctx, 12, thunk_draw_indexed as *mut c_void, &ORIG_DRAW_INDEXED);
    hook_slot("obs Draw", ctx, 13, thunk_draw as *mut c_void, &ORIG_DRAW);
    hook_slot("obs DrawIndexedInstanced", ctx, 20, thunk_draw_indexed_instanced as *mut c_void, &ORIG_DRAW_INDEXED_INSTANCED);
    hook_slot("obs DrawInstanced", ctx, 21, thunk_draw_instanced as *mut c_void, &ORIG_DRAW_INSTANCED);
    hook_slot("obs OMSetDepthStencilState", ctx, 36, thunk_om_set_dss as *mut c_void, &ORIG_OM_SET_DSS);
    hook_slot("obs PSSetShaderResources", ctx, 5, thunk_psr as *mut c_void, &ORIG_PSR);
    hook_slot("obs DrawAuto", ctx, 38, thunk_draw_auto as *mut c_void, &ORIG_DRAW_AUTO);
    hook_slot("obs DrawIndexedInstancedIndirect", ctx, 39, thunk_draw_ii_ind as *mut c_void, &ORIG_DRAW_II_IND);
    hook_slot("obs DrawInstancedIndirect", ctx, 40, thunk_draw_i_ind as *mut c_void, &ORIG_DRAW_I_IND);
}

/// [dsv2] Log every DSV the device creates with its source resource pointer, so
/// the scene's depth binding can be tied back to a tracked depth texture.
unsafe extern "system" fn thunk_create_dsv(
    this: *mut c_void,
    p_resource: *mut c_void,
    p_desc: *const c_void,
    pp_dsv: *mut *mut c_void,
) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(ORIG_CREATE_DSV.load(Ordering::Relaxed));
    let hr = f(this, p_resource, p_desc, pp_dsv);
    if hr == 0 && !pp_dsv.is_null() {
        note_dsv_tex(*pp_dsv, p_resource);
    }
    let k = DSVCREATE_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 24 {
        let dsv = if pp_dsv.is_null() { std::ptr::null_mut() } else { *pp_dsv };
        log(format!("dsvcreate#{k} res={:p} hr={hr:#x} dsv={:p}", p_resource, dsv));
    }
    hr
}

/// [dsv2] Log every context the device hands out via GetImmediateContext and
/// observation-hook it. The returned context may carry a heap vtable (the first
/// one does), so the vtable is logged with it.
// SRV creation and binding: the engine sampling its own depth is the moment the
// scene depth is provably present, and it needs no draw-call hooks to observe.
unsafe extern "system" fn thunk_create_srv(
    this: *mut c_void,
    p_resource: *mut c_void,
    p_desc: *const c_void,
    pp_srv: *mut *mut c_void,
) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(ORIG_CREATE_SRV.load(Ordering::Relaxed));
    let hr = f(this, p_resource, p_desc, pp_srv);
    if hr == 0 && !pp_srv.is_null() {
        note_srv_tex(*pp_srv, p_resource);
    }
    hr
}

unsafe extern "system" fn thunk_psr(
    this: *mut c_void,
    start_slot: u32,
    num_views: u32,
    pp_views: *const *mut c_void,
) {
    let f: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void) =
        std::mem::transmute(ORIG_PSR.load(Ordering::Relaxed));
    if !pp_views.is_null() {
        for i in 0..num_views.min(32) {
            crate::taa::psr_snapshot(this, *pp_views.add(i as usize));
        }
    }
    f(this, start_slot, num_views, pp_views)
}

unsafe extern "system" fn thunk_get_imm_ctx(this: *mut c_void, pp_ctx: *mut *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(ORIG_GET_IMM_CTX.load(Ordering::Relaxed));
    f(this, pp_ctx);
    if !pp_ctx.is_null() {
        let ctx = *pp_ctx;
        let k = GETIMM_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 20 {
            let vt = if ctx.is_null() { std::ptr::null_mut() } else { *(ctx as *mut *mut c_void) };
            log(format!("getimmctx#{k} dev={:p} ctx={:p} vt={:p}", this, ctx, vt));
        }
        ensure_obs_hooks(ctx);
    }
}

/// [dsv2] Same for deferred contexts: the renderer may bind on a deferred context
/// and execute via ExecuteCommandList, which no existing hook observes.
unsafe extern "system" fn thunk_create_deferred(
    this: *mut c_void,
    flags: u32,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(ORIG_CREATE_DEFERRED.load(Ordering::Relaxed));
    let hr = f(this, flags, pp_ctx);
    let k = DEFERRED_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 20 {
        let ctx = if pp_ctx.is_null() { std::ptr::null_mut() } else { *pp_ctx };
        log(format!("deferred#{k} dev={:p} flags={flags} hr={hr:#x} ctx={:p}", this, ctx));
    }
    if hr == 0 && !pp_ctx.is_null() {
        ensure_obs_hooks(*pp_ctx);
    }
    hr
}

/// Patch the context slots we observe. Returns true only if every slot is hooked,
/// so the caller's guard is left unset when any patch failed and a later attempt
/// can retry them.
// --- geometry workload per bound DSV ----------------------------------------
// "Which attachment receives the world's depth" is a question about draw calls,
// not about bindings: a DSV can stay bound all frame with depth writes off, and
// the buffer that gets the scene may not be the one bound at Present. Slots come
// from um/d3d11.h ID3D11DeviceContext, anchored on the numbering the runtime
// already verifies (Map=14, OMSetRenderTargets=33, ClearDepthStencilView=53).
static ORIG_DRAW_INDEXED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_INDEXED_INSTANCED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_INSTANCED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_OM_SET_DSS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PSR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_AUTO: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_II_IND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAW_I_IND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static LAST_DSS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DSS_LOGGED: AtomicU32 = AtomicU32::new(0);
// Per-context draw counters: which context actually issues geometry, and whether
// a DSV was bound when it did. An empty table with binds present means the
// geometry lives on a context the hooks never saw.
static DRAW_PER_CTX: OnceLock<Mutex<std::collections::HashMap<usize, (u64, u64)>>> =
    OnceLock::new();
// DSV view -> source texture. The rebind snapshot needs the texture behind the
// view that is about to be replaced; CreateDepthStencilView is the only place
// that pairing is visible.
static DSV_TEX: OnceLock<Mutex<std::collections::HashMap<usize, usize>>> = OnceLock::new();

pub fn note_dsv_tex(view: *mut c_void, tex: *mut c_void) {
    if view.is_null() || tex.is_null() {
        return;
    }
    let mut m = DSV_TEX.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().unwrap();
    if m.len() < 64 {
        m.insert(view as usize, tex as usize);
    }
}

static SRV_TEX: OnceLock<Mutex<std::collections::HashMap<usize, usize>>> = OnceLock::new();

pub fn note_srv_tex(srv: *mut c_void, tex: *mut c_void) {
    if srv.is_null() || tex.is_null() {
        return;
    }
    let mut m = SRV_TEX.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().unwrap();
    if m.len() < 512 {
        m.insert(srv as usize, tex as usize);
    }
}

pub fn srv_texture(srv: *mut c_void) -> *mut c_void {
    match SRV_TEX.get() {
        Some(m) => match m.lock().unwrap().get(&(srv as usize)) {
            Some(t) => *t as *mut c_void,
            None => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

pub fn dsv_texture(view: *mut c_void) -> *mut c_void {
    match DSV_TEX.get() {
        Some(m) => match m.lock().unwrap().get(&(view as usize)) {
            Some(t) => *t as *mut c_void,
            None => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}
// Draw workload grouped by bound DSV view: draws, and vertices/indices submitted.
static DSV_WORK: OnceLock<Mutex<std::collections::HashMap<usize, (u64, u64)>>> =
    OnceLock::new();

type DrawIndexedFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, i32);
type DrawFn = unsafe extern "system" fn(*mut c_void, u32, u32);
type DrawIndexedInstancedFn =
    unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32);
type DrawInstancedFn = unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32);
type OmSetDssFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);

// Draw-hook visibility counters. An empty workload table is ambiguous between
// "the hook never fires" and "draws run with no DSV bound", and the two have
// different fixes, so count every call and every call with a bound DSV.
static DRAWS_SEEN: AtomicU64 = AtomicU64::new(0);
static DRAWS_WITH_DSV: AtomicU64 = AtomicU64::new(0);
static DRAW_CTXS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();

unsafe fn note_draw(this: *mut c_void, dsv: *mut c_void, n: u64) {
    DRAWS_SEEN.fetch_add(1, Ordering::Relaxed);
    let mut seen = DRAW_CTXS.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
    let k = this as usize;
    if !seen.contains(&k) && seen.len() < 8 {
        seen.push(k);
    }
    drop(seen);
    if dsv.is_null() {
        return;
    }
    DRAWS_WITH_DSV.fetch_add(1, Ordering::Relaxed);
    let mut pc = DRAW_PER_CTX
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap();
    let e = pc.entry(k).or_insert((0, 0));
    e.0 += 1;
    e.1 += 1;
    drop(pc);
    let mut m = DSV_WORK
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap();
    let e = m.entry(dsv as usize).or_insert((0, 0));
    e.0 += 1;
    e.1 += n;
}

/// (draw calls seen, draw calls with a bound DSV, contexts that saw draws).
pub fn draw_stats() -> (u64, u64, Vec<usize>) {
    let ctxs = match DRAW_CTXS.get() {
        Some(m) => m.lock().unwrap().clone(),
        None => Vec::new(),
    };
    (
        DRAWS_SEEN.load(Ordering::Relaxed),
        DRAWS_WITH_DSV.load(Ordering::Relaxed),
        ctxs,
    )
}

unsafe extern "system" fn thunk_draw_indexed(
    this: *mut c_void,
    p_index_buffer: *mut c_void,
    count: u32,
    start: u32,
    base: i32,
) {
    let f: DrawIndexedFn = std::mem::transmute(ORIG_DRAW_INDEXED.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), count as u64);
    f(this, p_index_buffer, count, start, base)
}

unsafe extern "system" fn thunk_draw(this: *mut c_void, count: u32, start: u32) {
    let f: DrawFn = std::mem::transmute(ORIG_DRAW.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), count as u64);
    f(this, count, start)
}

unsafe extern "system" fn thunk_draw_indexed_instanced(
    this: *mut c_void,
    count_per_instance: u32,
    instance_count: u32,
    start_index: u32,
    base_vertex: i32,
    start_instance: u32,
) {
    let f: DrawIndexedInstancedFn =
        std::mem::transmute(ORIG_DRAW_INDEXED_INSTANCED.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), (count_per_instance as u64) * (instance_count as u64));
    f(this, count_per_instance, instance_count, start_index, base_vertex, start_instance)
}

unsafe extern "system" fn thunk_draw_instanced(
    this: *mut c_void,
    count_per_instance: u32,
    instance_count: u32,
    start_vertex: u32,
    start_instance: u32,
) {
    let f: DrawInstancedFn = std::mem::transmute(ORIG_DRAW_INSTANCED.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), (count_per_instance as u64) * (instance_count as u64));
    f(this, count_per_instance, instance_count, start_vertex, start_instance)
}

// Indirect draws: the CPU never sees a vertex count, so they are counted as one
// draw each with zero vertices. If the renderer is GPU-driven these are the only
// geometry entry points that exist, and the direct-draw hooks would see nothing.
unsafe extern "system" fn thunk_draw_auto(this: *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void) =
        std::mem::transmute(ORIG_DRAW_AUTO.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    f(this)
}

unsafe extern "system" fn thunk_draw_ii_ind(
    this: *mut c_void,
    p_index_buffer: *mut c_void,
    p_args: *mut c_void,
) {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) =
        std::mem::transmute(ORIG_DRAW_II_IND.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    f(this, p_index_buffer, p_args)
}

unsafe extern "system" fn thunk_draw_i_ind(this: *mut c_void, p_args: *mut c_void, offset: u32) {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) =
        std::mem::transmute(ORIG_DRAW_I_IND.load(Ordering::Relaxed));
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    f(this, p_args, offset)
}

unsafe extern "system" fn thunk_om_set_dss(this: *mut c_void, dss: *mut c_void, stencil_ref: u32) {
    let f: OmSetDssFn = std::mem::transmute(ORIG_OM_SET_DSS.load(Ordering::Relaxed));
    let prev = LAST_DSS.load(Ordering::Relaxed);
    LAST_DSS.store(dss, Ordering::Relaxed);
    if dss != prev {
        let k = DSS_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 40 {
            log(format!("omset_dss#{k} dss={:p} prev={:p} stencil_ref={}", dss, prev, stencil_ref));
        }
    }
    f(this, dss, stencil_ref)
}

/// Per-DSV draw workload snapshot, for the resolve image's Present hook.
pub fn dsv_work_snapshot() -> Vec<(usize, u64, u64)> {
    match DSV_WORK.get() {
        Some(m) => m.lock().unwrap().iter().map(|(k, v)| (*k, v.0, v.1)).collect(),
        None => Vec::new(),
    }
}

/// (context, draws with a bound DSV, draws total) per hooked context.
pub fn draw_per_ctx() -> Vec<(usize, u64, u64)> {
    match DRAW_PER_CTX.get() {
        Some(m) => m.lock().unwrap().iter().map(|(k, v)| (*k, v.0, v.1)).collect(),
        None => Vec::new(),
    }
}

pub fn dsv_work_reset() {
    if let Some(m) = DSV_WORK.get() {
        m.lock().unwrap().clear();
    }
}

unsafe fn install_context_hooks(ctx: *mut c_void) -> bool {
    if ctx.is_null() {
        return false;
    }
    let mut ok = true;
    ok &= hook_slot("Map", ctx, 14, thunk_map as *mut c_void, &ORIG_MAP);
    ok &= hook_slot("Unmap", ctx, 15, thunk_unmap as *mut c_void, &ORIG_UNMAP);
    ok &= hook_slot("OMSetRenderTargets", ctx, 33, thunk_omset_rt as *mut c_void, &ORIG_OMSET_RT);
    ok &= hook_slot("OMSetRTUAV", ctx, 34, thunk_omset_rt_uav as *mut c_void, &ORIG_OMSET_RTUAV);
    ok &= hook_slot("RSSetViewports", ctx, 44, thunk_set_viewports as *mut c_void, &ORIG_SET_VIEWPORTS);
    ok &= hook_slot("UpdateSubresource", ctx, 48, thunk_update_subresource as *mut c_void, &ORIG_UPDATE_SUBRES);
    ok &= hook_slot("PSSetConstantBuffers", ctx, 16, thunk_pscb as *mut c_void, &ORIG_PSCB);
    ok &= hook_slot("VSSetConstantBuffers", ctx, 7, thunk_vscb as *mut c_void, &ORIG_VSCB);
    ok
}

unsafe fn install_swapchain_hooks(sc: *mut c_void) -> bool {
    if sc.is_null() {
        return false;
    }
    hook_slot("Present", sc, 8, thunk_present as *mut c_void, &ORIG_PRESENT)
}

unsafe fn on_device_created(dev: *mut c_void, ctx: *mut c_void) {
    if !dev.is_null() {
        log(format!("device={:p}", dev));
    }
    // Store the device only alongside the context that gets hooked. Far Cry 3
    // creates several devices, and overwriting DEVICE on each one left it
    // pointing at a different — often already freed — object than CTX, so
    // CreateBuffer was called through a dead vtable (slot 3 read back as
    // 0xaaaaaa00, the freed-memory fill) and took the process down.
    if !ctx.is_null() && CTX_HOOKED.load(Ordering::Relaxed) == 0 {
        if !dev.is_null() {
            DEVICE.store(dev, Ordering::Relaxed);
            log(format!("paired device for hooked context={:p}", dev));
        }
        CTX.store(ctx, Ordering::Relaxed);
        log(format!("immediate context={:p}", ctx));
        if install_context_hooks(ctx) {
            CTX_HOOKED.store(1, Ordering::Relaxed);
        }
        ensure_clear_hook(ctx);
    }
    // [dsv2] Every device's immediate context gets the observation hooks, not
    // just the first: on native the render path may live on a later device's
    // context, and LAST_DSV staying null means we are looking at the wrong one.
    ensure_obs_hooks(ctx);
    ensure_device_hooks(dev);
}

/// Hook ID3D11Device::CreateTexture2D so the game's depth-stencil texture can be
/// found. Idempotent per image.
///
/// This is called from two places on purpose. FC3 reaches it through
/// D3D11CreateDeviceAndSwapChain, so one image holds the device, the context and
/// the swapchain. The smoketest splits them across the two images instead, and
/// the image that owns the Present hook then has to find the device itself — see
/// taa::device_and_context. Whichever image ends up driving the resolve needs its
/// own depth-texture notifications, so each one hooks the device it can reach.
/// Hooking twice is harmless: the second image captures the first image's thunk
/// as its "original" and the calls chain through to the native DLL exactly once each.
pub(crate) unsafe fn ensure_device_hooks(dev: *mut c_void) {
    if dev.is_null() || DEV_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    let mut ok = true;
    if !hook_slot(
        "CreateTexture2D",
        dev,
        5,
        thunk_create_texture2d as *mut c_void,
        &ORIG_CREATE_TEX2D,
    ) {
        ok = false;
    }
    // [dsv2] discovery hooks: DSV creation (slot 10), deferred contexts (27),
    // GetImmediateContext (40). Device vtables are shared across devices, so
    // hooking once covers every device the runtime creates.
    if !hook_slot("CreateDepthStencilView", dev, 10, thunk_create_dsv as *mut c_void, &ORIG_CREATE_DSV) {
        ok = false;
    }
    if !hook_slot("CreateDeferredContext", dev, 27, thunk_create_deferred as *mut c_void, &ORIG_CREATE_DEFERRED) {
        ok = false;
    }
    if !hook_slot("GetImmediateContext", dev, 40, thunk_get_imm_ctx as *mut c_void, &ORIG_GET_IMM_CTX) {
        ok = false;
    }
    if !hook_slot("CreateShaderResourceView", dev, 7, thunk_create_srv as *mut c_void, &ORIG_CREATE_SRV) {
        ok = false;
    }
    if ok {
        DEV_HOOKED.store(1, Ordering::Relaxed);
    }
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