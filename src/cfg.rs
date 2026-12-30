//! Runtime settings, shared process-wide.
//!
//! One settings object in a named file mapping section (`Local\FC3TAA_Cfg`),
//! created by whichever part of the process touches it first; hook paths read
//! live settings, the Present hook owns resolve/HUD writes, external tools read
//! the same bytes. Values are initialised from `FC3_TAA_*` environment
//! variables, so an unmodified launch behaves identically.
//!
//! Layout is 32-bit words at fixed offsets; floats and 64-bit values are stored
//! as bit patterns. Words are read/written volatile; aligned 32-bit access is
//! atomic on x86, so no tearing matters beyond a value changing between reads —
//! which is the point of a runtime knob.

use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;


#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(
        h_file: *mut c_void,
        p_sa: *const c_void,
        fl_protect: u32,
        dw_max_high: u32,
        dw_max_low: u32,
        p_name: *const u16,
    ) -> *mut c_void;
    fn MapViewOfFile(
        h_file: *mut c_void,
        dw_access: u32,
        dw_off_high: u32,
        dw_off_low: u32,
        dw_bytes: usize,
    ) -> *mut c_void;
}

const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_READ: u32 = 0x0004;
const FILE_MAP_WRITE: u32 = 0x0002;

pub const SHM_NAME: &str = "Local\\FC3TAA_Cfg";
const SHM_SIZE: usize = 1024;
/// Written last by the initialising image so a reader never sees magic before
/// fields. All initialisers derive identical values from the same environment,
/// so a race converges instead of corrupting.
pub const MAGIC: u32 = 0x4643_4366; // "FCcf"

// Word offsets.
pub const OFF_MAGIC: usize = 0;
pub const OFF_FLAGS_A: usize = 4;
pub const OFF_SHOWDEPTH: usize = 12; // f32 bits
const OFF_HW: usize = 20; // f32 bits
const OFF_DT: usize = 24; // f32 bits
const OFF_POSW: usize = 28; // f32 bits
/// Jitter pattern selector (`JPAT_*`), u32.
const OFF_JPAT: usize = 32;
/// Runtime toggle for accepting sky-onto-geometry history taps, f32 bits.
/// Default 0.0 keeps sky history restricted to earlier sky. `FC3_TAA_SKYGEOM=1` bypasses the guard.
const OFF_SKYGEOM: usize = 36;
/// Motion-vector stage on/off, f32 bits. Default 0.0 (off): the stage searches a
/// window of the history frame per pixel the camera-only reprojection misses.
/// `FC3_TAA_MOTIONVEC`.
const OFF_MOTIONVEC: usize = 40;
/// Motion-vector search radius in pixels, f32 bits. Default 3.0 (7x7 window).
/// `FC3_TAA_MVRAD`.
const OFF_MVRAD: usize = 44;
const OFF_LOGBUDGET: usize = 56;
/// Bumped by the HUD when the log budget changes, so the logger re-opens its
/// line counter.
const OFF_COUNTER_GEN: usize = 80;
const OFF_DEPTH_DEBUG_RANGE: usize = 84; // f32 bits
const DEFAULT_DEPTH_DEBUG_RANGE: f32 = 24.0;
pub const MIN_DEPTH_DEBUG_RANGE: f32 = 5.0;
pub const MAX_DEPTH_DEBUG_RANGE: f32 = 200.0;
/// Post-resolve sharpen amount (f32 bits), clamped to [0,1] wherever it enters
/// the section. `FC3_TAA_SHARPEN_AMT` seeds it; the HUD and console tune it.
const OFF_SHARPEN_AMT: usize = 88;
const OFF_MOTION_DEBUG: usize = 92;
const DEFAULT_SHARPEN: f32 = 0.25;
const DEFAULT_MVRAD: f32 = 3.0;
pub const MIN_MVRAD: f32 = 1.0;
pub const MAX_MVRAD: f32 = 8.0;

