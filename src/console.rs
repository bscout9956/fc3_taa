//! The FC3 TAA proxy console: a Dear `ImGui` overlay toggled with the backtick
//! key, drawn inside the same Present-thread frame session as the Home HUD
//! (see `hud.rs` — one `ImGui` context, one draw pass, both windows).
//!
//! This is a **proxy-side** console: commands drive the mod's own knobs (the
//! `cfg` shared section, resolve/gamepatch runtime toggles) and print proxy
//! state. The `FCXConsole` UI itself is still gated off in retail single player
//! and the Lua `DoConsoleCommand` native is still stubbed (`docs/FCXCONSOLE.md`,
//! `docs/LAUNCH_COMMANDS.md`). An engine-command bridge (`game <cmd...>`) was
//! investigated 2026-12-27 and removed: it dispatches safely (returns without
//! hanging) but produces no observable engine effect in retail SP, so the
//! startup-queue `-execline`/`-exec` path remains the only working engine
//! command mechanism — see `docs/CONSOLE.md`.
//!
//! Threading: the same contract as the HUD. All `ImGui`-adjacent state lives in
//! a `thread_local` on the Present thread; `draw` is called from `hud::frame`
//! while the context is current, and commands execute synchronously on that
//! thread — which is also where the `gamepatch` overrides must run. The only
//! cross-thread surface is `CONSOLE_VISIBLE`, written by the key-poll thread
//! and read by `render_frame`'s session gate.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};

use dear_imgui_rs::sys as sys;
use dear_imgui_rs::{Condition, Ui};

use crate::{camera, cfg, game::gamepatch, game::gamestate, hud, resolve::taa};

// ---------------------------------------------------------------------------
// Visibility. Written by the key thread (backtick), read by `hud::render_frame`
// to gate the shared overlay session. Same atomic-only pattern as `HUD_VISIBLE`.
// ---------------------------------------------------------------------------

pub(crate) static CONSOLE_VISIBLE: AtomicBool = AtomicBool::new(false);

/// Set by `toggle()` (key thread), consumed by the first frame after opening:
/// parks keyboard focus on the input line, so typing works immediately without
/// a click first. A console that eats the first keystrokes is a console that
/// loses commands.
static FOCUS_NEXT: AtomicBool = AtomicBool::new(false);

/// Set by `toggle()` (key thread), consumed by the first frame after opening:
/// snaps the output to the newest line. The ImGui context is rebuilt on reopen
/// (teardown drops it when both windows close), so the output child restarts at
/// scroll 0 while `ConsoleState.last_scroll` still holds the previous session's
/// bottom — without this, the manual-scroll detector reads the fresh scroll_y as
/// a scroll-up and pins a reopened console at the top.
static SCROLL_BOTTOM: AtomicBool = AtomicBool::new(false);

/// History recall request, set by the message drain (which intercepts Up/Down
/// *before* they reach the text field) and consumed by the next `draw`. -1 =
/// older, +1 = newer, 0 = none. Doing it at the drain level is what makes
/// history work while the input box is focused: the arrows never reach `ImGui`'s
/// text widget, so they can't be eaten as caret movement.
static HIST_REQ: AtomicI8 = AtomicI8::new(0);

/// Intercept Up/Down keydowns for history while the console is open. Returns
/// true when the message was consumed as a history request (the caller must NOT
/// feed it to the `ImGui` backend). `VK_UP=0x26`, `VK_DOWN=0x28`.
pub(crate) fn intercept_history_key(msg: u32, wp: usize) -> bool {
    if !CONSOLE_VISIBLE.load(Ordering::Relaxed) {
        return false;
    }
    if (msg == 0x0100 || msg == 0x0104) && (wp == 0x26 || wp == 0x28) {
        HIST_REQ.store(if wp == 0x26 { -1 } else { 1 }, Ordering::Relaxed);
        return true;
    }
    false
}

fn take_history_request() -> i8 {
    HIST_REQ.swap(0, Ordering::Relaxed)
}

#[must_use]
pub fn console_visible() -> bool {
    CONSOLE_VISIBLE.load(Ordering::Relaxed)
}

/// Clear the transient input state (buffer + history cursor) between sessions.
/// Called from the HUD teardown on the Present thread when the last window
/// closes, so a half-typed command never leaks into the next console session.
pub fn reset() {
    CONSOLE.with(|st| {
        let mut s = st.borrow_mut();
        s.input.clear();
        s.hist_pos = None;
    });
}

