//! Geometry replay for traced viewmodels and opt-in world objects.

use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use crate::HRESULT;
use crate::d3d::{BufferDesc, Viewport, CreateBufferFn, CreateShaderFn, GetOmBlendFn, GetOmDsFn, GetShaderFn, GetTopologyFn, GetVbFn, GetViewportsFn, OmBlendFn, OmDsFn, PsCbFn, PsSrvSetFn, SetShaderFn, VsCbFn};
use crate::vectors::object_vector_rules::PoseLayout;
use std::collections::{HashMap, HashSet};

const WIDTH: u32 = 2560;
const HEIGHT: u32 = 1440;
const GUN_VS: u64 = 0xa38f7cd233bce12b;
const ARM_VS: u64 = 0xe8d9d3694e695620;
const RIFLE_VS: u64 = 0xc386478f2f9495eb;
const ARM_INDEX_COUNT: u32 = 9549;
const MAX_OBJECTS: usize = 32;
// RGBA32F packs previous depth in the fractional bits of the positive ID.
const MAX_MESH_ID: u32 = 4095;
// Same rigid shader is shared with scene objects. Restrict this prototype to
// the scoped rifle's observed material draw counts as well as the viewmodel CB.
const RIFLE_INDEX_COUNTS: &[u32] = &[
    207, 630, 666, 732, 840, 978, 1080, 1311, 2346, 2376, 3300, 3714, 4212, 6000, 8025,
];
const VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/viewmodel_vectors_vs_depth.cso"));
const RIGID_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/viewmodel_vectors_vs_nodepth.cso"));
const PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/viewmodel_vectors_ps_depth.cso"));
const DESC: Tex2DDesc = Tex2DDesc {
    width: WIDTH, height: HEIGHT, mip_levels: 1, array_size: 1, format: crate::probes::depth_probe::FORMAT,
    sample_count: 1, sample_quality: 0, usage: 0, bind_flags: BIND_RENDER_TARGET,
    cpu_access_flags: 0, misc_flags: 0,
};
static ENABLED: OnceLock<bool> = OnceLock::new();
static MATCHED_SHADERS: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
static STATE: Mutex<Option<ReplayState>> = Mutex::new(None);
pub(crate) static DRAWING: AtomicBool = AtomicBool::new(false);

type IndexedDraw = unsafe extern "system" fn(*mut c_void, u32, u32, i32);

pub(crate) fn enabled() -> bool {
    crate::vectors::object_vector_rules::selected().is_some() || crate::vectors::object_vector_rules::automatic_npc()
        || *ENABLED.get_or_init(|| std::env::var("FC3_TAA_VIEWMODEL_PROBE").as_deref() == Ok("1"))
}

