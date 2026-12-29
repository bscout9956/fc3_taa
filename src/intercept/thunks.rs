//! FFI shims: the hooked D3D11/DXGI methods and their per-hook diagnostic state.
//! Every thunk forwards to the native function through its `ORIG_*` static in
//! `hooks`, then runs the discovery logging / camera decode / dump machinery.

use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::intercept::hooks::{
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
    camera, cap_clear, cap_clear_set, cb_note_bind, cb_seen, cfg, cl, clt, diag::crashlog, game::gamestate,
    hud, vq_calls, Ptr, region_readable, res_byte_width, resolve::taa, LAST_DSV, HRESULT,
};

static FRAME_COUNT: AtomicU32 = AtomicU32::new(0);

// Per-stage microseconds of the last completed present, for the HUD's
// performance readout. Measured only while the HUD is visible, so a closed HUD
// pays no clock reads. `stage_taa_us` covers all of `taa::on_present`, not the
// resolve alone.
static STAGE_TAA_US: AtomicU64 = AtomicU64::new(0);
static STAGE_HUD_US: AtomicU64 = AtomicU64::new(0);
static STAGE_PRESENT_US: AtomicU64 = AtomicU64::new(0);

pub(crate) fn stage_taa_us() -> u64 { STAGE_TAA_US.load(Ordering::Relaxed) }
pub(crate) fn stage_hud_us() -> u64 { STAGE_HUD_US.load(Ordering::Relaxed) }
pub(crate) fn stage_present_us() -> u64 { STAGE_PRESENT_US.load(Ordering::Relaxed) }
/// Unmaps skipped because the recorded width exceeds the readable mapping
/// (stale `res_byte_width` cache after resource-address reuse).
static BADMAP_N: AtomicU32 = AtomicU32::new(0);

// VirtualQuery measurement for docs/UNMAP_VQ_OPT.md §5: `region_readable`
// invocations from `thunk_unmap` and the VQ iterations they consumed, reported
// by the 20 000-Unmap heartbeat below.
static UNMAP_VQ_CHECKS: AtomicU64 = AtomicU64::new(0);
static UNMAP_VQ_CALLS: AtomicU64 = AtomicU64::new(0);

static DSVCREATE_LOGGED: AtomicU32 = AtomicU32::new(0);
static GETIMM_LOGGED: AtomicU32 = AtomicU32::new(0);
static DEFERRED_LOGGED: AtomicU32 = AtomicU32::new(0);
static OMSET_NONULL_LOGGED: AtomicU32 = AtomicU32::new(0);
static OMSET_NULL_LOGGED: AtomicU32 = AtomicU32::new(0);
static PRESENT_ERR_LOGGED: AtomicU32 = AtomicU32::new(0);
// Budget for the OMSetRTUAV change line: OM state changes churn thousands of
// times per second; an uncapped line per change floods the log.
static OMSETUAV_LOGGED: AtomicU32 = AtomicU32::new(0);
// Map log lines are budgeted (a menu run produced 12.9M / 1.27 GB); the
// map_info record stays unconditional.
static MAP_LOG_BUDGET: AtomicU32 = AtomicU32::new(50000);
// Per-resource Map record: res -> (data ptr, map type). A single global ptr
// misattributed Unmaps when Maps were interleaved.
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

// Viewport/OM config logging is deduped per distinct config: the game alternates
// between thousands of configs per second, and logging every change produced a
// 1 GB log that buried the CB dumps.
#[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
static SEEN_VP: OnceLock<Mutex<std::collections::HashSet<([u32; 24], u32)>>> = OnceLock::new();
const SEEN_MAX: usize = 8192;
fn seen_vp(key: ([u32; 24], u32)) -> bool {
    let set = SEEN_VP.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let mut s = set.lock().unwrap();
    if s.len() >= SEEN_MAX {
        return false;
    }
    s.insert(key)
}

// Return types follow um/d3d11.h: Map/Present return HRESULT; Unmap,
// PSSetConstantBuffers, OMSetRenderTargets(+UAV), RSSetViewports and
// UpdateSubresource return void. Declaring them HRESULT misstates the COM ABI
// (no stack drift, but wrong).
type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
type OmSetRtFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
type OmSetRtUavFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void, u32, u32, *const *mut c_void, *const u32);
type SetViewportsFn = unsafe extern "system" fn(*mut c_void, u32, *const f32);
type UpdateSubresFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const c_void, *const u8, u32, u32);
type PscbFn = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;

/// d3d11.h:1283 `D3D11_MAP_FLAG_DO_NOT_WAIT`. A flag OR'd into the map type,
/// not a type, so mask it off before comparing against `D3D11_MAP` values.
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

