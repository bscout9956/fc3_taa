//! Consecutive color/depth history for the opt-in moving-camera resolve.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use crate::d3d::{transpose_for_hlsl};
use crate::camera::{self, PresentMatrices};

static REQUESTED: OnceLock<bool> = OnceLock::new();
static STATIC_TRIAL: AtomicBool = AtomicBool::new(false);
static WINDOW: Mutex<Window> = Mutex::new(Window { shots: [None; REPEAT_RING_LEN], ready: false, stationary_frames: 0 });
static DEPTH: Mutex<DepthRing> = Mutex::new(DepthRing::new());

pub(crate) fn requested() -> bool {
    STATIC_TRIAL.load(Ordering::Relaxed)
        || *REQUESTED.get_or_init(|| match std::env::var("FC3_TAA_MOTION_GRID") {
            Ok(value) => value == "1",
            Err(_) => std::env::current_exe().ok().is_some_and(|path| {
                path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("farcry3_d3d11.exe"))
            }) && !crate::resolve::fixed_grid::requested()
                && std::env::var_os("FC3_TAA_STATIC_CAPTURE").is_none()
                && std::env::var_os("FC3_TAA_RESOLVE_COMPARISON").is_none(),
        })
}

pub(crate) fn active() -> bool {
    requested() && !crate::cfg::cyclic()
}