pub(crate) fn record_shader(shader: usize, bytecode: &[u8]) {
    // Recording is unconditional: shader hashes are only capturable at CreateShader
    // time, and the object-vector modes (auto-NPC, fan, external rules, viewmodel
    // probe) arm at runtime. Record the union of every candidate set; the draw path
    // filters by the mode actually armed, so extra entries are never replayed.
    let hash = bytecode.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    let mut shaders = MATCHED_SHADERS.lock().unwrap();
    shaders.retain(|(ptr, _)| *ptr != shader);
    let eligible = crate::vectors::object_vector_rules::selected()
        .is_some_and(|rules| rules.iter().any(|rule| rule.shader == hash))
        || crate::vectors::object_vector_rules::npc_vertex_shader(hash)
        || matches!(hash, GUN_VS | ARM_VS | RIFLE_VS);
    if eligible {
        shaders.push((shader, hash));
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct MeshKey {
    vs: u64,
    vertices: usize,
    indices: usize,
    stride: u32,
    vertex_offset: u32,
    index_offset: u32,
    index_format: u32,
    count: u32,
    start: u32,
    base: i32,
    world_rule: Option<usize>,
    instance: usize,
    material: u64,
    object: usize,
}

struct Pose {
    buffers: [OwnedRef; 3],
    frame: u32,
}

struct Mesh {
    _vertices: OwnedRef,
    _indices: OwnedRef,
    _instance: OwnedRef,
    _object: OwnedRef,
    id: u32,
    pose: Pose,
}

struct Target {
    texture: OwnedRef,
    rtv: OwnedRef,
    srv: OwnedRef,
    present: Option<u32>,
}

struct ReplayState {
    ctx: SyncPtr,
    dev: SyncPtr,
    targets: Vec<Target>,
    _depth: OwnedRef,
    dsv: OwnedRef,
    vs: OwnedRef,
    rigid_vs: OwnedRef,
    ps: OwnedRef,
    info_cb: OwnedRef,
    viewmodel_cb: OwnedRef,
    viewmodel_frame: u32,
    viewmodel_target: OwnedRef,
    frame: u32,
    draw_count: u32,
    matched_count: u32,
    world_candidates: u32,
    world_frame: WorldFrame,
    next_mesh_id: u32,
    meshes: HashMap<MeshKey, Mesh>,
}

#[derive(Default)]
struct WorldFrame {
    keys: HashSet<MeshKey>,
    singleton_rules: u64,
    ambiguous: bool,
}

impl WorldFrame {
    fn admit(&mut self, key: MeshKey, rule: usize, singleton: bool) -> bool {
        let bit = 1u64 << rule;
        self.ambiguous |= self.keys.len() == MAX_OBJECTS || (singleton && self.singleton_rules & bit != 0)
            || !self.keys.insert(key);
        if singleton { self.singleton_rules |= bit; }
        !self.ambiguous
    }

    fn admit_automatic(&mut self, key: MeshKey) -> bool {
        // Distinct draws over budget have written nothing. A duplicate of an
        // admitted draw can contaminate the target and must still withhold it.
        if self.keys.contains(&key) {
            self.ambiguous = true;
            return false;
        }
        self.keys.len() < MAX_OBJECTS && self.keys.insert(key)
    }

    fn reset(&mut self) {
        self.keys.clear();
        self.singleton_rules = 0;
        self.ambiguous = false;
    }
}

// All references are owned, and commands and destruction run on the immediate
// context thread. The mutex guards the handoff between draw and Present callbacks.
unsafe impl Send for ReplayState {}

pub(crate) unsafe fn make_texture(dev: *mut c_void, desc: &Tex2DDesc) -> Option<OwnedRef> {
    let entry = *vt(dev).add(DEV_CREATE_TEXTURE2D);
    let original = if entry == crate::intercept::thunks::thunk_create_texture2d as *mut c_void {
        crate::intercept::hooks::ORIG_CREATE_TEX2D.load(Ordering::Relaxed)
    } else {
        entry
    };
    let func: CreateTexture2DFn = std::mem::transmute(original);
    let mut out = std::ptr::null_mut();
    let hr = func(dev, desc, std::ptr::null(), &raw mut out);
    (hr >= 0 && !out.is_null()).then(|| OwnedRef(out))
}

pub(crate) unsafe fn make_view(dev: *mut c_void, slot: usize, texture: *mut c_void) -> Option<OwnedRef> {
    type CreateView = unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT;
    let entry = *vt(dev).add(slot);
    let original = if entry == crate::intercept::thunks::thunk_create_dsv as *mut c_void {
        crate::intercept::hooks::ORIG_CREATE_DSV.load(Ordering::Relaxed)
    } else {
        entry
    };
    let func: CreateView = std::mem::transmute(original);
    let mut out = std::ptr::null_mut();
    let hr = func(dev, texture, std::ptr::null(), &raw mut out);
    (hr >= 0 && !out.is_null()).then(|| OwnedRef(out))
}

pub(crate) unsafe fn make_shader(dev: *mut c_void, slot: usize, code: &[u8]) -> Option<OwnedRef> {
    let func: CreateShaderFn = std::mem::transmute(*vt(dev).add(slot));
    let mut out = std::ptr::null_mut();
    let hr = func(dev, code.as_ptr(), code.len(), std::ptr::null(), &raw mut out);
    (hr >= 0 && !out.is_null()).then(|| OwnedRef(out))
}

unsafe fn make_cb(dev: *mut c_void, byte_width: u32) -> Option<OwnedRef> {
    let func: CreateBufferFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_BUFFER));
    let desc = BufferDesc { byte_width, bind_flags: 4, ..BufferDesc::default() };
    let mut out = std::ptr::null_mut();
    let hr = func(dev, &desc, std::ptr::null(), &raw mut out);
    (hr >= 0 && !out.is_null()).then(|| OwnedRef(out))
}

