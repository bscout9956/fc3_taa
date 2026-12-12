//! Runtime diagnostic settings, shared process-wide.
//!
//! The proxy used to ship as two DLL images (`d3d11.dll`, `dxgi.dll`) with private
//! statics, and settings were read once per image from `FC3_TAA_*` environment
//! variables behind `OnceLock`s, which made every knob startup-only and let the
//! images disagree about anything the HUD changed.
//!
//! This module replaces those readers with one settings object in a named file
//! mapping section, created by whichever part of the process touches it first.
//! The hook paths read live settings for their hooks, camera decoding and jitter;
//! the Present hook owns the resolve and the HUD, and is where HUD writes happen.
//! External tools read the same bytes. Values are initialised from the same
//! environment variables as before, so an unmodified launch behaves identically.
//!
//! Layout is 32-bit words at fixed offsets; floats and 64-bit values are stored
//! as bit patterns. Words are read/written volatile; aligned 32-bit access is
//! atomic on x86, and every writer is a single HUD interaction, so no tearing
//! matters beyond a settings value changing between two reads — which is the
//! point of a runtime knob.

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
        h_mapping: *mut c_void,
        dw_access: u32,
        dw_off_high: u32,
        dw_off_low: u32,
        dw_bytes: usize,
    ) -> *mut c_void;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetProcessId(h_process: *mut c_void) -> u32;
}

const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_READ: u32 = 0x0004;
const FILE_MAP_WRITE: u32 = 0x0002;

pub const SHM_NAME: &str = "Local\\FC3TAA_Cfg";
const SHM_SIZE: usize = 1024;
/// Written last by the initialising image so a reader never sees magic before
/// fields. Both images derive identical values from the same environment, so a
/// race between two initialisers converges instead of corrupting.
pub const MAGIC: u32 = 0x4643_4366; // "FCcf"

// Word offsets.
pub const OFF_MAGIC: usize = 0;
pub const OFF_FLAGS_A: usize = 4;
pub const OFF_SHOWDEPTH: usize = 12; // f32 bits
const OFF_DIAG: usize = 16; // 0=off 1=const 2=pass 3=vb
const OFF_HW: usize = 20; // f32 bits
const OFF_DT: usize = 24; // f32 bits
const OFF_POSW: usize = 28; // f32 bits
const OFF_M11SIGN: usize = 32; // f32 bits
const OFF_CBREAD_MAX: usize = 36;
const OFF_CBCAN_BINDS: usize = 40;
const OFF_CBCAN_MS: usize = 48; // u64 as two words, 8-aligned
const OFF_LOGBUDGET: usize = 56;
const OFF_CB_BUDGET: usize = 60;
const OFF_CAND_BUDGET: usize = 64;
const OFF_EARLY_BUDGET: usize = 68;
const OFF_HOT_BUDGET: usize = 72;
const OFF_USR_BUDGET: usize = 76;
/// Bumped by the HUD whenever a budget change should also reset the consumers'
/// remaining-count counters ("reset diagnostic counters and start a fresh
/// capture"). Consumers watch this and re-arm their local atomics.
const OFF_BUDGET_GEN: usize = 80;
const OFF_RBFRAMES_N: usize = 84;
const OFF_RBFRAMES: usize = 88; // 6 x u32

// Action requests, not settings. The HUD writes a generation number; the marker
// thread in *both* images watches it and performs the action locally, because the
// dump gate, the CB readback burst and the dense-scan counters are per-image statics
// that only that image's own code can reach. A monotonically rising generation is the
// signal precisely so a repeat press is never mistaken for the first one.
const OFF_ARM_GEN: usize = 112;
const OFF_CBREAD_ARM_GEN: usize = 116;
const OFF_CBSCAN_GEN: usize = 120;
const OFF_PRECLEAR_ARM_GEN: usize = 124;

// Peer depth-capture handoff (taa.rs capture_depth publishes, on_present consumes).
// The d3d11 image's OM hook fires while scene depth is still written; the dxgi
// image's fires after the engine's second clear, so only the d3d11 image can produce
// a fresh capture. While a depth-reading marker is up the dxgi image copies from the
// published pointer instead of binding its own stale slot. Word 144 carries the
// writer's process id so a pointer left by a previous run is never dereferenced.
pub const OFF_PEER_CAPTEX: usize = 128; // u64 as two words
pub const OFF_PEER_CAPW: usize = 136;
pub const OFF_PEER_CAPH: usize = 140;
pub const OFF_PEER_PID: usize = 144;

