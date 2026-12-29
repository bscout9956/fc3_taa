//! Opt-in, four-frame trace of one small color crop and outgoing depth targets.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};
use crate::HRESULT;
use crate::d3d::{BufferDesc, CreateBufferFn, CreateShaderFn, GetShaderFn, PsSrvFn, VsCbFn};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static TRACE: Mutex<Option<Trace>> = Mutex::new(None);
static COMPLETED: AtomicBool = AtomicBool::new(false);
static VERTEX_SHADERS: OnceLock<Mutex<HashMap<usize, Vec<u8>>>> = OnceLock::new();
static PIXEL_SHADERS: OnceLock<Mutex<HashMap<usize, Vec<u8>>>> = OnceLock::new();
static GEOMETRY_TRACE: OnceLock<bool> = OnceLock::new();
static ORIG_CREATE_VERTEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INLINE_DRAW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INLINE_INDEXED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INLINE_INSTANCED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static INLINE_INDEXED_INSTANCED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn directory() -> Option<&'static std::path::Path> {
    DIRECTORY
        .get_or_init(|| std::env::var_os("FC3_TAA_ROOF_TRACE").map(PathBuf::from))
        .as_deref()
}

fn geometry_enabled() -> bool {
    *GEOMETRY_TRACE.get_or_init(|| directory().is_some_and(|dir| dir.join("trace-geometry").is_file()))
}

pub(crate) fn record_pixel_shader(shader: usize, code: &[u8]) {
    if geometry_enabled() && code.len() <= 64 * 1024 {
        let mut shaders = PIXEL_SHADERS.get_or_init(Mutex::default).lock().unwrap();
        if shaders.len() < 4096 {
            shaders.insert(shader, code.to_vec());
        }
    }
}

pub(crate) unsafe fn install_vertex_capture(device: *mut c_void) {
    if !device.is_null() && (directory().is_some_and(|dir| dir.join("trace-vertex").is_file())
        || crate::vectors::viewmodel_vectors::enabled() || crate::vectors::foliage_vectors::available()) {
        crate::intercept::hooks::hook_slot(
            "roof CreateVertexShader",
            device,
            DEV_CREATE_VS,
            create_vertex as *mut c_void,
            &ORIG_CREATE_VERTEX,
        );
    }
}

unsafe extern "system" fn create_vertex(
    device: *mut c_void,
    code: *const u8,
    size: usize,
    linkage: *const *mut c_void,
    shader: *mut *mut c_void,
) -> HRESULT {
    let original: CreateShaderFn = std::mem::transmute(ORIG_CREATE_VERTEX.load(Ordering::Relaxed));
    let result = original(device, code, size, linkage, shader);
    if result >= 0
        && !shader.is_null()
        && !(*shader).is_null()
        && !code.is_null()
        && size <= 64 * 1024
    {
        let code = std::slice::from_raw_parts(code, size);
        crate::vectors::viewmodel_vectors::record_shader(*shader as usize, code);
        crate::vectors::foliage_vectors::record_shader(*shader as usize, code);
        crate::probes::sight_probe::record_vertex_shader(*shader as usize, code);
        if directory().is_some_and(|dir| dir.join("trace-vertex").is_file()) {
            let mut saved = VERTEX_SHADERS.get_or_init(Mutex::default).lock().unwrap();
            if saved.len() < 4096 || saved.contains_key(&(*shader as usize)) {
                saved.insert(*shader as usize, code.to_vec());
            }
        }
    }
    result
}

// The immediate context overwrites its draw slots as it switches D3D11
// execution paths. Trace the native entries currently in those slots.
macro_rules! trace_draw {
    ($name:ident, $entry:ident, $label:literal, $($arg:ident: $ty:ty),+) => {
        unsafe extern "system" fn $name(ctx: *mut c_void, count: u32, $($arg: $ty),+) {
            let original = loop {
                let address = $entry.load(Ordering::Acquire);
                if !address.is_null() { break address; }
                std::hint::spin_loop();
            };
            let call: unsafe extern "system" fn(*mut c_void, u32, $($ty),+) = std::mem::transmute(original);
            render_event(ctx, concat!($label, "-before"), count as usize);
            call(ctx, count, $($arg),+);
            render_event(ctx, concat!($label, "-after"), count as usize);
        }
    };
}

