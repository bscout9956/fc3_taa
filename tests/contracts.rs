//! Pins the shared-section ABI that both proxy images and every external tool depend
//! on, plus the SHOWDEPTH label <-> shader-branch consistency.
//!
//! The proxy keeps its live settings in two named file-mapping sections
//! (`Local\FC3TAA_Cfg`, `Local\FC3TAA_Cam`) at fixed word offsets that
//! `tools/input/cfg_set.py`, `tools/input/cfg_showdepth.py`,
//! `research/taa_toggle.py` and `tools/ctl/fc3_ctl.py` hardcode from outside the process. A refactor that moves
//! an offset or renumbers a flag silently breaks every external consumer; these
//! tests make that drift loud.
//!
//! The SHOWDEPTH check guards the "stale mode" failure: the HUD combo labels and
//! the shader's descending `gResolve.z` branch chain must stay in lockstep.

use std::fs;
use taamod::{camera, cfg, game::gamestate};

fn manifest(path: &str) -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/").to_string() + path
}

#[test]
fn cfg_section_abi() {
    // tools/input/cfg_set.py: MAGIC=0, FLAGS_A=4, SHOWDEPTH=12; magic "FCcf".
    assert_eq!(cfg::MAGIC, 0x4643_4366);
    assert_eq!(cfg::SHM_NAME, "Local\\FC3TAA_Cfg");
    assert_eq!(cfg::OFF_MAGIC, 0);
    assert_eq!(cfg::OFF_FLAGS_A, 4);
    assert_eq!(cfg::OFF_SHOWDEPTH, 12);
}

// Constant assertions are deliberate tripwires: they pin the shared-section ABI
// layout (state words stay in the free gap between OFF_TAA_OFF and OFF_DSV).
#[test]
#[allow(clippy::assertions_on_constants)]
fn camera_and_state_section_abi() {
    // research/taa_toggle.py: pause/off flag at OFF_TAA_OFF=128 in Local\FC3TAA_Cam.
    // tools/ctl/fc3_ctl.py + AGENTS.md: state word at offset 132, pause latch at 136.
    assert_eq!(camera::SHM_NAME, "Local\\FC3TAA_Cam");
    assert_eq!(camera::OFF_TAA_OFF, 128);
    assert_eq!(gamestate::OFF_STATE, 132);
    assert_eq!(gamestate::OFF_PAUSE_SEEN, 136);
    // The state words live in the free gap between OFF_TAA_OFF (128) and OFF_DSV (200),
    // so publishing state never collides with an existing field.
    assert!(gamestate::OFF_STATE > camera::OFF_TAA_OFF);
    assert!(gamestate::OFF_PAUSE_SEEN + 4 <= 200);
}

#[test]
fn flags_a_bits_match_the_python_tool() {
    // tools/input/cfg_set.py header: B_TAA=1, B_CAM=256, B_JITTER=1024, B_CYCLIC=131072,
    // B_CRASHLOG=1048576.
    assert_eq!(cfg::B_TAA, 1);
    assert_eq!(cfg::B_CAM, 256);
    assert_eq!(cfg::B_JITTER, 1024);
    assert_eq!(cfg::B_CYCLIC, 131_072);
    assert_eq!(cfg::B_CRASHLOG, 1_048_576);
    // Every flag is a distinct single bit.
    let bits = [
        cfg::B_TAA, cfg::B_CAM, cfg::B_JITTER, cfg::B_CYCLIC, cfg::B_CRASHLOG,
    ];
    let mut seen = std::collections::HashSet::new();
    for b in bits {
        assert!(b.is_power_of_two(), "flag {b:x} is not a single bit");
        assert!(seen.insert(b), "duplicate flag bit {b:x}");
    }
}

#[test]
fn showdepth_modes_match_between_hud_and_shader() {
    let hud = fs::read_to_string(manifest("src/hud.rs")).expect("read src/hud.rs");
    let hlsl =
        fs::read_to_string(manifest("src/shaders/taa_resolve.hlsl")).expect("read src/shaders/taa_resolve.hlsl");

    // The HUD combo lists exactly six modes, in this order (index == gResolve.z value).
    assert!(
        hud.contains("const SHOWDEPTH_MODES: [&str; 6]"),
        "hud.rs SHOWDEPTH_MODES must declare six entries"
    );
    let modes = [
        "off",
        "depth (grayscale)",
        "reprojection validity mask",
        "history feedback pulse",
        "linearised depth",
        "rejection reason map",
    ];
    for m in modes {
        assert!(hud.contains(m), "hud.rs missing SHOWDEPTH label: {m}");
    }

    // The shader selects the modes descending on gResolve.z: 5,4,3,2,1 map to the
    // thresholds >4.5, >3.5, >2.5, >1.5, >0.5 (mode 0 falls through to the real resolve).
    for t in ["> 4.5", "> 3.5", "> 2.5", "> 1.5", "> 0.5"] {
        assert!(
            hlsl.contains(&format!("gResolve.z {t}")),
            "shader missing diagnostic branch gResolve.z {t}"
        );
    }
    assert!(
        hlsl.contains("gResolve.z"),
        "shader must read gResolve.z as the SHOWDEPTH selector"
    );
}