// FLAGS_A bits.
pub const B_TAA: u32 = 1 << 0;
pub const B_CAM: u32 = 1 << 8;
pub const B_JITTER: u32 = 1 << 10;
/// Motion-correct cyclic accumulation (box over the jitter cycle). Off by
/// default so the EMA resolve is untouched until verified.
pub const B_CYCLIC: u32 = 1 << 17;
// Stage 7: the stage-5 `B_DEPTHSEL` / `FC3_TAA_DEPTHSEL` switch is gone;
// `depthsys` is the sole depth authority, unconditionally.
/// Request the FXAA-off override. Enabled by default; the HUD toggles it and
/// `FC3_TAA_FXAA=0` seeds it off.
pub const B_FXAA_OFF: u32 = 1 << 12;
/// Stage-6 async validation switch (`REDESIGN_SPEC` §7 stage-6 row, §1.8):
/// per-capture contract-S/C validation copies + EVENT query enqueued on the
/// issuing context, ingested at Present, contract I checks the published slot
/// each frame. Off by default: stages 2–5 behavior is untouched until flipped.
/// `FC3_TAA_VALIDATE=1` seeds it at startup.
pub const B_VALIDATE: u32 = 1 << 13;
/// Contract R switch (§1.3.1): resolve-sampling diagnostic pass. Off by default
/// AND fail-closed — execution also requires the §1.7 issuance gate, which
/// stage 1 reported inconclusive (V10). `FC3_TAA_VSAMPLE=1` seeds it at startup.
pub const B_VSAMPLE: u32 = 1 << 14;
/// Crash-investigation trace (diagnostic): entry/exit of every hooked D3D11
/// method, DSV transitions, resolve begin/end and resource destruction, each
/// stamped with thread id, written to logs/crash.log outside the proxy.log
/// budget. Off by default; `FC3_TAA_CRASHLOG=1` enables it. Intended for the
/// `diagnostic` cargo profile (see Cargo.toml).
pub const B_CRASHLOG: u32 = 1 << 20;
/// In-process crash dump writer (`FC3_TAA_DUMP=1`, `crashdump.rs`): vectored
/// exception handler writes a full process dump on the first hardware
/// exception, independent of WER LocalDumps policy.
pub const B_DUMP: u32 = 1 << 21;
const B_MOTION_CLARITY: u32 = 1 << 22;
const B_STATIC_EDGE_TRIAL: u32 = 1 << 23;
const B_WEAPON_MASK: u32 = 1 << 24;
/// Diagnostic (§14): bypass the static path's per-pixel phase-repeat colour check so
/// every pixel takes the four-tap average when the static path is armed.
pub const B_FORCE_ACCEPT: u32 = 1 << 16;
/// Ring-phase logging (§14 H2) on/off. Default ON; the HUD Logging tab toggles it.
pub const B_RING_LOG: u32 = 1 << 25;
pub const B_MOTION_EDGE_COVERAGE: u32 = 1 << 26;
/// Proxy console on/off. Off by default; `FC3_TAA_CONSOLE=1` enables the
/// backtick console (`docs/CONSOLE.md`). Startup-latched, not a console command.
pub const B_CONSOLE: u32 = 1 << 27;
/// Post-resolve sharpen pass (TAA_PLAN M1): a 3x3 unsharp over the resolved
/// frame, drawn as its own fullscreen pass so the ping-pong history stays raw.
/// Off by default until the M1 A/B verdict. `FC3_TAA_SHARPEN=1` seeds it.
pub const B_SHARPEN: u32 = 1 << 28;
/// Opt-in wind-foliage vector replay and Halton-fallback history injection.
/// Off by default; `FC3_TAA_FOLIAGE_VECTORS=1` seeds it (legacy alias:
/// `FC3_TAA_PALM_VECTORS`).
pub const B_FOLIAGE_VECTORS: u32 = 1 << 29;
/// Automatic NPC vector replay on/off (`B_AUTO_NPC`). Off by default;
/// `FC3_TAA_AUTO_NPC_VECTORS=1` seeds it. A runtime HUD/console toggle: candidate
/// NPC shaders are recorded unconditionally, so arming this needs no relaunch.
pub const B_AUTO_NPC: u32 = 1 << 18;
/// Experimental stable-grid current reconstruction, opt-in at runtime.
pub const B_STABLE_CURRENT: u32 = 1 << 19;
/// Benchmark-mode resolve bypass: benchmark launches never register
/// `STATE_IN_GAME`, and the pre-ui resolve triggers (ui_boundary.rs) are gated
/// on it, so resolve — and with it the foliage vectors — never runs there.
/// `FC3_TAA_BENCH_RESOLVE=1` lifts both gates so a `-spawnpos` benchmark run
/// composites vectors. Diagnostic only; off by default.
pub const B_BENCH_RESOLVE: u32 = 1 << 30;
/// Diagnostics on/off: the Map/Unmap lifecycle (`ml:`) lines, persistent-map and
/// UpdateSubresource probes, per-hook discovery lines. Gating it off removes the
/// periodic full-map scans from the render thread without losing any functional
/// path. Off by default; `FC3_TAA_DIAG=1` enables it, HUD Logging tab toggles it.
pub const B_DIAG: u32 = 1 << 11;

// Jitter pattern values (OFF_JPAT). Rook is the historical 2x2 grid
// at +-0.25 px; Halton samples with a low-discrepancy (2,3) sequence.
// `FC3_TAA_JPAT` seeds it; the HUD's TAA tab switches it at runtime.
pub const JPAT_ROOK: u32 = 0;
pub const JPAT_HALTON: u32 = 1;

struct CfgPtr(*mut u8);
unsafe impl Send for CfgPtr {}
unsafe impl Sync for CfgPtr {}

