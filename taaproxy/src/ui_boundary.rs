//! Identification and tracing of game draws on the swap-chain target.
use super::*;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

static SHADERS: OnceLock<Mutex<HashMap<usize, u64>>> = OnceLock::new();
static TRACE_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
static TRACE_STATE: AtomicU32 = AtomicU32::new(0);
static TRACE_INDEX: AtomicU32 = AtomicU32::new(0);
static TARGET: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CONTEXT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DEVICE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CREATE_PS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COPY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TRACE_CAPTURES: Mutex<Vec<TraceImage>> = Mutex::new(Vec::new());
static SWAPCHAIN: Mutex<SyncPtr> = Mutex::new(SyncPtr(std::ptr::null_mut()));
static NEXT_PRESENT: AtomicU32 = AtomicU32::new(0);
static CLAIMED_PRESENT: AtomicU32 = AtomicU32::new(0);
static RESOLVED_PRESENT: AtomicU32 = AtomicU32::new(0);
static FALLBACK_PRESENT: AtomicU32 = AtomicU32::new(0);
static SKIP_PRIMARY_AFTER: AtomicU32 = AtomicU32::new(u32::MAX);
static SKIPPED_PRIMARY_PRESENT: AtomicU32 = AtomicU32::new(0);
static JITTER_SAFE: AtomicBool = AtomicBool::new(false);
static SCENE_COMPOSITE_PRESENT: AtomicU32 = AtomicU32::new(0);
// Structural HUD transition: the first bind that puts a DSV on the back
// buffer this present. Observed even when no claim fires, so the constants
// fallback keeps a route when the world composite stops binding depth-free
// mid-session (the §7 both-boundary miss). The fallback route only arms
// once CLAIMED_PRESENT != 0: a claim requires IN_GAME, so this stays 0
// through the menu/load transition (the world composite already runs in the
// menu background, so "composite ever seen" is not a mid-session signal)
// and a claim on the first in-game present would resolve a transition frame
// and trip the no-safe warning on the next present.
static HUD_BIND_PRESENT: AtomicU32 = AtomicU32::new(0);
// One-shot surface for a composite bind whose shader identity is not one of
// the two verified signatures (CURRENT-ISSUES §7).
static UNKNOWN_COMPOSITE_LOGGED: AtomicBool = AtomicBool::new(false);
static PRE_UI_LOGS: AtomicU32 = AtomicU32::new(0);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
const MAX_DRAWS: u32 = 34;
// Verified world-composite signatures (Gameplay DoF variant and no-DoF
// variant). Diagnostic only: the boundary claims on the structural
// depth-free slot-0 back-buffer bind itself, not on shader identity.
const SCENE_COMPOSITE_DOF_PS: u64 = 0x825beecf8a4eef75;
const SCENE_COMPOSITE_NO_DOF_PS: u64 = 0x6a620a60024d1b32;
// First HUD constants bind in the captured pass, before the minimap draw.
const HUD_ENTRY_PS: u64 = 0x52f17635245d27ba;

/// Structural world-composite detection: any slot-0 constant-buffer bind
/// whose output merger targets the back buffer depth-free is the world
/// composite pass, whatever the pixel shader identity (CURRENT-ISSUES §7 —
/// the boundary must not depend on a shader signature).
fn composite_bind(slot: u32, depth_bound: bool, target_is_back: bool) -> bool {
    slot == 0 && !depth_bound && target_is_back
}

/// Constants-fallback detection: the first HUD-entry shader bind on slot 0
/// or 1 (the verified layouts bind it on either), targeting the back buffer
/// with a DSV. Slot layout no longer depends on which composite variant ran.
fn hud_fallback_bind(
    slot: u32,
    shader: u64,
    depth_bound: bool,
    target_is_back: bool,
) -> bool {
    slot <= 1 && shader == HUD_ENTRY_PS && depth_bound && target_is_back
}

pub(super) fn skip_primary_once(after_pairs: u32) {
    SKIP_PRIMARY_AFTER.store(after_pairs, Ordering::Relaxed);
}

pub(crate) fn jitter_safe() -> bool {
    !motion_grid::active() || crate::cfg::showdepth() != 0.0
        || JITTER_SAFE.load(Ordering::Relaxed)
}

