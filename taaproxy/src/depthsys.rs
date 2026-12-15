//! Stage-1 depth-system skeleton: `DeviceRegistry` plus the observation census.
//! Stage 3 adds the `CandidateRegistry` (identity + ownership, §7 stage-3 row):
//! structural `CandidateId`s with per-device generations, owned references,
//! Release-as-soft-state, policy eviction, and binding-driven discovery.
//! Stage 4 adds the `CaptureManager` (§7 stage-4 row, §1.6 budget, §1.7 K1):
//! the one capture mechanism — async GPU-to-GPU copy at OM unbind into a
//! budgeted slot pool, with `CaptureRecord` bookkeeping.
//! Stage 5 adds the `DepthSelector` + `PublishedDepthSlot` (§7 stage-5 row,
//! §1.4/§1.5/§1.9/§1.10): deterministic K2-aware selection in
//! `TrustedProvenance` mode, published through its own boundary with the
//! device-identity invariant.
//! Stage 7 retires the legacy path (§7 stage-7 row): `publish_depth_source`,
//! the `DEPTH_*` statics, the tracker's selection authority and the
//! `FC3_TAA_DEPTHSEL` switch are deleted — `depthsys` is the sole depth
//! authority, consumed by the resolve unconditionally.
//! Stage 6 adds the `ValidationManager` (§7 stage-6 row, §1.8, §1.3.1):
//! asynchronous validation of individual captures — staging ring + EVENT
//! queries enqueued enqueue-only after each K1 capture copy, Present-time
//! ingestion with stale-result dropping, contract-I published-slot integrity,
//! and the K3 diagnostics (`[vsrc]`/`[vcap]`/`[vslot]`/`[vsample]`), behind
//! the `FC3_TAA_VALIDATE` switch. Contract R is a fail-closed gate only:
//! the §1.7 issuance gate is unresolved (stage-1 V10 inconclusive), so no
//! equivalence result is admissible and none is emitted.
//!
//! Spec: `docs/depth_architecture_review/REDESIGN_SPEC.md` Rev. 4.3, §7 stage 1
//! ("Device/context ownership + investigation ... no behavior change"), §1.2
//! (central owner), §6.2 (V1/V2/V3/V5/V9/V10 agenda).
//!
//! Observation-only by construction outside the `CaptureManager`: nothing in
//! this module decides selection, validation, or publication, and the census
//! issues no GPU commands; the only GPU work is the `CaptureManager`'s proven
//! OM-unbind copy (K1) and the read-only
//! `ID3D11Multithread::GetMultithreadProtected()` query at device creation
//! (V9, §6.2). The census
//! aggregates hook-site thread and context identities into log lines; it never
//! feeds policy.
//!
//! Census evidence classes per spec §10: V1/V8 context identity and V10
//! issuance-thread facts are reported as measured-or-inconclusive; the engine's
//! primary submission path bypasses all hooks (F7), so the census is partial
//! evidence by design and an inconclusive result stays inconclusive.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use crate::taa::{
    addref, hr_name, qi, release, vt, Guid, SyncPtr, Tex2DDesc, TexGetDescFn, IID_ID3D11_TEXTURE2D,
    TEX_GET_DESC, DSV_GET_RESOURCE, BIND_DEPTH_STENCIL, CreateTexture2DFn, CreateSrvFn,
    SrvDesc, CopyResourceFn, CTX_COPY_RESOURCE, DEV_CREATE_TEXTURE2D, DEV_CREATE_SRV,
    SRV_DIM_TEXTURE2D, FMT_R24G8_TYPELESS, FMT_R24_UNORM_X8_TYPELESS, BIND_SHADER_RESOURCE,
    USAGE_DEFAULT, USAGE_STAGING, CPU_ACCESS_READ, MAP_READ, MappedSubresource, MapFn, UnmapFn,
    CreateQueryFn, GetDataFn, EndFn, QueryDesc, QUERY_EVENT, GETDATA_DONOTFLUSH, CTX_GET_DATA,
    CTX_END, DEV_CREATE_QUERY,
};

// ---------------------------------------------------------------------------
// DeviceRegistry (spec §1.2, §4.3): DeviceId assigned at device creation.
// ---------------------------------------------------------------------------

pub type DeviceId = u32;

/// One registered device. `next_gen` is the per-device monotonic candidate
/// identity counter (stage 3, §4.2): registrations draw fresh generations from
/// it, never reissue one.
pub struct DeviceEntry {
    pub id: DeviceId,
    pub dev: usize,
    pub ctx: usize,
    /// V9: `GetMultithreadProtected()` reading at creation; `None` when the
    /// `ID3D11Multithread` QI failed (logged once per device).
    pub mt_protected: Option<bool>,
    pub deferred_count: AtomicU64,
    /// Stage 3 (§4.2): per-device monotonic candidate-identity counter. Every
    /// registration draws a fresh value, so a recycled COM address can never
    /// inherit an earlier candidate's identity.
    pub next_gen: AtomicU64,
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
            next_gen: AtomicU64::new(0),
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

/// Generation for a context pointer (the OM hooks' `this`): the owning device's
/// counter when the context is registered, else sentinel device 0 with its own
/// monotonic counter — identities stay unique even without a registry entry,
/// and the mismatch is logged once (§4.2: generation never reissued, ever).
pub fn next_generation_for_ctx(ctx: *mut c_void) -> (DeviceId, u64) {
    let key = ctx as usize;
    if let Ok(ds) = DEVICES.lock() {
        if let Some(e) = ds.iter().find(|e| e.ctx == key) {
            return (e.id, e.next_gen.fetch_add(1, Ordering::Relaxed) + 1);
        }
    }
    fallback_generation(ctx)
}

/// Same, keyed by the device pointer (the `CreateTexture2D` hook's `this`).
pub fn next_generation_for_dev(dev: *mut c_void) -> (DeviceId, u64) {
    let key = dev as usize;
    if let Ok(ds) = DEVICES.lock() {
        if let Some(e) = ds.iter().find(|e| e.dev == key) {
            return (e.id, e.next_gen.fetch_add(1, Ordering::Relaxed) + 1);
        }
    }
    fallback_generation(dev)
}

fn fallback_generation(ptr: *mut c_void) -> (DeviceId, u64) {
    let g = FALLBACK_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    if FALLBACK_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::warn!(
            "[devreg] {ptr:p} not in DeviceRegistry — candidate identities fall back to device 0"
        );
    }
    (0, g)
}

// ---------------------------------------------------------------------------
// CandidateRegistry (stage 3: spec §1.3, §4.2, §7 stage-3 row).
//
// Identity is structural: `CandidateId { device_id, generation }`. COM addresses
// are handles inside a record, never keys — the registry holds the only
// long-lived reference per candidate, so an address cannot be recycled while
// its entry lives, and a registration at a recycled address always draws a
// fresh generation. An observed `Release` is a soft `engine_released` flag and
// never retires an entry (§4.2); retirement happens only by the policy
// eviction below or device teardown.
//
// Discovery is binding-driven (user decision 2026-12-14): stage 2 proved the
// hooked `CreateTexture2D` path never sees FC3's depth resources — the reshade
// typeless rewrite intercepts every single-sample depth-stencil descriptor
// before the `BIND_DEPTH_STENCIL` branch — while the OM-binding hooks
// demonstrably do: a DSV bound through `OMSetRenderTargets` resolves to its
// texture via `GetResource` regardless of how the engine created it. The
// creation path stays as an auxiliary discovery route.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CandidateId {
    pub device_id: DeviceId,
    pub generation: u64,
}

impl CandidateId {
    /// `device_id:generation` — the candidate field §5.2 adds to every
    /// surviving diagnostic vocabulary.
    pub fn key(&self) -> String {
        format!("{}:{}", self.device_id, self.generation)
    }
}

/// Where a candidate was first observed. Diagnostic provenance only (§5.2):
/// it records the discovery mechanism, never policy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    Create,
    Bind,
}

impl Origin {
    pub fn name(self) -> &'static str {
        match self {
            Origin::Create => "create",
            Origin::Bind => "bind",
        }
    }
}

pub struct Candidate {
    pub id: CandidateId,
    /// COM-address handle. Never an identity (§1.3): the entry's owned
    /// reference is what keeps the address meaningful.
    pub addr: usize,
    /// The only long-lived reference to the candidate resource (§4.2 ownership
    /// invariant 1). Released only by policy eviction or device teardown — an
    /// observed `Release` never releases.
    pub resource: SyncPtr,
    pub fmt: u32,
    pub w: u32,
    pub h: u32,
    pub samples: u32,
    pub usage: u32,
    pub bind: u32,
    pub first_seen_frame: u64,
    pub last_observed_frame: u64,
    /// Soft state (§4.2): the engine dropped a reference; it may or may not be
    /// the last. Never triggers retirement, eviction, or identity change.
    pub engine_released: bool,
    pub origin: Origin,
}

/// Registry cap. At the cap the least recently observed candidate is retired
/// and its reference released — policy eviction, never wipe-by-cap: dropping
/// the whole map is what let recycled addresses inherit stale state (REVIEW.md
/// A1), and a wipe would release every entry's reference at once.
pub const CANDIDATE_CAP: usize = 64;

static CANDIDATES: Mutex<BTreeMap<usize, Candidate>> = Mutex::new(BTreeMap::new());
static EVICT_LOGGED: AtomicU32 = AtomicU32::new(0);
static REL_LOGGED: AtomicU32 = AtomicU32::new(0);
static FALLBACK_GEN: AtomicU64 = AtomicU64::new(0);
static FALLBACK_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Identity mechanics, free of COM: dedup on the address handle while the entry
/// lives (the owned reference makes the address unique to this resource), fresh
/// generation per new registration, policy eviction at the cap. Returns the
/// candidate's identity and whether this call created the entry (`false` =
/// dedup, so the caller must release the reference it passed in), plus any
/// retired entry whose reference must be released after unlocking the registry.
fn insert_candidate(
    map: &mut BTreeMap<usize, Candidate>,
    addr: usize,
    id: CandidateId,
    desc: &Tex2DDesc,
    frame: u64,
    origin: Origin,
    resource: SyncPtr,
) -> (CandidateId, bool, Option<Candidate>) {
    if let Some(c) = map.get_mut(&addr) {
        c.last_observed_frame = frame;
        return (c.id, false, None);
    }
    let retired = if map.len() >= CANDIDATE_CAP {
        // Least recently observed first, with generation as the stable tie-break.
        let victim = map
            .iter()
            .min_by_key(|(_, c)| (c.last_observed_frame, c.id.generation))
            .map(|(&addr, _)| addr);
        victim.and_then(|addr| map.remove(&addr))
    } else {
        None
    };
    map.insert(
        addr,
        Candidate {
            id,
            addr,
            resource,
            fmt: desc.format,
            w: desc.width,
            h: desc.height,
            samples: desc.sample_count,
            usage: desc.usage,
            bind: desc.bind_flags,
            first_seen_frame: frame,
            last_observed_frame: frame,
            engine_released: false,
            origin,
        },
    );
    (id, true, retired)
}

fn insert_candidate_locked(
    addr: usize,
    id: CandidateId,
    desc: &Tex2DDesc,
    frame: u64,
    origin: Origin,
    resource: SyncPtr,
) -> Option<(CandidateId, bool)> {
    let (id, inserted, retired) = {
        let mut map = CANDIDATES.lock().ok()?;
        insert_candidate(&mut map, addr, id, desc, frame, origin, resource)
    };
    if let Some(old) = retired {
        // Release may re-enter note_candidate_release, which takes CANDIDATES.
        unsafe { release(old.resource.0) };
        if EVICT_LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
            log::info!(
                "taa: [mdcapall] registry full at {CANDIDATE_CAP}, retired cand={} addr={:p} last_observed={} (policy eviction; owned ref released)",
                old.id.key(), old.resource.0, old.last_observed_frame
            );
        }
    }
    Some((id, inserted))
}

/// Whether a texture address belongs to a registered candidate. Replaces the
/// old `is_depth_candidate` pointer scan over `DEPTH_ALL` (deleted in stage 3).
pub fn is_candidate(addr: usize) -> bool {
    match CANDIDATES.lock() {
        Ok(map) => map.contains_key(&addr),
        Err(_) => false,
    }
}

/// The structural identity of the candidate registered at an address handle
/// (§1.3), or `None` when the registry does not know the source. Stamped into
/// every `CaptureRecord` so capture provenance is identity-based, not pointer-
/// based (§1.3 adjustment C).
pub fn candidate_id(addr: usize) -> Option<CandidateId> {
    match CANDIDATES.lock() {
        Ok(map) => map.get(&addr).map(|c| c.id),
        Err(_) => None,
    }
}

/// Advance a candidate's observation stamp (re-bind of an already-discovered
/// resource: no new identity, no duplicate log line).
pub fn touch_candidate(addr: usize, frame: u64) {
    if let Ok(mut map) = CANDIDATES.lock() {
        if let Some(c) = map.get_mut(&addr) {
            c.last_observed_frame = frame;
        }
    }
}

/// §4.2 soft state: the engine released a reference to this texture. Recorded
/// as a flag only — never retirement, eviction, or identity change.
pub fn note_candidate_release(addr: usize) {
    if let Ok(mut map) = CANDIDATES.lock() {
        if let Some(c) = map.get_mut(&addr) {
            if !c.engine_released {
                c.engine_released = true;
                let k = REL_LOGGED.fetch_add(1, Ordering::Relaxed);
                if k < 8 {
                    log::info!(
                        "taa: [depthcand] engine_released cand={} addr={:p} {}x{} — soft state only; the registry reference is retained (§4.2)",
                        c.id.key(),
                        c.addr as *mut c_void,
                        c.w,
                        c.h
                    );
                }
            }
        }
    }
}

/// Auxiliary discovery path (§2.1 `note_depth_texture` REPLACED row): the
/// creation hook hands the texture and descriptor; the registry takes an owned
/// reference so late observation/capture never hits a freed resource (the F13
/// `CopyResource`-from-a-freed-resource AV class stays structurally closed).
///
/// # Safety
/// `tex` must be a valid, live `ID3D11Texture2D`; `desc` must describe it.
pub unsafe fn register_from_create(dev: *mut c_void, tex: *mut c_void, desc: &Tex2DDesc) {
    if tex.is_null() {
        return;
    }
    let held = qi(tex, &IID_ID3D11_TEXTURE2D);
    if held.is_null() {
        log::info!("[depthcand] QI(ID3D11Texture2D) failed for {tex:p} — not registered");
        return;
    }
    let (device_id, generation) = next_generation_for_dev(dev);
    let frame = crate::taa::current_frame();
    match insert_candidate_locked(
        tex as usize,
        CandidateId { device_id, generation },
        desc,
        frame,
        Origin::Create,
        SyncPtr(held),
    ) {
        Some((id, true)) => log::info!(
            "taa: [depthcand] cand={id} tex={tex:p} {w}x{h} fmt={fmt} samples={samples} usage={usage:#x} bind={bind:#x} src=create frame={frame}",
            id = id.key(), w = desc.width, h = desc.height, fmt = desc.format,
            samples = desc.sample_count, usage = desc.usage, bind = desc.bind_flags
        ),
        // Dedup or poisoned registry: the entry keeps its original reference;
        // this one is released.
        Some((_, false)) | None => release(held),
    }
}