trace_draw!(draw, INLINE_DRAW, "native-draw", start: u32);
unsafe extern "system" fn indexed(ctx: *mut c_void, count: u32, start: u32, base: i32) {
    let original = loop {
        let address = INLINE_INDEXED.load(Ordering::Acquire);
        if !address.is_null() { break address; }
        std::hint::spin_loop();
    };
    let draw: unsafe extern "system" fn(*mut c_void, u32, u32, i32) = std::mem::transmute(original);
    render_event_inner(ctx, "native-indexed-before", count as usize, Some((start, base)), None);
    crate::vectors::viewmodel_vectors::draw(ctx, draw, count, start, base);
    let sight = crate::probes::sight_probe::before(ctx, count, start, base);
    draw(ctx, count, start, base);
    if let Some(sight) = sight {
        crate::probes::sight_probe::after(ctx, sight);
    }
    render_event_inner(ctx, "native-indexed-after", count as usize, Some((start, base)), None);
}
trace_draw!(instanced, INLINE_INSTANCED, "native-instanced", instances: u32, start: u32, first_instance: u32);
unsafe extern "system" fn indexed_instanced(ctx: *mut c_void, count: u32, instances: u32, start: u32, base: i32, first_instance: u32) {
    let original = loop {
        let address = INLINE_INDEXED_INSTANCED.load(Ordering::Acquire);
        if !address.is_null() { break address; }
        std::hint::spin_loop();
    };
    let draw: unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32) = std::mem::transmute(original);
    let range = Some((start, base));
    let instances_info = Some((instances, first_instance));
    let args = super::foliage_replay::DrawArgs { count, instances, start, base, first: first_instance };
    let raster = INLINE_DRAW.load(Ordering::Acquire);
    let trace = ACTIVE.load(Ordering::Relaxed);
    if trace {
        render_event_inner(ctx, "native-indexed-instanced-before", count as usize, range, instances_info);
    }
    if !raster.is_null() && crate::vectors::foliage_vectors::draw(ctx, draw, args, std::mem::transmute(raster)) {
        if trace {
            render_event_inner(ctx, "native-indexed-instanced-vectors-after", count as usize, range, instances_info);
        }
        return;
    }
    replay_foliage(ctx, draw, args);
    draw(ctx, count, instances, start, base, first_instance);
    render_event_inner(ctx, "native-indexed-instanced-after", count as usize, range, instances_info);
}

pub(crate) unsafe fn install_indexed_draw(ctx: *mut c_void) {
    install_draw(ctx, 12, "DrawIndexed", indexed as *mut c_void, &INLINE_INDEXED);
}

unsafe fn install_draw(ctx: *mut c_void, slot: usize, label: &str, hook: *mut c_void, original: &AtomicPtr<c_void>) {
    use crate::intercept::{hooks::*, thunks::*};
    let mut entry = *vt(ctx).add(slot);
    // Some launch routes expose our observation thunk at Present. The native
    // draw entry behind it is still the one to validate and instrument.
    for (observer, target) in [
        (thunk_draw_indexed as *mut c_void, &ORIG_DRAW_INDEXED),
        (thunk_draw as *mut c_void, &ORIG_DRAW),
        (thunk_draw_indexed_instanced as *mut c_void, &ORIG_DRAW_INDEXED_INSTANCED),
        (thunk_draw_instanced as *mut c_void, &ORIG_DRAW_INSTANCED),
    ] {
        if entry == observer {
            entry = target.load(Ordering::Acquire);
            break;
        }
    }
    if original.load(Ordering::Relaxed).is_null() && crate::region_readable(entry as usize, 5) {
        let trampoline = crate::intercept::dxgi_patch::patch_export("roof trace", label, entry, hook);
        if !trampoline.is_null() {
            original.store(trampoline, Ordering::Release);
        }
    }
}

