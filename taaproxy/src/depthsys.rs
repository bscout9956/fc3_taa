//! Stage-1 depth-system skeleton: `DeviceRegistry` plus the observation census.
//! Stage 3 adds the `CandidateRegistry` (identity + ownership, §7 stage-3 row):
//! structural `CandidateId`s with per-device generations, owned references,
//! Release-as-soft-state, policy eviction, and binding-driven discovery.
//! Stage 4 adds the `CaptureManager` (§7 stage-4 row, §1.6 budget, §1.7 K1):
//! the one capture mechanism — async GPU-to-GPU copy at OM unbind into a
//! budgeted slot pool, with `CaptureRecord` bookkeeping.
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
    qi, release, vt, Guid, SyncPtr, Tex2DDesc, TexGetDescFn, IID_ID3D11_TEXTURE2D,
    TEX_GET_DESC, DSV_GET_RESOURCE, BIND_DEPTH_STENCIL, CreateTexture2DFn, CreateSrvFn,
    SrvDesc, CopyResourceFn, CTX_COPY_RESOURCE, DEV_CREATE_TEXTURE2D, DEV_CREATE_SRV,
    SRV_DIM_TEXTURE2D, FMT_R24G8_TYPELESS, FMT_R24_UNORM_X8_TYPELESS, BIND_SHADER_RESOURCE,
    USAGE_DEFAULT,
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
/// dedup, so the caller must release the reference it passed in).
fn insert_candidate(
    map: &mut BTreeMap<usize, Candidate>,
    addr: usize,
    id: CandidateId,
    desc: &Tex2DDesc,
    frame: u64,
    origin: Origin,
    resource: SyncPtr,
) -> (CandidateId, bool) {
    if let Some(c) = map.get_mut(&addr) {
        c.last_observed_frame = frame;
        return (c.id, false);
    }
    if map.len() >= CANDIDATE_CAP {
        // Least recently observed first; ties broken by generation so the
        // ordering is deterministic. The evicted reference is released here —
        // this is the only retirement path besides device teardown (§4.2).
        let victim = map
            .iter()
            .min_by_key(|(_, c)| (c.last_observed_frame, c.id.generation))
            .map(|(a, c)| (*a, c.resource.0, c.id, c.last_observed_frame));
        if let Some((vaddr, vres, vid, vframe)) = victim {
            let k = EVICT_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 8 {
                log::info!(
                    "taa: [mdcapall] registry full at {CANDIDATE_CAP}, retiring cand={id} addr={vres:p} last_observed={vframe} (policy eviction; owned ref released)",
                    id = vid.key()
                );
            }
            unsafe { release(vres) };
            map.remove(&vaddr);
        }
    }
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
    (id, true)
}

fn insert_candidate_locked(
    addr: usize,
    id: CandidateId,
    desc: &Tex2DDesc,
    frame: u64,
    origin: Origin,
    resource: SyncPtr,
) -> Option<(CandidateId, bool)> {
    match CANDIDATES.lock() {
        Ok(mut map) => Some(insert_candidate(&mut map, addr, id, desc, frame, origin, resource)),
        Err(_) => None,
    }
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
                record_dsv_view(dsv as usize, extra);
            }
        }
        // Dedup or poisoned registry: the entry keeps its original reference;
        // this one is released.
        Some((_, false)) | None => release(tex),
    }
}

// --- Owned view maps (§2.3, §3.1: the raw-pointer DSV_TEX/SRV_TEX maps are
// replaced; lookups return references the registry keeps alive) ---------------

const DSV_VIEW_CAP: usize = 64;
const SRV_VIEW_CAP: usize = 512;

struct DsvView {
    tex: SyncPtr,
    /// Soft state (§4.2), diagnostic only: the engine released its DSV
    /// reference. The view entry and its texture reference are retained.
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

/// Per-entry eviction at the cap — never wipe-by-cap: each dropped entry's
/// owned reference is released exactly once (the F13-class guard).
fn insert_view<V, R: FnMut(V)>(
    store: &mut ViewStore<V>,
    cap: usize,
    addr: usize,
    val: V,
    mut release_val: R,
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
                    release_val(v);
                }
            }
            None => break,
        }
    }
    true
}

fn record_dsv_view(view_addr: usize, tex: *mut c_void) {
    match DSV_VIEWS.lock() {
        Ok(mut store) => {
            insert_view(&mut store, DSV_VIEW_CAP, view_addr, DsvView { tex: SyncPtr(tex), engine_released: false }, |v| {
                unsafe { release(v.tex.0) };
            });
        }
        Err(_) => unsafe { release(tex) },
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
    record_dsv_view(view as usize, tex);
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
            insert_view(&mut store, SRV_VIEW_CAP, srv as usize, SyncPtr(tex), |v| release(v.0));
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

    fn cand_into(map: &mut BTreeMap<usize, Candidate>, addr: usize, gen: u64, frame: u64) -> (CandidateId, bool) {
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
        cand_into(&mut map, 0x20_0000, CANDIDATE_CAP as u64 + 1, 0);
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
            insert_view(&mut store, DSV_VIEW_CAP, i, SyncPtr(std::ptr::null_mut()), |v| released.push(v.0 as usize));
        }
        assert_eq!(store.map.len(), DSV_VIEW_CAP);
        assert_eq!(released.len(), 5, "the five oldest entries were evicted one at a time");
        assert!(!store.map.contains_key(&0), "FIFO order: oldest first");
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
}