/// Binding-driven discovery (§7 stage-3 row, user decision 2026-12-14): a
/// non-null DSV bound through an OM hook resolves to its texture and registers
/// it. Observation only — no GPU work, no policy, and the enqueue-before-
/// original ordering of the OM thunks is untouched (§1.7 K1).
///
/// # Safety
/// `ctx` must be a live device context and `dsv` a valid, live
/// `ID3D11DepthStencilView`; null arguments return early.
pub unsafe fn note_bound_dsv(ctx: *mut c_void, dsv: *mut c_void) {
    if dsv.is_null() {
        return;
    }
    // Fast path: an already-discovered view whose texture is registered only
    // advances the observation stamp.
    let known = dsv_view_texture(dsv);
    if !known.is_null() && is_candidate(known as usize) {
        touch_candidate(known as usize, crate::taa::current_frame());
        return;
    }
    let mut res: *mut c_void = std::ptr::null_mut();
    let f_res: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) =
        std::mem::transmute(*crate::taa::vt(dsv).add(DSV_GET_RESOURCE));
    f_res(dsv, &raw mut res);
    if res.is_null() {
        log_once_null_res(dsv);
        return;
    }
    // GetResource AddRefs; the guard releases on every path out.
    let _res = TempRef(res);
    let tex = qi(res, &IID_ID3D11_TEXTURE2D);
    if tex.is_null() {
        log_once_not_tex();
        return;
    }
    let mut d = Tex2DDesc::default();
    let f_desc: TexGetDescFn = std::mem::transmute(*crate::taa::vt(tex).add(TEX_GET_DESC));
    f_desc(tex, &raw mut d);
    if d.width == 0 || d.height == 0 {
        let k = ZERO_DESC_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!(
                "[depthcand] DSV-bound texture GetDesc returned 0x0 dsv={dsv:p} tex={tex:p} — not registered"
            );
        }
        release(tex);
        return;
    }
    // A DSV can only be created over a depth-stencil resource, so the bind
    // flag — or a depth-family format, for the reshade-rewritten typeless
    // descriptor — is the evidence this texture is used as depth. Not every
    // texture registers indiscriminately (user decision).
    // dxgiformat.h depth-stencil family: 44 R24G8_TYPELESS … 50 D24_UNORM_S8_UINT.
    if d.bind_flags & BIND_DEPTH_STENCIL == 0 && !(44..=50).contains(&d.format) {
        release(tex);
        let k = INELIGIBLE_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!(
                "[depthcand] DSV-bound texture failed depth eligibility tex={:p} fmt={} bind={:#x} — not registered",
                tex, d.format, d.bind_flags
            );
        }
        return;
    }
    let (device_id, generation) = next_generation_for_ctx(ctx);
    let frame = crate::taa::current_frame();
    match insert_candidate_locked(
        tex as usize,
        CandidateId { device_id, generation },
        &d,
        frame,
        Origin::Bind,
        SyncPtr(tex),
    ) {
        Some((id, true)) => {
            log::info!(
                "taa: [depthcand] cand={id} tex={tex:p} {w}x{h} fmt={fmt} samples={samples} usage={usage:#x} bind={bind:#x} src=bind frame={frame} ctx={ctx:p}",
                id = id.key(), w = d.width, h = d.height, fmt = d.format,
                samples = d.sample_count, usage = d.usage, bind = d.bind_flags
            );
            // The view map takes its own AddRef'd reference: the registry's
            // reference must not be the only thing keeping the texture alive
            // behind a view lookup. If the extra QI fails the view entry is
            // simply skipped — the registry reference stands.
            let extra = qi(tex, &IID_ID3D11_TEXTURE2D);
            if !extra.is_null() {
                record_dsv_view(dsv, extra);
            }
        }
        // Dedup or poisoned registry: the entry keeps its original reference;
        // this one is released.
        Some((_, false)) => {
            // Run-5 (2026-12-14) confirmed: the texture is a registered candidate
            // but the view map is blind to this DSV (evicted at DSV_VIEW_CAP while
            // the engine still used it, or created off-hook), and the capture path
            // resolves DSV→texture through the view map only. Repair by re-recording
            // the view with an owned reference so later binds take the fast path
            // again; per-distinct-DSV log cap (run-5 burned its 8-line budget on one
            // churning DSV).
            let known = dsv_view_texture(dsv);
            if known.is_null() {
                DEDUP_MISS_TOTAL.fetch_add(1, Ordering::Relaxed);
                DEDUP_MISS_INTERVAL.fetch_add(1, Ordering::Relaxed);
                let cand = candidate_id(tex as usize);
                let extra = qi(tex, &IID_ID3D11_TEXTURE2D);
                if extra.is_null() {
                    log_once_not_tex();
                } else {
                    record_dsv_view(dsv, extra);
                    REPAIR_TOTAL.fetch_add(1, Ordering::Relaxed);
                    REPAIR_INTERVAL.fetch_add(1, Ordering::Relaxed);
                    let mut fresh = false;
                    if let Ok(mut seen) = REPAIR_SEEN.lock() {
                        let (f, _) = unknown_census_note(&mut seen, REPAIR_SEEN_CAP, dsv as usize);
                        fresh = f;
                    }
                    if fresh && REPAIR_LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
                        log::info!(
                            "taa: [dsvviews] repair re-recorded view dsv={dsv:p} tex={:p} cand={} — view map was blind (evicted at cap or off-hook creation); capture path re-enabled",
                            tex, cand.map_or_else(|| "-".to_string(), |c| c.key())
                        );
                    }
                }
            }
            release(tex);
        }
        None => release(tex),
    }
}

// --- Owned view maps (§2.3, §3.1: the raw-pointer DSV_TEX/SRV_TEX maps are
// replaced; lookups return references the registry keeps alive) ---------------

const DSV_VIEW_CAP: usize = 64;
const SRV_VIEW_CAP: usize = 512;

struct DsvView {
    // Keep the address used as the cache key alive until eviction.
    view: SyncPtr,
    tex: SyncPtr,
    /// Soft state (§4.2), diagnostic only: the engine released its DSV
    /// reference. The entry retains ownership of both view and texture.
    engine_released: bool,
}

struct ViewStore<V> {
    map: std::collections::HashMap<usize, V>,
    order: std::collections::VecDeque<usize>,
}

impl<V> ViewStore<V> {
    fn new() -> Self {
        ViewStore {
            map: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }
}

static DSV_VIEWS: std::sync::LazyLock<Mutex<ViewStore<DsvView>>> =
    std::sync::LazyLock::new(|| Mutex::new(ViewStore::new()));
static SRV_VIEWS: std::sync::LazyLock<Mutex<ViewStore<SyncPtr>>> =
    std::sync::LazyLock::new(|| Mutex::new(ViewStore::new()));
static VIEW_REL_LOGGED: AtomicU32 = AtomicU32::new(0);
static NULL_RES_LOGGED: AtomicU32 = AtomicU32::new(0);
static NOT_TEX_LOGGED: AtomicU32 = AtomicU32::new(0);
static INELIGIBLE_LOGGED: AtomicU32 = AtomicU32::new(0);
// [ddiag] 2026-12-14 run-4 follow-up: view-eviction and dedup view-miss counters
// (insert_view eviction log, note_bound_dsv dedup arm) plus the zero-desc bail.
// The dedup view-miss is the repair-needed signal: texture registered, view map
// blind, capture path therefore blind to that bind.
static VIEW_EVICT_TOTAL: AtomicU64 = AtomicU64::new(0);
static VIEW_EVICT_INTERVAL: AtomicU64 = AtomicU64::new(0);
static VIEW_EVICT_LOGGED: AtomicU32 = AtomicU32::new(0);
static DEDUP_MISS_TOTAL: AtomicU64 = AtomicU64::new(0);
static DEDUP_MISS_INTERVAL: AtomicU64 = AtomicU64::new(0);
// Run-5 (2026-12-14) confirmed the miss is real (unknown == dedup_view_miss 1:1,
// evicts>0, an in-use view evicted at the cap), so the miss arm now repairs it:
// re-record the view with an owned reference. Per-distinct-DSV log cap so one
// churning DSV cannot spend the budget (run-5 burned all 8 lines on one DSV).
static REPAIR_TOTAL: AtomicU64 = AtomicU64::new(0);
static REPAIR_INTERVAL: AtomicU64 = AtomicU64::new(0);
static REPAIR_LOGGED: AtomicU32 = AtomicU32::new(0);
const REPAIR_SEEN_CAP: usize = 16;
static REPAIR_SEEN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<usize, u64>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
static ZERO_DESC_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Per-entry eviction at the cap — never wipe-by-cap: each dropped entry's
/// owned reference is released exactly once (the F13-class guard).
fn insert_view<V, R: FnMut(V)>(
    store: &mut ViewStore<V>,
    cap: usize,
    addr: usize,
    val: V,
    mut release_val: R,
    name: &str,
    describe: impl Fn(&V) -> String,
) -> bool {
    if store.map.contains_key(&addr) {
        return false;
    }
    store.order.push_back(addr);
    store.map.insert(addr, val);
    while store.map.len() > cap {
        match store.order.pop_front() {
            Some(old) => {
                if let Some(v) = store.map.remove(&old) {
                    // [ddiag] Eviction was silent before 2026-12-14: an evicted
                    // DSV view stays invisible to the capture path (which resolves
                    // DSV→texture through the view map only) for the rest of the
                    // process. Counted, capped-logged, and folded into the 30 s
                    // census report. Observation only.
                    VIEW_EVICT_TOTAL.fetch_add(1, Ordering::Relaxed);
                    VIEW_EVICT_INTERVAL.fetch_add(1, Ordering::Relaxed);
                    let k = VIEW_EVICT_LOGGED.fetch_add(1, Ordering::Relaxed);
                    if k < 16 {
                        log::info!(
                            "taa: [dsvviews] evict {name} addr={:p} {} store={}/{} (cap; owned ref released)",
                            old as *mut c_void,
                            describe(&v),
                            store.map.len() + 1,
                            cap
                        );
                    }
                    release_val(v);
                }
            }
            None => break,
        }
    }
    true
}

// The caller lends a live view and transfers an owned texture reference.
unsafe fn record_dsv_view(view: *mut c_void, tex: *mut c_void) {
    let entry = DsvView {
        view: SyncPtr(addref(view)),
        tex: SyncPtr(tex),
        engine_released: false,
    };
    let mut evicted = None;
    let inserted = if let Ok(mut store) = DSV_VIEWS.lock() {
        insert_view(
            &mut store,
            DSV_VIEW_CAP,
            view as usize,
            entry,
            |old| evicted = Some(old),
            "dsv_view",
            |v: &DsvView| format!("tex={:p} released={}", v.tex.0, v.engine_released),
        )
    } else {
        false
    };

    // Release outside the mutex: the DSV Release hook also takes this lock.
    if let Some(old) = evicted {
        release(old.view.0);
        release(old.tex.0);
    }
    if !inserted {
        release(view);
        release(tex);
    }
}

/// The texture behind a DSV view, or null. The returned pointer is kept alive
/// by the view map's owned reference for as long as the entry lives.
pub fn dsv_view_texture(view: *mut c_void) -> *mut c_void {
    if view.is_null() {
        return std::ptr::null_mut();
    }
    match DSV_VIEWS.lock() {
        Ok(store) => store
            .map
            .get(&(view as usize))
            .map_or(std::ptr::null_mut(), |v| v.tex.0),
        Err(_) => std::ptr::null_mut(),
    }
}

/// [dsv2] pairing hook (`thunk_create_dsv`): record the DSV→texture entry with
/// an owned reference. `resource` is the borrowed `ID3D11Resource*` argument.
///
/// # Safety
/// `resource` must be a valid, live COM object or null.
pub unsafe fn note_dsv_view(view: *mut c_void, resource: *mut c_void) {
    if view.is_null() || resource.is_null() {
        return;
    }
    // Resolve to the texture interface the registry keys on everywhere else
    // (COM returns the same interface pointer for the same IID).
    let tex = qi(resource, &IID_ID3D11_TEXTURE2D);
    if tex.is_null() {
        log_once_not_tex();
        return;
    }
    record_dsv_view(view, tex);
}

/// §4.2 soft state for a released DSV view: flag only, entry retained.
pub fn note_view_release(view: *mut c_void) {
    if view.is_null() {
        return;
    }
    if let Ok(mut store) = DSV_VIEWS.lock() {
        if let Some(v) = store.map.get_mut(&(view as usize)) {
            if !v.engine_released {
                v.engine_released = true;
                let k = VIEW_REL_LOGGED.fetch_add(1, Ordering::Relaxed);
                if k < 8 {
                    log::info!(
                        "taa: [depthcand] dsv view released view={:p} tex={:p} — soft state only; the view entry and its reference are retained (§4.2)",
                        view,
                        v.tex.0
                    );
                }
            }
        }
    }
}

/// SRV→texture pairing (`thunk_create_srv`), depth-relevant only (§4.1): the
/// streaming churn creates thousands of SRVs per minute and recording every one
/// would pin arbitrary engine textures by owned reference. The census consumer
/// (`psr_snapshot`) is gated on candidates anyway.
///
/// # Safety
/// `resource` must be a valid, live COM object or null.
pub unsafe fn note_srv_view(srv: *mut c_void, resource: *mut c_void) {
    if srv.is_null() || resource.is_null() {
        return;
    }
    let tex = qi(resource, &IID_ID3D11_TEXTURE2D);
    if tex.is_null() {
        return;
    }
    if !is_candidate(tex as usize) {
        release(tex);
        return;
    }
    match SRV_VIEWS.lock() {
        Ok(mut store) => {
            insert_view(
            &mut store,
            SRV_VIEW_CAP,
            srv as usize,
            SyncPtr(tex),
            |v| release(v.0),
            "srv_view",
            |v: &SyncPtr| format!("tex={:p}", v.0),
        );
        }
        Err(_) => release(tex),
    }
}

/// The texture behind an SRV view, or null (owned by the view map while the
/// entry lives).
pub fn srv_view_texture(srv: *mut c_void) -> *mut c_void {
    if srv.is_null() {
        return std::ptr::null_mut();
    }
    match SRV_VIEWS.lock() {
        Ok(store) => store
            .map
            .get(&(srv as usize))
            .map_or(std::ptr::null_mut(), |p| p.0),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Registry dump — the §5.2 replacement for the `[rawdepth]` raw-probe report:
/// every candidate with its state, so "was this texture ever seen?" and
/// "did a recycled address inherit anything?" are answerable from the log.
pub fn dump_candidates(when: &str) {
    let Ok(map) = CANDIDATES.lock() else {
        return;
    };
    log::info!("[candump] dump={when} candidates={}", map.len());
    for c in map.values() {
        log::info!(
            "[rawdepth] cand={} addr={:p} {}x{} fmt={} samples={} usage={:#x} bind={:#x} origin={} first={} last={} engine_released={}",
            c.id.key(),
            c.addr as *mut c_void,
            c.w,
            c.h,
            c.fmt,
            c.samples,
            c.usage,
            c.bind,
            c.origin.name(),
            c.first_seen_frame,
            c.last_observed_frame,
            c.engine_released
        );
    }
}

/// `GetResource` AddRefs one reference; released on every path out of the
/// discovery flow (the registry takes its own via `QI`).
struct TempRef(*mut c_void);

impl Drop for TempRef {
    fn drop(&mut self) {
        unsafe { release(self.0) };
    }
}

fn log_once_null_res(dsv: *mut c_void) {
    if NULL_RES_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!("[depthcand] bound DSV GetResource returned null dsv={dsv:p}");
    }
}

fn log_once_not_tex() {
    if NOT_TEX_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!("[depthcand] GetResource→QI(ID3D11Texture2D) failed — not registered");
    }
}

// ---------------------------------------------------------------------------
// [ddiag] Unknown-DSV census (diagnostic only, added 2026-12-14).
//
// The depth-death run of 2026-12-14 (paragliding, terrain streaming into view)
// left the log unable to answer one question: were the post-death OM calls
// carrying DSV pointers the registry does not know (a mapping/discovery hole),
// or null (the scene rendering without a hooked depth bind)? The per-bind DSV
// census (`omset_rt#k dsv=`) is `cfg::diag`-gated and was off in that run, and
// the discovery-failure logs are once/bounded and were spent before the death.
// This census is unconditional but bounded: the first UNK_DSV_LOG_CAP distinct
// unknown DSV addresses are logged with their site and frame, a 30 s aggregate
// report runs while binds flow, and one line marks the distinct-address cap.
// Observation only: no selection input, no capture side effects, no GPU work.
// ---------------------------------------------------------------------------

const UNK_DSV_CAP: usize = 16;
const UNK_DSV_LOG_CAP: u32 = 8;
const UNK_DSV_REPORT_MS: u64 = 30_000;
const UNK_DSV_REPORT_CAP: u32 = 120;

static UNK_TOTAL: AtomicU64 = AtomicU64::new(0);
static UNK_NULL_TOTAL: AtomicU64 = AtomicU64::new(0);
static UNK_SEEN: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, u64>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
static UNK_LOGGED: AtomicU32 = AtomicU32::new(0);
static UNK_CAP_LOGGED: AtomicU32 = AtomicU32::new(0);
static UNK_REPORT_LAST: AtomicU64 = AtomicU64::new(0);
static UNK_REPORTS: AtomicU32 = AtomicU32::new(0);
static UNK_LAST_ADDR: AtomicU64 = AtomicU64::new(0);
// Interval counters for the periodic report; swapped to zero on each report.
static UNK_INTERVAL_UNKNOWN: AtomicU64 = AtomicU64::new(0);
static UNK_INTERVAL_NULL: AtomicU64 = AtomicU64::new(0);
static UNK_INTERVAL_DISTINCT: AtomicU32 = AtomicU32::new(0);

/// Pure bounded-insert step of the census (testable): returns `(fresh, capped)`
/// — `fresh` when `addr` was newly recorded, `capped` when the distinct-address
/// map is full and `addr` was not recorded.
fn unknown_census_note(seen: &mut std::collections::HashMap<usize, u64>, cap: usize, addr: usize) -> (bool, bool) {
    if seen.len() >= cap {
        return (false, true);
    }
    match seen.get_mut(&addr) {
        Some(c) => {
            *c += 1;
            (false, false)
        }
        None => {
            seen.insert(addr, 1);
            (true, false)
        }
    }
}

/// Census call for a non-null DSV bound through an OM hook that the view map
/// does not know after `note_bound_dsv` ran. `site` tags the call site.
pub fn note_unknown_dsv(dsv: *mut c_void, site: u32) {
    UNK_TOTAL.fetch_add(1, Ordering::Relaxed);
    UNK_INTERVAL_UNKNOWN.fetch_add(1, Ordering::Relaxed);
    UNK_LAST_ADDR.store(dsv as u64, Ordering::Relaxed);
    let mut fresh = false;
    let mut capped = false;
    if let Ok(mut seen) = UNK_SEEN.lock() {
        let (f, c) = unknown_census_note(&mut seen, UNK_DSV_CAP, dsv as usize);
        fresh = f;
        capped = c;
    }
    if fresh {
        UNK_INTERVAL_DISTINCT.fetch_add(1, Ordering::Relaxed);
        if UNK_LOGGED.fetch_add(1, Ordering::Relaxed) < UNK_DSV_LOG_CAP {
            log::info!(
                "[ddiag] unknown-dsv dsv={dsv:p} site={site} frame={} — bound but absent from the registry view map (discovery did not register it)",
                crate::taa::current_frame()
            );
        }
    }
    if capped && UNK_CAP_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!(
            "[ddiag] unknown-dsv census cap reached ({UNK_DSV_CAP} distinct addresses); later unknown binds counted in totals only"
        );
    }
    maybe_report_unknown_dsv();
}

/// Census call for a null DSV bound through an OM hook.
pub fn note_null_dsv() {
    UNK_NULL_TOTAL.fetch_add(1, Ordering::Relaxed);
    UNK_INTERVAL_NULL.fetch_add(1, Ordering::Relaxed);
    maybe_report_unknown_dsv();
}

