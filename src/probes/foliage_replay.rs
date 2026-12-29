//! Capture native wind-foliage vertex shader clip positions through stream output.
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use crate::d3d::{BufferDesc, CreateBufferFn, GetShaderFn, GetTopologyFn, GetVbFn, SetShaderFn, VsCbFn};
use crate::resolve::taa::*;

pub(crate) type Draw = unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32);

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) struct DrawArgs {
    pub count: u32,
    pub instances: u32,
    pub start: u32,
    pub base: i32,
    pub first: u32,
}

#[repr(C)]
struct StreamEntry {
    stream: u32,
    semantic: *const u8,
    index: u32,
    start: u8,
    components: u8,
    slot: u8,
}

pub(crate) struct Replay {
    shader: OwnedRef,
    output: [OwnedRef; 2],
    prior: [OwnedRef; 2],
    stages: Option<[OwnedRef; 3]>,
    args: DrawArgs,
    bytes: usize,
    previous_frame: Option<u32>,
    pending: Option<(usize, bool)>,
    leaf: Option<LeafInputs>,
    reuse_previous_output: bool,
}

const LEAF_CB_BYTES: usize = 896;
const LEAF_GROUPS: [(&str, &[(usize, usize)]); 4] = [
    ("prior-leaf-origin", &[(38 * 16, 12)]),
    ("prior-leaf-amplitude", &[(38 * 16 + 12, 4)]),
    ("prior-leaf-direction", &[(40 * 16, 12)]),
    ("prior-leaf-inputs", &[(38 * 16, 16), (40 * 16, 12)]),
];

struct LeafInputs {
    attributes: AttributeCapture,
    readback: OwnedRef,
    slot: OwnedRef,
    stages: [OwnedRef; LEAF_GROUPS.len()],
    previous: Option<[u8; LEAF_CB_BYTES]>,
    captured: bool,
    geometry: Option<LeafGeometry>,
    geometry_stages: [OwnedRef; 2],
    geometry_captured: bool,
}

struct AttributeCapture {
    vs: OwnedRef,
    stream: OwnedRef,
    output: OwnedRef,
    readback: OwnedRef,
    bytes: usize,
    captured: bool,
}

impl AttributeCapture {
    unsafe fn new(device: *mut c_void, vertices: u32) -> Option<Self> {
        let code = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/leaf_input_probe_vs_depth.cso"));
        type CreateVs = unsafe extern "system" fn(*mut c_void, *const u8, usize, *mut c_void, *mut *mut c_void) -> i32;
        type CreateStream = unsafe extern "system" fn(*mut c_void, *const u8, usize, *const StreamEntry, u32, *const u32, u32, u32, *mut c_void, *mut *mut c_void) -> i32;
        let create_vs: CreateVs = std::mem::transmute(*vt(device).add(DEV_CREATE_VS));
        let create_stream: CreateStream = std::mem::transmute(*vt(device).add(14));
        let mut vs = null_mut();
        if create_vs(device, code.as_ptr(), code.len(), null_mut(), &raw mut vs) < 0 || vs.is_null() {
            return None;
        }
        let vs = OwnedRef(vs);
        let entries = [
            StreamEntry { stream: 0, semantic: c"SV_Position".as_ptr().cast(), index: 0, start: 0, components: 4, slot: 0 },
            StreamEntry { stream: 0, semantic: c"TEXCOORD".as_ptr().cast(), index: 0, start: 0, components: 4, slot: 0 },
            StreamEntry { stream: 0, semantic: c"TEXCOORD".as_ptr().cast(), index: 1, start: 0, components: 4, slot: 0 },
            StreamEntry { stream: 0, semantic: c"TEXCOORD".as_ptr().cast(), index: 2, start: 0, components: 4, slot: 0 },
        ];
        let mut stream = null_mut();
        if create_stream(device, code.as_ptr(), code.len(), entries.as_ptr(), 4, &64, 1, u32::MAX, null_mut(), &raw mut stream) < 0 || stream.is_null() {
            return None;
        }
        let stream = OwnedRef(stream);
        let bytes = vertices * 64;
        Some(Self {
            vs, stream, output: make_buffer(device, bytes, 0x11, false)?,
            readback: make_buffer(device, bytes, 0, true)?, bytes: bytes as usize, captured: false,
        })
    }
}

const LEAF_VERTEX_SLOTS: usize = 8;
type SetVb = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32);
type GetIb = unsafe extern "system" fn(*mut c_void, *mut *mut c_void, *mut u32, *mut u32);
type SetIb = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32);

