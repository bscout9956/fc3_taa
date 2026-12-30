//! Opt-in geometry motion for wind-animated foliage draws.
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::d3d::{CreateShaderFn, GetOmBlendFn, GetOmDsFn, GetShaderFn, GetVbFn, GetViewportsFn, OmBlendFn, OmDsFn, PsSrvSetFn, SetShaderFn, Viewport, VsCbFn};
use crate::depth::depthsys::PublishedDepth;
use crate::probes::foliage_replay::{Draw, DrawArgs, Replay};
use crate::probes::roof_trace::{describe_texture, resource};
use crate::resolve::taa::*;

/// Wind-animated foliage shader registry: engine DXBC bytecode hashes of the
/// vertex shaders whose wind deformation this replay can reproduce. The native
/// bytecode captured at CreateShader time is replayed verbatim with the game's
/// own constant buffers, so the wind/projection profile lives in each shader.
/// Family 0: the engine's `Grass` variant, which bends packed vertex wind
/// weights by `_WindSimParamsX/Y` from vertex cb2 and projects through cb1.
const WIND_FAMILIES: &[u64] = &[
    0xf9ec6c69d3d2362d, // family 0: the `Grass` variant traced for the palm (S4/M3).
    0xa3a8cc928de5298e, // family 1: beach grass-patch candidate (23-65 instances in the 2026-12-28 census); live test pending.
];
const TREE_LEAF: u64 = 0x14045b49774336b0;
fn wind_family(hash: u64) -> bool {
    static TREE_MODE: OnceLock<u8> = OnceLock::new();
    match *TREE_MODE.get_or_init(|| match std::env::var("FC3_TAA_TREE_VECTORS").as_deref() {
        Ok("only") => 2,
        Ok("1") => 1,
        _ => 0,
    }) {
        2 => hash == TREE_LEAF,
        1 => hash == TREE_LEAF || WIND_FAMILIES.contains(&hash),
        _ => WIND_FAMILIES.contains(&hash),
    }
}
fn matches_draw(args: DrawArgs) -> bool {
    // Any indexed instanced triangle list bound to a registered wind shader can
    // contribute; batch sizes vary per mesh and LOD, so only the structural
    // constraints remain. The stream replay redraws the exact same args, and
    // Replay::create caps the vertex count (large batches fall back to native).
    args.count > 0 && args.count % 3 == 0
        && args.start == 0 && args.base == 0 && args.first == 0
}
const VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/foliage_vectors_vs_depth.cso"));
const PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/foliage_vectors_ps_depth.cso"));
static SHADERS: Mutex<Option<HashMap<usize, Vec<u8>>>> = Mutex::new(None);
static STATE: Mutex<Option<State>> = Mutex::new(None);
static DRAWS: AtomicU32 = AtomicU32::new(0);
static DUPLICATES: AtomicU32 = AtomicU32::new(0);
static REPLAYED: AtomicU32 = AtomicU32::new(0);
static MATCHED_ARGS: AtomicU32 = AtomicU32::new(0);
static MESH_CHANGES: AtomicU32 = AtomicU32::new(0);
static BUDGET_SKIPS: AtomicU32 = AtomicU32::new(0);
const MAX_REPLAYS: usize = 96;
const MAX_DRAWS_PER_PRESENT: u32 = 32;
const MAX_VERTICES_PER_PRESENT: u32 = 262_144;
const REPLAY_RETENTION: u32 = 120;

pub(crate) fn log_capture_status(present: u32, fresh_depth: bool, params: Option<&TaaParams>) {
    if !present.is_multiple_of(120) { return; }
    let args = MATCHED_ARGS.swap(0, Ordering::Relaxed);
    let draws = DRAWS.swap(0, Ordering::Relaxed);
    let duplicates = DUPLICATES.swap(0, Ordering::Relaxed);
    let replayed = REPLAYED.swap(0, Ordering::Relaxed);
    let changes = MESH_CHANGES.swap(0, Ordering::Relaxed);
    let budget_skips = BUDGET_SKIPS.swap(0, Ordering::Relaxed);
    let state = STATE.lock().unwrap();
    let (current, previous, prior_pose, prior_depth, bound) = state.as_ref().map_or((None, None, false, None, false), |s| {
        (s.targets[(present & 1) as usize].present, s.targets[(present.wrapping_sub(1) & 1) as usize].present,
         s.valid_prior_pose, s.previous_depth.present, s.history_bound)
    });
    log::info!("[foliage vectors] present={present} batches={args:#x} draws={draws} duplicates={duplicates} replayed={replayed} mesh_changes={changes} budget_skips={budget_skips} depth={fresh_depth} weight={:?} current={current:?} previous={previous:?} prior_pose={prior_pose} prior_depth={prior_depth:?} bound={bound}",
        params.map(|p| p.resolve[0]));
}

