//! Game-state detection, published into the shared camera section.
//!
//! The engine registers each state-class name object lazily, on first use, and
//! registration never un-registers. Reading those five words out of the loaded
//! `FC3_d3d11.dll` image distinguishes the main menu from the world, and records
//! whether the pause menu has ever been opened. Verified out-of-process by
//! `tools/fc3_state.py` on two separate game processes (2026-12-09); this module is
//! the same read, done in-process so any consumer of the section can pick the state
//! up without opening the game.
//!
//! Slot addresses are Ghidra addresses for a module based at 0x10000000, so the
//! runtime address is `module_base + (ghidra - 0x10000000)`.
//!
//! Known limitation: `pause` is a latched flag, so `STATE_PAUSE_SEEN` means "the pause
//! menu has been opened at least once this process", not "paused right now". There is
//! no current-pause signal in these words (`INPUT_INVENTORY.md`, `GHIDRA_FINDINGS` §10c).

use std::ffi::{c_void, c_char};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;

use crate::camera;

/// Ghidra addresses of the state-class name objects (image base 0x10000000).
const GHIDRA_MAINMENU: usize = 0x1287_EE5C; // CGRQueryIsGameInMainMenu
const GHIDRA_INPROGRESS: usize = 0x1287_EF58; // CGRQueryIsGameInProgress
const GHIDRA_GAMELOAD: usize = 0x1288_7768; // CFCXGRStateGameLoad
const GHIDRA_PAUSE: usize = 0x1288_BED0; // CFCXGRStatePause
const GHIDRA_ENDOFGAME: usize = 0x1288_9034; // CFCXGRStateEndOfGame
const IMAGE_BASE: usize = 0x1000_0000;

/// Words written into the section. 132..140 sits in the free gap between
/// `OFF_TAA_OFF` (128) and `OFF_DSV` (200), so nothing existing moves.
pub const OFF_STATE: usize = 132;
pub const OFF_PAUSE_SEEN: usize = 136;

pub const STATE_UNKNOWN: u32 = 0;
pub const STATE_MAIN_MENU: u32 = 1;
pub const STATE_IN_GAME: u32 = 3;

static BASE: AtomicU32 = AtomicU32::new(0);
static INIT: Once = Once::new();
static LAST: AtomicU32 = AtomicU32::new(u32::MAX);

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
}

#[allow(clippy::cast_possible_truncation)]  // HWND fits u32 on the i686 target; shared-memory word format
fn game_base() -> usize {
    let cached = BASE.load(Ordering::Relaxed);
    if cached != 0 {
        return cached as usize;
    }
    INIT.call_once(|| {
        let name = b"FC3_d3d11.dll\0";
        let h = unsafe { GetModuleHandleA(name.as_ptr().cast::<c_char>()) };
        if !h.is_null() {
            BASE.store(h as usize as u32, Ordering::Relaxed);
        }
    });
    BASE.load(Ordering::Relaxed) as usize
}

fn read_word(base: usize, ghidra: usize) -> u32 {
    unsafe { std::ptr::read_volatile((base + ghidra - IMAGE_BASE) as *const u32) }
}

/// Classify from the five name objects. Mirrors `tools/fc3_state.py::classify`.
#[must_use]
pub fn classify(names: [u32; 5]) -> u32 {
    // names order: mainmenu, inprogress, gameload, pause, endofgame
    if names[4] != 0 {
        STATE_IN_GAME
    } else if names[0] != 0 {
        STATE_MAIN_MENU
    } else {
        STATE_UNKNOWN
    }
}

/// Read the section-visible state words. Returns the classification, or None when
/// the game module is not resolved yet.
pub fn poll() -> Option<u32> {
    let base = game_base();
    if base == 0 {
        return None;
    }
    let names = [
        read_word(base, GHIDRA_MAINMENU),
        read_word(base, GHIDRA_INPROGRESS),
        read_word(base, GHIDRA_GAMELOAD),
        read_word(base, GHIDRA_PAUSE),
        read_word(base, GHIDRA_ENDOFGAME),
    ];
    let st = classify(names);
    let pause_seen = u32::from(names[3] != 0);
    if let Some(p) = camera::shared_mut() {
        unsafe {
            camera::write_u32(p, OFF_STATE, st);
            camera::write_u32(p, OFF_PAUSE_SEEN, pause_seen);
        }
    }
    if st != LAST.load(Ordering::Relaxed) {
        LAST.store(st, Ordering::Relaxed);
        log::info!(
            "gamestate: state={} mainmenu={:x} inprogress={:x} gameload={:x} pause={:x} endofgame={:x}",
            state_name(st), names[0], names[1], names[2], names[3], names[4]
        );
    }
    Some(st)
}

#[must_use]
pub fn state_name(st: u32) -> &'static str {
    match st {
        STATE_UNKNOWN => "unknown",
        STATE_MAIN_MENU => "main-menu",
        STATE_IN_GAME => "in-game",
        _ => "?",
    }
}