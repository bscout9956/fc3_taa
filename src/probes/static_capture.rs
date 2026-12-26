//! Raw and paired Present readbacks for the opt-in static tests.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{OnceLock};
use crate::d3d::{transpose_for_hlsl};
use std::path::{Path, PathBuf};

const SETTLE: u32 = 8;
const SAMPLES: u32 = 12;
const PROBE_SAMPLES: u32 = 8;
const FIXED_AB_SAMPLES: u32 = 28;
const MOTION_SAMPLES: u32 = 64;
const WEAPON_SAMPLES: u32 = 32;
const BLOCK: u32 = SETTLE + SAMPLES;
static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
static SEQUENCE: AtomicU32 = AtomicU32::new(0);
static COMPARISON_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
static SECOND_TRIAL_DIR: OnceLock<PathBuf> = OnceLock::new();
static COMPARISON_SEQUENCE: AtomicU32 = AtomicU32::new(0);
static DEPTH_PROBE: OnceLock<bool> = OnceLock::new();
static MOTION_COMPARISON: OnceLock<bool> = OnceLock::new();
static WEAPON_PROBE: OnceLock<bool> = OnceLock::new();
static HUD_DOF_PROBE: OnceLock<bool> = OnceLock::new();
static MOTION_VECTOR_PROBE: OnceLock<bool> = OnceLock::new();
static PROBE_DIRS: OnceLock<[PathBuf; 2]> = OnceLock::new();
static PROBE_SEQUENCES: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

pub(crate) fn completed_pairs() -> u32 {
    if let Some(index) = paired_probe_index() {
        return PROBE_SEQUENCES[index].load(Ordering::Relaxed);
    }
    COMPARISON_SEQUENCE.load(Ordering::Relaxed)
}

fn paired_probe_index() -> Option<usize> {
    if MOTION_VECTOR_PROBE.get() == Some(&true) {
        Some(usize::from(!crate::cfg::motion_vector()))
    } else if HUD_DOF_PROBE.get() == Some(&true) {
        hud_dof_index()
    } else {
        None
    }
}

fn hud_dof_index() -> Option<usize> {
    match crate::game::gamepatch::post_fx_mode(1)? {
        2 => Some(0),
        1 => Some(1),
        _ => None,
    }
}

fn directory() -> Option<&'static Path> {
    DIRECTORY
        .get_or_init(|| std::env::var_os("FC3_TAA_STATIC_CAPTURE").map(PathBuf::from))
        .as_deref()
}

pub(crate) fn jitter_override() -> Option<bool> {
    directory().map(|_| SEQUENCE.load(Ordering::Relaxed) / BLOCK == 1)
}

pub(crate) unsafe fn present(swapchain: *mut c_void) -> bool {
    let Some(dir) = directory() else { return false };
    let n = SEQUENCE.load(Ordering::Relaxed);
    if n >= 3 * BLOCK || (n == 0 && !dir.join("start").is_file()) {
        return true;
    }
    match unsafe { capture(dir, swapchain, n) } {
        Ok(()) => {
            SEQUENCE.store(n + 1, Ordering::Relaxed);
            if n + 1 == 3 * BLOCK {
                let _ = std::fs::write(dir.join("done"), "36 raw frames\n");
            }
        }
        Err(err) => {
            SEQUENCE.store(3 * BLOCK, Ordering::Relaxed);
            let _ = std::fs::write(dir.join("error"), &err);
            log::warn!("static convergence: {err}");
        }
    }
    true
}