struct Pending {
    comparison: static_capture::Comparison,
    raw: SyncPtr,
    scene: SyncPtr,
    params: TaaParams,
    present: u32,
    index: u32,
    history_index: usize,
    use_depth: bool,
    published: Option<crate::depthsys::PublishedDepth>,
    probe: Option<Result<depth_probe::Frame, String>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        unsafe {
            release(self.raw.0);
            release(self.scene.0);
        }
    }
}

struct TraceImage {
    stage: SyncPtr,
    desc: Tex2DDesc,
    name: String,
    info: String,
}

impl Drop for TraceImage {
    fn drop(&mut self) {
        unsafe { release(self.stage.0) };
    }
}

fn trace_dir() -> Option<&'static Path> {
    TRACE_DIR
        .get_or_init(|| std::env::var_os("FC3_TAA_UI_TRACE").map(PathBuf::from))
        .as_deref()
}

pub(crate) unsafe fn install(dev: *mut c_void) {
    if dev.is_null() || (trace_dir().is_none() && !motion_grid::requested()) {
        return;
    }
    crate::hooks::hook_slot(
        "game pixel shader identity",
        dev,
        DEV_CREATE_PS,
        create_ps as *mut c_void,
        &ORIG_CREATE_PS,
    );
}

pub(crate) unsafe fn install_context(ctx: *mut c_void) {
    if trace_dir().is_some() {
        crate::hooks::hook_slot(
            "trace final copy",
            ctx,
            CTX_COPY_RESOURCE,
            copy_resource as *mut c_void,
            &ORIG_COPY,
        );
    }
}

unsafe extern "system" fn copy_resource(ctx: *mut c_void, dst: *mut c_void, src: *mut c_void) {
    let f: CopyResourceFn = std::mem::transmute(ORIG_COPY.load(Ordering::Relaxed));
    if tracing(ctx) && dst == TARGET.load(Ordering::Relaxed) && !src.is_null() {
        record(ctx, src, &format!("copy-to-backbuffer dst={dst:p}"), true);
    }
    f(ctx, dst, src);
}

unsafe extern "system" fn create_ps(
    dev: *mut c_void,
    code: *const u8,
    len: usize,
    linkage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let f: CreateShaderFn = std::mem::transmute(ORIG_CREATE_PS.load(Ordering::Relaxed));
    let hr = f(dev, code, len, linkage.cast(), out);
    if hr >= 0 && !out.is_null() && !(*out).is_null() && !code.is_null() {
        let code = std::slice::from_raw_parts(code, len);
        super::roof_trace::record_pixel_shader(*out as usize, code);
        let hash = code.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        SHADERS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(*out as usize, hash);
    }
    hr
}

pub(super) unsafe fn pixel_shader(ctx: *mut c_void) -> u64 {
    let get: GetShaderFn = std::mem::transmute(*vt(ctx).add(CTX_PS_GET_SHADER));
    let mut shader = std::ptr::null_mut();
    get(
        ctx,
        &raw mut shader,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    let shader = OwnedRef(shader);
    SHADERS
        .get()
        .and_then(|map| map.lock().ok()?.get(&(shader.0 as usize)).copied())
        .unwrap_or(0)
}

pub(super) fn pending_present(ctx: *mut c_void) -> Option<u32> {
    let present = NEXT_PRESENT.load(Ordering::Relaxed);
    (present != 0 && CONTEXT.load(Ordering::Relaxed) == ctx
        && RESOLVED_PRESENT.load(Ordering::Relaxed) != present).then_some(present)
}

unsafe fn target(ctx: *mut c_void) -> Option<(OwnedRef, bool)> {
    type GetTargets =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void);
    let get: GetTargets = std::mem::transmute(*vt(ctx).add(CTX_OM_GET_RT));
    let mut rtv = std::ptr::null_mut();
    let mut dsv = std::ptr::null_mut();
    get(ctx, 1, &raw mut rtv, &raw mut dsv);
    let rtv = OwnedRef(rtv);
    let dsv = OwnedRef(dsv);
    if rtv.0.is_null() {
        return None;
    }
    let tex = rtv_texture(rtv.0);
    if tex.0.is_null() {
        return None;
    }
    Some((tex, !dsv.0.is_null()))
}

unsafe fn rtv_texture(rtv: *mut c_void) -> OwnedRef {
    type GetResource = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
    let get_resource: GetResource = std::mem::transmute(*vt(rtv).add(DSV_GET_RESOURCE));
    let mut tex = std::ptr::null_mut();
    get_resource(rtv, &raw mut tex);
    OwnedRef(tex)
}