struct GeometryBindings {
    vb: [OwnedRef; LEAF_VERTEX_SLOTS],
    strides: [u32; LEAF_VERTEX_SLOTS],
    offsets: [u32; LEAF_VERTEX_SLOTS],
    ib: OwnedRef,
    index_format: u32,
    index_offset: u32,
}

struct LeafGeometry {
    previous: GeometryBindings,
    sizes: [u32; LEAF_VERTEX_SLOTS],
    index_size: u32,
}

impl GeometryBindings {
    unsafe fn get(ctx: *mut c_void) -> Self {
        let get_vb: GetVbFn = std::mem::transmute(*vt(ctx).add(CTX_IA_GET_VB));
        let get_ib: GetIb = std::mem::transmute(*vt(ctx).add(80));
        let mut vb = [null_mut(); LEAF_VERTEX_SLOTS];
        let mut strides = [0; LEAF_VERTEX_SLOTS];
        let mut offsets = [0; LEAF_VERTEX_SLOTS];
        let (mut ib, mut index_format, mut index_offset) = (null_mut(), 0, 0);
        get_vb(ctx, 0, LEAF_VERTEX_SLOTS as u32, vb.as_mut_ptr(), strides.as_mut_ptr(), offsets.as_mut_ptr());
        get_ib(ctx, &raw mut ib, &raw mut index_format, &raw mut index_offset);
        Self { vb: vb.map(OwnedRef), strides, offsets, ib: OwnedRef(ib), index_format, index_offset }
    }

    unsafe fn bind_vertices(&self, ctx: *mut c_void) {
        let set_vb: SetVb = std::mem::transmute(*vt(ctx).add(CTX_IA_SET_VB));
        let buffers = self.vb.each_ref().map(|buffer| buffer.0);
        set_vb(ctx, 0, LEAF_VERTEX_SLOTS as u32, buffers.as_ptr(), self.strides.as_ptr(), self.offsets.as_ptr());
    }

    unsafe fn bind_indices(&self, ctx: *mut c_void) {
        let set_ib: SetIb = std::mem::transmute(*vt(ctx).add(19));
        set_ib(ctx, self.ib.0, self.index_format, self.index_offset);
    }
}

impl LeafGeometry {
    unsafe fn new(device: *mut c_void, live: &GeometryBindings) -> Option<Self> {
        let sizes = live.vb.each_ref().map(|buffer| {
            if buffer.0.is_null() { 0 } else { buffer_size(buffer.0) }
        });
        let index_size = buffer_size(live.ib.0);
        if sizes.iter().map(|&n| u64::from(n)).sum::<u64>() + u64::from(index_size) > 64 * 1024 * 1024 {
            return None;
        }
        let mut vb = std::array::from_fn(|_| OwnedRef(null_mut()));
        for (saved, size) in vb.iter_mut().zip(sizes) {
            if size != 0 {
                *saved = make_buffer(device, size, 1, false)?;
            }
        }
        let previous = GeometryBindings {
            vb, ib: make_buffer(device, index_size, 2, false)?,
            strides: live.strides, offsets: live.offsets,
            index_format: live.index_format, index_offset: live.index_offset,
        };
        Some(Self { previous, sizes, index_size })
    }

    unsafe fn capture(&mut self, ctx: *mut c_void, live: &GeometryBindings) -> bool {
        if live.ib.0.is_null() || buffer_size(live.ib.0) != self.index_size {
            return false;
        }
        let sizes = live.vb.each_ref().map(|buffer| {
            if buffer.0.is_null() { 0 } else { buffer_size(buffer.0) }
        });
        if sizes != self.sizes {
            return false;
        }
        let copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
        for (saved, original) in self.previous.vb.iter().zip(live.vb.iter()) {
            if !original.0.is_null() {
                copy(ctx, saved.0, original.0);
            }
        }
        copy(ctx, self.previous.ib.0, live.ib.0);
        self.previous.strides = live.strides;
        self.previous.offsets = live.offsets;
        self.previous.index_format = live.index_format;
        self.previous.index_offset = live.index_offset;
        true
    }
}

// The trace owns these references and uses the captured immediate context on
// its render thread, like the other staging resources in roof_trace.
unsafe impl Send for Replay {}