unsafe fn capture(dir: &Path, swapchain: *mut c_void, n: u32) -> Result<(), String> {
    let (dev, ctx) = device_and_context(swapchain);
    if dev.is_null() || ctx.is_null() {
        return Err("no device or immediate context".into());
    }
    let get: GetBufferFn = std::mem::transmute(*vt(swapchain).add(SC_GET_BUFFER));
    let mut surface = std::ptr::null_mut();
    let hr = get(swapchain, 0, &IID_ID3D11_TEXTURE2D, &raw mut surface);
    if hr < 0 || surface.is_null() {
        return Err(format!("GetBuffer failed: {}", hr_name(hr)));
    }
    let _surface = OwnedRef(surface);
    let describe: TexGetDescFn = std::mem::transmute(*vt(surface).add(TEX_GET_DESC));
    let mut d = Tex2DDesc::default();
    describe(surface, &raw mut d);
    if (d.width, d.height, d.sample_count) != (1280, 720, 1)
        || !matches!(d.format, 28 | 29 | 87 | 88 | 91 | 93)
    {
        return Err(format!(
            "expected 1280x720 single-sampled color, got {}x{} samples={} fmt={}",
            d.width, d.height, d.sample_count, d.format
        ));
    }

    let frame = crate::camera::frame_index();
    crate::camera::set_size_shared(d.width, d.height);
    let camera = crate::camera::take_for_present();
    if camera.is_none() {
        crate::camera::advance_frame();
    }
    if n % BLOCK < SETTLE {
        return Ok(());
    }

    let camera = camera.ok_or("capture has no decoded camera")?;
    let pixels = readback(dev, ctx, surface, &d)?;
    let block = ["zero-before", "rook", "zero-after"][(n / BLOCK) as usize];
    let file = dir.join(format!(
        "{block}-{:02}-frame{frame}-phase{}",
        n % BLOCK - SETTLE,
        frame % 4
    ));
    let (ok, skip) = crate::camera::patch_stats();
    std::fs::write(file.with_extension("raw"), pixels).map_err(|err| err.to_string())?;
    std::fs::write(file.with_extension("txt"), format!(
        "width={} height={} format={} frame={frame} phase={} jitter_px={:?} patch_ok={ok} patch_skip={skip} cam_res={:#x} cam_pos={:?} cam_proj={:?} stale={} inv_view={:?}\n",
        d.width, d.height, d.format, frame % 4, camera.jitter_cur,
        camera.cam_res, camera.cam_pos, camera.cam_m, camera.stale, camera.inv_view_cur,
    )).map_err(|err| err.to_string())
}

pub(crate) unsafe fn readback(
    dev: *mut c_void,
    ctx: *mut c_void,
    texture: *mut c_void,
    d: &Tex2DDesc,
) -> Result<Vec<u8>, String> {
    if !ensure_staging(dev, d.width, d.height, d.format) {
        return Err("staging allocation failed".into());
    }
    let stage = STAGING_TEX.load(Ordering::Relaxed);
    let vtable = vt(ctx);
    let copy: CopyResourceFn = std::mem::transmute(*vtable.add(CTX_COPY_RESOURCE));
    copy(ctx, stage, texture);
    read_staging(ctx, stage, d)
}

pub(crate) unsafe fn read_staging(
    ctx: *mut c_void,
    stage: *mut c_void,
    d: &Tex2DDesc,
) -> Result<Vec<u8>, String> {
    let vtable = vt(ctx);
    let map: MapFn = std::mem::transmute(*vtable.add(CTX_MAP));
    let unmap: UnmapFn = std::mem::transmute(*vtable.add(CTX_UNMAP));
    let mut mapped = MappedSubresource {
        data: std::ptr::null_mut(),
        row_pitch: 0,
        depth_pitch: 0,
    };
    let hr = map(ctx, stage, 0, MAP_READ, 0, (&raw mut mapped).cast());
    if hr < 0 {
        return Err(format!("staging Map failed: {}", hr_name(hr)));
    }
    let stride = d.width as usize * match d.format {
        crate::probes::depth_probe::FORMAT => 16,
        9 | 10 => 8, // Paired scene trace can read RGBA16F render targets.
        _ => 4,
    };
    if mapped.data.is_null() || (mapped.row_pitch as usize) < stride {
        unmap(ctx, stage, 0);
        return Err("staging Map returned an invalid layout".into());
    }
    let mut pixels = Vec::with_capacity(stride * d.height as usize);
    for y in 0..d.height as usize {
        let row = mapped.data.cast::<u8>().add(y * mapped.row_pitch as usize);
        pixels.extend_from_slice(std::slice::from_raw_parts(row, stride));
    }
    unmap(ctx, stage, 0);
    Ok(pixels)
}