/// 30 s aggregate report while binds flow; quiet intervals and reports past
/// UNK_DSV_REPORT_CAP are silent (the run's interesting window stays legible).
fn maybe_report_unknown_dsv() {
    let now = crate::now_ms();
    let last = UNK_REPORT_LAST.load(Ordering::Relaxed);
    if last == 0 {
        UNK_REPORT_LAST.store(now, Ordering::Relaxed);
        return;
    }
    if now.saturating_sub(last) < UNK_DSV_REPORT_MS {
        return;
    }
    UNK_REPORT_LAST.store(now, Ordering::Relaxed);
    let unk = UNK_INTERVAL_UNKNOWN.swap(0, Ordering::Relaxed);
    let nul = UNK_INTERVAL_NULL.swap(0, Ordering::Relaxed);
    if unk == 0 && nul == 0 {
        return;
    }
    if UNK_REPORTS.fetch_add(1, Ordering::Relaxed) >= UNK_DSV_REPORT_CAP {
        return;
    }
    let distinct = UNK_INTERVAL_DISTINCT.swap(0, Ordering::Relaxed);
    let evicts = VIEW_EVICT_INTERVAL.swap(0, Ordering::Relaxed);
    let miss = DEDUP_MISS_INTERVAL.swap(0, Ordering::Relaxed);
    let repairs = REPAIR_INTERVAL.swap(0, Ordering::Relaxed);
    log::info!(
        "[ddiag] unknown-dsv 30s: unknown={unk} null={nul} distinct_new={distinct} distinct_total={}/{} total_unknown={} total_null={} last_unknown={:p} evicts={evicts} evicts_total={} dedup_view_miss={miss} dedup_view_miss_total={} repairs={repairs} repairs_total={}",
        UNK_SEEN.lock().map_or(0, |s| s.len()), UNK_DSV_CAP,
        UNK_TOTAL.load(Ordering::Relaxed), UNK_NULL_TOTAL.load(Ordering::Relaxed),
        UNK_LAST_ADDR.load(Ordering::Relaxed) as *mut c_void,
        VIEW_EVICT_TOTAL.load(Ordering::Relaxed), DEDUP_MISS_TOTAL.load(Ordering::Relaxed),
        REPAIR_TOTAL.load(Ordering::Relaxed)
    );
}

// ---------------------------------------------------------------------------
// [ddiag] Bind-sequence ring + capture-source thrash detector (diagnostic only,
// added 2026-12-14).
//
// The "stuck depth" run of 2026-12-14 showed the engine binding TWO 2560x1440
// depth textures alternately every frame (one of them engine_released), each
// flip forcing a "(source change)" capture into the single pool slot — the
// marker view then presented alternating (plausibly static) content. The bind
// order that produces this was unknowable from the log: a bounded ring of the
// last BIND_RING_LEN non-null DSV binds (pointer, frame, site, resolved
// texture/candidate) is dumped once per thrash burst — THRASH_STREAK
// consecutive source changes each within THRASH_GAP_FRAMES of the previous —
// capped at THRASH_DUMP_CAP dumps per run. Observation only: no selection
// input, no capture side effects, no GPU work.
// ---------------------------------------------------------------------------

const BIND_RING_LEN: usize = 24;
const THRASH_GAP_FRAMES: u64 = 30;
const THRASH_STREAK: u32 = 6;
const THRASH_DUMP_CAP: u32 = 3;
/// Thrash detection arms only from this frame on: the menu/loading churn binds
/// two DSVs alternately at frames 0–9 (2026-12-14 run) and burned the whole
/// dump budget before the world existed.
const THRASH_ARM_FRAME: u64 = 240;
const DEATH_DUMP_CAP: u32 = 2;

/// Ring entries: `[dsv_ptr, frame, site]`.
static BIND_RING: Mutex<std::collections::VecDeque<[u64; 3]>> =
    Mutex::new(std::collections::VecDeque::new());
static THRASH_DUMPS: AtomicU32 = AtomicU32::new(0);
static THRASH_STREAK_STATE: AtomicU32 = AtomicU32::new(0);
static THRASH_LAST_FRAME: AtomicU64 = AtomicU64::new(0);
static DEATH_DUMPS: AtomicU32 = AtomicU32::new(0);

/// Record one non-null DSV bind for the ring (drop-oldest at the cap).
///
/// # Safety
/// `dsv` must be a valid, live `ID3D11DepthStencilView` or null (null returns).
pub fn note_bind_ring(dsv: *mut c_void, site: u32) {
    if dsv.is_null() {
        return;
    }
    if let Ok(mut ring) = BIND_RING.lock() {
        ring.push_back([dsv as u64, crate::taa::current_frame(), site as u64]);
        while ring.len() > BIND_RING_LEN {
            ring.pop_front();
        }
    }
}

/// Pure streak step: a source change `frame` within `gap` of `prev_frame`
/// extends the streak, anything slower resets it to 1 (testable, no COM).
fn thrash_step(prev_frame: u64, prev_streak: u32, frame: u64, gap: u64) -> u32 {
    if frame.saturating_sub(prev_frame) <= gap {
        prev_streak + 1
    } else {
        1
    }
}

/// Thrash detector, called on every capture source change: maintains the
/// fast-change streak and dumps the ring on each multiple of THRASH_STREAK.
fn note_thrash(frame: u64, src: u64, prev_src: u64) {
    let last = THRASH_LAST_FRAME.load(Ordering::Relaxed);
    let prev_streak = THRASH_STREAK_STATE.load(Ordering::Relaxed);
    let streak = thrash_step(last, prev_streak, frame, THRASH_GAP_FRAMES);
    THRASH_STREAK_STATE.store(streak, Ordering::Relaxed);
    THRASH_LAST_FRAME.store(frame, Ordering::Relaxed);
    if streak < THRASH_STREAK || !streak.is_multiple_of(THRASH_STREAK) {
        return;
    }
    let d = THRASH_DUMPS.fetch_add(1, Ordering::Relaxed);
    if d < THRASH_DUMP_CAP {
        dump_bind_ring(d + 1, frame, streak, src, prev_src);
    } else if d == THRASH_DUMP_CAP {
        log::info!("[ddiag] thrash dump budget exhausted ({THRASH_DUMP_CAP}); further bursts not dumped");
    }
}

fn format_bind_ring() -> String {
    match BIND_RING.lock() {
        Ok(ring) => ring
            .iter()
            .map(|[dsv, f, site]| {
                let dsvp = *dsv as *mut c_void;
                let tex = dsv_view_texture(dsvp);
                let cand = if tex.is_null() {
                    "-".to_string()
                } else {
                    candidate_id(tex as usize).map_or_else(|| "-".to_string(), |c| c.key())
                };
                format!("[f{f} dsv={dsvp:p} tex={tex:p} cand={cand} s{site}]")
            })
            .collect::<Vec<String>>()
            .join(" "),
        Err(_) => "<ring poisoned>".to_string(),
    }
}

fn dump_bind_ring(n: u32, frame: u64, streak: u32, src: u64, prev_src: u64) {
    log::info!(
        "[ddiag] thrash dump #{n} frame={frame} streak={streak} srcchange {:p}->{:p} ring={}",
        prev_src as *mut c_void, src as *mut c_void, format_bind_ring()
    );
}

/// Death dump: the bind ring at the depth-death moment (the selector publishing
/// nothing), bounded by DEATH_DUMP_CAP. The ring's `cand=-` entries are the
/// view-map-known, registry-non-candidate DSVs — the "known binds that never
/// capture" signal the 2026-12-14 census run left unresolved.
fn dump_death_ring(now: u64, records: usize) {
    let d = DEATH_DUMPS.fetch_add(1, Ordering::Relaxed);
    if d >= DEATH_DUMP_CAP {
        return;
    }
    log::info!(
        "[ddiag] death dump #{d} now={now} records={records} ring={}",
        format_bind_ring()
    );
}

// ---------------------------------------------------------------------------
// CaptureManager (stage 4: spec §7 stage-4 row, §1.6 budget, §1.7 K1).
//
// The one capture mechanism: the async GPU-to-GPU copy at the OM-unbind
// moment (K1, F5/s73–s74), issued on the hook's own context, enqueue-only,
// outside every lock (§1.1 principle 6: nothing in the design blocks a hooked
// thread on the GPU). Slots live in a budgeted pool (§1.6): allocated once
// per size and never resized (kills the 377-recreation churn, REVIEW.md §5.2),
// accounted in exact logical bytes against the 83,886,080-byte ceiling; a
// request that would exceed it is skipped and logged, never partially
// satisfied (§1.6 exhaustion rules).
//
// Stage-4 scope, documented deviations:
// - The acquisition trigger stays marker-gated in `taa::snapshot_tex` (user
//   decision 2026-12-14, mechanism-only reading of stage 4): normal mode
//   stays no-depth until the stage-5 selector lands.
// - One slot per exact (w,h) stands in for §1.6's per-class K counts: FC3
//   captures a single size (the back buffer), and the byte ceiling enforces
//   the budget across whatever sizes appear.
// - Slot consumer refcounts and the §1.6 state machine (PendingValidation /
//   Published) arrive with stages 5–6; slots here live for the process.
// - `CaptureRecord.slot_tex` stands in for the spec's `CaptureSlotId` until
//   the pool identity lands; `src_candidate` carries the §1.3
//   `source_generation` provenance when the registry knows the source.
// ---------------------------------------------------------------------------

/// §1.6 enforcement ceiling for the proxy depth system's own logical GPU
/// allocations (worst-case accounting 81,108,992 B → ceiling 80 MiB, leaving
/// headroom for metadata-scale objects that are reported, not budgeted).
pub const CAPTURE_BUDGET_BYTES: u64 = 83_886_080;

/// §1.6 accounting basis: exact logical texture size at 4 bytes/pixel for the
/// typeless capture format (D24S8/R24G8 stored as 32 bits/pixel).
pub fn slot_bytes(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h) * 4
}

/// §1.3 `CaptureRecord`: what was copied, when, into which slot, on which
/// context. Recorded per capture; the freshness consumers read the record's
/// own frame (§1.5 rule 5 — never a (w,h)-keyed stamp another resource can
/// inherit).
#[derive(Clone, Copy)]
pub struct CaptureRecord {
    pub frame: u64,
    pub src: usize,
    pub src_candidate: Option<CandidateId>,
    pub slot_tex: usize,
    pub size: (u32, u32),
    pub ctx: usize,
}

struct CaptureSlot {
    tex: SyncPtr,
    srv: SyncPtr,
}

#[derive(Default)]
struct CapturePool {
    slots: std::collections::HashMap<(u32, u32), CaptureSlot>,
    records: std::collections::HashMap<(u32, u32), CaptureRecord>,
    /// Size of the most recent successful capture.
    latest: Option<(u32, u32)>,
    used_bytes: u64,
    captures: u64,
    skipped: u64,
}

static POOL: LazyLock<Mutex<CapturePool>> = LazyLock::new(|| Mutex::new(CapturePool::default()));

static CAP_NULL_LOGGED: AtomicU32 = AtomicU32::new(0);
static CAP_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);
static CAP_BUDGET_LOGGED: AtomicU32 = AtomicU32::new(0);
static CAP_SRC_LAST: AtomicU64 = AtomicU64::new(0);
static CAP_LOG_TICK: AtomicU32 = AtomicU32::new(0);

fn pool_lock() -> std::sync::MutexGuard<'static, CapturePool> {
    POOL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The single capture mechanism (§2.1 `capture_depth` REPLACED row): ensure
/// the budgeted slot for (w,h), then issue the GPU-to-GPU copy on the hook's
/// own context — enqueue-only, outside all locks, ordered ahead of any
/// subsequent engine work on that context by G2 (§1.7's load-bearing
/// property: all GPU work is enqueued before the original OM call executes).
///
/// Returns the `CaptureRecord` on success; `None` on a null device/context,
/// a failed slot creation, or budget exhaustion (each logged per the §1.6
/// skip rules — nothing here ever evicts or unreferences a live slot).
///
/// # Safety
/// `ctx` must be a live device context and `tex` a valid, live
/// `ID3D11Texture2D`; null arguments skip and log.
pub unsafe fn capture(ctx: *mut c_void, tex: *mut c_void, w: u32, h: u32) -> Option<CaptureRecord> {
    let dev = crate::DEVICE.load(Ordering::Relaxed);
    if dev.is_null() || ctx.is_null() {
        if CAP_NULL_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!("taa: [capture] skipped: dev={dev:p} ctx={ctx:p}");
        }
        return None;
    }
    let (slot_tex, slot_srv) = ensure_slot(dev, w, h)?;
    let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    // Crashlog: the capture's source attachment and destination slot.
    crate::cl!("capture src={:p} dst={:p} {}x{} ctx={:p}", tex, slot_tex as *mut c_void, w, h, ctx);
    f_copy(ctx, slot_tex as *mut c_void, tex);
    let record = CaptureRecord {
        frame: crate::taa::resolves_now(),
        src: tex as usize,
        src_candidate: candidate_id(tex as usize),
        slot_tex,
        size: (w, h),
        ctx: ctx as usize,
    };
    // §1.8 event 2: the validation copies and the EVENT query are enqueued
    // immediately after the capture copy — same batch, same thread, same
    // context, enqueue-only (the same-source-snapshot guarantee requires it;
    // deferring to Present-time would break contract C's equality claim).
    if crate::cfg::validation() {
        enqueue_validation(dev, ctx, slot_tex, tex, &record);
    }
    note_capture(record, slot_srv);
    Some(record)
}

/// §1.6 pool allocation: one slot per size, allocated once and never resized.
/// The budget gate runs before any allocation; device calls run outside the
/// pool lock (they re-enter the hooked `CreateTexture2D`/`CreateSRV` thunks,
/// which take other locks).
unsafe fn ensure_slot(dev: *mut c_void, w: u32, h: u32) -> Option<(usize, usize)> {
    if let Some(p) = slot_ptrs(w, h) {
        return Some(p);
    }
    {
        let mut pool = pool_lock();
        let bytes = slot_bytes(w, h);
        if pool.used_bytes + bytes > CAPTURE_BUDGET_BYTES {
            pool.skipped += 1;
            let k = CAP_BUDGET_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!(
                    "taa: [capstats] budget: {w}x{h} slot ({bytes} B) would exceed the {CAPTURE_BUDGET_BYTES} B ceiling — capture skipped (§1.6 exhaustion: skip, never partially satisfied)"
                );
            }
            return None;
        }
    }
    let (tex, srv) = create_slot(dev, w, h)?;
    let mut pool = pool_lock();
    if let Some(s) = pool.slots.get(&(w, h)) {
        // Lost a race with another thread's slot for the same size: release
        // ours (SyncPtr is a Copy holder — it never releases on drop) and use
        // theirs.
        release(tex);
        release(srv);
        return Some((s.tex.0 as usize, s.srv.0 as usize));
    }
    pool.used_bytes += slot_bytes(w, h);
    pool.slots.insert((w, h), CaptureSlot { tex: SyncPtr(tex), srv: SyncPtr(srv) });
    log::info!("taa: [capture] {w}x{h} depth capture ready");
    Some((tex as usize, srv as usize))
}

/// The slot's texture/SRV pointers for a size, or `None` when no slot exists.
pub fn slot_ptrs(w: u32, h: u32) -> Option<(usize, usize)> {
    match POOL.lock() {
        Ok(pool) => pool
            .slots
            .get(&(w, h))
            .map(|s| (s.tex.0 as usize, s.srv.0 as usize)),
        Err(_) => None,
    }
}

/// Same typeless format as the source, so `CopyResource` is a same-format
/// copy, with the SRV in the compatible view format (the arrangement the
/// proven F5 path has used since the capture-PoC era).
unsafe fn create_slot(dev: *mut c_void, w: u32, h: u32) -> Option<(*mut c_void, *mut c_void)> {
    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let desc = Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: FMT_R24G8_TYPELESS,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_DEFAULT,
        bind_flags: BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let mut new_tex = std::ptr::null_mut();
    let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut new_tex);
    crate::cl!("capture CreateTexture2D hr={:#x} tex={:p} {}x{} fmt={}", hr, new_tex, w, h, desc.format);
    if hr != 0 || new_tex.is_null() {
        log::info!("taa: [capture] CreateTexture2D hr={hr:#x}");
        if CAP_FAIL_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!("taa: [capture] setup failed; depth stays unavailable");
        }
        return None;
    }

    let fsrv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let sdesc = SrvDesc {
        format: FMT_R24_UNORM_X8_TYPELESS,
        view_dimension: SRV_DIM_TEXTURE2D,
        most_detailed_mip: 0,
        mip_levels: u32::MAX,
        ..Default::default()
    };
    let mut srv = std::ptr::null_mut();
    let hr2 = fsrv(dev, new_tex, &raw const sdesc, &raw mut srv);
    crate::cl!("capture CreateSRV hr={:#x} srv={:p} tex={:p}", hr2, srv, new_tex);
    if hr2 != 0 || srv.is_null() {
        log::info!("taa: [capture] CreateSRV hr={hr2:#x}");
        release(new_tex);
        if CAP_FAIL_LOGGED.swap(1, Ordering::Relaxed) == 0 {
            log::info!("taa: [capture] setup failed; depth stays unavailable");
        }
        return None;
    }
    Some((new_tex, srv))
}

