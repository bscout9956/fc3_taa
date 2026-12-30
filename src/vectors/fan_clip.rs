//! Same-frame pre-HUD A/B, armed separately from the native object resolve.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use crate::d3d::{SetShaderFn};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const LIMIT: u32 = 180;
static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
static MOTION_HISTORY: OnceLock<bool> = OnceLock::new();
static CAPTURE: Mutex<Option<Clip>> = Mutex::new(None);
static FINISHED: AtomicBool = AtomicBool::new(false);

struct Clip {
    _baseline: OwnedRef,
    rtv: OwnedRef,
    staging: OwnedRef,
    crop_desc: Tex2DDesc,
    region: [u32; 6],
    normal: BufWriter<File>,
    live: BufWriter<File>,
    raw: BufWriter<File>,
    diagnostic: Option<Diagnostic>,
    motion_history: Option<BufWriter<File>>,
    edge_history: Option<BufWriter<File>>,
    times: BufWriter<File>,
    start: Instant,
    count: u32,
    previous_present: Option<u32>,
}

struct Diagnostic {
    texture: OwnedRef,
    rtv: OwnedRef,
    ps: OwnedRef,
    output: BufWriter<File>,
}

unsafe impl Send for Clip {}

fn directory() -> Option<&'static Path> {
    DIRECTORY.get_or_init(|| std::env::var_os("FC3_TAA_OBJECT_CLIP")
        .or_else(|| std::env::var_os("FC3_TAA_FAN_CLIP")).map(PathBuf::from)).as_deref()
}

pub(crate) fn motion_history_armed() -> bool {
    *MOTION_HISTORY.get_or_init(|| directory().is_some_and(|dir| dir.join("motion-history").is_file()))
}

pub(crate) fn raw_resolve_armed() -> bool {
    static ARMED: OnceLock<bool> = OnceLock::new();
    *ARMED.get_or_init(|| directory().is_some_and(|dir| dir.join("raw-resolve").is_file()))
}

pub(crate) fn edge_history_armed() -> bool {
    static ARMED: OnceLock<bool> = OnceLock::new();
    *ARMED.get_or_init(|| raw_resolve_armed()
        && directory().is_some_and(|dir| dir.join("edge-history").is_file()))
}

pub(crate) fn stable_current_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let available = raw_resolve_armed()
            && directory().is_some_and(|dir| dir.join("stable-current-probe").is_file());
        if !available && directory().is_some_and(|dir| dir.join("stable-current").is_file()) {
            log::warn!("stable current requested but unavailable: create raw-resolve and stable-current-probe before launch");
        }
        available
    })
}

pub(crate) fn stable_current_enabled() -> bool {
    stable_current_available() && directory().is_some_and(|dir| dir.join("stable-current").is_file())
}

impl Clip {
    unsafe fn open(dev: *mut c_void, desc: &Tex2DDesc, dir: &Path) -> Result<Self, String> {
        let crop = fs::read_to_string(dir.join("start")).map_err(|e| e.to_string())?;
        let coordinates: Vec<u32> = crop.split_whitespace().map(str::parse).collect::<Result<_, _>>()
            .map_err(|_| "expected an integer crop rectangle")?;
        let [left, top, right, bottom] = coordinates.as_slice() else {
            return Err("expected left top right bottom in start marker".into());
        };
        if left >= right || top >= bottom || *right > desc.width || *bottom > desc.height
            || (right - left) % 2 != 0 || (bottom - top) % 2 != 0 || !matches!(desc.format, 87 | 91) {
            return Err("invalid BGRA8 crop rectangle".into());
        }
        let baseline_desc = Tex2DDesc { bind_flags: BIND_RENDER_TARGET, ..*desc };
        let baseline = crate::vectors::viewmodel_vectors::make_texture(dev, &baseline_desc).ok_or("baseline texture")?;
        let rtv = crate::vectors::viewmodel_vectors::make_view(dev, DEV_CREATE_RTV, baseline.0).ok_or("baseline RTV")?;
        let crop_desc = Tex2DDesc {
            width: right - left, height: bottom - top, mip_levels: 1, array_size: 1,
            sample_count: 1, format: desc.format, usage: USAGE_STAGING,
            cpu_access_flags: CPU_ACCESS_READ, ..Tex2DDesc::default()
        };
        let staging = crate::vectors::viewmodel_vectors::make_texture(dev, &crop_desc).ok_or("crop staging texture")?;
        fs::write(dir.join("crop.txt"), format!("{} {} {} {}\n", left, top, crop_desc.width, crop_desc.height))
            .map_err(|e| e.to_string())?;
        let output = |name| File::create(dir.join(name)).map(BufWriter::new).map_err(|e| e.to_string());
        let diagnostic = if dir.join("object-diagnostic").is_file() {
            let texture = crate::vectors::viewmodel_vectors::make_texture(dev, &Tex2DDesc { format: 87, ..baseline_desc })
                .ok_or("object diagnostic texture")?;
            let rtv = crate::vectors::viewmodel_vectors::make_view(dev, DEV_CREATE_RTV, texture.0).ok_or("object diagnostic RTV")?;
            let code = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/taa_object_diagnostic_ps_depth.cso"));
            let ps = crate::vectors::viewmodel_vectors::make_shader(dev, DEV_CREATE_PS, code).ok_or("object diagnostic shader")?;
            Some(Diagnostic { texture, rtv, ps, output: output("object-diagnostic.bgra")? })
        } else {
            None
        };
        Ok(Self { _baseline: baseline, rtv, staging, crop_desc, region: [*left, *top, 0, *right, *bottom, 1],
            normal: output("normal.bgra")?, live: output("fan.bgra")?, raw: output("raw.bgra")?,
            diagnostic, motion_history: motion_history_armed().then(|| output("foliage-history.u8")).transpose()?,
            edge_history: edge_history_armed().then(|| output("edge-history.bgra")).transpose()?,
            times: output("timing.csv")?, start: Instant::now(), count: 0, previous_present: None })
    }