// FLAGS_A bits.
pub const B_TAA: u32 = 1 << 0;
pub const B_PASS: u32 = 1 << 1;
pub const B_BLIT: u32 = 1 << 2;
pub const B_RB: u32 = 1 << 3;
pub const B_RAWDEPTH: u32 = 1 << 4;
pub const B_CLEARDEPTH: u32 = 1 << 5;
pub const B_HISTCOPY: u32 = 1 << 6;
pub const B_NOSTATE: u32 = 1 << 7;
pub const B_CAM: u32 = 1 << 8;
pub const B_CAMSEL: u32 = 1 << 9;
pub const B_JITTER: u32 = 1 << 10;
pub const B_CAMPROV: u32 = 1 << 11;
pub const B_VERBOSE: u32 = 1 << 12;
pub const B_DUMP: u32 = 1 << 13;
pub const B_CBREAD: u32 = 1 << 14;
pub const B_CBCAN: u32 = 1 << 15;
pub const B_DUMPGATE: u32 = 1 << 16;
/// Motion-correct cyclic accumulation (box over the jitter cycle, each ring slot
/// reprojected). Off by default so the EMA resolve is untouched until verified.
pub const B_CYCLIC: u32 = 1 << 17;
/// `QueryInterface` probe (diagnostic): hooks slot 0 on every hooked context and
/// device to catch extended-interface wrappers (ID3D11DeviceContext1..4 /
/// ID3D11Device1..4) through which the engine might submit geometry past the
/// base vtable hooks. Off by default; `FC3_TAA_QIPROBE=1` enables it.
pub const B_QIPROBE: u32 = 1 << 18;
/// s58-capture reproduction `PoC` (diagnostic): copies the back-buffer-sized depth
/// candidate at every `OMSetRenderTargets` unbind with no verdict probe and no
/// readback sync, reproducing the two-DLL build's inside-the-window capture. Off by
/// default; `FC3_TAA_S58CAP=1` enables it.
pub const B_S58CAP: u32 = 1 << 19;
/// Crash-investigation trace (diagnostic): entry/exit of every hooked D3D11
/// method, DSV in/out transitions, capture src/dst pointers, readback HRESULTs,
/// resolve begin/end and resource-destruction events, each stamped with the
/// calling thread id, written to logs/crash.log outside the proxy.log budget.
/// Off by default; `FC3_TAA_CRASHLOG=1` enables it. Intended for the
/// `diagnostic` cargo profile (release + debug info), see Cargo.toml.
pub const B_CRASHLOG: u32 = 1 << 20;

const RBFRAMES_MAX: usize = 6;
const RB_FRAMES_DEFAULT: [u32; RBFRAMES_MAX] = [0, 1, 2, 9, 49, 299];

struct CfgPtr(*mut u8);
unsafe impl Send for CfgPtr {}
unsafe impl Sync for CfgPtr {}

/// Degraded mode: if the named section cannot be mapped (it should not happen —
/// the camera section uses the same mechanism and works), settings live in a
/// per-image copy. HUD changes then affect only this image; the warning is logged
/// once so the disagreement is never silent.
static LOCAL_WORDS: OnceLock<std::sync::Mutex<[u32; SHM_SIZE / 4]>> = OnceLock::new();
static LOCAL_WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
fn init_words() -> [u32; SHM_SIZE / 4] {
    let mut w = [0u32; SHM_SIZE / 4];
    let mut flags = 0u32;
    // Bool semantics: the diagnostic toggles accept !="0"; DUMPGATE, TAA, JITTER and
    // CAM default ON (this is a TAA mod -- a resolve that ships disabled does nothing,
    // TAA-on/jitter-off is inert because the resolve reprojects through the jitter, and
    // the camera decode supplies the view-projection the reprojection needs -- no camera,
    // no VP, the resolve stays mode=off). FC3_TAA=0, FC3_TAA_JITTER=0 or FC3_TAA_CAM=0
    // disables any. The remaining resolve-gating diagnostics still require =="1".
    if env_ne0("FC3_TAA", true) { flags |= B_TAA; }
    if env_eq1("FC3_TAA_PASS") { flags |= B_PASS; }
    if env_eq1("FC3_TAA_BLIT") { flags |= B_BLIT; }
    if env_eq1("FC3_TAA_RB") { flags |= B_RB; }
    if env_eq1("FC3_TAA_RAWDEPTH") { flags |= B_RAWDEPTH; }
    if env_eq1("FC3_TAA_CLEARDEPTH") { flags |= B_CLEARDEPTH; }
    if env_ne0("FC3_TAA_HISTCOPY", false) { flags |= B_HISTCOPY; }
    if env_eq1("FC3_TAA_NOSTATE") { flags |= B_NOSTATE; }
    if env_ne0("FC3_TAA_CAM", true) { flags |= B_CAM; }
    if env_ne0("FC3_TAA_CAMSEL", false) { flags |= B_CAMSEL; }
    if env_ne0("FC3_TAA_JITTER", true) { flags |= B_JITTER; }
    if env_ne0("FC3_TAA_CAMPROV", false) { flags |= B_CAMPROV; }
    if env_ne0("FC3_TAA_VERBOSE", false) { flags |= B_VERBOSE; }
    if env_ne0("FC3_TAA_DUMP", false) { flags |= B_DUMP; }
    if env_eq1("FC3_TAA_CBREAD") { flags |= B_CBREAD; }
    if env_eq1("FC3_TAA_CBCAN") { flags |= B_CBCAN; }
    if env_ne0("FC3_TAA_DUMPGATE", true) { flags |= B_DUMPGATE; }
    if env_ne0("FC3_TAA_CYCLIC", false) { flags |= B_CYCLIC; }
    if env_ne0("FC3_TAA_QIPROBE", false) { flags |= B_QIPROBE; }
    if env_eq1("FC3_TAA_S58CAP") { flags |= B_S58CAP; }
    if env_eq1("FC3_TAA_CRASHLOG") { flags |= B_CRASHLOG; }

    w[OFF_MAGIC / 4] = 0; // magic written last
    w[OFF_FLAGS_A / 4] = flags;
    w[OFF_SHOWDEPTH / 4] = env_f32("FC3_TAA_SHOWDEPTH").unwrap_or(0.0).to_bits();
    w[OFF_DIAG / 4] = diag_code(env_str("FC3_TAA_DIAG").as_deref());
    // 0.5, not 0.0: measured softening grows monotonically with history weight
    // over jittered FXAA'd frames (gradient energy 4.52 / 3.38 / 2.34 at
    // hw 0 / 0.5 / 0.9 — TAA_AUDIT.md §3). 0.5 halves that at the cost of some
    // convergence; it is the audit's recommended starting point, not a cure.
    w[OFF_HW / 4] = env_f32("FC3_TAA_HW").map_or(0.5, clamp_hw).to_bits();
    w[OFF_DT / 4] = env_f32("FC3_TAA_DT").unwrap_or(0.2).to_bits();
    // 0.2, not 0.0: the per-sample field at float 155 sits near 1.086, so the
    // exact ==1.0 test rejected the real camera 6.3M times and left the resolve
    // on its jitter-only fallback (session 41; re-confirmed by the audit run,
    // which decoded 715k cameras at posw=0.2). TAA_AUDIT.md §5.
    w[OFF_POSW / 4] = env_f32("FC3_TAA_POSW").unwrap_or(0.2).to_bits();
    w[OFF_M11SIGN / 4] = parse_m11sign(env_str("FC3_TAA_M11SIGN").as_deref()).to_bits();
    w[OFF_CBREAD_MAX / 4] = env_u32("FC3_TAA_CBREAD_MAX").unwrap_or(4000);
    w[OFF_CBCAN_BINDS / 4] = env_u32("FC3_TAA_CBCAN_BINDS").unwrap_or(4000);
    let ms = env_u64("FC3_TAA_CBCAN_MS").unwrap_or(2000);
    w[OFF_CBCAN_MS / 4] = ms as u32;
    w[OFF_CBCAN_MS / 4 + 1] = (ms >> 32) as u32;
    w[OFF_LOGBUDGET / 4] = env_u32("FC3_TAA_LOGBUDGET").unwrap_or(200_000);
    w[OFF_CB_BUDGET / 4] = env_u32("FC3_TAA_CB_BUDGET").unwrap_or(8000);
    w[OFF_CAND_BUDGET / 4] = env_u32("FC3_TAA_CAND_BUDGET").unwrap_or(6000);
    w[OFF_EARLY_BUDGET / 4] = env_u32("FC3_TAA_EARLY_BUDGET").unwrap_or(4000);
    w[OFF_HOT_BUDGET / 4] = env_u32("FC3_TAA_HOT_BUDGET").unwrap_or(20000);
    w[OFF_USR_BUDGET / 4] = env_u32("FC3_TAA_USR_BUDGET").unwrap_or(8);
    w[OFF_BUDGET_GEN / 4] = 0;
    let frames: Vec<u32> = match env_str("FC3_TAA_RBFRAMES") {
        Some(v) => parse_frames(&v),
        None => RB_FRAMES_DEFAULT.to_vec(),
    };
    let n = frames.len().min(RBFRAMES_MAX) as u32;
    w[OFF_RBFRAMES_N / 4] = n;
    for (i, f) in frames.iter().take(RBFRAMES_MAX).enumerate() {
        w[(OFF_RBFRAMES + i * 4) / 4] = *f;
    }
    w
}

