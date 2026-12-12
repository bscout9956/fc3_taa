//! Pins the game-state classification that the proxy computes in-process
//! (`taaproxy/src/gamestate.rs`) and that `tools/fc3_state.py` recomputes
//! out-of-process. The live suite (`tests/live_depth.py`, area `state`) checks the two
//! agree on a running game; these tests pin the decision logic itself, so a refactor
//! cannot silently change what counts as "in-game" or drift the two implementations
//! apart.
//!
//! `names` order is `[mainmenu, inprogress, gameload, pause, endofgame]` — the five
//! Ghidra name-object words. The decision uses ONLY `endofgame` (-> in-game) and then
//! `mainmenu` (-> main-menu). `inprogress`/`gameload` are recorded for diagnostics but
//! inert. `pause` is a one-way latch ("opened at least once"), never "paused now".
//!
//! Realistic pointer values below are from an observed run (pid 15444, 2026-12-09):
//! main-menu had endofgame=0; in-game had endofgame filled.

use taaproxy::gamestate::{classify, state_name, STATE_IN_GAME, STATE_MAIN_MENU, STATE_UNKNOWN};

fn names(mainmenu: u32, inprogress: u32, gameload: u32, pause: u32, endofgame: u32) -> [u32; 5] {
    [mainmenu, inprogress, gameload, pause, endofgame]
}

// Observed registration addresses (image base 0x10000000).
const OBS_MAINMENU: u32 = 0x68dc_c030;
const OBS_INPROGRESS: u32 = 0x68dc_ce54;
const OBS_GAMELOAD: u32 = 0x68e3_5dbc;
const OBS_ENDOFGAME: u32 = 0x68e5_4c0c;
const OBS_PAUSE: u32 = 0x68be_d000; // any non-zero = "pause menu opened once"

#[test]
fn endofgame_registered_is_in_game() {
    // The world-flow registration is the in-game signal on its own.
    assert_eq!(classify(names(0, 0, 0, 0, OBS_ENDOFGAME)), STATE_IN_GAME);
    // endofgame wins even when mainmenu is also registered (observed in-game status:
    // the mainmenu object stays present after the world loads).
    assert_eq!(
        classify(names(OBS_MAINMENU, 0, 0, 0, OBS_ENDOFGAME)),
        STATE_IN_GAME
    );
}

#[test]
fn mainmenu_without_endofgame_is_main_menu() {
    assert_eq!(
        classify(names(OBS_MAINMENU, OBS_INPROGRESS, OBS_GAMELOAD, 0, 0)),
        STATE_MAIN_MENU
    );
}

#[test]
fn nothing_registered_is_unknown() {
    assert_eq!(classify(names(0, 0, 0, 0, 0)), STATE_UNKNOWN);
}

#[test]
fn inprogress_and_gameload_are_inert() {
    // Neither decides anything on its own: both leave the state UNKNOWN.
    assert_eq!(classify(names(0, OBS_INPROGRESS, 0, 0, 0)), STATE_UNKNOWN);
    assert_eq!(classify(names(0, 0, OBS_GAMELOAD, 0, 0)), STATE_UNKNOWN);
}

#[test]
fn pause_latch_does_not_change_state() {
    // pause != 0 must not flip main-menu or in-game; it is a latch, not a level.
    assert_eq!(
        classify(names(OBS_MAINMENU, 0, 0, OBS_PAUSE, 0)),
        STATE_MAIN_MENU
    );
    assert_eq!(
        classify(names(0, 0, 0, OBS_PAUSE, OBS_ENDOFGAME)),
        STATE_IN_GAME
    );
}

#[test]
fn state_constants_match_the_python_mirror() {
    // tools/fc3_state.py: STATE_UNKNOWN=0, STATE_MAIN_MENU=1, STATE_IN_GAME=3.
    assert_eq!(STATE_UNKNOWN, 0);
    assert_eq!(STATE_MAIN_MENU, 1);
    assert_eq!(STATE_IN_GAME, 3);
}

#[test]
fn state_names_match_the_python_mirror() {
    // tools/fc3_state.py NAMES: {0: unknown, 1: main-menu, 3: in-game}.
    assert_eq!(state_name(STATE_UNKNOWN), "unknown");
    assert_eq!(state_name(STATE_MAIN_MENU), "main-menu");
    assert_eq!(state_name(STATE_IN_GAME), "in-game");
    // Anything the classifier cannot return falls through to "?".
    assert_eq!(state_name(2), "?");
    assert_eq!(state_name(4), "?");
    assert_eq!(state_name(999), "?");
}