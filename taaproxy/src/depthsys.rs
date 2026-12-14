//! Stage-1 depth-system skeleton: `DeviceRegistry` plus the observation census.
//!
//! Spec: `docs/depth_architecture_review/REDESIGN_SPEC.md` Rev. 4.3, §7 stage 1
//! ("Device/context ownership + investigation ... no behavior change"), §1.2
//! (central owner), §6.2 (V1/V2/V3/V5/V9/V10 agenda).
//!
//! Observation-only by construction: nothing in this module decides capture,
//! selection, validation, or publication, and it issues no GPU commands except
//! the one read-only `ID3D11Multithread::GetMultithreadProtected()` query at
//! device creation (V9, §6.2). The census aggregates hook-site thread and
//! context identities into log lines; it never feeds policy.
//!
//! Census evidence classes per spec §10: V1/V8 context identity and V10
//! issuance-thread facts are reported as measured-or-inconclusive; the engine's
//! primary submission path bypasses all hooks (F7), so the census is partial
//! evidence by design and an inconclusive result stays inconclusive.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::taa::{qi, release, Guid};

// ---------------------------------------------------------------------------
// DeviceRegistry (spec §1.2, §4.3): DeviceId assigned at device creation.
// ---------------------------------------------------------------------------

pub type DeviceId = u32;

/// One registered device. `generation` is the per-device monotonic candidate
/// identity counter reserved for stage 3 (§4.2); stage 1 only initialises it.
pub struct DeviceEntry {
    pub id: DeviceId,
    pub dev: usize,
    pub ctx: usize,
    /// V9: `GetMultithreadProtected()` reading at creation; `None` when the
    /// `ID3D11Multithread` QI failed (logged once per device).
    pub mt_protected: Option<bool>,
    pub deferred_count: AtomicU64,
}

static DEVICES: Mutex<Vec<DeviceEntry>> = Mutex::new(Vec::new());
static NEXT_DEVICE_ID: AtomicU32 = AtomicU32::new(1);

/// IID_ID3D11Multithread, d3d11_4.h (SDK 10.0.26100.0):
/// 9B7E4E00-342C-4106-A19F-4F2704F689F0.
pub(crate) const IID_ID3D11_MULTITHREAD: Guid = Guid {
    data1: 0x9B7E4E00,
    data2: 0x342C,
    data3: 0x4106,
    data4: [0xA1, 0x9F, 0x4F, 0x27, 0x04, 0xF6, 0x89, 0xF0],
};

/// Vtable slot of `GetMultithreadProtected` in ID3D11Multithread: IUnknown
/// (3 slots) + Enter(3) + Leave(4) + SetMultithreadProtected(5) + Get(6).
const VT_GET_MT_PROTECTED: usize = 6;

type GetBoolFn = unsafe extern "system" fn(*mut c_void) -> i32;

/// Register a device/context pair. Idempotent per (dev, ctx): a repeated
/// registration of the same pointers returns the existing id (the factory path
/// reaches `on_device_created` more than once, hooks.rs:366-373).
///
/// # Safety
/// `dev`/`ctx` must be live D3D11 objects or null.
pub unsafe fn register_device(dev: *mut c_void, ctx: *mut c_void) -> DeviceId {
    let key = (dev as usize, ctx as usize);
    if let Some(entry) = DEVICES
        .lock()
        .ok()
        .and_then(|ds| ds.iter().find(|e| (e.dev, e.ctx) == key).map(|e| e.id))
    {
        return entry;
    }
    let id = NEXT_DEVICE_ID.fetch_add(1, Ordering::Relaxed);
    let mt_protected = query_multithread_protected(ctx);
    log::info!(
        "[devreg] device={id} dev={dev:p} ctx={ctx:p} multithread_protected={}",
        match mt_protected {
            Some(b) => if b { "TRUE" } else { "FALSE" },
            None => "unavailable",
        }
    );
    if let Ok(mut ds) = DEVICES.lock() {
        ds.push(DeviceEntry {
            id,
            dev: dev as usize,
            ctx: ctx as usize,
            mt_protected,
            deferred_count: AtomicU64::new(0),
        });
    }
    id
}

/// V9: read-only `GetMultithreadProtected()` via QI from the immediate context.
/// Documented default is OFF (spec §6.1 G5b), so FALSE is an expected reading.
///
/// # Safety
/// `ctx` must be a live immediate context or null.
unsafe fn query_multithread_protected(ctx: *mut c_void) -> Option<bool> {
    if ctx.is_null() {
        return None;
    }
    let mt = qi(ctx, &IID_ID3D11_MULTITHREAD);
    if mt.is_null() {
        log::warn!("[devreg] ID3D11Multithread QI failed ctx={ctx:p} — V9 unreadable");
        return None;
    }
    let get = *crate::taa::vt(mt).add(VT_GET_MT_PROTECTED);
    if get.is_null() {
        release(mt);
        log::warn!("[devreg] GetMultithreadProtected vtable slot null ctx={ctx:p}");
        return None;
    }
    let f: GetBoolFn = std::mem::transmute(get);
    let v = f(mt) != 0;
    release(mt);
    Some(v)
}

/// Bump a device's deferred-context counter (V2 census, E6). Returns the new
/// count for the caller's log line; 0 when no device entry matches.
pub fn note_deferred(dev: *mut c_void) -> u64 {
    let key = dev as usize;
    let mut guard = match DEVICES.lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    for e in guard.iter_mut() {
        if e.dev == key {
            let n = e.deferred_count.fetch_add(1, Ordering::Relaxed) + 1;
            return n;
        }
    }
    0
}

