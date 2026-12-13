//! Pins the jitter pattern and the camera-buffer floor.
//!
//!   * `camera::jitter_px` — the hardcoded 2x2 sub-pixel grid at +-0.25 px.
//!
//! (The `ProbeVerdict` content-gate tests that lived here pinned the removed
//! depth-capture path and went with it; the ReShade port's selection is
//! statistical, not content-gated.)

use taaproxy::camera::{jitter_px, MIN_LEN};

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