fn env_str(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

// Pure parse cores. The env_* wrappers below are thin I/O around these, so the
// semantics every knob depends on are unit-testable without touching the
// process environment (which is global and would race parallel tests).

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

fn parse_u64(v: &str) -> Option<u64> {
    v.parse().ok()
}

/// The M11 sign knob accepts exactly "-1"; anything else (including unset,
/// empty, or "-1.0") is +1.
fn parse_m11sign(s: Option<&str>) -> f32 {
    match s {
        Some("-1") => -1.0,
        _ => 1.0,
    }
}

/// History weight is clamped to [0,1] everywhere it enters the section (env
/// seed and HUD write alike), so the resolve never blends outside that range.
fn clamp_hw(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// The HUD writes a raw field value; only a strictly negative sign selects
/// -1, everything else (including -0.0) normalizes to +1.
fn norm_sign(sign: f32) -> f32 {
    if sign < 0.0 {
        -1.0
    } else {
        1.0
    }
}

/// Comma-separated frame list: each element trimmed, unparseable elements
/// dropped, list capped at `RBFRAMES_MAX`. An empty or garbage string yields an
/// empty list, which `rb_frames()` then reads as "use the defaults".
fn parse_frames(s: &str) -> Vec<u32> {
    s.split(',')
        .filter_map(|e| e.trim().parse::<u32>().ok())
        .take(RBFRAMES_MAX)
        .collect()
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

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| parse_u64(&v))
}

fn diag_code(s: Option<&str>) -> u32 {
    match s {
        Some("const") => 1,
        Some("pass") => 2,
        Some("vb") => 3,
        _ => 0,
    }
}

#[must_use]
pub fn diag_name(code: u32) -> &'static str {
    match code {
        1 => "const",
        2 => "pass",
        3 => "vb",
        _ => "off",
    }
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
            // before ANY reader can see it, whoever touches it first. Magic is
            // written last; every initialiser derives identical values from the
            // same environment, so concurrent ones converge.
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

fn rd_u64(off: usize) -> u64 {
    let lo = u64::from(word(off));
    let hi = u64::from(word(off + 4));
    lo | (hi << 32)
}

fn proc_id() -> u32 {
    static PID: OnceLock<u32> = OnceLock::new();
    *PID.get_or_init(|| unsafe { GetProcessId(GetCurrentProcess()) })
}

/// Publish this image's depth-capture texture for the peer image. Written before the
/// pid word so a reader that accepts the pid can never see an older pointer with a
/// newer pid.
pub fn peer_capture_set(tex: *mut c_void, w: u32, h: u32) {
    set_u64(OFF_PEER_CAPTEX, tex as u64);
    set_word(OFF_PEER_CAPW, w);
    set_word(OFF_PEER_CAPH, h);
    set_word(OFF_PEER_PID, proc_id());
}

/// The peer image's published capture, when it was written by this process. None
/// otherwise: no section, no publish yet, or a pointer left by a previous run.
#[must_use]
pub fn peer_capture_get() -> Option<(*mut c_void, u32, u32)> {
    if word(OFF_PEER_PID) != proc_id() {
        return None;
    }
    let tex = rd_u64(OFF_PEER_CAPTEX);
    if tex == 0 {
        return None;
    }
    Some((tex as *mut c_void, word(OFF_PEER_CAPW), word(OFF_PEER_CAPH)))
}

#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
fn set_u64(off: usize, v: u64) {
    set_word(off, v as u32);
    set_word(off + 4, (v >> 32) as u32);
}

fn flag(bit: u32) -> bool {
    word(OFF_FLAGS_A) & bit != 0
}

fn set_flag(bit: u32, on: bool) {
    let cur = word(OFF_FLAGS_A);
    set_word(OFF_FLAGS_A, if on { cur | bit } else { cur & !bit });
}

/// Called once from lib.rs `init()`: the section is already initialised
/// (`shared()` guarantees that on first map); this only logs what the run's
/// settings are, so a captured log stays reproducible (plan §7).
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
    if flag(B_TAA) { parts.push("taa=1".into()); }
    if flag(B_PASS) { parts.push("pass=1".into()); }
    if flag(B_BLIT) { parts.push("blit=1".into()); }
    if flag(B_RB) { parts.push("rb=1".into()); }
    if flag(B_RAWDEPTH) { parts.push("rawdepth=1".into()); }
    if flag(B_CLEARDEPTH) { parts.push("cleardepth=1".into()); }
    if flag(B_HISTCOPY) { parts.push("histcopy=1".into()); }
    if flag(B_NOSTATE) { parts.push("nostate=1".into()); }
    if flag(B_CAM) { parts.push("cam=1".into()); }
    if flag(B_CAMSEL) { parts.push("camsel=1".into()); }
    if flag(B_JITTER) { parts.push("jitter=1".into()); }
    if flag(B_CAMPROV) { parts.push("camprov=1".into()); }
    if flag(B_VERBOSE) { parts.push("verbose=1".into()); }
    if flag(B_DUMP) { parts.push("dump=1".into()); }
    if flag(B_CBREAD) { parts.push("cbread=1".into()); }
    if flag(B_CBCAN) { parts.push("cbcan=1".into()); }
    if flag(B_QIPROBE) { parts.push("qiprobe=1".into()); }
    if flag(B_CRASHLOG) { parts.push("crashlog=1".into()); }
    if !flag(B_DUMPGATE) { parts.push("dumpgate=0".into()); }
    let sd = rd_f32(OFF_SHOWDEPTH);
    if sd != 0.0 { parts.push(format!("showdepth={sd}")); }
    let dm = word(OFF_DIAG);
    if dm != 0 { parts.push(format!("diag={}", diag_name(dm))); }
    let hw = rd_f32(OFF_HW);
    if hw != 0.5 { parts.push(format!("hw={hw}")); }
    let dt = rd_f32(OFF_DT);
    if dt != 0.2 { parts.push(format!("dt={dt}")); }
    let posw = rd_f32(OFF_POSW);
    if posw != 0.2 { parts.push(format!("posw={posw}")); }
    if rd_f32(OFF_M11SIGN) != 1.0 { parts.push("m11sign=-1".into()); }
    let cbmax = word(OFF_CBREAD_MAX);
    if cbmax != 4000 { parts.push(format!("cbread_max={cbmax}")); }
    let binds = word(OFF_CBCAN_BINDS);
    if binds != 4000 { parts.push(format!("cbcan_binds={binds}")); }
    let ms = rd_u64(OFF_CBCAN_MS);
    if ms != 2000 { parts.push(format!("cbcan_ms={ms}")); }
    let lb = word(OFF_LOGBUDGET);
    if lb != 200_000 { parts.push(format!("logbudget={lb}")); }
    for (name, off, def) in [
        ("cb_budget", OFF_CB_BUDGET, 8000u32),
        ("cand_budget", OFF_CAND_BUDGET, 6000),
        ("early_budget", OFF_EARLY_BUDGET, 4000),
        ("hot_budget", OFF_HOT_BUDGET, 20000),
        ("usr_budget", OFF_USR_BUDGET, 8),
    ] {
        let v = word(off);
        if v != def { parts.push(format!("{name}={v}")); }
    }
    let n = word(OFF_RBFRAMES_N);
    if n != RB_FRAMES_DEFAULT.len() as u32 || rb_frames() != RB_FRAMES_DEFAULT.to_vec() {
        parts.push(format!("rbframes={}", rb_frames().iter().map(std::string::ToString::to_string).collect::<Vec<_>>().join(",")));
    }
    if parts.is_empty() {
        log::info!("cfg: all settings at defaults");
    } else {
        log::info!("cfg: env overrides: {}", parts.join(" "));
    }
}