/// Backtick handler, called from the key thread: flips the flag and logs. Build
/// and teardown happen on the Present thread, shared with the HUD — opening the
/// console arms the session ( wndproc subclass, keyboard/mouse patches), and
/// closing the last visible window tears it back down.
pub fn toggle() {
    let was_hidden = !CONSOLE_VISIBLE.fetch_xor(true, Ordering::Relaxed);
    let ms = crate::now_ms();
    if was_hidden {
        FOCUS_NEXT.store(true, Ordering::Relaxed);
        SCROLL_BOTTOM.store(true, Ordering::Relaxed);
        // Reset the observation counters so the close log only sees this session.
        hud::take_input_counters();
        log::info!("taa: CONSOLE opened ts_ms={ms}");
    } else {
        let (mouse, key, chr, swallowed) = hud::take_input_counters();
        log::info!(
            "taa: CONSOLE closed ts_ms={ms} msgs_while_open mouse={mouse} key={key} char={chr} swallowed={swallowed}"
        );
    }
}

// ---------------------------------------------------------------------------
// Console state (Present thread only).
// ---------------------------------------------------------------------------

struct Line {
    text: String,
    color: [f32; 4],
}

/// Output ring: the newest line sits at the back, the oldest at the front.
const MAX_OUT: usize = 300;
const HIST_MAX: usize = 64;
/// Height of the output child; the input line sits below it inside the window.
/// Vertical space reserved below the output child for the input row + spacing,
/// so the child can fill the rest and grow when the window is resized.
const INPUT_RESERVE: f32 = 60.0;

const PROMPT: [f32; 4] = [0.45, 0.7, 1.0, 1.0];
const OK: [f32; 4] = [0.35, 0.85, 0.5, 1.0];
const ERR: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const DIM: [f32; 4] = [0.62, 0.62, 0.62, 1.0];
const TEXT: [f32; 4] = [0.85, 0.85, 0.85, 1.0];

#[derive(Default)]
struct ConsoleState {
    input: String,
    /// Command history, oldest first. `hist_pos` is `None` while the user is
    /// typing fresh input; `Some(i)` while navigating.
    history: VecDeque<String>,
    hist_pos: Option<usize>,
    out: VecDeque<Line>,
    /// Auto-scroll the output child to the newest line when new output lands.
    follow: bool,
    /// The scroll position we parked last frame; comparing against the current
    /// position is how a manual scroll (wheel/drag) is detected.
    last_scroll: f32,
    /// The child's scroll position this frame (to re-arm follow on toggle-on).
    child_scroll: f32,
    /// Set by a history recall, consumed after the input widget is drawn: asks
    /// ImGui to re-read the (mutated) input buffer into its cached edit state and
    /// park the caret at the end. Replaces the old widget-id churn, which orphaned
    /// the single global edit state's active id and reset the caret to the start.
    reload_pending: bool,
    /// The greeting prints once per process (the `thread_local` outlives session
    /// rebuilds, like the HUD's `UiState`).
    greeted: bool,
}

thread_local! {
    // Written out rather than `ConsoleState::default()`: a `const` block cannot
    // call a non-const associated function (same arrangement as the HUD's UiState).
    static CONSOLE: RefCell<ConsoleState> = const {
        RefCell::new(ConsoleState {
            input: String::new(),
            history: VecDeque::new(),
            hist_pos: None,
            out: VecDeque::new(),
            follow: false,
            last_scroll: 0.0,
            child_scroll: 0.0,
            reload_pending: false,
            greeted: false,
        })
    };
}

fn out(s: &mut ConsoleState, color: [f32; 4], text: impl Into<String>) {
    s.out.push_back(Line { text: text.into(), color });
    while s.out.len() > MAX_OUT {
        s.out.pop_front();
    }
}

fn ok(s: &mut ConsoleState, text: impl Into<String>) {
    out(s, OK, text);
}

fn err(s: &mut ConsoleState, text: impl Into<String>) {
    out(s, ERR, text);
}

fn note(s: &mut ConsoleState, text: impl Into<String>) {
    out(s, DIM, text);
}

/// A knob's new value: `true` reads green, `false` reads red (an off state is
/// worth flagging, not celebrating).
fn set_val(s: &mut ConsoleState, text: &str, v: bool) {
    if v {
        out(s, OK, text);
    } else {
        out(s, ERR, text);
    }
}

// ---------------------------------------------------------------------------
// Drawing. Called from `hud::frame` while the `ImGui` context is current.
// ---------------------------------------------------------------------------