pub(crate) struct Comparison {
    dir: &'static Path,
    sequence: u32,
    counter: &'static AtomicU32,
    frame: u32,
    present: u32,
    depth_probe: bool,
    limit: u32,
    configuration: &'static str,
    report_progress: bool,
    weapon_probe: bool,
    hud_dof_probe: bool,
}

fn comparison_directory() -> Option<&'static Path> {
    COMPARISON_DIR
        .get_or_init(|| std::env::var_os("FC3_TAA_RESOLVE_COMPARISON").map(PathBuf::from))
        .as_deref()
}

pub(crate) fn fixed_grid_active() -> bool {
    comparison_directory().is_none()
        || motion_comparison()
        || COMPARISON_SEQUENCE.load(Ordering::Relaxed) >= SAMPLES
}

fn motion_comparison() -> bool {
    *MOTION_COMPARISON.get_or_init(|| std::env::var("FC3_TAA_MOTION_COMPARISON").as_deref() == Ok("1"))
}

pub(crate) fn begin_same_camera_motion_grid() -> Result<(), String> {
    let dir = comparison_directory().ok_or("no comparison directory")?;
    let motion_clarity = crate::resolve::motion_grid::requested() && crate::cfg::motion_clarity();
    if !motion_comparison() || (crate::resolve::motion_grid::requested() && !motion_clarity) || crate::resolve::fixed_grid::requested()
        || COMPARISON_SEQUENCE.load(Ordering::Relaxed) != MOTION_SAMPLES
        || !dir.join("done").is_file() || dir.join("error").exists()
    {
        return Err("finish the shipping or motion-clarity trial before starting adaptive motion grid".into());
    }
    let next = dir.join("motion-grid");
    std::fs::create_dir(&next).map_err(|err| err.to_string())?;
    SECOND_TRIAL_DIR.set(next).map_err(|_| "second comparison already started")?;
    COMPARISON_SEQUENCE.store(0, Ordering::Relaxed);
    if motion_clarity {
        crate::cfg::set_motion_clarity(false);
    }
    crate::resolve::motion_grid::enable_static_trial();
    Ok(())
}

pub(crate) fn comparison_start(present: u32) -> Option<Comparison> {
    let dir = SECOND_TRIAL_DIR.get().map(PathBuf::as_path).or_else(comparison_directory)?;
    let hud_dof_probe = *HUD_DOF_PROBE.get_or_init(|| std::env::var("FC3_TAA_HUD_DOF_PROBE").as_deref() == Ok("1"));
    let motion_vector_probe = *MOTION_VECTOR_PROBE.get_or_init(|| std::env::var("FC3_TAA_MOTION_VECTOR_PROBE").as_deref() == Ok("1"));
    let (dir, counter) = if hud_dof_probe || motion_vector_probe {
        let index = paired_probe_index()?;
        let dirs = PROBE_DIRS.get_or_init(|| [dir.join("on"), dir.join("off")]);
        (dirs[index].as_path(), &PROBE_SEQUENCES[index])
    } else {
        (dir, &COMPARISON_SEQUENCE)
    };
    let sequence = counter.load(Ordering::Relaxed);
    let depth_probe = *DEPTH_PROBE
        .get_or_init(|| std::env::var("FC3_TAA_DEPTH_PROBE").as_deref() == Ok("1"));
    let fixed_ab = crate::resolve::fixed_grid::requested();
    let moving = motion_comparison();
    let weapon_probe = motion_vector_probe || *WEAPON_PROBE.get_or_init(|| std::env::var("FC3_TAA_WEAPON_PROBE").as_deref() == Ok("1"));
    let limit = if weapon_probe { WEAPON_SAMPLES } else if moving { MOTION_SAMPLES } else if fixed_ab { FIXED_AB_SAMPLES } else if depth_probe { PROBE_SAMPLES } else { SAMPLES };
    if sequence >= limit || (sequence == 0 && !dir.join("start").is_file()) {
        return None;
    }
    let configuration = if crate::resolve::motion_grid::active() { "motion-grid" }
        else if fixed_ab && (moving || sequence >= SAMPLES) { "prototype" } else { "shipping" };
    Some(Comparison { dir, sequence, counter, frame: unsafe { crate::camera::frame_index() }, present,
        depth_probe, limit, configuration, report_progress: moving || weapon_probe || hud_dof_probe,
        weapon_probe, hud_dof_probe })
}