unsafe fn make_state(dev: *mut c_void, ctx: *mut c_void) -> Option<ReplayState> {
    let live = crate::vectors::object_vector_rules::live();
    let count = if live { 4 } else { 1 };
    let mut targets = Vec::with_capacity(count);
    let desc = Tex2DDesc { bind_flags: DESC.bind_flags | BIND_SHADER_RESOURCE, ..DESC };
    for _ in 0..count {
        let texture = make_texture(dev, &desc)?;
        let rtv = make_view(dev, DEV_CREATE_RTV, texture.0)?;
        let srv = make_view(dev, DEV_CREATE_SRV, texture.0)?;
        targets.push(Target { texture, rtv, srv, present: None });
    }
    let depth_desc = Tex2DDesc { format: 40, bind_flags: BIND_DEPTH_STENCIL, ..DESC };
    let depth = make_texture(dev, &depth_desc)?;
    let dsv = make_view(dev, 10, depth.0)?;
    Some(ReplayState {
        ctx: SyncPtr(ctx), dev: SyncPtr(dev), targets, _depth: depth, dsv,
        vs: make_shader(dev, DEV_CREATE_VS, VS)?,
        rigid_vs: make_shader(dev, DEV_CREATE_VS, RIGID_VS)?,
        ps: make_shader(dev, DEV_CREATE_PS, PS)?,
        info_cb: make_cb(dev, 16)?,
        viewmodel_cb: OwnedRef(std::ptr::null_mut()),
        viewmodel_frame: 0,
        viewmodel_target: OwnedRef(std::ptr::null_mut()),
        frame: 1, draw_count: 0, matched_count: 0, world_candidates: 0, world_frame: WorldFrame::default(),
        next_mesh_id: 1, meshes: HashMap::new(),
    })
}

pub(crate) unsafe fn advance(swapchain: *mut c_void, present: u32) {
    if !enabled() {
        return;
    }
    let (dev, ctx) = device_and_context(swapchain);
    if ctx.is_null() || dev.is_null() {
        return;
    }
    crate::probes::roof_trace::install_indexed_draw(ctx);
    let mut slot = STATE.lock().unwrap();
    if slot.as_ref().is_none_or(|state| state.ctx.0 != ctx) {
        *slot = make_state(dev, ctx);
        if slot.is_none() {
            log::warn!("[viewmodel] could not create replay resources");
        }
    }
    if let Some(state) = slot.as_mut() {
        state.frame = present.wrapping_add(1);
        state.draw_count = 0;
        state.matched_count = 0;
        state.world_candidates = 0;
        state.world_frame.reset();
        // Absent parts cannot contribute history on reappearance. Release their
        // geometry and pose references so visiting another weapon cannot fill the cache.
        state.meshes.retain(|_, mesh| state.frame.wrapping_sub(mesh.pose.frame) == 1);
    }
}

unsafe fn buffer_desc(buffer: *mut c_void) -> BufferDesc {
    let mut desc = BufferDesc::default();
    let get: unsafe extern "system" fn(*mut c_void, *mut BufferDesc) =
        std::mem::transmute(*vt(buffer).add(10));
    get(buffer, &raw mut desc);
    desc
}