unsafe fn trace_native_draws(ctx: *mut c_void) {
    install_indexed_draw(ctx);
    for (slot, label, thunk, original) in [
        (13, "Draw", draw as *mut c_void, &INLINE_DRAW),
        (
            20,
            "DrawIndexedInstanced",
            indexed_instanced as *mut c_void,
            &INLINE_INDEXED_INSTANCED,
        ),
        (
            21,
            "DrawInstanced",
            instanced as *mut c_void,
            &INLINE_INSTANCED,
        ),
    ] {
        install_draw(ctx, slot, label, thunk, original);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Region {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

type CopyRegionFn = unsafe extern "system" fn(
    *mut c_void, *mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const Region,
);

struct Capture {
    stage: SyncPtr,
    desc: Tex2DDesc,
    event: usize,
    depth: bool,
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe { release(self.stage.0) };
    }
}

struct Trace {
    context: SyncPtr,
    device: SyncPtr,
    region: Region,
    patches: Vec<(usize, u32, usize)>,
    events: Vec<String>,
    images: Vec<Capture>,
    frame: u32,
    depth_images: usize,
    inputs: Vec<DrawInputs>,
    geometry: Option<GeometryTrace>,
    instance_trace: Option<InstanceTrace>,
    foliage_enabled: bool,
    leaf_split: bool,
    scene_color_enabled: bool,
    foliage_event: Option<usize>,
    foliage: Option<super::foliage_replay::Replay>,
}

const SCENE_COLOR_EVENT: usize = usize::MAX;

/// Capture the same pre-HUD scene crop as the recorded geometry draw.
pub(crate) unsafe fn scene_color(ctx: *mut c_void, texture: *mut c_void) {
    if !ACTIVE.load(Ordering::Relaxed) { return; }
    let mut trace = TRACE.lock().unwrap();
    if let Some(trace) = trace.as_mut().filter(|t| t.context.0 == ctx && t.scene_color_enabled) {
        if !trace.images.iter().any(|capture| capture.event == SCENE_COLOR_EVENT) {
            snapshot(trace, texture, SCENE_COLOR_EVENT, false);
        }
    }
}

unsafe fn replay_foliage(ctx: *mut c_void, draw: super::foliage_replay::Draw, args: super::foliage_replay::DrawArgs) {
    if !ACTIVE.load(Ordering::Relaxed) { return; }
    let mut guard = TRACE.lock().unwrap();
    let Some(trace) = guard.as_mut().filter(|trace| trace.context.0 == ctx) else { return; };
    let Some(event) = trace.foliage_event.take() else { return; };
    let mut constants = [std::ptr::null_mut(); 2];
    let get: VsCbFn = std::mem::transmute(*vt(ctx).add(CTX_VS_GET_CB));
    get(ctx, 1, 2, constants.as_mut_ptr());
    let _references = constants.map(OwnedRef);
    if trace.foliage.is_none() {
        let Some(inputs) = trace.inputs.last().filter(|input| input.event == event) else { return; };
        let Some(saved) = VERTEX_SHADERS.get() else { return; };
        let code = saved.lock().unwrap().get(&inputs.shader).cloned();
        if let Some(code) = code {
            trace.foliage = super::foliage_replay::Replay::new(trace.device.0, ctx, &code, args, &constants, trace.leaf_split);
        }
    }
    if let Some(foliage) = trace.foliage.as_mut() {
        foliage.draw(ctx, draw, args, &constants, trace.frame, event);
    }
}

struct InstanceTrace {
    remaining: u32,
    stride: u32,
    skipped: u32,
    start: Instant,
}

struct GeometryTrace {
    width: u32,
    height: u32,
    draw_counts: HashSet<usize>,
    seen_passes: HashSet<(usize, [usize; 8], usize)>,
    paired_from_event: Option<usize>,
    trace_skinned: bool,
    saved_skinned_shaders: HashSet<usize>,
    vertex_hashes: HashSet<u64>,
    shader_matches: HashMap<usize, bool>,
    discover: bool,
}

impl GeometryTrace {
    fn matches_vertex(&mut self, shader: usize) -> bool {
        *self.shader_matches.entry(shader).or_insert_with(|| {
            VERTEX_SHADERS.get().is_some_and(|saved| {
                saved.lock().unwrap().get(&shader).is_some_and(|code| {
                    let hash = code.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
                        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
                    });
                    self.vertex_hashes.contains(&hash)
                })
            })
        })
    }
}

struct DrawInputs {
    event: usize,
    shader: usize,
    buffers: Vec<BufferCapture>,
}

struct BufferCapture {
    stage: OwnedRef,
    slot: usize,
    size: usize,
    view: Option<BufferView>,
}

#[derive(Default)]
#[repr(C)]
struct BufferView {
    format: u32,
    dimension: u32,
    first: u32,
    count: u32,
    flags: u32,
    buffer_bytes: u32,
    copy_offset: u32,
}

// These are references owned by a single trace and dereferenced on the context thread.
unsafe impl Send for BufferCapture {}

unsafe fn vertex_inputs(
    trace: &mut Trace,
    event: usize,
    shader: *mut c_void,
    buffers: &[OwnedRef],
) {
    if shader.is_null() || trace.inputs.len() >= 48 || VERTEX_SHADERS.get().is_none() {
        return;
    }
    let create: CreateBufferFn = std::mem::transmute(*vt(trace.device.0).add(DEV_CREATE_BUFFER));
    let copy: CopyResourceFn = std::mem::transmute(*vt(trace.context.0).add(CTX_COPY_RESOURCE));
    let mut inputs = DrawInputs {
        event,
        shader: shader as usize,
        buffers: Vec::new(),
    };
    for (slot, buffer) in buffers.iter().enumerate() {
        if buffer.0.is_null() {
            continue;
        }
        let get_desc: unsafe extern "system" fn(*mut c_void, *mut BufferDesc) =
            std::mem::transmute(*vt(buffer.0).add(10));
        let mut desc = BufferDesc::default();
        get_desc(buffer.0, &raw mut desc);
        if desc.byte_width == 0 || desc.byte_width > 64 * 1024 {
            continue;
        }
        let desc = BufferDesc {
            byte_width: desc.byte_width,
            usage: USAGE_STAGING,
            cpu_access_flags: CPU_ACCESS_READ,
            ..BufferDesc::default()
        };
        let mut staging = std::ptr::null_mut();
        if create(
            trace.device.0,
            &raw const desc,
            std::ptr::null(),
            &raw mut staging,
        ) >= 0
            && !staging.is_null()
        {
            copy(trace.context.0, staging, buffer.0);
            inputs.buffers.push(BufferCapture {
                stage: OwnedRef(staging),
                slot,
                size: desc.byte_width as usize,
                view: None,
            });
        }
    }
    if trace.instance_trace.is_some() {
        capture_instance_buffers(trace, &mut inputs);
    }
    trace.inputs.push(inputs);
}

