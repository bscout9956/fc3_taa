//! Opt-in, four-frame trace of one small color crop and outgoing depth targets.
use super::*;
use std::collections::HashMap;
use std::path::PathBuf;

static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static TRACE: Mutex<Option<Trace>> = Mutex::new(None);
static COMPLETED: AtomicBool = AtomicBool::new(false);
static VERTEX_SHADERS: OnceLock<Mutex<HashMap<usize, Vec<u8>>>> = OnceLock::new();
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

pub(crate) unsafe fn install_vertex_capture(device: *mut c_void) {
    let Some(dir) = directory() else { return };
    if dir.join("trace-vertex").is_file() && !device.is_null() {
        crate::hooks::hook_slot(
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
        let mut saved = VERTEX_SHADERS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        if saved.len() < 4096 {
            saved.insert(
                *shader as usize,
                std::slice::from_raw_parts(code, size).to_vec(),
            );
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
trace_draw!(indexed, INLINE_INDEXED, "native-indexed", start: u32, base: i32);
trace_draw!(instanced, INLINE_INSTANCED, "native-instanced", instances: u32, start: u32, first_instance: u32);
trace_draw!(indexed_instanced, INLINE_INDEXED_INSTANCED, "native-indexed-instanced", instances: u32, start: u32, base: i32, first_instance: u32);

unsafe fn trace_native_draws(ctx: *mut c_void) {
    for (slot, label, thunk, original) in [
        (12, "DrawIndexed", indexed as *mut c_void, &INLINE_INDEXED),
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
        let entry = *vt(ctx).add(slot);
        if original.load(Ordering::Relaxed).is_null() && crate::region_readable(entry as usize, 5) {
            let trampoline = crate::dxgi_patch::patch_export("roof trace", label, entry, thunk);
            if !trampoline.is_null() {
                original.store(trampoline, Ordering::Release);
            }
        }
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

unsafe fn resource(view: *mut c_void) -> OwnedRef {
    if view.is_null() {
        return OwnedRef(view);
    }
    let get: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(*vt(view).add(DSV_GET_RESOURCE));
    let mut value = std::ptr::null_mut();
    get(view, &raw mut value);
    OwnedRef(value)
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
    if (desc.width, desc.height, desc.sample_count, desc.array_size) != (1280, 720, 1, 1) {
        return Some(desc.format);
    }
    let format = desc.format;
    let allowed = if depth {
        trace.depth_images < 12 && matches!(format, 39 | 40 | 41 | 44 | 45 | 46)
    } else {
        trace.images.len() < 1050
            && matches!(format, 24 | 26 | 27 | 28 | 29 | 87 | 88 | 90 | 91 | 93)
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
    if motion_grid::requested() {
        frame
    } else {
        frame.wrapping_add(1)
    }
}

pub(crate) unsafe fn render_event(ctx: *mut c_void, kind: &str, detail: usize) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut guard = TRACE.lock().unwrap();
    let Some(trace) = guard.as_mut() else { return };
    if trace.events.len() >= 3500 {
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
    let mut rtv = std::ptr::null_mut();
    let mut dsv = std::ptr::null_mut();
    get_rt(ctx, 1, &raw mut rtv, &raw mut dsv);
    let rtv = OwnedRef(rtv);
    let dsv = OwnedRef(dsv);
    let color = resource(rtv.0);
    let depth = resource(dsv.0);
    let native = !INLINE_INDEXED.load(Ordering::Relaxed).is_null();
    let format = if color.0.is_null() || (native && kind == "ps-cb") {
        None
    } else {
        snapshot(trace, color.0, index, false)
    };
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
    if detail == 480 && kind == "native-indexed-before" && !dsv.0.is_null() {
        vertex_inputs(trace, index, shader.0, &buffers);
    }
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
    trace.events.push(format!("{index} {kind} detail={detail:x} ctx={ctx:p} color={:p} format={format:?} dsv={:p} depth={:p} depth_format={depth_format:?} vs={:p} vs_cb={bound}", color.0, dsv.0, depth.0, shader.0));
}

pub(super) unsafe fn on_present(swapchain: *mut c_void) {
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
                static_capture::read_staging(trace.context.0, capture.stage.0, &capture.desc)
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
    if left >= right
        || top >= bottom
        || *right > 1280
        || *bottom > 720
        || right - left > 160
        || bottom - top > 160
    {
        return;
    }
    let (device, ctx) = device_and_context(swapchain);
    if ctx.is_null() || device.is_null() {
        return;
    }
    if dir.join("trace-native").is_file() {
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
    });
    ACTIVE.store(true, Ordering::Relaxed);
}