unsafe fn copy_pose(state: &ReplayState, constants: &[OwnedRef; 4], rigid: bool) -> Option<Pose> {
    let copy: CopyResourceFn = std::mem::transmute(*vt(state.ctx.0).add(CTX_COPY_RESOURCE));
    let mut buffers = Vec::with_capacity(3);
    for (index, minimum) in [(0, 80), (1, 848), (3, 2304)] {
        if rigid && index == 3 {
            buffers.push(OwnedRef(std::ptr::null_mut()));
            continue;
        }
        let source = constants[index].0;
        let desc = buffer_desc(source);
        if desc.byte_width < minimum {
            return None;
        }
        let target = make_cb(state.dev.0, desc.byte_width)?;
        copy(state.ctx.0, target.0, source);
        buffers.push(target);
    }
    Some(Pose { buffers: buffers.try_into().ok()?, frame: state.frame })
}

unsafe fn get_shader(ctx: *mut c_void, slot: usize) -> OwnedRef {
    let getter: GetShaderFn = std::mem::transmute(*vt(ctx).add(slot));
    let mut value = std::ptr::null_mut();
    getter(ctx, &raw mut value, std::ptr::null_mut(), std::ptr::null_mut());
    OwnedRef(value)
}

unsafe fn is_gbuffer(rtv: *mut c_void, format: u32) -> bool {
    let resource = crate::probes::roof_trace::resource(rtv);
    crate::probes::roof_trace::describe_texture(resource.0).is_some_and(|desc| {
        (desc.width, desc.height, desc.format, desc.sample_count) == (WIDTH, HEIGHT, format, 1)
    })
}