unsafe fn make_buffer(device: *mut c_void, bytes: u32, bind: u32, staging: bool) -> Option<OwnedRef> {
    let create: CreateBufferFn = std::mem::transmute(*vt(device).add(DEV_CREATE_BUFFER));
    let desc = BufferDesc {
        byte_width: bytes, bind_flags: bind,
        usage: if staging { USAGE_STAGING } else { 0 },
        cpu_access_flags: if staging { CPU_ACCESS_READ } else { 0 },
        ..BufferDesc::default()
    };
    let mut buffer = null_mut();
    (create(device, &raw const desc, std::ptr::null(), &raw mut buffer) >= 0 && !buffer.is_null())
        .then(|| OwnedRef(buffer))
}

unsafe fn buffer_size(buffer: *mut c_void) -> u32 {
    let get: unsafe extern "system" fn(*mut c_void, *mut BufferDesc) = std::mem::transmute(*vt(buffer).add(10));
    let mut desc = BufferDesc::default();
    get(buffer, &raw mut desc);
    desc.byte_width
}

impl Replay {
    pub(super) unsafe fn new(device: *mut c_void, ctx: *mut c_void, code: &[u8], args: DrawArgs, constants: &[*mut c_void; 2], split_leaf: bool) -> Option<Self> {
        let mut replay = Self::create(device, code, args, constants, true)?;
        if split_leaf {
            if buffer_size(constants[0]) as usize != LEAF_CB_BYTES {
                return None;
            }
            let bytes = replay.bytes as u32;
            let geometry = GeometryBindings::get(ctx);
            replay.leaf = Some(LeafInputs {
                attributes: AttributeCapture::new(device, bytes / 16)?,
                readback: make_buffer(device, LEAF_CB_BYTES as u32, 0, true)?,
                slot: make_buffer(device, LEAF_CB_BYTES as u32, 4, false)?,
                stages: [
                    make_buffer(device, bytes, 0, true)?,
                    make_buffer(device, bytes, 0, true)?,
                    make_buffer(device, bytes, 0, true)?,
                    make_buffer(device, bytes, 0, true)?,
                ],
                previous: None,
                captured: false,
                geometry: (!geometry.ib.0.is_null()).then(|| LeafGeometry::new(device, &geometry)).flatten(),
                geometry_stages: [make_buffer(device, bytes, 0, true)?, make_buffer(device, bytes, 0, true)?],
                geometry_captured: false,
            });
        }
        Some(replay)
    }

    pub(crate) unsafe fn create(device: *mut c_void, code: &[u8], args: DrawArgs, constants: &[*mut c_void; 2], readback: bool) -> Option<Self> {
        let vertices = args.count.checked_mul(args.instances)?;
        if args.count % 3 != 0 || !(1..=32768).contains(&vertices) || constants.iter().any(|p| p.is_null()) { return None; }
        let bytes = vertices * 16;
        type Create = unsafe extern "system" fn(*mut c_void, *const u8, usize, *const StreamEntry, u32, *const u32, u32, u32, *mut c_void, *mut *mut c_void) -> i32;
        let create: Create = std::mem::transmute(*vt(device).add(14));
        let entry = StreamEntry {stream: 0, semantic: c"SV_Position".as_ptr().cast(), index: 0, start: 0, components: 4, slot: 0};
        let mut shader = null_mut();
        // The API accepts native VS bytecode for streaming its output signature.
        // No stream is sent to the rasterizer, so the game's targets stay intact.
        let hr = create(device, code.as_ptr(), code.len(), &raw const entry, 1, &16u32, 1, u32::MAX, null_mut(), &raw mut shader);
        if hr < 0 || shader.is_null() {
            log::warn!("foliage replay: stream shader creation failed {hr:#x}");
            return None;
        }
        let shader = OwnedRef(shader);
        Some(Self {
            shader, output: [make_buffer(device, bytes, 0x11, false)?, make_buffer(device, bytes, 0x11, false)?],
            prior: [make_buffer(device, buffer_size(constants[0]), 4, false)?, make_buffer(device, buffer_size(constants[1]), 4, false)?],
            stages: if readback { Some([make_buffer(device, bytes, 0, true)?, make_buffer(device, bytes, 0, true)?, make_buffer(device, bytes, 0, true)?]) } else { None },
            args, bytes: bytes as usize, previous_frame: None, pending: None, leaf: None,
            reuse_previous_output: false,
        })
    }

    pub(crate) fn reuse_previous_output(&mut self) {
        self.reuse_previous_output = true;
    }