/// Degraded mode: if the named section cannot be mapped, settings live in a
/// per-image copy; HUD changes then affect only this image. The warning is
/// logged once so the disagreement is never silent.
static LOCAL_WORDS: OnceLock<std::sync::Mutex<[u32; SHM_SIZE / 4]>> = OnceLock::new();
static LOCAL_WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
fn init_words() -> [u32; SHM_SIZE / 4] {
    let mut w = [0u32; SHM_SIZE / 4];
    let mut flags = 0u32;
    // Bool semantics: every toggle accepts !="0" except CRASHLOG/DUMP/etc., which
    // require =="1". TAA, JITTER and CAM default ON: a resolve without camera or
    // jitter is inert (no VP for reprojection; no sub-pixel sampling to
    // converge). CYCLIC and DIAG default OFF.
    if env_ne0("FC3_TAA", true) { flags |= B_TAA; }
    if env_ne0("FC3_TAA_CAM", true) { flags |= B_CAM; }
    if env_ne0("FC3_TAA_JITTER", true) { flags |= B_JITTER; }
    if env_ne0("FC3_TAA_CYCLIC", false) { flags |= B_CYCLIC; }
    // FXAA-off override defaults ON: the game's FXAA competes with the TAA resolve.
    if env_ne0("FC3_TAA_FXAA", true) { flags |= B_FXAA_OFF; }
    if env_ne0("FC3_TAA_DIAG", false) { flags |= B_DIAG; }
    if env_ne0("FC3_TAA_VALIDATE", false) { flags |= B_VALIDATE; }
    if env_ne0("FC3_TAA_VSAMPLE", false) { flags |= B_VSAMPLE; }
    if env_eq1("FC3_TAA_CRASHLOG") { flags |= B_CRASHLOG; }
    if env_eq1("FC3_TAA_DUMP") { flags |= B_DUMP; }
    if env_eq1("FC3_TAA_CONSOLE") { flags |= B_CONSOLE; }
    if env_eq1("FC3_TAA_MOTION_CLARITY") { flags |= B_MOTION_CLARITY; }
    if env_eq1("FC3_TAA_STATIC_EDGE_TRIAL") { flags |= B_STATIC_EDGE_TRIAL; }
    if env_ne0("FC3_TAA_WEAPON_MASK_TRIAL", true) { flags |= B_WEAPON_MASK; }
    if env_eq1("FC3_TAA_FORCE_ACCEPT") { flags |= B_FORCE_ACCEPT; }
    if env_ne0("FC3_TAA_RING_LOG", true) { flags |= B_RING_LOG; }
    if env_eq1("FC3_TAA_MOTION_EDGE_COVERAGE") { flags |= B_MOTION_EDGE_COVERAGE; }
    if env_eq1("FC3_TAA_SHARPEN") { flags |= B_SHARPEN; }
    if env_eq1("FC3_TAA_FOLIAGE_VECTORS") || env_eq1("FC3_TAA_PALM_VECTORS") { flags |= B_FOLIAGE_VECTORS; }
    if env_eq1("FC3_TAA_AUTO_NPC_VECTORS") { flags |= B_AUTO_NPC; }
    if env_eq1("FC3_TAA_STABLE_CURRENT") { flags |= B_STABLE_CURRENT; }
    if env_eq1("FC3_TAA_BENCH_RESOLVE") { flags |= B_BENCH_RESOLVE; }

    w[OFF_MAGIC / 4] = 0; // magic written last
    w[OFF_FLAGS_A / 4] = flags;
    w[OFF_SHOWDEPTH / 4] = env_f32("FC3_TAA_SHOWDEPTH").unwrap_or(0.0).to_bits();
    w[OFF_MOTION_DEBUG / 4] = 0;
    w[OFF_SKYGEOM / 4] = env_f32("FC3_TAA_SKYGEOM").unwrap_or(0.0).to_bits();
    // Motion vectors default OFF: per-pixel search cost unknown until measured
    // (docs/MOTION_VECTOR.md).
    w[OFF_MOTIONVEC / 4] = env_f32("FC3_TAA_MOTIONVEC").unwrap_or(0.0).to_bits();
    w[OFF_MVRAD / 4] = env_f32("FC3_TAA_MVRAD").unwrap_or(DEFAULT_MVRAD).to_bits();
    // 0.5, not 0.0: measured softening grows with history weight over jittered
    // FXAA'd frames (TAA_AUDIT.md §3); 0.5 is the audit's recommended start.
    w[OFF_HW / 4] = env_f32("FC3_TAA_HW").map_or(0.5, clamp_hw).to_bits();
    // 0.2, not 0.0: the per-sample field sits near 1.086, so an exact ==1.0 test
    // rejected the real camera (TAA_AUDIT.md §5).
    w[OFF_DT / 4] = env_f32("FC3_TAA_DT").unwrap_or(0.2).to_bits();
    w[OFF_POSW / 4] = env_f32("FC3_TAA_POSW").unwrap_or(0.2).to_bits();
    // Halton is the default since the 2026-12-27 M1 operator verdict: rook
    // shimmers in motion under the rook repeat-cycle gate, halton removes
    // motion aliasing better (residual aliased edges remain either way).
    // Note taa.rs grid_eligible is rook-only, so halton runs outside the
    // motion grid's repeat machinery — the configuration the operator tested.
    w[OFF_JPAT / 4] = std::env::var("FC3_TAA_JPAT")
        .ok()
        .and_then(|v| parse_jpat(&v))
        .unwrap_or(JPAT_HALTON);
    w[OFF_SHARPEN_AMT / 4] = env_f32("FC3_TAA_SHARPEN_AMT").map_or(DEFAULT_SHARPEN, clamp_sharpen).to_bits();
    w[OFF_LOGBUDGET / 4] = env_u32("FC3_TAA_LOGBUDGET").unwrap_or(200_000);
    w[OFF_COUNTER_GEN / 4] = 0;
    w[OFF_DEPTH_DEBUG_RANGE / 4] = DEFAULT_DEPTH_DEBUG_RANGE.to_bits();
    w
}


// Pure parse cores. The env_* wrappers are thin I/O around these, so the
// semantics are unit-testable without touching the (global, test-racing)
// process environment.

fn parse_eq1(v: &str) -> bool {
    v == "1"
}

fn parse_ne0(v: &str) -> bool {
    v != "0"
}

fn parse_f32(v: &str) -> Option<f32> {
    v.trim().parse::<f32>().ok()
}

fn parse_u32(v: &str) -> Option<u32> {
    v.parse().ok()
}

/// Jitter pattern name or index. Empty means the default (halton).
fn parse_jpat(v: &str) -> Option<u32> {
    match v.trim().to_ascii_lowercase().as_str() {
        "" | "rook" | "0" => Some(JPAT_ROOK),
        "halton" | "1" => Some(JPAT_HALTON),
        _ => None,
    }
}

