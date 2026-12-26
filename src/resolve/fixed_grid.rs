//! History validity for the opt-in stationary four-phase resolve.
use crate::resolve::taa::*;
use std::sync::atomic::{Ordering};
use std::sync::{Mutex, OnceLock};
use crate::camera::{self, PresentMatrices};

static REQUESTED: OnceLock<bool> = OnceLock::new();
static WINDOW: Mutex<Window> = Mutex::new(Window { anchor: None, ready: false });

pub(crate) fn requested() -> bool {
    *REQUESTED.get_or_init(|| std::env::var("FC3_TAA_FIXED_GRID").as_deref() == Ok("1"))
}

#[derive(Clone, Copy)]
struct Pose {
    rotation: [[f32; 3]; 3],
    position: [f32; 3],
    projection: [f32; 4],
}

impl Pose {
    fn from_camera(camera: &PresentMatrices) -> Self {
        Self {
            rotation: std::array::from_fn(|row| {
                std::array::from_fn(|column| camera.inv_view_cur[row][column])
            }),
            position: camera.cam_pos,
            projection: camera.cam_m,
        }
    }

    fn matches(self, other: Self) -> bool {
        // Allow small decode/idle noise while bounding the pose drift for the
        // entire accumulation window. These are stationary-scene guards.
        self.rotation.into_iter().flatten().zip(other.rotation.into_iter().flatten())
            .all(|(a, b)| (a - b).abs() <= 0.00002)
            && self.position.into_iter().zip(other.position).all(|(a, b)| (a - b).abs() <= 0.001)
            && self.projection.into_iter().zip(other.projection).all(|(a, b)| (a - b).abs() <= 0.000001)
    }
}

struct Stamp {
    pose: Pose,
    present: u32,
    phase_frame: u32,
}

struct Window {
    anchor: Option<Stamp>,
    ready: bool,
}

pub(crate) struct Decision {
    pub record: bool,
    pub ready: bool,
    pub drop_feedback: bool,
}

pub(crate) fn advance(
    camera: Option<&PresentMatrices>,
    present: u32,
    eligible: bool,
) -> Decision {
    let current = camera.filter(|m| {
        let (x, y) = camera::jitter_px(m.cam_frame);
        eligible && !m.stale && m.finite && m.jitter_cur[..2] == [x, y]
    }).map(|m| Stamp { pose: Pose::from_camera(m), present, phase_frame: m.cam_frame });
    let mut state = WINDOW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let record = current.is_some();
    let keep = match (&state.anchor, &current) {
        (Some(anchor), Some(next)) => {
            anchor.present.wrapping_add(1) == next.present
                && anchor.phase_frame.wrapping_add(1) == next.phase_frame
                && anchor.pose.matches(next.pose)
        }
        _ => false,
    };
    if keep {
        if let (Some(anchor), Some(next)) = (&mut state.anchor, current) {
            anchor.present = next.present;
            anchor.phase_frame = next.phase_frame;
        }
    } else {
        FRAME_N.store(0, Ordering::Relaxed);
        state.anchor = current;
    }
    let ready = record && ring_valid_count() == 3;
    let drop_feedback = state.ready && !ready;
    state.ready = ready;
    Decision { record, ready, drop_feedback }
}
