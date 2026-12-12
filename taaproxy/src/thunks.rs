//! FFI shims: the hooked D3D11/DXGI methods and their per-hook diagnostic state.
//!
//! Every thunk forwards to the native function through its `ORIG_*` static in
//! `hooks`, then runs the discovery logging / camera decode / dump machinery this
//! crate exists for. The state here is private to the shims: map records,
//! lifecycle counters, dump budgets, draw-workload tables.

use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::hooks::{
    ensure_device_hooks, ensure_obs_hooks, ensure_release_hook_dsv, ensure_release_hook_tex,
    hook_slot, ORIG_CLEAR_DSV, ORIG_CREATE_DEFERRED,
    ORIG_CREATE_DSV, ORIG_CREATE_SC, ORIG_CREATE_SRV, ORIG_CREATE_TEX2D, ORIG_DRAW, ORIG_DRAW_AUTO,
    ORIG_DRAW_I_IND, ORIG_DRAW_II_IND, ORIG_DRAW_INDEXED, ORIG_DRAW_INDEXED_INSTANCED,
    ORIG_DRAW_INSTANCED, ORIG_EXECUTE_COMMAND_LIST, ORIG_GET_IMM_CTX, ORIG_MAP, ORIG_OMSET_RT,
    ORIG_OMSET_RT_CAP,
    ORIG_OMSET_RTUAV,
    ORIG_OM_SET_DSS, ORIG_PRESENT, ORIG_PSCB, ORIG_PSR, ORIG_RELEASE_DSV, ORIG_RELEASE_TEX,
    ORIG_SET_VIEWPORTS, ORIG_UNMAP, ORIG_UPDATE_SUBRES, ORIG_VSCB, SC_VTABLE, SWAPCHAIN,
};
use crate::{
    camera, cap_clear, cap_clear_set, cb_dump_count, cb_note_bind, cb_seen, check_budget_gen, cl,
    clt, crashlog, diag, dump_trace, fnv1a, gamestate, hexn, hud, log_once_static_suppressed,
    looks_like_matrix, matrix_res, Ptr, region_readable, repeat_static, res_byte_width, taa,
    usr_budget, verbose, CB_DUMP_TOTAL, CAND_DUMP_TOTAL, EARLY_DUMP_TOTAL, HOT_DUMP_TOTAL,
    LAST_DSV, MAP_TYPE_SEEN, USR_DUMP_PER_RES, HRESULT,
};

static FRAME_COUNT: AtomicU32 = AtomicU32::new(0);
/// Unmaps skipped because the recorded width exceeds the readable mapping (stale
/// `res_byte_width` cache after resource-address reuse).
static BADMAP_N: AtomicU32 = AtomicU32::new(0);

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

// State-changing calls (viewports, OMSetRenderTargets) were logged on every
// change, but the game alternates between a large set of configs, so "changed"
// fired thousands of times a second and produced a 1 GB log that buried the CB
// dumps. Logging each distinct config once instead keeps every transition that
// matters and drops the repeats.
#[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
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

/// d3d11.h:1283 `D3D11_MAP_FLAG_DO_NOT_WAIT`. A flag OR'd into the map type, not a type
/// of its own, so it has to be masked off before comparing against `D3D11_MAP` values.
const D3D11_MAP_DO_NOT_WAIT: u32 = 0x0010_0000;
/// One-shot log for a camera-shaped buffer that arrived through a read-only mapping.
static READMAP_LOGGED: AtomicBool = AtomicBool::new(false);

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

// Resources whose size we could not establish. The dump is skipped each time;
// this keeps that visible in the log without repeating a line per frame.
static NO_SIZE_LOGGED: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();

/// Byte count the caller's source array must hold for an `UpdateSubresource`,
/// derived from the box extents and row pitch (d3d11.h `UpdateSubresource` layout:
/// `depth` slices of `rows` rows, `row_pitch` bytes each). None when the box is
/// null (whole subresource, extents unknown), the row pitch is zero (tightly
/// packed, pixel size unknown), or the extents are empty.
///
/// A null box is recoverable for buffers: the whole subresource is copied
/// tightly packed, so the source array is exactly `ByteWidth` long. That case is
/// handled by the caller via `res_byte_width`, not here — the box alone cannot
/// tell us the element size.
fn subresource_byte_bound(p_dst_box: *const c_void, row_pitch: u32) -> Option<usize> {
    if p_dst_box.is_null() || row_pitch == 0 {
        return None;
    }
    let b = unsafe { *p_dst_box.cast::<D3D11Box>() };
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
    log::info!("diag: {why} res={res:#x} — hex dump skipped");
    true
}

pub(crate) unsafe extern "system" fn thunk_map(
    this: *mut c_void,
    p_resource: *mut c_void,
    sub_resource: u32,
    map_type: u32,
    map_flags: u32,
    pp_data: *mut *mut c_void,
) -> HRESULT {
    clt!("enter Map this={:p} res={:p} sub={sub_resource} type={map_type} flags={map_flags}",
        this, p_resource);
    let f: MapFn = std::mem::transmute(ORIG_MAP.load(Ordering::Relaxed));
    let hr = f(this, p_resource, sub_resource, map_type, map_flags, pp_data);
    clt!("exit Map hr={hr:#x}");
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
            log::debug!(
                "map res={p_resource:p} sub={sub_resource} type={map_type} flags={map_flags} data={data:p}"
            );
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
    if !cb_seen().lock().is_ok_and(|s| s.contains(&res)) {
        return;
    }
    let Ok(mut g) = maplife().lock() else {
        return;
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
        log::info!(
            "ml: MAP res={res:#x} data={:p} type={map_type} width={w} stage={} slot={} maps={}",
            data, e.stage, e.slot, e.maps
        );
    }
}

unsafe fn ml_unmap(res: usize) {
    if !cb_seen().lock().is_ok_and(|s| s.contains(&res)) {
        return;
    }
    let Ok(mut g) = maplife().lock() else {
        return;
    };
    if let Some(e) = g.get_mut(&res) {
        e.unmaps += 1;
        e.open = false;
        ML_UNMAPS.fetch_add(1, Ordering::Relaxed);
        if ML_DETAIL.fetch_add(1, Ordering::Relaxed) < 12 {
            log::info!(
                "ml: UNMAP res={res:#x} tracked_data={:p} type={} width={} stage={} slot={} maps={} unmaps={}",
                e.last_data as *mut c_void,
                e.last_type,
                e.width,
                e.stage,
                e.slot,
                e.maps,
                e.unmaps
            );
        }
    }
}

/// Record a shader-stage binding. Separate from the mapping lifecycle on purpose.
unsafe fn ml_bind(res: usize, stage: u32, slot: u32) {
    let Ok(mut g) = maplife().lock() else {
        return;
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
    if !ML_MAPS.load(Ordering::Relaxed).is_multiple_of(100_000) || ML_MAPS.load(Ordering::Relaxed) == 0 {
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
    top.sort_by_key(|b| std::cmp::Reverse(b.1));
    top.truncate(10);
    let parts: Vec<String> = top
        .iter()
        .map(|(w, n)| format!("{w}:{n}"))
        .collect();
    log::info!(
        "ml: totals maps={} unmaps={} remap={} widths[min_len={}] {}",
        ML_MAPS.load(Ordering::Relaxed),
        ML_UNMAPS.load(Ordering::Relaxed),
        ML_REMAP.load(Ordering::Relaxed),
        camera::MIN_LEN,
        parts.join(" ")
    );
}

/// Budget for the "mapped buffer we could not size" probe in `thunk_unmap`.
static PROBE_NOSIZE: AtomicU64 = AtomicU64::new(0);
/// Budget for the `UpdateSubresource` camera probe in `thunk_update_subresource`.
static PROBE_USR: AtomicU64 = AtomicU64::new(0);
/// Proof the `UpdateSubresource` probe's filter is actually reached.
static PROBE_USR_SEEN: AtomicU64 = AtomicU64::new(0);
/// Budget for the "why was this 896-byte buffer rejected" explanation in `thunk_unmap`.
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
        if !(camera::MIN_LEN..=4096).contains(&w) {
            continue;
        }
        // Same stale-width hazard as thunk_unmap: the record can outlive the
        // mapping (resource destroyed without Unmap, address reused), so check
        // the pages before reading.
        if !region_readable(r.data.0 as usize, w) {
            continue;
        }
        shown += 1;
        let slice: &[u8] = unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) };
        log::info!(
            "probe: persistent res={res:#x} len={w} type={} data={:p} {}",
            r.map_type, r.data.0, camera::explain(slice)
        );
        camera::note(res, r.map_type, r.data.0 as usize, unsafe {
            std::slice::from_raw_parts(r.data.0 as *const u8, w)
        });
    }
}