/// Invoked at the real DrawIndexed entry. The caller issues the game draw separately.
pub(crate) unsafe fn draw(ctx: *mut c_void, draw: IndexedDraw, count: u32, start: u32, base: i32) {
    let rules = crate::vectors::object_vector_rules::selected();
    let automatic = crate::vectors::object_vector_rules::automatic_npc();
    if !enabled() || rules.map_or(count < if automatic { 3 } else { 24 }, |rules| !rules.iter().any(|rule| {
        (rule.count, rule.start, rule.base) == (count, start, base)
    })) {
        return;
    }
    let mut guard = STATE.lock().unwrap();
    let Some(state) = guard.as_mut().filter(|s| s.ctx.0 == ctx) else { return };
    if state.world_frame.ambiguous || (crate::vectors::object_vector_rules::live() && crate::resolve::ui_boundary::pending_present(ctx) != Some(state.frame)) {
        return;
    }
    let target_index = state.frame as usize % state.targets.len();
    let vtable = vt(ctx);
    let vs = get_shader(ctx, CTX_VS_GET_SHADER);
    let hash = MATCHED_SHADERS.lock().unwrap().iter()
        .find_map(|&(ptr, hash)| (ptr == vs.0 as usize).then_some(hash));
    let Some(hash) = hash else { return };
    let world = match rules {
        Some(rules) => {
            let Some(rule) = rules.iter().enumerate().find(|(_, rule)| rule.matches(hash, count, start, base)) else { return };
            Some(rule)
        }
        None => {
            if !automatic && hash == RIFLE_VS && !RIFLE_INDEX_COUNTS.contains(&count) { return; }
            None
        }
    };
    let world_draw = automatic || world.is_some();
    let rigid = world.map_or(hash == RIFLE_VS, |(_, rule)| rule.layout == PoseLayout::Rigid);
    let get_rt: GetOmRtFn = std::mem::transmute(*vtable.add(CTX_OM_GET_RT));
    let mut rts = [std::ptr::null_mut(); 8];
    let mut dsv = std::ptr::null_mut();
    get_rt(ctx, rts.len() as u32, rts.as_mut_ptr(), &raw mut dsv);
    let rts_owned = rts.map(OwnedRef);
    let dsv = OwnedRef(dsv);
    // World rules target the full-resolution BGRA typeless G-buffer draw.
    let (color_slot, format) = if world_draw { (0, 90) } else { (3, 60) };
    if dsv.0.is_null() || !is_gbuffer(rts_owned[color_slot].0, format) {
        return;
    }
    let material = if automatic {
        let ps = crate::resolve::ui_boundary::pixel_shader(ctx);
        if !crate::vectors::object_vector_rules::npc_material(hash, ps) {
            return;
        }
        let get_topology: GetTopologyFn = std::mem::transmute(*vtable.add(CTX_IA_GET_TOPOLOGY));
        let mut topology = 0;
        get_topology(ctx, &raw mut topology);
        if topology != 4 || !is_gbuffer(rts[1], 90) || !is_gbuffer(rts[2], 90) || !is_gbuffer(rts[3], 60) {
            return;
        }
        ps
    } else { 0 };
    let get_viewports: GetViewportsFn = std::mem::transmute(*vtable.add(CTX_RS_GET_VIEWPORTS));
    let mut viewport_count = 1;
    let mut viewport = Viewport::default();
    get_viewports(ctx, &raw mut viewport_count, &raw mut viewport);
    if viewport_count != 1 || viewport.x != 0.0 || viewport.y != 0.0
        || viewport.width != WIDTH as f32 || viewport.height != HEIGHT as f32
        || viewport.min_depth != 0.0 || viewport.max_depth != 1.0 {
        return;
    }
    let get_cb: VsCbFn = std::mem::transmute(*vtable.add(CTX_VS_GET_CB));
    let mut buffers = [std::ptr::null_mut(); 4];
    get_cb(ctx, 0, 4, buffers.as_mut_ptr());
    let buffers = buffers.map(OwnedRef);
    if buffers[..if rigid { 3 } else { 4 }].iter().any(|buffer| buffer.0.is_null()) {
        return;
    }
    if automatic && buffers.iter().zip([352, 896, 16, 2304]).any(|(buffer, size)| {
        buffer_desc(buffer.0).byte_width != size
    }) {
        return;
    }
    if !world_draw && hash == ARM_VS && count == ARM_INDEX_COUNT {
        let mut camera = std::ptr::null_mut();
        get_cb(ctx, 1, 1, &raw mut camera);
        state.viewmodel_cb = OwnedRef(camera);
        let mut target = std::ptr::null_mut();
        get_rt(ctx, 1, &raw mut target, std::ptr::null_mut());
        state.viewmodel_target = OwnedRef(target);
        state.viewmodel_frame = state.frame;
    }
    if !world_draw && (buffers[1].0 != state.viewmodel_cb.0 || rts[0] != state.viewmodel_target.0 ||
        state.frame.wrapping_sub(state.viewmodel_frame) > 1) {
        return;
    }
    let mut vb = std::ptr::null_mut();
    let (mut stride, mut vertex_offset) = (0, 0);
    let get_vb: GetVbFn = std::mem::transmute(*vtable.add(CTX_IA_GET_VB));
    get_vb(ctx, 0, 1, &raw mut vb, &raw mut stride, &raw mut vertex_offset);
    let vertices = OwnedRef(vb);
    let mut ib = std::ptr::null_mut();
    let (mut index_format, mut index_offset) = (0, 0);
    let get_ib: unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut u32, *mut u32) =
        std::mem::transmute(*vtable.add(80)); // IAGetIndexBuffer
    get_ib(ctx, &raw mut ib, &raw mut index_format, &raw mut index_offset);
    let indices = OwnedRef(ib);
    if vb.is_null() || ib.is_null() || (automatic && (stride == 0 || !matches!(index_format, 42 | 57))) {
        return;
    }
    let instance_slot = if automatic { Some(3) } else { world.and_then(|(_, rule)| rule.instance.slot()) };
    let instance = instance_slot.map_or(std::ptr::null_mut(), |slot| buffers[slot].0);
    let object = if automatic { buffers[0].0 } else { std::ptr::null_mut() };
    let key = MeshKey { vs: hash, vertices: vb as usize, indices: ib as usize,
        stride, vertex_offset, index_offset, index_format, count, start, base,
        world_rule: world.map(|(id, _)| id), instance: instance as usize, material, object: object as usize };
    if world_draw {
        state.world_candidates += 1;
        let admitted = if let Some((rule, _)) = world {
            state.world_frame.admit(key, rule, instance_slot.is_none())
        } else {
            state.world_frame.admit_automatic(key)
        };
        if !admitted {
            // The first draw already wrote to this target. Withhold the entire
            // frame and drop its poses when ownership of those pixels is unclear.
            if state.world_frame.ambiguous {
                state.meshes.clear();
                state.targets[target_index].present = None;
            }
            return;
        }
    }
    if state.meshes.get(&key).is_some_and(|mesh| mesh.pose.frame == state.frame)
        || (!world_draw && !state.meshes.contains_key(&key) && state.meshes.len() >= MAX_OBJECTS) {
        return;
    }
    let Some(pose) = copy_pose(state, &buffers, rigid) else { return };
    let id = if let Some(mesh) = state.meshes.get(&key) {
        mesh.id
    } else {
        let mut id = state.next_mesh_id;
        while state.meshes.values().any(|mesh| mesh.id == id) {
            id = id % MAX_MESH_ID + 1;
        }
        state.next_mesh_id = id % MAX_MESH_ID + 1;
        let label = if crate::vectors::object_vector_rules::fan_profile() { "fan" } else if world_draw { "object vectors" } else { "viewmodel" };
        log::info!("[{label}] id={id} shader={hash:016x} indices={count} start={start} base={base} present={}", state.frame);
        id
    };
    let previous = state.meshes.get(&key);
    let previous = previous.filter(|mesh| mesh.pose.frame.wrapping_add(1) == state.frame);
    let matched = previous.is_some();
    let source = previous.map_or(&pose, |mesh| &mesh.pose);
    let mesh_id = id as f32 * if matched { 1.0 } else { -1.0 };
    let flags = if automatic {
        2 + u32::from(!crate::vectors::object_vector_rules::npc_uses_object_offset(hash))
    } else { 0 };
    let info = [1.0 / WIDTH as f32, 1.0 / HEIGHT as f32, mesh_id, flags as f32];
    let replay_vs = if rigid { state.rigid_vs.0 } else { state.vs.0 };
    replay(state, state.targets[target_index].rtv.0, draw, count, start, base, &source.buffers, &info, &rts, dsv.0, vs.0, replay_vs);
    state.targets[target_index].present = Some(state.frame);
    state.draw_count += 1;
    state.matched_count += u32::from(matched);
    let instance = OwnedRef(addref(instance));
    let object = OwnedRef(addref(object));
    state.meshes.insert(key, Mesh { _vertices: vertices, _indices: indices, _instance: instance, _object: object, id, pose });
}

