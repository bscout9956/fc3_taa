//! Crash-investigation trace: entry/exit of the hooked D3D11 methods, DSV
//! transitions, capture source/destination pointers, GPU readback HRESULTs,
//! resolve spans and resource-destruction events, every line stamped with the
//! calling thread id.
//!
//! Gated on FC3_TAA_CRASHLOG=1 (cfg::B_CRASHLOG) and written to its own
//! `logs/crash.log`, deliberately outside the proxy.log line budget: the trace
//! that ends at a crash site must never be truncated by menu-phase line spend,
//! and the trace must never spend the main log's budget either. When disabled,
//! a call site costs one `enabled()` check and nothing else — callers must
//! still guard any `format!` behind `enabled()`, since the format itself runs
//! before this module can decline the line.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

const CRASHLOG_PATH: &str = "C:/vibedev/fc3_taa/logs/crash.log";
/// Hard ceiling so a long unattended run cannot grow the file without bound.
/// The forensic value of the trace is its tail — the lines around the crash —
/// so exceeding the cap stops the writes with a single notice instead of
/// rotating or wrapping.
const MAX_LINES: u32 = 4_000_000;

static LINES: AtomicU32 = AtomicU32::new(0);
static CAPPED: AtomicBool = AtomicBool::new(false);
static FILE: Mutex<Option<File>> = Mutex::new(None);
/// The env seed is startup-only (like every other cfg knob the HUD does not
/// touch), so the gate is cached once instead of re-read from shared memory
/// per call site.
static ENABLED: OnceLock<bool> = OnceLock::new();

pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| crate::cfg::crashlog())
}

/// Guarded trace line: `crate::cl!("fmt {}", args...)` formats and writes only
/// when the trace is enabled, so a disabled build pays one enabled() check and
/// no allocation. Plain `crashlog::line(...)` callers still pay the format!
/// before the gate can decline the line — use the macro on hot paths.
#[macro_export]
macro_rules! cl {
    ($($arg:tt)*) => {
        if $crate::crashlog::enabled() {
            $crate::crashlog::line(format!($($arg)*));
        }
    };
}

pub fn tid() -> u32 {
    unsafe { GetCurrentThreadId() }
}

/// Write one gated, capped, thread-stamped line: `[ts_ms] tid=<id> <msg>`.
pub fn line(msg: impl AsRef<str>) {
    if !enabled() {
        return;
    }
    let n = LINES.fetch_add(1, Ordering::Relaxed);
    if n >= MAX_LINES {
        if !CAPPED.swap(true, Ordering::Relaxed) {
            write_raw("### CRASHLOG LINE CAP EXHAUSTED — trace stops here");
        }
        return;
    }
    write_raw(msg);
}

fn write_raw(msg: impl AsRef<str>) {
    let mut guard = FILE.lock().unwrap();
    if guard.is_none() {
        if let Some(parent) = std::path::Path::new(CRASHLOG_PATH).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        *guard = OpenOptions::new().create(true).append(true).open(CRASHLOG_PATH).ok();
    }
    if let Some(f) = guard.as_mut() {
        let _ = writeln!(f, "[{}] tid={} {}", crate::now_ms(), tid(), msg.as_ref());
    }
}