unsafe fn capture_instance_buffers(trace: &Trace, inputs: &mut DrawInputs) {
    // ID3D11DeviceContext::VSGetShaderResources and CopySubresourceRegion.
    let context = vt(trace.context.0);
    let get_views: PsSrvFn = std::mem::transmute(*context.add(84));
    let copy: CopyRegionFn = std::mem::transmute(*context.add(46));
    let create: CreateBufferFn = std::mem::transmute(*vt(trace.device.0).add(DEV_CREATE_BUFFER));
    let mut views = [std::ptr::null_mut(); 3];
    get_views(trace.context.0, 0, views.len() as u32, views.as_mut_ptr());
    for (slot, view) in views.map(OwnedRef).iter().enumerate() {
        if view.0.is_null() { continue; }
        let mut info = BufferView::default();
        let get_view_desc: unsafe extern "system" fn(*mut c_void, *mut BufferView) =
            std::mem::transmute(*vt(view.0).add(8));
        get_view_desc(view.0, &raw mut info);
        if !matches!(info.dimension, 1 | 11) { continue; } // BUFFER or BUFFEREX
        let source = resource(view.0);
        if source.0.is_null() { continue; }
        let get_desc: unsafe extern "system" fn(*mut c_void, *mut BufferDesc) =
            std::mem::transmute(*vt(source.0).add(10));
        let mut source_desc = BufferDesc::default();
        get_desc(source.0, &raw mut source_desc);
        info.buffer_bytes = source_desc.byte_width;
        let element_bytes = match info.format {
            0 => source_desc.structure_byte_stride,
            1..=4 => 16,
            5..=8 => 12,
            9..=18 => 8,
            19..=22 => 8,
            23..=47 => 4,
            48..=59 => 2,
            60..=65 => 1,
            _ => 0,
        };
        // Retain at most 256 KiB per view. Record the range so a truncated view
        // cannot be mistaken for a complete instance history.
        let (offset, limit) = if element_bytes > 0 {
            (info.first.saturating_mul(element_bytes), info.count.saturating_mul(element_bytes))
        } else if info.buffer_bytes <= 256 * 1024 {
            (0, info.buffer_bytes)
        } else {
            continue;
        };
        let length = limit.min(info.buffer_bytes.saturating_sub(offset)).min(256 * 1024);
        if length == 0 { continue; }
        info.copy_offset = offset;
        let desc = BufferDesc { byte_width: length, usage: USAGE_STAGING, cpu_access_flags: CPU_ACCESS_READ, ..BufferDesc::default() };
        let mut stage = std::ptr::null_mut();
        if create(trace.device.0, &raw const desc, std::ptr::null(), &raw mut stage) < 0 || stage.is_null() {
            continue;
        }
        let region = Region { left: offset, top: 0, front: 0, right: offset + length, bottom: 1, back: 1 };
        copy(trace.context.0, stage, 0, 0, 0, 0, source.0, 0, &raw const region);
        inputs.buffers.push(BufferCapture { stage: OwnedRef(stage), slot, size: length as usize, view: Some(info) });
    }
}

unsafe fn save_inputs(dir: &std::path::Path, ctx: *mut c_void, sample: &str, inputs: DrawInputs) {
    let stem = format!("{sample}-event-{:04}", inputs.event);
    if let Some(saved) = VERTEX_SHADERS.get() {
        if let Some(code) = saved.lock().unwrap().get(&inputs.shader) {
            let _ = std::fs::write(dir.join(format!("{stem}-vs.dxbc")), code);
        }
    }
    let map: MapFn = std::mem::transmute(*vt(ctx).add(CTX_MAP));
    let unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(CTX_UNMAP));
    for buffer in inputs.buffers {
        let mut mapped: MappedSubresource = std::mem::zeroed();
        if map(
            ctx,
            buffer.stage.0,
            0,
            MAP_READ,
            0,
            &raw mut mapped,
        ) < 0
        {
            continue;
        }
        if !mapped.data.is_null() {
            let data = std::slice::from_raw_parts(mapped.data.cast::<u8>(), buffer.size);
            let slot = buffer.slot;
            if let Some(view) = buffer.view {
                let _ = std::fs::write(dir.join(format!("{stem}-t{slot}.bin")), data);
                let _ = std::fs::write(dir.join(format!("{stem}-t{slot}.txt")), format!(
                    "format={} dimension={} first={} count={} flags={} total_bytes={} offset={} bytes={}\n",
                    view.format, view.dimension, view.first, view.count, view.flags, view.buffer_bytes, view.copy_offset, buffer.size));
            } else {
                let _ = std::fs::write(dir.join(format!("{stem}-cb{slot}.bin")), data);
            }
        }
        unmap(ctx, buffer.stage.0, 0);
    }
}

pub(crate) fn camera_patch(resource: usize, map_kind: u32) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if let Some(trace) = TRACE.lock().unwrap().as_mut() {
        if let Some((_, _, count)) = trace.patches.iter_mut().find(|(res, kind, _)| {
            *res == resource && *kind == map_kind
        }) {
            *count += 1;
        } else if trace.patches.len() < 128 {
            trace.patches.push((resource, map_kind, 1));
        }
    }
}