unsafe fn replay(
    state: &ReplayState, target: *mut c_void, draw: IndexedDraw, count: u32, start: u32, base: i32,
    previous: &[OwnedRef; 3], info: &[f32; 4], rts: &[*mut c_void; 8], dsv: *mut c_void,
    vs: *mut c_void, replay_vs: *mut c_void,
) {
    let ctx = state.ctx.0;
    let vtable = vt(ctx);
    let ps = get_shader(ctx, CTX_PS_GET_SHADER);
    let get_cb: VsCbFn = std::mem::transmute(*vtable.add(CTX_VS_GET_CB));
    let get_ps_cb: PsCbFn = std::mem::transmute(*vtable.add(CTX_PS_GET_CB));
    let mut saved_cb = [std::ptr::null_mut(); 4];
    let mut saved_ps_cb = std::ptr::null_mut();
    get_cb(ctx, 4, 4, saved_cb.as_mut_ptr());
    get_ps_cb(ctx, 7, 1, &raw mut saved_ps_cb);
    let _saved_refs = saved_cb.map(OwnedRef);
    let _saved_ps_ref = OwnedRef(saved_ps_cb);
    let get_ds: GetOmDsFn = std::mem::transmute(*vtable.add(CTX_OM_GET_DS));
    let get_blend: GetOmBlendFn = std::mem::transmute(*vtable.add(CTX_OM_GET_BLEND));
    let (mut ds, mut blend) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut stencil, mut mask, mut factor) = (0, 0, [0.0; 4]);
    get_ds(ctx, &raw mut ds, &raw mut stencil);
    get_blend(ctx, &raw mut blend, factor.as_mut_ptr(), &raw mut mask);
    let (_ds_ref, _blend_ref) = (OwnedRef(ds), OwnedRef(blend));
    let set_rt: OmRtFn = std::mem::transmute(*vtable.add(CTX_OM_RT));
    let set_ds: OmDsFn = std::mem::transmute(*vtable.add(CTX_OM_DS));
    let set_blend: OmBlendFn = std::mem::transmute(*vtable.add(CTX_OM_BLEND));
    let set_vs: SetShaderFn = std::mem::transmute(*vtable.add(CTX_VS_SHADER));
    let set_ps: SetShaderFn = std::mem::transmute(*vtable.add(CTX_PS_SHADER));
    let set_cb: VsCbFn = std::mem::transmute(*vtable.add(CTX_VS_CB));
    let set_ps_cb: PsCbFn = std::mem::transmute(*vtable.add(CTX_PS_CB));
    type Update = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const c_void, *const c_void, u32, u32);
    let update: Update = std::mem::transmute(*vtable.add(48));
    update(ctx, state.info_cb.0, 0, std::ptr::null(), info.as_ptr().cast(), 0, 0);

    DRAWING.store(true, Ordering::Relaxed);
    if state.draw_count == 0 {
        let clear_rt: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32) =
            std::mem::transmute(*vtable.add(50));
        let clear_depth: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, f32, u32) =
            std::mem::transmute(*vtable.add(53));
        clear_rt(ctx, target, [0.0f32; 4].as_ptr());
        clear_depth(ctx, state.dsv.0, 1, 1.0, 0);
    }
    set_rt(ctx, 1, &target, state.dsv.0);
    set_ds(ctx, std::ptr::null_mut(), 0); // Default D3D11 depth test and writes, no stencil.
    set_blend(ctx, std::ptr::null_mut(), factor.as_ptr(), u32::MAX);
    set_vs(ctx, replay_vs, std::ptr::null(), 0);
    set_ps(ctx, state.ps.0, std::ptr::null(), 0);
    let cb = [previous[0].0, previous[1].0, previous[2].0, state.info_cb.0];
    set_cb(ctx, 4, 4, cb.as_ptr());
    set_ps_cb(ctx, 7, 1, &state.info_cb.0);
    draw(ctx, count, start, base);

    set_ps_cb(ctx, 7, 1, &saved_ps_cb);
    set_cb(ctx, 4, 4, saved_cb.as_ptr());
    set_ps(ctx, ps.0, std::ptr::null(), 0);
    set_vs(ctx, vs, std::ptr::null(), 0);
    set_blend(ctx, blend, factor.as_ptr(), mask);
    set_ds(ctx, ds, stencil);
    set_rt(ctx, rts.len() as u32, rts.as_ptr(), dsv);
    DRAWING.store(false, Ordering::Relaxed);
}