pub(crate) fn history_bound() -> bool {
    STATE.lock().unwrap().as_ref().is_some_and(|s| s.history_bound)
}

pub(crate) fn invalidate_history(ctx: *mut c_void) {
    if let Some(s) = STATE.lock().unwrap().as_mut().filter(|s| s.context.0 == ctx) {
        s.history_bound = false;
        s.previous_depth.present = None;
    }
}

pub(crate) fn available() -> bool {
    // Always available: wind-foliage shader bytecode is only capturable at
    // CreateShader time, so recording (and the draw hook) is armed unconditionally
    // to let the HUD toggle replay at any point in a session. The runtime gate is
    // cfg::foliage_vectors() via enabled(); FC3_TAA_FOLIAGE_VECTORS (legacy alias
    // FC3_TAA_PALM_VECTORS) only seeds that flag at startup.
    true
}

pub(crate) fn enabled() -> bool {
    available() && crate::cfg::foliage_vectors() && crate::cfg::taa_enabled()
        && !crate::cfg::cyclic() && crate::cfg::showdepth() == 0.0
        && crate::cfg::jitter_pattern() == crate::cfg::JPAT_HALTON && crate::camera::jitter_enabled()
        && !crate::camera::taa_paused()
}

pub(crate) fn record_shader(shader: usize, code: &[u8]) {
    if !available() { return; }
    let hash = code.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3));
    let mut cache = SHADERS.lock().unwrap();
    let shaders = cache.get_or_insert_with(HashMap::new);
    shaders.remove(&shader);
    if wind_family(hash) { shaders.insert(shader, code.to_vec()); }
}

struct Target {
    _texture: OwnedRef,
    rtv: OwnedRef,
    srv: OwnedRef,
    present: Option<u32>,
}

struct DepthHistory {
    texture: OwnedRef,
    srv: OwnedRef,
    present: Option<u32>,
}

struct State {
    context: SyncPtr,
    device: OwnedRef,
    /// The backbuffer size the mask and depth targets were created at; a
    /// resolution switch rebuilds the whole state.
    size: (u32, u32),
    vs: OwnedRef,
    ps: OwnedRef,
    layout: OwnedRef,
    depth_equal: OwnedRef,
    targets: [Target; 2],
    previous_depth: DepthHistory,
    replays: HashMap<Mesh, MeshReplay>,
    seen: Option<u32>,
    frame_dsv: OwnedRef,
    frame_draws: u32,
    frame_vertices: u32,
    valid_prior_pose: bool,
    logged: bool,
    history_bound: bool,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Mesh {
    shader: usize,
    args: DrawArgs,
    geometry_buffer: usize,
    geometry_stride: u32,
    geometry_offset: u32,
    index: usize,
    index_format: u32,
    index_offset: u32,
}

struct MeshReplay {
    _shader: OwnedRef,
    _geometry: OwnedRef,
    _index: OwnedRef,
    replay: Replay,
    last_draw: Option<u32>,
    last_duplicate: Option<u32>,
}

// Only the matching immediate context uses these GPU objects under STATE.
unsafe impl Send for State {}

#[repr(C)]
struct InputElement {
    name: *const u8, index: u32, format: u32, slot: u32, offset: u32, class: u32, rate: u32,
}

#[repr(C)]
struct DepthState {
    enable: u32, write_mask: u32, compare: u32, stencil: u32,
    read_mask: u8, stencil_write: u8, padding: [u8; 2], front: [u32; 4], back: [u32; 4],
}

unsafe fn create_texture(dev: *mut c_void, format: u32, bind_flags: u32, size: (u32, u32)) -> Option<OwnedRef> {
    let create: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let desc = Tex2DDesc {width: size.0, height: size.1, mip_levels: 1, array_size: 1,
        format, sample_count: 1, bind_flags, ..Default::default()};
    let mut texture = null_mut();
    (create(dev, &raw const desc, null_mut(), &raw mut texture) >= 0 && !texture.is_null()).then(|| OwnedRef(texture))
}

unsafe fn make_view(dev: *mut c_void, texture: &OwnedRef, format: u32) -> Option<OwnedRef> {
    let create: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let desc = SrvDesc { format, view_dimension: SRV_DIM_TEXTURE2D, mip_levels: 1, ..Default::default() };
    let mut srv = null_mut();
    (create(dev, texture.0, &raw const desc, &raw mut srv) >= 0 && !srv.is_null()).then(|| OwnedRef(srv))
}

unsafe fn make_target(dev: *mut c_void, size: (u32, u32)) -> Option<Target> {
    let format = crate::probes::depth_probe::FORMAT; // RGBA32F preserves UV and device depth.
    let texture = create_texture(dev, format, BIND_RENDER_TARGET | BIND_SHADER_RESOURCE, size)?;
    let srv = make_view(dev, &texture, format)?;
    let create: CreateRtvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_RTV));
    let mut rtv = null_mut();
    if create(dev, texture.0, null(), &raw mut rtv) < 0 || rtv.is_null() { return None; }
    Some(Target { _texture: texture, rtv: OwnedRef(rtv), srv, present: None })
}