/// History weight is clamped to [0,1] wherever it enters the section, so the
/// resolve never blends outside that range.
fn clamp_hw(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Sharpen amount is clamped to [0,1] wherever it enters the section, so the
/// sharpen pass never amplifies past full lift (1.0) or runs negative.
fn clamp_sharpen(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn env_eq1(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| parse_eq1(&v))
}

fn env_ne0(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| parse_ne0(&v))
}

fn env_f32(name: &str) -> Option<f32> {
    std::env::var(name).ok().and_then(|v| parse_f32(&v))
}

fn env_u32(name: &str) -> Option<u32> {
    std::env::var(name).ok().and_then(|v| parse_u32(&v))
}

#[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
unsafe fn init_shared() -> Option<*mut u8> {
    let name: Vec<u16> = SHM_NAME.encode_utf16().chain(std::iter::once(0)).collect();
    let h = CreateFileMappingW(ptr::null_mut(), ptr::null(), PAGE_READWRITE, 0, SHM_SIZE as u32, name.as_ptr());
    if h.is_null() {
        return None;
    }
    let v = MapViewOfFile(h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SHM_SIZE);
    if v.is_null() {
        None
    } else {
        Some(v.cast::<u8>())
    }
}

fn shared() -> Option<*mut u8> {
    static P: OnceLock<Option<CfgPtr>> = OnceLock::new();
    P.get_or_init(|| match unsafe { init_shared() } {
        Some(p) => {
            // Guarantee the section holds this run's environment-derived defaults
            // before ANY reader can see it. Magic is written last; concurrent
            // initialisers derive identical values, so they converge.
            unsafe {
                if rd(p, OFF_MAGIC) != MAGIC {
                    let w = init_words();
                    for (i, v) in w.iter().enumerate() {
                        wr(p, i * 4, *v);
                    }
                    wr(p, OFF_MAGIC, MAGIC);
                }
            }
            Some(CfgPtr(p))
        }
        None => None,
    })
    .as_ref()
    .map(|s| s.0)
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
unsafe fn rd(p: *mut u8, off: usize) -> u32 {
    ptr::read_volatile(p.add(off) as *const u32)
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
unsafe fn wr(p: *mut u8, off: usize, v: u32) {
    ptr::write_volatile(p.add(off).cast::<u32>(), v);
}

/// Read word `off`. Falls back to the per-image copy when no section exists.
fn word(off: usize) -> u32 {
    if let Some(p) = shared() { unsafe { rd(p, off) } } else {
        if !LOCAL_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log::warn!("cfg: WARNING shared settings section unavailable; settings are per-image only");
        }
        LOCAL_WORDS
            .get_or_init(|| std::sync::Mutex::new(init_words()))
            .lock()
            .unwrap()[off / 4]
    }
}

fn set_word(off: usize, v: u32) {
    if let Some(p) = shared() { unsafe { wr(p, off, v) } } else {
        if !LOCAL_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log::warn!("cfg: WARNING shared settings section unavailable; settings are per-image only");
        }
        LOCAL_WORDS
            .get_or_init(|| std::sync::Mutex::new(init_words()))
            .lock()
            .unwrap()[off / 4] = v;
    }
}

fn rd_f32(off: usize) -> f32 {
    f32::from_bits(word(off))
}

fn set_f32(off: usize, v: f32) {
    set_word(off, v.to_bits());
}

/// Called once from lib.rs `init()`: the section is already initialised
/// (`shared()` guarantees that on first map); this only logs the run's settings
/// so a captured log stays reproducible.
pub fn ensure_initialised() {
    static LOGGED: OnceLock<()> = OnceLock::new();
    if LOGGED.set(()).is_err() {
        return;
    }
    if shared().is_some() {
        log::info!("cfg: initialised from environment");
        log_defaults_line();
    } else {
        let _ = LOCAL_WORDS.get_or_init(|| std::sync::Mutex::new(init_words()));
        log::info!("cfg: initialised per-image (no shared section)");
        log_defaults_line();
    }
}

#[allow(clippy::float_cmp)]  // knob defaults are bit-exact literals; != detects user deviation from default
#[allow(clippy::cast_possible_truncation)]  // compile-time constant well below u32::MAX
fn log_defaults_line() {
    let mut parts: Vec<String> = Vec::new();
    if !flag(B_TAA) { parts.push("taa=0".into()); }
    if !flag(B_CAM) { parts.push("cam=0".into()); }
    if !flag(B_JITTER) { parts.push("jitter=0".into()); }
    if !flag(B_FXAA_OFF) { parts.push("fxaa=game".into()); }
    if word(OFF_JPAT) != JPAT_HALTON { parts.push("jpat=rook".into()); }
    if flag(B_CYCLIC) { parts.push("cyclic=1".into()); }
    if flag(B_STATIC_EDGE_TRIAL) { parts.push("static_edge_trial=1".into()); }
    if flag(B_FORCE_ACCEPT) { parts.push("force_accept=1".into()); }
    if !flag(B_RING_LOG) { parts.push("ring_log=0".into()); }
    if motion_edge_coverage() { parts.push("motion_edge_coverage=1".into()); }
    if flag(B_SHARPEN) { parts.push("sharpen=1".into()); }
    if flag(B_FOLIAGE_VECTORS) { parts.push("foliagevec=1".into()); }
    if flag(B_AUTO_NPC) { parts.push("autonpc=1".into()); }
    if flag(B_STABLE_CURRENT) { parts.push("stablecurrent=1".into()); }
    if !flag(B_WEAPON_MASK) { parts.push("weapon_mask=0".into()); }
    if flag(B_VALIDATE) { parts.push("validate=1".into()); }
    if flag(B_VSAMPLE) { parts.push("vsample=1".into()); }
    if flag(B_CRASHLOG) { parts.push("crashlog=1".into()); }
    let sd = rd_f32(OFF_SHOWDEPTH);
    if sd != 0.0 { parts.push(format!("showdepth={sd}")); }
    let sg = rd_f32(OFF_SKYGEOM);
    if sg != 0.0 { parts.push(format!("skygeom={sg}")); }
    if rd_f32(OFF_MOTIONVEC) != 0.0 { parts.push(format!("motionvec={}", rd_f32(OFF_MOTIONVEC))); }
    if rd_f32(OFF_MVRAD) != DEFAULT_MVRAD { parts.push(format!("mvrad={}", rd_f32(OFF_MVRAD))); }
    let hw = rd_f32(OFF_HW);
    if hw != 0.5 { parts.push(format!("hw={hw}")); }
    let dt = rd_f32(OFF_DT);
    if dt != 0.2 { parts.push(format!("dt={dt}")); }
    let posw = rd_f32(OFF_POSW);
    if posw != 0.2 { parts.push(format!("posw={posw}")); }
    let shamt = rd_f32(OFF_SHARPEN_AMT);
    if shamt != DEFAULT_SHARPEN { parts.push(format!("sharpen_amt={shamt}")); }
    let lb = word(OFF_LOGBUDGET);
    if lb != 200_000 { parts.push(format!("logbudget={lb}")); }
    if parts.is_empty() {
        log::info!("cfg: all settings at defaults");
    } else {
        log::info!("cfg: env overrides: {}", parts.join(" "));
    }
}

