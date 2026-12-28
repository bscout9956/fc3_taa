//! Game integration: binary patching, in-process game-state detection, and
//! daylight/post-FX control.

pub(crate) mod gamepatch;
pub mod gamestate;
pub(crate) mod daylight;
pub(crate) mod teleport;