/// Snapshot of the registry for dumps: (id, dev, ctx, mt_protected).
pub fn device_snapshot() -> Vec<(DeviceId, usize, usize, Option<bool>)> {
    DEVICES
        .lock()
        .map(|ds| ds.iter().map(|e| (e.id, e.dev, e.ctx, e.mt_protected)).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Observation census (spec §6.2 V1/V3/V10; E1/E3).
// ---------------------------------------------------------------------------

/// Hook-site identifiers for the census. One row per (site, context pointer).
pub mod site {
    pub const OMSET_RT: u32 = 1;
    pub const OMSET_RT_CAP: u32 = 2;
    pub const OMSET_RT_UAV: u32 = 3;
    pub const CLEAR_DSV: u32 = 4;
    pub const SET_VIEWPORTS: u32 = 5;
    pub const UPDATE_SUBRES: u32 = 6;
    pub const PS_CB: u32 = 7;
    pub const VS_CB: u32 = 8;
    pub const GET_IMM_CTX: u32 = 9;
    pub const CREATE_DEFERRED: u32 = 10;
    pub const PRESENT: u32 = 11;
    pub const RESOLVE: u32 = 12;

    pub fn name(site: u32) -> &'static str {
        match site {
            OMSET_RT => "omset_rt",
            OMSET_RT_CAP => "omset_rt_cap",
            OMSET_RT_UAV => "omset_rt_uav",
            CLEAR_DSV => "clear_dsv",
            SET_VIEWPORTS => "set_viewports",
            UPDATE_SUBRES => "update_subresource",
            PS_CB => "ps_set_cb",
            VS_CB => "vs_set_cb",
            GET_IMM_CTX => "get_imm_ctx",
            CREATE_DEFERRED => "create_deferred",
            PRESENT => "present",
            RESOLVE => "resolve",
            _ => "unknown",
        }
    }
}

type RowKey = (u32, usize);

static ROWS: Mutex<BTreeMap<RowKey, Row>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Default)]
struct Row {
    calls: u64,
    threads: BTreeMap<u32, u64>,
}

extern "system" {
    fn GetCurrentThreadId() -> u32;
}

/// Record one hooked call: site, the context (or device) pointer the hook was
/// entered with, and the calling thread. Enqueue-free and GPU-free; a single
/// mutex critical section per call, no allocation on the hot path beyond the
/// map insert on first sight of a key.
pub fn note(site: u32, ptr: *mut c_void) {
    let tid = unsafe { GetCurrentThreadId() };
    if let Ok(mut rows) = ROWS.lock() {
        let row = rows.entry((site, ptr as usize)).or_default();
        row.calls += 1;
        *row.threads.entry(tid).or_insert(0) += 1;
    }
}

/// The resolve's own context, recorded once when `on_present` resolves it
/// (spec V1: correlate OM-hook contexts against the resolve's context).
pub fn note_resolve_ctx(ctx: *mut c_void) {
    note(site::RESOLVE, ctx);
}

/// Present-cadence census dump: one `[census]` line per (site, context) row.
/// Called from `thunk_present` every `DUMP_EVERY` presents so the log carries a
/// steady-state view without a per-call firehose.
const DUMP_EVERY: u64 = 1800;
static PRESENT_N: AtomicU64 = AtomicU64::new(0);

pub fn present_tick() {
    let n = PRESENT_N.fetch_add(1, Ordering::Relaxed) + 1;
    if n % DUMP_EVERY != 0 {
        return;
    }
    dump(&format!("tick{n}"));
}

pub fn dump(when: &str) {
    let rows = match ROWS.lock() {
        Ok(r) => r.clone(),
        Err(_) => return,
    };
    let devices = device_snapshot();
    log::info!("[census] dump={when} devices={}", devices.len());
    for (id, dev, ctx, mt) in devices {
        log::info!(
            "[census] device={id} dev={:p} ctx={:p} mt_protected={}",
            dev as *mut c_void,
            ctx as *mut c_void,
            match mt {
                Some(b) => if b { "TRUE" } else { "FALSE" },
                None => "unavailable",
            }
        );
    }
    for ((site, ptr), row) in rows {
        let threads: Vec<String> = row
            .threads
            .iter()
            .map(|(t, c)| format!("tid{t}x{c}"))
            .collect();
        log::info!(
            "[census] site={} ctx={:p} calls={} threads=[{}]",
            site::name(site),
            ptr as *mut c_void,
            row.calls,
            threads.join(" ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_are_monotonic_and_unique() {
        // Pure identity mechanics: no COM, no GPU (stage-1 readiness rule).
        let a = unsafe { register_device(std::ptr::null_mut(), std::ptr::null_mut()) };
        let b = unsafe { register_device(std::ptr::null_mut(), std::ptr::null_mut()) };
        assert_eq!(a, b, "same (dev,ctx) key must return the same id");
        let c = unsafe { register_device(0x1000 as *mut c_void, std::ptr::null_mut()) };
        assert!(c > b, "a new key gets a fresh id");
    }

    #[test]
    fn census_rows_aggregate_threads() {
        let ptr = 0x2000 as *mut c_void;
        let before = ROWS
            .lock()
            .unwrap()
            .get(&(site::OMSET_RT, 0x2000))
            .map(|r| r.calls)
            .unwrap_or(0);
        note(site::OMSET_RT, ptr);
        note(site::OMSET_RT, ptr);
        let rows = ROWS.lock().unwrap();
        let row = rows.get(&(site::OMSET_RT, 0x2000)).expect("row inserted");
        assert_eq!(row.calls, before + 2);
        assert_eq!(row.threads.len(), 1, "one thread per test process");
    }

    #[test]
    fn site_names_cover_every_id() {
        for s in 1..=12 {
            assert_ne!(site::name(s), "unknown");
        }
        assert_eq!(site::name(99), "unknown");
    }
}