/// Record bookkeeping + the `[capture]`/`[capstats]` vocabulary (§5.2). The
/// `[capture]` provenance line keeps the established rate limit: emitted on a
/// source change (an attachment swap) or every 120th capture (a refresh
/// heartbeat). `[capstats]` is the §5.2 pool-statistics census (stage 4:
/// slots, logical bytes against the ceiling, capture/skip counts; slot
/// refcounts arrive with the stage-5/6 pool state machine).
fn note_capture(record: CaptureRecord, slot_srv: usize) {
    let (ticks, slots, bytes, captures, skipped) = {
        let mut pool = pool_lock();
        pool.records.insert(record.size, record);
        pool.latest = Some(record.size);
        pool.captures += 1;
        (pool.captures, pool.slots.len(), pool.used_bytes, pool.captures, pool.skipped)
    };
    let src_u64 = record.src as u64;
    let prev = CAP_SRC_LAST.swap(src_u64, Ordering::Relaxed);
    let n = CAP_LOG_TICK.fetch_add(1, Ordering::Relaxed);
    if prev != src_u64 && record.frame >= THRASH_ARM_FRAME {
        // [ddiag] thrash detector: source changes feed the streak that dumps
        // the bind-sequence ring (see the ring section above).
        note_thrash(record.frame, src_u64, prev);
    }
    if prev != src_u64 || n.is_multiple_of(120) {
        // §5.2: the line carries the candidate identity and issuing context
        // alongside the pointer provenance it replaces.
        log::info!(
            "taa: [capture] frame={} copy{} src={:p} -> slot dst={:p} srv={:p} {}x{} CAPTURE_SRC={:x} cand={} ctx={:p}",
            record.frame,
            if prev == src_u64 { "" } else { " (source change)" },
            record.src as *mut c_void,
            record.slot_tex as *mut c_void,
            slot_srv as *mut c_void,
            record.size.0,
            record.size.1,
            src_u64,
            record.src_candidate.map_or_else(|| "-".to_string(), |c| c.key()),
            record.ctx as *mut c_void,
        );
    }
    if ticks.is_multiple_of(120) {
        log::info!(
            "taa: [capstats] frame={} slots={} bytes={}/{} budget captures={} skipped={}",
            record.frame, slots, bytes, CAPTURE_BUDGET_BYTES, captures, skipped
        );
    }
}

/// The most recent capture's slot: (tex, srv, w, h), or `None` when nothing
/// has been captured yet. The resolve consumers read this instead of the
/// deleted `CAPTURE_TEX/SRV/W/H` borrowed-alias group (§2.1: the non-atomic
/// alias group ceases to exist).
pub fn latest_slot() -> Option<(usize, usize, u32, u32)> {
    let pool = pool_lock();
    let size = pool.latest?;
    let s = pool.slots.get(&size)?;
    Some((s.tex.0 as usize, s.srv.0 as usize, size.0, size.1))
}

/// The frame of the last capture recorded for a size — the per-capture
/// freshness source (§1.5 rule 5), replacing the deleted (w,h)-keyed
/// `CAP_WRITTEN_FRAME` stamp map.
pub fn last_capture_frame(w: u32, h: u32) -> Option<u64> {
    pool_lock().records.get(&(w, h)).map(|r| r.frame)
}

/// The full record for a size (provenance fields for the `[ndbind]` census).
pub fn capture_record(w: u32, h: u32) -> Option<CaptureRecord> {
    pool_lock().records.get(&(w, h)).copied()
}

/// §1.5 freshness semantics: the capture's own frame within a window of "now",
/// with wrapping arithmetic (the resolve counter is a u32 that wraps).
pub fn capture_fresh(frame: u64, now: u64, window: u32) -> bool {
    now.wrapping_sub(frame) < u64::from(window)
}

// ---------------------------------------------------------------------------
// DepthSelector + publication boundary (stage 5: spec §1.4, §1.5, §1.9, §1.10,
// §2.1 `capture_rank` REPLACED / `DEPTH_MODE` REPLACED rows).
//
// The selector is deterministic and K2-aware, and runs in TrustedProvenance
// mode (§1.5 "Behavior while validation is disabled (stages 2–5)"): eligibility
// requires `ValidationState::Trusted` — a capture whose provenance is the
// experimentally proven acquisition path (K1: OM-unbind async GPU-to-GPU copy;
// F5/s73–s74). Trust attaches to the *mechanism and its experimental record*,
// never to per-capture content verification, and `Trusted` never substitutes
// for evidence (§1.5).
//
// Publication goes through `PublishedDepthSlot` — the sole boundary. Stage 7
// deleted the legacy publication path (`publish_depth_source`, the
// `DEPTH_TEX`/`DEPTH_SRV` statics) and the `FC3_TAA_DEPTHSEL` switch together
// (§7 stage-7 row, §7 switch mechanics). The device-identity invariant is
// absolute: the
// published candidate's `device_id` must equal the resolve context's
// `DeviceId`, re-derived at each Present, and re-checked at publish time and
// resolve time; a mismatch is rejected, logged `[dgate]`, and resolves as
// no-depth (§1.4, defense in depth).
// ---------------------------------------------------------------------------

/// §1.3/§1.4 validation state, carried with the publication. Stages 2–5 use
/// only `Trusted` (provenance) and `Unknown` (no recorded provenance —
/// ineligible); stage 6's ValidationManager adds live `Pending`/`Valid`/
/// `Invalid` transitions per capture (§1.8). `Unknown` is never treated as
/// `Valid` or `Trusted` anywhere (§1.3); the trusted/validated notions are
/// never merged (§1.5), and `Trusted` never substitutes for evidence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValidationState {
    Pending,
    /// §1.3: nothing verified about this capture — never treated as Valid or
    /// Trusted anywhere. Constructed by the migration path's bookkeeping.
    #[allow(dead_code)]
    Unknown,
    /// Content-verified via contract S on this specific capture (stage 6+).
    Valid,
    /// Provenance trust only: the capture came from the experimentally proven
    /// path (K1). Not content-verified; the selector's fallback tier once
    /// validation is live (§1.5).
    Trusted,
    /// Content-verified as NOT holding written depth (contract S failed).
    Invalid,
}

impl ValidationState {
    pub fn name(self) -> &'static str {
        match self {
            ValidationState::Pending => "pending",
            ValidationState::Unknown => "unknown",
            ValidationState::Valid => "valid",
            ValidationState::Trusted => "trusted",
            ValidationState::Invalid => "invalid",
        }
    }
}

/// §1.10 source-content confidence — independent of `frame`: a recent
/// `CopyResource` proves the copy happened recently, nothing about whether the
/// source holds current scene depth.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SourceConfidence {
    /// Contract S passed recently (content-verified; stage 6+).
    Observed,
    /// Captured by the proven mechanism, content not verified (stages 2–5).
    ProvenanceTrusted,
    /// The never-cleared half-res field: contents may predate the current
    /// scene phase by unbounded time (§1.10, F3).
    StaleRisk,
}

impl SourceConfidence {
    pub fn name(self) -> &'static str {
        match self {
            SourceConfidence::Observed => "observed",
            SourceConfidence::ProvenanceTrusted => "provenance",
            SourceConfidence::StaleRisk => "stale-risk",
        }
    }
}

/// §1.4 `PublishedDepth`: the publication unit. Replaced as a whole through
/// `PublishedDepthSlot` (single mutex; §5.1 publication-write row), so a
/// reader never sees candidate, SRV, frame, size and validation disagree.
#[derive(Clone, Copy)]
pub struct PublishedDepth {
    pub candidate: CandidateId,
    /// The capture slot's SRV, owned (§1.4): AddRef'd at publish time, the
    /// previous publication's reference released on the swap.
    pub srv: SyncPtr,
    /// Capture frame (copy-issue time) — §1.9's only freshness test.
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    pub validation: ValidationState,
    /// §1.10 — independent of `frame`.
    pub source_confidence: SourceConfidence,
    /// §1.4 device-identity invariant: must equal the resolve context's id.
    pub device_id: DeviceId,
}

/// §2.1 `DEPTH_MODE` REPLACED row: the policy is this enum (`None`/
/// `Published`). Stage 7 deleted the legacy `DEPTH_MODE` static and the
/// never-set `==1` branch with it (REVIEW.md A11); this enum is the only
/// depth-availability state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DepthPolicy {
    None,
    Published,
}

static PUBLISHED: Mutex<Option<PublishedDepth>> = Mutex::new(None);
static SEL_LAST_KEY: Mutex<Option<String>> = Mutex::new(None);
static SEL_UNKNOWN_LOGGED: AtomicU32 = AtomicU32::new(0);
static SEL_INVALID_LOGGED: AtomicU32 = AtomicU32::new(0);
static SEL_MISMATCH_LOGGED: AtomicU32 = AtomicU32::new(0);
static SEL_RESOLVE_DEV_LOGGED: AtomicU32 = AtomicU32::new(0);

/// The registry's DeviceId for a context pointer, without drawing a
/// generation (§1.4: the resolve re-derives its device identity each Present;
/// this is a lookup, never an allocation).
pub fn device_id_for_ctx(ctx: *mut c_void) -> Option<DeviceId> {
    let key = ctx as usize;
    DEVICES
        .lock()
        .ok()
        .and_then(|ds| ds.iter().find(|e| e.ctx == key).map(|e| e.id))
}

/// The new path's policy, read from the publication boundary (§2.1 row).
pub fn policy() -> DepthPolicy {
    match PUBLISHED.lock() {
        Ok(slot) if slot.is_some() => DepthPolicy::Published,
        _ => DepthPolicy::None,
    }
}

/// The publication snapshot, unsnapped from any device/freshness gating.
pub fn published_snapshot() -> Option<PublishedDepth> {
    match PUBLISHED.lock() {
        Ok(slot) => *slot,
        Err(_) => None,
    }
}

/// Unit publication (§1.4): replace the whole value under the slot mutex,
/// releasing the previous publication's owned SRV reference. `None` publishes
/// nothing (§1.5 rule 4: the nodepth permutation, never a cleared buffer).
pub unsafe fn publish(p: Option<PublishedDepth>) {
    let mut slot = PUBLISHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let old = std::mem::replace(&mut *slot, p);
    if let Some(old) = old {
        release(old.srv.0);
    }
}

/// §1.9 single-snapshot read with the §1.4 resolve-side device re-check and
/// the publication's own freshness test. `None` when nothing is published,
/// the publication's frame is outside the window, or the resolve context's
/// device identity mismatches (rejected + `[dgate]`, resolves no-depth).
///
/// # Safety
/// `ctx` must be a live device context or null.
pub unsafe fn read_published(ctx: *mut c_void, now: u64, window: u32) -> Option<PublishedDepth> {
    let p = published_snapshot()?;
    let dev_id = device_id_for_ctx(ctx);
    if dev_id != Some(p.device_id) {
        let k = SEL_MISMATCH_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!(
                "taa: [dgate] resolve rejected: publication cand={} device={} resolve-device={} — device-identity invariant (§1.4), resolves no-depth",
                p.candidate.key(),
                p.device_id,
                dev_id.map_or_else(|| "unregistered".to_string(), |id| id.to_string())
            );
        }
        return None;
    }
    if capture_fresh(p.frame, now, window) {
        Some(p)
    } else {
        None
    }
}

/// A depth attachment shaped like the screen is a candidate for screen-space
/// reprojection; a square one is a shadow or atlas map and its depth belongs
/// to another camera. Compared against the back buffer, which is the
/// resolution the resolve samples at.
/// Pure core: is (w,h) within 2% aspect of (bw,bh)? A zero-sized back buffer
/// is never screen-shaped; a zero attachment dimension gives a NaN/inf ratio,
/// which fails the comparison.
/// (Moved verbatim from taa.rs — §2.1 KEEP row: semantics unchanged, tests
/// carried over.)
pub fn shaped_like_back(w: u32, h: u32, bw: u32, bh: u32) -> bool {
    if bw == 0 || bh == 0 {
        return false;
    }
    let a = f64::from(w) / f64::from(h);
    let b = f64::from(bw) / f64::from(bh);
    (a - b).abs() / b < 0.02
}

/// §1.10 StaleRisk class: smaller than the back buffer but within half its
/// linear dimensions — the 640x360 field (F3), written long ago and never
/// cleared, whose contents may predate the current scene phase by unbounded
/// time. Half-res is a fallback only (§1.10 rule 1) and always carries this
/// confidence; per-capture frame freshness does not solve source staleness.
pub fn stale_risk_class(w: u32, h: u32, bw: u32, bh: u32) -> bool {
    (w, h) != (bw, bh) && u64::from(w) * 2 <= u64::from(bw) && u64::from(h) * 2 <= u64::from(bh)
}

/// §1.5 eligibility/ordering input: one pool capture record reduced to what
/// the deterministic ordering reads.
#[derive(Clone, Copy)]
pub struct SelectionEntry {
    pub candidate: CandidateId,
    /// The capture record's own frame (§1.5 rule 5 — never a (w,h)-keyed
    /// stamp another resource can inherit).
    pub frame: u64,
    pub size: (u32, u32),
    pub screen_shaped: bool,
    pub stale_risk: bool,
    pub fresh: bool,
    /// Stage 6 (§1.5: with validation enabled, `Trusted` becomes the fallback
    /// tier beneath `Valid`; the two are never merged): 0 = content-validated
    /// (contract S passed on this capture), 1 = Trusted provenance (no
    /// validation recorded, or its result still Pending). Validation status
    /// dominates size; ordering below the tier is unchanged.
    pub tier: u8,
}

impl SelectionEntry {
    fn age(&self, now: u64) -> u64 {
        now.wrapping_sub(self.frame)
    }

    fn pixels(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1)
    }

    /// §1.5 ordering: validation tier (validated-written before provenance-
    /// trusted, stage 6) → trusted → fresher capture frame → screen shape →
    /// size as tiebreak only, with the stable generation tiebreak; the
    /// StaleRisk tier (§1.10 rule 1, K2) keeps the half-res fallback below
    /// every non-stale candidate — size and freshness never override the
    /// confidence tier.
    fn better_than(&self, other: &Self, now: u64) -> bool {
        if self.tier != other.tier {
            return self.tier < other.tier;
        }
        if self.stale_risk != other.stale_risk {
            return !self.stale_risk;
        }
        if self.age(now) != other.age(now) {
            return self.age(now) < other.age(now);
        }
        if self.screen_shaped != other.screen_shaped {
            return self.screen_shaped;
        }
        if self.pixels() != other.pixels() {
            return self.pixels() > other.pixels();
        }
        self.candidate.generation < other.candidate.generation
    }
}

/// §1.5 pure ordering core over eligible entries (the caller applies the
/// device filter, provenance eligibility and the screen-shape/fallback-class
/// eligibility filter before building the list). Deterministic: the
/// generation tiebreak makes the result independent of input order.
pub fn select_best<'a>(entries: &'a [SelectionEntry], now: u64) -> Option<&'a SelectionEntry> {
    let mut best: Option<&SelectionEntry> = None;
    for e in entries.iter().filter(|e| e.fresh) {
        best = match best {
            None => Some(e),
            Some(b) if e.better_than(b, now) => Some(e),
            Some(b) => Some(b),
        };
    }
    best
}

/// Every pool capture record (the selector's input at Present).
pub fn all_records() -> Vec<CaptureRecord> {
    pool_lock().records.values().copied().collect()
}

fn log_selection_transition(key: &str, detail: &str) -> bool {
    let mut last = SEL_LAST_KEY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if last.as_deref() == Some(key) {
        return false;
    }
    *last = Some(key.to_string());
    log::info!("taa: [dgate] {detail}");
    true
}