pub fn draw(ui: &Ui) {
    // The window's own close button writes `open` back; closing it is the same
    // as the backtick, and the Present thread's next `render_frame` tears the
    // session down when nothing is visible any more.
    let mut open = CONSOLE_VISIBLE.load(Ordering::Relaxed);
    let display_h = ui.io().display_size()[1];
    let win_w = 900.0;
    let win_h = 340.0;
    let top = (display_h - win_h - 10.0).max(10.0);

    ui.window("FC3 Console")
        .opened(&mut open)
        .size([win_w, win_h], Condition::FirstUseEver)
        .position([10.0, top], Condition::FirstUseEver)
        .build(|| {
            CONSOLE.with(|st| {
                let mut s = st.borrow_mut();
                if !s.greeted {
                    s.greeted = true;
                    note(&mut s, "FC3 TAA proxy console — type 'help' for commands.");
                    note(&mut s, "Proxy knobs + engine bridge: 'game <cmd>' runs engine console commands (docs/CONSOLE.md).");
                    s.follow = true;
                }

                // Up/Down recall history, console convention (the buffer is
                // replaced wholesale). The arrows are intercepted at the message
                // drain so the focused text field never eats them.
                let req = take_history_request();
                match req {
                    -1 => hist_prev(&mut s),
                    1 => hist_next(&mut s),
                    _ => {}
                }

                // Reopening must show the newest output. The ImGui context is
                // rebuilt on reopen (teardown drops it when both windows close), so
                // the output child restarts at scroll 0 while `last_scroll` still
                // holds the previous session's bottom; snapping here (instead of
                // running the manual-scroll detector) keeps a reopened console at
                // the newest line and re-arms auto-scroll.
                let force_bottom = SCROLL_BOTTOM.swap(false, Ordering::Relaxed);
                if force_bottom {
                    s.follow = true;
                }

                // Output child. Field-level borrows keep `s.input` free for the
                // input widget below.
                let out_lines = &s.out;
                let follow = s.follow;
                let last_set = s.last_scroll;
                // The child fills the window above the input row, so resizing the
                // console resizes the output too (a fixed height left dead space).
                let out_h = (ui.content_region_avail_height() - INPUT_RESERVE).max(60.0);
                let mut user_scrolled = false;
                let mut child_cur = 0.0;
                let mut new_scroll = last_set;
                ui.child_window("##console_out")
                    .size([0.0, out_h])
                    .border(true)
                    .build(ui, || {
                        for line in out_lines {
                            ui.text_colored(line.color, &line.text);
                        }
                        child_cur = ui.scroll_y();
                        if force_bottom {
                            // Open frame of a fresh session: jump to the newest line.
                            // The child's scroll_y is 0 on a rebuilt context and must
                            // not be mistaken for a manual scroll-up.
                            new_scroll = ui.scroll_max_y();
                            ui.set_scroll_y(new_scroll);
                        } else {
                            // A manual scroll (wheel or drag) moves the view away from
                            // the position we parked last frame: stop auto-scrolling so
                            // the operator's reading position is respected.
                            if follow && (child_cur - last_set).abs() > 0.5 {
                                user_scrolled = true;
                            }
                            // Park on the newest line only while auto-scroll is on AND
                            // this frame is not the one where the user first scrolled —
                            // snapping on the detection frame caused a one-scroll
                            // snap-back.
                            if follow && !user_scrolled {
                                new_scroll = ui.scroll_max_y();
                                ui.set_scroll_y(new_scroll);
                            } else {
                                new_scroll = child_cur;
                            }
                        }
                    });
                if user_scrolled {
                    s.follow = false;
                }
                s.last_scroll = new_scroll;
                s.child_scroll = child_cur;

                // Auto-scroll toggle. Turning it back on re-arms from the current
                // position so the manual-scroll detector does not fire at once.
                let was_follow = follow;
                ui.checkbox("auto-scroll", &mut s.follow);
                if !was_follow && s.follow {
                    s.last_scroll = s.child_scroll;
                }

                ui.set_next_item_width(ui.content_region_avail_width());
                // Consume the open request: focus the input on its first frame.
                if FOCUS_NEXT.swap(false, Ordering::Relaxed) {
                    unsafe { sys::igSetKeyboardFocusHere(0) };
                }
                // Stable widget id: a recalled entry is pushed into the cached edit
                // state through the reload flag below, not by churning the id (which
                // would orphan the single global edit state's active id).
                let submitted = ui
                    .input_text("##console_cmd", &mut s.input)
                    .enter_returns_true(true)
                    .hint("command | Enter runs it | Up/Down history | backtick closes")
                    .build();
                if s.reload_pending {
                    s.reload_pending = false;
                    // Re-read the buffer a history recall just mutated into the edit
                    // state, caret at the end. Only meaningful while the field holds
                    // the global edit state (i.e. is active); an inactive field already
                    // displays the buffer directly, so there is nothing to reload.
                    let state = unsafe { sys::igGetInputTextState(sys::igGetItemID()) };
                    if !state.is_null() {
                        unsafe { sys::ImGuiInputTextState_ReloadUserBufAndMoveToEnd(state) };
                    }
                }
                if submitted {
                    submit(&mut s);
                    // Keep the caret on the input after a command: Enter otherwise
                    // drops keyboard focus, so re-arm it for the next frame.
                    FOCUS_NEXT.store(true, Ordering::Relaxed);
                }
            });
        });

    if !open {
        CONSOLE_VISIBLE.store(false, Ordering::Relaxed);
        log::info!("taa: CONSOLE closed via window button ts_ms={}", crate::now_ms());
    }
}

// ---------------------------------------------------------------------------
// History navigation.
// ---------------------------------------------------------------------------