unsafe fn describe(tex: *mut c_void) -> Tex2DDesc {
    let get: TexGetDescFn = std::mem::transmute(*vt(tex).add(TEX_GET_DESC));
    let mut desc = Tex2DDesc::default();
    get(tex, &raw mut desc);
    desc
}

fn trace_color_size(desc: &Tex2DDesc) -> bool {
    matches!((desc.width, desc.height), (1280, 720) | (2560, 1440)) && desc.sample_count == 1
}

unsafe fn save(
    dir: &Path,
    dev: *mut c_void,
    ctx: *mut c_void,
    tex: *mut c_void,
    stem: &str,
) -> Result<(), String> {
    let desc = describe(tex);
    if !trace_color_size(&desc) || desc.format != 87 {
        return Err(format!(
            "expected 720p or 1440p single-sampled BGRA8, got {}x{} fmt={} samples={}",
            desc.width, desc.height, desc.format, desc.sample_count
        ));
    }
    let bytes = static_capture::readback(dev, ctx, tex, &desc)?;
    std::fs::write(dir.join(format!("{stem}.bgra")), bytes).map_err(|e| e.to_string())
}

pub(crate) unsafe fn before_draw(ctx: *mut c_void, vertices: u64) {
    if !tracing(ctx) {
        return;
    }
    let Some((target, depth)) = target(ctx) else {
        return;
    };
    if target.0 != TARGET.load(Ordering::Relaxed) {
        return;
    }
    record(
        ctx,
        target.0,
        &format!("draw vertices={vertices} depth={depth}"),
        false,
    );
}

fn tracing(ctx: *mut c_void) -> bool {
    TRACE_STATE.load(Ordering::Relaxed) == 1 && CONTEXT.load(Ordering::Relaxed) == ctx
}

pub(crate) unsafe fn before_om(
    ctx: *mut c_void,
    incoming: *mut c_void,
    incoming_depth: *mut c_void,
) {
    if tracing(ctx) {
        if let Some((target, depth)) = target(ctx) {
            record(
                ctx,
                target.0,
                &format!(
                    "om incoming-rtv={incoming:p} incoming-dsv={incoming_depth:p} depth={depth}"
                ),
                false,
            );
        }
        return;
    }
    if incoming.is_null()
        || incoming_depth.is_null()
        || CONTEXT.load(Ordering::Relaxed) != ctx
        || !motion_grid::active()
        || crate::cfg::showdepth() != 0.0
    {
        return;
    }
    let present = NEXT_PRESENT.load(Ordering::Relaxed);
    // Structural HUD transition observation (CURRENT-ISSUES §7): any bind
    // that puts a DSV on the back buffer starts the HUD pass. Recorded even
    // when no claim fires here, so the constants fallback keeps a route when
    // the world composite never binds depth-free (skipped composite pass).
    if present != 0 && rtv_texture(incoming).0 == TARGET.load(Ordering::Relaxed) {
        HUD_BIND_PRESENT.store(present, Ordering::Relaxed);
    }
    let previous = CLAIMED_PRESENT.load(Ordering::Relaxed);
    if present == 0
        || previous == present
        || SKIPPED_PRIMARY_PRESENT.load(Ordering::Relaxed) == present
        // Structural composite gate: the depth-free slot-0 back-buffer bind
        // (any shader identity) proves the world composite completed.
        || SCENE_COMPOSITE_PRESENT.load(Ordering::Relaxed) != present
    {
        return;
    }
    let back = TARGET.load(Ordering::Relaxed);
    if rtv_texture(incoming).0 != back {
        return;
    }
    // Captured bind 08 is the transition from the completed world composite
    // to the HUD. Both output mergers target the same back buffer. The HUD
    // bind adds a DSV to the depth-free fullscreen scene composite.
    let Some((target, old_depth)) = target(ctx) else {
        return;
    };
    if old_depth || target.0 != back
        || crate::gamestate::poll() != Some(crate::gamestate::STATE_IN_GAME) {
        return;
    }
    let skip_after = SKIP_PRIMARY_AFTER.load(Ordering::Relaxed);
    if skip_after != u32::MAX && static_capture::completed_pairs() >= skip_after {
        SKIP_PRIMARY_AFTER.store(u32::MAX, Ordering::Relaxed);
        SKIPPED_PRIMARY_PRESENT.store(present, Ordering::Relaxed);
        log::info!("[pre-ui] forced primary miss present={present}");
        return;
    }
    resolve_before_hud(previous, present, false);
}