// ---------------------------------------------------------------------------
// Getters (same names as the OnceLock readers they replace)
// ---------------------------------------------------------------------------

#[must_use]
pub fn taa_enabled() -> bool { flag(B_TAA) }
#[must_use]
pub fn diag_pass() -> bool { flag(B_PASS) }
#[must_use]
pub fn diag_blit() -> bool { flag(B_BLIT) }
#[must_use]
pub fn diag_readback() -> bool { flag(B_RB) }
#[must_use]
pub fn diag_rawdepth() -> bool { flag(B_RAWDEPTH) }
#[must_use]
pub fn diag_clear() -> bool { flag(B_CLEARDEPTH) }
#[must_use]
pub fn histcopy() -> bool { flag(B_HISTCOPY) }
/// Motion-correct cyclic accumulation on/off (`B_CYCLIC`).
#[must_use]
pub fn cyclic() -> bool { flag(B_CYCLIC) }
/// `QueryInterface` probe on/off (`B_QIPROBE`, diagnostic).
#[must_use]
pub fn qiprobe() -> bool { flag(B_QIPROBE) }
/// s58-capture reproduction `PoC` on/off (`B_S58CAP`, diagnostic).
#[must_use]
pub fn s58cap() -> bool { flag(B_S58CAP) }
/// Crash-investigation trace on/off (`B_CRASHLOG`, diagnostic).
#[must_use]
pub fn crashlog() -> bool { flag(B_CRASHLOG) }
/// ReShade-style depth detection switch (`reshade_depth.rs`): `-reshade-depth`
/// on the game command line or `FC3_TAA_RESHADE_DEPTH=1`. Startup-only, like
/// NoHooks — the tracker's desc rewrites and event feeds are decided at load,
/// and there is no runtime path back.
#[must_use]
pub fn reshade_depth() -> bool { startup().reshade_depth }
#[must_use]
pub fn nostate() -> bool { flag(B_NOSTATE) }
#[must_use]
pub fn cam_watch() -> bool { flag(B_CAM) }
#[must_use]
pub fn cam_select() -> bool { flag(B_CAMSEL) }
#[must_use]
pub fn jitter() -> bool { flag(B_JITTER) }
#[must_use]
pub fn camprov() -> bool { flag(B_CAMPROV) }
#[must_use]
pub fn verbose() -> bool { flag(B_VERBOSE) }
#[must_use]
pub fn dump_trace() -> bool { flag(B_DUMP) }
#[must_use]
pub fn cbread() -> bool { flag(B_CBREAD) }
#[must_use]
pub fn cbcan() -> bool { flag(B_CBCAN) }
#[must_use]
pub fn dump_gate() -> bool { flag(B_DUMPGATE) }

