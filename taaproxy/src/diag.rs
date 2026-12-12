//! Dump-gate, marker-thread and constant-buffer-readback machinery, extracted
//! from lib.rs so the hot path (Present, Map/Unmap, `SetConstantBuffers`) carries
//! thin call sites instead of interleaved instrumentation.
//!
//! Gate, do not delete: these were hard-won debugging tools and
//! CURRENT-ISSUES.md still references them. Everything here is reachable only
//! through the pub(crate) entry points at the bottom of the file
//! (`spawn_marker_thread`, `dump_gate_open`, `hook_bind`, `publish_slots`,
//! `present_crosscheck`, `cbcan_status`); the state below is private to this
//! module.
//!
//! The D3D slot constants and FFI type aliases are redefined here rather than
//! imported: lib.rs and taa.rs already each carry their own copies of the small
//! slot table, and duplicating a dozen constants keeps this module independent
//! of either.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{DEVICE, CTX, camera, cfg, cl, taa};

#[link(name = "kernel32")]
extern "system" {
    fn Sleep(dw_ms: u32);
}

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn MessageBeep(u_type: u32);
}

// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
type HRESULT = i32;
type MapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut *mut c_void) -> HRESULT;
type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
type CopyResourceFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);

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
type CreateBufferFn =
    unsafe extern "system" fn(*mut c_void, *const BufferDesc, *const c_void, *mut *mut c_void) -> HRESULT;

/// For a buffer, only pData is meaningful; row/depth pitch belong to textures.
#[repr(C)]
struct MappedBuf {
    data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

// ID3D11DeviceContext vtable slots + buffer map flags, counted from d3d11.h.
const DEV_CREATE_BUFFER: usize = 3;
const CTX_MAP: usize = 14;
const CTX_COPY_RESOURCE: usize = 47;
const CTX_UNMAP: usize = 15;
const USAGE_STAGING: u32 = 3;
const CPU_ACCESS_READ: u32 = 0x0002_0000;
const MAP_READ: u32 = 1;

// In-world boundary marker. The camera view-projection matrix only changes while
// the camera moves, and menu vs world is not otherwise distinguishable in the log,
// so a keypress writes an explicit delimiter the scanner can split on. Polled
// rather than hotkey-registered: no message loop needed, and it works regardless
// of which window has focus.
const HUD_VK: i32 = 0x79; // VK_F10 — the HUD toggle, and nothing else
const TOGGLE_VK: i32 = 0x78; // VK_F9

/// Constant-buffer dumps only begin once the operator presses F10. The menu
/// consumed an entire dump budget before the world loaded, so the in-game
/// window — the only region where the camera actually moves — was sampled zero
/// times. Gating on the marker spends the budget on gameplay instead. Set
/// `FC3_TAA_DUMPGATE=0` to sample from startup regardless.
static DUMP_OPEN: AtomicBool = AtomicBool::new(false);

fn dump_gate_enabled() -> bool {
    cfg::dump_gate()
}

/// Arm the dump gate and the CB readback burst. Shared by the F10 press and the timed
/// arm below: the two paths must do exactly the same thing, or a run that cannot
/// deliver a keypress is instrumented differently from one that can.
fn marker(why: &str) {
    log::info!(
        "### MARKER {why} ts_ms={}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    );
}

fn open_dump_gate() {
    if dump_gate_enabled() && !DUMP_OPEN.swap(true, Ordering::Relaxed) {
        log::info!("### DUMP GATE OPEN — CB dumps now sampling");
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
        log::info!(
            "### MARKER {why}: pre-clear disabled (FC3_TAA_CLEARDEPTH), nothing armed"
        );
    }
}

/// The CB readback burst on its own, extracted so the HUD's dedicated button and the
/// full dump burst share one body. Re-arms on every call, not only the first: the gate
/// is one-way, so a second burst would otherwise be unreachable. Arming happens here
/// rather than at load because Map(READ) forces a GPU sync, so it must only run once
/// the world is on screen.
fn fire_cbread_burst(why: &str) {
    if !cbread_enabled() {
        log::info!("### MARKER {why}: CB readback disabled (FC3_TAA_CBREAD), nothing armed");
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
    log::info!(
        "### MARKER {why} CB readback burst #{burst} armed for {CBREAD_SAMPLE_FRAMES} frames \
         vs_slots=[{}] ps_slots=[{}]",
        slots(&VS_CB_SLOTS),
        slots(&PS_CB_SLOTS)
    );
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
    log::info!(
        "### MARKER cbcan-scan armed ts_ms={} binds={} ms={} (GPU-synchronising)",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis()),
        cbcan_binds(),
        cbcan_window_ms()
    );
}

/// Dense-scan status for the HUD: closed, reads taken, hook-site bind calls seen, and
/// the deadline in epoch milliseconds.
pub(crate) fn cbcan_status() -> (bool, u32, u32, u64) {
    (
        CBCAN_CLOSED.load(Ordering::Relaxed),
        CBCAN_READS.load(Ordering::Relaxed),
        CBCAN_BINDS.load(Ordering::Relaxed),
        CBCAN_DEADLINE_MS.load(Ordering::Relaxed),
    )
}

#[allow(clippy::cast_sign_loss)]  // i16->u16 is a deliberate bit reinterpretation of the Win32 pressed bit (0x8000)
#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
pub(crate) fn spawn_marker_thread() {
    std::thread::spawn(|| {
        // TEMPORARY verification hook — remove with hud::test_force_open.
        crate::hud::test_force_open();
        if let Some(ms) = cfg::dump_arm_ms() {
            unsafe { Sleep(ms.min(u64::from(u32::MAX)) as u32) };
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
            // equivalent of pressing that button. The single proxy image owns
            // Present, and therefore the HUD, so one poller is enough.
            let pressed = (unsafe { GetAsyncKeyState(HUD_VK) } as u16 & 0x8000) != 0;
            if pressed && !was_down {
                crate::hud::toggle();
                // Audible confirmation: the operator cannot read the log, so the
                // beep is what tells them the marker thread is alive and the press
                // registered. MB_OK = 0.
                unsafe { MessageBeep(0) };
            }
            was_down = pressed;

            // F9 toggles the resolve at runtime. Same polling as F10, so an injected
            // keypress will not register here either -- drive it from a real keyboard.
            // The pause is shared, so a press has to be counted once; the image that
            // publishes the camera and runs the resolve is also the one that polls.
            let tog = (unsafe { GetAsyncKeyState(TOGGLE_VK) } as u16 & 0x8000) != 0;
            if tog && !was_toggled {
                let paused = taa::toggle_runtime();
                unsafe { MessageBeep(if paused { 0x1001 } else { 0x1000 }) };
            }
            was_toggled = tog;

            unsafe { Sleep(20) };
        }
    });
}

/// Last CB bound to each VS and PS slot. Written by the two `SetConstantBuffers`
/// thunks and read back once per frame at Present.
static VS_CB_SLOTS: [AtomicPtr<c_void>; 16] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 16];
static PS_CB_SLOTS: [AtomicPtr<c_void>; 16] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 16];