pub(crate) unsafe fn resource(view: *mut c_void) -> OwnedRef {
    if view.is_null() {
        return OwnedRef(view);
    }
    let get: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(*vt(view).add(DSV_GET_RESOURCE));
    let mut value = std::ptr::null_mut();
    get(view, &raw mut value);
    OwnedRef(value)
}

pub(crate) unsafe fn describe_texture(texture: *mut c_void) -> Option<Tex2DDesc> {
    let texture = OwnedRef(qi(texture, &IID_ID3D11_TEXTURE2D));
    if texture.0.is_null() {
        return None;
    }
    let get: TexGetDescFn = std::mem::transmute(*vt(texture.0).add(TEX_GET_DESC));
    let mut desc = Tex2DDesc::default();
    get(texture.0, &raw mut desc);
    Some(desc)
}

unsafe fn describe_views(views: &[OwnedRef]) -> String {
    views.iter().enumerate().filter_map(|(index, view)| {
        let texture = resource(view.0);
        let desc = describe_texture(texture.0)?;
        Some(format!("{index}:{:p}/{}x{}/fmt{}/{}s",
            texture.0, desc.width, desc.height, desc.format, desc.sample_count))
    }).collect::<Vec<_>>().join(",")
}

unsafe fn geometry_pass(
    trace: &mut GeometryTrace,
    ctx: *mut c_void,
    targets: &[OwnedRef; 8],
    depth: *mut c_void,
    vs: *mut c_void,
) -> Option<String> {
    let get_ps: GetShaderFn = std::mem::transmute(*vt(ctx).add(CTX_PS_GET_SHADER));
    let mut ps = std::ptr::null_mut();
    get_ps(ctx, &raw mut ps, std::ptr::null_mut(), std::ptr::null_mut());
    let ps = OwnedRef(ps);
    let targets_key = std::array::from_fn(|index| targets[index].0 as usize);
    let first = trace.seen_passes.insert((ps.0 as usize, targets_key, depth as usize));
    if trace.discover && !vs.is_null() {
        if let Some(dir) = directory() {
            if trace.saved_skinned_shaders.insert(vs as usize) {
                if let Some(code) = VERTEX_SHADERS.get().and_then(|cache| cache.lock().unwrap().get(&(vs as usize)).cloned()) {
                    let _ = std::fs::write(dir.join(format!("vs-{vs:p}.dxbc")), code);
                }
            }
        }
    }
    if !first {
        return trace.paired_from_event.map(|_| format!("ps={:p}", ps.0));
    }
    let get_srv: PsSrvFn = std::mem::transmute(*vt(ctx).add(CTX_PS_GET_SRV));
    let mut srvs = [std::ptr::null_mut(); 128];
    get_srv(ctx, 0, srvs.len() as u32, srvs.as_mut_ptr());
    let srvs = srvs.map(OwnedRef);
    if let Some(dir) = directory() {
        for (stage, shader, cache) in [("ps", ps.0, &PIXEL_SHADERS), ("vs", vs, &VERTEX_SHADERS)] {
            if let Some(cache) = cache.get() {
                let path = dir.join(format!("{stage}-{shader:p}.dxbc"));
                if !path.is_file() {
                    if let Some(code) = cache.lock().unwrap().get(&(shader as usize)) {
                        let _ = std::fs::write(path, code);
                    }
                }
            }
        }
    }
    Some(format!("ps={:p} rtvs={} ps_srvs={}", ps.0, describe_views(targets), describe_views(&srvs)))
}

unsafe fn snapshot(
    trace: &mut Trace,
    texture: *mut c_void,
    event: usize,
    depth: bool,
) -> Option<u32> {
    let texture = OwnedRef(qi(texture, &IID_ID3D11_TEXTURE2D));
    if texture.0.is_null() {
        return None;
    }
    let get: TexGetDescFn = std::mem::transmute(*vt(texture.0).add(TEX_GET_DESC));
    let mut desc = Tex2DDesc::default();
    get(texture.0, &raw mut desc);
    let (width, height) = trace.geometry.as_ref().map_or((1280, 720), |g| (g.width, g.height));
    if (desc.width, desc.height, desc.sample_count, desc.array_size) != (width, height, 1, 1) {
        return Some(desc.format);
    }
    let format = desc.format;
    let allowed = if depth {
        trace.depth_images < 12 && matches!(format, 39 | 40 | 41 | 44 | 45 | 46)
    } else {
        trace.images.len() < 1050
            && (matches!(format, 24 | 26 | 27 | 28 | 29 | 87 | 88 | 90 | 91 | 93)
                || trace.geometry.as_ref().is_some_and(|g| g.paired_from_event.is_some())
                    && matches!(format, 9 | 10))
    };
    if !allowed {
        return Some(format);
    }
    desc.mip_levels = 1;
    desc.usage = USAGE_STAGING;
    desc.bind_flags = 0;
    desc.cpu_access_flags = CPU_ACCESS_READ;
    desc.misc_flags = 0;
    if !depth {
        desc.width = trace.region.right - trace.region.left;
        desc.height = trace.region.bottom - trace.region.top;
    }
    let dev = trace.device.0;
    let ctx = trace.context.0;
    let create: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let mut stage = std::ptr::null_mut();
    let hr = create(dev, &raw const desc, std::ptr::null_mut(), &raw mut stage);
    if hr < 0 || stage.is_null() {
        return Some(format);
    }
    if depth {
        let copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
        copy(ctx, stage, texture.0);
        trace.depth_images += 1;
    } else {
        let copy: CopyRegionFn = std::mem::transmute(*vt(ctx).add(46));
        copy(
            ctx,
            stage,
            0,
            0,
            0,
            0,
            texture.0,
            0,
            &raw const trace.region,
        );
    }
    trace.images.push(Capture {
        stage: SyncPtr(stage),
        desc,
        event,
        depth,
    });
    Some(format)
}