// ---------------------------------------------------------------------------
// Getters
// ---------------------------------------------------------------------------

#[must_use]
pub fn taa_enabled() -> bool { flag(B_TAA) }
/// Motion-correct cyclic accumulation on/off (`B_CYCLIC`).
#[must_use]
pub fn cyclic() -> bool { flag(B_CYCLIC) }

pub fn static_edge_trial() -> bool { flag(B_STATIC_EDGE_TRIAL) }

pub fn weapon_mask() -> bool { flag(B_WEAPON_MASK) }

/// Force-accept diagnostic (§14): bypass the static path's per-pixel phase-repeat check.
#[must_use]
pub fn force_accept() -> bool { flag(B_FORCE_ACCEPT) }

#[must_use]
pub fn motion_edge_coverage() -> bool { flag(B_MOTION_EDGE_COVERAGE) }

pub fn set_force_accept(v: bool) { set_flag(B_FORCE_ACCEPT, v); log::info!("cfg: force_accept = {v}"); }

/// Ring-phase logging on/off (`B_RING_LOG`).
#[must_use]
pub fn ring_log() -> bool { flag(B_RING_LOG) }

pub fn set_ring_log(v: bool) { set_flag(B_RING_LOG, v); log::info!("cfg: ring_log = {v}"); }

pub fn set_weapon_mask(v: bool) { set_flag(B_WEAPON_MASK, v); log::info!("cfg: weapon_mask = {v}"); }



/// Whether the FXAA-off override is requested.
#[must_use]
pub fn fxaa_off() -> bool { flag(B_FXAA_OFF) }

/// In-process crash dump writer on/off (`B_DUMP`, diagnostic).
#[must_use]
pub fn dump() -> bool { flag(B_DUMP) }

/// Crash-investigation trace on/off (`B_CRASHLOG`, diagnostic).
#[must_use]
pub fn crashlog() -> bool { flag(B_CRASHLOG) }

/// Proxy console enabled (`B_CONSOLE`, startup-latched via `FC3_TAA_CONSOLE`).
#[must_use]
pub fn console_enabled() -> bool { flag(B_CONSOLE) }
/// Stage-6 async validation on/off (`B_VALIDATE`): staging ring + EVENT
/// queries + Present-time ingestion + contract I (§1.8, §1.3.1).
#[must_use]
pub fn validation() -> bool { flag(B_VALIDATE) }
/// Contract R switch (`B_VSAMPLE`): fail-closed — execution also requires the
/// §1.7 issuance gate, inconclusive per stage 1 (V10).
#[must_use]
pub fn vsample() -> bool { flag(B_VSAMPLE) }
/// Diagnostics on/off (`B_DIAG`): ml/probe/discovery log machinery.
#[must_use]
pub fn diag() -> bool { flag(B_DIAG) }
#[must_use]
pub fn cam_watch() -> bool { flag(B_CAM) }
#[must_use]
pub fn jitter() -> bool { flag(B_JITTER) }
#[must_use]
pub fn motion_clarity() -> bool { flag(B_MOTION_CLARITY) }

pub fn set_motion_clarity(v: bool) {
    set_flag(B_MOTION_CLARITY, v);
    log::info!("cfg: motion clarity = {v}");
}
/// Jitter pattern selector: `JPAT_ROOK` or `JPAT_HALTON` (`OFF_JPAT`).
#[must_use]
pub fn jitter_pattern() -> u32 { word(OFF_JPAT) }
/// The pattern name for logs and the HUD combo.
#[must_use]
pub fn jitter_pattern_name() -> &'static str {
    if jitter_pattern() == JPAT_HALTON { "halton" } else { "rook" }
}
/// Post-resolve sharpen pass on/off (`B_SHARPEN`).
#[must_use]
pub fn sharpen() -> bool { flag(B_SHARPEN) }
/// Wind-foliage vector replay on/off (`B_FOLIAGE_VECTORS`).
#[must_use]
pub fn foliage_vectors() -> bool { flag(B_FOLIAGE_VECTORS) }
/// Automatic NPC vector replay on/off (`B_AUTO_NPC`).
#[must_use]
pub fn auto_npc_vectors() -> bool { flag(B_AUTO_NPC) }