#[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
pub(crate) unsafe extern "system" fn thunk_unmap(
    this: *mut c_void,
    p_resource: *mut c_void,
    sub_resource: u32,
) {
    clt!("enter Unmap this={:p} res={:p} sub={sub_resource}", this, p_resource);
    let f: UnmapFn = std::mem::transmute(ORIG_UNMAP.load(Ordering::Relaxed));
    if camera::watch_enabled() && PROBE_SCAN.fetch_add(1, Ordering::Relaxed).is_multiple_of(20000) {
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
            if n <= 12 || n.is_multiple_of(500) {
                log::debug!(
                    "probe: unmap res={:p} type={} skipped, width unknown, skip #{}",
                    p_resource, r.map_type, n
                );
            }
            // Collapsing would reindent a 60-line diagnostic block; kept split for readability.
            #[allow(clippy::collapsible_if)]
            if !r.data.0.is_null() {
                if w >= camera::MIN_LEN {
                    // The width can be stale: res_byte_width caches per resource
                    // address and the streaming system reuses addresses, so the
                    // real mapping can be smaller than w. Reading off its end is
                    // a 0xc0000005, so check the pages before any read touches
                    // them (see region_readable).
                    if region_readable(r.data.0 as usize, w) {
                    // The width histogram shows 896-byte shader-bound buffers mapped and
                    // unmapped in-world — the camera's own size — while the decode counter
                    // stays frozen. So they arrive and are rejected. `note()` logs a
                    // rejection only once per resource, which hides exactly this case.
                    if EXPLAIN_N.fetch_add(1, Ordering::Relaxed) < 30 {
                        let sl: &[u8] =
                            unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) };
                        let why = camera::explain(sl);
                        log::info!(
                            "ml: explain res={:p} w={w} type={} {}",
                            p_resource, r.map_type, why
                        );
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
                    if matches!(map_kind, 2..=5) {
                        camera::patch_jitter(p_resource as usize, r.data.0 as usize, w);
                    } else if !READMAP_LOGGED.swap(true, Ordering::Relaxed) {
                        // A camera arriving through a read-only map would be silently
                        // un-jittered, so make that visible rather than leaving it as a
                        // puzzle about why the offset never lands.
                        log::info!(
                            "cam: jitter patch refused res={:p} type={} — not a writable \
                             mapping (first of many)",
                            p_resource, r.map_type
                        );
                    }
                    } else {
                        let n = BADMAP_N.fetch_add(1, Ordering::Relaxed) + 1;
                        if n <= 12 || n.is_multiple_of(500) {
                            log::debug!(
                                "probe: unmap res={:p} type={} skipped, {} bytes not readable \
                                 (stale width?), bad #{}",
                                p_resource, r.map_type, w, n
                            );
                        }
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
            log::info!("diag: map type {} seen (first CB-shaped unmap)", r.map_type);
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
        let cb_sized = width.is_some_and(|w| (64..=4096).contains(&w));
        let in_cb = cb_seen().lock().unwrap().contains(&(p_resource as usize));
        let w = if let Some(w) = width { w } else {
            if cb_upload && !r.data.0.is_null() {
                log_no_size_once(p_resource as usize, "mapped resource is not an ID3D11Buffer");
            }
            0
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
        let gate_open = diag::dump_gate_open();
        let early_left = EARLY_DUMP_TOTAL.load(Ordering::Relaxed);
        let allowed = gate_open || early_left > 0;
        // region_readable guards the dump reads the same way as the camera watch
        // path: a stale cached width makes fnv1a/hexn walk off the real mapping.
        if cb_upload && !r.data.0.is_null() && (in_cb || cb_sized) && w > 0
            && region_readable(r.data.0 as usize, w as usize)
        {
            let n = (1024usize).min(w as usize);
            // A buffer that keeps handing back identical bytes cannot carry a per-frame
            // camera matrix, and one constant buffer burned 1000 dumps of the cb budget
            // for a single distinct payload. Checked before any budget is spent.
            if repeat_static(p_resource as usize, fnv1a(r.data.0 as *const u8, n)) {
                log_once_static_suppressed(p_resource as usize);
            } else if total > 0 && allowed {
                let mut counts = cb_dump_count().lock().unwrap();
                cap_clear(&mut counts);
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
                        let mut promoted = matrix_res().lock().unwrap();
                        cap_clear_set(&mut promoted);
                        promoted.insert(p_resource as usize);
                        log::info!("diag: res={p_resource:p} promoted to hot (matrix structure seen)");
                    }
                    log::info!(
                        "unmap {tag} res={:p} sub={sub_resource} type={} data={:p} bytes={n}/{w} hex={hex}",
                        p_resource, r.map_type, r.data.0
                    );
                }
            }
        }
    }
    f(this, p_resource, sub_resource);
    clt!("exit Unmap");
}

pub(crate) unsafe extern "system" fn thunk_omset_rt(
    this: *mut c_void,
    num_views: u32,
    pp_rtvs: *const *mut c_void,
    p_dsv: *mut c_void,
) {
    let f: OmSetRtFn = std::mem::transmute(ORIG_OMSET_RT.load(Ordering::Relaxed));
    note_om_event(this);
    let last = LAST_DSV.load(Ordering::Relaxed);
    LAST_DSV.store(p_dsv, Ordering::Relaxed);
    // Crashlog: incoming (newly bound) and outgoing (replaced) DSV pointers.
    clt!("enter OMSetRenderTargets this={:p} num={} rtvs={:p} dsv_in={:p} dsv_out={:p}",
        this, num_views, pp_rtvs, p_dsv, last);
    // ReShade's unbind trigger: whatever the outgoing attachment held is gone the
    // moment the renderer moves on, so copy it out while it is still readable.
    if last != p_dsv {
        crate::taa::snapshot_dsv(this, last);
    }
    // Phase-shifted second observation moment (taa::bind_snapshot): in the merged
    // single-image build the unbind moment reads cleared every time, so the bound
    // moment of a depth-candidate DSV is observed too while a marker is up.
    crate::taa::bind_snapshot(this, p_dsv);
    // Share the bound DSV with the resolve image: this context hook runs in
    // `[d3d11.dll]`, but the readback/resolve runs in `[dxgi.dll]`, whose own
    // LAST_DSV static is never set. See camera.rs OFF_DSV.
    crate::camera::publish_dsv(p_dsv);
    // ReShade path: track the bound depth-stencil per context.
    crate::reshade_depth::on_bind(this, p_dsv);
    // [dsv2] unconditional (capped) bind log: on native the verbose gate hid
    // whether this thunk fires at all, and LAST_DSV staying null was ambiguous
    // between "never called" and "shared section broken".
    if p_dsv.is_null() {
        let k = OMSET_NULL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 10 {
            log::info!("omset_rt-null#{k} this={this:p} num={num_views} prev={last:p}");
        }
    } else {
        crate::camera::publish_dsv_nonnull(p_dsv);
        let k = OMSET_NONULL_LOGGED.fetch_add(1, Ordering::Relaxed);
        // High cap on purpose: the in-world bind sequence is the evidence for which
        // attachment the scene draws into, and a 40-line budget was exhausted at
        // world load before any in-world bind was ever logged.
        if k < 4000 {
            log::info!("omset_rt#{k} this={this:p} num={num_views} dsv={p_dsv:p} prev={last:p}");
        }
    }
    if verbose() && seen_dsv((p_dsv as usize, num_views)) {
        log::debug!(
            "omset_rt num={num_views} dsv={p_dsv:p} prev={last:p}"
        );
    }
    f(this, num_views, pp_rtvs, p_dsv);
    clt!("exit OMSetRenderTargets");
}

/// Inner capture-observer callback of the chained `OMSetRenderTargets` pair
/// (see `hooks::chain_capture_observer`). Runs AFTER the outer `thunk_omset_rt`
/// has queued its snapshot/probe GPU work, so this probe lands at the shifted
/// GPU-timeline phase the two-image build observed by accident — the phase that
/// read written scene depth (`[omic]` evidence, Phase-2 topology reproduction).
/// Own budget/state, marker-gated inside `taa::omic_probe`; chains to native.
pub(crate) unsafe extern "system" fn thunk_omset_rt_cap(
    this: *mut c_void,
    num_views: u32,
    pp_rtvs: *const *mut c_void,
    p_dsv: *mut c_void,
) {
    let orig = ORIG_OMSET_RT_CAP.load(Ordering::Relaxed);
    if orig.is_null() {
        // Chaining always stores the previous slot value; null would mean the
        // slot was patched out from under us. Drop the call rather than jump nowhere.
        log::info!("omset_rt_cap: chain orig null, dropping call");
        return;
    }
    clt!("enter OMSetRenderTargets(cap) this={:p} num={} dsv_in={:p}", this, num_views, p_dsv);
    crate::taa::omic_probe(this, p_dsv);
    let f: OmSetRtFn = std::mem::transmute(orig);
    f(this, num_views, pp_rtvs, p_dsv);
    clt!("exit OMSetRenderTargets(cap)");
}

pub(crate) unsafe extern "system" fn thunk_omset_rt_uav(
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
    // Crashlog: incoming (newly bound) and outgoing (replaced) DSV pointers.
    clt!("enter OMSetRTUAV this={:p} numRTV={} dsv_in={:p} dsv_out={:p}", this, num_rtvs, p_dsv, last);
    // Unconditional, matching thunk_omset_rt: a null DSV must clear the tracked
    // pointer, otherwise depth tracking keeps reporting a view that is no longer
    // bound and the TAA resolve reprojects against a dead depth buffer.
    LAST_DSV.store(p_dsv, Ordering::Relaxed);
    crate::camera::publish_dsv(p_dsv);
    crate::reshade_depth::on_bind(this, p_dsv);
    if last != p_dsv {
        crate::taa::snapshot_dsv(this, last);
    }
    if p_dsv != last && !p_dsv.is_null() {
        log::info!(
            "omset_rt_uav numRTV={num_rtvs} dsv={p_dsv:p} uavStart={uav_start} numUAV={num_uavs} prev={last:p}"
        );
    }
    f(this, num_rtvs, pp_rtvs, p_dsv, uav_start, num_uavs, pp_uavs, p_uav_initial_counts);
    clt!("exit OMSetRTUAV");
}

pub(crate) unsafe extern "system" fn thunk_set_viewports(
    this: *mut c_void,
    num_viewports: u32,
    p_viewports: *const f32,
) {
    let f: SetViewportsFn = std::mem::transmute(ORIG_SET_VIEWPORTS.load(Ordering::Relaxed));
    clt!("enter RSSetViewports this={:p} n={num_viewports}", this);
    if !p_viewports.is_null() && num_viewports >= 1 {
        let n = (num_viewports.min(4)) as usize;
        let mut arr = [0u32; 24];
        for i in 0..n {
            let vp: [f32; 6] = unsafe { std::ptr::read(p_viewports.add(i * 6).cast::<[f32; 6]>()) };
            for j in 0..6 {
                arr[i * 6 + j] = vp[j].to_bits();
            }
        }
        // ReShade path: the main viewport feeds the per-depth-stencil stats.
        if crate::cfg::reshade_depth() {
            let vp0: [f32; 6] = unsafe { std::ptr::read(p_viewports.cast::<[f32; 6]>()) };
            crate::reshade_depth::on_viewport(this, vp0[2] as u32, vp0[3] as u32);
        }
        if seen_vp((arr, num_viewports)) {
            let mut s = format!("set_viewports n={num_viewports}");
            for i in 0..n {
                let vp: [f32; 6] = unsafe { std::ptr::read(p_viewports.add(i * 6).cast::<[f32; 6]>()) };
                let _ = write!(s, " [{i}]={vp:?}");
            }
            log::debug!("{s}");
        }
    }
    f(this, num_viewports, p_viewports);
    clt!("exit RSSetViewports");
}

pub(crate) unsafe extern "system" fn thunk_update_subresource(
    this: *mut c_void,
    p_dst_resource: *mut c_void,
    dst_sub_resource: u32,
    p_dst_box: *const c_void,
    p_src_data: *const u8,
    src_row_pitch: u32,
    src_depth_pitch: u32,
) {
    let f: UpdateSubresFn = std::mem::transmute(ORIG_UPDATE_SUBRES.load(Ordering::Relaxed));
    clt!("enter UpdateSubresource this={:p} dst={:p} sub={dst_sub_resource} row={src_row_pitch}",
        this, p_dst_resource);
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
        cap_clear(&mut budgets);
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
            && cb_seen().lock().is_ok_and(|s| s.contains(&(p_dst_resource as usize)))
        {
            // A probe that never fires proves nothing, so record that it ran.
            if PROBE_USR_SEEN.fetch_add(1, Ordering::Relaxed) < 6 {
                log::info!(
                    "probe: usr candidate res={p_dst_resource:p} bound={bound:?} row={src_row_pitch}"
                );
            }
        }
        if camera::watch_enabled()
            && cb_seen().lock().is_ok_and(|s| s.contains(&(p_dst_resource as usize)))
        {
            // Full rate for the first 4096, then 1-in-64 sampling instead of silence.
            // The old hard budget died during scene init, so an in-world switch to
            // UpdateSubresource delivery would have looked like "no camera anywhere"
            // rather than "camera arriving by a path the probe stopped watching".
            let n_seen = PROBE_USR.fetch_add(1, Ordering::Relaxed);
            if n_seen == 4096 {
                log::info!("probe: usr budget exhausted; sampling 1/64 thereafter");
            }
            if n_seen < 4096 || n_seen.is_multiple_of(64) {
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
        }
        if dump {
            match bound {
                Some(b) => {
                    let n = (256usize).min(b);
                    log::info!(
                        "usr dst={:p} sub={dst_sub_resource} row={src_row_pitch} depth={src_depth_pitch} bound={bound_tier} bytes={n}/{b} hex={}",
                        p_dst_resource,
                        hexn(p_src_data, n)
                    );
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
    f(this, p_dst_resource, dst_sub_resource, p_dst_box, p_src_data, src_row_pitch, src_depth_pitch);
    clt!("exit UpdateSubresource");
}

#[allow(clippy::cast_possible_truncation)]  // cb fits usize on i686; slot is a small index
pub(crate) unsafe extern "system" fn thunk_pscb(
    this: *mut c_void,
    start_slot: u32,
    num_buffers: u32,
    pp_cbs: *const *mut c_void,
) {
    let f: PscbFn = std::mem::transmute(ORIG_PSCB.load(Ordering::Relaxed));
    clt!("enter PSSetConstantBuffers this={:p} slot={start_slot} n={num_buffers} cb={:p}",
        this,
        if pp_cbs.is_null() { std::ptr::null_mut() } else { unsafe { *pp_cbs } });
    if !pp_cbs.is_null() {
        // Track every CB bound to a PS slot, regardless of log budget: these
        // are the resources whose type=4 uploads we want to dump.
        let n = num_buffers.min(16);
        for i in 0..n {
            let cb = unsafe { *pp_cbs.add(i as usize) };
            if !cb.is_null() {
                {
                    let mut s = cb_seen().lock().unwrap();
                    cap_clear_set(&mut s);
                    s.insert(cb as usize);
                }
                cb_note_bind(cb as usize);
                let slot = (start_slot + i) as usize;
                unsafe { ml_bind(cb as usize, 2, slot as u32) };
                diag::hook_bind(true, slot, cb);
            }
        }
    }
    diag::publish_slots();
    let budget = PSCB_BUDGET.load(Ordering::Relaxed);
    if budget > 0 && verbose() && !pp_cbs.is_null() {
        let cb = unsafe { *pp_cbs };
        let key = (start_slot, cb as usize);
        let mut last = LAST_PSCB.lock().unwrap();
        if last.as_ref() != Some(&key) {
            *last = Some(key);
            drop(last);
            PSCB_BUDGET.store(budget - 1, Ordering::Relaxed);
            log::info!(
                "pscbs slot={start_slot} n={num_buffers} cb={cb:p}"
            );
        }
    }
    f(this, start_slot, num_buffers, pp_cbs);
    clt!("exit PSSetConstantBuffers");
}

// VSSetConstantBuffers (slot 7, verified from d3d11.h ID3D11DeviceContextVtbl).
// View/projection matrices are typically bound here, not to the PS — this hook
// was missing in v3, which is why the menu-only run captured no FOV matrix.
#[allow(clippy::cast_possible_truncation)]  // cb fits usize on i686; slot is a small index
pub(crate) unsafe extern "system" fn thunk_vscb(
    this: *mut c_void,
    start_slot: u32,
    num_buffers: u32,
    pp_cbs: *const *mut c_void,
) {
    let f: PscbFn = std::mem::transmute(ORIG_VSCB.load(Ordering::Relaxed));
    clt!("enter VSSetConstantBuffers this={:p} slot={start_slot} n={num_buffers} cb={:p}",
        this,
        if pp_cbs.is_null() { std::ptr::null_mut() } else { unsafe { *pp_cbs } });
    if !pp_cbs.is_null() {
        // Track every CB bound to a VS slot, regardless of log budget: these
        // are the resources whose type=4 uploads we want to dump.
        let n = num_buffers.min(16);
        for i in 0..n {
            let cb = unsafe { *pp_cbs.add(i as usize) };
            if !cb.is_null() {
                {
                    let mut s = cb_seen().lock().unwrap();
                    cap_clear_set(&mut s);
                    s.insert(cb as usize);
                }
                cb_note_bind(cb as usize);
                let slot = (start_slot + i) as usize;
                unsafe { ml_bind(cb as usize, 1, slot as u32) };
                diag::hook_bind(false, slot, cb);
            }
        }
    }
    diag::publish_slots();
    let budget = VSCB_BUDGET.load(Ordering::Relaxed);
    if budget > 0 && verbose() && !pp_cbs.is_null() {
        let cb = unsafe { *pp_cbs };
        let key = (start_slot, cb as usize);
        let mut last = LAST_VSCB.lock().unwrap();
        if last.as_ref() != Some(&key) {
            *last = Some(key);
            drop(last);
            VSCB_BUDGET.store(budget - 1, Ordering::Relaxed);
            log::info!(
                "vscbs slot={start_slot} n={num_buffers} cb={cb:p}"
            );
        }
    }
    f(this, start_slot, num_buffers, pp_cbs);
    clt!("exit VSSetConstantBuffers");
}

pub(crate) unsafe extern "system" fn thunk_present(
    this: *mut c_void,
    sync_interval: u32,
    flags: u32,
) -> HRESULT {
    let f: PresentFn = std::mem::transmute(ORIG_PRESENT.load(Ordering::Relaxed));
    let n = FRAME_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    clt!("enter Present sc={:p} n={n} sync={sync_interval} flags={flags}", this);
    if verbose() && (n <= 10 || n.is_multiple_of(120)) {
        log::debug!(
            "present #{n} sync={sync_interval} flags={flags} | {} | {} | {}",
            crate::res_map_sizes(),
            camera::cam_map_sizes(),
            taa::taa_map_sizes()
        );
    }
    diag::present_crosscheck(n);
    // Stage 3b: the frame is fully drawn at this point, so the resolve pass can
    // read the back buffer and write the result back into it before DXGI takes it.
    taa::on_present(this);
    // Publish where the game is (main menu vs world) into the shared section, so an
    // external automation harness can read it without opening the game. Throttled:
    // five volatile reads per present is needless, and the words only change a
    // handful of times per session.
    if n.is_multiple_of(30) {
        gamestate::poll();
    }
    // The HUD goes after the resolve and before the original Present, so it lands
    // on top of the resolved output rather than under it.
    unsafe { hud::render_frame(this) };
    let hr = f(this, sync_interval, flags);
    clt!("exit Present hr={hr:#x}");
    hr
}

// HRESULT ID3D11Device::CreateTexture2D(This, const D3D11_TEXTURE2D_DESC*,
//   const D3D11_SUBRESOURCE_DATA*, ID3D11Texture2D**) — slot 5.
// Only purpose: find the game's depth-stencil texture so the TAA resolve can
// decide whether depth-based reprojection is possible (taa.rs).
pub(crate) unsafe extern "system" fn thunk_create_texture2d(
    this: *mut c_void,
    p_desc: *const taa::Tex2DDesc,
    p_initial_data: *const c_void,
    pp_texture: *mut *mut c_void,
) -> HRESULT {
    clt!("enter CreateTexture2D this={:p}", this);
    let f: unsafe extern "system" fn(
        *mut c_void, *const taa::Tex2DDesc, *const c_void, *mut *mut c_void,
    ) -> HRESULT = std::mem::transmute(ORIG_CREATE_TEX2D.load(Ordering::Relaxed));
    // ReShade path (`-reshade-depth`): rewrite depth-stencil creation descriptors
    // to typeless + shader-resource bind (ReShade's `on_create_resource` D3D11
    // branch) so the selected depth-stencil can be SRV'd directly, and record it
    // in the tracker with the game's original descriptor. The classic candidate
    // path is skipped while the switch is on; `probe_depth` is replaced by
    // `reshade_depth::run` at present time.
    if crate::cfg::reshade_depth() && !p_desc.is_null() {
        let orig = *p_desc;
        if let Some(rewritten) = crate::reshade_depth::rewrite_texture_desc(&orig) {
            let hr = f(this, &raw const rewritten, p_initial_data, pp_texture);
            if hr == 0 && !pp_texture.is_null() {
                let tex = *pp_texture;
                crate::reshade_depth::note_texture(tex, &orig);
                taa::note_any_texture(tex, &rewritten);
                if crashlog::enabled() {
                    unsafe { ensure_release_hook_tex(tex) };
                }
            }
            clt!("exit CreateTexture2D hr={hr:#x} (reshade-depth)");
            return hr;
        }
    }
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
        // Crashlog: identity at creation pairs with the Release hook below to give
        // each texture a full create -> destroy lifetime in the trace.
        cl!("create tex={:p} {}x{} fmt={} usage={:#x} bind={:#x}",
            tex, desc.width, desc.height, desc.format, desc.usage, desc.bind_flags);
        // Crashlog: observe this class's destruction (see thunk_release_tex).
        if crashlog::enabled() {
            unsafe { ensure_release_hook_tex(tex) };
        }
    }
    clt!("exit CreateTexture2D hr={hr:#x}");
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
    data1: 0x50c8_3a1c,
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
    let vtable = *sc.cast::<*mut c_void>();
    if !vtable.is_null() && SC_VTABLE.load(Ordering::Relaxed) != vtable {
        // Record the vtable only once the slot is verified hooked; otherwise a
        // failed patch would mark this vtable done and never retry it.
        if hook_slot("Present(factory)", sc, 8, thunk_present as *mut c_void, &ORIG_PRESENT) {
            SC_VTABLE.store(vtable, Ordering::Relaxed);
        }
    }
    log::info!("factory CreateSwapChain -> sc={sc:p}");
}

#[allow(clippy::cast_possible_wrap)]  // COM HRESULT is a 32-bit bit pattern; u32 literal -> i32 reinterpretation is the standard way to write E_* codes
pub(crate) unsafe extern "system" fn thunk_create_swapchain(
    this: *mut c_void,
    p_device: *mut c_void,
    p_desc: *const c_void,
    pp_swap_chain: *mut *mut c_void,
) -> HRESULT {
    clt!("enter CreateSwapChain this={:p} dev={:p}", this, p_device);
    if p_desc.is_null() || pp_swap_chain.is_null() {
        clt!("exit CreateSwapChain hr=E_INVALIDARG");
        return 0x8007_0057_u32 as i32; // E_INVALIDARG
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
        let bytes = unsafe { std::slice::from_raw_parts(p_desc.cast::<u8>(), 48) };
        let mut s = String::with_capacity(48 * 3);
        for (i, b) in bytes.iter().enumerate() {
            let _ = write!(s, "{b:02x} ");
            if i % 16 == 15 {
                s.push('\n');
            }
        }
        log::info!("thunk CreateSwapChain desc[0..48]:\n{s}");
    }

    // Forward to the native legacy CreateSwapChain first, and only reach for the
    // DESC1 conversion if that call really fails. The game's own desc succeeds
    // through the native path (hr=0x0 in-game), so the fallback stays just that:
    // a fallback.
    let orig = ORIG_CREATE_SC.load(Ordering::Relaxed);
    if !orig.is_null() {
        let f: CreateScFn = std::mem::transmute(orig);
        let mut sc: *mut c_void = std::ptr::null_mut();
        let hr = f(this, p_device, p_desc, &raw mut sc);
        if hr == 0 && !sc.is_null() {
            log::info!("thunk CreateSwapChain legacy-orig hr=0x0");
            *(pp_swap_chain) = sc;
            unsafe { adopt_swapchain(sc) };
            clt!("exit CreateSwapChain hr={hr:#x} sc={:p}", sc);
            return hr;
        }
        log::info!(
            "thunk CreateSwapChain legacy-orig hr={hr:#x}; falling back to slot15"
        );
    }
    let legacy: LegacySwapChainDesc =
        unsafe { std::ptr::read(p_desc.cast::<LegacySwapChainDesc>()) };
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
        log::info!("thunk CreateSwapChain: factory does not QI to IDXGIFactory2; cannot convert");
        clt!("exit CreateSwapChain hr=E_NOINTERFACE");
        return 0x8000_4002_u32 as i32; // E_NOINTERFACE
    }
    let orig15 = *taa::vt(fac2).add(FAC_CREATE_SWAP_CHAIN_FOR_HWND);
    if orig15.is_null() {
        log::info!("thunk CreateSwapChain: IDXGIFactory2 slot15 null; cannot convert");
        taa::release(fac2);
        clt!("exit CreateSwapChain hr=E_INVALIDARG");
        return 0x8007_0057_u32 as i32; // E_INVALIDARG
    }
    let f15: CreateScHwndFn = std::mem::transmute(orig15);
    let mut sc1: *mut c_void = std::ptr::null_mut();
    let hr = f15(fac2, p_device, hwnd, &raw const desc1, &raw const desc_fs, std::ptr::null_mut(), &raw mut sc1);
    log::info!(
        "thunk CreateSwapChain legacy({}x{} fmt={} win={} eff={}) -> factory2.CreateSwapChainForHwnd hr={hr:#x}",
        desc1.width, desc1.height, desc1.format, desc_fs.windowed, desc1.swap_effect
    );
    if hr == 0 && !sc1.is_null() {
        *(pp_swap_chain) = sc1;
        unsafe { adopt_swapchain(sc1) };
    }
    taa::release(fac2);
    clt!("exit CreateSwapChain hr={hr:#x} sc={:p}", sc1);
    hr
}

// void ID3D11DeviceContext::ClearDepthStencilView(This, ID3D11DepthStencilView*,
//   UINT, FLOAT, UINT8) — slot 53.
//
// The snapshot has to be taken before the original call. On the same immediate
// context a copy issued here is ordered ahead of the clear, so it preserves the scene
// depth the clear is about to destroy; the clear does not retroactively change it.
// UINT8 occupies a full slot under the x86 ABI, so it is carried as u32 to keep the
// pass-through bit-identical to whatever the game passed.
pub(crate) unsafe extern "system" fn thunk_clear_dsv(
    this: *mut c_void,
    dsv: *mut c_void,
    clear_flags: u32,
    depth: f32,
    stencil: u32,
) {
    taa::note_clear_dsv(this, dsv, clear_flags, depth, stencil);
    clt!("enter ClearDepthStencilView this={:p} dsv={:p} flags={clear_flags} depth={depth} stencil={stencil}",
        this, dsv);
    // ReShade path: DepthCopyBeforeClears — queue the backup copy before the
    // native clear executes, so the backup holds the written depth.
    crate::reshade_depth::on_clear(this, dsv, clear_flags, depth);
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, f32, u32) =
        std::mem::transmute(ORIG_CLEAR_DSV.load(Ordering::Relaxed));
    f(this, dsv, clear_flags, depth, stencil);
    clt!("exit ClearDepthStencilView");
}

/// [dsv2] Log every DSV the device creates with its source resource pointer, so
/// the scene's depth binding can be tied back to a tracked depth texture.
pub(crate) unsafe extern "system" fn thunk_create_dsv(
    this: *mut c_void,
    p_resource: *mut c_void,
    p_desc: *const c_void,
    pp_dsv: *mut *mut c_void,
) -> HRESULT {
    clt!("enter CreateDepthStencilView this={:p} res={:p}", this, p_resource);
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(ORIG_CREATE_DSV.load(Ordering::Relaxed));
    // ReShade path: fix a default/typeless DSV view format to the typed
    // depth-stencil format (ReShade's `on_create_resource_view`), so a view over
    // the rewritten typeless depth resource gets a usable format. An explicit
    // concrete format from the app passes through untouched.
    let mut fixed_desc = [0u32; 8]; // D3D11_DEPTH_STENCIL_VIEW_DESC is 32 bytes.
    let desc_arg: *const c_void = if crate::cfg::reshade_depth() && !p_desc.is_null() {
        std::ptr::copy_nonoverlapping(p_desc.cast::<u32>(), fixed_desc.as_mut_ptr(), 8);
        let fmt = fixed_desc[0];
        let typed = crate::reshade_depth::dsv_view_format(
            fmt,
            crate::reshade_depth::resource_typeless_format(p_resource),
        );
        if typed != fmt {
            fixed_desc[0] = typed;
            log::info!("reshade-depth: DSV view format {fmt} -> {typed} over resource {p_resource:p}");
        }
        fixed_desc.as_ptr().cast::<c_void>()
    } else {
        p_desc
    };
    let hr = f(this, p_resource, desc_arg, pp_dsv);
    if hr == 0 && !pp_dsv.is_null() {
        note_dsv_tex(*pp_dsv, p_resource);
        crate::reshade_depth::note_dsv(*pp_dsv, p_resource);
        // Crashlog: observe this class's destruction (see thunk_release_dsv).
        if crashlog::enabled() {
            unsafe { ensure_release_hook_dsv(*pp_dsv) };
        }
    }
    clt!("exit CreateDepthStencilView hr={:#x} dsv={:p}", hr,
        if pp_dsv.is_null() { std::ptr::null_mut() } else { *pp_dsv });
    let k = DSVCREATE_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 24 {
        let dsv = if pp_dsv.is_null() { std::ptr::null_mut() } else { *pp_dsv };
        log::info!("dsvcreate#{k} res={p_resource:p} hr={hr:#x} dsv={dsv:p}");
    }
    hr
}

type ReleaseFn = unsafe extern "system" fn(*mut c_void);

/// Crashlog identity for a texture being released. `GetDesc` is read-only and safe
/// while the object is still alive inside its own Release call; a null vtable —
/// the freed-object shape this trace hunts for — degrades to the pointer instead
/// of faulting here.
unsafe fn tex_identity(p: *mut c_void) -> String {
    let vt = *p.cast::<*mut *mut c_void>();
    if vt.is_null() {
        return "desc=<null vtable>".to_string();
    }
    let mut d = taa::Tex2DDesc::default();
    let f: unsafe extern "system" fn(*mut c_void, *mut taa::Tex2DDesc) =
        std::mem::transmute(*vt.add(taa::TEX_GET_DESC));
    f(p, &raw mut d);
    format!(
        "{}x{} fmt={} usage={:#x} bind={:#x}",
        d.width, d.height, d.format, d.usage, d.bind_flags
    )
}

/// Crashlog only (installed from `thunk_create_texture2d` while the trace is on):
/// logs every `ID3D11Texture2D` destruction with its identity and thread, then
/// forwards to the native Release.
pub(crate) unsafe extern "system" fn thunk_release_tex(this: *mut c_void) {
    crashlog::line(format!("release tex={:p} {}", this, tex_identity(this)));
    let f: ReleaseFn = std::mem::transmute(ORIG_RELEASE_TEX.load(Ordering::Relaxed));
    f(this);
}

/// Crashlog only (installed from `thunk_create_dsv` while the trace is on).
pub(crate) unsafe extern "system" fn thunk_release_dsv(this: *mut c_void) {
    crashlog::line(format!("release dsv={this:p}"));
    let f: ReleaseFn = std::mem::transmute(ORIG_RELEASE_DSV.load(Ordering::Relaxed));
    f(this);
}

/// [dsv2] Log every context the device hands out via `GetImmediateContext` and
/// observation-hook it. The returned context may carry a heap vtable (the first
/// one does), so the vtable is logged with it.
// SRV creation and binding: the engine sampling its own depth is the moment the
// scene depth is provably present, and it needs no draw-call hooks to observe.
pub(crate) unsafe extern "system" fn thunk_create_srv(
    this: *mut c_void,
    p_resource: *mut c_void,
    p_desc: *const c_void,
    pp_srv: *mut *mut c_void,
) -> HRESULT {
    clt!("enter CreateShaderResourceView this={:p} res={:p}", this, p_resource);
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(ORIG_CREATE_SRV.load(Ordering::Relaxed));
    let hr = f(this, p_resource, p_desc, pp_srv);
    if hr == 0 && !pp_srv.is_null() {
        note_srv_tex(*pp_srv, p_resource);
    }
    clt!("exit CreateShaderResourceView hr={hr:#x}");
    hr
}

pub(crate) unsafe extern "system" fn thunk_psr(
    this: *mut c_void,
    start_slot: u32,
    num_views: u32,
    pp_views: *const *mut c_void,
) {
    let f: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void) =
        std::mem::transmute(ORIG_PSR.load(Ordering::Relaxed));
    clt!("enter PSSetShaderResources this={:p} slot={start_slot} n={num_views}", this);
    if !pp_views.is_null() {
        for i in 0..num_views.min(32) {
            crate::taa::psr_snapshot(this, *pp_views.add(i as usize));
        }
    }
    f(this, start_slot, num_views, pp_views);
    clt!("exit PSSetShaderResources");
}

pub(crate) unsafe extern "system" fn thunk_get_imm_ctx(this: *mut c_void, pp_ctx: *mut *mut c_void) {
    clt!("enter GetImmediateContext this={:p}", this);
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(ORIG_GET_IMM_CTX.load(Ordering::Relaxed));
    f(this, pp_ctx);
    clt!("exit GetImmediateContext ctx={:p}",
        if pp_ctx.is_null() { std::ptr::null_mut() } else { *pp_ctx });
    if !pp_ctx.is_null() {
        let ctx = *pp_ctx;
        let k = GETIMM_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 20 {
            let vt = if ctx.is_null() { std::ptr::null_mut() } else { *ctx.cast::<*mut c_void>() };
            log::info!("getimmctx#{k} dev={this:p} ctx={ctx:p} vt={vt:p}");
        }
        ensure_obs_hooks(ctx);
    }
}

/// [dsv2] Same for deferred contexts: the renderer may bind on a deferred context
/// and execute via `ExecuteCommandList`, which no existing hook observes.
pub(crate) unsafe extern "system" fn thunk_create_deferred(
    this: *mut c_void,
    flags: u32,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    clt!("enter CreateDeferredContext this={:p} flags={flags}", this);
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(ORIG_CREATE_DEFERRED.load(Ordering::Relaxed));
    let hr = f(this, flags, pp_ctx);
    clt!("exit CreateDeferredContext hr={hr:#x}");
    let k = DEFERRED_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 20 {
        let ctx = if pp_ctx.is_null() { std::ptr::null_mut() } else { *pp_ctx };
        log::info!("deferred#{k} dev={this:p} flags={flags} hr={hr:#x} ctx={ctx:p}");
    }
    if hr == 0 && !pp_ctx.is_null() {
        ensure_obs_hooks(*pp_ctx);
    }
    hr
}

// --- geometry workload per bound DSV ----------------------------------------
// "Which attachment receives the world's depth" is a question about draw calls,
// not about bindings: a DSV can stay bound all frame with depth writes off, and
// the buffer that gets the scene may not be the one bound at Present. Slots come
// from um/d3d11.h ID3D11DeviceContext, anchored on the numbering the runtime
// already verifies (Map=14, OMSetRenderTargets=33, ClearDepthStencilView=53).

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

pub(crate) fn note_dsv_tex(view: *mut c_void, tex: *mut c_void) {
    if view.is_null() || tex.is_null() {
        return;
    }
    let mut m = DSV_TEX.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().unwrap();
    if m.len() < 64 {
        m.insert(view as usize, tex as usize);
    }
}

static SRV_TEX: OnceLock<Mutex<std::collections::HashMap<usize, usize>>> = OnceLock::new();

pub(crate) fn note_srv_tex(srv: *mut c_void, tex: *mut c_void) {
    if srv.is_null() || tex.is_null() {
        return;
    }
    let mut m = SRV_TEX.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().unwrap();
    if m.len() < 512 {
        m.insert(srv as usize, tex as usize);
    }
}

pub(crate) fn srv_texture(srv: *mut c_void) -> *mut c_void {
    match SRV_TEX.get() {
        Some(m) => match m.lock().unwrap().get(&(srv as usize)) {
            Some(t) => *t as *mut c_void,
            None => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

pub(crate) fn dsv_texture(view: *mut c_void) -> *mut c_void {
    match DSV_TEX.get() {
        Some(m) => match m.lock().unwrap().get(&(view as usize)) {
            Some(t) => *t as *mut c_void,
            None => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

// Per-context OMSetRenderTargets event counts: which contexts actually issue
// output-merger state changes in-world. Paired with draw_stats() this answers
// "is the scene-rendering context hooked and active at all".
static OM_PER_CTX: OnceLock<Mutex<std::collections::HashMap<usize, u64>>> = OnceLock::new();

pub(crate) fn note_om_event(this: *mut c_void) {
    let mut m = OM_PER_CTX
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap();
    *m.entry(this as usize).or_insert(0) += 1;
}

pub(crate) fn om_per_ctx() -> Vec<(usize, u64)> {
    match OM_PER_CTX.get() {
        Some(m) => m.lock().unwrap().iter().map(|(k, v)| (*k, *v)).collect(),
        None => Vec::new(),
    }
}
// Draw workload grouped by bound DSV view: draws, and vertices/indices submitted.
static DSV_WORK: OnceLock<Mutex<std::collections::HashMap<usize, (u64, u64)>>> =
    OnceLock::new();

// DrawIndexed takes no index-buffer parameter — the bound IB comes from
// IASetIndexBuffer state. The signature was once declared with a phantom
// leading pointer, which misaligned every stdcall cleanup through this hook
// and crashed the first real caller (the ImGui DX11 backend's first frame).
type DrawIndexedFn = unsafe extern "system" fn(*mut c_void, u32, u32, i32);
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
pub(crate) fn draw_stats() -> (u64, u64, Vec<usize>) {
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

pub(crate) unsafe extern "system" fn thunk_draw_indexed(
    this: *mut c_void,
    index_count: u32,
    start: u32,
    base: i32,
) {
    let f: DrawIndexedFn = std::mem::transmute(ORIG_DRAW_INDEXED.load(Ordering::Relaxed));
    clt!("enter DrawIndexed this={:p} index_count={index_count} start={start} base={base}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), u64::from(index_count));
    crate::reshade_depth::on_draw(this, u64::from(index_count), 1, false);
    f(this, index_count, start, base);
    clt!("exit DrawIndexed");
}

pub(crate) unsafe extern "system" fn thunk_draw(this: *mut c_void, count: u32, start: u32) {
    let f: DrawFn = std::mem::transmute(ORIG_DRAW.load(Ordering::Relaxed));
    clt!("enter Draw this={:p} count={count} start={start}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), u64::from(count));
    crate::reshade_depth::on_draw(this, u64::from(count), 1, false);
    f(this, count, start);
    clt!("exit Draw");
}

pub(crate) unsafe extern "system" fn thunk_draw_indexed_instanced(
    this: *mut c_void,
    count_per_instance: u32,
    instance_count: u32,
    start_index: u32,
    base_vertex: i32,
    start_instance: u32,
) {
    let f: DrawIndexedInstancedFn =
        std::mem::transmute(ORIG_DRAW_INDEXED_INSTANCED.load(Ordering::Relaxed));
    clt!("enter DrawIndexedInstanced this={:p} cpi={count_per_instance} inst={instance_count}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), u64::from(count_per_instance) * u64::from(instance_count));
    crate::reshade_depth::on_draw(this, u64::from(count_per_instance), u64::from(instance_count), false);
    f(this, count_per_instance, instance_count, start_index, base_vertex, start_instance);
    clt!("exit DrawIndexedInstanced");
}

pub(crate) unsafe extern "system" fn thunk_draw_instanced(
    this: *mut c_void,
    count_per_instance: u32,
    instance_count: u32,
    start_vertex: u32,
    start_instance: u32,
) {
    let f: DrawInstancedFn = std::mem::transmute(ORIG_DRAW_INSTANCED.load(Ordering::Relaxed));
    clt!("enter DrawInstanced this={:p} cpi={count_per_instance} inst={instance_count}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), u64::from(count_per_instance) * u64::from(instance_count));
    crate::reshade_depth::on_draw(this, u64::from(count_per_instance), u64::from(instance_count), false);
    f(this, count_per_instance, instance_count, start_vertex, start_instance);
    clt!("exit DrawInstanced");
}

// Indirect draws: the CPU never sees a vertex count, so they are counted as one
// draw each with zero vertices. If the renderer is GPU-driven these are the only
// geometry entry points that exist, and the direct-draw hooks would see nothing.
pub(crate) unsafe extern "system" fn thunk_draw_auto(this: *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void) =
        std::mem::transmute(ORIG_DRAW_AUTO.load(Ordering::Relaxed));
    clt!("enter DrawAuto this={:p}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    crate::reshade_depth::on_draw(this, 0, 1, false);
    f(this);
    clt!("exit DrawAuto");
}

pub(crate) unsafe extern "system" fn thunk_draw_ii_ind(
    this: *mut c_void,
    p_index_buffer: *mut c_void,
    p_args: *mut c_void,
) {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) =
        std::mem::transmute(ORIG_DRAW_II_IND.load(Ordering::Relaxed));
    clt!("enter DrawIndexedInstancedIndirect this={:p} ib={:p} args={:p}", this, p_index_buffer, p_args);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    crate::reshade_depth::on_draw(this, 0, 0, true);
    f(this, p_index_buffer, p_args);
    clt!("exit DrawIndexedInstancedIndirect");
}

pub(crate) unsafe extern "system" fn thunk_draw_i_ind(this: *mut c_void, p_args: *mut c_void, offset: u32) {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) =
        std::mem::transmute(ORIG_DRAW_I_IND.load(Ordering::Relaxed));
    clt!("enter DrawInstancedIndirect this={:p} args={:p} offset={offset}", this, p_args);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    crate::reshade_depth::on_draw(this, 0, 0, true);
    f(this, p_args, offset);
    clt!("exit DrawInstancedIndirect");
}

// ExecuteCommandList census: the draw hooks see ~zero geometry on every hooked
// context while OM state changes churn on one of them, so the scene may render
// by replaying command lists recorded elsewhere. Slot 58 = C++ declaration
// index 51 + 7 base methods, cross-checked against the verified anchors
// (Map=14, OMSetRenderTargets=33, ClearDepthStencilView=53).
static ECL_SEEN: AtomicU64 = AtomicU64::new(0);
static ECL_LOGGED: AtomicU32 = AtomicU32::new(0);

pub(crate) unsafe extern "system" fn thunk_execute_command_list(
    this: *mut c_void,
    p_command_list: *mut c_void,
) {
    let n = ECL_SEEN.fetch_add(1, Ordering::Relaxed);
    let k = ECL_LOGGED.fetch_add(1, Ordering::Relaxed);
    if k < 5 {
        log::info!("ecl#{n} ctx={this:p} list={p_command_list:p}");
    }
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void) =
        std::mem::transmute(ORIG_EXECUTE_COMMAND_LIST.load(Ordering::Relaxed));
    clt!("enter ExecuteCommandList this={:p} list={:p}", this, p_command_list);
    // ReShade path: a recorded command list executed on a context inherits its
    // state (ReShade's execute-command-list merge).
    crate::reshade_depth::on_execute_command_list(this, p_command_list);
    f(this, p_command_list);
    clt!("exit ExecuteCommandList");
}

pub(crate) fn ecl_count() -> u64 {
    ECL_SEEN.load(Ordering::Relaxed)
}

pub(crate) unsafe extern "system" fn thunk_om_set_dss(this: *mut c_void, dss: *mut c_void, stencil_ref: u32) {
    let f: OmSetDssFn = std::mem::transmute(ORIG_OM_SET_DSS.load(Ordering::Relaxed));
    let prev = LAST_DSS.load(Ordering::Relaxed);
    LAST_DSS.store(dss, Ordering::Relaxed);
    clt!("enter OMSetDepthStencilState this={:p} dss={:p} dss_out={:p} stencil_ref={stencil_ref}",
        this, dss, prev);
    if dss != prev {
        let k = DSS_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 40 {
            log::info!("omset_dss#{k} dss={dss:p} prev={prev:p} stencil_ref={stencil_ref}");
        }
    }
    f(this, dss, stencil_ref);
    clt!("exit OMSetDepthStencilState");
}

/// Per-DSV draw workload snapshot, for the resolve image's Present hook.
pub(crate) fn dsv_work_snapshot() -> Vec<(usize, u64, u64)> {
    match DSV_WORK.get() {
        Some(m) => m.lock().unwrap().iter().map(|(k, v)| (*k, v.0, v.1)).collect(),
        None => Vec::new(),
    }
}

/// (context, draws with a bound DSV, draws total) per hooked context.
pub(crate) fn draw_per_ctx() -> Vec<(usize, u64, u64)> {
    match DRAW_PER_CTX.get() {
        Some(m) => m.lock().unwrap().iter().map(|(k, v)| (*k, v.0, v.1)).collect(),
        None => Vec::new(),
    }
}

pub(crate) fn dsv_work_reset() {
    if let Some(m) = DSV_WORK.get() {
        m.lock().unwrap().clear();
    }
}
// ---------------------------------------------------------------------------
// QI probe (FC3_TAA_QIPROBE=1).
//
// Mystery: OMSetRenderTargets fires ~50x/frame on the first immediate context
// while every hooked draw slot stays at ~0 calls across all 16 hooked contexts
// (s69). Hypothesis: the engine QueryInterface's a context/device for an
// extended interface (ID3D11DeviceContext1..4 / ID3D11Device1..4) and submits
// geometry through the returned wrapper object, which carries its own vtable
// that the base hooks never patch.
//
// This section hooks slot 0 (QueryInterface) on every hooked context and the
// device, logs each distinct (object, IID) pair with the returned pointer, and
// when a *different* object comes back for an extended D3D interface it patches
// that wrapper's own vtable with counting thunks. Device-wrapper deferred
// contexts are handed to ensure_obs_hooks so their workload becomes visible.
// ---------------------------------------------------------------------------

use crate::hooks::{hook_wrap_slot, ORIG_QI_CTX, ORIG_QI_DEV};

static WRAP_ORIG: OnceLock<Mutex<std::collections::HashMap<(usize, usize), usize>>> =
    OnceLock::new();
#[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
static QI_LOG_SEEN: OnceLock<Mutex<std::collections::HashSet<(usize, [u8; 16])>>> =
    OnceLock::new();
static WRAP_VTS: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();

// Wrapper call counters, keyed by kind.
static WRAP_DI: AtomicU64 = AtomicU64::new(0);    // context wrapper DrawIndexed
static WRAP_DII: AtomicU64 = AtomicU64::new(0);   // context wrapper DrawIndexedInstanced
static WRAP_OMRT: AtomicU64 = AtomicU64::new(0);  // context wrapper OMSetRenderTargets
static WRAP_ECL: AtomicU64 = AtomicU64::new(0);   // context wrapper ExecuteCommandList
static WRAP_CDC: AtomicU64 = AtomicU64::new(0);   // device wrapper CreateDeferredContext
static WRAP_GIC: AtomicU64 = AtomicU64::new(0);   // device wrapper GetImmediateContext
static WRAP_FIRST_LOG: AtomicU32 = AtomicU32::new(0);

// Slot-kind tags for the (object, slot) orig map — same indices as the vtable.
const WK_DI: usize = 12;
const WK_DII: usize = 20;
const WK_OMRT: usize = 33;
const WK_ECL: usize = 58;
const WK_CDC: usize = 27;
const WK_GIC: usize = 40;

const fn guid_bytes(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    [
        (d1 & 0xff) as u8,
        ((d1 >> 8) & 0xff) as u8,
        ((d1 >> 16) & 0xff) as u8,
        ((d1 >> 24) & 0xff) as u8,
        (d2 & 0xff) as u8,
        ((d2 >> 8) & 0xff) as u8,
        (d3 & 0xff) as u8,
        ((d3 >> 8) & 0xff) as u8,
        d4[0],
        d4[1],
        d4[2],
        d4[3],
        d4[4],
        d4[5],
        d4[6],
        d4[7],
    ]
}

const IID_CTX: [u8; 16] =
    guid_bytes(0xc0bf_a96c, 0xe089, 0x44fb, [0x8e, 0xaf, 0x26, 0xf8, 0x79, 0x61, 0x90, 0xda]);
const IID_CTX1: [u8; 16] =
    guid_bytes(0xbb2c_6faa, 0xb5fb, 0x4082, [0x8e, 0x6b, 0x38, 0x8b, 0x8c, 0xfa, 0x90, 0xe1]);
const IID_CTX2: [u8; 16] =
    guid_bytes(0x420d_5b32, 0xb90c, 0x4da4, [0xbe, 0xf0, 0x35, 0x9f, 0x6a, 0x24, 0xa8, 0x3a]);
const IID_CTX3: [u8; 16] =
    guid_bytes(0xb4e3_c01d, 0xe79e, 0x4637, [0x91, 0xb2, 0x51, 0x0e, 0x9f, 0x4c, 0x9b, 0x8f]);
const IID_CTX4: [u8; 16] =
    guid_bytes(0x9176_00da, 0xf58c, 0x4c33, [0x98, 0xd8, 0x3e, 0x15, 0xb3, 0x90, 0xfa, 0x24]);
const IID_DEV: [u8; 16] =
    guid_bytes(0xdb6f_6ddb, 0xac77, 0x4e88, [0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40]);
const IID_DEV1: [u8; 16] =
    guid_bytes(0xa04b_fb29, 0x08ef, 0x43d6, [0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb, 0xe6, 0x86]);
const IID_DEV2: [u8; 16] =
    guid_bytes(0x9d06_dffa, 0xd1e5, 0x4d07, [0x83, 0xa8, 0x1b, 0xb1, 0x23, 0xf2, 0xf8, 0x41]);
const IID_DEV3: [u8; 16] =
    guid_bytes(0xa05c_8c37, 0xd2c6, 0x4732, [0xb3, 0xa0, 0x9c, 0xe0, 0xb0, 0xdc, 0x9a, 0xe6]);
const IID_DEV4: [u8; 16] =
    guid_bytes(0x8992_ab71, 0x02e6, 0x4b8d, [0xba, 0x48, 0xb0, 0x56, 0xdc, 0xda, 0x42, 0xc4]);
const IID_MT: [u8; 16] =
    guid_bytes(0x9b7e_4e00, 0x342c, 0x4106, [0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0]);

fn iid_name(b: &[u8; 16]) -> &'static str {
    if *b == IID_CTX { return "ID3D11DeviceContext"; }
    if *b == IID_CTX1 { return "ID3D11DeviceContext1"; }
    if *b == IID_CTX2 { return "ID3D11DeviceContext2"; }
    if *b == IID_CTX3 { return "ID3D11DeviceContext3"; }
    if *b == IID_CTX4 { return "ID3D11DeviceContext4"; }
    if *b == IID_DEV { return "ID3D11Device"; }
    if *b == IID_DEV1 { return "ID3D11Device1"; }
    if *b == IID_DEV2 { return "ID3D11Device2"; }
    if *b == IID_DEV3 { return "ID3D11Device3"; }
    if *b == IID_DEV4 { return "ID3D11Device4"; }
    if *b == IID_MT { return "ID3D11Multithread"; }
    "?"
}

fn iid_hex(b: &[u8; 16]) -> String {
    let mut s = String::with_capacity(32);
    for x in b {
        let _ = write!(s, "{x:02x}");
    }
    s
}

unsafe fn read_iid(riid: *const u8) -> [u8; 16] {
    let mut out = [0u8; 16];
    if !riid.is_null() {
        std::ptr::copy_nonoverlapping(riid, out.as_mut_ptr(), 16);
    }
    out
}

fn wrap_orig(this: *mut c_void, slot: usize) -> *mut c_void {
    match WRAP_ORIG.get() {
        Some(m) => {
            let g = m.lock().unwrap().get(&(this as usize, slot)).copied();
            g.unwrap_or(0) as *mut c_void
        }
        None => std::ptr::null_mut(),
    }
}

/// Hook a wrapper object's vtable for the given interface family.
unsafe fn hook_wrapper(out: *mut c_void, is_ctx: bool) {
    let vt = *out.cast::<*mut c_void>();
    if vt.is_null() {
        return;
    }
    {
        let seen = WRAP_VTS.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
        if !seen.lock().unwrap().insert(vt as usize) {
            return;
        }
    }
    let map = WRAP_ORIG.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    log::info!(
        "qi-wrap: hooking {} wrapper {:p} vtable={:p}",
        if is_ctx { "context" } else { "device" },
        out,
        vt
    );
    if is_ctx {
        hook_wrap_slot("wrap DrawIndexed", out, WK_DI, w_thunk_draw_indexed as *mut c_void, map);
        hook_wrap_slot("wrap DrawIndexedInstanced", out, WK_DII, w_thunk_draw_ii as *mut c_void, map);
        hook_wrap_slot("wrap OMSetRenderTargets", out, WK_OMRT, w_thunk_omset_rt as *mut c_void, map);
        hook_wrap_slot("wrap ExecuteCommandList", out, WK_ECL, w_thunk_ecl as *mut c_void, map);
    } else {
        hook_wrap_slot("wrap CreateDeferredContext", out, WK_CDC, w_thunk_create_deferred as *mut c_void, map);
        hook_wrap_slot("wrap GetImmediateContext", out, WK_GIC, w_thunk_get_imm_ctx as *mut c_void, map);
    }
}
unsafe fn qi_probe_impl(
    this: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
    orig: *mut c_void,
) -> HRESULT {
    let f: unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(orig);
    let hr = f(this, riid, ppv);
    if hr != 0 || ppv.is_null() || riid.is_null() {
        return hr;
    }
    let out = *ppv;
    let iid = read_iid(riid);
    let fresh = {
        let seen = QI_LOG_SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
        seen.lock().unwrap().insert((this as usize, iid))
    };
    if fresh {
        let name = iid_name(&iid);
        if name == "?" {
            log::info!(
                "qi: this={:p} riid={} out={:p} hr=0 (unknown IID)",
                this,
                iid_hex(&iid),
                out
            );
        } else if out != this {
            log::info!(
                "qi: this={this:p} riid={name} out={out:p} hr=0 (WRAPPER)"
            );
        } else {
            log::info!("qi: this={this:p} riid={name} out=same hr=0");
        }
    }
    // Extended-interface wrappers are separate objects; patch their vtables.
    if out != this && !out.is_null() {
        let is_ctx = iid == IID_CTX1 || iid == IID_CTX2 || iid == IID_CTX3 || iid == IID_CTX4;
        let is_dev = iid == IID_DEV1 || iid == IID_DEV2 || iid == IID_DEV3 || iid == IID_DEV4;
        if is_ctx || is_dev {
            hook_wrapper(out, is_ctx);
        }
    }
    hr
}

pub(crate) unsafe extern "system" fn thunk_qi_probe_ctx(
    this: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_probe_impl(this, riid, ppv, ORIG_QI_CTX.load(Ordering::Relaxed))
}

pub(crate) unsafe extern "system" fn thunk_qi_probe_dev(
    this: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_probe_impl(this, riid, ppv, ORIG_QI_DEV.load(Ordering::Relaxed))
}

unsafe fn wrap_first_log(tag: &str, this: *mut c_void, detail: &str) {
    if WRAP_FIRST_LOG.fetch_add(1, Ordering::Relaxed) < 40 {
        log::info!("wrap: {tag} this={this:p} {detail}");
    }
}

pub(crate) unsafe extern "system" fn w_thunk_draw_indexed(
    this: *mut c_void,
    p_idx: *mut c_void,
    start: u32,
    count: u32,
    start_inst: u32,
) {
    WRAP_DI.fetch_add(1, Ordering::Relaxed);
    wrap_first_log("DrawIndexed", this, &format!("count={count} startInst={start_inst}"));
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32) =
        std::mem::transmute(wrap_orig(this, WK_DI));
    f(this, p_idx, start, count, start_inst);
}

pub(crate) unsafe extern "system" fn w_thunk_draw_ii(
    this: *mut c_void,
    count_per_instance: u32,
    instance_count: u32,
    start_idx: u32,
    base_vertex: i32,
    start_inst: u32,
) {
    WRAP_DII.fetch_add(1, Ordering::Relaxed);
    wrap_first_log(
        "DrawIndexedInstanced",
        this,
        &format!("cpi={count_per_instance} inst={instance_count}"),
    );
    let f: unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32) =
        std::mem::transmute(wrap_orig(this, WK_DII));
    f(this, count_per_instance, instance_count, start_idx, base_vertex, start_inst);
}

pub(crate) unsafe extern "system" fn w_thunk_omset_rt(
    this: *mut c_void,
    num_views: u32,
    pp_rtv: *const *mut c_void,
    p_dsv: *mut c_void,
) {
    WRAP_OMRT.fetch_add(1, Ordering::Relaxed);
    wrap_first_log("OMSetRenderTargets", this, &format!("num={num_views}"));
    let f: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
        std::mem::transmute(wrap_orig(this, WK_OMRT));
    f(this, num_views, pp_rtv, p_dsv);
}

pub(crate) unsafe extern "system" fn w_thunk_ecl(
    this: *mut c_void,
    p_list: *mut c_void,
    restore_state: i32,
) {
    WRAP_ECL.fetch_add(1, Ordering::Relaxed);
    wrap_first_log("ExecuteCommandList", this, "");
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, i32) =
        std::mem::transmute(wrap_orig(this, WK_ECL));
    f(this, p_list, restore_state);
}

pub(crate) unsafe extern "system" fn w_thunk_create_deferred(
    this: *mut c_void,
    flags: u32,
    pp_deferred: *mut *mut c_void,
) -> HRESULT {
    WRAP_CDC.fetch_add(1, Ordering::Relaxed);
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(wrap_orig(this, WK_CDC));
    let hr = f(this, flags, pp_deferred);
    if hr == 0 && !pp_deferred.is_null() && !(*pp_deferred).is_null() {
        let ctx = *pp_deferred;
        wrap_first_log("CreateDeferredContext", this, &format!("ctx={ctx:p} flags={flags}"));
        // Make the new context's workload visible to the normal observers.
        ensure_obs_hooks(ctx);
    }
    hr
}

pub(crate) unsafe extern "system" fn w_thunk_get_imm_ctx(
    this: *mut c_void,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    WRAP_GIC.fetch_add(1, Ordering::Relaxed);
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(wrap_orig(this, WK_GIC));
    let hr = f(this, pp_ctx);
    if hr == 0 && !pp_ctx.is_null() && !(*pp_ctx).is_null() {
        let ctx = *pp_ctx;
        wrap_first_log("GetImmediateContext(wrapper)", this, &format!("ctx={ctx:p}"));
        ensure_obs_hooks(ctx);
    }
    hr
}

/// (`DrawIndexed`, `DrawIndexedInstanced`, `OMSetRT`, ECL, `CreateDeferred`, `GetImmCtx`)
/// seen on extended-interface wrappers.
pub(crate) fn wrap_stats() -> (u64, u64, u64, u64, u64, u64) {
    (
        WRAP_DI.load(Ordering::Relaxed),
        WRAP_DII.load(Ordering::Relaxed),
        WRAP_OMRT.load(Ordering::Relaxed),
        WRAP_ECL.load(Ordering::Relaxed),
        WRAP_CDC.load(Ordering::Relaxed),
        WRAP_GIC.load(Ordering::Relaxed),
    )
}
