//! Game integration: binary patching, in-process game-state detection, and
//! daylight/post-FX control.

pub(crate) mod gamepatch;
pub mod gamestate;
pub(crate) mod daylight;
pub(crate) mod teleport;
mod native_roll;
pub(crate) mod runtime_teleport;

pub(crate) unsafe fn install_native_roll() {
    let teleport = std::env::var_os("FC3_TAA_TELEPORT_SANDBOX").is_some();
    if teleport && native_roll::install() {
        runtime_teleport::install();
    }
}