#[must_use]
pub fn stable_current() -> bool { flag(B_STABLE_CURRENT) }

/// Benchmark-mode resolve bypass on/off (`B_BENCH_RESOLVE`).
#[must_use]
pub fn bench_resolve() -> bool { flag(B_BENCH_RESOLVE) }
/// Sharpen amount clamped to [0,1] wherever it enters the section
/// (`OFF_SHARPEN_AMT`); an out-of-range word reads back as the default.
#[must_use]
pub fn sharpen_amount() -> f32 {
    let v = rd_f32(OFF_SHARPEN_AMT);
    if (0.0..=1.0).contains(&v) { v } else { DEFAULT_SHARPEN }
}

#[must_use]
pub fn showdepth() -> f32 { rd_f32(OFF_SHOWDEPTH) }
pub fn motion_debug() -> u32 { word(OFF_MOTION_DEBUG).min(3) }
pub fn set_motion_debug(mode: u32) { set_word(OFF_MOTION_DEBUG, mode.min(3)); }
#[must_use]
pub fn skygeom() -> f32 { rd_f32(OFF_SKYGEOM) }
/// Motion-vector stage on/off (`OFF_MOTIONVEC`).
#[must_use]
pub fn motion_vector() -> bool { rd_f32(OFF_MOTIONVEC) > 0.5 }
/// Motion-vector search radius in pixels, clamped to the shader window's range
/// (`OFF_MVRAD`).
#[must_use]
pub fn motion_radius() -> f32 {
    let radius = rd_f32(OFF_MVRAD);
    if (MIN_MVRAD..=MAX_MVRAD).contains(&radius) {
        radius
    } else {
        DEFAULT_MVRAD
    }
}
#[must_use]
pub fn depth_debug_range() -> f32 {
    let range = rd_f32(OFF_DEPTH_DEBUG_RANGE);
    if (MIN_DEPTH_DEBUG_RANGE..=MAX_DEPTH_DEBUG_RANGE).contains(&range) {
        range
    } else {
        DEFAULT_DEPTH_DEBUG_RANGE
    }
}
#[must_use]
pub fn history_weight() -> f32 { rd_f32(OFF_HW) }
#[must_use]
pub fn depth_threshold() -> f32 { rd_f32(OFF_DT) }
#[must_use]
pub fn pos_w_tol() -> f32 { rd_f32(OFF_POSW) }
#[must_use]
pub fn log_budget() -> u32 { word(OFF_LOGBUDGET) }

/// Counter generation, bumped by the HUD when the log budget changes so the
/// logger re-arms its line counter.
#[must_use]
pub fn counter_gen() -> u32 { word(OFF_COUNTER_GEN) }

pub fn bump_counter_gen() {
    let g = word(OFF_COUNTER_GEN).wrapping_add(1);
    set_word(OFF_COUNTER_GEN, g);
    log::info!("cfg: counter gen -> {g} (log line counter re-arms)");
}

// ---------------------------------------------------------------------------
// Setters (HUD writes; each logs so a captured log shows every change)
// ---------------------------------------------------------------------------

pub fn set_taa_enabled(v: bool) {
    set_flag(B_TAA, v);
    // The temporal path needs both companions: without the camera watch the
    // resolve falls back to jitter-only reprojection, and without jitter there
    // is no sub-pixel sampling to converge onto. Enabling TAA arms both.
    if v {
        if !jitter() {
            set_flag(B_JITTER, true);
            log::info!("cfg: jitter enabled with resolve (required for temporal sampling)");
        }
        if !cam_watch() {
            set_flag(B_CAM, true);
            log::info!("cfg: camera decode enabled with resolve (required for reprojection)");
        }
    }
    log::info!("cfg: taa = {v}");
}

pub fn set_cam_watch(v: bool) { set_flag(B_CAM, v); log::info!("cfg: cam = {v}"); }
pub fn set_jitter(v: bool) { set_flag(B_JITTER, v); log::info!("cfg: jitter = {v}"); }
pub fn set_jitter_pattern(v: u32) {
    let v = if v == JPAT_HALTON { JPAT_HALTON } else { JPAT_ROOK };
    set_word(OFF_JPAT, v);
    log::info!("cfg: jpat = {}", if v == JPAT_HALTON { "halton" } else { "rook" });
}
pub fn set_sharpen(v: bool) { set_flag(B_SHARPEN, v); log::info!("cfg: sharpen = {v}"); }
pub fn set_foliage_vectors(v: bool) { set_flag(B_FOLIAGE_VECTORS, v); log::info!("cfg: foliagevec = {v}"); }
pub fn set_auto_npc_vectors(v: bool) { set_flag(B_AUTO_NPC, v); log::info!("cfg: autonpc = {v}"); }
pub fn set_stable_current(v: bool) { set_flag(B_STABLE_CURRENT, v); log::info!("cfg: stablecurrent = {v}"); }
pub fn set_sharpen_amount(v: f32) {
    // Clamped where it enters the section, mirroring the reader's fallback: an
    // out-of-range word reads back as DEFAULT_SHARPEN, so storing one would be a lie.
    let v = clamp_sharpen(v);
    set_f32(OFF_SHARPEN_AMT, v);
    log::info!("cfg: sharpen_amt = {v}");
}
pub fn set_cyclic(v: bool) { set_flag(B_CYCLIC, v); log::info!("cfg: cyclic = {v}"); }
pub fn set_fxaa_off(v: bool) { set_flag(B_FXAA_OFF, v); log::info!("cfg: fxaa_off = {v}"); }
pub fn set_diag_enabled(v: bool) { set_flag(B_DIAG, v); log::info!("cfg: diag = {v}"); }
pub fn set_validation(v: bool) {
    set_flag(B_VALIDATE, v);
    log::info!("cfg: validate = {v} (stage-6 async validation {}) ", if v { "active" } else { "inactive; TrustedProvenance selection" });
}
pub fn set_vsample(v: bool) {
    set_flag(B_VSAMPLE, v);
    log::info!("cfg: vsample = {v} (contract R — fail-closed while the §1.7 issuance gate is unresolved)");
}