/// Stage 5 selector driver (§5.1: the publication write runs on the Present
/// thread). Evaluates every pool capture record, filters by device identity
/// (§1.4) and provenance (§1.5: `Unknown` is never silently treated as
/// `Trusted`; the reason is logged), applies the deterministic ordering, and
/// publishes the winner through its own boundary — or publishes nothing:
/// §1.5 rule 4, "If nothing is validated-written and fresh, publish nothing
/// (nodepth permutation) rather than a cleared full-res buffer".
///
/// Returns the publication on success.
///
/// # Safety
/// `ctx` must be a live device context (the resolve's own) or null.
pub unsafe fn select_and_publish(
    ctx: *mut c_void,
    back: (u32, u32),
    now: u64,
    window: u32,
) -> Option<PublishedDepth> {
    let records = all_records();
    let dev_id = device_id_for_ctx(ctx);
    if dev_id.is_none() {
        let k = SEL_RESOLVE_DEV_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k == 0 {
            log::warn!(
                "taa: [dgate] resolve ctx={ctx:p} not in DeviceRegistry — device-identity invariant uncheckable (§1.4), publishing nothing"
            );
        }
    }
    let mut entries: Vec<SelectionEntry> = Vec::with_capacity(records.len());
    let mut unknown = 0usize;
    let mut mismatch = 0usize;
    let mut offshape = 0usize;
    let mut invalid = 0usize;
    for rec in records {
        let cand = match rec.src_candidate {
            Some(c) => c,
            // §1.5: a capture without recorded provenance is ineligible, and
            // the reason is logged once per transition — never silently
            // treated as Trusted.
            None => {
                unknown += 1;
                continue;
            }
        };
        match dev_id {
            Some(id) if cand.device_id == id => {}
            _ => {
                mismatch += 1;
                continue;
            }
        }
        let (w, h) = rec.size;
        // §1.5 rule 1: screen-shape match OR known-good fallback class. The
        // fallback class (the half-res field, §1.10) is screen-shaped, so the
        // screen-shape predicate carries both; square shadow/atlas maps are
        // ineligible.
        let screen_shaped = shaped_like_back(w, h, back.0, back.1);
        if !screen_shaped {
            offshape += 1;
            continue;
        }
        // Stage 6 (§1.5: validation status dominates): a content-verified
        // capture ranks in tier 0; a content-verified-bad capture is never
        // published (excluded, counted); everything else — no outcome, or its
        // result still Pending — keeps the Trusted provenance tier.
        let tier = match outcome_for(rec.size) {
            // §1.3: a verdict never migrates between captures — the Valid
            // result only tiers this record when it belongs to THIS capture.
            Some(o) if o.state == ValidationState::Valid && o.frame == rec.frame => 0,
            Some(o) if o.state == ValidationState::Invalid && o.frame == rec.frame => {
                invalid += 1;
                continue;
            }
            _ => 1,
        };
        entries.push(SelectionEntry {
            candidate: cand,
            frame: rec.frame,
            size: rec.size,
            screen_shaped,
            stale_risk: stale_risk_class(w, h, back.0, back.1),
            fresh: capture_fresh(rec.frame, now, window),
            tier,
        });
    }
    if invalid > 0 && SEL_INVALID_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!(
            "taa: [dgate] {invalid} capture record(s) contract-S-invalid — never published (§1.5: content-verified-bad is excluded, not ranked)"
        );
    }
    if unknown > 0 && SEL_UNKNOWN_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!(
            "taa: [dgate] {unknown} capture record(s) without provenance — ineligible (§1.5: Unknown is never Trusted)"
        );
    }
    if mismatch > 0 && SEL_MISMATCH_LOGGED.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!(
            "taa: [dgate] {mismatch} capture record(s) on another device — rejected by the device-identity invariant (§1.4)"
        );
    }
    let chosen = match select_best(&entries, now) {
        Some(e) => *e,
        None => {
            publish(None);
            let transitioned = log_selection_transition(
                "none",
                &format!(
                    "publish none: {} entry, {} unknown-provenance, {} device-mismatch, {} off-shape skipped — nothing eligible+fresh, publishing nothing (§1.5 rule 4: nodepth permutation, never a cleared buffer)",
                    entries.len(),
                    unknown,
                    mismatch,
                    offshape
                ),
            );
            // [ddiag] Death dump: the bind ring at the depth-death moment.
            // Transition-gated (a dead run re-evaluates the None arm every
            // resolve) and skipped for the empty startup case (0 records).
            if transitioned && !entries.is_empty() {
                dump_death_ring(now, entries.len());
            }
            return None;
        }
    };
    let Some((_slot_tex, srv)) = slot_ptrs(chosen.size.0, chosen.size.1) else {
        publish(None);
        return None;
    };
    // The publication owns its SRV reference (§1.4); the pool holds the slot
    // for the process lifetime, so the pointer cannot dangle between swaps.
    let held = addref(srv as *mut c_void);
    let validated = chosen.tier == 0;
    let p = PublishedDepth {
        candidate: chosen.candidate,
        srv: SyncPtr(held),
        frame: chosen.frame,
        width: chosen.size.0,
        height: chosen.size.1,
        // Stage 6 (§1.5): with validation live, a contract-S-validated capture
        // publishes `Valid` + `Observed`; without one (switch off, no outcome
        // yet, or result Pending) trust attaches to the proven acquisition
        // mechanism (§1.5 TrustedProvenance mode), never to content. The two
        // notions are never merged, and `Trusted` never substitutes for
        // evidence. Half-res always carries StaleRisk regardless (§1.10 rule 2).
        validation: if validated {
            ValidationState::Valid
        } else {
            ValidationState::Trusted
        },
        source_confidence: if chosen.stale_risk {
            SourceConfidence::StaleRisk
        } else if validated {
            SourceConfidence::Observed
        } else {
            SourceConfidence::ProvenanceTrusted
        },
        device_id: chosen.candidate.device_id,
    };
    publish(Some(p));
    // Transition key is the candidate and its size, not the capture frame:
    // a per-frame re-publish of the same winner is not a transition (the
    // frame rides the detail line, like the [depthstate] edge semantics).
    log_selection_transition(
        &format!("{}:{}x{}", p.candidate.key(), p.width, p.height),
        &format!(
            "publish cand={} frame={} {}x{} validation={} confidence={} age={} back={}x{} ({})",
            p.candidate.key(),
            p.frame,
            p.width,
            p.height,
            p.validation.name(),
            p.source_confidence.name(),
            now.wrapping_sub(p.frame),
            back.0,
            back.1,
            if validated { "stage-6 selector, contract-S validated" } else { "stage-5 selector, TrustedProvenance" }
        ),
    );
    Some(p)
}

// ---------------------------------------------------------------------------
// ValidationManager (stage 6: spec §7 stage-6 row, §1.8, §1.3.1 contracts
// S/C/I/R, §1.6 budget, §5.2 K3 diagnostics).
//
// Asynchronous validation of individual captured images, per §1.8's four
// events: (1) the capture copy is issued at the OM observation (K1, unchanged);
// (2) immediately after it — same batch, same thread, same context — the
// contract-S copy (`slot → stagingA`), the contract-C copy (`source →
// stagingB`) and one EVENT query are enqueued, enqueue-only: no Map, no Flush,
// no GetData on a hooked thread (§1.1 principle 6; the synchronous-stall class
// is structurally excluded); (3) the EVENT signals GPU-side (G3 — completion
// only, it validates no content); (4) CPU ingestion happens at the next
// Present (§5.1: Present is the single ingestion point), on signaled queries
// only, with stale results dropped on a `(generation, capture frame)` mismatch.
//
// Contract I re-verifies the published slot's integrity each frame: the copy
// is enqueued at the END of `on_present`, after the resolve's draws (the F6
// lesson — the diagnostic must not insert commands into the middle of the
// frame's engine work it is diagnosing), and its fingerprint is ingested at
// the next Present against the recorded baseline. Its stagingC is a ring
// lease (§1.6: the ring serves S/C/I; a slot serves one job at a time) —
// not a dedicated persistent texture, which would compete with the ring's
// second pair for the ceiling at full-HD-class sizes.
//
// Contract R (resolve sampling) is implemented as a fail-closed gate only:
// §1.3.1 forbids enabling it until the §1.7 issuance gate establishes the CB
// snapshot's non-interleaving condition, and stage 1 reported V10
// inconclusive — so no equivalence result is admissible this stage and none
// is ever emitted (`contract_r` below).
//
// The staging ring replaces the deleted single shared `STAGING_TEX` +
// `MDPROBE_BUSY` serialization (§1.8 "Ring replacement"): R ≥ 2 slots per
// active size class, leased under the §1.6/§4.2 ownership state machine — a
// slot is leasable only in Free state, never reused while its EVENT has not
// signaled or its result awaits ingestion. Staging bytes are accounted in
// exact logical sizes against the same 83,886,080-byte ceiling as the capture
// pool (§1.6 accounting basis); a request that would exceed it is skipped and
// logged, never partially satisfied.
// ---------------------------------------------------------------------------

/// §1.8: R ≥ 2 staging slots per active size class — two in-flight validation
/// copies without a busy flag, bounding CPU-side memory.
pub const RING_SLOTS_PER_CLASS: usize = 2;

/// F11 calibration preserved unchanged (§2.1 `ProbeVerdict::writes_depth`
/// KEEP row): fewest distinct sampled words a buffer may hold and still be
/// called written. A cleared depth-stencil is one value; a nearly cleared one
/// is two or three. Measured in-world, a real 1280x720 scene depth read 70648
/// distinct values with 46% off-mode, while cleared attachments read 1–2.
pub const DEPTH_MIN_DISTINCT: usize = 32;

/// Floor on the off-mode share (pixels differing from the dominant value).
/// Either test alone misfires (F11): the distinct count collapses on a clear,
/// but a 98%-sky buffer passes distinct while carrying almost no information.
const OFF_MODE_FLOOR: f64 = 0.02;

/// Ceiling on distinct words recorded per sampled histogram — the i686
/// address-space guard the old probe histogram carried (verdict-safe: a
/// buffer at the cap is far past `DEPTH_MIN_DISTINCT`; the cap only turns
/// `distinct` into a lower bound and can push the off-mode share up).
pub const PROBE_HIST_CAP: usize = 16384;

/// Sparse-sampling stride (§1.8 "Sparse sampling"): every 8th pixel in each
/// axis → 1/64 coverage. The F11 calibration leaves enormous headroom, and
/// coverage is a logged parameter reported with every result (§1.3.1 wording
/// rule: sampled evidence is never described as exhaustive).
pub const SAMPLE_STEP: u32 = 8;

/// FNV-1a offset basis — the fingerprint hash component of contract I.
const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// §1.3.1 contract S statistics + contract I fingerprint, over one sparse
/// sample of a row-major 32-bit-word image. `sampled`/`total` give the
/// coverage every log line must carry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SampleStats {
    pub sampled: u64,
    pub distinct: usize,
    pub dominant: u64,
    pub hash: u64,
    pub total: u64,
}

impl SampleStats {
    /// F11 verdict: written depth field rather than a clear value.
    pub fn writes_depth(&self) -> bool {
        if self.sampled == 0 || self.distinct < DEPTH_MIN_DISTINCT {
            return false;
        }
        #[allow(clippy::cast_precision_loss)]  // pixel counts far below 2^53, exact in f64
        {
            let off = (self.sampled - self.dominant) as f64 / self.sampled as f64;
            off >= OFF_MODE_FLOOR
        }
    }

    /// Contract I equality: sampled statistics + hash, all four fields.
    fn same_fingerprint(&self, other: &SampleStats) -> bool {
        self.sampled == other.sampled
            && self.distinct == other.distinct
            && self.dominant == other.dominant
            && self.hash == other.hash
    }
}

/// Sparse-sample statistics over a mapped staging region. `data` is the mapped
/// bytes, `pitch` the row stride in bytes; sample positions are every
/// `step`-th pixel of each axis. Words are read unaligned-safe (little-endian);
/// the histogram saturates at `PROBE_HIST_CAP` (later unseen words still count
/// in `sampled` and the hash, only the distinct tally freezes).
#[allow(clippy::many_single_char_names)]  // w/h/x/y are conventional dimensions, as in readback_reason_hist
pub fn sample_stats(data: &[u8], pitch: usize, w: u32, h: u32, step: u32) -> SampleStats {
    let mut hist: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    let mut sampled = 0u64;
    let mut hash = FNV_BASIS;
    let mut y = 0u32;
    while y < h {
        let row = (y as usize) * pitch;
        let mut x = 0u32;
        while x < w {
            let off = row + (x as usize) * 4;
            if off + 4 <= data.len() {
                let word =
                    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                hash = (hash ^ u64::from(word)).wrapping_mul(FNV_PRIME);
                sampled += 1;
                if hist.contains_key(&word) {
                    *hist.get_mut(&word).expect("checked") += 1;
                } else if hist.len() < PROBE_HIST_CAP {
                    hist.insert(word, 1);
                }
            }
            x += step;
        }
        y += step;
    }
    let dominant = hist.values().max().copied().unwrap_or(0);
    SampleStats {
        sampled,
        distinct: hist.len(),
        dominant,
        hash,
        total: u64::from(w) * u64::from(h),
    }
}

/// Contract C sampled equality (§1.3.1): compare stagingA (slot copy) against
/// stagingB (source copy) at the same sparse-sample positions. Returns
/// (sampled, mismatched). Sampled, never exhaustive — the log line carries the
/// coverage so the evidence class stays inspectable (§1.3.1 wording rule).
#[allow(clippy::many_single_char_names)]  // a/b/w/h/x/y are conventional dimensions and operands, as in readback_reason_hist
pub fn sampled_mismatches(a: &[u8], b: &[u8], pitch: usize, w: u32, h: u32, step: u32) -> (u64, u64) {
    let mut sampled = 0u64;
    let mut mismatched = 0u64;
    let mut y = 0u32;
    while y < h {
        let row = (y as usize) * pitch;
        let mut x = 0u32;
        while x < w {
            let off = row + (x as usize) * 4;
            if off + 4 <= a.len() && off + 4 <= b.len() {
                let wa = u32::from_le_bytes([a[off], a[off + 1], a[off + 2], a[off + 3]]);
                let wb = u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
                sampled += 1;
                if wa != wb {
                    mismatched += 1;
                }
            }
            x += step;
        }
        y += step;
    }
    (sampled, mismatched)
}

/// §6.2 stale-result dropping: a validation result belongs to the capture it
/// validated. The result is applied only while the pool's current record for
/// that size still carries the same candidate generation and capture frame;
/// a superseded capture's result is dropped, never applied to another image.
pub fn record_is_current(
    rec: Option<CaptureRecord>,
    cand: Option<CandidateId>,
    frame: u64,
) -> bool {
    match rec {
        Some(r) => r.frame == frame && r.src_candidate == cand,
        None => false,
    }
}

// --- Staging ring (§1.8 ring replacement) ------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RingState {
    /// Leasable: no EVENT outstanding, no result awaiting ingestion.
    Free,
    /// EVENT issued; the slot is never reused until signal + ingestion (§4.2).
    Pending,
}

struct RingSlot {
    tex_a: SyncPtr,
    tex_b: SyncPtr,
    /// EVENT query for this lease; null while Free.
    query: SyncPtr,
    state: RingState,
    /// Which job holds the slot: false = contracts S/C (capture validation),
    /// true = contract I (published-slot fingerprint). A slot serves one job
    /// at a time (§1.6); stagingB is unused by the I job.
    is_i: bool,
    cand: Option<CandidateId>,
    frame: u64,
    src: usize,
    slot_tex: usize,
}

impl RingSlot {
    fn null() -> RingSlot {
        RingSlot {
            tex_a: SyncPtr(std::ptr::null_mut()),
            tex_b: SyncPtr(std::ptr::null_mut()),
            query: SyncPtr(std::ptr::null_mut()),
            state: RingState::Free,
            is_i: false,
            cand: None,
            frame: 0,
            src: 0,
            slot_tex: 0,
        }
    }
}

#[derive(Default)]
struct RingClass {
    slots: Vec<RingSlot>,
    /// Round-robin cursor (§1.6).
    next: usize,
    /// Staging textures allocated and budget-counted (once per class).
    created: bool,
}

static RING: LazyLock<Mutex<std::collections::HashMap<(u32, u32), RingClass>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Per-size validation outcome — the selector's tier input (§1.5) and the
/// stale-drop anchor (§6.2). Keyed by capture size, exactly like the pool's
/// one-record-per-size pool it parallels.
#[derive(Clone, Copy)]
pub struct ValidationOutcome {
    pub state: ValidationState,
    /// The capture frame this outcome belongs to (a verdict never migrates
    /// between captures, §1.3).
    pub frame: u64,
}

static OUTCOMES: LazyLock<Mutex<std::collections::HashMap<(u32, u32), ValidationOutcome>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

pub fn outcome_for(size: (u32, u32)) -> Option<ValidationOutcome> {
    match OUTCOMES.lock() {
        Ok(m) => m.get(&size).copied(),
        Err(_) => None,
    }
}

fn set_outcome(size: (u32, u32), state: ValidationState, frame: u64) {
    if let Ok(mut m) = OUTCOMES.lock() {
        m.insert(size, ValidationOutcome { state, frame });
    }
}

/// Pure round-robin lease pick: the first Free slot from the cursor, else None.
fn pick_free(states: &[RingState], next: usize) -> Option<usize> {
    if states.is_empty() {
        return None;
    }
    for i in 0..states.len() {
        let idx = (next + i) % states.len();
        if states[idx] == RingState::Free {
            return Some(idx);
        }
    }
    None
}

enum Lease {
    /// (slot index, tex_a, tex_b) — textures created and budget-counted.
    Ready(usize, usize, usize),
    /// Both slots of the class hold in-flight validation (§1.8 event 3):
    /// contracts S/C defer for this capture; the candidate keeps its
    /// Trusted/Unknown state (§1.6 exhaustion rules — skip, never evict).
    Busy,
    /// The class's staging textures would exceed the §1.6 ceiling.
    NoBudget,
}

/// Lease a Free ring slot for `size`, creating the class's staging textures
/// on first use. Device calls run outside the ring lock (they re-enter the
/// hooked `CreateTexture2D` thunk, which takes other locks — the same discipline
/// the capture pool follows).
///
/// # Safety
/// `dev` must be a live device; `src_fmt` the source texture's format.
unsafe fn lease_ring_slot(dev: *mut c_void, size: (u32, u32), src_fmt: u32) -> Lease {
    // Fast path: an existing Free slot with its pair already allocated.
    // A Free slot whose pair was never allocated (class created, budget short
    // at an earlier lease) falls through to the allocation path below.
    // A created class with every slot in flight returns Busy: it must NEVER
    // fall through to pair creation — that would book the budget a second time
    // and leak the overwritten slot's textures. (Live-run finding: the
    // fall-through inflated used_bytes to 5 slot-equivalents and starved the
    // §1.6 ceiling for every other contract.)
    {
        let ring = ring_lock();
        if let Some(class) = ring.get(&size) {
            let n = class.slots.len();
            // Prefer a Free slot whose pair is already allocated (round-robin
            // from the cursor); a Free slot awaiting its first pair only falls
            // through to allocation when no ready slot exists.
            for i in 0..n {
                let idx = (class.next + i) % n;
                if class.slots[idx].state == RingState::Free && !class.slots[idx].tex_a.0.is_null() {
                    let s = &class.slots[idx];
                    return Lease::Ready(idx, s.tex_a.0 as usize, s.tex_b.0 as usize);
                }
            }
            let any_free = class.slots.iter().any(|s| s.state == RingState::Free);
            if !any_free && class.created {
                return Lease::Busy;
            }
        }
    }
    // Allocation path: budget gate, then create the pair for the chosen slot.
    let bytes = 2 * slot_bytes(size.0, size.1); // stagingA + stagingB, logical basis
    {
        let mut pool = pool_lock();
        if pool.used_bytes + bytes > CAPTURE_BUDGET_BYTES {
            pool.skipped += 1;
            let k = VSKIP_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!(
                    "taa: [capstats] ring: staging pair for {}x{} ({bytes} B) would exceed the {CAPTURE_BUDGET_BYTES} B ceiling — contracts S/C skipped for this capture (§1.6 exhaustion: skip, never partially satisfied)",
                    size.0, size.1
                );
            }
            return Lease::NoBudget;
        }
    }
    let (tex_a, tex_b) = match create_staging_pair(dev, size, src_fmt) {
        Some(pair) => pair,
        // Creation failed (logged, capped inside `create_staging`): the same
        // skip class as budget exhaustion — defer, never evict (§1.6).
        None => return Lease::NoBudget,
    };
    let mut ring = ring_lock();
    let class = ring.entry(size).or_default();
    if !class.created {
        class.created = true;
        class.slots.clear();
        for _ in 0..RING_SLOTS_PER_CLASS {
            class.slots.push(RingSlot::null());
        }
        class.next = 0;
    }
    // The pair's bytes are booked in the same pool counter as capture slots,
    // once per created pair, so the §1.6 ceiling sees one total.
    pool_lock().used_bytes += bytes;
    let states: Vec<RingState> = class.slots.iter().map(|s| s.state).collect();
    let idx = pick_free(&states, class.next).unwrap_or(0);
    // The slot picked here was Free with a null pair (the fast path returned
    // Ready otherwise); assigning it leaks nothing and books once.
    class.slots[idx].tex_a = SyncPtr(tex_a);
    class.slots[idx].tex_b = SyncPtr(tex_b);
    Lease::Ready(idx, tex_a as usize, tex_b as usize)
}

