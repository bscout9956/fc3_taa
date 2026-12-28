//! Capture the native palm vertex shader's clip positions through stream output.
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use crate::d3d::{BufferDesc, CreateBufferFn, GetShaderFn, GetTopologyFn, SetShaderFn, VsCbFn};
use crate::resolve::taa::*;

pub(super) type Draw = unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct DrawArgs {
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

pub(super) struct Replay {
    shader: OwnedRef,
    output: OwnedRef,
    prior: [OwnedRef; 2],
    stages: [OwnedRef; 3],
    args: DrawArgs,
    bytes: usize,
    previous_frame: Option<u32>,
    pending: Option<(usize, bool)>,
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
    pub(super) unsafe fn new(device: *mut c_void, code: &[u8], args: DrawArgs, constants: &[*mut c_void; 2]) -> Option<Self> {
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
            log::warn!("palm replay: stream shader creation failed {hr:#x}");
            return None;
        }
        let shader = OwnedRef(shader);
        Some(Self {
            shader, output: make_buffer(device, bytes, 0x10, false)?,
            prior: [make_buffer(device, buffer_size(constants[0]), 4, false)?, make_buffer(device, buffer_size(constants[1]), 4, false)?],
            stages: [make_buffer(device, bytes, 0, true)?, make_buffer(device, bytes, 0, true)?, make_buffer(device, bytes, 0, true)?],
            args, bytes: bytes as usize, previous_frame: None, pending: None,
        })
    }

    pub(super) unsafe fn draw(&mut self, ctx: *mut c_void, draw: Draw, args: DrawArgs, constants: &[*mut c_void; 2], frame: u32, event: usize) {
        if self.args != args || self.pending.is_some() || constants.iter().any(|p| p.is_null()) { return; }
        if constants.iter().zip(&self.prior).any(|(&a, b)| buffer_size(a) != buffer_size(b.0)) { return; }
        let vt = vt(ctx);
        let topology: GetTopologyFn = std::mem::transmute(*vt.add(CTX_IA_GET_TOPOLOGY));
        let mut primitive = 0;
        topology(ctx, &raw mut primitive);
        if primitive != 4 { return; } // triangle list
        let get_gs: GetShaderFn = std::mem::transmute(*vt.add(CTX_GS_GET_SHADER));
        let mut original = null_mut();
        get_gs(ctx, &raw mut original, null_mut(), null_mut());
        let original = OwnedRef(original);
        if !original.0.is_null() { return; }
        type GetTargets = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void);
        type SetTargets = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *const u32);
        let get_so: GetTargets = std::mem::transmute(*vt.add(93));
        let set_so: SetTargets = std::mem::transmute(*vt.add(37));
        let mut targets = [null_mut(); 4];
        get_so(ctx, 4, targets.as_mut_ptr());
        if targets.map(OwnedRef).iter().any(|p| !p.0.is_null()) { return; }
        let set_gs: SetShaderFn = std::mem::transmute(*vt.add(CTX_GS_SHADER));
        let set_vs_cb: VsCbFn = std::mem::transmute(*vt.add(CTX_VS_CB));
        let copy: CopyResourceFn = std::mem::transmute(*vt.add(CTX_COPY_RESOURCE));
        let consecutive = self.previous_frame.is_some_and(|f| f.wrapping_add(1) == frame);
        set_gs(ctx, self.shader.0, std::ptr::null(), 0);
        for pass in 0..if consecutive { 3 } else { 1 } {
            if pass == 1 { set_vs_cb(ctx, 2, 1, &self.prior[1].0); }
            if pass == 2 { set_vs_cb(ctx, 1, 1, &self.prior[0].0); }
            set_so(ctx, 1, &self.output.0, &0);
            draw(ctx, args.count, args.instances, args.start, args.base, args.first);
            set_so(ctx, 0, std::ptr::null(), std::ptr::null());
            copy(ctx, self.stages[pass].0, self.output.0);
        }
        set_gs(ctx, null_mut(), std::ptr::null(), 0);
        if consecutive { set_vs_cb(ctx, 1, 2, constants.as_ptr()); }
        for (buffer, source) in self.prior.iter().zip(constants) { copy(ctx, buffer.0, *source); }
        self.previous_frame = Some(frame);
        self.pending = Some((event, consecutive));
    }

    pub(super) unsafe fn save(&mut self, ctx: *mut c_void, dir: &Path, sample: &str) {
        let Some((event, consecutive)) = self.pending.take() else { return; };
        let map: MapFn = std::mem::transmute(*vt(ctx).add(CTX_MAP));
        let unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(CTX_UNMAP));
        for (stage, name) in self.stages.iter().zip(["current", "prior-wind", "prior-frame"]).take(if consecutive { 3 } else { 1 }) {
            let mut mapped: MappedSubresource = std::mem::zeroed();
            if map(ctx, stage.0, 0, MAP_READ, 0, (&raw mut mapped).cast()) < 0 { continue; }
            if !mapped.data.is_null() {
                let data = std::slice::from_raw_parts(mapped.data.cast::<u8>(), self.bytes);
                let _ = std::fs::write(dir.join(format!("{sample}-event-{event:04}-clip-{name}.bin")), data);
            }
            unmap(ctx, stage.0, 0);
        }
    }
}
