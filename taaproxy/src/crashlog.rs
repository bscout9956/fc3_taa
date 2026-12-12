//! Crash-investigation trace: entry/exit of the hooked D3D11 methods, DSV
//! transitions, capture source/destination pointers, GPU readback HRESULTs,
//! resolve spans and resource-destruction events, every line stamped with the
//! calling thread id.
//!
//! Emitted through the `log` facade with `target: "crashlog"`; the logger
//! backend routes that target to its own writer thread and its own file,
//! `logs/crash.log` — deliberately outside the proxy.log line budget and its
//! rotation: the trace that ends at a crash site must never be truncated by
//! menu-phase line spend, and the trace must never spend the main log's
//! budget either. Its own hard cap stops the writes with a single notice
//! instead of rotating.
//!
//! Levels: milestones use `cl!` (info), per-call enter/exit traces use `clt!`
//! (trace) — so `RUST_LOG=info` keeps the milestones and drops the
//! enter/exit firehose. Gated on `FC3_TAA_CRASHLOG=1` (`cfg::B_CRASHLOG`); when
//! disabled, a call site costs one `enabled()` check and nothing else —
//! callers must still guard any `format!` behind `enabled()`, since the
//! format itself runs before this module can decline the line.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

pub const CRASHLOG_PATH: &str = "C:/vibedev/fc3_taa/logs/crash.log";
/// Hard ceiling so a long unattended run cannot grow the file without bound.
/// The forensic value of the trace is its tail — the lines around the crash —
/// so exceeding the cap stops the writes with a single notice instead of
/// rotating or wrapping.
const MAX_LINES: u32 = 4_000_000;

static LINES: AtomicU32 = AtomicU32::new(0);
static CAPPED: AtomicBool = AtomicBool::new(false);
/// The env seed is startup-only (like every other cfg knob the HUD does not
/// touch), so the gate is cached once instead of re-read from shared memory
/// per call site.
static ENABLED: OnceLock<bool> = OnceLock::new();

pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| crate::cfg::crashlog())
}

/// Guarded milestone trace: `crate::cl!("fmt {}", args...)` formats and emits
/// at info level only when the trace is enabled and the level filter admits
/// info, so a disabled or coarser-filtered build pays one comparison and no
/// allocation.
#[macro_export]
macro_rules! cl {
    ($($arg:tt)*) => {
        if $crate::crashlog::enabled() && $crate::logger::level_enabled(log::Level::Info) {
            $crate::crashlog::line(format!($($arg)*));
        }
    };
}

/// Guarded per-call trace (enter/exit of hooked methods): same gate at trace
/// level, checked before the `format!` runs, so a coarser `RUST_LOG` drops the
/// firehose at zero cost while milestones through `cl!` stay.
#[macro_export]
macro_rules! clt {
    ($($arg:tt)*) => {
        if $crate::crashlog::enabled() && $crate::logger::level_enabled(log::Level::Trace) {
            $crate::crashlog::line_trace(format!($($arg)*));
        }
    };
}

pub fn tid() -> u32 {
    unsafe { GetCurrentThreadId() }
}

/// Admit one line against the hard cap; the notice is emitted once, past the
/// cap, so a run is never silently silent. False once the cap is spent.
fn admit() -> bool {
    let n = LINES.fetch_add(1, Ordering::Relaxed);
    if n >= MAX_LINES {
        if !CAPPED.swap(true, Ordering::Relaxed) {
            log::warn!(
                target: "crashlog",
                "### CRASHLOG LINE CAP EXHAUSTED — trace stops here"
            );
        }
        return false;
    }
    true
}

/// Write one gated, capped, thread-stamped milestone line (info level).
pub fn line(msg: impl AsRef<str>) {
    if !enabled() || !crate::logger::level_enabled(log::Level::Info) || !admit() {
        return;
    }
    log::info!(target: "crashlog", "tid={} {}", tid(), msg.as_ref());
}

/// Write one gated, capped, thread-stamped per-call trace line (trace level).
pub fn line_trace(msg: impl AsRef<str>) {
    if !enabled() || !crate::logger::level_enabled(log::Level::Trace) || !admit() {
        return;
    }
    log::trace!(target: "crashlog", "tid={} {}", tid(), msg.as_ref());
}