impl Comparison {
    pub(crate) fn depth_probe_enabled(&self, pre_ui: bool, motion_ready: bool) -> bool {
        self.weapon_probe || (!pre_ui && (self.depth_probe || (motion_ready && self.report_progress && matches!(self.sequence, 5 | 9 | 17 | 21 | 31 | 40))))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn save(
        &self,
        dev: *mut c_void,
        ctx: *mut c_void,
        raw: *mut c_void,
        resolved: *mut c_void,
        desc: &Tex2DDesc,
        resolve: u32,
        history_index: usize,
        use_depth: bool,
        published: Option<crate::depth::depthsys::PublishedDepth>,
        params: &TaaParams,
        probe: Option<Result<crate::probes::depth_probe::Frame, String>>,
        pre_ui_scene: Option<(*mut c_void, bool)>,
    ) {
        let limit = self.limit;
        let result = (|| -> Result<(), String> {
            let (width, height) = if self.weapon_probe || self.hud_dof_probe { (2560, 1440) } else { (1280, 720) };
            if (desc.width, desc.height, desc.sample_count) != (width, height, 1)
                || !matches!(desc.format, 28 | 29 | 87 | 88 | 91 | 93)
            {
                return Err(format!("expected {width}x{height} single-sampled color, got {}x{} samples={} fmt={}",
                    desc.width, desc.height, desc.sample_count, desc.format));
            }
            if self.weapon_probe && (pre_ui_scene.is_none() || params.cyclic[2] <= 0.5 || probe.is_none()) {
                return Err("weapon probe requires pre-HUD Motion Grid with depth".into());
            }
            if self.hud_dof_probe && (pre_ui_scene.is_none() || params.cyclic[2] <= 0.5) {
                return Err("HUD DoF probe requires pre-HUD Motion Grid with depth".into());
            }
            if params.resolve[2] != 0.0 {
                return Err(format!("expected shipping color resolve, got SHOWDEPTH={}", params.resolve[2]));
            }
            let phase = self.frame % 4;
            let stem = format!("pair-{:02}-frame{}-phase{phase}", self.sequence, self.frame);
            let bound_srv = if let Some(probe) = probe {
                let probe = probe?;
                let values = readback(dev, ctx, probe.texture.0, &probe.desc)?;
                let suffix = if params.cyclic[2] > 0.5 { "motion-depth-weights" } else { "depth-uv-reason" };
                std::fs::write(self.dir.join(format!("{stem}-{suffix}.f32")), values)
                    .map_err(|e| e.to_string())?;
                if let Some(sight) = &probe.sight {
                    let sight_values = readback(dev, ctx, sight.texture.0, &sight.desc)?;
                    std::fs::write(self.dir.join(format!("{stem}-sight-resolved.f32")), sight_values)
                        .map_err(|e| e.to_string())?;
                }
                format!(" bound_depth_srv={:#x} depth_threshold={}", probe.bound_srv, params.resolve[1])
            } else {
                String::new()
            };
            let raw = readback(dev, ctx, raw, desc)?;
            let resolved = readback(dev, ctx, pre_ui_scene.filter(|_| self.weapon_probe).map_or(resolved, |(scene, _)| scene), desc)?;
            std::fs::write(self.dir.join(format!("{stem}-raw.bgra")), raw).map_err(|e| e.to_string())?;
            std::fs::write(self.dir.join(format!("{stem}-resolved.bgra")), resolved).map_err(|e| e.to_string())?;
            if let Some((scene, _)) = pre_ui_scene.filter(|_| !self.weapon_probe) {
                let scene = readback(dev, ctx, scene, desc)?;
                std::fs::write(self.dir.join(format!("{stem}-pre-ui-resolved.bgra")), scene)
                    .map_err(|e| e.to_string())?;
            }
            let camera = params.resolve[3] > 0.5;
            let (shader, mut branch) = match (use_depth, camera, params.cyclic[0] > 0.5) {
                (true, true, true) => ("depth", "cyclic-depth"),
                (true, true, false) => ("depth", "depth-reprojection"),
                (true, false, _) => ("depth", "jitter-only-no-camera"),
                (false, _, _) => ("nodepth", "jitter-only-no-depth"),
            };
            if params.cyclic[1] > 0.5 {
                branch = "fixed-grid";
            }
            if params.cyclic[2] > 0.5 {
                branch = "motion-grid";
            }
            let (cam_cur, cam_prev) = if camera {
                (Some(CAMF_CUR.load(Ordering::Relaxed)), Some(CAMF_PREV.load(Ordering::Relaxed)))
            } else {
                (None, None)
            };
            let (patch_ok, patch_skip) = crate::camera::patch_stats();
            let depth = published.map(|depth| {
                format!("{:?}@{}:{}x{}:{:?}:{:?}", depth.candidate, depth.frame, depth.width, depth.height,
                    depth.validation, depth.source_confidence)
            });
            let placement = if pre_ui_scene.is_some() { "pre-ui" } else { "present" };
            let adaptive_ready = params.motion_static[3] > 0.5;
            let hud_fallback = pre_ui_scene.is_some_and(|(_, fallback)| fallback);
            let metadata = format!(
                "width={} height={} format={} frame={} present={} phase={phase} resolve={resolve} shader={shader} branch={branch} configuration={} placement={placement} depth={depth:?}{bound_srv} history_weight={} history_read_slot={} cam_cur={cam_cur:?} cam_prev={cam_prev:?} stale={} jitter_px={:?} jitter_prev={:?} patch_ok={patch_ok} patch_skip={patch_skip} adaptive_ready={adaptive_ready} hud_fallback={hud_fallback} proj_cur={:?} inv_view={:?} motion_static={:?} foreground_cutoff={}\n",
                desc.width, desc.height, desc.format, self.frame, self.present, self.configuration, params.resolve[0], 1 - history_index,
                camera && CAM_STALE.load(Ordering::Relaxed), params.jitter_cur, params.jitter_prev,
                params.proj_cur, transpose_for_hlsl(params.inv_view_cur), params.motion_static, params.inv_res[3],
            );
            let metadata = metadata.trim_end();
            let viewmodel = if crate::vectors::viewmodel_vectors::enabled() {
                crate::vectors::viewmodel_vectors::save(ctx, self.dir, &stem)?
            } else {
                String::new()
            };
            let metadata = format!("{metadata} motionvec={} motion_radius={}{viewmodel} sight_slices={:?}\n",
                params.motion_vec[0], params.motion_vec[1], params.sight_slices);
            std::fs::write(self.dir.join(format!("{stem}.txt")), &metadata).map_err(|e| e.to_string())?;
            if self.report_progress {
                std::fs::write(self.dir.join("progress"), (self.sequence + 1).to_string())
                    .map_err(|e| e.to_string())?;
            }
            log::info!("static comparison: {}", metadata.trim_end());
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.counter.store(self.sequence + 1, Ordering::Relaxed);
                if self.sequence + 1 == limit {
                    let _ = std::fs::write(self.dir.join("done"), format!("{limit} raw/resolved pairs\n"));
                }
            }
            Err(err) => {
                self.counter.store(limit, Ordering::Relaxed);
                let _ = std::fs::write(self.dir.join("error"), &err);
                log::warn!("static comparison: {err}");
            }
        }
    }
}
