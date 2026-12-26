//! Capture the identified reflex material's color contribution for a paired resolve.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::{Mutex, OnceLock};
use crate::d3d::{GetShaderFn, PsSrvSetFn};

const RIM_PS: u64 = 0x2397d27fde20d33d;
const RIM_VS: u64 = 0xd75f2e75490bbc23;
const GLASS_PS: u64 = 0x40d733f409eb88bb;
const GLASS_VS: u64 = 0x985261cc30dcd0da;
const WIDTH: u32 = 2560;
const HEIGHT: u32 = 1440;
const AGES: usize = 4;
static ENABLED: OnceLock<bool> = OnceLock::new();
static SHADERS: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
static STORAGE: Mutex<Option<Storage>> = Mutex::new(None);

struct Storage {
    ctx: SyncPtr,
    texture: OwnedRef,
    srv: OwnedRef,
    attempted: Option<u32>,
    rectangular_source: Option<OwnedRef>,
    complete: [Option<u32>; AGES],
}

// The texture and view own their references. All GPU calls run on the context
// thread, and this lock serializes draw callbacks and resolve access.
unsafe impl Send for Storage {}

pub(crate) struct Draw {
    source: OwnedRef,
    present: u32,
}

pub(crate) fn enabled() -> bool {
    *ENABLED.get_or_init(|| std::env::var("FC3_TAA_SIGHT_PROBE").as_deref() == Ok("1"))
}

pub(crate) fn record_vertex_shader(shader: usize, bytecode: &[u8]) {
    if !enabled() {
        return;
    }
    let hash = bytecode.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    let mut shaders = SHADERS.lock().unwrap();
    shaders.retain(|(ptr, _)| *ptr != shader);
    if matches!(hash, RIM_VS | GLASS_VS) {
        shaders.push((shader, hash));
    }
}

unsafe fn allocate(ctx: *mut c_void) -> Option<Storage> {
    type GetDevice = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
    let get_dev: GetDevice = std::mem::transmute(*vt(ctx).add(3));
    let mut dev = std::ptr::null_mut();
    get_dev(ctx, &raw mut dev);
    let _dev_ref = OwnedRef(dev);
    if dev.is_null() {
        return None;
    }
    let texture_desc = Tex2DDesc {
        width: WIDTH, height: HEIGHT, mip_levels: 1, array_size: (AGES * 2) as u32,
        format: 9, sample_count: 1, bind_flags: BIND_SHADER_RESOURCE, ..Tex2DDesc::default()
    };
    let create: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let mut texture = std::ptr::null_mut();
    let hr = create(dev, &texture_desc, std::ptr::null(), &raw mut texture);
    let texture = OwnedRef(texture);
    if hr < 0 || texture.0.is_null() {
        return None;
    }
    // Legacy D3D11_SHADER_RESOURCE_VIEW_DESC starts its union at byte 8.
    // For TEXTURE2DARRAY the union holds mip offset/count, then slice offset/count.
    let view_desc = SrvDesc {
        format: 10, view_dimension: 5, most_detailed_mip: 0, mip_levels: 1,
        resource_min_lod_clamp: 0, tail: [(AGES * 2) as u32, 0, 0, 0],
    };
    let create_view: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let mut srv = std::ptr::null_mut();
    let hr = create_view(dev, texture.0, &view_desc, &raw mut srv);
    let srv = OwnedRef(srv);
    if hr < 0 || srv.0.is_null() {
        log::warn!("[sight] could not create paired HDR SRV hr={hr:#x}");
        return None;
    }
    Some(Storage {
        ctx: SyncPtr(ctx), texture, srv, attempted: None, rectangular_source: None,
        complete: [None; AGES],
    })
}

unsafe fn copy(ctx: *mut c_void, storage: &Storage, source: *mut c_void, present: u32, after: bool) {
    type CopyRegion = unsafe extern "system" fn(
        *mut c_void, *mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const c_void,
    );
    let func: CopyRegion = std::mem::transmute(*vt(ctx).add(46));
    let slice = (present % AGES as u32) * 2 + u32::from(after);
    func(ctx, storage.texture.0, slice, 0, 0, 0, source, 0, std::ptr::null());
}

