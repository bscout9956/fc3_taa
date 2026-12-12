//! Leveled logging: the `log` facade with an async file backend.
//!
//! Call sites use the standard macros (`info!`, `warn!`, `error!`, `debug!`).
//! A background writer thread owns the file: records travel over an mpsc
//! channel, are batched, written through a `BufWriter`, and flushed once per
//! batch, so the render thread never blocks on disk I/O. Size-based rotation
//! bounds `logs/proxy.log` without a manual rotate before every run.
//!
//! Semantics carried over from the old hand-rolled `log()`:
//! - millisecond timestamps (whole-second resolution made correlation
//!   inconclusive — see git history);
//! - the line-count budget with its once-only exhaustion notice, the marker-line
//!   exemption (`taa: resolve` / `### `), and the HUD budget-generation reset;
//! - verbosity filtering: `FC3_TAA_LOG` (falling back to `RUST_LOG`) sets the
//!   max level; default is `trace`, i.e. everything the old logger wrote.
//!
//! `logs/crash.log` (crashlog.rs) keeps its own file, cap, and gate, but is
//! emitted through this same pipeline: records with `target: "crashlog"` are
//! routed to a second writer thread, so they get the batched async writes and
//! `RUST_LOG` level control while staying outside the proxy.log budget.

use log::{Level, LevelFilter, Metadata, Record};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Once, OnceLock};

const LOG_PATH: &str = "C:/vibedev/fc3_taa/logs/proxy.log";
/// Rotate once the active file passes this size; keep this many generations
/// (`proxy.log.1` newest ... `proxy.log.4` oldest, then dropped).
const ROTATE_BYTES: u64 = 16 * 1024 * 1024;
const ROTATE_KEEP: usize = 4;

struct Entry {
    ts_ms: u64,
    level: Level,
    msg: String,
}

static TX: OnceLock<Sender<Entry>> = OnceLock::new();
/// Second channel for `target: "crashlog"` records (crashlog.rs).
static TX_CRASH: OnceLock<Sender<Entry>> = OnceLock::new();
static LINES: AtomicU32 = AtomicU32::new(0);
static TRUNCATED_LOGGED: AtomicBool = AtomicBool::new(false);
/// cfg budget generation last seen by the logger; a HUD "reset counters" bumps
/// it, and `log()` clears the line count and the exhausted flag with it.
static LOG_GEN_SEEN: AtomicU32 = AtomicU32::new(u32::MAX);

/// Runtime level filter: `FC3_TAA_LOG`, else `RUST_LOG`, else trace (everything).
/// Unknown values fall back to trace so a typo never silences the log.
fn level_filter() -> LevelFilter {
    static FILTER: OnceLock<LevelFilter> = OnceLock::new();
    *FILTER.get_or_init(|| {
        let raw = std::env::var("FC3_TAA_LOG")
            .or_else(|_| std::env::var("RUST_LOG"))
            .unwrap_or_default();
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => LevelFilter::Off,
            "error" => LevelFilter::Error,
            "warn" => LevelFilter::Warn,
            "info" => LevelFilter::Info,
            "debug" => LevelFilter::Debug,
            _ => LevelFilter::Trace,
        }
    })
}

/// True when a line at `level` would actually be written. Checked by the
/// crashlog macros *before* `format!` runs, so a filtered-out line costs one
/// comparison instead of a format plus a cap count on the render thread.
pub(crate) fn level_enabled(level: Level) -> bool {
    (level as u8) <= (level_filter() as u8)
}

pub fn log_lines() -> u32 {
    LINES.load(Ordering::Relaxed)
}

pub fn log_exhausted() -> bool {
    TRUNCATED_LOGGED.load(Ordering::Relaxed)
}

struct ProxyLogger;