fn ring_lock() -> std::sync::MutexGuard<'static, std::collections::HashMap<(u32, u32), RingClass>> {
    RING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The class's staging pair: `tex_a` mirrors the capture slot's typeless
/// format (contract S copies slot→A, same-format), `tex_b` the source's own
/// format (contract C copies source→B, same-format — G6). USAGE_STAGING +
/// CPU_ACCESS_READ, no bind flags (a staging resource carries no views).
///
/// # Safety
/// `dev` must be a live device.
unsafe fn create_staging_pair(
    dev: *mut c_void,
    size: (u32, u32),
    src_fmt: u32,
) -> Option<(*mut c_void, *mut c_void)> {
    // Two independent textures even at equal format: contract C compares the
    // slot copy against the source copy — sharing one texture would compare
    // the image with itself.
    let a = create_staging(dev, size, FMT_R24G8_TYPELESS)?;
    let b = create_staging(dev, size, src_fmt)?;
    Some((a, b))
}

/// One USAGE_STAGING/CPU_ACCESS_READ texture, or None (logged, capped).
///
/// # Safety
/// `dev` must be a live device.
unsafe fn create_staging(dev: *mut c_void, size: (u32, u32), fmt: u32) -> Option<*mut c_void> {
    let ftex: CreateTexture2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let desc = Tex2DDesc {
        width: size.0,
        height: size.1,
        mip_levels: 1,
        array_size: 1,
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: USAGE_STAGING,
        bind_flags: 0,
        cpu_access_flags: CPU_ACCESS_READ,
        misc_flags: 0,
    };
    let mut tex = std::ptr::null_mut();
    let hr = ftex(dev, &raw const desc, std::ptr::null_mut(), &raw mut tex);
    if hr != 0 || tex.is_null() {
        let k = VSKIP_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!(
                "taa: [capstats] staging CreateTexture2D hr={} {}x{} fmt={} — contracts S/C skipped for this capture",
                hr_name(hr), size.0, size.1, fmt
            );
        }
        return None;
    }
    Some(tex)
}

static VSKIP_LOGGED: AtomicU32 = AtomicU32::new(0);
static VBUSY_LOGGED: AtomicU32 = AtomicU32::new(0);
static VQRY_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);
static VSTALE_LOGGED: AtomicU32 = AtomicU32::new(0);
static VMAP_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);
static VGETDATA_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);

/// K3 diagnostic counters — one per correctness notion, never merged (§1.3.1,
/// §5.2): S outcomes, C comparisons, I fingerprint results, R (always zero
/// this stage — the gate never admits a pass).
static VSRC_N: AtomicU64 = AtomicU64::new(0);
static VCAP_N: AtomicU64 = AtomicU64::new(0);
static VSLOT_N: AtomicU64 = AtomicU64::new(0);
static VSLOT_MISMATCH_N: AtomicU64 = AtomicU64::new(0);
static VSAMPLE_N: AtomicU64 = AtomicU64::new(0);
static VMDPRES_TICK: AtomicU64 = AtomicU64::new(0);

/// §1.8 event 2 — validation-copy issue. Called from `capture` immediately
/// after the capture copy, on the issuing context, in the same batch: the
/// same-source-snapshot guarantee (§1.3.1 contract C) requires the copies to
/// be enqueued back-to-back, not deferred to Present-time. Enqueue-only: the
/// only GPU work is two `CopyResource` calls and one EVENT query creation.
///
/// # Safety
/// `ctx` must be a live device context, `slot_tex`/`src` live textures.
pub unsafe fn enqueue_validation(
    dev: *mut c_void,
    ctx: *mut c_void,
    slot_tex: usize,
    src: *mut c_void,
    record: &CaptureRecord,
) {
    // Source format for stagingB (contract C copies source→B, same format).
    let mut sd = Tex2DDesc::default();
    let f_desc: TexGetDescFn = std::mem::transmute(*vt(src).add(TEX_GET_DESC));
    f_desc(src, &raw mut sd);
    let lease = match lease_ring_slot(dev, record.size, sd.format) {
        Lease::Ready(idx, a, b) => (idx, a, b),
        Lease::Busy => {
            let k = VBUSY_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!(
                    "taa: [capstats] ring: both {}x{} staging slots in flight — contracts S/C deferred for this capture (§1.8 event 3; candidate keeps its Trusted state)",
                    record.size.0, record.size.1
                );
            }
            return;
        }
        Lease::NoBudget => return,
    };
    let (idx, tex_a, tex_b) = lease;
    // EVENT query for this lease (creation is a device call, CPU-side).
    let qdesc = QueryDesc { query_type: QUERY_EVENT, misc_flags: 0 };
    let f_query: CreateQueryFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_QUERY));
    let mut query = std::ptr::null_mut();
    let hr = f_query(dev, &raw const qdesc, &raw mut query);
    if hr != 0 || query.is_null() {
        let k = VQRY_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!("taa: [capstats] CreateQuery(EVENT) hr={} — contracts S/C skipped for this capture", hr_name(hr));
        }
        return;
    }
    // The two validation copies, immediately after the capture copy, same
    // context — G2 places them at consecutive command-stream positions.
    let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    f_copy(ctx, tex_a as *mut c_void, slot_tex as *mut c_void);
    f_copy(ctx, tex_b as *mut c_void, src);
    // End is what signals an EVENT query (EVENT needs only End, no Begin);
    // enqueue-only like the copies — it never waits.
    let f_end: EndFn = std::mem::transmute(*vt(ctx).add(CTX_END));
    f_end(ctx, query);
    // Mark the slot Pending with its result identity (§1.8 event 4 anchors:
    // (candidate generation, capture frame)).
    {
        let mut ring = ring_lock();
        if let Some(class) = ring.get_mut(&record.size) {
            if let Some(slot) = class.slots.get_mut(idx) {
                slot.query = SyncPtr(query);
                slot.state = RingState::Pending;
                slot.is_i = false;
                slot.cand = record.src_candidate;
                slot.frame = record.frame;
                slot.src = record.src;
                slot.slot_tex = slot_tex;
                class.next = (idx + 1) % class.slots.len().max(1);
            }
        }
    }
    // A newer capture is in flight: its outcome is Pending until ingested
    // (§1.5 last-good retention reads this tier — Pending never upgrades to
    // Valid implicitly).
    set_outcome(record.size, ValidationState::Pending, record.frame);
}

/// §1.8 event 4 — CPU ingestion at Present (the single ingestion point, §5.1).
/// Polls each Pending ring slot's EVENT query with `GetData(DONOTFLUSH)` — no
/// thread waits on the GPU anywhere — and ingests signaled results: contract S
/// statistics (stagingA), contract C sampled equality (stagingA vs stagingB),
/// stale-result dropping, and the `[vsrc]`/`[vcap]`/`[mdpres]` vocabulary.
/// Also drives contract I's ingestion (the published-slot fingerprint).
///
/// # Safety
/// `ctx` must be a live device context.
pub unsafe fn ingest_validation(ctx: *mut c_void) {
    // Collect the slots whose EVENT has signaled (or errored) this Present.
    let mut done: Vec<((u32, u32), usize, bool, Option<CandidateId>, u64, usize, usize)> = Vec::new();
    {
        let mut ring = ring_lock();
        let f_get: GetDataFn = std::mem::transmute(*vt(ctx).add(CTX_GET_DATA));
        for (size, class) in ring.iter_mut() {
            for (idx, slot) in class.slots.iter_mut().enumerate() {
                if slot.state != RingState::Pending || slot.query.0.is_null() {
                    continue;
                }
                let hr = f_get(ctx, slot.query.0, std::ptr::null_mut(), 0, GETDATA_DONOTFLUSH);
                if hr == 1 {
                    continue; // not signaled yet — stays in flight
                }
                let meta = (
                    *size,
                    idx,
                    slot.is_i,
                    slot.cand,
                    slot.frame,
                    slot.tex_a.0 as usize,
                    slot.tex_b.0 as usize,
                );
                release(slot.query.0);
                slot.query = SyncPtr(std::ptr::null_mut());
                slot.state = RingState::Free;
                slot.is_i = false;
                if hr != 0 {
                    let k = VGETDATA_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
                    if k < 8 {
                        log::info!("taa: [mdpres] GetData hr={} — validation result dropped (slot reclaimed)", hr_name(hr));
                    }
                    continue;
                }
                done.push(meta);
            }
        }
    }
    for (size, _idx, is_i, cand, frame, tex_a, tex_b) in done {
        if is_i {
            // Contract I: fingerprint the published slot's copy against the
            // recorded baseline. No pool-record stale-drop — the I job's
            // identity is the publication it fingerprinted, and a changed
            // publication re-baselines rather than dropping (§1.3.1).
            ingest_i(ctx, size, cand, frame, tex_a);
            continue;
        }
        // §6.2 stale-drop: the result applies only to the capture it validated.
        if !record_is_current(capture_record(size.0, size.1), cand, frame) {
            let k = VSTALE_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!(
                    "taa: [vsrc] stale-drop cand={} frame={} {}x{} — superseded capture; result dropped, never applied (§6.2)",
                    cand.map_or_else(|| "-".to_string(), |c| c.key()), frame, size.0, size.1
                );
            }
            continue;
        }
        ingest_s_c(ctx, size, cand, frame, tex_a, tex_b);
    }
}

/// Contract S (stagingA statistics → `writes_depth`) + contract C (sampled
/// equality stagingA vs stagingB), mapped on the Present thread only.
///
/// # Safety
/// `ctx` must be a live device context; `tex_a`/`tex_b` live staging textures.
#[allow(clippy::many_single_char_names, clippy::too_many_arguments)]  // a/b conventional operands; one contract pair per call
unsafe fn ingest_s_c(
    ctx: *mut c_void,
    size: (u32, u32),
    cand: Option<CandidateId>,
    frame: u64,
    tex_a: usize,
    tex_b: usize,
) {
    let cand_key = cand.map_or_else(|| "-".to_string(), |c| c.key());
    let a = match map_read(ctx, tex_a, size) {
        Some(m) => m,
        None => return,
    };
    let b = match map_read(ctx, tex_b, size) {
        Some(m) => m,
        None => {
            unmap(ctx, tex_a);
            return;
        }
    };
    let a_bytes = unsafe { std::slice::from_raw_parts(a.data, a.len) };
    let b_bytes = unsafe { std::slice::from_raw_parts(b.data, b.len) };
    let stats = sample_stats(a_bytes, a.pitch as usize, size.0, size.1, SAMPLE_STEP);
    let (sampled, mismatched) =
        sampled_mismatches(a_bytes, b_bytes, a.pitch as usize, size.0, size.1, SAMPLE_STEP);
    unmap(ctx, tex_a);
    unmap(ctx, tex_b);

    let good = stats.writes_depth();
    let n = VSRC_N.fetch_add(1, Ordering::Relaxed) + 1;
    // §1.3.1 wording rule: every line carries its sample coverage — sampled
    // evidence is never described as exhaustive.
    log::info!(
        "taa: [vsrc] frame={} cand={} {}x{} distinct={} dominant={}/{} off={:.1}% good={} coverage=1/{} (sampled {} of {} px)",
        frame, cand_key, size.0, size.1, stats.distinct, stats.dominant, stats.sampled,
        off_mode_pct(stats), if good { "written-depth" } else { "clear/uniform" },
        SAMPLE_STEP * SAMPLE_STEP, stats.sampled, stats.total
    );
    let m = VCAP_N.fetch_add(1, Ordering::Relaxed) + 1;
    log::info!(
        "taa: [vcap] frame={} cand={} {}x{} sampled-equality mismatches={}/{} coverage=1/{} — sampled, not exhaustive (§1.3.1); G2 same-context ordering makes C probabilistic until E1/E3 report stream isolation",
        frame, cand_key, size.0, size.1, mismatched, sampled, SAMPLE_STEP * SAMPLE_STEP
    );
    set_outcome(size, if good { ValidationState::Valid } else { ValidationState::Invalid }, frame);
    // §5.2 `[mdpres]` census: result-ingestion cadence at Present.
    let t = VMDPRES_TICK.fetch_add(1, Ordering::Relaxed) + 1;
    if t.is_multiple_of(120) {
        log::info!(
            "taa: [mdpres] frame={} ingested={} vsrc={} vcap={} vslot={} vslot-mismatch={} vsample={}",
            crate::taa::resolves_now(), t, n, m,
            VSLOT_N.load(Ordering::Relaxed), VSLOT_MISMATCH_N.load(Ordering::Relaxed),
            VSAMPLE_N.load(Ordering::Relaxed)
        );
    }
}

struct Mapped {
    data: *const u8,
    pitch: u32,
    len: usize,
}

/// Map a staging texture READ on the Present thread, guarded by
/// `region_readable` (the F13 crash-class guard, lib.rs:139 — §2.1 KEEP row,
/// "KEPT inside ValidationManager (stage 6 only)").
///
/// # Safety
/// `ctx` must be a live device context; `tex` a live staging texture.
unsafe fn map_read(ctx: *mut c_void, tex: usize, size: (u32, u32)) -> Option<Mapped> {
    let v = vt(ctx);
    let mut msr = MappedSubresource { data: std::ptr::null_mut(), row_pitch: 0, depth_pitch: 0 };
    let f_map: MapFn = std::mem::transmute(*v.add(crate::taa::CTX_MAP));
    let hr = f_map(ctx, tex as *mut c_void, 0, MAP_READ, 0, (&raw mut msr).cast::<c_void>());
    if hr != 0 || msr.data.is_null() {
        let k = VMAP_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!("taa: [mdpres] Map(READ) hr={} {}x{} staging={:p} — result dropped", hr_name(hr), size.0, size.1, tex as *mut c_void);
        }
        return None;
    }
    let len = msr.row_pitch as usize * size.1 as usize;
    if !crate::region_readable(msr.data as usize, len) {
        let k = VMAP_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!("taa: [mdpres] mapped region not readable (data={:p} len={len}) — result dropped", msr.data);
        }
        return None;
    }
    Some(Mapped { data: msr.data as *const u8, pitch: msr.row_pitch, len })
}

///
/// # Safety
/// `ctx` must be a live device context; `tex` a mapped staging texture.
unsafe fn unmap(ctx: *mut c_void, tex: usize) {
    let f_unmap: UnmapFn = std::mem::transmute(*vt(ctx).add(crate::taa::CTX_UNMAP));
    f_unmap(ctx, tex as *mut c_void, 0);
}

#[allow(clippy::cast_precision_loss)]  // pixel counts far below 2^53, exact in f64
fn off_mode_pct(s: SampleStats) -> f64 {
    if s.sampled == 0 {
        0.0
    } else {
        (s.sampled - s.dominant) as f64 * 100.0 / s.sampled as f64
    }
}

// --- Contract I: published-slot lifetime/integrity (§1.3.1) -------------------