    unsafe fn crop(&self, ctx: *mut c_void, source: *mut c_void) -> Result<Vec<u8>, String> {
        type CopyRegion = unsafe extern "system" fn(
            *mut c_void, *mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const u32,
        );
        let copy: CopyRegion = std::mem::transmute(*vt(ctx).add(46));
        copy(ctx, self.staging.0, 0, 0, 0, 0, source, 0, self.region.as_ptr());
        crate::probes::static_capture::read_staging(ctx, self.staging.0, &self.crop_desc)
    }

    unsafe fn append(&mut self, ctx: *mut c_void, r: &ResolveRes, normal_ps: *mut c_void, present: u32,
                     objects_bound: bool, motion_history_tex: Option<*mut c_void>) -> Result<(), String> {
        if self.previous_present.is_some_and(|prev| present != prev.wrapping_add(1)) {
            return Err("pre-HUD capture missed a present".into());
        }
        let elapsed = self.start.elapsed().as_secs_f64();
        set_resolve_om_state(ctx, self.rtv.0);
        if self.motion_history.is_some() {
            let texture = motion_history_tex.ok_or("Motion Debug History view stopped during capture")?;
            let bytes: Vec<_> = self.crop(ctx, texture)?.chunks_exact(4).map(|pixel| {
                match pixel[3] {
                    1 | 2 => pixel[3],
                    _ => 0,
                }
            }).collect();
            self.motion_history.as_mut().unwrap().write_all(&bytes).map_err(|e| e.to_string())?;
        }
        if self.edge_history.is_some() {
            let texture = motion_history_tex.ok_or("Edge history target unavailable")?;
            let bytes = self.crop(ctx, texture)?;
            self.edge_history.as_mut().unwrap().write_all(&bytes).map_err(|e| e.to_string())?;
        }
        let set: SetShaderFn = std::mem::transmute(*vt(ctx).add(CTX_PS_SHADER));
        set(ctx, normal_ps, std::ptr::null(), 0);
        draw_resolve(ctx, false);
        let normal = self.crop(ctx, self._baseline.0)?;
        let live = self.crop(ctx, r.render_tex)?;
        let raw = self.crop(ctx, r.src_tex)?;
        if let Some(diagnostic) = self.diagnostic.as_ref() {
            let bytes = if objects_bound {
                set_resolve_om_state(ctx, diagnostic.rtv.0);
                set(ctx, diagnostic.ps.0, std::ptr::null(), 0);
                draw_resolve(ctx, false);
                self.crop(ctx, diagnostic.texture.0)?
            } else {
                vec![0; raw.len()]
            };
            self.diagnostic.as_mut().unwrap().output.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        self.normal.write_all(&normal).and_then(|()| self.live.write_all(&live))
            .and_then(|()| self.raw.write_all(&raw))
            .and_then(|()| writeln!(self.times, "{present},{elapsed:.6},{}", u8::from(objects_bound)))
            .map_err(|e| e.to_string())?;
        self.previous_present = Some(present);
        self.count += 1;
        Ok(())
    }

    fn finish(&mut self) -> std::io::Result<()> {
        self.normal.flush()?;
        self.live.flush()?;
        self.raw.flush()?;
        if let Some(diagnostic) = self.diagnostic.as_mut() {
            diagnostic.output.flush()?;
        }
        if let Some(history) = self.motion_history.as_mut() {
            history.flush()?;
        }
        if let Some(history) = self.edge_history.as_mut() {
            history.flush()?;
        }
        self.times.flush()
    }
}

pub(crate) unsafe fn capture(dev: *mut c_void, ctx: *mut c_void, r: &ResolveRes, desc: &Tex2DDesc,
                             normal_ps: *mut c_void, present: u32, objects_bound: bool,
                             motion_history_tex: Option<*mut c_void>) {
    let Some(dir) = directory() else { return };
    if FINISHED.load(Ordering::Relaxed) {
        if !dir.join("start").is_file() || dir.join("done").is_file()
            || dir.join("error").is_file() || fs::remove_file(dir.join("clip-rearm")).is_err() {
            return;
        }
        FINISHED.store(false, Ordering::Relaxed);
    }
    let mut slot = CAPTURE.lock().unwrap();
    let result = (|| -> Result<bool, String> {
        if slot.is_none() {
            if !dir.join("start").is_file()
                || (!objects_bound && !raw_resolve_armed() && !dir.join("object-diagnostic").is_file())
                || ((motion_history_armed() || edge_history_armed()) && motion_history_tex.is_none()) {
                return Ok(false);
            }
            *slot = Some(Clip::open(dev, desc, dir)?);
            log::info!("[object vectors] started paired live capture present={present}, weapon mask on");
        }
        let clip = slot.as_mut().unwrap();
        clip.append(ctx, r, normal_ps, present, objects_bound, motion_history_tex)?;
        if clip.count < LIMIT { return Ok(false); }
        clip.finish().map_err(|e| e.to_string())?;
        fs::write(dir.join("done"), format!("{} consecutive pre-HUD pairs\n", clip.count)).map_err(|e| e.to_string())?;
        log::info!("[object vectors] completed {} paired clip frames", clip.count);
        Ok(true)
    })();
    if !matches!(result, Ok(false)) {
        FINISHED.store(true, Ordering::Relaxed);
        *slot = None;
        if let Err(error) = result {
            let _ = fs::write(dir.join("error"), &error);
            log::warn!("[object vectors] clip capture stopped: {error}");
        }
    }
}