#[must_use]
pub fn showdepth() -> f32 { rd_f32(OFF_SHOWDEPTH) }
#[must_use]
pub fn diag_mode_code() -> u32 { word(OFF_DIAG) }
#[must_use]
pub fn diag_mode() -> &'static str { diag_name(word(OFF_DIAG)) }
#[must_use]
pub fn history_weight() -> f32 { rd_f32(OFF_HW) }
#[must_use]
pub fn depth_threshold() -> f32 { rd_f32(OFF_DT) }
#[must_use]
pub fn pos_w_tol() -> f32 { rd_f32(OFF_POSW) }
#[must_use]
pub fn m11_sign() -> f32 { rd_f32(OFF_M11SIGN) }
#[must_use]
pub fn cbread_max() -> u32 { word(OFF_CBREAD_MAX) }
#[must_use]
pub fn cbcan_binds() -> u32 { word(OFF_CBCAN_BINDS) }
#[must_use]
pub fn cbcan_ms() -> u64 { rd_u64(OFF_CBCAN_MS) }
#[must_use]
pub fn log_budget() -> u32 { word(OFF_LOGBUDGET) }
#[must_use]
pub fn cb_budget() -> u32 { word(OFF_CB_BUDGET) }
#[must_use]
pub fn cand_budget() -> u32 { word(OFF_CAND_BUDGET) }
#[must_use]
pub fn early_budget() -> u32 { word(OFF_EARLY_BUDGET) }
#[must_use]
pub fn hot_budget() -> u32 { word(OFF_HOT_BUDGET) }
#[must_use]
pub fn usr_budget() -> u32 { word(OFF_USR_BUDGET) }
#[must_use]
pub fn budget_gen() -> u32 { word(OFF_BUDGET_GEN) }

#[must_use]
pub fn rb_frames() -> Vec<u32> {
    let n = (word(OFF_RBFRAMES_N) as usize).min(RBFRAMES_MAX);
    if n == 0 {
        return RB_FRAMES_DEFAULT.to_vec();
    }
    (0..n).map(|i| word(OFF_RBFRAMES + i * 4)).collect()
}

// ---------------------------------------------------------------------------
// Setters (HUD writes; each logs so a captured log shows every change)
// ---------------------------------------------------------------------------