/// Byte count the caller's source array must hold for an `UpdateSubresource`,
/// from the box extents and row pitch (d3d11.h: `depth` slices of `rows` rows).
/// None when the box is null (whole subresource; the caller handles that via
/// `res_byte_width`), the row pitch is zero, or the extents are empty.
fn subresource_byte_bound(p_dst_box: *const c_void, row_pitch: u32) -> Option<usize> {
    if p_dst_box.is_null() || row_pitch == 0 {
        return None;
    }
    let b = unsafe { *p_dst_box.cast::<D3D11Box>() };
    // D3D11_BOX right/bottom/back are EXCLUSIVE (MSDN: one pixel past the end),
    // so plain subtraction is the row/depth count; a +1 here would overestimate
    // and could read past the caller's array.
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

pub(crate) unsafe extern "system" fn thunk_map(
    this: *mut c_void,
    p_resource: *mut c_void,
    sub_resource: u32,
    map_type: u32,
    map_flags: u32,
    mapped: *mut taa::MappedSubresource,
) -> HRESULT {
    clt!("enter Map this={:p} res={:p} sub={sub_resource} type={map_type} flags={map_flags}",
        this, p_resource);
    let f: taa::MapFn = std::mem::transmute(ORIG_MAP.load(Ordering::Relaxed));
    let hr = f(this, p_resource, sub_resource, map_type, map_flags, mapped);
    clt!("exit Map hr={hr:#x}");
    // The camera watch needs the mapped pointer; the record attributes the
    // Unmap-time decode. Record on every successful map.
    if hr == 0 && !mapped.is_null() {
        let data = (*mapped).data;
        // Cap-and-clear per the RES_MAP_CAP policy (lib.rs): persistently mapped
        // buffers grow with streaming churn without the cap (one rust_oom abort).
        let mut g = map_info().lock().unwrap();
        cap_clear(&mut g);
        g.insert(p_resource as usize, MapRec { data: Ptr(data), map_type });
        // Diagnostics only (B_DIAG): the bookkeeping and per-map line are pure
        // observability, a periodic render-thread cost at 15k-80k maps/s.
        if cfg::diag() {
            unsafe {
                ml_map(p_resource as usize, data, map_type);
                ml_summary();
            }
            let mb = MAP_LOG_BUDGET.load(Ordering::Relaxed);
            if mb > 0 {
                MAP_LOG_BUDGET.store(mb - 1, Ordering::Relaxed);
                log::debug!(
                    "map res={p_resource:p} sub={sub_resource} type={map_type} flags={map_flags} data={data:p}"
                );
            }
        }
    }
    hr
}

// ---------------------------------------------------------------------------
// Map/Unmap lifecycle for shader-bound constant buffers
// ---------------------------------------------------------------------------
//
// Runs only under diagnostics (`cfg::diag`, B_DIAG): render-thread cost, and
// exists to answer a one-off question, not to serve the resolve — does Unmap
// fire once the game is up, or does the resource stay mapped? Keyed by resource
// identity; records a Map arriving before the previous mapping closed.
// `cb_seen()` means "bound at some point", not "still bound at map time".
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

/// Menu and gameplay are separated in analysis, not by a flag: any lifecycle line
/// can be placed against the `present #N` count written at the same moment.
unsafe fn ml_map(res: usize, data: *mut c_void, map_type: u32) {
    if !cb_seen().lock().is_ok_and(|s| s.contains(&res)) {
        return;
    }
    let Ok(mut g) = maplife().lock() else {
        return;
    };
    // Cap-and-clear per the RES_MAP_CAP policy, same rationale as MAP_INFO.
    cap_clear(&mut g);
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

/// Width histogram of mapped shader-bound buffers. `note()` is only reached when
/// `w >= camera::MIN_LEN`, so a camera in a smaller buffer is silently dropped —
/// this histogram is what would show it.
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

/// A constant buffer mapped once and never unmapped never reaches `note()`,
/// freezing the decode counter while the camera keeps moving. Scan `map_info()`
/// for such a record.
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
        // Same stale-width hazard as thunk_unmap: check the pages before reading.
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
    // Diagnostics only (B_DIAG). The persistent-map scan walks MAP_INFO every
    // 20 000 Unmaps — a render-thread spike. With diagnostics off a once-mapped
    // camera buffer is never decoded here; in-world the camera arrives via
    // UpdateSubresource (CURRENT-ISSUES.md s82), so the functional decode below
    // is unaffected.
    if cfg::diag() && camera::watch_enabled()
        && PROBE_SCAN.fetch_add(1, Ordering::Relaxed).is_multiple_of(20000)
    {
        unsafe { probe_persistent() };
        // docs/UNMAP_VQ_OPT.md §5 heartbeat: check count, VQ iterations consumed,
        // and the process-wide total.
        let checks = UNMAP_VQ_CHECKS.load(Ordering::Relaxed);
        let vqs = UNMAP_VQ_CALLS.load(Ordering::Relaxed);
        log::info!(
            "vq: unmap_checks={checks} unmap_vq={vqs} total_vq={} avg_regions_per_check={:.2}",
            vq_calls(),
            if checks > 0 { vqs as f64 / checks as f64 } else { 0.0 }
        );
    }
    if cfg::diag() && camera::watch_enabled() {
        unsafe { ml_unmap(p_resource as usize) };
    }
    // The camera watch needs only the mapped pointer, still valid here: the
    // original Unmap runs at the very end of this function.
    if camera::watch_enabled() {
        let rec = map_info().lock().ok().and_then(|mut m| m.remove(&(p_resource as usize)));
        if let Some(r) = rec {
            let w = res_byte_width(p_resource).unwrap_or(0) as usize;
            // A mapped buffer whose size we never learned is dropped here; make the
            // drop visible (a plain budget hides in-world skips, so report the rate).
            if cfg::diag() {
                let n = PROBE_NOSIZE.fetch_add(1, Ordering::Relaxed) + 1;
                if n <= 12 || n.is_multiple_of(500) {
                    log::debug!(
                        "probe: unmap res={:p} type={} skipped, width unknown, skip #{}",
                        p_resource, r.map_type, n
                    );
                }
            }
            // Collapsing would reindent a 60-line diagnostic block; kept split for readability.
            #[allow(clippy::collapsible_if)]
            if !r.data.0.is_null() {
                if w >= camera::MIN_LEN {
                    // The width can be stale (res_byte_width caches per resource
                    // address, reused by streaming), so check the pages before any
                    // read (see region_readable).
                    let vq0 = vq_calls();
                    let readable = region_readable(r.data.0 as usize, w);
                    UNMAP_VQ_CHECKS.fetch_add(1, Ordering::Relaxed);
                    UNMAP_VQ_CALLS.fetch_add(vq_calls().wrapping_sub(vq0), Ordering::Relaxed);
                    if readable {
                    // In-world, camera-sized 896-byte buffers arrive and are
                    // rejected while the decode counter stays frozen; `note()` logs
                    // a rejection only once per resource, so explain explicitly.
                    if cfg::diag() && EXPLAIN_N.fetch_add(1, Ordering::Relaxed) < 30 {
                        let sl: &[u8] =
                            unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) };
                        let why = camera::explain(sl);
                        log::info!(
                            "ml: explain res={:p} w={w} type={} {}",
                            p_resource, r.map_type, why
                        );
                    }
                    let map_kind = r.map_type & !D3D11_MAP_DO_NOT_WAIT;
                    camera::probe_view_roll(p_resource as usize, r.data.0 as usize, w, map_kind);
                    camera::note(
                        p_resource as usize,
                        r.map_type,
                        r.data.0 as usize,
                        unsafe { std::slice::from_raw_parts(r.data.0 as *const u8, w) },
                    );
                    // Jitter goes in after the decode so the offset cannot leak into
                    // the reprojection's matrices; no-op unless FC3_TAA_JITTER is set.
                    // Only a writable mapping may be modified in place. D3D11_MAP
                    // (d3d11.h:1273) READ=1..WRITE_NO_OVERWRITE=5; the
                    // D3D11_MAP_FLAG_DO_NOT_WAIT flag (0x100000) is OR'd in, so mask
                    // it off before comparing — WRITE_DISCARD|DO_NOT_WAIT is writable.
                    if matches!(map_kind, 2..=5) {
                        camera::patch_jitter(p_resource as usize, r.data.0 as usize, w, map_kind);
                    } else if cfg::diag() && !READMAP_LOGGED.swap(true, Ordering::Relaxed) {
                        // A camera arriving through a read-only map would be silently
                        // un-jittered; make that visible.
                        log::info!(
                            "cam: jitter patch refused res={:p} type={} — not a writable \
                             mapping (first of many)",
                            p_resource, r.map_type
                        );
                    }
                    } else if cfg::diag() {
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
    f(this, p_resource, sub_resource);
    clt!("exit Unmap");
}

pub(crate) unsafe extern "system" fn thunk_omset_rt(
    this: *mut c_void,
    num_views: u32,
    pp_rtvs: *const *mut c_void,
    p_dsv: *mut c_void,
) {
    if crate::vectors::viewmodel_vectors::DRAWING.load(Ordering::Relaxed) {
        let original: OmSetRtFn = std::mem::transmute(ORIG_OMSET_RT.load(Ordering::Relaxed));
        original(this, num_views, pp_rtvs, p_dsv);
        return;
    }
    let incoming = if num_views != 0 && !pp_rtvs.is_null() { *pp_rtvs } else { std::ptr::null_mut() };
    crate::probes::roof_trace::render_event(this, "om", incoming as usize);
    crate::resolve::ui_boundary::before_om(this, incoming, p_dsv);
    let f: OmSetRtFn = std::mem::transmute(ORIG_OMSET_RT.load(Ordering::Relaxed));
    note_om_event(this);
    crate::depth::depthsys::note(crate::depth::depthsys::site::OMSET_RT, this);
    // Stage 3 (§7): binding-driven candidate discovery. The DSV bound here
    // resolves to its texture through the registry regardless of how FC3 created
    // it — the hooked `CreateTexture2D` path never sees the game's depth
    // resources (STAGE2_REPORT §5). Observation only; ordering untouched.
    if !p_dsv.is_null() {
        crate::depth::depthsys::note_bound_dsv(this, p_dsv);
    }
    // [ddiag] Unknown-DSV census: a non-null DSV the view map does not know is the
    // discovery-hole signal; a null bind is the depth-less-scene signal. Bounded.
    if p_dsv.is_null() {
        crate::depth::depthsys::note_null_dsv();
    } else if crate::depth::depthsys::dsv_view_texture(p_dsv).is_null() {
        crate::depth::depthsys::note_unknown_dsv(p_dsv, crate::depth::depthsys::site::OMSET_RT);
    }
    // [ddiag] Bind-sequence ring for the thrash detector (all non-null binds).
    crate::depth::depthsys::note_bind_ring(p_dsv, crate::depth::depthsys::site::OMSET_RT);
    let last = LAST_DSV.load(Ordering::Relaxed);
    LAST_DSV.store(p_dsv, Ordering::Relaxed);
    // Crashlog: incoming (newly bound) and outgoing (replaced) DSV pointers.
    clt!("enter OMSetRenderTargets this={:p} num={} rtvs={:p} dsv_in={:p} dsv_out={:p}",
        this, num_views, pp_rtvs, p_dsv, last);
    // ReShade's unbind trigger: copy the outgoing attachment out while readable.
    if last != p_dsv {
        crate::resolve::taa::snapshot_dsv(this, last);
    }
    // Phase-shifted second observation moment (taa::bind_snapshot): the unbind
    // moment read cleared every time in the merged build, so also observe the
    // bound moment of a depth-candidate DSV while a marker is up.
    crate::resolve::taa::bind_snapshot(this, p_dsv);
    // Share the bound DSV with the resolve image: this hook runs in `[d3d11.dll]`
    // but the readback/resolve runs in `[dxgi.dll]`. See camera.rs OFF_DSV.
    crate::camera::publish_dsv(p_dsv);
    // ReShade path: track the bound depth-stencil per context.
    crate::depth::reshade_depth::on_bind(this, p_dsv);
    // [dsv2] unconditional (capped) bind log: a verbose gate left "never called"
    // ambiguous with "shared section broken".
    if p_dsv.is_null() {
        if cfg::diag() {
            let k = OMSET_NULL_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 10 {
                log::info!("omset_rt-null#{k} this={this:p} num={num_views} prev={last:p}");
            }
        }
    } else {
        crate::camera::publish_dsv_nonnull(p_dsv);
        if cfg::diag() {
            let k = OMSET_NONULL_LOGGED.fetch_add(1, Ordering::Relaxed);
            // High cap on purpose: the in-world bind sequence is the evidence for
            // which attachment the scene draws into.
            if k < 4000 {
                log::info!("omset_rt#{k} this={this:p} num={num_views} dsv={p_dsv:p} prev={last:p}");
            }
        }
    }
    f(this, num_views, pp_rtvs, p_dsv);
    clt!("exit OMSetRenderTargets");
}

/// Inner capture-observer callback of the chained `OMSetRenderTargets` pair
/// (see `hooks::chain_capture_observer`). Runs AFTER `thunk_omset_rt` has queued
/// its snapshot/probe GPU work, landing at the shifted GPU-timeline phase that
/// read written scene depth (`[omic]` evidence). Own budget/state, marker-gated
/// inside `taa::omic_probe`; chains to native.
pub(crate) unsafe extern "system" fn thunk_omset_rt_cap(
    this: *mut c_void,
    num_views: u32,
    pp_rtvs: *const *mut c_void,
    p_dsv: *mut c_void,
) {
    let orig = ORIG_OMSET_RT_CAP.load(Ordering::Relaxed);
    if orig.is_null() {
        // Chaining always stores the previous slot value; null means the slot was
        // patched out from under us. Drop the call rather than jump nowhere.
        log::info!("omset_rt_cap: chain orig null, dropping call");
        return;
    }
    if crate::vectors::viewmodel_vectors::DRAWING.load(Ordering::Relaxed) {
        let original: OmSetRtFn = std::mem::transmute(orig);
        original(this, num_views, pp_rtvs, p_dsv);
        return;
    }
    clt!("enter OMSetRenderTargets(cap) this={:p} num={} dsv_in={:p}", this, num_views, p_dsv);
    crate::depth::depthsys::note(crate::depth::depthsys::site::OMSET_RT_CAP, this);
    crate::resolve::taa::omic_probe(this, p_dsv);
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
    crate::depth::depthsys::note(crate::depth::depthsys::site::OMSET_RT_UAV, this);
    // Stage 3 (§7): binding-driven candidate discovery — same observation role as
    // `thunk_omset_rt`; covering both OM functions keeps a valid DSV binding from
    // bypassing discovery.
    if !p_dsv.is_null() {
        crate::depth::depthsys::note_bound_dsv(this, p_dsv);
    }
    // [ddiag] Unknown-DSV census, same role as in `thunk_omset_rt`.
    if p_dsv.is_null() {
        crate::depth::depthsys::note_null_dsv();
    } else if crate::depth::depthsys::dsv_view_texture(p_dsv).is_null() {
        crate::depth::depthsys::note_unknown_dsv(p_dsv, crate::depth::depthsys::site::OMSET_RT_UAV);
    }
    // [ddiag] Bind-sequence ring for the thrash detector (all non-null binds).
    crate::depth::depthsys::note_bind_ring(p_dsv, crate::depth::depthsys::site::OMSET_RT_UAV);
    let f: OmSetRtUavFn = std::mem::transmute(ORIG_OMSET_RTUAV.load(Ordering::Relaxed));
    let last = LAST_DSV.load(Ordering::Relaxed);
    // Crashlog: incoming (newly bound) and outgoing (replaced) DSV pointers.
    clt!("enter OMSetRTUAV this={:p} numRTV={} dsv_in={:p} dsv_out={:p}", this, num_rtvs, p_dsv, last);
    // Unconditional, matching thunk_omset_rt: a null DSV must clear the tracked
    // pointer, or depth tracking reports a view that is no longer bound and the
    // resolve reprojects against a dead depth buffer.
    LAST_DSV.store(p_dsv, Ordering::Relaxed);
    crate::camera::publish_dsv(p_dsv);
    crate::depth::reshade_depth::on_bind(this, p_dsv);
    if last != p_dsv {
        crate::resolve::taa::snapshot_dsv(this, last);
    }
    if cfg::diag() && p_dsv != last && !p_dsv.is_null() {
        let k = OMSETUAV_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 4000 {
            log::info!(
                "omset_rt_uav#{k} numRTV={num_rtvs} dsv={p_dsv:p} uavStart={uav_start} numUAV={num_uavs} prev={last:p}"
            );
        }
    }
    f(this, num_rtvs, pp_rtvs, p_dsv, uav_start, num_uavs, pp_uavs, p_uav_initial_counts);
    clt!("exit OMSetRTUAV");
}

pub(crate) unsafe extern "system" fn thunk_set_viewports(
    this: *mut c_void,
    num_viewports: u32,
    p_viewports: *const f32,
) {
    crate::depth::depthsys::note(crate::depth::depthsys::site::SET_VIEWPORTS, this);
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
        // The main viewport feeds the per-depth-stencil stats.
        let vp0: [f32; 6] = unsafe { std::ptr::read(p_viewports.cast::<[f32; 6]>()) };
        crate::depth::reshade_depth::on_viewport(this, vp0[2] as u32, vp0[3] as u32);
        if cfg::diag() && seen_vp((arr, num_viewports)) {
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
    crate::depth::depthsys::note(crate::depth::depthsys::site::UPDATE_SUBRES, this);
    let f: UpdateSubresFn = std::mem::transmute(ORIG_UPDATE_SUBRES.load(Ordering::Relaxed));
    clt!("enter UpdateSubresource this={:p} dst={:p} sub={dst_sub_resource} row={src_row_pitch}",
        this, p_dst_resource);
    if !p_src_data.is_null() {
        // The source array only has to hold the box extents at row pitch. Two
        // tiers: the box/row-pitch bound when the box is present, else the
        // buffer's ByteWidth (a null box copies the whole subresource tightly
        // packed). Textures carry no ByteWidth and still skip.
        let bound = match subresource_byte_bound(p_dst_box, src_row_pitch) {
            Some(b) => Some(b),
            None if p_dst_box.is_null() => res_byte_width(p_dst_resource).map(|w| w as usize),
            None => None,
        };
        // Probe: in-world the camera stops arriving through Map/Unmap, so
        // UpdateSubresource is the remaining candidate for how it reaches the
        // GPU. Restricted to CB-sized sources bound to a shader stage.
        if camera::watch_enabled()
            && cb_seen().lock().is_ok_and(|s| s.contains(&(p_dst_resource as usize)))
        {
            // A probe that never fires proves nothing, so record that it ran.
            if cfg::diag() && PROBE_USR_SEEN.fetch_add(1, Ordering::Relaxed) < 6 {
                log::info!(
                    "probe: usr candidate res={p_dst_resource:p} bound={bound:?} row={src_row_pitch}"
                );
            }
            // Full rate for the first 4096, then 1-in-64 sampling: the old hard
            // budget died during scene init, hiding an in-world path switch.
            let n_seen = PROBE_USR.fetch_add(1, Ordering::Relaxed);
            if cfg::diag() && n_seen == 4096 {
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
    if crate::vectors::viewmodel_vectors::DRAWING.load(Ordering::Relaxed) {
        let original: PscbFn = std::mem::transmute(ORIG_PSCB.load(Ordering::Relaxed));
        original(this, start_slot, num_buffers, pp_cbs);
        return;
    }
    crate::resolve::ui_boundary::before_ps_constants(this, start_slot);
    crate::probes::roof_trace::render_event(this, "ps-cb", start_slot as usize);
    crate::depth::depthsys::note(crate::depth::depthsys::site::PS_CB, this);
    let f: PscbFn = std::mem::transmute(ORIG_PSCB.load(Ordering::Relaxed));
    clt!("enter PSSetConstantBuffers this={:p} slot={start_slot} n={num_buffers} cb={:p}",
        this,
        if pp_cbs.is_null() { std::ptr::null_mut() } else { unsafe { *pp_cbs } });
    if !pp_cbs.is_null() {
        // Track every CB bound to a PS slot: the camera decode's provenance
        // lines report whether a decoded resource was ever bound here.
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
                if cfg::diag() {
                    let slot = (start_slot + i) as usize;
                    unsafe { ml_bind(cb as usize, 2, slot as u32) };
                }
            }
        }
    }
    f(this, start_slot, num_buffers, pp_cbs);
    clt!("exit PSSetConstantBuffers");
}

// VSSetConstantBuffers (slot 7, d3d11.h ID3D11DeviceContextVtbl). View/projection
// matrices are typically bound here, not to the PS — this hook was missing in v3,
// which is why the menu-only run captured no FOV matrix.
#[allow(clippy::cast_possible_truncation)]  // cb fits usize on i686; slot is a small index
pub(crate) unsafe extern "system" fn thunk_vscb(
    this: *mut c_void,
    start_slot: u32,
    num_buffers: u32,
    pp_cbs: *const *mut c_void,
) {
    crate::depth::depthsys::note(crate::depth::depthsys::site::VS_CB, this);
    let f: PscbFn = std::mem::transmute(ORIG_VSCB.load(Ordering::Relaxed));
    clt!("enter VSSetConstantBuffers this={:p} slot={start_slot} n={num_buffers} cb={:p}",
        this,
        if pp_cbs.is_null() { std::ptr::null_mut() } else { unsafe { *pp_cbs } });
    if !pp_cbs.is_null() {
        // Track every CB bound to a VS slot: the camera decode's provenance
        // lines report whether a decoded resource was ever bound here.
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
                if cfg::diag() {
                    let slot = (start_slot + i) as usize;
                    unsafe { ml_bind(cb as usize, 1, slot as u32) };
                }
            }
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
    crate::depth::depthsys::note(crate::depth::depthsys::site::PRESENT, this);
    crate::depth::depthsys::present_tick();
    // Rate-limited heartbeat: the first frames and every 300th. Analysis places
    // events against the present count, so these lines must exist without flooding.
    if n <= 5 || n.is_multiple_of(300) {
        log::info!("taa: present #{n} sc={this:p}");
    }
    clt!("enter Present sc={:p} n={n} sync={sync_interval} flags={flags}", this);
    // Stage 3b: the frame is fully drawn here, so the resolve pass can read the
    // back buffer and write the result back before DXGI takes it.
    // Stage timing for the HUD: six clock reads, only while the HUD is open.
    let perf = hud::HUD_VISIBLE.load(Ordering::Relaxed);
    let t0 = if perf { crate::now_us() } else { 0 };
    taa::on_present(this, n);
    // Publish where the game is (main menu vs world) into the shared section for
    // external automation. Throttled: the words change only a few times per session.
    if n.is_multiple_of(30) {
        gamestate::poll();
    }
    // The HUD goes after the resolve and before the original Present, so it lands
    // on top of the resolved output.
    let t1 = if perf { crate::now_us() } else { 0 };
    unsafe { hud::render_frame(this) };
    // The game finished issuing this frame's draw calls. Apply any FXAA setting
    // change here, including changes made while the HUD is hidden.
    unsafe { crate::game::gamepatch::sync_fxaa() };
    let t2 = if perf { crate::now_us() } else { 0 };
    let hr = f(this, sync_interval, flags);
    // [ddiag] A non-zero Present HRESULT would let the game retry-spin (frozen
    // image) — the one proxy-adjacent way the freeze signature could be ours.
    if hr != 0 {
        let k = PRESENT_ERR_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!(
                "taa: [present] non-zero hr={hr:#x} frame={n} sc={this:p} sync={sync_interval} flags={flags:#x}"
            );
        }
    }
    if perf {
        let end = crate::now_us();
        STAGE_TAA_US.store(t1.saturating_sub(t0), Ordering::Relaxed);
        STAGE_HUD_US.store(t2.saturating_sub(t1), Ordering::Relaxed);
        STAGE_PRESENT_US.store(end.saturating_sub(t2), Ordering::Relaxed);
    }
    clt!("exit Present hr={hr:#x}");
    hr
}

// HRESULT ID3D11Device::CreateTexture2D (slot 5) — finds the game's
// depth-stencil texture so the TAA resolve can decide on depth reprojection.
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
    // Rewrite depth-stencil creation descriptors to typeless + shader-resource
    // bind (ReShade's `on_create_resource` D3D11 branch) so the depth-stencil can
    // be SRV'd directly; record it in the tracker with the original descriptor.
    if !p_desc.is_null() {
        let orig = *p_desc;
        if let Some(rewritten) = crate::depth::reshade_depth::rewrite_texture_desc(&orig) {
            let hr = f(this, &raw const rewritten, p_initial_data, pp_texture);
            if hr == 0 && !pp_texture.is_null() {
                let tex = *pp_texture;
                crate::depth::reshade_depth::note_texture(tex, &orig);
                // Stage 3 auxiliary discovery path: single-sample depth-stencils
                // flow through this branch (the reshade rewrite intercepts them
                // before the BIND_DEPTH_STENCIL branch below), so register here too.
                if orig.bind_flags & taa::BIND_DEPTH_STENCIL != 0 {
                    crate::depth::depthsys::register_from_create(this, tex, &orig);
                }
                // Stage 3 (§4.2): the Release hook is installed unconditionally —
                // soft-state recording; the crashlog line stays gated inside.
                unsafe { ensure_release_hook_tex(tex) };
            }
            clt!("exit CreateTexture2D hr={hr:#x} (reshade-depth)");
            return hr;
        }
    }
    let hr = f(this, p_desc, p_initial_data, pp_texture);
    if hr == 0 && !p_desc.is_null() && !pp_texture.is_null() {
        let desc = *p_desc;
        let tex = *pp_texture;
        if desc.bind_flags & taa::BIND_DEPTH_STENCIL != 0 {
            taa::note_depth_texture(this, tex, &desc);
        }
        // Crashlog: identity at creation pairs with the Release hook below to give
        // each texture a full create -> destroy lifetime.
        cl!("create tex={:p} {}x{} fmt={} usage={:#x} bind={:#x}",
            tex, desc.width, desc.height, desc.format, desc.usage, desc.bind_flags);
        // Stage 3 (§4.2): observe destruction unconditionally — soft-state recording.
        unsafe { ensure_release_hook_tex(tex) };
    }
    clt!("exit CreateTexture2D hr={hr:#x}");
    hr
}

// IDXGIFactory::CreateSwapChain — vtable slot 10 (SDK dxgi.h; IDXGIFactory2::
// CreateSwapChainForHwnd is slot 15, no clash).
//
// Forwards to the native legacy CreateSwapChain first. Native DXGI is strict
// about the desc: BufferUsage must carry real DXGI_USAGE bits
// (RENDER_TARGET_OUTPUT = 0x20, else E_INVALIDARG), and DXGI_MODE_DESC puts
// Format BEFORE ScanlineOrdering/Scaling (dxgitype.h). On failure the thunk
// converts legacy->DESC1 and calls CreateSwapChainForHwnd via QueryInterface
// (not by assuming the raw object's slot 15). FC3's desc succeeds natively.
type CreateScFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT;

// Legacy DXGI_SWAP_CHAIN_DESC (slot 10) and the DESC1/DESCFs it converts to.
#[repr(C)]
#[derive(Clone, Copy)]
// DXGI_MODE_DESC (dxgitype.h): Width, Height, RefreshRate, Format,
// ScanlineOrdering, Scaling — Format comes BEFORE ordering/scaling.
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

// IID_IDXGIFactory2 — dxgi1_2.h DEFINE_GUID.
const IID_IDXGIFACTORY2: taa::Guid = taa::Guid {
    data1: 0x50c8_3a1c,
    data2: 0xe072,
    data3: 0x4c48,
    data4: [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0],
};

// dxgi1_2.h IDXGIFactory2Vtbl: CreateSwapChainForHwnd=15. Verified against the
// header member order and by a runtime log where slot 15 succeeded.
const FAC_CREATE_SWAP_CHAIN_FOR_HWND: usize = 15;

static SC_DESC_DUMPED: AtomicBool = AtomicBool::new(false);

/// Record a freshly created swapchain and make sure its Present slot is wrapped.
unsafe fn adopt_swapchain(sc: *mut c_void) {
    SWAPCHAIN.store(sc, Ordering::Relaxed);
    let vtable = *sc.cast::<*mut c_void>();
    if !vtable.is_null() && SC_VTABLE.load(Ordering::Relaxed) != vtable {
        // Record the vtable only once the slot is verified hooked; a failed patch
        // would otherwise mark this vtable done and never retry it.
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
    *pp_swap_chain = std::ptr::null_mut();
    // The creation description is the only place the game window is guaranteed to
    // appear (IDXGISwapChain has no GetWindow); the HUD needs it to subclass.
    unsafe { hud::note_hwnd(p_desc) };
    // The device behind this swapchain is the first place this image sees the game's
    // D3D11 device, early (inside D3D11CreateDeviceAndSwapChain, before the
    // renderer caches vtable entries). Hooking here puts this image's
    // CreateTexture2D / CreateDSV / CreateSRV / GetImmediateContext thunks in the
    // call chain for everything afterwards; hooking later misses every resource
    // created before that.
    unsafe { ensure_device_hooks(p_device) };
    // One-shot raw dump: 48 bytes covers both DXGI_SWAP_CHAIN_DESC (64 B) and
    // DESC1 (48 B), letting the layout above be checked against real bytes.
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

    // Forward to the native legacy CreateSwapChain first; the DESC1 conversion is
    // only a fallback (the game's own desc succeeds natively, hr=0x0 in-game).
    let orig = ORIG_CREATE_SC.load(Ordering::Relaxed);
    if !orig.is_null() {
        let f: CreateScFn = std::mem::transmute(orig);
        let mut sc: *mut c_void = std::ptr::null_mut();
        let hr = f(this, p_device, p_desc, &raw mut sc);
        // DXGI can create a windowed chain and return DXGI_STATUS_OCCLUDED when
        // the requested fullscreen mode is unavailable.
        if hr >= 0 && !sc.is_null() {
            log::info!("thunk CreateSwapChain legacy-orig hr={hr:#x}");
            *(pp_swap_chain) = sc;
            unsafe { adopt_swapchain(sc) };
            clt!("exit CreateSwapChain hr={hr:#x} sc={:p}", sc);
            return hr;
        }
        log::info!(
            "thunk CreateSwapChain legacy-orig hr={hr:#x} sc={sc:p}; falling back to slot15"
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
    // QI the factory for IDXGIFactory2 explicitly instead of assuming slot 15 of
    // whatever object handed us the call is CreateSwapChainForHwnd; the QI proves
    // the interface, so the slot index is meaningful rather than a guess.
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
    taa::release(fac2);
    if hr >= 0 {
        if sc1.is_null() {
            log::warn!("thunk CreateSwapChain: successful fallback returned no swap chain");
            clt!("exit CreateSwapChain hr=E_FAIL");
            return 0x8000_4005_u32 as HRESULT; // E_FAIL
        }
        *pp_swap_chain = sc1;
        unsafe { adopt_swapchain(sc1) };
    }
    clt!("exit CreateSwapChain hr={hr:#x} sc={:p}", sc1);
    hr
}

// void ID3D11DeviceContext::ClearDepthStencilView — slot 53.
//
// The snapshot has to be taken before the original call: on the same immediate
// context a copy issued here is ordered ahead of the clear, preserving the scene
// depth the clear destroys. UINT8 occupies a full slot under the x86 ABI, so it
// is carried as u32 to keep the pass-through bit-identical.
pub(crate) unsafe extern "system" fn thunk_clear_dsv(
    this: *mut c_void,
    dsv: *mut c_void,
    clear_flags: u32,
    depth: f32,
    stencil: u32,
) {
    if crate::vectors::viewmodel_vectors::DRAWING.load(Ordering::Relaxed) {
        let original: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, f32, u32) =
            std::mem::transmute(ORIG_CLEAR_DSV.load(Ordering::Relaxed));
        original(this, dsv, clear_flags, depth, stencil);
        return;
    }
    crate::depth::depthsys::note(crate::depth::depthsys::site::CLEAR_DSV, this);
    taa::note_clear_dsv(this, dsv);
    clt!("enter ClearDepthStencilView this={:p} dsv={:p} flags={clear_flags} depth={depth} stencil={stencil}",
        this, dsv);
    // ReShade path: DepthCopyBeforeClears — queue the backup copy before the
    // native clear executes, so the backup holds the written depth.
    crate::depth::reshade_depth::on_clear(this, dsv, clear_flags, depth);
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
    // Fix a default/typeless DSV view format to the typed depth-stencil format
    // (ReShade's `on_create_resource_view`); an explicit concrete format from the
    // app passes through untouched.
    let mut fixed_desc = [0u32; 8]; // D3D11_DEPTH_STENCIL_VIEW_DESC is 32 bytes.
    let desc_arg: *const c_void = if !p_desc.is_null() {
        std::ptr::copy_nonoverlapping(p_desc.cast::<u32>(), fixed_desc.as_mut_ptr(), 8);
        let fmt = fixed_desc[0];
        let typed = crate::depth::reshade_depth::dsv_view_format(
            fmt,
            crate::depth::reshade_depth::resource_typeless_format(p_resource),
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
        crate::depth::reshade_depth::note_dsv(*pp_dsv, p_resource);
        // Stage 3 (§4.2): observe destruction unconditionally — soft-state recording.
        unsafe { ensure_release_hook_dsv(*pp_dsv) };
    }
    clt!("exit CreateDepthStencilView hr={:#x} dsv={:p}", hr,
        if pp_dsv.is_null() { std::ptr::null_mut() } else { *pp_dsv });
    if cfg::diag() {
        let k = DSVCREATE_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 24 {
            let dsv = if pp_dsv.is_null() { std::ptr::null_mut() } else { *pp_dsv };
            log::info!("dsvcreate#{k} res={p_resource:p} hr={hr:#x} dsv={dsv:p}");
        }
    }
    hr
}

type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// Crashlog identity for a texture being released. `GetDesc` is read-only and safe
/// while the object is alive inside its own Release call; a null vtable (the
/// freed-object shape this trace hunts for) degrades to the pointer.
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

/// Texture release: stage-3 soft state first (§4.2 — a recorded engine reference
/// decrement, never a retirement signal), then the crashlog identity line, then
/// the native Release.
pub(crate) unsafe extern "system" fn thunk_release_tex(this: *mut c_void) -> u32 {
    crate::depth::depthsys::note_candidate_release(this as usize);
    if crashlog::enabled() {
        crashlog::line(format!("release tex={:p} {}", this, tex_identity(this)));
    }
    let f: ReleaseFn = std::mem::transmute(ORIG_RELEASE_TEX.load(Ordering::Relaxed));
    f(this)
}

/// Stage 3 (§4.2): soft-state note for the engine's DSV reference decrement;
/// the crashlog line stays gated inside.
pub(crate) unsafe extern "system" fn thunk_release_dsv(this: *mut c_void) -> u32 {
    crate::depth::depthsys::note_view_release(this);
    if crashlog::enabled() {
        crashlog::line(format!("release dsv={this:p}"));
    }
    let f: ReleaseFn = std::mem::transmute(ORIG_RELEASE_DSV.load(Ordering::Relaxed));
    f(this)
}

/// [dsv2] Log every context the device hands out via `GetImmediateContext` and
/// observation-hook it. The returned context may carry a heap vtable (the first
/// one does), so the vtable is logged with it.
// SRV creation and binding: the engine sampling its own depth is when scene depth
// is provably present, and needs no draw-call hooks to observe.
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
            crate::resolve::taa::psr_snapshot(this, *pp_views.add(i as usize));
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
    crate::depth::depthsys::note(crate::depth::depthsys::site::GET_IMM_CTX, this);
    if !pp_ctx.is_null() {
        let ctx = *pp_ctx;
        // V1 census: the device→context mapping the engine itself asks for.
        log::info!("[census] get_imm_ctx dev={this:p} ctx={ctx:p}");
        if cfg::diag() {
            let k = GETIMM_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 20 {
                let vt = if ctx.is_null() { std::ptr::null_mut() } else { *ctx.cast::<*mut c_void>() };
                log::info!("getimmctx#{k} dev={this:p} ctx={ctx:p} vt={vt:p}");
            }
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
    // V2 census (E6): does the engine create deferred contexts at all?
    crate::depth::depthsys::note(crate::depth::depthsys::site::CREATE_DEFERRED, this);
    let deferred_ctx = if pp_ctx.is_null() { std::ptr::null_mut() } else { *pp_ctx };
    let n = crate::depth::depthsys::note_deferred(this);
    log::info!(
        "[census] create_deferred dev={this:p} hr={hr:#x} ctx={deferred_ctx:p} device_count={n}"
    );
    if cfg::diag() {
        let k = DEFERRED_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 20 {
            let ctx = if pp_ctx.is_null() { std::ptr::null_mut() } else { *pp_ctx };
            log::info!("deferred#{k} dev={this:p} flags={flags} hr={hr:#x} ctx={ctx:p}");
        }
    }
    if hr == 0 && !pp_ctx.is_null() {
        ensure_obs_hooks(*pp_ctx);
    }
    hr
}

// --- geometry workload per bound DSV ----------------------------------------
// "Which attachment receives the world's depth" is about draw calls, not
// bindings: a DSV can stay bound all frame with depth writes off. Slots come
// from um/d3d11.h ID3D11DeviceContext, anchored on verified numbering
// (Map=14, OMSetRenderTargets=33, ClearDepthStencilView=53).

static LAST_DSS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DSS_LOGGED: AtomicU32 = AtomicU32::new(0);
// Per-context draw counters: which context issues geometry, and whether a DSV
// was bound when it did. An empty table with binds present means the geometry
// lives on a context the hooks never saw.
static DRAW_PER_CTX: OnceLock<Mutex<std::collections::HashMap<usize, (u64, u64)>>> =
    OnceLock::new();
// Stage 3 (§2.3/§3.1): the raw-pointer DSV_TEX/SRV_TEX maps are gone; pairings
// live in the registry's owned-reference view maps (depthsys), with per-entry
// cap eviction. These forwarders keep the existing call sites unchanged.

pub(crate) fn note_dsv_tex(view: *mut c_void, tex: *mut c_void) {
    unsafe { crate::depth::depthsys::note_dsv_view(view, tex) };
}

pub(crate) fn note_srv_tex(srv: *mut c_void, tex: *mut c_void) {
    unsafe { crate::depth::depthsys::note_srv_view(srv, tex) };
}
pub(crate) fn srv_texture(srv: *mut c_void) -> *mut c_void {
    crate::depth::depthsys::srv_view_texture(srv)
}

pub(crate) fn dsv_texture(view: *mut c_void) -> *mut c_void {
    crate::depth::depthsys::dsv_view_texture(view)
}

// Per-context OMSetRenderTargets event counts: which contexts issue output-merger
// state changes in-world. Paired with draw_stats() this answers "is the
// scene-rendering context hooked and active at all".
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
// IASetIndexBuffer state. A phantom leading pointer in the signature once
// misaligned stdcall cleanup and crashed the first real caller (ImGui DX11).
type DrawIndexedFn = unsafe extern "system" fn(*mut c_void, u32, u32, i32);
type DrawFn = unsafe extern "system" fn(*mut c_void, u32, u32);
type DrawIndexedInstancedFn =
    unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32);
type DrawInstancedFn = unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32);
type OmSetDssFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);

// Draw-hook visibility counters: an empty workload table is ambiguous between
// "the hook never fires" and "draws run with no DSV bound", so count both.
static DRAWS_SEEN: AtomicU64 = AtomicU64::new(0);
static DRAWS_WITH_DSV: AtomicU64 = AtomicU64::new(0);
static DRAW_CTXS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();

unsafe fn note_draw(this: *mut c_void, dsv: *mut c_void, n: u64) {
    crate::resolve::ui_boundary::before_draw(this, n);
    crate::probes::roof_trace::render_event(this, "draw", n as usize);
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
    crate::depth::reshade_depth::on_draw(this, u64::from(index_count), 1, false);
    f(this, index_count, start, base);
    clt!("exit DrawIndexed");
}

pub(crate) unsafe extern "system" fn thunk_draw(this: *mut c_void, count: u32, start: u32) {
    let f: DrawFn = std::mem::transmute(ORIG_DRAW.load(Ordering::Relaxed));
    clt!("enter Draw this={:p} count={count} start={start}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), u64::from(count));
    crate::depth::reshade_depth::on_draw(this, u64::from(count), 1, false);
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
    crate::depth::reshade_depth::on_draw(this, u64::from(count_per_instance), u64::from(instance_count), false);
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
    crate::depth::reshade_depth::on_draw(this, u64::from(count_per_instance), u64::from(instance_count), false);
    f(this, count_per_instance, instance_count, start_vertex, start_instance);
    clt!("exit DrawInstanced");
}

// Indirect draws: the CPU never sees a vertex count, so they are counted as one
// draw each with zero vertices. For a GPU-driven renderer these are the only
// geometry entry points; the direct-draw hooks would see nothing.
pub(crate) unsafe extern "system" fn thunk_draw_auto(this: *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void) =
        std::mem::transmute(ORIG_DRAW_AUTO.load(Ordering::Relaxed));
    clt!("enter DrawAuto this={:p}", this);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    crate::depth::reshade_depth::on_draw(this, 0, 1, false);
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
    crate::depth::reshade_depth::on_draw(this, 0, 0, true);
    f(this, p_index_buffer, p_args);
    clt!("exit DrawIndexedInstancedIndirect");
}

pub(crate) unsafe extern "system" fn thunk_draw_i_ind(this: *mut c_void, p_args: *mut c_void, offset: u32) {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) =
        std::mem::transmute(ORIG_DRAW_I_IND.load(Ordering::Relaxed));
    clt!("enter DrawInstancedIndirect this={:p} args={:p} offset={offset}", this, p_args);
    note_draw(this, LAST_DSV.load(Ordering::Relaxed), 0);
    crate::depth::reshade_depth::on_draw(this, 0, 0, true);
    f(this, p_args, offset);
    clt!("exit DrawInstancedIndirect");
}

// ExecuteCommandList census: the draw hooks see ~zero geometry on hooked
// contexts while OM state changes churn, so the scene may render by replaying
// command lists recorded elsewhere. Slot 58 = declaration index 51 + 7 base
// methods, cross-checked against verified anchors (Map=14, OMSetRT=33,
// ClearDSV=53).
static ECL_SEEN: AtomicU64 = AtomicU64::new(0);
static ECL_LOGGED: AtomicU32 = AtomicU32::new(0);

pub(crate) unsafe extern "system" fn thunk_execute_command_list(
    this: *mut c_void,
    p_command_list: *mut c_void,
) {
    let n = ECL_SEEN.fetch_add(1, Ordering::Relaxed);
    if cfg::diag() {
        let k = ECL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 5 {
            log::info!("ecl#{n} ctx={this:p} list={p_command_list:p}");
        }
    }
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void) =
        std::mem::transmute(ORIG_EXECUTE_COMMAND_LIST.load(Ordering::Relaxed));
    clt!("enter ExecuteCommandList this={:p} list={:p}", this, p_command_list);
    // ReShade path: a recorded command list executed on a context inherits its state.
    crate::depth::reshade_depth::on_execute_command_list(this, p_command_list);
    crate::probes::roof_trace::render_event(this, "command-list", p_command_list as usize);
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
    if cfg::diag() && dss != prev {
        let k = DSS_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 40 {
            log::info!("omset_dss#{k} dss={dss:p} prev={prev:p} stencil_ref={stencil_ref}");
        }
    }
    f(this, dss, stencil_ref);
    clt!("exit OMSetDepthStencilState");
}

