//! Opt-in, four-frame trace of one small color crop and outgoing depth targets.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};
use crate::HRESULT;
use crate::d3d::{BufferDesc, CreateBufferFn, CreateShaderFn, GetShaderFn, PsSrvFn, VsCbFn};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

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
        || crate::vectors::viewmodel_vectors::enabled()) {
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
        crate::probes::sight_probe::record_vertex_shader(*shader as usize, code);
        if directory().is_some_and(|dir| dir.join("trace-vertex").is_file()) {
            let mut saved = VERTEX_SHADERS.get_or_init(Mutex::default).lock().unwrap();
            if saved.len() < 4096 {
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
    render_event_inner(ctx, "native-indexed-before", count as usize, Some((start, base)));
    crate::vectors::viewmodel_vectors::draw(ctx, draw, count, start, base);
    let sight = crate::probes::sight_probe::before(ctx, count, start, base);
    draw(ctx, count, start, base);
    if let Some(sight) = sight {
        crate::probes::sight_probe::after(ctx, sight);
    }
    render_event_inner(ctx, "native-indexed-after", count as usize, Some((start, base)));
}
trace_draw!(instanced, INLINE_INSTANCED, "native-instanced", instances: u32, start: u32, first_instance: u32);
trace_draw!(indexed_instanced, INLINE_INDEXED_INSTANCED, "native-indexed-instanced", instances: u32, start: u32, base: i32, first_instance: u32);

pub(crate) unsafe fn install_indexed_draw(ctx: *mut c_void) {
    install_draw(ctx, 12, "DrawIndexed", indexed as *mut c_void, &INLINE_INDEXED);
}

unsafe fn install_draw(ctx: *mut c_void, slot: usize, label: &str, hook: *mut c_void, original: &AtomicPtr<c_void>) {
    let entry = *vt(ctx).add(slot);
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
}

struct GeometryTrace {
    width: u32,
    height: u32,
    draw_counts: HashSet<usize>,
    seen_passes: HashSet<(usize, [usize; 8], usize)>,
    paired_from_event: Option<usize>,
    trace_skinned: bool,
    saved_skinned_shaders: HashSet<usize>,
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
            });
        }
    }
    trace.inputs.push(inputs);
}

unsafe fn save_inputs(dir: &std::path::Path, ctx: *mut c_void, phase: u32, inputs: DrawInputs) {
    let stem = format!("phase-{phase}-event-{:04}", inputs.event);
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
            (&raw mut mapped).cast(),
        ) < 0
        {
            continue;
        }
        if !mapped.data.is_null() {
            let data = std::slice::from_raw_parts(mapped.data.cast::<u8>(), buffer.size);
            let _ = std::fs::write(dir.join(format!("{stem}-cb{}.bin", buffer.slot)), data);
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
    if !trace.seen_passes.insert((ps.0 as usize, targets_key, depth as usize)) {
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
        type CopyRegion = unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            u32,
            u32,
            u32,
            u32,
            *mut c_void,
            u32,
            *const Region,
        );
        let copy: CopyRegion = std::mem::transmute(*vt(ctx).add(46));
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
    render_event_inner(ctx, kind, detail, None);
}

unsafe fn render_event_inner(ctx: *mut c_void, kind: &str, detail: usize, indexed_range: Option<(u32, i32)>) {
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
        && indexed_range.is_some() && !dsv.0.is_null() && !buffers[3].0.is_null()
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
    let skip_snapshot = trace.geometry.as_ref().is_some_and(|g| {
        if g.trace_skinned {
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
        |g| kind.ends_with("-before") && if g.trace_skinned {
            skinned_candidate && (g.draw_counts.is_empty() || g.draw_counts.contains(&detail))
        } else {
            g.draw_counts.contains(&detail)
        },
    );
    if capture_inputs && !dsv.0.is_null() {
        vertex_inputs(trace, index, shader.0, &buffers);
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
    trace.events.push(format!("{index} {kind} detail={detail:x} ctx={ctx:p} color={:p} format={format:?} dsv={:p} depth={:p} depth_format={depth_format:?} vs={:p} vs_cb={bound}{range}{pass}", color.0, dsv.0, depth.0, shader.0));
}

pub(crate) unsafe fn on_present(swapchain: *mut c_void) {
    let Some(dir) = directory() else {
        return;
    };
    if COMPLETED.load(Ordering::Relaxed) {
        return;
    }
    let mut guard = TRACE.lock().unwrap();
    if let Some(trace) = guard.as_mut() {
        ACTIVE.store(false, Ordering::Relaxed);
        let phase = trace.frame % 4;
        let _ = std::fs::write(
            dir.join(format!("phase-{phase}.txt")),
            format!(
                "frame={} patched_resource_map_count={:x?} crop={},{},{},{}\n{}\n",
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
                    dir.join(format!(
                        "phase-{phase}-event-{:04}-{kind}-{}.bin",
                        capture.event, capture.desc.format
                    )),
                    bytes,
                );
            }
        }
        for inputs in trace.inputs.drain(..) {
            save_inputs(dir, trace.context.0, phase, inputs);
        }
        trace.depth_images = 0;
        trace.events.clear();
        trace.patches.clear();
        if dir.join(format!("phase-{}.txt", (phase + 1) % 4)).exists() {
            COMPLETED.store(true, Ordering::Relaxed);
            let _ = std::fs::write(dir.join("done"), "4 traced frames\n");
            *guard = None;
            return;
        }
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
        }),
    });
    ACTIVE.store(true, Ordering::Relaxed);
}