/// The recorded fingerprint of the currently published slot — the baseline
/// contract I compares against. One baseline at a time: when the publication
/// changes identity, the next ingest re-baselines (the check covers
/// [fingerprint recording, post-sampling of the current frame], §1.3.1).
static CI_BASELINE: Mutex<Option<(CandidateId, u64, SampleStats)>> = Mutex::new(None);
static VI_BUSY_LOGGED: AtomicU32 = AtomicU32::new(0);
static VI_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Contract I issue (§1.3.1): copy the published slot into a leased ring
/// slot's stagingA + EVENT, enqueued at the END of `on_present` — after the
/// resolve's draws for the frame, never mid-frame. One copy per frame,
/// published slot only.
///
/// stagingC is a **ring lease**, not a dedicated persistent texture (§1.6:
/// "staging ring for contracts S/C/I" — a slot serves one job at a time, and
/// the ring's budget line already counts these bytes). A dedicated stagingC
/// would compete with the ring's second pair for the §1.6 ceiling: at
/// 2560x1440 the pool + two pairs already book 73.7 MB of the 83,886,080 B
/// ceiling, leaving no room for a separate 14.7 MB texture. With every slot
/// in flight or unaffordable, the frame's check is skipped and logged (§1.6
/// exhaustion: skip, never evict).
///
/// # Safety
/// `dev`/`ctx` must be live device objects.
pub unsafe fn contract_i_enqueue(dev: *mut c_void, ctx: *mut c_void) {
    let p = match published_snapshot() {
        Some(p) => p,
        None => return,
    };
    let (slot_tex, w, h) = match slot_ptrs(p.width, p.height) {
        Some((tex, _srv)) => (tex, p.width, p.height),
        None => return,
    };
    let (idx, tex_a) = match lease_ring_slot(dev, (w, h), FMT_R24G8_TYPELESS) {
        Lease::Ready(idx, a, _b) => (idx, a),
        Lease::Busy => {
            let k = VI_BUSY_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!("taa: [vslot] contract I skipped: all {}x{} staging slots in flight — integrity check deferred (§1.6 skip rule)", w, h);
            }
            return;
        }
        Lease::NoBudget => {
            let k = VI_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!("taa: [vslot] contract I skipped: no budget for a staging slot — integrity check skipped (§1.6)");
            }
            return;
        }
    };
    let qdesc = QueryDesc { query_type: QUERY_EVENT, misc_flags: 0 };
    let f_query: CreateQueryFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_QUERY));
    let mut query = std::ptr::null_mut();
    let hr = f_query(dev, &raw const qdesc, &raw mut query);
    if hr != 0 || query.is_null() {
        let k = VI_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 8 {
            log::info!("taa: [vslot] CreateQuery(EVENT) hr={} — integrity check skipped", hr_name(hr));
        }
        return; // the slot stays Free — nothing was issued against it
    }
    let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    f_copy(ctx, tex_a as *mut c_void, slot_tex as *mut c_void);
    // End signals the EVENT query (EVENT needs only End); enqueue-only.
    let f_end: EndFn = std::mem::transmute(*vt(ctx).add(CTX_END));
    f_end(ctx, query);
    {
        let mut ring = ring_lock();
        if let Some(class) = ring.get_mut(&(w, h)) {
            if let Some(slot) = class.slots.get_mut(idx) {
                slot.query = SyncPtr(query);
                slot.state = RingState::Pending;
                slot.is_i = true;
                slot.cand = Some(p.candidate);
                slot.frame = p.frame;
                slot.slot_tex = slot_tex;
                class.next = (idx + 1) % class.slots.len().max(1);
            }
        }
    }
    crate::cl!("vslot copy slot={:p} staging={:p} {}x{} cand={} frame={}",
        slot_tex as *mut c_void, tex_a as *mut c_void, w, h, p.candidate.key(), p.frame);
}

/// Contract I ingest: fingerprint the leased slot's stagingA against the
/// recorded baseline and emit `[vslot]` (the F10 check: does the slot still
/// hold what it held at capture?). Runs on the Present thread inside the
/// ring-ingestion loop; the mismatch implicates [fingerprint recording,
/// post-sampling], and contract R disambiguates which — when it runs.
///
/// # Safety
/// `ctx` must be a live device context; `tex_a` a live staging texture.
unsafe fn ingest_i(ctx: *mut c_void, size: (u32, u32), cand: Option<CandidateId>, frame: u64, tex_a: usize) {
    let Some(cand) = cand else { return };
    let Some(m) = map_read(ctx, tex_a, size) else { return };
    let m_bytes = unsafe { std::slice::from_raw_parts(m.data, m.len) };
    let stats = sample_stats(m_bytes, m.pitch as usize, size.0, size.1, SAMPLE_STEP);
    unmap(ctx, tex_a);
    VSLOT_N.fetch_add(1, Ordering::Relaxed);
    let mut base = CI_BASELINE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let same = base.as_ref().is_some_and(|(c, f, _)| *c == cand && *f == frame);
    match base.as_ref() {
        None => {
            *base = Some((cand, frame, stats));
            log::info!(
                "taa: [vslot] baseline cand={} frame={} {}x{} fp=distinct:{}/dominant:{}/hash:{:016x} coverage=1/{}",
                cand.key(), frame, size.0, size.1,
                stats.distinct, stats.dominant, stats.hash, SAMPLE_STEP * SAMPLE_STEP
            );
        }
        Some(_) if !same => {
            // Publication changed identity: the old baseline no longer
            // describes this slot — re-baseline, never compare across it.
            *base = Some((cand, frame, stats));
            log::info!(
                "taa: [vslot] baseline reset cand={} frame={} (previous publication superseded) fp=distinct:{}/dominant:{}/hash:{:016x}",
                cand.key(), frame, stats.distinct, stats.dominant, stats.hash
            );
        }
        Some((c, f, fp)) => {
            if stats.same_fingerprint(fp) {
                log::info!(
                    "taa: [vslot] match cand={} frame={} {}x{} fp=distinct:{}/dominant:{}/hash:{:016x} — slot holds its fingerprinted contents at post-sampling",
                    c.key(), *f, size.0, size.1, stats.distinct, stats.dominant, stats.hash
                );
            } else {
                VSLOT_MISMATCH_N.fetch_add(1, Ordering::Relaxed);
                log::warn!(
                    "taa: [vslot] MISMATCH cand={} frame={} {}x{} baseline=distinct:{}/dominant:{}/hash:{:016x} now=distinct:{}/dominant:{}/hash:{:016x} — slot changed within [fingerprint recording, post-sampling] (F10 check; R disambiguates when run)",
                    c.key(), *f, size.0, size.1, fp.distinct, fp.dominant, fp.hash,
                    stats.distinct, stats.dominant, stats.hash
                );
            }
        }
    }
}

// --- Contract R: resolve sampling correctness (§1.3.1) — fail-closed gate ----

/// Contract R reproduces the production resolve's recorded submission
/// configuration and compares the shader's sampled depth against the slot's
/// independently-read fingerprint. §1.3.1 is explicit: **R remains disabled
/// until every requirement is implemented and verified** — above all the CB
/// snapshot ordering contract's condition 4, which depends on the §1.7
/// issuance gate. Stage 1 (`STAGE1_INVESTIGATION.md`) reported V10
/// INCONCLUSIVE — the engine's primary submission path bypasses all hooks
/// (F7) — so the gate "stays in force permanently until new evidence
/// exists", and no full-equivalence result is admissible. The gate below is
/// therefore the whole of contract R this stage: it enumerates the conditions,
/// reports the first unmet one, and never runs a pass or emits an equivalence
/// claim. K3's `[vsample]` counter stays at zero by construction.
pub mod contract_r {
    use std::sync::atomic::{AtomicBool, Ordering};

    static NOTED: AtomicBool = AtomicBool::new(false);