pub(crate) unsafe fn before(ctx: *mut c_void, count: u32, start: u32, base: i32) -> Option<Draw> {
    let (ps, vertex_hash) = match (count, start, base) {
        (192, _, _) | (168, 0, 0) => (RIM_PS, RIM_VS),
        (186, 3330, 0) => (GLASS_PS, GLASS_VS),
        _ => return None,
    };
    if !enabled() {
        return None;
    }
    let present = crate::resolve::ui_boundary::pending_present(ctx)?;
    if crate::resolve::ui_boundary::pixel_shader(ctx) != ps {
        return None;
    }
    let get_vs: GetShaderFn = std::mem::transmute(*vt(ctx).add(CTX_VS_GET_SHADER));
    let mut vs = std::ptr::null_mut();
    get_vs(ctx, &raw mut vs, std::ptr::null_mut(), std::ptr::null_mut());
    let vs = OwnedRef(vs);
    if !SHADERS.lock().unwrap().contains(&(vs.0 as usize, vertex_hash)) {
        return None;
    }
    let get_rt: GetOmRtFn = std::mem::transmute(*vt(ctx).add(CTX_OM_GET_RT));
    let mut rtv = std::ptr::null_mut();
    get_rt(ctx, 1, &raw mut rtv, std::ptr::null_mut());
    let rtv = OwnedRef(rtv);
    let source = crate::probes::roof_trace::resource(rtv.0);
    let desc = crate::probes::roof_trace::describe_texture(source.0)?;
    if (desc.width, desc.height, desc.format, desc.sample_count, desc.array_size) != (WIDTH, HEIGHT, 9, 1, 1) {
        return None;
    }
    let mut slot = STORAGE.lock().unwrap();
    if count == 186 && slot.as_ref().is_none_or(|state| state.ctx.0 != ctx || state.attempted != Some(present)) {
        return None;
    }
    if slot.as_ref().is_none_or(|state| state.ctx.0 != ctx) {
        *slot = allocate(ctx);
    }
    let storage = slot.as_mut()?;
    let age = present as usize % AGES;
    if count == 186 {
        let first_source = storage.rectangular_source.take();
        storage.complete[age] = None;
        // The rectangular sequence starts at the rim and ends at the glass draw.
        // The intervening edge draw shares this HDR target and is part of the mask.
        if first_source.is_some_and(|first| first.0 == source.0) {
            return Some(Draw { source, present });
        }
        return None;
    }
    if storage.attempted == Some(present) {
        storage.complete[age] = None;
        storage.rectangular_source = None;
        return None;
    }
    storage.attempted = Some(present);
    storage.complete[age] = None;
    copy(ctx, storage, source.0, present, false);
    if count == 168 {
        storage.rectangular_source = Some(source);
        return None;
    }
    storage.rectangular_source = None;
    Some(Draw { source, present })
}

pub(crate) unsafe fn after(ctx: *mut c_void, draw: Draw) {
    let mut slot = STORAGE.lock().unwrap();
    if let Some(storage) = slot.as_mut().filter(|state| state.ctx.0 == ctx) {
        copy(ctx, storage, draw.source.0, draw.present, true);
        storage.complete[draw.present as usize % AGES] = Some(draw.present);
    }
}

pub(crate) fn slices(ctx: *mut c_void, present: u32) -> [f32; AGES] {
    if !enabled() {
        return [-1.0; AGES];
    }
    let slot = STORAGE.lock().unwrap();
    std::array::from_fn(|age| {
        let age_present = present.wrapping_sub(age as u32);
        let index = age_present as usize % AGES;
        if slot.as_ref().is_some_and(|storage| storage.ctx.0 == ctx
            && storage.complete[index] == Some(age_present))
        {
            (index * 2) as f32
        } else {
            -1.0
        }
    })
}

pub(crate) unsafe fn bind(ctx: *mut c_void) {
    let slot = STORAGE.lock().unwrap();
    let srv = slot.as_ref().filter(|storage| storage.ctx.0 == ctx)
        .map_or(std::ptr::null_mut(), |storage| storage.srv.0);
    let set_srv: PsSrvSetFn = std::mem::transmute(*vt(ctx).add(CTX_PS_SRV));
    set_srv(ctx, 13, 1, &srv);
}