pub(crate) fn enable_static_trial() {
    STATIC_TRIAL.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
struct Shot {
    present: u32,
    frame: u32,
    view: [[f32; 4]; 4],
    projection: [f32; 4],
    stable_vp: [[f32; 4]; 4],
}

impl Shot {
    fn consecutive(self, next: Self) -> bool {
        next.present == self.present.wrapping_add(1)
            && next.frame == self.frame.wrapping_add(1)
            && self.projection.into_iter().zip(next.projection).all(|(a, b)| (a-b).abs() <= 0.000001)
            // Reject cuts and teleports. Ordinary turns keep the raw ring.
            && (0..3).all(|row| (self.view[row][3] - next.view[row][3]).abs() <= 2.0)
            && (0..3).map(|row| self.view[row][2] * next.view[row][2]).sum::<f32>() >= 0.94
    }

    fn stationary(self, next: Self) -> bool {
        self.within_pose(next, 0.00002, 0.001)
    }

    fn within_pose(self, next: Self, rot: f32, pos: f32) -> bool {
        (0..3).all(|r| (0..3).all(|c| (self.view[r][c] - next.view[r][c]).abs() <= rot)
            && (self.view[r][3] - next.view[r][3]).abs() <= pos)
    }
}

// Require camera agreement over both complete jitter cycles, not merely between
// adjacent frames (which can incorrectly accept cumulative motion). A slightly
// wider exit band keeps tiny settle-in fluctuations from restarting the window.
fn stationary_window(shots: &[Option<Shot>; REPEAT_RING_LEN], current: Shot, armed: bool) -> usize {
    let (rot, pos) = if armed { (0.0002, 0.006) } else { (0.0001, 0.003) };
    shots.iter().take_while(|shot| shot.is_some_and(|s| s.within_pose(current, rot, pos))).count()
}

struct Window {
    shots: [Option<Shot>; REPEAT_RING_LEN],
    ready: bool,
    stationary_frames: usize,
}

/// Previous gate state so `[mg]` diagnostics log transitions, never per-frame spam.
struct MgPrev {
    lost: u32,
    stat_broken: bool,
    static_on: bool,
}

static MG_PREV: Mutex<MgPrev> = Mutex::new(MgPrev { lost: 0, stat_broken: false, static_on: false });

pub(crate) fn advance(
    camera: Option<&PresentMatrices>, present: u32, eligible: bool, params: &mut TaaParams,
) -> bool {
    // Force-accept diagnostic (§14): bypass the static path's per-pixel phase-repeat
    // colour check so every pixel takes the four-tap average when armed.
    params.diag[0] = if crate::cfg::force_accept() { 1.0 } else { 0.0 };
    params.diag[1] = if crate::cfg::motion_edge_coverage() { 1.0 } else { 0.0 };
    // Gate reason bits: 1 no camera, 2 not eligible, 4 stale, 8 non-finite,
    // 16 jitter mismatch, 32 shots not consecutive.
    let mut lost: u32 = 0;
    let shot = match camera {
        None => {
            lost |= 1;
            None
        }
        Some(m) => {
            let (x, y) = camera::jitter_px(m.cam_frame);
            if !eligible {
                lost |= 2;
            }
            if m.stale {
                lost |= 4;
            }
            if !m.finite {
                lost |= 8;
            }
            if m.jitter_cur[..2] != [x, y] {
                lost |= 16;
            }
            if lost != 0 {
                None
            } else {
                let mut stable = m.vp_cur;
                let jx = 2.0 * m.jitter_cur[0] * params.inv_res[0];
                let jy = 2.0 * m.jitter_cur[1] * params.inv_res[1];
                for col in 0..4 {
                    stable[0][col] -= jx * stable[3][col];
                    stable[1][col] -= jy * stable[3][col];
                }
                Some(Shot { present, frame: m.cam_frame, view: m.inv_view_cur, projection: m.proj_cur,
                           stable_vp: transpose_for_hlsl(stable) })
            }
        }
    };
    let mut window = WINDOW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let consecutive = window.shots[0].zip(shot).filter(|(old, next)| old.consecutive(*next));
    if window.shots[0].is_some() && shot.is_some() && consecutive.is_none() {
        lost |= 32;
    }
    let mut stat_break: Option<(f32, f32)> = None;
    if ring_valid_count() == 0 || consecutive.is_none() {
        FRAME_N.store(0, Ordering::Relaxed);
        window.shots = [None; REPEAT_RING_LEN];
        window.stationary_frames = 0;
    } else if let Some((old, next)) = consecutive {
        let armed = window.stationary_frames == REPEAT_RING_LEN;
        window.stationary_frames = stationary_window(&window.shots, next, armed);
        if window.stationary_frames == 0 {
            let mut rot = 0.0f32;
            let mut pos = 0.0f32;
            for r in 0..3 {
                for c in 0..3 {
                    rot = rot.max((old.view[r][c] - next.view[r][c]).abs());
                }
                pos = pos.max((old.view[r][3] - next.view[r][3]).abs());
            }
            stat_break = Some((rot, pos));
        }
    }

    let ready = shot.is_some() && ring_valid_count() == 3;
    if let Some(current) = shot.filter(|_| ready) {
        if crate::cfg::weapon_mask() {
            // The Amanaki trace separates weapon depth from world depth at 1.5 units.
            params.inv_res[3] = 1.5;
        }
        for (i, previous) in window.shots.iter().take(BASIC_RING_LEN).flatten().enumerate() {
            params.view_proj_m2[i] = previous.stable_vp;
            params.motion_static[i] = if previous.stationary(current) { 1.0 } else { 0.0 };
        }
        if RING_LEN.load(Ordering::Relaxed) == REPEAT_RING_LEN
            && FRAME_N.load(Ordering::Relaxed) >= REPEAT_RING_LEN as u32
            && window.stationary_frames == REPEAT_RING_LEN
        {
            params.motion_static[3] = 1.0;
            if crate::cfg::static_edge_trial() {
                params.cyclic[3] = 1.0;
            }
        }
        params.cyclic[2] = 1.0;
    }
    let static_on = params.motion_static[3] > 0.5;
    if window.ready && !ready {
        params.resolve[0] = 0.0;
        if marker_depth_mode() {
            HIST_VALID.store(false, Ordering::Relaxed);
        }
    }
    window.ready = ready;
    window.shots.rotate_right(1);
    window.shots[0] = shot;

    // Ring phase logging (§14 H2): once per second, dump the window shots' jitter
    // phases so ring misalignment is visible without per-frame spam.
    if present % 30 == 0 && crate::cfg::ring_log() {
        let mut parts: Vec<String> = Vec::new();
        for s in window.shots.iter().take(BASIC_RING_LEN).flatten() {
            let (jx, jy) = camera::jitter_px(s.frame);
            parts.push(format!("p{} f{} j({:+.3},{:+.3})", s.present, s.frame, jx, jy));
        }
        log::info!(
            "[mg] ring present={} static={} force_accept={} shots={}",
            present, static_on, params.diag[0] > 0.5, parts.join(" | ")
        );
    }

    // Transition-only diagnostics: the pump hypothesis (§14) needs to know which
    // gate condition flickers, and when the static path arms and disarms.
    let mut prev = MG_PREV.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if lost != prev.lost {
        log::info!(
            "[mg] shot gate present={} bits={:06x} (1 no-cam 2 ineligible 4 stale 8 non-finite \
             16 jitter-mismatch 32 non-consecutive)",
            present, lost
        );
    }
    if let Some((rot, pos)) = stat_break.filter(|_| !prev.stat_broken) {
        log::info!(
            "[mg] stationary broke present={} rot_d={:.7} pos_d={:.7} (window gate)",
            present, rot, pos
        );
    } else if stat_break.is_none() && consecutive.is_some() && prev.stat_broken {
        log::info!("[mg] stationary ok present={}", present);
    }
    if static_on != prev.static_on {
        log::info!(
            "[mg] static path {} present={} stat_frames={} ring_len={}",
            if static_on { "on" } else { "off" }, present, window.stationary_frames,
            RING_LEN.load(Ordering::Relaxed)
        );
    }
    prev.lost = lost;
    prev.stat_broken = stat_break.is_some() || (prev.stat_broken && consecutive.is_none());
    prev.static_on = static_on;
    shot.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(x: f32, rotation: f32) -> Shot {
        let mut view = [[0.0; 4]; 4];
        view[0][0] = 1.0;
        view[1][1] = 1.0;
        view[2][2] = 1.0;
        view[0][1] = rotation;
        view[0][3] = x;
        Shot { present: 0, frame: 0, view, projection: [0.0; 4], stable_vp: [[0.0; 4]; 4] }
    }

    #[test]
    fn static_window_requires_both_cycles() {
        let current = pose(0.0, 0.0);
        let mut shots = [Some(current); REPEAT_RING_LEN];
        shots[6] = None;
        assert_eq!(stationary_window(&shots, current, false), 6);
        shots[6] = Some(current);
        assert_eq!(stationary_window(&shots, current, false), REPEAT_RING_LEN);
    }

    #[test]
    fn static_window_has_hysteresis_but_rejects_drift() {
        let current = pose(0.0, 0.0);
        let mut shots = [Some(pose(0.004, 0.00015)); REPEAT_RING_LEN];
        assert_eq!(stationary_window(&shots, current, false), 0);
        assert_eq!(stationary_window(&shots, current, true), REPEAT_RING_LEN);
        for (i, shot) in shots.iter_mut().enumerate() {
            *shot = Some(pose((i + 1) as f32 * 0.001, 0.0));
        }
        assert!(stationary_window(&shots, current, true) < REPEAT_RING_LEN);
    }
}

struct DepthRing {
    size: (u32, u32),
    device: usize,
    textures: [SyncPtr; BASIC_RING_LEN],
    views: [SyncPtr; BASIC_RING_LEN],
}

impl DepthRing {
    const fn new() -> Self {
        Self { size: (0, 0), device: 0, textures: [SyncPtr(std::ptr::null_mut()); BASIC_RING_LEN],
               views: [SyncPtr(std::ptr::null_mut()); BASIC_RING_LEN] }
    }

    unsafe fn clear(&mut self) {
        for item in self.views.iter().chain(&self.textures) {
            release(item.0);
        }
        *self = Self::new();
    }
}

pub(crate) unsafe fn source(
    dev: *mut c_void, desc: &Tex2DDesc, depth: Option<crate::depth::depthsys::PublishedDepth>,
) -> Option<OwnedRef> {
    let depth = depth?;
    let size = (desc.width, desc.height);
    if (depth.width, depth.height) != size || depth.frame != resolves_now() {
        return None;
    }
    type GetResource = unsafe extern "system" fn(*mut c_void, *mut *mut c_void);
    let get: GetResource = std::mem::transmute(*vt(depth.srv.0).add(DSV_GET_RESOURCE));
    let mut texture = std::ptr::null_mut();
    get(depth.srv.0, &raw mut texture);
    let texture = OwnedRef(texture);
    if texture.0.is_null() {
        return None;
    }
    let describe: TexGetDescFn = std::mem::transmute(*vt(texture.0).add(TEX_GET_DESC));
    let mut d = Tex2DDesc::default();
    describe(texture.0, &raw mut d);
    if (d.width, d.height) != size || d.format != FMT_R24G8_TYPELESS
        || (d.mip_levels, d.array_size, d.sample_count) != (1, 1, 1)
    {
        return None;
    }

    let mut ring = DEPTH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if ring.size == size && ring.device == dev as usize {
        return Some(texture);
    }
    ring.clear();
    FRAME_N.store(0, Ordering::Relaxed);
    let create_tex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let create_srv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let srv_desc = SrvDesc {
        format: FMT_R24_UNORM_X8_TYPELESS, view_dimension: SRV_DIM_TEXTURE2D,
        mip_levels: 1, ..Default::default()
    };
    for slot in 0..BASIC_RING_LEN {
        let hr = create_tex(dev, &raw const d, std::ptr::null_mut(), &raw mut ring.textures[slot].0);
        if hr < 0 || ring.textures[slot].0.is_null() {
            ring.clear();
            return None;
        }
        let hr = create_srv(dev, ring.textures[slot].0, &raw const srv_desc, &raw mut ring.views[slot].0);
        if hr < 0 || ring.views[slot].0.is_null() {
            ring.clear();
            return None;
        }
    }
    ring.size = size;
    ring.device = dev as usize;
    Some(texture)
}

pub(crate) fn views() -> [SyncPtr; BASIC_RING_LEN] {
    DEPTH.lock().unwrap_or_else(std::sync::PoisonError::into_inner).views
}

pub(crate) fn texture(frame: u32) -> SyncPtr {
    let ring = DEPTH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    ring.textures[frame as usize % BASIC_RING_LEN]
}

pub(crate) unsafe fn release_ring() {
    DEPTH.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
}