unsafe fn shader(dev: *mut c_void, slot: usize, code: &[u8]) -> Option<OwnedRef> {
    let create: CreateShaderFn = std::mem::transmute(*vt(dev).add(slot));
    let mut shader = null_mut();
    (create(dev, code.as_ptr(), code.len(), null(), &raw mut shader) >= 0 && !shader.is_null()).then(|| OwnedRef(shader))
}

impl State {
    unsafe fn new(ctx: *mut c_void, device: OwnedRef, size: (u32, u32)) -> Option<Self> {
        let dev = device.0;
        let vs = shader(dev, DEV_CREATE_VS, VS)?;
        let ps = shader(dev, DEV_CREATE_PS, PS)?;
        type CreateLayout = unsafe extern "system" fn(*mut c_void, *const InputElement, u32, *const u8, usize, *mut *mut c_void) -> i32;
        let create_layout: CreateLayout = std::mem::transmute(*vt(dev).add(11));
        let elements = [0, 1].map(|slot| InputElement {name: c"TEXCOORD".as_ptr().cast(), index: slot,
            format: 2, slot, offset: 0, class: 0, rate: 0 });
        let mut layout = null_mut();
        if create_layout(dev, elements.as_ptr(), 2, VS.as_ptr(), VS.len(), &raw mut layout) < 0 || layout.is_null() { return None; }
        let layout = OwnedRef(layout);
        type CreateDepth = unsafe extern "system" fn(*mut c_void, *const DepthState, *mut *mut c_void) -> i32;
        let create_depth: CreateDepth = std::mem::transmute(*vt(dev).add(21));
        let equal = DepthState { enable: 1, write_mask: 0, compare: 3, stencil: 0, read_mask: 255,
            stencil_write: 255, padding: [0; 2], front: [1, 1, 1, 8], back: [1, 1, 1, 8] };
        let mut depth_equal = null_mut();
        if create_depth(dev, &raw const equal, &raw mut depth_equal) < 0 || depth_equal.is_null() { return None; }
        let depth_equal = OwnedRef(depth_equal);
        let texture = create_texture(dev, FMT_R24G8_TYPELESS, BIND_SHADER_RESOURCE, size)?;
        let srv = make_view(dev, &texture, FMT_R24_UNORM_X8_TYPELESS)?;
        Some(Self { context: SyncPtr(ctx), device, size, vs, ps, layout, depth_equal,
            targets: [make_target(dev, size)?, make_target(dev, size)?], previous_depth: DepthHistory {texture, srv, present: None},
            replays: HashMap::new(), seen: None, frame_dsv: OwnedRef(null_mut()), frame_draws: 0, frame_vertices: 0,
            valid_prior_pose: false, logged: false, history_bound: false })
    }
}

unsafe fn stage_shader(ctx: *mut c_void, slot: usize) -> OwnedRef {
    let get: GetShaderFn = std::mem::transmute(*vt(ctx).add(slot));
    let mut shader = null_mut();
    get(ctx, &raw mut shader, null_mut(), null_mut());
    OwnedRef(shader)
}

pub(crate) type DrawVertices = unsafe extern "system" fn(*mut c_void, u32, u32);