fn upcoming_frame() -> u32 {
    let frame = unsafe { crate::camera::frame_index() };
    // The pre-HUD resolve already advanced the index before Present.
    if crate::resolve::motion_grid::requested() {
        frame
    } else {
        frame.wrapping_add(1)
    }
}

pub(crate) unsafe fn render_event(ctx: *mut c_void, kind: &str, detail: usize) {
    render_event_inner(ctx, kind, detail, None, None);
}

pub(crate) fn sampling() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

unsafe fn render_event_inner(ctx: *mut c_void, kind: &str, detail: usize, indexed_range: Option<(u32, i32)>, instances: Option<(u32, u32)>) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut guard = TRACE.lock().unwrap();
    let Some(trace) = guard.as_mut() else { return };
    if trace.events.len() >= if trace.geometry.is_some() { 16000 } else { 3500 } {
        return;
    }
    if trace.geometry.is_some() && !kind.starts_with("native-") && kind != "command-list" {
        return;
    }
    let index = trace.events.len();
    if ctx != trace.context.0 {
        trace.events.push(format!(
            "{index} {kind} detail={detail:x} ctx={ctx:p} off-context"
        ));
        return;
    }
    type GetTargets =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void);
    let get_rt: GetTargets = std::mem::transmute(*vt(ctx).add(CTX_OM_GET_RT));
    let mut rtvs = [std::ptr::null_mut(); 8];
    let mut dsv = std::ptr::null_mut();
    let num_rtvs = if trace.geometry.is_some() { 8 } else { 1 };
    get_rt(ctx, num_rtvs, rtvs.as_mut_ptr(), &raw mut dsv);
    let rtvs = rtvs.map(OwnedRef);
    let dsv = OwnedRef(dsv);
    let color = resource(rtvs[0].0);
    let depth = resource(dsv.0);
    let native = !INLINE_INDEXED.load(Ordering::Relaxed).is_null();
    let depth_format = if kind == "om" && !depth.0.is_null() {
        snapshot(trace, depth.0, index, true)
    } else {
        None
    };
    let get_vs: GetShaderFn = std::mem::transmute(*vt(ctx).add(CTX_VS_GET_SHADER));
    let mut shader = std::ptr::null_mut();
    get_vs(
        ctx,
        &raw mut shader,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    let shader = OwnedRef(shader);
    let get_cb: VsCbFn = std::mem::transmute(*vt(ctx).add(CTX_VS_GET_CB));
    let mut buffers = [std::ptr::null_mut(); 8];
    get_cb(ctx, 0, 8, buffers.as_mut_ptr());
    let buffers = buffers.map(OwnedRef);
    let skinned_candidate = trace.geometry.as_ref().is_some_and(|g| g.trace_skinned)
        && indexed_range.is_some() && instances.is_none() && !dsv.0.is_null() && !buffers[3].0.is_null()
        && describe_texture(color.0).is_some_and(|desc| {
            (desc.width, desc.height, desc.format, desc.sample_count) == (2560, 1440, 90, 1)
        });
    if skinned_candidate && kind.ends_with("-before")
        && trace.geometry.as_mut().is_some_and(|g| g.saved_skinned_shaders.insert(shader.0 as usize))
    {
        // Keep each candidate's shader even when the per-frame constant-buffer
        // capture limit is reached before its draw.
        if let (Some(dir), Some(saved)) = (directory(), VERTEX_SHADERS.get()) {
            if let Some(code) = saved.lock().unwrap().get(&(shader.0 as usize)) {
                let _ = std::fs::write(dir.join(format!("vs-{:p}.dxbc", shader.0)), code);
            }
        }
    }
    let instance_trace = trace.instance_trace.is_some();
    let vertex_filter = trace.geometry.as_mut().filter(|g| g.discover || !g.vertex_hashes.is_empty()).map(|g| {
        (!instance_trace || instances.is_some() && g.draw_counts.contains(&detail))
            && !dsv.0.is_null() && (g.discover || g.matches_vertex(shader.0 as usize))
            && describe_texture(color.0).is_some_and(|desc| {
                (desc.width, desc.height, desc.format, desc.sample_count) == (g.width, g.height, 90, 1)
            })
    });
    let skip_snapshot = trace.geometry.as_ref().is_some_and(|g| {
        if let Some(matches) = vertex_filter {
            !matches || !(kind.ends_with("-before") || kind.ends_with("-after"))
        } else if g.trace_skinned {
            !skinned_candidate || (!g.draw_counts.is_empty() && !g.draw_counts.contains(&detail))
        } else if let Some(start) = g.paired_from_event {
            index < start || !(kind.ends_with("-before") || kind.ends_with("-after"))
        } else {
            !kind.ends_with("-after") || !g.draw_counts.is_empty()
        }
    });
    let format = if color.0.is_null() || (native && kind == "ps-cb") || skip_snapshot {
        None
    } else {
        snapshot(trace, color.0, index, false)
    };
    let capture_inputs = trace.geometry.as_ref().map_or(
        detail == 480 && kind == "native-indexed-before",
        |g| !g.discover && kind.ends_with("-before") && if let Some(matches) = vertex_filter {
            matches
        } else if g.trace_skinned {
            skinned_candidate && (g.draw_counts.is_empty() || g.draw_counts.contains(&detail))
        } else {
            g.draw_counts.contains(&detail)
        },
    );
    if capture_inputs && !dsv.0.is_null() {
        vertex_inputs(trace, index, shader.0, &buffers);
        if trace.foliage_enabled && instances.is_some() && vertex_filter == Some(true) {
            trace.foliage_event = Some(index);
        }
    }
    let pass = trace.geometry.as_mut().filter(|_| kind.ends_with("-before"))
        .and_then(|geometry| geometry_pass(geometry, ctx, &rtvs, depth.0, shader.0))
        .map_or(String::new(), |pass| format!(" {pass}"));
    let bound = buffers
        .iter()
        .enumerate()
        .filter(|(_, b)| !b.0.is_null())
        .map(|(slot, b)| {
            format!(
                "{slot}:{:p}{}",
                b.0,
                if trace.patches.iter().any(|(res, _, _)| *res == b.0 as usize) {
                    "*"
                } else {
                    ""
                }
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let range = indexed_range.map_or(String::new(), |(start, base)| format!(" start={start} base={base}"));
    let instances = instances.map_or(String::new(), |(count, first)| format!(" instances={count} first_instance={first}"));
    trace.events.push(format!("{index} {kind} detail={detail:x} ctx={ctx:p} color={:p} format={format:?} dsv={:p} depth={:p} depth_format={depth_format:?} vs={:p} vs_cb={bound}{range}{instances}{pass}", color.0, dsv.0, depth.0, shader.0));
}

pub(crate) unsafe fn on_present(swapchain: *mut c_void) {
    if crate::vectors::foliage_vectors::available() && INLINE_INDEXED_INSTANCED.load(Ordering::Acquire).is_null() {
        let (_, ctx) = device_and_context(swapchain);
        if !ctx.is_null() {
            install_draw(ctx, 13, "Draw", draw as *mut c_void, &INLINE_DRAW);
            if !INLINE_DRAW.load(Ordering::Acquire).is_null() {
                install_draw(ctx, 20, "DrawIndexedInstanced", indexed_instanced as *mut c_void, &INLINE_INDEXED_INSTANCED);
            }
        }
    }
    let Some(dir) = directory() else {
        return;
    };
    if COMPLETED.load(Ordering::Relaxed) {
        if !dir.join("trace-crop").is_file() || dir.join("done").is_file()
            || std::fs::remove_file(dir.join("trace-rearm")).is_err() {
            return;
        }
        COMPLETED.store(false, Ordering::Relaxed);
    }
    let mut guard = TRACE.lock().unwrap();
    if let Some(trace) = guard.as_mut() {
        if let Some(run) = trace.instance_trace.as_mut() {
            if run.skipped != 0 {
                run.skipped -= 1;
                if run.skipped == 0 {
                    trace.frame = upcoming_frame();
                    ACTIVE.store(true, Ordering::Relaxed);
                }
                return;
            }
        }
        ACTIVE.store(false, Ordering::Relaxed);
        let phase = trace.frame % 4;
        let (sample, time) = trace.instance_trace.as_ref().map_or_else(
            || (format!("phase-{phase}"), String::new()),
            |run| (format!("frame-{:06}", trace.frame), format!(" elapsed_ms={}", run.start.elapsed().as_millis())),
        );
        let _ = std::fs::write(
            dir.join(format!("{sample}.txt")),
            format!(
                "frame={}{time} patched_resource_map_count={:x?} crop={},{},{},{}\n{}\n",
                trace.frame,
                trace.patches,
                trace.region.left,
                trace.region.top,
                trace.region.right,
                trace.region.bottom,
                trace.events.join("\n")
            ),
        );
        for capture in trace.images.drain(..) {
            if let Ok(bytes) =
                crate::probes::static_capture::read_staging(trace.context.0, capture.stage.0, &capture.desc)
            {
                let kind = if capture.depth { "depth" } else { "color" };
                let _ = std::fs::write(
                    dir.join(if capture.event == SCENE_COLOR_EVENT {
                        format!("{sample}-scene-{}.bin", capture.desc.format)
                    } else {
                        format!("{sample}-event-{:04}-{kind}-{}.bin", capture.event, capture.desc.format)
                    }),
                    bytes,
                );
            }
        }
        for inputs in trace.inputs.drain(..) {
            save_inputs(dir, trace.context.0, &sample, inputs);
        }
        if let Some(foliage) = trace.foliage.as_mut() {
            foliage.save(trace.context.0, dir, &sample);
        }
        trace.depth_images = 0;
        trace.events.clear();
        trace.patches.clear();
        let complete = if let Some(run) = trace.instance_trace.as_mut() {
            run.remaining -= 1;
            run.skipped = run.stride - 1;
            run.remaining == 0
        } else {
            trace.geometry.as_ref().is_some_and(|g| g.discover)
                || dir.join(format!("phase-{}.txt", (phase + 1) % 4)).exists()
        };
        if complete {
            COMPLETED.store(true, Ordering::Relaxed);
            let message = if trace.instance_trace.is_some() { "instance trace complete\n" }
                else if trace.geometry.as_ref().is_some_and(|g| g.discover) { "draw census complete\n" }
                else { "4 traced frames\n" };
            let _ = std::fs::write(dir.join("done"), message);
            *guard = None;
            return;
        }
        if trace.instance_trace.as_ref().is_some_and(|run| run.skipped != 0) { return; }
        trace.frame = upcoming_frame();
        ACTIVE.store(true, Ordering::Relaxed);
        return;
    }
    let Ok(input) = std::fs::read_to_string(dir.join("trace-crop")) else {
        return;
    };
    let crop: Vec<u32> = input
        .split_whitespace()
        .filter_map(|value| value.parse().ok())
        .collect();
    let [left, top, right, bottom] = crop.as_slice() else {
        return;
    };
    let geometry = geometry_enabled();
    let (width, height) = if geometry { (2560, 1440) } else { (1280, 720) };
    let draw_counts: HashSet<usize> = std::fs::read_to_string(dir.join("trace-geometry")).unwrap_or_default()
        .split_whitespace().filter_map(|value| value.parse().ok()).collect();
    let trace_skinned = geometry && dir.join("trace-skinned").is_file();
    let vertex_hashes: HashSet<u64> = std::fs::read_to_string(dir.join("trace-vs")).unwrap_or_default()
        .split_whitespace().filter_map(|hash| u64::from_str_radix(hash, 16).ok()).collect();
    let instance_trace = if let Ok(input) = std::fs::read_to_string(dir.join("trace-instance")) {
        let mut values = input.split_whitespace().map(str::parse::<u32>);
        let (Some(Ok(remaining @ 1..=64)), Some(Ok(stride @ 1..=120)), None) =
            (values.next(), values.next(), values.next()) else { return };
        if !geometry || vertex_hashes.is_empty() || draw_counts.is_empty() { return; }
        Some(InstanceTrace { remaining, stride, skipped: 0, start: Instant::now() })
    } else {
        None
    };
    // A filtered character trace can cover a whole standing model without
    // taking large snapshots of every skinned draw in the scene.
    let crop_limit = if trace_skinned && !draw_counts.is_empty() { 640 } else { 160 };
    if left >= right
        || top >= bottom
        || *right > width
        || *bottom > height
        || right - left > crop_limit
        || bottom - top > crop_limit
    {
        return;
    }
    let (device, ctx) = device_and_context(swapchain);
    if ctx.is_null() || device.is_null() {
        return;
    }
    if geometry || dir.join("trace-native").is_file() {
        trace_native_draws(ctx);
    }
    let leaf_split = vertex_hashes.len() == 1 && vertex_hashes.contains(&0x14045b49774336b0)
        && dir.join("trace-leaf-split").is_file();
    *guard = Some(Trace {
        context: SyncPtr(ctx),
        device: SyncPtr(device),
        region: Region {
            left: *left,
            top: *top,
            front: 0,
            right: *right,
            bottom: *bottom,
            back: 1,
        },
        patches: Vec::new(),
        events: Vec::new(),
        images: Vec::new(),
        frame: upcoming_frame(),
        depth_images: 0,
        inputs: Vec::new(),
        geometry: geometry.then(|| GeometryTrace {
            width,
            height,
            draw_counts,
            seen_passes: HashSet::new(),
            paired_from_event: std::fs::read_to_string(dir.join("trace-start-event"))
                .ok().and_then(|text| text.trim().parse().ok()),
            trace_skinned,
            saved_skinned_shaders: HashSet::new(),
            vertex_hashes,
            shader_matches: HashMap::new(),
            discover: dir.join("trace-discover").is_file(),
        }),
        instance_trace,
        foliage_enabled: dir.join("trace-foliage-replay").is_file(),
        leaf_split,
        scene_color_enabled: dir.join("trace-scene-color").is_file(),
        foliage_event: None,
        foliage: None,
    });
    ACTIVE.store(true, Ordering::Relaxed);
}