/// Handing the constant-buffer slot table from the d3d11 copy of this crate to
/// the dxgi copy, which is the one that sees Present.
///
/// They are separate loaded images with separate statics. `SetConstantBuffers`
/// runs in the d3d11 copy, so only it ever has CB pointers; Present runs in the
/// dxgi copy, which found an empty table and skipped every CB — hence zero
/// readback lines ever, despite the burst arming correctly.
///
/// A named file mapping was tried first and does not work here: both copies ask
/// for the byte-identical name inside the same process and `OpenFileMappingW`
/// still returns `ERROR_FILE_NOT_FOUND`. A small binary file sidesteps the name
/// lookup entirely, and because both sides only touch it while the F10 burst is
/// armed, the I/O stays bounded to the burst rather than every frame.
///
/// Bind-time readback is live, not deferred to Present: the two `SetConstantBuffers`
/// thunks call `readback_cb` directly (`thunk_vscb` / `thunk_pscb`). This paragraph used to
/// claim the readback stays at Present because copying from inside the hook re-entered
/// the context and faulted; that is no longer true and the logs disprove it — several
/// runs carry thousands of successful `hook vsslot`/`hook psslot` reads with no fault.
/// The Present-side pass still exists and is kept as a cross-check, but it reads
/// whatever was bound last, which is UI buffers.
const CBSLOTS_PATH: &str = "C:/vibedev/fc3_taa/logs/cbslots.bin";
const CBSLOTS_MAGIC: usize = 0x4342_5331; // "CBS1"
/// magic, dev, ctx, then 16 VS pointers and 16 PS pointers.
// Trailing 4 bytes hold the PID of the process that wrote the table. The file outlives
// the process, and a reader that trusted it would hand CopyResource and Map pointers
// belonging to a dead process — which is what ended two CBCAN runs about a second
// after the dump gate opened. Growing the record also rejects old 140-byte files on
// the length check alone.
const CBSLOTS_PID_OFF: usize = 4 + 2 * 4 + 32 * 4;
const CBSLOTS_SIZE: usize = CBSLOTS_PID_OFF + 4;

/// The CB slot table serialises pointers as u32. That is lossless only on the i686
/// target this crate ships as; a 64-bit build would silently truncate every pointer it
/// publishes and hand readers a set of addresses that mean nothing. Fail at
/// compile time rather than debugging it as garbage pointers at runtime.
const _: () = assert!(std::mem::size_of::<usize>() == 4);