/// Returns true only after performing the original draw. The native trampoline
/// avoids reentering the diagnostic and main render hooks during GPU replay.
pub(crate) unsafe fn draw(ctx: *mut c_void, native: Draw, args: DrawArgs, raster: DrawVertices) -> bool {
    let trace = args.count == 840 && crate::probes::roof_trace::sampling();
    let report = |gate: &str| {
        if trace {
            log::info!("[leaf gate] ctx={ctx:p} instances={} gate={gate}", args.instances);
        }
    };
    if !enabled() { return false; }
    let Some(present) = crate::resolve::ui_boundary::pending_present(ctx) else { report("present"); return false; };
    let vs = stage_shader(ctx, CTX_VS_GET_SHADER);
    if !SHADERS.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(&(vs.0 as usize))) { report("shader"); return false; }
    MATCHED_ARGS.fetch_or(1 << args.instances.min(31), Ordering::Relaxed);
    if !matches_draw(args) { report("arguments"); return false; }
    let v = vt(ctx);
    let get_viewport: GetViewportsFn = std::mem::transmute(*v.add(CTX_RS_GET_VIEWPORTS));
    let (mut count, mut viewport) = (1, Viewport::default());
    get_viewport(ctx, &raw mut count, &raw mut viewport);
    let size = (viewport.width as u32, viewport.height as u32);
    if count != 1 || viewport.x != 0.0 || viewport.y != 0.0 || size.0 == 0 || size.1 == 0
        || viewport.min_depth != 0.0 || viewport.max_depth != 1.0 { report("viewport"); return false; }
    type GetRt = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void);
    let get_rt: GetRt = std::mem::transmute(*v.add(CTX_OM_GET_RT));
    let (mut rtvs, mut dsv) = ([null_mut(); 8], null_mut());
    get_rt(ctx, 8, rtvs.as_mut_ptr(), &raw mut dsv);
    let (_rt_refs, _ds_ref) = (rtvs.map(OwnedRef), OwnedRef(dsv));
    if dsv.is_null() || !rtvs[..4].iter().zip([90, 90, 90, 60]).all(|(&rt, fmt)| {
        describe_texture(resource(rt).0).is_some_and(|d| (d.width, d.height, d.format, d.sample_count) == (size.0, size.1, fmt, 1))
    }) { report("targets"); return false; }
    DRAWS.fetch_add(1, Ordering::Relaxed);

    let mut slot = STATE.lock().unwrap();
    if slot.as_ref().is_none_or(|s| s.context.0 != ctx || s.size != size) {
        let get_device: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) = std::mem::transmute(*v.add(3));
        let mut dev = null_mut();
        get_device(ctx, &raw mut dev);
        if dev.is_null() { return false; }
        *slot = State::new(ctx, OwnedRef(dev), size);
    }
    let Some(s) = slot.as_mut() else { return false; };
    if s.seen != Some(present) {
        s.seen = Some(present);
        s.frame_dsv = OwnedRef(addref(dsv));
        s.frame_draws = 0;
        s.frame_vertices = 0;
        s.valid_prior_pose = false;
        s.replays.retain(|_, entry| entry.last_draw.is_some_and(|last| present.wrapping_sub(last) <= REPLAY_RETENTION));
    }
    if s.frame_dsv.0 != dsv { report("depth target"); return false; }
    let Some(vertices) = args.count.checked_mul(args.instances) else { return false; };
    let get_vb: GetVbFn = std::mem::transmute(*v.add(CTX_IA_GET_VB));
    let (mut buffers, mut strides, mut offsets) = ([null_mut(); 4], [0; 4], [0; 4]);
    get_vb(ctx, 0, 4, buffers.as_mut_ptr(), strides.as_mut_ptr(), offsets.as_mut_ptr());
    let _vb_refs = buffers.map(OwnedRef);
    let get_ib: unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut u32, *mut u32) = std::mem::transmute(*v.add(80));
    let (mut index, mut index_format, mut index_offset) = (null_mut(), 0, 0);
    get_ib(ctx, &raw mut index, &raw mut index_format, &raw mut index_offset);
    let _ib_ref = OwnedRef(index);
    // FC3 streams the instance inputs through transient buffers. Previous wind
    // and camera are evaluated on the current static world instances, then
    // previous coverage and depth verify that each reprojected pixel existed.
    let mesh = Mesh { shader: vs.0 as usize, args, geometry_buffer: buffers[0] as usize, geometry_stride: strides[0], geometry_offset: offsets[0],
        index: index as usize, index_format, index_offset };
    if let Some(entry) = s.replays.get_mut(&mesh).filter(|entry| entry.last_draw == Some(present)) {
        // A repeated geometry range may be a different batch using the same
        // mesh. Leave it native and suppress ambiguous history next present.
        entry.last_duplicate = Some(present);
        DUPLICATES.fetch_add(1, Ordering::Relaxed);
        report("duplicate");
        return false;
    }
    if s.frame_draws >= MAX_DRAWS_PER_PRESENT || vertices > MAX_VERTICES_PER_PRESENT - s.frame_vertices {
        BUDGET_SKIPS.fetch_add(1, Ordering::Relaxed);
        report("frame budget");
        return false;
    }
    let get_cb: VsCbFn = std::mem::transmute(*v.add(CTX_VS_GET_CB));
    let mut constants = [null_mut(); 2];
    get_cb(ctx, 1, 2, constants.as_mut_ptr());
    let _constant_refs = constants.map(OwnedRef);
    if !s.replays.contains_key(&mesh) {
        if s.replays.len() == MAX_REPLAYS {
            BUDGET_SKIPS.fetch_add(1, Ordering::Relaxed);
            report("cache budget");
            return false;
        }
        let cache = SHADERS.lock().unwrap();
        let Some(code) = cache.as_ref().and_then(|m| m.get(&(vs.0 as usize))) else { return false; };
        let tree = code.iter().fold(0xcbf29ce484222325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        }) == TREE_LEAF;
        let Some(mut replay) = Replay::create(s.device.0, code, args, &constants, false) else { report("create replay"); return false; };
        if tree {
            replay.reuse_previous_output();
        }
        s.replays.insert(mesh.clone(), MeshReplay {
            _shader: OwnedRef(addref(vs.0)), _geometry: OwnedRef(addref(buffers[0])), _index: OwnedRef(addref(index)),
            replay, last_draw: None, last_duplicate: None,
        });
        MESH_CHANGES.fetch_add(1, Ordering::Relaxed);
    }
    let entry = s.replays.get_mut(&mesh).unwrap();
    let Some((mut clips, consecutive)) = entry.replay.draw(ctx, native, args, &constants, present, 0) else { report("replay"); return false; };
    entry.last_draw = Some(present);
    let prior_pose = consecutive && entry.last_duplicate != Some(present.wrapping_sub(1));
    if !prior_pose {
        // The raster shader sees zero for the unbound previous clip and emits
        // coverage with an invalid UV until this mesh has consecutive history.
        clips[1] = null_mut();
    }
    s.frame_draws += 1;
    s.frame_vertices += vertices;
    native(ctx, args.count, args.instances, args.start, args.base, args.first);
    let get_il: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) = std::mem::transmute(*v.add(CTX_IA_GET_IL));
    let mut il = null_mut();
    get_il(ctx, &raw mut il);
    let il = OwnedRef(il);
    if il.0.is_null() { return true; }
    let ps = stage_shader(ctx, CTX_PS_GET_SHADER);
    let get_depth: GetOmDsFn = std::mem::transmute(*v.add(CTX_OM_GET_DS));
    let get_blend: GetOmBlendFn = std::mem::transmute(*v.add(CTX_OM_GET_BLEND));
    let (mut depth, mut blend, mut stencil, mut mask, mut factor) = (null_mut(), null_mut(), 0, 0, [0.0; 4]);
    get_depth(ctx, &raw mut depth, &raw mut stencil);
    get_blend(ctx, &raw mut blend, factor.as_mut_ptr(), &raw mut mask);
    let (_depth_ref, _blend_ref) = (OwnedRef(depth), OwnedRef(blend));
    let set_rt: OmRtFn = std::mem::transmute(*v.add(CTX_OM_RT));
    let set_depth: OmDsFn = std::mem::transmute(*v.add(CTX_OM_DS));
    let set_blend: OmBlendFn = std::mem::transmute(*v.add(CTX_OM_BLEND));
    let set_vs: SetShaderFn = std::mem::transmute(*v.add(CTX_VS_SHADER));
    let set_ps: SetShaderFn = std::mem::transmute(*v.add(CTX_PS_SHADER));
    let set_il: unsafe extern "system" fn(*mut c_void, *mut c_void) = std::mem::transmute(*v.add(CTX_IA_SET_IL));
    let set_vb: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) = std::mem::transmute(*v.add(CTX_IA_SET_VB));
    let clear: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32) = std::mem::transmute(*v.add(50));

    let was_drawing = super::viewmodel_vectors::DRAWING.swap(true, Ordering::Relaxed);
    let target = &mut s.targets[(present & 1) as usize];
    if target.present != Some(present) {
        clear(ctx, target.rtv.0, [-1.0; 4].as_ptr());
    }
    // Equal depth with writes disabled isolates pixels the native draw covered,
    // including the alpha-tested gaps, without modifying the game's depth.
    set_rt(ctx, 1, &target.rtv.0, dsv);
    set_depth(ctx, s.depth_equal.0, 0);
    set_blend(ctx, null_mut(), factor.as_ptr(), u32::MAX);
    set_vs(ctx, s.vs.0, null(), 0);
    set_ps(ctx, s.ps.0, null(), 0);
    set_il(ctx, s.layout.0);
    set_vb(ctx, 0, 2, clips.as_ptr(), [16, 16].as_ptr(), [0, 0].as_ptr());
    raster(ctx, args.count * args.instances, 0);
    set_vb(ctx, 0, 2, buffers.as_ptr(), strides.as_ptr(), offsets.as_ptr());
    set_il(ctx, il.0);
    set_vs(ctx, vs.0, null(), 0);
    set_ps(ctx, ps.0, null(), 0);
    set_blend(ctx, blend, factor.as_ptr(), mask);
    set_depth(ctx, depth, stencil);
    set_rt(ctx, 8, rtvs.as_ptr(), dsv);
    super::viewmodel_vectors::DRAWING.store(was_drawing, Ordering::Relaxed);
    target.present = Some(present);
    REPLAYED.fetch_add(1, Ordering::Relaxed);
    s.valid_prior_pose |= prior_pose;
    report(if prior_pose { "submitted with history" } else { "submitted without history" });
    true
}