pub fn set_taa_enabled(v: bool) {
    set_flag(B_TAA, v);
    // The temporal path needs both companions: without the camera watch the
    // decode publishes nothing and the shader falls back to jitter-only
    // reprojection (smear on any camera move), and without jitter there is no
    // sub-pixel sampling for the accumulation to converge onto. Enabling one
    // toggle therefore arms the other two, and says so in the log.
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
pub fn set_diag_pass(v: bool) { set_flag(B_PASS, v); log::info!("cfg: pass = {v}"); }
pub fn set_diag_blit(v: bool) { set_flag(B_BLIT, v); log::info!("cfg: blit = {v}"); }
pub fn set_diag_readback(v: bool) { set_flag(B_RB, v); log::info!("cfg: rb = {v}"); }
pub fn set_diag_rawdepth(v: bool) { set_flag(B_RAWDEPTH, v); log::info!("cfg: rawdepth = {v}"); }
pub fn set_diag_clear(v: bool) { set_flag(B_CLEARDEPTH, v); log::info!("cfg: cleardepth = {v}"); }
pub fn set_histcopy(v: bool) { set_flag(B_HISTCOPY, v); log::info!("cfg: histcopy = {v}"); }
pub fn set_nostate(v: bool) { set_flag(B_NOSTATE, v); log::info!("cfg: nostate = {v}"); }
pub fn set_cam_watch(v: bool) { set_flag(B_CAM, v); log::info!("cfg: cam = {v}"); }
pub fn set_cam_select(v: bool) { set_flag(B_CAMSEL, v); log::info!("cfg: camsel = {v}"); }
pub fn set_jitter(v: bool) { set_flag(B_JITTER, v); log::info!("cfg: jitter = {v}"); }
pub fn set_camprov(v: bool) { set_flag(B_CAMPROV, v); log::info!("cfg: camprov = {v}"); }
pub fn set_verbose(v: bool) { set_flag(B_VERBOSE, v); log::info!("cfg: verbose = {v}"); }
pub fn set_dump_trace(v: bool) { set_flag(B_DUMP, v); log::info!("cfg: dump = {v}"); }
pub fn set_cbread(v: bool) { set_flag(B_CBREAD, v); log::info!("cfg: cbread = {v}"); }
pub fn set_cbcan(v: bool) { set_flag(B_CBCAN, v); log::info!("cfg: cbcan = {v}"); }
pub fn set_dump_gate(v: bool) { set_flag(B_DUMPGATE, v); log::info!("cfg: dumpgate = {v}"); }

pub fn set_showdepth(v: f32) { set_f32(OFF_SHOWDEPTH, v); log::info!("cfg: showdepth = {v}"); }

pub fn set_diag_mode(code: u32) {
    set_word(OFF_DIAG, code);
    log::info!("cfg: diag = {}", diag_name(code));
}

pub fn set_history_weight(v: f32) {
    let v = clamp_hw(v);
    set_f32(OFF_HW, v);
    log::info!("cfg: hw = {v}");
}

pub fn set_depth_threshold(v: f32) { set_f32(OFF_DT, v); log::info!("cfg: dt = {v}"); }
pub fn set_pos_w_tol(v: f32) { set_f32(OFF_POSW, v); log::info!("cfg: posw = {v}"); }

pub fn set_m11_sign(sign: f32) {
    let v = norm_sign(sign);
    set_f32(OFF_M11SIGN, v);
    log::info!("cfg: m11sign = {v}");
}

pub fn set_cbread_max(v: u32) { set_word(OFF_CBREAD_MAX, v); log::info!("cfg: cbread_max = {v}"); }
pub fn set_cbcan_binds(v: u32) { set_word(OFF_CBCAN_BINDS, v); log::info!("cfg: cbcan_binds = {v}"); }
pub fn set_cbcan_ms(v: u64) { set_u64(OFF_CBCAN_MS, v); log::info!("cfg: cbcan_ms = {v}"); }

pub fn set_log_budget(v: u32) {
    set_word(OFF_LOGBUDGET, v);
    log::info!("cfg: logbudget = {v}");
}

/// Set one dump-tier budget. `reset` bumps the generation so consumers re-arm
/// their remaining-count counters from the new value (fresh capture); without
/// it the change applies only to future sampling.
pub fn set_tier_budget(name: &str, off: usize, v: u32, reset: bool) {
    set_word(off, v);
    log::info!("cfg: {} = {}{}", name, v, if reset { " (consumers re-arm)" } else { "" });
    if reset {
        bump_budget_gen();
    }
}

pub fn bump_budget_gen() {
    let g = word(OFF_BUDGET_GEN).wrapping_add(1);
    set_word(OFF_BUDGET_GEN, g);
    log::info!("cfg: budget gen -> {g} (dump counters re-arm)");
}

/// Named wrappers so hud.rs never has to know a word offset. `reset` is the plan's
/// second option for an exhausted budget: "reset diagnostic counters and start a
/// fresh capture" rather than only applying to future sampling.
pub fn set_cb_budget(v: u32, reset: bool) { set_tier_budget("cb_budget", OFF_CB_BUDGET, v, reset) }
pub fn set_cand_budget(v: u32, reset: bool) { set_tier_budget("cand_budget", OFF_CAND_BUDGET, v, reset) }
pub fn set_early_budget(v: u32, reset: bool) { set_tier_budget("early_budget", OFF_EARLY_BUDGET, v, reset) }
pub fn set_hot_budget(v: u32, reset: bool) { set_tier_budget("hot_budget", OFF_HOT_BUDGET, v, reset) }
pub fn set_usr_budget(v: u32, reset: bool) { set_tier_budget("usr_budget", OFF_USR_BUDGET, v, reset) }

// ---------------------------------------------------------------------------
// Action requests. See the offset comments above for why these are generations.
// ---------------------------------------------------------------------------

#[must_use]
pub fn arm_gen() -> u32 { word(OFF_ARM_GEN) }
#[must_use]
pub fn cbread_arm_gen() -> u32 { word(OFF_CBREAD_ARM_GEN) }
#[must_use]
pub fn cbcan_gen() -> u32 { word(OFF_CBSCAN_GEN) }
#[must_use]
pub fn preclear_arm_gen() -> u32 { word(OFF_PRECLEAR_ARM_GEN) }

/// Request the marker line and the dump gate — nothing else. The HUD keeps the three
/// arms separate because each one is a different cost: the gate starts per-resource hex
/// dumps, the readback burst forces Map(READ) syncs, and the pre-clear burst snapshots
/// depth clears. One button that did all three would make the cost impossible to attribute.
pub fn request_arm() {
    let g = word(OFF_ARM_GEN).wrapping_add(1);
    set_word(OFF_ARM_GEN, g);
    log::info!("cfg: marker/dump-gate arm requested (gen {g})");
}

/// Request the pre-clear depth burst on its own.
pub fn request_preclear_arm() {
    let g = word(OFF_PRECLEAR_ARM_GEN).wrapping_add(1);
    set_word(OFF_PRECLEAR_ARM_GEN, g);
    log::info!("cfg: pre-clear arm requested (gen {g})");
}

/// Request the CB readback burst on its own.
pub fn request_cbread_arm() {
    let g = word(OFF_CBREAD_ARM_GEN).wrapping_add(1);
    set_word(OFF_CBREAD_ARM_GEN, g);
    log::info!("cfg: cbread arm requested (gen {g})");
}

/// Request a fresh dense CB scan. Consumers reset their closed/count/deadline state
/// before arming, so a scan that already finished can be started again.
pub fn request_cbcan_scan() {
    let g = word(OFF_CBSCAN_GEN).wrapping_add(1);
    set_word(OFF_CBSCAN_GEN, g);
    log::info!("cfg: dense scan requested (gen {g})");
}

#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
pub fn set_rb_frames(frames: &[u32]) {
    let n = frames.len().min(RBFRAMES_MAX);
    for (i, f) in frames.iter().enumerate().take(n) {
        set_word(OFF_RBFRAMES + i * 4, *f);
    }
    set_word(OFF_RBFRAMES_N, n as u32);
    log::info!(
        "cfg: rbframes = {}",
        frames.iter().map(std::string::ToString::to_string).collect::<Vec<_>>().join(",")
    );
}

// ---------------------------------------------------------------------------
// Startup-only configuration. Unlike the shared-section settings above, these
// knobs cannot change at runtime: hooks are installed once at load, the dump
// arm fires once, the HUD test flag is read at first touch. They live in one
// per-image struct parsed once from the environment; both DLL images inherit
// the same environment, so both derive identical values.
// ---------------------------------------------------------------------------

/// Pure parse core — testable without touching the process environment.
fn parse_nohooks(v: &str) -> bool {
    v == "1"
}

/// Comma-separated hook names, per element trimmed, empties dropped. Matching
/// downstream is exact, not substring: `Map` must not also skip `Unmap`.
fn parse_skip_hooks(s: &str) -> Vec<String> {
    s.split(',')
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

fn parse_dump_arm(v: &str) -> Option<u64> {
    v.trim().parse().ok()
}

pub struct Startup {
    pub nohooks: bool,
    pub skip_hooks: Vec<String>,
    pub dump_arm_ms: Option<u64>,
    pub hudtest: bool,
    pub reshade_depth: bool,
}

impl Startup {
    fn from_env() -> Self {
        Startup {
            nohooks: std::env::var("FC3_TAA_NOHOOKS")
                .is_ok_and(|v| parse_nohooks(&v)),
            skip_hooks: parse_skip_hooks(&std::env::var("FC3_TAA_SKIP_HOOKS").unwrap_or_default()),
            dump_arm_ms: std::env::var("FC3_TAA_DUMPARM_MS")
                .ok()
                .and_then(|v| parse_dump_arm(&v)),
            hudtest: std::env::var_os("FC3_TAA_HUDTEST").is_some(),
            reshade_depth: std::env::var("FC3_TAA_RESHADE_DEPTH")
                .is_ok_and(|v| parse_ne0(&v))
                || command_line_has_reshade_depth(),
        }
    }
}

/// `-reshade-depth` anywhere on the game's command line, case-insensitive. The
/// proxy is a DLL inside the game process, so `GetCommandLineW` sees exactly the
/// arguments the launcher passed. ASCII-only scan over the UTF-16 buffer: no
/// conversion needed, and the pattern is pure ASCII.
fn command_line_has_reshade_depth() -> bool {
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCommandLineW() -> *const u16;
        }
        let s = GetCommandLineW();
        if s.is_null() {
            return false;
        }
        let pat = b"-reshade-depth";
        let lower = |c: u16| -> u16 { if c.wrapping_sub(b'A' as u16) < 26 { c + 32 } else { c } };
        let mut i = 0usize;
        loop {
            if *s.add(i) == 0 {
                return false;
            }
            let mut matched = true;
            for (j, &pc) in pat.iter().enumerate() {
                if lower(*s.add(i + j)) != lower(u16::from(pc)) {
                    matched = false;
                    break;
                }
            }
            if matched {
                return true;
            }
            i += 1;
        }
    }
}