unsafe fn resolve_before_hud(previous: u32, present: u32, fallback: bool) {
    if CLAIMED_PRESENT.compare_exchange(previous, present, Ordering::Relaxed,
                                        Ordering::Relaxed).is_err() {
        return;
    }
    let swapchain = OwnedRef(addref(SWAPCHAIN.lock().unwrap().0));
    if !swapchain.0.is_null() {
        let n = PRE_UI_LOGS.fetch_add(1, Ordering::Relaxed);
        if !fallback && (n < 5 || n.is_multiple_of(300)) {
            log::info!("[pre-ui] HUD depth bind on the completed scene present={present}");
        }
        let before = resolve_count();
        resolve(swapchain.0, present, true);
        if resolve_count() != before {
            if fallback {
                FALLBACK_PRESENT.store(present, Ordering::Relaxed);
                log::info!(
                    "[pre-ui] first HUD constants fallback present={present} composite_bind={}",
                    SCENE_COMPOSITE_PRESENT.load(Ordering::Relaxed) == present
                );
            }
            RESOLVED_PRESENT.store(present, Ordering::Relaxed);
        } else {
            CLAIMED_PRESENT.store(previous, Ordering::Relaxed);
        }
    }
}

pub(crate) unsafe fn before_ps_constants(ctx: *mut c_void, slot: u32) {
    if tracing(ctx) {
        if let Some((target, depth)) = target(ctx) {
            if target.0 == TARGET.load(Ordering::Relaxed) {
                record(
                    ctx,
                    target.0,
                    &format!("pscb slot={slot} depth={depth}"),
                    false,
                );
            }
        }
        return;
    }
    if slot > 1 || CONTEXT.load(Ordering::Relaxed) != ctx || !motion_grid::active()
        || crate::cfg::showdepth() != 0.0 {
        return;
    }
    let present = NEXT_PRESENT.load(Ordering::Relaxed);
    if present == 0 {
        return;
    }
    let Some((target, depth)) = target(ctx) else {
        return;
    };
    let on_back = target.0 == TARGET.load(Ordering::Relaxed);
    // The structural composite check runs before the fallback branch: a
    // depth-free slot-0 back-buffer bind claims the composite even when an
    // early HUD-transition observation (HUD_BIND_PRESENT) would otherwise
    // make the fallback branch return first. The 2026-12-25 live trace
    // (evidence/fc3_pre_ui_boundary_fix/trace) shows the frame opening with
    // a back-buffer DSV bind through OMSetRenderTargets while the depth-free
    // composite rebind goes through OMSetRenderTargetsAndUnorderedAccessViews
    // (invisible to before_om), so the old order never set the flag and both
    // routes died together (CURRENT-ISSUES §7).
    if composite_bind(slot, depth, on_back) {
        let ps = pixel_shader(ctx);
        if ps != SCENE_COMPOSITE_DOF_PS
            && ps != SCENE_COMPOSITE_NO_DOF_PS
            && !UNKNOWN_COMPOSITE_LOGGED.swap(true, Ordering::Relaxed)
        {
            log::info!(
                "[pre-ui] world composite present={present} ps={ps:016x} unrecognized; \
                 structural boundary armed"
            );
        }
        SCENE_COMPOSITE_PRESENT.store(present, Ordering::Relaxed);
    }
    if SCENE_COMPOSITE_PRESENT.load(Ordering::Relaxed) == present
        || (HUD_BIND_PRESENT.load(Ordering::Relaxed) == present
            && CLAIMED_PRESENT.load(Ordering::Relaxed) != 0)
    {
        let previous = CLAIMED_PRESENT.load(Ordering::Relaxed);
        if previous != present
            && hud_fallback_bind(slot, pixel_shader(ctx), depth, on_back)
            && crate::gamestate::poll() == Some(crate::gamestate::STATE_IN_GAME)
        {
            resolve_before_hud(previous, present, true);
        }
    }
}