pub(crate) unsafe fn save(ctx: *mut c_void, directory: &std::path::Path, stem: &str) -> Result<String, String> {
    let slot = STATE.lock().unwrap();
    let state = slot.as_ref().filter(|s| s.ctx.0 == ctx).ok_or("viewmodel replay unavailable")?;
    let fan = crate::vectors::object_vector_rules::fan_profile();
    let label = if fan { "fan" } else { "viewmodel" };
    let file = directory.join(format!("{stem}-{label}.f32"));
    let unique = !state.world_frame.ambiguous;
    if unique && state.draw_count > 0 {
        let target = &state.targets[state.frame as usize % state.targets.len()];
        let data = crate::probes::static_capture::readback(state.dev.0, ctx, target.texture.0, &DESC)?;
        std::fs::write(file, data).map_err(|err| err.to_string())?;
    }
    if fan {
        Ok(format!(" fan_candidates={} fan_draws={} fan_matched_draws={}", state.world_candidates,
            if unique { state.draw_count } else { 0 }, if unique { state.matched_count } else { 0 }))
    } else {
        Ok(format!(" viewmodel_draws={} viewmodel_matched_draws={}", state.draw_count, state.matched_count))
    }
}

pub(crate) unsafe fn bind_world(ctx: *mut c_void, present: u32) -> bool {
    let slot = STATE.lock().unwrap();
    let Some(state) = slot.as_ref().filter(|s| s.ctx.0 == ctx && s.targets.len() == 4 && !s.world_frame.ambiguous) else { return false };
    let srvs: [_; 4] = std::array::from_fn(|age| {
        let stamp = present.wrapping_sub(age as u32);
        let target = &state.targets[stamp as usize % 4];
        if target.present == Some(stamp) { target.srv.0 } else { std::ptr::null_mut() }
    });
    if srvs.iter().all(|srv| srv.is_null()) {
        return false;
    }
    let set: PsSrvSetFn = std::mem::transmute(*vt(ctx).add(CTX_PS_SRV));
    set(ctx, 14, 4, srvs.as_ptr());
    true
}