fn hist_prev(s: &mut ConsoleState) {
    if s.history.is_empty() {
        return;
    }
    let pos = match s.hist_pos {
        None => s.history.len() - 1,
        Some(p) => p.saturating_sub(1),
    };
    s.hist_pos = Some(pos);
    s.input = s.history[pos].clone();
    recall_refresh(s);
}

fn hist_next(s: &mut ConsoleState) {
    let Some(p) = s.hist_pos else { return };
    if p + 1 >= s.history.len() {
        s.hist_pos = None;
        s.input.clear();
    } else {
        s.hist_pos = Some(p + 1);
        s.input = s.history[p + 1].clone();
    }
    recall_refresh(s);
}

/// After a history recall mutates the input buffer, ask ImGui to re-read it into
/// the widget's cached edit state (caret to the end) and keep keyboard focus on
/// the field. Driven through the input-text state's reload flag rather than by
/// churning the widget id: this ImGui build keeps a *single global* edit state, so
/// a new id would orphan the active id and re-initialize the caret at the start
/// (the "writes in reverse after Up/Down" bug). The reload itself happens after
/// the widget is drawn — see `reload_pending` in `draw`.
fn recall_refresh(s: &mut ConsoleState) {
    s.reload_pending = true;
    FOCUS_NEXT.store(true, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Command execution. Runs on the Present thread (same thread the gamepatch
// overrides require), synchronously with the draw that submitted them.
// ---------------------------------------------------------------------------

fn submit(s: &mut ConsoleState) {
    let raw = s.input.trim().to_owned();
    if raw.is_empty() {
        return;
    }
    out(s, PROMPT, format!("> {raw}"));
    s.history.push_back(raw.clone());
    while s.history.len() > HIST_MAX {
        s.history.pop_front();
    }
    s.hist_pos = None;
    s.follow = true;
    s.input.clear();
    execute(s, &raw);
}

fn execute(s: &mut ConsoleState, raw: &str) {
    let mut toks = raw.split_whitespace();
    let Some(name) = toks.next() else { return };
    let args: Vec<&str> = toks.collect();
    match name {
        "help" | "?" | "h" => cmd_help(s, &args),
        "clear" => s.out.clear(),
        "dump" => cmd_dump(s),
        "hud" => {
            hud::toggle();
            ok(s, "HUD toggled (Home)");
        }
        "pause" => {
            let paused = taa::toggle_runtime();
            ok(s, format!("resolve paused = {paused}"));
        }
        "taa" => {
            if toggle_cmd(s, &args, cfg::taa_enabled, cfg::set_taa_enabled, "taa") {
                // Mode changes in the HUD clear history too: stale taps from the
                // previous mode would otherwise ride into the new one.
                taa::request_history_clear();
            }
        }
        "cyclic" => { toggle_cmd(s, &args, cfg::cyclic, cfg::set_cyclic, "cyclic"); }
        "weaponmask" => { toggle_cmd(s, &args, cfg::weapon_mask, cfg::set_weapon_mask, "weaponmask"); }
        "forceaccept" => { toggle_cmd(s, &args, cfg::force_accept, cfg::set_force_accept, "forceaccept"); }
        "ringlog" => { toggle_cmd(s, &args, cfg::ring_log, cfg::set_ring_log, "ringlog"); }
        "validate" => { toggle_cmd(s, &args, cfg::validation, cfg::set_validation, "validate"); }
        "jitter" => { toggle_cmd(s, &args, cfg::jitter, cfg::set_jitter, "jitter"); }
        "cam" => { toggle_cmd(s, &args, cfg::cam_watch, cfg::set_cam_watch, "cam"); }
        "diag" => { toggle_cmd(s, &args, cfg::diag, cfg::set_diag_enabled, "diag"); }
        "vsample" => { toggle_cmd(s, &args, cfg::vsample, cfg::set_vsample, "vsample"); }
        "fxaa" => { toggle_cmd(s, &args, get_fxaa, set_fxaa, "fxaa"); }
        "motionclarity" => { toggle_cmd(s, &args, cfg::motion_clarity, cfg::set_motion_clarity, "motionclarity"); }
        "staticedge" => { toggle_cmd(s, &args, cfg::static_edge_trial, cfg::set_static_edge_trial, "staticedge"); }
        "motionedge" => { toggle_cmd(s, &args, cfg::motion_edge_coverage, cfg::set_motion_edge_coverage, "motionedge"); }
        "jpat" => cmd_jpat(s, &args),
        "sharpen" => cmd_sharpen(s, &args),
        // palmvec is the legacy alias of the wind-foliage replay toggle.
        "foliagevec" | "palmvec" => { toggle_cmd(s, &args, cfg::foliage_vectors, cfg::set_foliage_vectors, "foliagevec"); }
        "autonpc" => { toggle_cmd(s, &args, cfg::auto_npc_vectors, cfg::set_auto_npc_vectors, "autonpc"); }
        "showdepth" => cmd_value_f32(s, &args, cfg::set_showdepth, "showdepth <0-5>", |v| (0.0..=5.0).contains(&v)),
        "skygeom" => cmd_value_f32(s, &args, cfg::set_skygeom, "skygeom <float>", |_| true),
        "hw" => cmd_value_f32(s, &args, cfg::set_history_weight, "hw <0-1>", |v| (0.0..=1.0).contains(&v)),
        "dt" => cmd_value_f32(s, &args, cfg::set_depth_threshold, "dt <float>", |_| true),
        "posw" => cmd_value_f32(s, &args, cfg::set_pos_w_tol, "posw <float>", |_| true),
        "depthrange" => cmd_value_f32(s, &args, cfg::set_depth_debug_range, "depthrange <5-200>", |v| (5.0..=200.0).contains(&v)),
        "logbudget" => cmd_logbudget(s, &args),
        "motionvec" => cmd_motionvec(s, &args),
        "postfx" => cmd_postfx(s, &args),
        // Runtime player teleport (session-only diagnostic; see teleport.rs).
        "tpdump" => cmd_tpdump(s),
        "tpglobals" => cmd_tpglobals(s),
        "tp" => cmd_tp(s, &args),
        other => err(s, format!("unknown command: {other:?} — type 'help'")),
    }
}

/// Read-only: resolve the player object and dump its raw memory layout, to
/// confirm the 3D position offsets before any write (the Lua entity layout and
/// the FCE object layout disagree on `+0x2c`; see
/// `research/TELEPORT_FEASIBILITY.md` §Q1).
fn cmd_tpdump(s: &mut ConsoleState) {
    match unsafe { crate::game::teleport::dump_player() } {
        Ok(text) => ok(s, text),
        Err(e) => err(s, format!("tpdump: {e}")),
    }
}

/// Read-only: globals-window / export / prologue state of the engine module
/// (see `teleport::globals`). Diagnoses the null ObjectManager singleton.
fn cmd_tpglobals(s: &mut ConsoleState) {
    ok(s, unsafe { crate::game::teleport::globals() });
}

fn cmd_tp(s: &mut ConsoleState, args: &[&str]) {
    const USAGE: &str = "usage: tp <x> <y> <z> <yaw> <pitch> <roll> (angles in degrees)";
    if args.len() != 6 {
        err(s, USAGE);
        return;
    }
    if gamestate::poll() != Some(gamestate::STATE_IN_GAME) {
        err(s, "tp: not in-game — load a world first");
        return;
    }
    let mut vals = [0f32; 6];
    for (i, (slot, a)) in vals.iter_mut().zip(args.iter()).enumerate() {
        let bound = match i { 0..=2 => 10000.0, 4 => 89.0, _ => 180.0 };
        match a.parse::<f32>() {
            Ok(v) if v.is_finite() && v.abs() <= bound => *slot = v,
            _ => {
                err(s, format!("tp: {a:?} must be within ±{bound}. {USAGE}"));
                return;
            }
        }
    }
    match crate::game::runtime_teleport::request(vals) {
        Ok(()) => ok(s, "tp: queued for the player update"),
        Err(e) => err(s, format!("tp: {e}")),
    }
}

// Argument parsing helpers.

/// `name [0|1|on|off|true|false|yes|no]` — with an argument, set it; without,
/// flip. Errors name the offending token instead of the whole usage string.
fn toggle_cmd(
    s: &mut ConsoleState,
    args: &[&str],
    get: fn() -> bool,
    set: fn(bool),
    name: &str,
) -> bool {
    match arg_bool(args) {
        Ok(Some(v)) => {
            set(v);
            set_val(s, &format!("{name} = {v}"), v);
            true
        }
        Ok(None) => {
            let v = !get();
            set(v);
            set_val(s, &format!("{name} = {v} (toggled)"), v);
            true
        }
        Err(e) => {
            err(s, e);
            false
        }
    }
}

fn arg_bool(args: &[&str]) -> Result<Option<bool>, String> {
    match args.first() {
        None => Ok(None),
        Some(a) => match a.to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" => Ok(Some(false)),
            "1" | "on" | "true" | "yes" => Ok(Some(true)),
            other => Err(format!("expects 0|1 (got {other:?})")),
        },
    }
}

/// One required float argument, range-checked by `valid` before the setter runs.
fn cmd_value_f32(
    s: &mut ConsoleState,
    args: &[&str],
    set: fn(f32),
    usage: &str,
    valid: impl Fn(f32) -> bool,
) {
    let Some(a) = args.first() else {
        err(s, format!("usage: {usage}"));
        return;
    };
    let Ok(v) = a.parse::<f32>() else {
        err(s, format!("usage: {usage} (expected a number, got {a:?})"));
        return;
    };
    if !valid(v) {
        err(s, format!("usage: {usage} (got {v})"));
        return;
    }
    set(v);
    ok(s, format!("set -> {v}"));
}

fn cmd_jpat(s: &mut ConsoleState, args: &[&str]) {
    match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
        Some("halton") => {
            cfg::set_jitter_pattern(cfg::JPAT_HALTON);
            ok(s, "jpat = halton");
        }
        Some("rook") => {
            cfg::set_jitter_pattern(cfg::JPAT_ROOK);
            ok(s, "jpat = rook");
        }
        _ => err(s, "usage: jpat <halton|rook>"),
    }
}

/// `sharpen` shows the state; `sharpen <0|1>` toggles; `sharpen <0|1> <amount>`
/// also sets the unsharp strength (0-1, clamped by the setter).
fn cmd_sharpen(s: &mut ConsoleState, args: &[&str]) {
    match args {
        [] => ok(s, format!("sharpen = {} (amt = {})", cfg::sharpen(), cfg::sharpen_amount())),
        [v] => match *v {
            "0" => {
                cfg::set_sharpen(false);
                ok(s, "sharpen = off");
            }
            "1" => {
                cfg::set_sharpen(true);
                ok(s, "sharpen = on");
            }
            _ => err(s, "usage: sharpen [0|1] [amount]"),
        },
        [v, a] => {
            let Ok(amt) = a.parse::<f32>() else {
                err(s, format!("usage: sharpen [0|1] [amount] (expected a number, got {a:?})"));
                return;
            };
            if !(0.0..=1.0).contains(&amt) {
                err(s, format!("usage: sharpen [0|1] [amount] (amount {amt} outside 0-1)"));
                return;
            }
            match *v {
                "0" => cfg::set_sharpen(false),
                "1" => cfg::set_sharpen(true),
                _ => {
                    err(s, "usage: sharpen [0|1] [amount]");
                    return;
                }
            }
            cfg::set_sharpen_amount(amt);
            ok(s, format!("sharpen = {} (amt = {})", cfg::sharpen(), cfg::sharpen_amount()));
        }
        _ => err(s, "usage: sharpen [0|1] [amount]"),
    }
}

fn cmd_logbudget(s: &mut ConsoleState, args: &[&str]) {
    let Some(a) = args.first() else {
        err(s, "usage: logbudget <lines>");
        return;
    };
    let Ok(v) = a.parse::<u32>() else {
        err(s, format!("usage: logbudget <lines> (got {a:?})"));
        return;
    };
    cfg::set_log_budget(v);
    ok(s, format!("logbudget = {v} (counter reopened)"));
}

/// `motionvec [0|1] [radius]` — toggle/set the flag, optionally the search
/// radius in one step.
fn cmd_motionvec(s: &mut ConsoleState, args: &[&str]) {
    let want = match arg_bool(args) {
        Ok(v) => v,
        Err(e) => {
            err(s, format!("usage: motionvec [0|1] [radius 1-8] ({e})"));
            return;
        }
    };
    let radius = match args.get(1) {
        Some(a) => {
            if let Ok(v) = a.parse::<f32>() {
                Some(v)
            } else {
                err(s, format!("usage: motionvec [0|1] [radius 1-8] (radius {a:?} is not a number)"));
                return;
            }
        }
        None => None,
    };
    match want {
        Some(v) => cfg::set_motion_vector(v),
        None => cfg::set_motion_vector(!cfg::motion_vector()),
    }
    if let Some(r) = radius {
        cfg::set_motion_radius(r);
    }
    ok(
        s,
        format!(
            "motionvec = {} radius = {}",
            cfg::motion_vector(),
            cfg::motion_radius()
        ),
    );
}

/// `postfx <effect 0-3> <mode 0-2>` — same overrides as the HUD's Post FX tab
/// (motion blur, gameplay dof, cinematic dof, fxaa; game preset/off/on).
fn cmd_postfx(s: &mut ConsoleState, args: &[&str]) {
    const EFFECT_NAMES: [&str; 4] = ["motion blur", "gameplay dof", "cinematic dof", "fxaa"];
    const MODE_NAMES: [&str; 3] = ["game preset", "off", "on"];
    if args.len() != 2 {
        err(s, "usage: postfx <effect 0-3> <mode 0-2>  (0 motion blur, 1 gameplay dof, 2 cinematic dof, 3 fxaa)");
        return;
    }
    let Ok(effect) = args[0].parse::<usize>() else {
        let a = args[0];
        err(s, format!("usage: postfx <effect 0-3> (got {a:?})"));
        return;
    };
    let Ok(mode) = args[1].parse::<usize>() else {
        let a = args[1];
        err(s, format!("usage: postfx <mode 0-2> (got {a:?})"));
        return;
    };
    if effect >= EFFECT_NAMES.len() || mode >= MODE_NAMES.len() {
        err(s, "usage: postfx <effect 0-3> <mode 0-2>");
        return;
    }
    if effect == 3 {
        gamepatch::set_fxaa_mode(mode);
    } else {
        // Render-thread override; the console executes on the Present thread.
        unsafe { gamepatch::set_post_fx_mode(effect, mode) };
    }
    ok(s, format!("postfx {} = {}", EFFECT_NAMES[effect], MODE_NAMES[mode]));
}

fn get_fxaa() -> bool {
    !cfg::fxaa_off()
}

fn set_fxaa(v: bool) {
    cfg::set_fxaa_off(!v);
}

fn cmd_help(s: &mut ConsoleState, args: &[&str]) {
    if let Some(name) = args.first() {
        match COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name)) {
            Some(c) => {
                ok(s, format!("{} — {}", c.name, c.desc));
                note(s, format!("usage: {}", c.usage));
            }
            None => err(s, format!("unknown command: {name:?} — type 'help'")),
        }
        return;
    }
    note(s, "commands:");
    for c in COMMANDS {
        out(s, TEXT, format!("  {:<14} {}", c.name, c.desc));
    }
    note(s, "backtick closes the console | Home toggles the HUD | F9 toggles resolve pause");
    note(s, "startup-only (env, not console): FC3_TAA_CRASHLOG, FC3_TAA_DUMP, FC3_TAA_HUDTEST, FC3_TAA_NOHOOKS");
}