pub(crate) unsafe fn depth_source(published: Option<PublishedDepth>, expected: (u32, u32)) -> Option<OwnedRef> {
    let depth = published?;
    if (depth.width, depth.height) != expected || depth.frame != resolves_now() { return None; }
    let texture = resource(depth.srv.0);
    describe_texture(texture.0).filter(|d| (d.width, d.height, d.format, d.sample_count, d.mip_levels, d.array_size)
        == (expected.0, expected.1, FMT_R24G8_TYPELESS, 1, 1, 1))?;
    Some(texture)
}

pub(crate) unsafe fn bind(ctx: *mut c_void, present: u32) -> bool {
    let mut slot = STATE.lock().unwrap();
    let Some(s) = slot.as_mut().filter(|s| s.context.0 == ctx) else { return false; };
    s.history_bound = false;
    if s.previous_depth.present != Some(present.wrapping_sub(1)) { return false; }
    let current = &s.targets[(present & 1) as usize];
    let old_present = present.wrapping_sub(1);
    let previous = &s.targets[(old_present & 1) as usize];
    let now = current.present == Some(present);
    let before = previous.present == Some(old_present);
    if !now && !before { return false; }
    let views = [if now { current.srv.0 } else { null_mut() },
        if before { previous.srv.0 } else { null_mut() }, s.previous_depth.srv.0];
    let bind: PsSrvSetFn = std::mem::transmute(*vt(ctx).add(CTX_PS_SRV));
    bind(ctx, 14, 3, views.as_ptr());
    s.history_bound = now && before && s.valid_prior_pose;
    if !s.logged && s.history_bound {
        s.logged = true;
        log::info!("[foliage vectors] Halton history bound from consecutive foliage draws at present={present} draws={}", s.frame_draws);
    }
    // Keep the current pose for rejection if a previous map is valid but the
    // current draw lost its previous clip. The resolve checks previous ownership.
    true
}

pub(crate) unsafe fn save_depth(ctx: *mut c_void, present: u32, depth: &OwnedRef) {
    let mut slot = STATE.lock().unwrap();
    let Some(s) = slot.as_mut().filter(|s| s.context.0 == ctx) else { return; };
    if s.targets[(present & 1) as usize].present != Some(present) {
        s.previous_depth.present = None;
        return;
    }
    let copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    copy(ctx, s.previous_depth.texture.0, depth.0);
    s.previous_depth.present = Some(present);
}