unsafe fn record(ctx: *mut c_void, tex: *mut c_void, event: &str, force: bool) {
    let texture = OwnedRef(qi(tex, &IID_ID3D11_TEXTURE2D));
    if texture.0.is_null() {
        return;
    }
    let tex = texture.0;
    let desc = describe(tex);
    if !trace_color_size(&desc)
        || !matches!(desc.format, 28 | 29 | 87 | 88 | 91 | 93)
    {
        return;
    }
    let index = TRACE_INDEX.fetch_add(1, Ordering::Relaxed);
    if index >= MAX_DRAWS && !force {
        return;
    }
    let shader = pixel_shader(ctx);
    let name = format!("draw-{index:02}");
    let info = format!(
        "draw={index} ps={shader:016x} tex={tex:p} format={} {} back={:p}\n",
        desc.format,
        event,
        TARGET.load(Ordering::Relaxed)
    );
    let dev = DEVICE.load(Ordering::Relaxed);
    let create: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let stage_desc = Tex2DDesc {
        usage: USAGE_STAGING,
        bind_flags: 0,
        cpu_access_flags: CPU_ACCESS_READ,
        misc_flags: 0,
        ..desc
    };
    let mut stage = std::ptr::null_mut();
    let hr = create(
        dev,
        &raw const stage_desc,
        std::ptr::null_mut(),
        &raw mut stage,
    );
    if hr < 0 || stage.is_null() {
        return;
    }
    let copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    copy(ctx, stage, tex);
    TRACE_CAPTURES.lock().unwrap().push(TraceImage {
        stage: SyncPtr(stage),
        desc,
        info,
        name,
    });
}