/// State summary: game flow, resolve health, camera/patch counters, and the
/// full runtime cfg the console can drive. Read-only; every line is safe to
/// print from the Present thread.
fn cmd_dump(s: &mut ConsoleState) {
    let state = gamestate::poll().map_or("unresolved", gamestate::state_name);
    let (bw, bh) = taa::back_size();
    let (notes, decoded) = camera::stats();
    let (patched, rejected) = camera::patch_stats();
    out(
        s,
        TEXT,
        format!(
            "state = {state} | back = {bw}x{bh} | resolve #{} | paused = {} | history = {}",
            taa::resolve_count(),
            taa::runtime_paused(),
            taa::history_valid(),
        ),
    );
    out(
        s,
        TEXT,
        format!(
            "depth = {} | camera = {} | camera decoded = {decoded} (notes {notes}) | patches = {patched} (rejected {rejected})",
            taa::depth_mode_name(),
            if taa::camera_stale() { "stale" } else { "ok" },
        ),
    );
    out(
        s,
        DIM,
        format!(
            "cfg: taa = {} | cyclic = {} | clarity = {} | staticedge = {} | jitter = {} | jpat = {} | cam = {} | diag = {}",
            cfg::taa_enabled(),
            cfg::cyclic(),
            cfg::motion_clarity(),
            cfg::static_edge_trial(),
            cfg::jitter(),
            cfg::jitter_pattern_name(),
            cfg::cam_watch(),
            cfg::diag(),
        ),
    );
    out(
        s,
        DIM,
        format!(
            "cfg: validate = {} | vsample = {} | weaponmask = {} | forceaccept = {} | ringlog = {} | fxaa = {}",
            cfg::validation(),
            cfg::vsample(),
            cfg::weapon_mask(),
            cfg::force_accept(),
            cfg::ring_log(),
            get_fxaa(),
        ),
    );
    out(
        s,
        DIM,
        format!(
            "cfg: foliagevec = {} | motionvec = {} | mvradius = {} | skygeom = {} | showdepth = {} | hw = {} | dt = {} | posw = {} | depthrange = {}",
            cfg::foliage_vectors(),
            cfg::motion_vector(),
            cfg::motion_radius(),
            cfg::skygeom(),
            cfg::showdepth(),
            cfg::history_weight(),
            cfg::depth_threshold(),
            cfg::pos_w_tol(),
            cfg::depth_debug_range(),
        ),
    );
    out(
        s,
        DIM,
        format!(
            "log: {}/{} captured{} | crashlog = {} | dump = {} (startup-only flags)",
            crate::log_lines(),
            cfg::log_budget(),
            if crate::log_exhausted() { " (EXHAUSTED)" } else { "" },
            cfg::crashlog(),
            cfg::dump(),
        ),
    );
}