#[allow(clippy::cast_possible_truncation)]  // pointer words and compile-time constants fit u32 on the i686 target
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
    for (i, cell) in vs.iter().enumerate() {
        w(12 + i * 4, cell.load(Ordering::Relaxed) as usize as u32);
    }
    for (i, cell) in ps.iter().enumerate() {
        w(12 + 64 + i * 4, cell.load(Ordering::Relaxed) as usize as u32);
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
    for (i, slot) in vs.iter_mut().enumerate() {
        *slot = g(12 + i * 4) as *mut c_void;
    }
    for (i, slot) in ps.iter_mut().enumerate() {
        *slot = g(12 + 64 + i * 4) as *mut c_void;
    }
    Some((g(4) as *mut c_void, g(8) as *mut c_void, vs, ps))
}

/// Reads taken from inside a `SetConstantBuffers` hook during the current burst.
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

/// True when this slot has not been read within the minimum gap.
fn cbread_throttle_ok(key: usize) -> bool {
    let gap = CBREAD_MIN_GAP_MS.load(Ordering::Relaxed);
    let now = crate::now_ms();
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

fn cbread_enabled() -> bool {
    cfg::cbread()
}

/// Copy `cb` into the staging buffer and log its bytes. Returns false if any
/// step failed; the caller has already checked that `CopyResource` returns void
/// and therefore proves nothing on its own, so the mapped bytes are the evidence.
#[allow(clippy::many_single_char_names)]  // short scratch bindings in the readback path
unsafe fn readback_cb(
    dev: *mut c_void,
    ctx: *mut c_void,
    cb: *mut c_void,
    label: &str,
    dedup_key: Option<usize>,
) -> bool {
    // CopyResource copies the resource's whole ByteWidth, so the staging buffer
    // must be at least that large. Clamping the width without clamping the copy
    // would write past the end of an undersized buffer, so anything bigger than
    // the readback cap is refused instead.
    const CBREAD_MAX_BYTES: u32 = 4096;
    let Some(width) = crate::res_byte_width(cb) else {
        log::info!("taa: [cbread] {label} res_byte_width unknown — skipped");
        return false;
    };
    if width > CBREAD_MAX_BYTES {
        log::info!(
            "taa: [cbread] {label} res_byte_width={width} exceeds {CBREAD_MAX_BYTES} — skipped"
        );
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
        let hr = fbuf(dev, &raw const desc, std::ptr::null_mut(), &raw mut staging);
        log::info!(
            "taa: [cbread] CreateBuffer(staging {} bytes cpu={:#x}) hr={}",
            width, desc.cpu_access_flags, hr
        );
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
    let t0 = crate::now_ms();
    let f_copy: CopyResourceFn = std::mem::transmute(*v.add(CTX_COPY_RESOURCE));
    // Crashlog: the readback's copy source and destination, and its payload size.
    cl!("cbread {label} CopyResource cb={:p} -> staging={:p} width={}", cb, staging, width);
    f_copy(ctx, staging, cb);

    let mut mb = MappedBuf {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    let f_map: MapFn = std::mem::transmute(*v.add(CTX_MAP));
    let f_unmap: UnmapFn = std::mem::transmute(*v.add(CTX_UNMAP));
    let hr = f_map(ctx, staging, 0, MAP_READ, 0, &raw mut mb.data);
    // Crashlog: the readback's HRESULT on every attempt, success or failure.
    cl!("cbread {label} Map hr={hr:#x} width={width}");
    if hr != 0 || mb.data.is_null() {
        log::info!("taa: [cbread] {label} Map(READ) failed hr={hr} — CopyResource into a CPU-readable buffer may be rejected");
        return false;
    }
    let elapsed = crate::now_ms().saturating_sub(t0);
    let n = width as usize;
    // Log a slot only when its bytes actually differ from the last logged payload.
    // A buffer that never changes is noise; a buffer that changes every frame is
    // the per-frame camera candidate, and that is what we are looking for.
    let h = unsafe { crate::fnv1a(mb.data as *const u8, n) };
    let changed = match dedup_key {
        Some(k) => {
            let Ok(mut m) = cbread_last().lock() else {
                return true;
            };
            let e = m.entry(k).or_insert(0);
            let old = *e;
            *e = h;
            old != h
        }
        None => true,
    };
    if changed {
        let hex = crate::hexn(mb.data as *const u8, n);
        // frame= says which frame this bind belongs to. Without it a readback cannot be
        // tied to the image it was taken for, which is the actual question. seq= orders
        // the reads independently, because frame= can stall.
        let fr = unsafe { camera::frame_index() };
        let seq = CBREAD_SEQ.fetch_add(1, Ordering::Relaxed);
        log::info!(
            "taa: [cbread] {label} frame={fr} seq={seq} ms={elapsed} bytes={n} hex={hex}"
        );
    }
    f_unmap(ctx, staging, 0);
    true
}

/// Dense per-frame constant-buffer scan.
///
/// The throttled CBREAD path allows roughly one read per fourteen frames at 120 FPS
/// (`CBREAD_MIN_GAP_MS=120` against an 8.3 ms frame), which is far too sparse to answer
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
    let now = crate::now_ms();
    if binds == 0 {
        CBCAN_OPENED_MS.store(now, Ordering::Relaxed);
        CBCAN_DEADLINE_MS.store(now + cbcan_window_ms(), Ordering::Relaxed);
        log::info!(
            "taa: [cbcan] window open for {} binds / {} ms at frame={}",
            cbcan_binds(),
            cbcan_window_ms(),
            unsafe { camera::frame_index() }
        );
    }
    let budget = cbcan_binds();
    if binds >= budget || now >= CBCAN_DEADLINE_MS.load(Ordering::Relaxed) {
        if !CBCAN_CLOSED.swap(true, Ordering::Relaxed) {
            let reason = if binds >= budget { "binds" } else { "deadline" };
            log::info!(
                "taa: [cbcan] window closed after {} binds / {} ms at frame={} reads={} reason={reason}",
                binds,
                now - CBCAN_OPENED_MS.load(Ordering::Relaxed),
                unsafe { camera::frame_index() },
                CBCAN_READS.load(Ordering::Relaxed)
            );
        }
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Hot-path entry points. Everything above is private; the Present /
// SetConstantBuffers hooks in lib.rs reach the machinery only through these.
// ---------------------------------------------------------------------------

/// True when CB dumps are allowed to run: either the gate is not enabled at all
/// (`FC3_TAA_DUMPGATE=0`), or the operator has opened it.
pub(crate) fn dump_gate_open() -> bool {
    !dump_gate_enabled() || DUMP_OPEN.load(Ordering::Relaxed)
}

/// One `SetConstantBuffers` bind, from either hook. `ps` selects the stage; the slot
/// table is tracked regardless of the log budget, and the readback sampling below
/// is the diagnostic.
///
/// Bind time is the only moment the world's own CBs are known to be bound, and
/// at Present the game has already moved on to UI buffers — every one of which
/// read back as all zeros. Sampling only the VS hook missed every buffer bound
/// to the pixel stage alone, which is where a camera matrix would hide if the
/// world shaders own it. 512+ keeps the PS keys clear of the VS range at 256+.
pub(crate) fn hook_bind(ps: bool, slot: usize, cb: *mut c_void) {
    if slot < 16 {
        let table = if ps { &PS_CB_SLOTS } else { &VS_CB_SLOTS };
        table[slot].store(cb, Ordering::Relaxed);
    }
    let key = if ps { 512 + slot } else { 256 + slot };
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
            let stage = if ps { "ps" } else { "vs" };
            unsafe {
                readback_cb(
                    hd,
                    hc,
                    cb,
                    &format!("b{hb} hook {stage}slot{slot} cb={cb:p}"),
                    // The dense scan needs per-frame coverage, so it skips dedup:
                    // a buffer that never changes still has to be seen each frame.
                    if scan { None } else { Some(key) },
                );
            }
        }
    }
}

/// Publish the slot table for the other DLL image (see `CBSLOTS_PATH` above).
///
/// Gated on the dump gate, not merely on CBREAD being enabled. `cbslots_write` does a
/// full file create-and-write, and this runs once per bind: with CBREAD on and the
/// gate closed it was dozens of disk writes per frame, which alone held the game at
/// about 1 FPS. The comment on `CBSLOTS_PATH` has always claimed the I/O stays bounded
/// to the burst; until now nothing enforced it.
pub(crate) fn publish_slots() {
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
}

/// Diagnostic: read the constant buffers the shader was actually bound to at
/// the end of the frame (called from `thunk_present`). This sees GPU-side contents,
/// so it answers the one question Map/Unmap dumps cannot: whether any bound CB
/// carries a per-frame camera matrix regardless of how the game got the bytes in
/// there. Kept as a cross-check to the bind-time reads in `hook_bind`; at Present
/// it reads whatever was bound last, which is usually UI buffers.
pub(crate) fn present_crosscheck(frame: u32) {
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
            log::info!(
                "taa: [cbread] took published slots dev={dev:p} ctx={ctx:p} vs={} ps={}",
                pvs.iter().filter(|p| !p.is_null()).count(),
                pps.iter().filter(|p| !p.is_null()).count()
            );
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
                    unsafe {
                        readback_cb(
                            dev,
                            ctx,
                            cb,
                            &format!("b{burst} frame={frame} {name}slot{i} cb={cb:p}"),
                            Some(base + i),
                        );
                    }
                }
            }
        }
    }
}