pub(super) unsafe fn at_present(swapchain: *mut c_void, present: u32) -> bool {
    trace_present(swapchain);
    if !motion_grid::active() || crate::cfg::showdepth() != 0.0 {
        NEXT_PRESENT.store(0, Ordering::Relaxed);
        JITTER_SAFE.store(false, Ordering::Relaxed);
        return false;
    }
    let (dev, ctx) = device_and_context(swapchain);
    let get: GetBufferFn = std::mem::transmute(*vt(swapchain).add(SC_GET_BUFFER));
    let mut tex = std::ptr::null_mut();
    let hr = get(swapchain, 0, &IID_ID3D11_TEXTURE2D, &raw mut tex);
    let tex = OwnedRef(tex);
    let pending = PENDING.lock().unwrap().take();
    if hr < 0 || tex.0.is_null() || dev.is_null() || ctx.is_null() {
        NEXT_PRESENT.store(0, Ordering::Relaxed);
        JITTER_SAFE.store(false, Ordering::Relaxed);
        return true;
    }
    let desc = describe(tex.0);
    let resolved = RESOLVED_PRESENT.load(Ordering::Relaxed) == present;
    let was_safe = JITTER_SAFE.swap(resolved, Ordering::Relaxed);
    if !resolved && was_safe {
        log::warn!("[pre-ui] no safe HUD boundary present={present}; suspending jitter");
        FRAME_N.store(0, Ordering::Relaxed);
        HIST_VALID.store(false, Ordering::Relaxed);
    }
    if let Some(mut frame) = pending.filter(|frame| frame.present == present) {
        frame.comparison.save(
            dev,
            ctx,
            frame.raw.0,
            tex.0,
            &desc,
            frame.index,
            frame.history_index,
            frame.use_depth,
            frame.published,
            &frame.params,
            frame.probe.take(),
            Some((frame.scene.0, FALLBACK_PRESENT.load(Ordering::Relaxed) == present)),
        );
    }
    let mut slot = SWAPCHAIN.lock().unwrap();
    if slot.0 != swapchain {
        release(slot.0);
        slot.0 = addref(swapchain);
    }
    TARGET.store(tex.0, Ordering::Relaxed);
    CONTEXT.store(ctx, Ordering::Relaxed);
    crate::camera::set_size_shared(desc.width, desc.height);
    NEXT_PRESENT.store(present.wrapping_add(1), Ordering::Relaxed);
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn queue_comparison(
    comparison: static_capture::Comparison,
    raw: *mut c_void,
    scene: *mut c_void,
    params: TaaParams,
    present: u32,
    index: u32,
    history_index: usize,
    use_depth: bool,
    published: Option<crate::depthsys::PublishedDepth>,
    probe: Option<Result<depth_probe::Frame, String>>,
) {
    *PENDING.lock().unwrap() = Some(Pending {
        comparison,
        raw: SyncPtr(addref(raw)),
        scene: SyncPtr(addref(scene)),
        params,
        present,
        index,
        history_index,
        use_depth,
        published,
        probe,
    });
}

unsafe fn trace_present(swapchain: *mut c_void) {
    let Some(dir) = trace_dir() else { return };
    let state = TRACE_STATE.load(Ordering::Relaxed);
    if state >= 2 || !dir.join("start").is_file() {
        return;
    }
    let (dev, ctx) = device_and_context(swapchain);
    let get: GetBufferFn = std::mem::transmute(*vt(swapchain).add(SC_GET_BUFFER));
    let mut tex = std::ptr::null_mut();
    let hr = get(swapchain, 0, &IID_ID3D11_TEXTURE2D, &raw mut tex);
    let tex = OwnedRef(tex);
    if hr < 0 || tex.0.is_null() || dev.is_null() || ctx.is_null() {
        return;
    }
    if state == 0 {
        TRACE_INDEX.store(0, Ordering::Relaxed);
        DEVICE.store(dev, Ordering::Relaxed);
        CONTEXT.store(ctx, Ordering::Relaxed);
        TARGET.store(tex.0, Ordering::Relaxed);
        TRACE_STATE.store(1, Ordering::Relaxed);
    } else {
        TRACE_STATE.store(2, Ordering::Relaxed);
        let captures = std::mem::take(&mut *TRACE_CAPTURES.lock().unwrap());
        for item in captures {
            if let Ok(bytes) = static_capture::read_staging(ctx, item.stage.0, &item.desc) {
                let _ = std::fs::write(dir.join(format!("{}.bgra", item.name)), bytes);
                let _ = std::fs::write(dir.join(format!("{}.txt", item.name)), &item.info);
            }
        }
        let result = save(dir, dev, ctx, tex.0, "final");
        if std::fs::remove_file(dir.join("start")).is_ok() {
            TRACE_STATE.store(0, Ordering::Relaxed);
        }
        match result {
            Ok(()) => {
                let _ = std::fs::write(
                    dir.join("done"),
                    format!(
                        "{} back-buffer draws\n",
                        TRACE_INDEX.load(Ordering::Relaxed)
                    ),
                );
            }
            Err(err) => {
                let _ = std::fs::write(dir.join("error"), err);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Structural composite detection is identity-free (CURRENT-ISSUES §7):
    // the 12-19 trace binds (trace-live/off draw-02 = no-DoF variant,
    // trace-live/on draw-02 = DoF variant) and a hypothetical third
    // signature all claim the same way.
    #[test]
    fn composite_bind_is_structural() {
        assert!(composite_bind(0, false, true));
        assert!(!composite_bind(1, false, true)); // slot 0 only
        assert!(!composite_bind(0, true, true)); // depth bound is not the composite
        assert!(!composite_bind(0, false, false)); // off the back buffer
    }

    // The verified composite signatures stay diagnostic; neither gates a claim.
    #[test]
    fn composite_signatures_do_not_gate() {
        for ps in [SCENE_COMPOSITE_DOF_PS, SCENE_COMPOSITE_NO_DOF_PS, 0xdeadbeefcafebabe] {
            let _ = ps; // identity never enters composite_bind
            assert!(composite_bind(0, false, true));
        }
    }

    // Constants fallback from the 12-19 traces: DoF-off binds the HUD entry
    // on slot 0 (draw-04), DoF-on on slot 1 (draw-04); both target the back
    // buffer with a DSV. The slot no longer depends on which composite
    // variant ran, so an unrecognized composite variant cannot strand it.
    #[test]
    fn hud_fallback_accepts_both_verified_entry_slots() {
        assert!(hud_fallback_bind(0, HUD_ENTRY_PS, true, true));
        assert!(hud_fallback_bind(1, HUD_ENTRY_PS, true, true));
        assert!(!hud_fallback_bind(2, HUD_ENTRY_PS, true, true));
        assert!(!hud_fallback_bind(0, 0x9f2e25ce646c91c3, true, true)); // not the HUD entry
        assert!(!hud_fallback_bind(0, HUD_ENTRY_PS, false, true)); // no DSV on the target
        assert!(!hud_fallback_bind(0, HUD_ENTRY_PS, true, false)); // off the back buffer
    }
}