pub fn set_showdepth(v: f32) { set_f32(OFF_SHOWDEPTH, v); log::info!("cfg: showdepth = {v}"); }

pub fn set_depth_debug_range(range: f32) {
    set_f32(OFF_DEPTH_DEBUG_RANGE, range.clamp(MIN_DEPTH_DEBUG_RANGE, MAX_DEPTH_DEBUG_RANGE));
}

pub fn set_history_weight(v: f32) {
    let v = clamp_hw(v);
    set_f32(OFF_HW, v);
    log::info!("cfg: hw = {v}");
}

pub fn set_depth_threshold(v: f32) { set_f32(OFF_DT, v); log::info!("cfg: dt = {v}"); }
pub fn set_pos_w_tol(v: f32) { set_f32(OFF_POSW, v); log::info!("cfg: posw = {v}"); }

pub fn set_log_budget(v: u32) {
    set_word(OFF_LOGBUDGET, v);
    log::info!("cfg: logbudget = {v}");
    bump_counter_gen();
}

// Console-only setters (src/console.rs): the same shared-section writes the HUD
// makes, kept in this module so every runtime knob change logs through one place.
pub fn set_static_edge_trial(v: bool) {
    set_flag(B_STATIC_EDGE_TRIAL, v);
    log::info!("cfg: static_edge_trial = {v}");
}
pub fn set_motion_edge_coverage(v: bool) {
    set_flag(B_MOTION_EDGE_COVERAGE, v);
    log::info!("cfg: motion_edge_coverage = {v}");
}
pub fn set_motion_vector(v: bool) {
    set_f32(OFF_MOTIONVEC, if v { 1.0 } else { 0.0 });
    log::info!("cfg: motionvec = {v}");
}
pub fn set_motion_radius(v: f32) {
    // Clamped where it enters the section, mirroring the reader's fallback: an
    // out-of-range word reads back as DEFAULT_MVRAD, so storing one would be a lie.
    let v = v.clamp(MIN_MVRAD, MAX_MVRAD);
    set_f32(OFF_MVRAD, v);
    log::info!("cfg: mvradius = {v}");
}
pub fn set_skygeom(v: f32) {
    set_f32(OFF_SKYGEOM, v);
    log::info!("cfg: skygeom = {v}");
}

fn flag(bit: u32) -> bool {
    word(OFF_FLAGS_A) & bit != 0
}

fn set_flag(bit: u32, on: bool) {
    let cur = word(OFF_FLAGS_A);
    set_word(OFF_FLAGS_A, if on { cur | bit } else { cur & !bit });
}

// ---------------------------------------------------------------------------
// Startup-only configuration. Unlike the shared-section settings, these knobs
// cannot change at runtime: hooks are installed once at load, the HUD test flag
// is read at first touch. Both DLL images inherit the same environment, so both
// derive identical values.
// ---------------------------------------------------------------------------

/// Pure parse core — testable without touching the process environment.
fn parse_nohooks(v: &str) -> bool {
    v == "1"
}

/// Comma-separated hook names, per element trimmed, empties dropped. Downstream
/// matching is exact: `Map` must not also skip `Unmap`.
fn parse_skip_hooks(s: &str) -> Vec<String> {
    s.split(',')
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

pub struct Startup {
    pub nohooks: bool,
    pub skip_hooks: Vec<String>,
    pub hudtest: bool,
}

impl Startup {
    fn from_env() -> Self {
        Startup {
            nohooks: std::env::var("FC3_TAA_NOHOOKS")
                .is_ok_and(|v| parse_nohooks(&v)),
            skip_hooks: parse_skip_hooks(&std::env::var("FC3_TAA_SKIP_HOOKS").unwrap_or_default()),
            hudtest: std::env::var_os("FC3_TAA_HUDTEST").is_some(),
        }
    }
}

static STARTUP: OnceLock<Startup> = OnceLock::new();

fn startup() -> &'static Startup {
    STARTUP.get_or_init(Startup::from_env)
}

/// True when the proxy loads and forwards but installs no vtable hooks at all.
/// Bisect switch: separates "a hooked call is expensive" from "the proxy's mere
/// presence is expensive".
#[must_use]
pub fn nohooks() -> bool {
    startup().nohooks
}

/// Exact match against the parsed skip list, not substring: `Map` must not
/// silently drop `Unmap` too.
#[must_use]
pub fn hook_skipped(name: &str) -> bool {
    startup().skip_hooks.iter().any(|n| n == name.trim())
}

/// The skip list as a comma-separated string, for the read-only HUD section.
#[must_use]
pub fn skip_hooks_list() -> String {
    startup().skip_hooks.join(",")
}