    /// The §1.3.1 enablement conditions that are NOT met. An empty list would
    /// mean every requirement holds — unreachable while the issuance gate is
    /// unresolved (stage-1 V10 inconclusive), and the only path to a pass.
    pub fn unmet_conditions() -> Vec<&'static str> {
        let mut v = Vec::new();
        if !crate::cfg::vsample() {
            v.push("FC3_TAA_VSAMPLE switch off");
        }
        // §1.3.1 item 1 condition 4: the CB snapshot's non-interleaving
        // enqueue is unverifiable until the §1.7 issuance gate reports.
        v.push(
            "§1.7 issuance gate unresolved (stage-1 V10 inconclusive; F7 unhooked submission path) — CB snapshot ordering condition 4 unverifiable, no full-equivalence result admissible",
        );
        // V11 (getter/policy coverage) is verified (STAGE1_INVESTIGATION.md) —
        // it blocks nothing; listed here only so the enumeration stays honest.
        v
    }

    /// Once-per-run `[vsample]`-class log: the disabled reason, so the absent
    /// diagnostic is never mistaken for a diagnostic that found nothing
    /// (§5.2's absence-logging rule, applied to R).
    pub fn note_gate() {
        if !NOTED.swap(true, Ordering::Relaxed) {
            let unmet = unmet_conditions();
            log::info!(
                "taa: [vsample] contract R disabled (fail-closed, §1.3.1): {} — no equivalence claim emitted; revisit when the issuance gate resolves",
                unmet.join("; ")
            );
        }
    }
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
    dump_candidates(when);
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

    // --- [ddiag] Unknown-DSV census (pure bounded-insert step) ---

    #[test]
    fn unknown_census_notes_fresh_once_then_counts() {
        let mut seen = std::collections::HashMap::new();
        let (fresh, capped) = unknown_census_note(&mut seen, 16, 0x5000);
        assert!(fresh && !capped, "first sight of an address is fresh");
        let (fresh, capped) = unknown_census_note(&mut seen, 16, 0x5000);
        assert!(!fresh && !capped, "rebinds count, not fresh");
        assert_eq!(seen[&0x5000], 2);
        assert_eq!(seen.len(), 1, "no duplicate entries");
    }

    #[test]
    fn unknown_census_stops_recording_at_the_cap() {
        let mut seen = std::collections::HashMap::new();
        for i in 0..16 {
            let (fresh, capped) = unknown_census_note(&mut seen, 16, i);
            assert!(fresh && !capped);
        }
        let (fresh, capped) = unknown_census_note(&mut seen, 16, 16);
        assert!(!fresh && capped, "cap holds; later addresses are dropped");
        assert_eq!(seen.len(), 16);
        // Past the cap even known addresses are not counted any more; the
        // caller's totals still carry them ("counted in totals only").
        let (fresh, capped) = unknown_census_note(&mut seen, 16, 0);
        assert!(!fresh && capped);
        assert_eq!(seen[&0], 1);
    }

    // --- [ddiag] Thrash streak (pure step, no COM) ---

    #[test]
    fn thrash_streak_counts_fast_changes_and_resets_on_slow() {
        // First change: frame 100 vs prev_frame 0 is slower than the gap -> 1.
        let mut streak = thrash_step(0, 0, 100, THRASH_GAP_FRAMES);
        assert_eq!(streak, 1);
        // Five consecutive fast changes (gap <= 30) build the streak to 6.
        for f in [105, 110, 115, 120, 125] {
            streak = thrash_step(f - 5, streak, f, THRASH_GAP_FRAMES);
        }
        assert_eq!(streak, 6, "six fast source changes form a burst");
        // A slow change resets the streak.
        let streak = thrash_step(125, streak, 200, THRASH_GAP_FRAMES);
        assert_eq!(streak, 1, "a change slower than the gap resets the burst");
    }

    // --- Stage 3 identity mechanics (pure, no COM — the readiness rule) ---

    fn test_desc() -> Tex2DDesc {
        Tex2DDesc {
            format: 44,
            width: 1280,
            height: 720,
            sample_count: 1,
            bind_flags: 0x40,
            ..Default::default()
        }
    }

    fn cand_into(map: &mut BTreeMap<usize, Candidate>, addr: usize, gen: u64, frame: u64) -> (CandidateId, bool, Option<Candidate>) {
        insert_candidate(
            map,
            addr,
            CandidateId { device_id: 1, generation: gen },
            &test_desc(),
            frame,
            Origin::Bind,
            SyncPtr(std::ptr::null_mut()),
        )
    }

    #[test]
    fn dedup_returns_the_same_identity_without_a_new_entry() {
        let mut map = BTreeMap::new();
        let first = cand_into(&mut map, 0xA000, 7, 5);
        assert!(first.1, "first registration is fresh");
        let again = cand_into(&mut map, 0xA000, 8, 9);
        assert!(!again.1, "re-registration of a live address dedups");
        assert_eq!(again.0, first.0, "dedup keeps the original identity");
        assert_eq!(map.len(), 1);
        assert_eq!(map[&0xA000].last_observed_frame, 9, "dedup advances the stamp");
        assert_eq!(map[&0xA000].first_seen_frame, 5);
    }

    #[test]
    fn eviction_is_policy_not_wipe_and_frees_a_slot_for_fresh_identity() {
        let mut map = BTreeMap::new();
        for i in 0..CANDIDATE_CAP {
            // Distinct frames make the eviction order deterministic: the
            // least recently observed (frame 0) entry is the victim.
            cand_into(&mut map, 0x10_0000 + i * 0x100, i as u64 + 1, i as u64);
        }
        assert_eq!(map.len(), CANDIDATE_CAP);
        // One over the cap: exactly one entry is retired, the map keeps the rest.
        let (_, _, retired) = cand_into(&mut map, 0x20_0000, CANDIDATE_CAP as u64 + 1, 0);
        assert_eq!(retired.expect("caller receives the retired entry").addr, 0x10_0000);
        assert_eq!(map.len(), CANDIDATE_CAP, "cap holds; nothing is wiped");
        assert!(!map.contains_key(&0x10_0000), "the least recently observed entry was retired");
        assert!(map.contains_key(&0x10_0100), "only the victim was retired");
        // The retired address, re-registered, gets its own fresh identity.
        let re = cand_into(&mut map, 0x10_0000, 99, 5);
        assert!(re.1, "a recycled address registers fresh after eviction");
    }

    #[test]
    fn generations_are_monotonic_per_device() {
        let dev = 0x3000 as *mut c_void;
        let id = unsafe { register_device(dev, std::ptr::null_mut()) };
        let (_, g1) = next_generation_for_dev(dev);
        let (_, g2) = next_generation_for_dev(dev);
        assert!(g2 > g1, "generations never reissue (§4.2)");
        assert_eq!(g1, 1, "first generation starts at 1");
        let (did, _) = next_generation_for_dev(dev);
        assert_eq!(did, id);
        // An unregistered pointer falls back to device 0 with its own counter.
        let (fid, fg) = next_generation_for_dev(0x3FFF as *mut c_void);
        assert_eq!(fid, 0);
        assert!(fg >= 1);
    }

    #[test]
    fn soft_release_state_never_evicts() {
        // A unique address in the global registry; the null reference keeps the
        // test COM-free (release(null) is a no-op).
        let addr = 0xDEAD_BEEF;
        insert_candidate_locked(addr, CandidateId { device_id: 1, generation: 1 }, &test_desc(), 1, Origin::Bind, SyncPtr(std::ptr::null_mut()))
            .expect("inserted");
        note_candidate_release(addr);
        assert!(is_candidate(addr), "a Release observation is not a retirement signal (§4.2)");
        note_candidate_release(addr);
        assert!(is_candidate(addr), "repeated releases stay soft state");
    }

    #[test]
    fn view_store_evicts_per_entry_at_the_cap() {
        let mut store: ViewStore<SyncPtr> = ViewStore::new();
        let mut released = Vec::new();
        for i in 0..(DSV_VIEW_CAP + 5) {
            insert_view(
                &mut store,
                DSV_VIEW_CAP,
                i,
                SyncPtr(std::ptr::null_mut()),
                |v| released.push(v.0 as usize),
                "dsv_view",
                |v: &SyncPtr| format!("tex={:p}", v.0),
            );
        }
        assert_eq!(store.map.len(), DSV_VIEW_CAP);
        assert_eq!(released.len(), 5, "the five oldest entries were evicted one at a time");
        assert!(!store.map.contains_key(&0), "FIFO order: oldest first");
        assert_eq!(
            VIEW_EVICT_TOTAL.load(Ordering::Relaxed),
            5,
            "every eviction is counted (run-4 follow-up diagnostic)"
        );
    }

    // --- Stage 4 capture-pool mechanics (pure, no COM — the readiness rule) ---

    #[test]
    fn slot_bytes_match_the_spec_accounting() {
        // §1.6: D24S8/R24G8 typeless stored at 32 bits/pixel.
        assert_eq!(slot_bytes(2560, 1440), 14_745_600);
        assert_eq!(slot_bytes(1280, 720), 3_686_400);
        assert_eq!(slot_bytes(640, 360), 921_600);
        assert_eq!(slot_bytes(0, 0), 0);
    }

    #[test]
    fn budget_ceiling_is_the_spec_value_and_the_reference_pool_fits() {
        assert_eq!(CAPTURE_BUDGET_BYTES, 83_886_080);
        // §1.6 reference pool: 1x1440p + 3x720p + 2x360p = 27,648,000 B.
        let pool = slot_bytes(2560, 1440) + 3 * slot_bytes(1280, 720) + 2 * slot_bytes(640, 360);
        assert_eq!(pool, 27_648_000);
        assert!(pool < CAPTURE_BUDGET_BYTES);
        // A sixth full-res slot would blow the ceiling: the gate skips it.
        assert!(6 * slot_bytes(2560, 1440) > CAPTURE_BUDGET_BYTES);
    }

    #[test]
    fn freshness_uses_wrapping_arithmetic() {
        assert!(capture_fresh(100, 150, 240));
        assert!(!capture_fresh(100, 340, 240), "exactly at the window edge is stale");
        assert!(capture_fresh(100, 339, 240));
        assert!(capture_fresh(u64::MAX - 5, 4, 240), "the u32 counter wraps");
    }

    // --- Stage 5 selector + publication mechanics (pure, no COM) ---

    #[test]
    fn screen_shaped_boundaries_and_ties() {
        // Moved verbatim from taa.rs (§2.1 KEEP row: semantics unchanged,
        // tests carried over).
        // Exact aspect tie: same ratio as the back buffer at any scale.
        assert!(shaped_like_back(640, 360, 640, 360)); // same size
        assert!(shaped_like_back(1280, 720, 640, 360)); // 2x
        assert!(shaped_like_back(320, 180, 640, 360)); // half
        // Equal w/h ties only when the back buffer is square too.
        assert!(shaped_like_back(1000, 1000, 800, 800));
        assert!(!shaped_like_back(1000, 1000, 640, 360)); // square vs 16:9
        // Near-16:9 inside the 2% band: 1366x768 is ~0.05% off 1920x1080.
        assert!(shaped_like_back(1366, 768, 1920, 1080));
        assert!(shaped_like_back(1280, 720, 1920, 1080));
        // Band edge is strict: exactly 2% off is OUT, just under is IN.
        assert!(shaped_like_back(101, 100, 100, 100)); // 1% off -> in
        assert!(!shaped_like_back(102, 100, 100, 100)); // exactly 2% -> out
        // Degenerate back sizes: never screen-shaped (guarded before the divide).
        assert!(!shaped_like_back(640, 360, 0, 360));
        assert!(!shaped_like_back(640, 360, 640, 0));
        // Degenerate attachment dims: NaN/inf ratios are never "close".
        assert!(!shaped_like_back(0, 0, 640, 360));
        assert!(!shaped_like_back(640, 0, 640, 360));
    }

    #[test]
    fn stale_risk_class_marks_the_half_res_field() {
        // §1.10: the 640x360 field against a 1280x720 back buffer.
        assert!(stale_risk_class(640, 360, 1280, 720));
        // The back-buffer size itself is never the stale class.
        assert!(!stale_risk_class(1280, 720, 1280, 720));
        // Larger than half in either linear dimension: not the half-res class.
        assert!(!stale_risk_class(700, 360, 1280, 720));
        // Quarter-res is within the class bound (half-or-smaller).
        assert!(stale_risk_class(320, 180, 1280, 720));
    }

    fn cand(gen: u64) -> CandidateId {
        CandidateId { device_id: 1, generation: gen }
    }

    fn sel(gen: u64, frame: u64, size: (u32, u32), shaped: bool, stale: bool, fresh: bool) -> SelectionEntry {
        // Tier 1 (Trusted provenance) — the stage-2–5 default; tier-0 cases
        // use `sel_valid`.
        SelectionEntry { candidate: cand(gen), frame, size, screen_shaped: shaped, stale_risk: stale, fresh, tier: 1 }
    }

    fn sel_valid(gen: u64, frame: u64, size: (u32, u32), stale: bool, fresh: bool) -> SelectionEntry {
        // Tier 0: contract-S validated (§1.5: validation status dominates).
        SelectionEntry { candidate: cand(gen), frame, size, screen_shaped: true, stale_risk: stale, fresh, tier: 0 }
    }

    #[test]
    fn selector_prefers_the_fresher_capture_within_a_class() {
        let now = 1000;
        let old = sel(1, now - 50, (1280, 720), true, false, true);
        let new = sel(2, now - 5, (1280, 720), true, false, true);
        assert!(select_best(&[old, new], now).unwrap().candidate.generation == 2);
        assert!(select_best(&[new, old], now).unwrap().candidate.generation == 2);
    }

    #[test]
    fn k2_half_res_never_outranks_full_res() {
        // §1.5 rule 4 / §1.10 rule 1: the stale-risk tier dominates freshness
        // and size — a fresher half-res field loses to an older full-res one.
        let now = 1000;
        let full_old = sel(1, now - 200, (1280, 720), true, false, true);
        let half_new = sel(2, now - 1, (640, 360), true, true, true);
        let both = [full_old, half_new];
        let best = select_best(&both, now).expect("someone eligible");
        assert_eq!(best.candidate.generation, 1, "full-res outranks fresher half-res");
        // Half-res alone is still eligible as the fallback.
        let only_half = [half_new];
        let alone = select_best(&only_half, now).expect("half-res fallback eligible");
        assert_eq!(alone.candidate.generation, 2);
    }

    #[test]
    fn selector_size_and_shape_tiebreaks() {
        // Carries over the deleted `capture_rank` preference (§1.5: the
        // screen-shape preference survives as selector predicates): among
        // equal age and confidence, screen shape decides, then the larger
        // buffer wins.
        let now = 1000;
        let big = sel(1, now - 10, (1280, 720), true, false, true);
        let small = sel(2, now - 10, (640, 360), true, false, true);
        assert_eq!(select_best(&[small, big], now).unwrap().size, (1280, 720));
        // Equal pixel count, different shape: screen-shaped wins.
        assert_eq!(480 * 480, 640 * 360);
        let square = sel(3, now - 10, (480, 480), true, false, true);
        assert_eq!(select_best(&[square, small], now).unwrap().size, (640, 360));
    }

    #[test]
    fn selector_generation_is_the_stable_tiebreak() {
        let now = 1000;
        let a = sel(7, now - 10, (1280, 720), true, false, true);
        let b = sel(3, now - 10, (1280, 720), true, false, true);
        assert_eq!(select_best(&[a, b], now).unwrap().candidate.generation, 3);
        assert_eq!(select_best(&[b, a], now).unwrap().candidate.generation, 3);
    }

    #[test]
    fn selector_is_input_order_independent() {
        // Determinism: every permutation of the same eligible set selects
        // the same winner (the generation tiebreak closes all equalities).
        let now = 1000;
        let entries = [
            sel(5, now - 30, (1280, 720), true, false, true),
            sel(2, now - 30, (1280, 720), true, false, true),
            sel(9, now - 80, (640, 360), true, true, true),
            sel(4, now - 5, (640, 360), true, true, false), // stale: filtered
        ];
        let mut perms: Vec<[SelectionEntry; 4]> = vec![entries];
        // Reverse and two swaps — enough coverage for the pairwise comparator.
        let mut r = entries;
        r.reverse();
        perms.push(r);
        let mut s = entries;
        s.swap(0, 2);
        perms.push(s);
        let want = select_best(&entries, now).unwrap().candidate.generation;
        for p in &perms {
            assert_eq!(select_best(p, now).unwrap().candidate.generation, want);
        }
        // The stale entry is never selected while a non-stale one is fresh.
        assert_ne!(want, 9);
        assert_ne!(want, 4);
    }

    #[test]
    fn nothing_fresh_selects_nothing() {
        // §1.5 rule 4: nothing eligible+fresh -> publish nothing (nodepth
        // permutation), never a cleared full-res buffer.
        let now = 1000;
        let stale1 = sel(1, now - 500, (1280, 720), true, false, false);
        let stale2 = sel(2, now - 900, (640, 360), true, true, false);
        assert!(select_best(&[stale1, stale2], now).is_none());
    }

    // Publication boundary: the global slot is process-wide, so these tests
    // serialize against each other; every publish ends with `publish(None)`,
    // whose release(null) is a no-op (COM-free).
    static PUB_LOCK: Mutex<()> = Mutex::new(());

    fn published(gen: u64, frame: u64, device_id: DeviceId) -> PublishedDepth {
        PublishedDepth {
            candidate: cand(gen),
            srv: SyncPtr(std::ptr::null_mut()),
            frame,
            width: 1280,
            height: 720,
            validation: ValidationState::Trusted,
            source_confidence: SourceConfidence::ProvenanceTrusted,
            device_id,
        }
    }

    #[test]
    fn publication_swaps_as_a_unit_and_reports_its_policy() {
        let _g = PUB_LOCK.lock().unwrap();
        let now = 1000;
        assert_eq!(policy(), DepthPolicy::None);
        unsafe {
            publish(Some(published(1, now, 1)));
            assert_eq!(policy(), DepthPolicy::Published);
            let snap = published_snapshot().expect("published");
            assert_eq!((snap.candidate.generation, snap.frame, snap.width), (1, now, 1280));
            // The unit replaces whole: frame and size never disagree.
            publish(Some(published(2, now - 7, 1)));
            let snap = published_snapshot().expect("published");
            assert_eq!((snap.candidate.generation, snap.frame), (2, now - 7));
            publish(None);
            assert_eq!(policy(), DepthPolicy::None);
            assert!(published_snapshot().is_none());
        }
    }

    #[test]
    fn read_published_enforces_device_identity_and_freshness() {
        let _g = PUB_LOCK.lock().unwrap();
        let now = 1000;
        // Direct registry entry, not `register_device`: that path runs the V9
        // `GetMultithreadProtected` QI on the context, and the test's fake
        // pointers are not live COM objects (the QI dereferences their vtable).
        let dev_id: DeviceId = 900;
        DEVICES.lock().unwrap().push(DeviceEntry {
            id: dev_id,
            dev: 0x7777_0000,
            ctx: 0x7777_0001,
            mt_protected: None,
            deferred_count: AtomicU64::new(0),
            next_gen: AtomicU64::new(0),
        });
        unsafe {
            // Match: device id equal and frame fresh.
            publish(Some(published(1, now, dev_id)));
            let ok = read_published(0x7777_0001 as *mut c_void, now, 240);
            assert!(ok.is_some(), "matching device + fresh frame reads the publication");
            // Device mismatch: rejected, resolves no-depth (§1.4).
            publish(Some(published(2, now, dev_id + 100)));
            assert!(read_published(0x7777_0001 as *mut c_void, now, 240).is_none());
            // Unregistered resolve context: identity uncheckable -> no-depth.
            publish(Some(published(3, now, dev_id)));
            assert!(read_published(0x9999_0001 as *mut c_void, now, 240).is_none());
            // Stale publication: outside the freshness window -> None.
            publish(Some(published(4, now - 1000, dev_id)));
            assert!(read_published(0x7777_0001 as *mut c_void, now, 240).is_none());
            publish(None);
        }
        DEVICES.lock().unwrap().retain(|e| e.id != dev_id);
    }

    // --- Stage 6 validation mechanics (pure, no COM — the readiness rule) ---

    fn word_image(w: u32, h: u32, fill: impl Fn(u32, u32) -> u32) -> Vec<u8> {
        let mut v = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for y in 0..h {
            for x in 0..w {
                v.extend_from_slice(&fill(x, y).to_le_bytes());
            }
        }
        v
    }

    #[test]
    fn writes_depth_preserves_the_f11_calibration() {
        // Cleared attachment: one or two distinct values — never "written".
        let cleared = SampleStats { sampled: 1000, distinct: 2, dominant: 998, hash: 0, total: 1000 };
        assert!(!cleared.writes_depth());
        // 98.1%-sky buffer: passes distinct but the off-mode floor (2%) rejects it.
        let sky = SampleStats { sampled: 1000, distinct: 40, dominant: 981, hash: 0, total: 1000 };
        assert!(!sky.writes_depth());
        // The F11 in-world reading: 70648 distinct, 46% off-mode — written.
        let scene = SampleStats { sampled: 100_000, distinct: DEPTH_MIN_DISTINCT + 1, dominant: 54_000, hash: 0, total: 100_000 };
        assert!(scene.writes_depth());
        // Boundary: exactly 32 distinct with exactly 2% off-mode passes;
        // one distinct fewer fails.
        let edge = SampleStats { sampled: 1000, distinct: DEPTH_MIN_DISTINCT, dominant: 980, hash: 0, total: 1000 };
        assert!(edge.writes_depth());
        let under = SampleStats { sampled: 1000, distinct: DEPTH_MIN_DISTINCT - 1, dominant: 980, hash: 0, total: 1000 };
        assert!(!under.writes_depth());
        // No samples: never written.
        assert!(!SampleStats { sampled: 0, distinct: 0, dominant: 0, hash: 0, total: 0 }.writes_depth());
    }

    #[test]
    fn sample_stats_counts_sparse_positions_and_saturates_the_histogram() {
        // 64x64 image, step 8 → 8x8 = 64 samples.
        let img = word_image(64, 64, |x, y| x + y);
        let s = sample_stats(&img, 64 * 4, 64, 64, 8);
        assert_eq!(s.sampled, 64);
        assert_eq!(s.total, 64 * 64);
        // Uniform image: one distinct value, dominant == sampled.
        let flat = word_image(64, 64, |_, _| 0x8000_0000);
        let f = sample_stats(&flat, 64 * 4, 64, 64, 8);
        assert_eq!((f.distinct, f.dominant, f.sampled), (1, 64, 64));
        // Two-tone: distinct 2; dominant is the majority side.
        let two = word_image(64, 64, |x, _| if x < 32 { 1 } else { 2 });
        let t = sample_stats(&two, 64 * 4, 64, 64, 8);
        assert_eq!(t.distinct, 2);
        // The hash is order-dependent: shuffling one sampled word changes it.
        let mut shuffled = img.clone();
        shuffled[0..4].copy_from_slice(&99u32.to_le_bytes());
        let h2 = sample_stats(&shuffled, 64 * 4, 64, 64, 8);
        assert_ne!(h2.hash, s.hash);
    }

    #[test]
    fn sampled_mismatches_compares_at_the_same_positions() {
        let a = word_image(64, 64, |x, y| (x + y) as u32);
        let mut b = a.clone();
        // One word differs at a sampled position (0,0) and one at an
        // unsampled position (1,1) — only the sampled one counts.
        b[0..4].copy_from_slice(&7u32.to_le_bytes());
        let off = (1 * 64 + 1) * 4;
        b[off..off + 4].copy_from_slice(&7u32.to_le_bytes());
        let (sampled, mismatched) = sampled_mismatches(&a, &b, 64 * 4, 64, 64, 8);
        assert_eq!(sampled, 64);
        assert_eq!(mismatched, 1, "only sampled positions are compared (§1.3.1: sampled, not exhaustive)");
        // Identical images: zero mismatches.
        let (s2, m2) = sampled_mismatches(&a, &a, 64 * 4, 64, 64, 8);
        assert_eq!((s2, m2), (64, 0));
    }

    #[test]
    fn ring_lease_is_round_robin_and_never_reuses_a_pending_slot() {
        // §1.6/§4.2 state machine, pure core: a Pending slot is never picked.
        assert_eq!(pick_free(&[], 0), None);
        assert_eq!(pick_free(&[RingState::Pending, RingState::Free], 0), Some(1));
        assert_eq!(pick_free(&[RingState::Free, RingState::Pending], 1), Some(0), "cursor wraps");
        assert_eq!(pick_free(&[RingState::Pending, RingState::Pending], 0), None, "both in flight: defer (§1.8 event 3)");
    }

    #[test]
    fn stale_results_drop_on_generation_or_frame_mismatch() {
        // §6.2: the result applies only to the capture it validated.
        let rec = CaptureRecord {
            frame: 100,
            src: 0x1000,
            src_candidate: Some(CandidateId { device_id: 1, generation: 7 }),
            slot_tex: 0x2000,
            size: (1280, 720),
            ctx: 0x3000,
        };
        let cand = Some(CandidateId { device_id: 1, generation: 7 });
        assert!(record_is_current(Some(rec), cand, 100));
        // Superseded by a newer capture of the same candidate.
        assert!(!record_is_current(Some(rec), cand, 101));
        // A different generation (recycled address, fresh identity).
        let other = Some(CandidateId { device_id: 1, generation: 8 });
        assert!(!record_is_current(Some(rec), other, 100));
        // No provenance, no record: never current.
        assert!(!record_is_current(None, None, 100));
    }

    #[test]
    fn contract_r_gate_is_fail_closed_while_the_issuance_gate_is_unresolved() {
        // §1.3.1: R never runs and never emits an equivalence claim while any
        // condition is unmet — the issuance gate (stage-1 V10 inconclusive)
        // is among them unconditionally.
        let unmet = contract_r::unmet_conditions();
        assert!(!unmet.is_empty());
        assert!(unmet.iter().any(|c| c.contains("issuance gate")));
    }

    #[test]
    fn validation_tier_dominates_the_ordering() {
        // §1.5: validated-written before provenance-trusted; within the tier,
        // the established ordering still applies.
        let now = 1000;
        let valid_old = sel_valid(1, now - 200, (1280, 720), false, true);
        let trusted_fresh = sel(2, now - 1, (1280, 720), true, false, true);
        let pair1 = [trusted_fresh, valid_old];
        let best = select_best(&pair1, now).expect("eligible");
        assert_eq!(best.candidate.generation, 1, "tier 0 outranks a fresher tier 1");
        // Half-res validated still beats full-res trusted? No — the StaleRisk
        // tier keeps K2: staleness dominates within/across when it differs…
        let valid_half = sel_valid(3, now - 1, (640, 360), true, true);
        let pair2 = [valid_half, trusted_fresh];
        let best2 = select_best(&pair2, now).expect("eligible");
        // tier first, then stale-risk: the validated half-res (tier 0, stale)
        // outranks the trusted full-res (tier 1) — validation status dominates
        // size (§1.5 rule 2), and K2 governs ordering *within* a tier.
        assert_eq!(best2.candidate.generation, 3);
        // Within tier 1, K2 still holds: fresh half-res loses to old full-res.
        let t1_full = sel(4, now - 200, (1280, 720), true, false, true);
        let t1_half = sel(5, now - 1, (640, 360), true, true, true);
        let pair3 = [t1_half, t1_full];
        let best3 = select_best(&pair3, now).expect("eligible");
        assert_eq!(best3.candidate.generation, 4);
    }

    #[test]
    fn fingerprint_equality_is_all_four_fields() {
        // Contract I: sampled statistics + hash; any difference is a mismatch.
        let base = SampleStats { sampled: 64, distinct: 30, dominant: 40, hash: 0x1234, total: 4096 };
        assert!(base.same_fingerprint(&base));
        assert!(!base.same_fingerprint(&SampleStats { sampled: 64, distinct: 30, dominant: 40, hash: 0x1235, total: 4096 }));
        assert!(!base.same_fingerprint(&SampleStats { sampled: 64, distinct: 30, dominant: 41, hash: 0x1234, total: 4096 }));
        assert!(!base.same_fingerprint(&SampleStats { sampled: 63, distinct: 30, dominant: 40, hash: 0x1234, total: 4096 }));
        assert!(!base.same_fingerprint(&SampleStats { sampled: 64, distinct: 31, dominant: 40, hash: 0x1234, total: 4096 }));
    }
}