    pub(crate) unsafe fn draw(&mut self, ctx: *mut c_void, draw: Draw, args: DrawArgs, constants: &[*mut c_void; 2], frame: u32, event: usize) -> Option<([*mut c_void; 2], bool)> {
        if self.args != args || self.pending.is_some() || constants.iter().any(|p| p.is_null()) { return None; }
        if constants.iter().zip(&self.prior).any(|(&a, b)| buffer_size(a) != buffer_size(b.0)) { return None; }
        let vt = vt(ctx);
        let topology: GetTopologyFn = std::mem::transmute(*vt.add(CTX_IA_GET_TOPOLOGY));
        let mut primitive = 0;
        topology(ctx, &raw mut primitive);
        if primitive != 4 { return None; } // triangle list
        let get_gs: GetShaderFn = std::mem::transmute(*vt.add(CTX_GS_GET_SHADER));
        let mut original = null_mut();
        get_gs(ctx, &raw mut original, null_mut(), null_mut());
        let original = OwnedRef(original);
        if !original.0.is_null() { return None; }
        type GetTargets = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void);
        type SetTargets = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *const u32);
        let get_so: GetTargets = std::mem::transmute(*vt.add(93));
        let set_so: SetTargets = std::mem::transmute(*vt.add(37));
        let mut targets = [null_mut(); 4];
        get_so(ctx, 4, targets.as_mut_ptr());
        if targets.map(OwnedRef).iter().any(|p| !p.0.is_null()) { return None; }
        let set_gs: SetShaderFn = std::mem::transmute(*vt.add(CTX_GS_SHADER));
        let set_vs_cb: VsCbFn = std::mem::transmute(*vt.add(CTX_VS_CB));
        let copy: CopyResourceFn = std::mem::transmute(*vt.add(CTX_COPY_RESOURCE));
        let consecutive = self.previous_frame.is_some_and(|f| f.wrapping_add(1) == frame);
        if consecutive && self.reuse_previous_output {
            copy(ctx, self.output[1].0, self.output[0].0);
        }
        if let Some(leaf) = self.leaf.as_mut() {
            let attrs = &mut leaf.attributes;
            let get_vs: GetShaderFn = std::mem::transmute(*vt.add(CTX_VS_GET_SHADER));
            let set_vs: SetShaderFn = std::mem::transmute(*vt.add(CTX_VS_SHADER));
            let mut original_vs = null_mut();
            get_vs(ctx, &raw mut original_vs, null_mut(), null_mut());
            let original_vs = OwnedRef(original_vs);
            set_vs(ctx, attrs.vs.0, std::ptr::null(), 0);
            set_gs(ctx, attrs.stream.0, std::ptr::null(), 0);
            set_so(ctx, 1, &attrs.output.0, &0);
            draw(ctx, args.count, args.instances, args.start, args.base, args.first);
            set_so(ctx, 0, std::ptr::null(), std::ptr::null());
            set_vs(ctx, original_vs.0, std::ptr::null(), 0);
            copy(ctx, attrs.readback.0, attrs.output.0);
            attrs.captured = true;
        }
        set_gs(ctx, self.shader.0, std::ptr::null(), 0);
        if let Some(leaf) = self.leaf.as_mut() {
            // Run the selective substitutions before the common passes so the
            // ordinary prior-frame output buffer still has its usual contents.
            leaf.captured = false;
            copy(ctx, leaf.readback.0, constants[0]);
            let current = with_readback(ctx, leaf.readback.0, LEAF_CB_BYTES, |data| {
                let mut bytes = [0; LEAF_CB_BYTES];
                bytes.copy_from_slice(data);
                bytes
            });
            if let (true, Some(current), Some(previous)) = (consecutive, current, leaf.previous) {
                type Update = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const c_void, *const u8, u32, u32);
                let update: Update = std::mem::transmute(*vt.add(48));
                for (stage, (_, ranges)) in leaf.stages.iter().zip(LEAF_GROUPS) {
                    let mut inputs = current;
                    for &(start, len) in ranges {
                        inputs[start..start + len].copy_from_slice(&previous[start..start + len]);
                    }
                    update(ctx, leaf.slot.0, 0, std::ptr::null(), inputs.as_ptr(), 0, 0);
                    set_vs_cb(ctx, 1, 1, &leaf.slot.0);
                    set_so(ctx, 1, &self.output[1].0, &0);
                    draw(ctx, args.count, args.instances, args.start, args.base, args.first);
                    set_so(ctx, 0, std::ptr::null(), std::ptr::null());
                    copy(ctx, stage.0, self.output[1].0);
                }
                set_vs_cb(ctx, 1, 1, &constants[0]);
                leaf.captured = true;
            }
            leaf.previous = current;
            leaf.geometry_captured = false;
            if let Some(geometry) = leaf.geometry.as_mut() {
                let live = GeometryBindings::get(ctx);
                if consecutive {
                    let bind: [unsafe fn(&GeometryBindings, *mut c_void); 2] =
                        [GeometryBindings::bind_vertices, GeometryBindings::bind_indices];
                    for (stage, bind) in leaf.geometry_stages.iter().zip(bind) {
                        bind(&geometry.previous, ctx);
                        set_so(ctx, 1, &self.output[1].0, &0);
                        draw(ctx, args.count, args.instances, args.start, args.base, args.first);
                        set_so(ctx, 0, std::ptr::null(), std::ptr::null());
                        copy(ctx, stage.0, self.output[1].0);
                        bind(&live, ctx);
                    }
                    leaf.geometry_captured = true;
                }
                if !geometry.capture(ctx, &live) {
                    leaf.geometry = None;
                }
            }
        }
        let passes: &[usize] = if !consecutive || self.reuse_previous_output { &[0] } else if self.stages.is_some() { &[0, 1, 2] } else { &[0, 2] };
        for &pass in passes {
            if pass == 1 { set_vs_cb(ctx, 2, 1, &self.prior[1].0); }
            if pass == 2 { set_vs_cb(ctx, 1, 2, [self.prior[0].0, self.prior[1].0].as_ptr()); }
            let output = self.output[usize::from(pass > 0)].0;
            set_so(ctx, 1, &output, &0);
            draw(ctx, args.count, args.instances, args.start, args.base, args.first);
            set_so(ctx, 0, std::ptr::null(), std::ptr::null());
            if let Some(stages) = &self.stages { copy(ctx, stages[pass].0, output); }
        }
        set_gs(ctx, null_mut(), std::ptr::null(), 0);
        if !self.reuse_previous_output {
            if consecutive { set_vs_cb(ctx, 1, 2, constants.as_ptr()); }
            for (buffer, source) in self.prior.iter().zip(constants) { copy(ctx, buffer.0, *source); }
        }
        self.previous_frame = Some(frame);
        if self.stages.is_some() { self.pending = Some((event, consecutive)); }
        Some(([self.output[0].0, self.output[usize::from(consecutive)].0], consecutive))
    }

    pub(super) unsafe fn save(&mut self, ctx: *mut c_void, dir: &Path, sample: &str) {
        let Some((event, consecutive)) = self.pending.take() else { return; };
        let Some(stages) = &self.stages else { return; };
        let save = |stage: &OwnedRef, name: &str| {
            let _ = with_readback(ctx, stage.0, self.bytes, |data| {
                let _ = std::fs::write(dir.join(format!("{sample}-event-{event:04}-clip-{name}.bin")), data);
            });
        };
        for (stage, name) in stages.iter().zip(["current", "prior-wind", "prior-frame"]).take(if consecutive { 3 } else { 1 }) {
            save(stage, name);
        }
        if let Some(leaf) = self.leaf.as_ref().filter(|leaf| leaf.attributes.captured) {
            let attrs = &leaf.attributes;
            let _ = with_readback(ctx, attrs.readback.0, attrs.bytes, |data| {
                let _ = std::fs::write(dir.join(format!("{sample}-event-{event:04}-attributes.bin")), data);
            });
        }
        if let Some(leaf) = self.leaf.as_ref().filter(|leaf| leaf.captured) {
            for (stage, (name, _)) in leaf.stages.iter().zip(LEAF_GROUPS) {
                save(stage, name);
            }
            if leaf.geometry_captured {
                for (stage, name) in leaf.geometry_stages.iter().zip(["prior-leaf-vertices", "prior-leaf-indices"]) {
                    save(stage, name);
                }
            }
        }
    }
}

unsafe fn with_readback<T>(ctx: *mut c_void, buffer: *mut c_void, size: usize, read: impl FnOnce(&[u8]) -> T) -> Option<T> {
    let map: MapFn = std::mem::transmute(*vt(ctx).add(CTX_MAP));
    let unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(CTX_UNMAP));
    let mut mapped: MappedSubresource = std::mem::zeroed();
    if map(ctx, buffer, 0, MAP_READ, 0, &raw mut mapped) < 0 {
        return None;
    }
    let result = (!mapped.data.is_null()).then(|| read(std::slice::from_raw_parts(mapped.data.cast(), size)));
    unmap(ctx, buffer, 0);
    result
}
