//! Diagnostic draw using the shipping classifier and the bindings of the preceding resolve.

use crate::resolve::taa::*;
use std::ffi::{c_void};
use crate::d3d::{CreateShaderFn, PsSrvFn, SetShaderFn};

pub(crate) const FORMAT: u32 = 2; // DXGI_FORMAT_R32G32B32A32_FLOAT
const PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_probe_ps_depth.cso"));
const SIGHT_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_sight_ps_depth.cso"));

pub(crate) struct Frame {
    pub(crate) texture: SyncPtr,
    pub(crate) desc: Tex2DDesc,
    pub(crate) bound_srv: usize,
    pub(crate) sight: Option<Box<Frame>>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { release(self.texture.0) };
    }
}

/// Run while the resolve's VS, sampler, SRVs and constant buffer are still bound.
/// The caller restores game state and reads the diagnostic texture afterward.
pub(crate) unsafe fn draw(
    dev: *mut c_void,
    ctx: *mut c_void,
    desc: &Tex2DDesc,
    use_depth: bool,
    published: Option<crate::depth::depthsys::PublishedDepth>,
    params: &TaaParams,
) -> Result<Frame, String> {
    if !use_depth || params.resolve[3] <= 0.5 || params.resolve[2] != 0.0
        || params.cyclic[0] > 0.5 || params.cyclic[1] > 0.5
    {
        return Err("depth probe requires the normal depth-reprojection branch".into());
    }
    let published = published.ok_or("depth probe has no published depth")?;
    let get_srv: PsSrvFn = std::mem::transmute(*vt(ctx).add(CTX_PS_GET_SRV));
    let mut srv = std::ptr::null_mut();
    get_srv(ctx, 2, 1, &raw mut srv);
    let _srv = OwnedRef(srv);
    if srv.is_null() || srv != published.srv.0 {
        return Err(format!("shipping t2 had {srv:p}, expected {:p}", published.srv.0));
    }

    let mut frame = draw_capture(dev, ctx, desc, PS, srv as usize)?;
    if crate::probes::sight_probe::enabled() && params.cyclic[2] > 0.5 {
        crate::probes::sight_probe::bind(ctx);
        frame.sight = Some(Box::new(draw_capture(dev, ctx, desc, SIGHT_PS, srv as usize)?));
    }
    Ok(frame)
}

unsafe fn draw_capture(
    dev: *mut c_void, ctx: *mut c_void, desc: &Tex2DDesc, bytecode: &[u8], bound_srv: usize,
) -> Result<Frame, String> {
    let target_desc = Tex2DDesc {
        width: desc.width,
        height: desc.height,
        mip_levels: 1,
        array_size: 1,
        format: FORMAT,
        sample_count: 1,
        bind_flags: BIND_RENDER_TARGET,
        ..Tex2DDesc::default()
    };
    let create_texture: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let mut texture = std::ptr::null_mut();
    let hr = create_texture(dev, &raw const target_desc, std::ptr::null_mut(), &raw mut texture);
    let texture = OwnedRef(texture);
    if hr < 0 || texture.0.is_null() {
        return Err(format!("depth probe CreateTexture2D failed: {}", hr_name(hr)));
    }

    let create_rtv: CreateRtvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_RTV));
    let mut rtv = std::ptr::null_mut();
    let hr = create_rtv(dev, texture.0, std::ptr::null(), &raw mut rtv);
    let rtv = OwnedRef(rtv);
    if hr < 0 || rtv.0.is_null() {
        return Err(format!("depth probe CreateRenderTargetView failed: {}", hr_name(hr)));
    }

    let create_shader: CreateShaderFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_PS));
    let mut shader = std::ptr::null_mut();
    let hr = create_shader(dev, bytecode.as_ptr(), bytecode.len(), std::ptr::null(), &raw mut shader);
    let shader = OwnedRef(shader);
    if hr < 0 || shader.0.is_null() {
        return Err(format!("depth probe CreatePixelShader failed: {}", hr_name(hr)));
    }

    set_resolve_om_state(ctx, rtv.0);
    let set_shader: SetShaderFn = std::mem::transmute(*vt(ctx).add(CTX_PS_SHADER));
    set_shader(ctx, shader.0, std::ptr::null(), 0);
    draw_resolve(ctx, false);
    Ok(Frame { texture: SyncPtr(addref(texture.0)), desc: target_desc, bound_srv, sight: None })
}