/// `FC3_TAA_HUDTEST`: open the HUD at load for unattended captures.
#[must_use]
pub fn hudtest() -> bool {
    startup().hudtest
}

// ---------------------------------------------------------------------------
// Unit tests: pure parse cores — no section access.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq1_requires_exactly_the_string_one() {
        // FC3_TAA_CRASHLOG uses this: only "1" arms.
        assert!(parse_eq1("1"));
        assert!(!parse_eq1("0"));
        assert!(!parse_eq1(""));
        assert!(!parse_eq1("true"));
        assert!(!parse_eq1("01"));
        assert!(!parse_eq1(" 1"));
        assert!(!parse_eq1("1 "));
    }

    #[test]
    fn ne0_accepts_anything_but_zero() {
        // The toggles (CAM, JITTER, CYCLIC) use this: anything but exact "0" arms.
        assert!(!parse_ne0("0"));
        assert!(parse_ne0("1"));
        assert!(parse_ne0(""));
        assert!(parse_ne0("true"));
        assert!(parse_ne0(" 0")); // whitespace matters: only exact "0" is off
        assert!(parse_ne0("00"));
    }

    #[test]
    fn f32_trims_then_parses() {
        assert_eq!(parse_f32("0.5"), Some(0.5));
        assert_eq!(parse_f32("  0.5  "), Some(0.5));
        assert_eq!(parse_f32("1e3"), Some(1000.0));
        assert_eq!(parse_f32("-0.2"), Some(-0.2));
        assert_eq!(parse_f32(""), None);
        assert_eq!(parse_f32("abc"), None);
        assert_eq!(parse_f32("0.5.5"), None);
    }

    #[test]
    fn u32_does_not_trim() {
        // A padded integer field is invalid, a padded float field is not.
        assert_eq!(parse_u32("4000"), Some(4000));
        assert_eq!(parse_u32(" 4000"), None);
        assert_eq!(parse_u32("-1"), None);
        assert_eq!(parse_u32("4294967296"), None); // overflows u32
        assert_eq!(parse_u32(""), None);
    }

    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    #[test]
    fn history_weight_clamps_to_unit_interval() {
        assert_eq!(clamp_hw(-0.5), 0.0);
        assert_eq!(clamp_hw(1.5), 1.0);
        assert_eq!(clamp_hw(0.5), 0.5);
        assert_eq!(clamp_hw(0.0), 0.0);
        assert_eq!(clamp_hw(1.0), 1.0);
    }

    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    #[test]
    fn sharpen_amount_clamps_to_unit_interval() {
        // FC3_TAA_SHARPEN_AMT uses this: 0 = no lift, 1 = full unsharp.
        assert_eq!(clamp_sharpen(-0.5), 0.0);
        assert_eq!(clamp_sharpen(1.5), 1.0);
        assert_eq!(clamp_sharpen(0.25), 0.25);
        assert_eq!(clamp_sharpen(0.0), 0.0);
        assert_eq!(clamp_sharpen(1.0), 1.0);
    }

    #[test]
    fn nohooks_requires_exactly_the_string_one() {
        // Same contract as parse_eq1: only "1" disables the hooks.
        assert!(parse_nohooks("1"));
        assert!(!parse_nohooks("0"));
        assert!(!parse_nohooks(""));
        assert!(!parse_nohooks("true"));
        assert!(!parse_nohooks(" 1"));
    }

    #[test]
    fn skip_hooks_trims_elements_and_drops_empties() {
        assert_eq!(
            parse_skip_hooks(" Map , Unmap ,"),
            vec!["Map".to_string(), "Unmap".to_string()]
        );
        assert!(parse_skip_hooks("").is_empty());
        assert!(parse_skip_hooks(",,,").is_empty());
        assert_eq!(parse_skip_hooks("Map"), vec!["Map".to_string()]);
    }

    #[test]
    fn jpat_accepts_names_and_indices_case_insensitively() {
        assert_eq!(parse_jpat(""), Some(JPAT_ROOK));
        assert_eq!(parse_jpat("rook"), Some(JPAT_ROOK));
        assert_eq!(parse_jpat(" ROOK "), Some(JPAT_ROOK));
        assert_eq!(parse_jpat("0"), Some(JPAT_ROOK));
        assert_eq!(parse_jpat("halton"), Some(JPAT_HALTON));
        assert_eq!(parse_jpat("Halton"), Some(JPAT_HALTON));
        assert_eq!(parse_jpat("1"), Some(JPAT_HALTON));
        assert_eq!(parse_jpat("blue"), None);
        assert_eq!(parse_jpat("2"), None);
    }

    #[test]
    fn flag_bits_do_not_overlap() {
        // Every B_* bit lands in the same FLAGS_A word; a duplicate allocation
        // would make two toggles flip each other.
        let bits = [B_TAA, B_CAM, B_JITTER, B_CYCLIC, B_DIAG, B_VALIDATE, B_VSAMPLE,
                    B_CRASHLOG, B_DUMP, B_FXAA_OFF, B_MOTION_CLARITY, B_STATIC_EDGE_TRIAL,
                    B_WEAPON_MASK, B_FORCE_ACCEPT, B_RING_LOG, B_MOTION_EDGE_COVERAGE,
                    B_CONSOLE, B_SHARPEN, B_FOLIAGE_VECTORS, B_AUTO_NPC, B_STABLE_CURRENT, B_BENCH_RESOLVE];
        for (i, a) in bits.iter().enumerate() {
            for b in &bits[i + 1..] {
                assert_eq!(a & b, 0, "flag bits {a:#06x} and {b:#06x} overlap");
            }
        }
    }
}