static STARTUP: OnceLock<Startup> = OnceLock::new();

fn startup() -> &'static Startup {
    STARTUP.get_or_init(Startup::from_env)
}

/// True when the proxy loads and forwards but installs no vtable hooks at all.
/// Bisect switch for the framerate regression: separates "a hooked call is
/// expensive" from "the proxy's mere presence is expensive", which reading the
/// code could not.
#[must_use]
pub fn nohooks() -> bool {
    startup().nohooks
}

/// Exact match against the parsed skip list, not substring: `Map` must not
/// also skip `Unmap`, or a bisect that names one silently drops both.
#[must_use]
pub fn hook_skipped(name: &str) -> bool {
    startup().skip_hooks.iter().any(|n| n == name.trim())
}

/// The skip list as a comma-separated string, for the read-only HUD section.
#[must_use]
pub fn skip_hooks_list() -> String {
    startup().skip_hooks.join(",")
}

/// Milliseconds after load at which to arm the dump gate without a keypress.
/// Injected keypresses do not register with the F10 poll (verified: an injected
/// 0x79 produced no MARKER line), so a run driven without a person at the
/// keyboard would otherwise be impossible to instrument at all.
#[must_use]
pub fn dump_arm_ms() -> Option<u64> {
    startup().dump_arm_ms
}

