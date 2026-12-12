//! Pins the two pure decisions behind the depth-capture fix (`TAA_AUDIT.md` §10.7,
//! session 49) and the jitter pattern:
//!
//!   * `ProbeVerdict::writes_depth` — the content gate that decides whether a depth
//!     attachment holds a written field (>= `DEPTH_MIN_DISTINCT`=32 distinct values
//!     AND >= 2% of pixels off the dominant value) or is a cleared buffer. This gate is
//!     what stopped the resolve sampling a cleared attachment instead of the scene
//!     depth. The numbers below are the measured in-world figures from that session.
//!
//!   * `camera::jitter_px` — the hardcoded 2x2 sub-pixel grid at +-0.25 px.
//!
//! These are the exact predicates the live suite observes indirectly through the
//! `[dgate] ... WRITES DEPTH / uniform` and `skip capture ... good=Some(false)` log
//! lines; pinning them here catches a logic regression without launching the game.

use taaproxy::camera::{jitter_px, MIN_LEN};
use taaproxy::taa::ProbeVerdict;

fn verdict(sampled: u64, dominant: u32, distinct: usize) -> ProbeVerdict {
    ProbeVerdict {
        sampled,
        dominant,
        distinct,
        nz: 0,
        total: sampled,
    }
}

#[test]
fn cleared_buffer_is_rejected() {
    // A cleared depth-stencil reads one repeated value (observed: distinct 1 or 2).
    assert!(!verdict(184_320, 184_320, 1).writes_depth());
    assert!(!verdict(184_320, 184_320, 2).writes_depth());
}

#[test]
fn too_few_distinct_is_rejected() {
    // Below DEPTH_MIN_DISTINCT (32) a buffer is not "written" even if spread out.
    assert!(!verdict(1000, 500, 31).writes_depth());
}

#[test]
fn high_distinct_but_mostly_mode_is_rejected() {
    // Passes the distinct test but off-mode share is under the 2% floor: a buffer that
    // is 98% one value carries almost no information. off = (1000-981)/1000 = 1.9%.
    assert!(!verdict(1000, 981, 100).writes_depth());
}

#[test]
fn written_depth_field_is_accepted() {
    // The measured in-world scene depth: 73066 distinct, 46% off-mode.
    assert!(verdict(184_320, 99414, 73066).writes_depth());
    // Boundary: exactly 32 distinct and exactly 2% off-mode is accepted.
    assert!(verdict(1000, 980, 32).writes_depth());
}

#[test]
fn zero_sampled_is_rejected() {
    // No pixels sampled (readback failed / empty buffer) is never "written".
    assert!(!verdict(0, 0, 0).writes_depth());
}

#[test]
fn jitter_is_a_two_by_two_grid_at_quarter_pixel() {
    // k % 4 selects one of four +-0.25 px positions; -0.25/0.25 are exact in f32.
    assert_eq!(jitter_px(0), (-0.25, -0.25));
    assert_eq!(jitter_px(1), (0.25, -0.25));
    assert_eq!(jitter_px(2), (-0.25, 0.25));
    assert_eq!(jitter_px(3), (0.25, 0.25));
    // The pattern repeats every four frames.
    assert_eq!(jitter_px(4), jitter_px(0));
    assert_eq!(jitter_px(5), jitter_px(1));
    assert_eq!(jitter_px(7), jitter_px(3));
}

// The constant assertion is a deliberate tripwire: the 896-byte camera buffer the
// decode accepts must always clear the MIN_LEN floor.
#[test]
#[allow(clippy::assertions_on_constants)]
fn camera_buffer_min_length_is_624() {
    // MIN_LEN = (POS_IDX + 4) * 4 with POS_IDX = 152. The 896-byte camera buffer the
    // decode accepts must clear this floor.
    assert_eq!(MIN_LEN, 624);
    assert!(896 >= MIN_LEN);
}