// ---------------------------------------------------------------------------
// Command table (help text).
// ---------------------------------------------------------------------------

struct Cmd {
    name: &'static str,
    usage: &'static str,
    desc: &'static str,
}

const COMMANDS: &[Cmd] = &[
    Cmd { name: "help", usage: "help [command]", desc: "list commands, or usage for one" },
    Cmd { name: "clear", usage: "clear", desc: "clear the output" },
    Cmd { name: "dump", usage: "dump", desc: "print proxy + engine state summary" },
    Cmd { name: "hud", usage: "hud", desc: "toggle the Home diagnostics HUD" },
    Cmd { name: "pause", usage: "pause", desc: "toggle resolve pause (same as F9)" },
    Cmd { name: "taa", usage: "taa [0|1]", desc: "temporal resolve on/off (clears history)" },
    Cmd { name: "cyclic", usage: "cyclic [0|1]", desc: "cyclic phase pattern" },
    Cmd { name: "motionclarity", usage: "motionclarity [0|1]", desc: "prefer motion clarity over settled edges" },
    Cmd { name: "staticedge", usage: "staticedge [0|1]", desc: "static-path edge diagnostic trial" },
    Cmd { name: "weaponmask", usage: "weaponmask [0|1]", desc: "mask the viewmodel weapon from resolve" },
    Cmd { name: "forceaccept", usage: "forceaccept [0|1]", desc: "accept every history tap (diagnostic)" },
    Cmd { name: "ringlog", usage: "ringlog [0|1]", desc: "history ring logging" },
    Cmd { name: "validate", usage: "validate [0|1]", desc: "stage-6 per-capture depth validation" },
    Cmd { name: "vsample", usage: "vsample [0|1]", desc: "contract R sample validation" },
    Cmd { name: "jitter", usage: "jitter [0|1]", desc: "projection jitter" },
    Cmd { name: "jpat", usage: "jpat <halton|rook>", desc: "jitter pattern" },
    Cmd { name: "sharpen", usage: "sharpen [0|1] [amount]", desc: "post-resolve sharpen (off by default)" },
    Cmd { name: "foliagevec", usage: "foliagevec [0|1]", desc: "wind-foliage vector replay (opt-in; legacy alias palmvec)" },
    Cmd { name: "autonpc", usage: "autonpc [0|1]", desc: "automatic NPC vector replay (opt-in; runtime toggle)" },
    Cmd { name: "cam", usage: "cam [0|1]", desc: "camera decode watch" },
    Cmd { name: "diag", usage: "diag [0|1]", desc: "diagnostics markers" },
    Cmd { name: "fxaa", usage: "fxaa [0|1]", desc: "FXAA on/off (game override)" },
    Cmd { name: "motionedge", usage: "motionedge [0|1]", desc: "motion edge coverage diagnostic" },
    Cmd { name: "motionvec", usage: "motionvec [0|1] [radius 1-8]", desc: "object motion vectors (opt-in)" },
    Cmd { name: "showdepth", usage: "showdepth <0-5>", desc: "depth debug field 0=off" },
    Cmd { name: "skygeom", usage: "skygeom <float>", desc: "sky-onto-geometry history acceptance" },
    Cmd { name: "hw", usage: "hw <0-1>", desc: "history weight" },
    Cmd { name: "dt", usage: "dt <float>", desc: "depth threshold" },
    Cmd { name: "posw", usage: "posw <float>", desc: "position weight tolerance" },
    Cmd { name: "depthrange", usage: "depthrange <5-200>", desc: "depth debug range" },
    Cmd { name: "logbudget", usage: "logbudget <lines>", desc: "proxy log line ceiling (reopens counter)" },
    Cmd { name: "postfx", usage: "postfx <effect 0-3> <mode 0-2>", desc: "post FX override (blur/dof/fxaa)" },
];