impl log::Log for ProxyLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= level_filter()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // A HUD budget reset re-opens the line counter: "reset diagnostic counters
        // and start a fresh capture" applies to the log as well.
        let gen = crate::cfg::budget_gen();
        if gen != LOG_GEN_SEEN.load(Ordering::Relaxed) {
            LOG_GEN_SEEN.store(gen, Ordering::Relaxed);
            LINES.store(0, Ordering::Relaxed);
            TRUNCATED_LOGGED.store(false, Ordering::Relaxed);
        }
        let msg = record.args().to_string();
        // Crash-trace records keep their own file and cap (counted in
        // crashlog.rs); they bypass the proxy.log budget entirely.
        if record.target() == "crashlog" {
            if let Some(tx) = TX_CRASH.get() {
                let _ = tx.send(Entry {
                    ts_ms: crate::now_ms(),
                    level: record.level(),
                    msg,
                });
            }
            return;
        }
        // Marker lines are exempt from the budget: they delimit the in-game window
        // and must survive a log that has already spent its lines.
        if !msg.starts_with("taa: resolve") && !msg.starts_with("### ") {
            let n = LINES.fetch_add(1, Ordering::Relaxed);
            if n >= crate::cfg::log_budget() {
                // Say so once, past the cap, so a run is never silently silent.
                if !TRUNCATED_LOGGED.swap(true, Ordering::Relaxed) {
                    let _ = TX.get().map(|tx| {
                        let _ = tx.send(Entry {
                            ts_ms: crate::now_ms(),
                            level: Level::Warn,
                            msg: format!("### LOG BUDGET EXHAUSTED at {n} lines"),
                        });
                    });
                }
                return;
            }
        }
        if let Some(tx) = TX.get() {
            let _ = tx.send(Entry {
                ts_ms: crate::now_ms(),
                level: record.level(),
                msg,
            });
        }
    }

    fn flush(&self) {}
}

/// Register the logger and start the writer thread. Idempotent; call once,
/// before any macro site can fire (`init()` does this first).
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let (tx, rx) = mpsc::channel();
        let _ = TX.set(tx);
        std::thread::Builder::new()
            .name("fc3taalog".into())
            .stack_size(64 * 1024)
            .spawn(move || writer_loop(rx, LOG_PATH, ROTATE_BYTES))
            .ok();
        // Crash trace: its own writer thread and file, no rotation (the cap in
        // crashlog.rs stops the writes instead).
        let (ctx, crx) = mpsc::channel();
        let _ = TX_CRASH.set(ctx);
        std::thread::Builder::new()
            .name("fc3taclog".into())
            .stack_size(64 * 1024)
            .spawn(move || writer_loop(crx, crate::crashlog::CRASHLOG_PATH, 0))
            .ok();
        // The static max level mirrors the env filter so the log macros
        // pre-filter at the call site — a filtered-out line never pays for
        // format!. The backend check in ProxyLogger::enabled() stays as a
        // second gate (same value, so it only ever agrees).
        static LOGGER: ProxyLogger = ProxyLogger;
        let filter = level_filter();
        let _ = log::set_logger(&LOGGER).map(|()| log::set_max_level(filter));
    });
}

fn writer_loop(rx: Receiver<Entry>, path: &str, rotate_bytes: u64) {
    let mut writer: Option<BufWriter<File>> = None;
    let mut active_size: u64 = 0;
    loop {
        let mut batch = Vec::new();
        // Block for the first record, then drain everything queued so far:
        // one syscall burst per batch instead of one per log line.
        match rx.recv() {
            Ok(e) => batch.push(e),
            Err(_) => break, // all senders dropped: nothing more will arrive
        }
        while let Ok(e) = rx.try_recv() {
            batch.push(e);
        }
        if batch.is_empty() {
            continue;
        }
        if writer.is_none() {
            let p = Path::new(path);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            active_size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            if rotate_bytes > 0 && active_size >= rotate_bytes {
                rotate(p);
                active_size = 0;
            }
            if let Ok(file) = OpenOptions::new().create(true).append(true).open(p) {
                writer = Some(BufWriter::with_capacity(64 * 1024, file));
            }
        }
        if let Some(w) = writer.as_mut() {
            for e in &batch {
                let _ = writeln!(w, "[{}] {} {}", e.ts_ms, e.level, e.msg);
            }
            active_size += batch.iter().map(|e| e.msg.len() as u64 + 24).sum::<u64>();
            let _ = w.flush();
            // Rotate lazily after the batch: rename costs one file op per
            // 16 MB, not per line.
            if rotate_bytes > 0 && active_size >= rotate_bytes {
                let _ = w.flush();
                drop(writer.take());
            }
        }
    }
    if let Some(mut w) = writer {
        let _ = w.flush();
    }
}

/// proxy.log -> proxy.log.1 -> ... -> proxy.log.<`ROTATE_KEEP`>, oldest dropped.
fn rotate(path: &Path) {
    let oldest = path.with_extension(format!("log.{ROTATE_KEEP}"));
    let _ = std::fs::remove_file(&oldest);
    for i in (1..ROTATE_KEEP).rev() {
        let from = path.with_extension(format!("log.{i}"));
        let to = path.with_extension(format!("log.{}", i + 1));
        let _ = std::fs::rename(&from, &to);
    }
    let _ = std::fs::rename(path, path.with_extension("log.1"));
}