pub(crate) unsafe fn debug_viewmodel(ctx: *mut c_void, present: u32, size: (u32, u32)) -> OwnedRef {
    let slot = STATE.lock().unwrap();
    let srv = slot.as_ref()
        .filter(|s| s.ctx.0 == ctx && s.targets.len() == 1 && size == (WIDTH, HEIGHT))
        .map(|s| &s.targets[0])
        .filter(|target| target.present == Some(present))
        .map_or(std::ptr::null_mut(), |target| target.srv.0);
    OwnedRef(addref(srv))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared_mesh(instance: usize) -> MeshKey {
        MeshKey { vs: 1, vertices: 2, indices: 3, stride: 24, vertex_offset: 0,
            index_offset: 0, index_format: 57, count: 60, start: 0, base: 0,
            world_rule: Some(0), instance, material: 0, object: 0 }
    }

    #[test]
    fn world_instances_can_share_geometry_but_not_a_pose_key() {
        let mut frame = WorldFrame::default();
        assert!(frame.admit(shared_mesh(100), 0, false));
        assert!(frame.admit(shared_mesh(101), 0, false));
        assert!(!frame.admit(shared_mesh(100), 0, false));
        assert!(frame.ambiguous);
        frame.reset();
        assert!(frame.admit(shared_mesh(100), 0, false));
    }

    #[test]
    fn singleton_rules_fail_closed_even_for_different_geometry() {
        let mut frame = WorldFrame::default();
        let first = shared_mesh(0);
        let second = MeshKey { vertices: 9, ..first };
        let rule = crate::vectors::object_vector_rules::MAX_RULES - 1;
        assert!(frame.admit(first, rule, true));
        assert!(!frame.admit(second, rule, true));
    }

    #[test]
    fn automatic_keys_separate_instances_and_mesh_changes() {
        let first = MeshKey { world_rule: None, object: 400, material: 5, ..shared_mesh(100) };
        let mut frame = WorldFrame::default();
        assert!(frame.admit_automatic(first));
        for changed in [
            MeshKey { instance: 101, ..first },
            MeshKey { object: 401, ..first },
            MeshKey { start: 10, ..first },
            MeshKey { vertices: 8, ..first },
            MeshKey { material: 6, ..first },
        ] {
            assert!(frame.admit_automatic(changed));
        }
        assert!(!frame.admit_automatic(first));
        assert!(frame.ambiguous);
    }

    #[test]
    fn automatic_budget_skips_new_draws_but_still_detects_duplicates() {
        let mut frame = WorldFrame::default();
        for instance in 1..=MAX_OBJECTS {
            assert!(frame.admit_automatic(shared_mesh(instance)));
        }
        assert!(!frame.admit_automatic(shared_mesh(MAX_OBJECTS + 1)));
        assert!(!frame.ambiguous);
        assert!(!frame.admit_automatic(shared_mesh(MAX_OBJECTS)));
        assert!(frame.ambiguous);
    }
}