// ---------------------------------------------------------------------------
// Unit tests: pure — no cfg section access, no ImGui.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> ConsoleState {
        ConsoleState::default()
    }

    #[test]
    fn arg_bool_accepts_the_documented_spellings() {
        for a in ["0", "off", "false", "no", "OFF"] {
            assert_eq!(arg_bool(&[a]), Ok(Some(false)), "{a}");
        }
        for a in ["1", "on", "true", "yes", "ON"] {
            assert_eq!(arg_bool(&[a]), Ok(Some(true)), "{a}");
        }
        assert_eq!(arg_bool(&[]), Ok(None));
        assert!(arg_bool(&["maybe"]).is_err());
    }

    #[test]
    fn history_walks_both_ways_and_clears_at_the_end() {
        let mut s = state();
        for c in ["a", "b", "c"] {
            s.history.push_back(c.to_owned());
        }
        hist_prev(&mut s);
        assert_eq!(s.input, "c");
        hist_prev(&mut s);
        assert_eq!(s.input, "b");
        hist_next(&mut s);
        assert_eq!(s.input, "c");
        hist_next(&mut s);
        assert_eq!(s.input, "");
        assert_eq!(s.hist_pos, None);
    }

    #[test]
    fn history_is_bounded() {
        let mut s = state();
        for i in 0..(HIST_MAX + 10) {
            s.history.push_back(format!("cmd{i}"));
            while s.history.len() > HIST_MAX {
                s.history.pop_front();
            }
        }
        assert_eq!(s.history.len(), HIST_MAX);
        assert_eq!(s.history.front().unwrap(), "cmd10");
    }

    #[test]
    fn output_ring_is_bounded() {
        let mut s = state();
        for i in 0..(MAX_OUT + 20) {
            out(&mut s, TEXT, format!("line {i}"));
        }
        assert_eq!(s.out.len(), MAX_OUT);
        assert_eq!(s.out.back().unwrap().text, format!("line {}", MAX_OUT + 19));
    }

    #[test]
    fn command_table_names_are_unique_and_have_usage() {
        let mut seen: Vec<&str> = Vec::new();
        for c in COMMANDS {
            assert!(!c.name.is_empty() && !c.usage.is_empty() && !c.desc.is_empty());
            assert!(!seen.contains(&c.name), "duplicate command {}", c.name);
            seen.push(c.name);
        }
    }
}