/// `FC3_TAA_HUDTEST`: open the HUD at load. Temporary verification hook — the
/// render path cannot be exercised from a script because F10 needs a real
/// keypress (`GetAsyncKeyState` ignores injected keys).
#[must_use]
pub fn hudtest() -> bool {
    startup().hudtest
}

// ---------------------------------------------------------------------------
// Unit tests: the diagnostic-mode name/code mapping. Pure — no section access.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diag_code_and_name_round_trip() {
        // The HUD/env names and the section word must stay symmetric: every code
        // diag_code can produce maps back through diag_name, and vice versa.
        for (name, code) in [("const", 1), ("pass", 2), ("vb", 3)] {
            assert_eq!(diag_code(Some(name)), code);
            assert_eq!(diag_name(code), name);
        }
        // Absent or unrecognized falls to off/0 on both sides.
        assert_eq!(diag_code(None), 0);
        assert_eq!(diag_code(Some("nonsense")), 0);
        assert_eq!(diag_name(0), "off");
        assert_eq!(diag_name(99), "off");
    }

    #[test]
    fn eq1_requires_exactly_the_string_one() {
        // The resolve-gating knobs (FC3_TAA, *_PASS, *_BLIT, *_RB, *_RAWDEPTH,
        // *_CLEARDEPTH, *_NOSTATE, *_CBREAD, *_CBCAN) use this: only "1" arms.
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
        // The diagnostic toggles (HISTCOPY, CAM, CAMSEL, JITTER, CAMPROV,
        // VERBOSE, DUMP, DUMPGATE) use this: anything but the exact "0" arms.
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
    fn u32_and_u64_do_not_trim() {
        // The asymmetry with parse_f32 is deliberate and must survive: a
        // padded integer field is invalid, a padded float field is not.
        assert_eq!(parse_u32("4000"), Some(4000));
        assert_eq!(parse_u32(" 4000"), None);
        assert_eq!(parse_u32("-1"), None);
        assert_eq!(parse_u32("4294967296"), None); // overflows u32
        assert_eq!(parse_u32(""), None);
        assert_eq!(parse_u64("2000"), Some(2000));
        assert_eq!(parse_u64(" 2000"), None);
        assert_eq!(parse_u64("18446744073709551616"), None); // overflows u64
        assert_eq!(parse_u64("-2000"), None);
    }

    #[test]
    fn frames_split_trim_and_cap() {
        assert_eq!(parse_frames("0,1,2"), vec![0, 1, 2]);
        assert_eq!(parse_frames(" 1 , 2 "), vec![1, 2]); // per-element trim
        assert_eq!(parse_frames("1,,2"), vec![1, 2]); // empty element dropped
        assert_eq!(parse_frames("abc"), Vec::<u32>::new()); // garbage -> empty
        assert_eq!(parse_frames(""), Vec::<u32>::new());
        // Capped at RBFRAMES_MAX (6); extras are dropped, not rejected.
        assert_eq!(parse_frames("1,2,3,4,5,6,7,8"), vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn m11sign_accepts_only_the_exact_string_minus_one() {
        assert_eq!(parse_m11sign(Some("-1")), -1.0);
        assert_eq!(parse_m11sign(Some("1")), 1.0);
        assert_eq!(parse_m11sign(Some("-1.0")), 1.0);
        assert_eq!(parse_m11sign(Some(" -1")), 1.0); // no trim on this knob
        assert_eq!(parse_m11sign(Some("")), 1.0);
        assert_eq!(parse_m11sign(None), 1.0);
    }

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn history_weight_clamps_to_unit_interval() {
        assert_eq!(clamp_hw(-0.5), 0.0);
        assert_eq!(clamp_hw(1.5), 1.0);
        assert_eq!(clamp_hw(0.5), 0.5);
        assert_eq!(clamp_hw(0.0), 0.0);
        assert_eq!(clamp_hw(1.0), 1.0);
    }

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn sign_normalization_only_strict_negatives_flip() {
        assert_eq!(norm_sign(-2.0), -1.0);
        assert_eq!(norm_sign(-0.0001), -1.0);
        assert_eq!(norm_sign(0.0), 1.0);
        assert_eq!(norm_sign(-0.0), 1.0); // -0.0 < 0.0 is false
        assert_eq!(norm_sign(7.0), 1.0);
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
    fn dump_arm_trims_then_parses_as_u64() {
        assert_eq!(parse_dump_arm("30000"), Some(30000));
        assert_eq!(parse_dump_arm(" 12 "), Some(12));
        assert_eq!(parse_dump_arm(""), None);
        assert_eq!(parse_dump_arm("abc"), None);
        assert_eq!(parse_dump_arm("-1"), None);
        assert_eq!(parse_dump_arm("18446744073709551616"), None); // overflows u64
    }
}