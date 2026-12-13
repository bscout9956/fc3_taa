//! ReShade-style D3D11 depth detection, ported to Rust for the FC3 TAA proxy.
//!
// Copyright (C) 2014 Patrick Mours (ReShade D3D11 state tracking)
// Copyright (C) 2021 Patrick Mours (ReShade generic depth addon)
// SPDX-License-Identifier: BSD-3-Clause
//
// Ported from ReShade (https://reshade.me), D3D11 paths only:
//   - examples/09-depth/generic_depth_addon.cpp — the depth-stencil tracking,
//     per-resource draw statistics and the selection heuristic ("Generic Depth").
//   - include/reshade_api_format.hpp — `format_to_typeless`,
//     `format_to_default_typed`, `format_to_depth_stencil_typed`.
//   - source/d3d11/d3d11_device.cpp — the `CreateDepthStencilView` interception
//     that fixes default view descriptions.
//
// The port keeps ReShade's method intact: depth-stencil resources are tracked
// with their creation descriptors, DSV bindings are tracked per context, draw
// workloads (vertices / draw calls / indirect draws) are accumulated per
// depth-stencil resource, and at frame end the resource with the highest
// workload that passes the aspect-ratio and format filters is selected. In
// D3D11 the selected depth-stencil is made shader-accessible by rewriting its
// creation description to a typeless format with the shader-resource bind flag
// (ReShade's `on_create_resource` D3D11 branch), so its SRV can be created
// directly — no API-layer indirection.
//
// FC3 adaptations, documented where they diverge:
//   - The proxy renders through immediate contexts only, so there is one state
//     tracking per context pointer instead of per command queue, and
//     `ExecuteCommandList` merges the recorded list's state into the context.
//   - `DepthCopyBeforeClears` (ReShade's backup-copy feature, a config option
//     there) is ON for this port: FC3 clears its scene depth a second time
//     after the scene has written to it, so a live read at present time would
//     see cleared depth. The backup texture is created when a resource is first
//     selected and copied from at every depth-affecting clear, exactly like
//     ReShade's `on_clear_depth_impl` copy path.
//   - Multisampled depth-stencils are recorded but never selected: this port
//     has no depth-resolve capability path (ReShade gates on
//     `device_caps::resolve_depth_stencil`).
//   - The backup-reuse and delayed-destruction logic of
//     `track_depth_stencil_for_backup` is reduced to create-once-per-resource;
//     the proxy holds owned references and evicts bounded registries instead.
//   - The aspect-ratio heuristic is ReShade's default (`similar_aspect_ratio`);
//     the resolution-multiples and exact-match variants and the clear-index
//     override config are not ported.
//   - FC3's geometry never traverses a hooked context (the measurement `taa.rs`
//     records in its snapshot note), so ReShade's draw-call and vertex counters
//     stay at zero in this game. `DrawStats::binds` therefore counts the OM
//     state changes that bind each depth-stencil and feeds ReShade's own
//     `better_than` comparison; the counters, the filters and the selection
//     loop are unchanged, only the workload source differs.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::taa::{
    qi, release, vt, CreateSrvFn, IID_ID3D11_RESOURCE, SRV_DIM_TEXTURE2D, SrvDesc, SyncPtr,
    Tex2DDesc, CTX_COPY_RESOURCE, DEV_CREATE_SRV, DEV_CREATE_TEXTURE2D,
};

// ---------------------------------------------------------------------------
// DXGI formats (dxgiformat.h), depth-relevant only. Values cross-checked
// against ReShade's format enum (reshade_api_format.hpp), which mirrors DXGI
// for every format used here.
// ---------------------------------------------------------------------------
const FMT_R32G8_TYPELESS: u32 = 19;
const FMT_D32_FLOAT_S8_UINT: u32 = 20;
const FMT_R32_FLOAT_X8_UINT: u32 = 21; // ReShade `r32_float_x8_uint`: the SRV view of R32G8 typeless
const FMT_R32_TYPELESS: u32 = 39;
const FMT_D32_FLOAT: u32 = 40;
const FMT_R32_FLOAT: u32 = 41;
const FMT_R24G8_TYPELESS: u32 = 44;
const FMT_D24_UNORM_S8_UINT: u32 = 45;
const FMT_R24_UNORM_X8_TYPELESS: u32 = 46; // ReShade `r24_unorm_x8_uint`: the SRV view of R24G8 typeless
const FMT_X24_TYPELESS_G8_UINT: u32 = 47;
const FMT_R16_TYPELESS: u32 = 53;
const FMT_R16_FLOAT: u32 = 54;
const FMT_D16_UNORM: u32 = 55;
const FMT_R16_UNORM: u32 = 56;

// um/d3d11.h D3D11_BIND_FLAG.
const BIND_SHADER_RESOURCE: u32 = 0x8;
const BIND_DEPTH_STENCIL: u32 = 0x40;
// um/d3d11.h D3D11_CLEAR_FLAG.
const CLEAR_DEPTH: u32 = 0x1;

/// `format_to_typeless` (reshade_api_format.hpp), depth formats only — the
/// rewrite that makes a depth-stencil resource shader-accessible.
fn format_to_typeless(f: u32) -> u32 {
    match f {
        FMT_D16_UNORM | FMT_R16_TYPELESS => FMT_R16_TYPELESS,
        FMT_D32_FLOAT | FMT_R32_TYPELESS => FMT_R32_TYPELESS,
        FMT_D32_FLOAT_S8_UINT | FMT_R32G8_TYPELESS | FMT_R32_FLOAT_X8_UINT | FMT_X24_TYPELESS_G8_UINT => {
            FMT_R32G8_TYPELESS
        }
        FMT_D24_UNORM_S8_UINT | FMT_R24G8_TYPELESS | FMT_R24_UNORM_X8_TYPELESS => FMT_R24G8_TYPELESS,
        _ => f,
    }
}

/// `format_to_default_typed` (reshade_api_format.hpp): the SRV format of a
/// (typeless) depth resource — ReShade creates the selected depth-stencil's SRV
/// with exactly this mapping.
fn format_to_default_typed(f: u32) -> u32 {
    match f {
        FMT_D16_UNORM => FMT_R16_UNORM,
        FMT_R16_TYPELESS => FMT_R16_FLOAT,
        FMT_D32_FLOAT | FMT_R32_TYPELESS => FMT_R32_FLOAT,
        FMT_D32_FLOAT_S8_UINT | FMT_R32G8_TYPELESS => FMT_R32_FLOAT_X8_UINT,
        FMT_D24_UNORM_S8_UINT | FMT_R24G8_TYPELESS => FMT_R24_UNORM_X8_TYPELESS,
        _ => f,
    }
}

/// `format_to_depth_stencil_typed` (reshade_api_format.hpp): the DSV format of
/// a typeless depth resource — used to fix default DSV view descriptions.
fn format_to_depth_stencil_typed(f: u32) -> u32 {
    match f {
        FMT_R16_TYPELESS | FMT_R16_UNORM => FMT_D16_UNORM,
        FMT_R32_TYPELESS | FMT_R32_FLOAT => FMT_D32_FLOAT,
        FMT_R32G8_TYPELESS | FMT_R32_FLOAT_X8_UINT => FMT_D32_FLOAT_S8_UINT,
        FMT_R24G8_TYPELESS | FMT_R24_UNORM_X8_TYPELESS => FMT_D24_UNORM_S8_UINT,
        _ => f,
    }
}

/// DSV view-format fix for the `CreateDepthStencilView` interception, following
/// ReShade's `on_create_resource_view` rule: the format is only rewritten when
/// the app used a default (unknown) or a typeless format — which is what a
/// default view over a typeless (rewritten) depth resource carries; a concrete
/// format the app chose passes through untouched. `resource_typeless` is the
/// source resource's typeless format, `None` when the resource is not tracked.
#[must_use]
pub fn dsv_view_format(f: u32, resource_typeless: Option<u32>) -> u32 {
    if f != 0 && Some(f) != resource_typeless {
        return f; // App passed a concrete format; leave it alone.
    }
    match resource_typeless {
        Some(t) => format_to_depth_stencil_typed(t),
        None => f,
    }
}

/// The typeless format of a tracked depth-stencil resource, for the DSV view fix.
#[must_use]
pub fn resource_typeless_format(resource: *mut c_void) -> Option<u32> {
    if resource.is_null() {
        return None;
    }
    device_data()
        .lock()
        .unwrap()
        .resources
        .get(&(resource as usize))
        .map(|r| r.desc.typeless_format)
}

/// `check_aspect_ratio`, ReShade's default `similar_aspect_ratio` heuristic
/// (generic_depth_addon.cpp): accept when the aspect ratios are close or the
/// dimensions are near-exact multiples in the 0.5..1.85 range.
fn check_aspect_ratio(w_check: f32, h_check: f32, w: f32, h: f32) -> bool {
    if w_check == 0.0 || h_check == 0.0 {
        return true;
    }
    let w_ratio = w / w_check;
    let h_ratio = h / h_check;
    let aspect_delta = (w / h) - (w_check / h_check);
    aspect_delta.abs() <= 0.1 && w_ratio <= 1.85 && w_ratio >= 0.5 && h_ratio <= 1.85 && h_ratio >= 0.5
}

// ---------------------------------------------------------------------------
// Statistics (generic_depth_addon.cpp draw_stats / depth_stencil_frame_stats).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default, PartialEq)]
struct Viewport {
    width: u32,
    height: u32,
}

#[derive(Clone, Copy, Default)]
struct DrawStats {
    vertices: u64,
    drawcalls: u64,
    drawcalls_indirect: u64,
    /// FC3 adaptation: OM state changes that bind this depth-stencil. FC3's
    /// geometry never traverses a hooked context (see `taa.rs`'s snapshot note),
    /// so the draw-call counters ReShade accumulates stay at zero here; the bind
    /// count is the workload signal the game does expose, and it feeds the same
    /// `better_than` comparison ReShade uses.
    binds: u64,
    last_viewport: Viewport,
}

impl DrawStats {
    fn merge(&mut self, o: &DrawStats) {
        self.vertices += o.vertices;
        self.drawcalls += o.drawcalls;
        self.drawcalls_indirect += o.drawcalls_indirect;
        self.binds += o.binds;
        if o.last_viewport != Viewport::default() {
            self.last_viewport = o.last_viewport;
        }
    }

    /// The workload a depth-stencil received this frame: ReShade's draw calls,
    /// plus the binds that stand in for them where draws are unobservable.
    fn workload(&self) -> u64 {
        self.drawcalls + self.binds
    }

    /// `draw_stats::operator>`, `prefer_vertices` heuristic (the default): when
    /// most draws are direct, pick by vertices; otherwise by draw calls. With no
    /// vertex signal at all (FC3), the comparison falls back to the workload.
    fn better_than(&self, o: &DrawStats) -> bool {
        if self.drawcalls_indirect < (self.drawcalls / 3) {
            if self.vertices != 0 || o.vertices != 0 {
                self.vertices > o.vertices
            } else {
                self.workload() > o.workload()
            }
        } else {
            self.drawcalls > o.drawcalls
        }
    }
}

#[derive(Clone, Copy)]
enum ClearOp {
    ClearDepthStencilView,
}

#[derive(Clone, Copy)]
struct ClearStats {
    stats: DrawStats,
    op: ClearOp,
    copied_during_frame: bool,
}

#[derive(Default, Clone)]
struct DepthStencilFrameStats {
    total: DrawStats,
    /// Stats since the last clear operation.
    current: DrawStats,
    clears: Vec<ClearStats>,
    copied_during_frame: bool,
    reversed_clear_value: bool,
}

// ---------------------------------------------------------------------------
// Tracked state (generic_depth_device_data / state_tracking).
// ---------------------------------------------------------------------------

struct DepthDesc {
    /// Format the game created the depth-stencil with (before the rewrite).
    orig_format: u32,
    /// Typeless format the resource actually has after the rewrite.
    typeless_format: u32,
    width: u32,
    height: u32,
    samples: u32,
}

struct DepthStencilResource {
    desc: DepthDesc,
    last_frame_stats: DepthStencilFrameStats,
    /// Frame in which the depth-stencil was last/first seen used (u64::MAX = never).
    last_used_in_frame: u64,
    first_used_in_frame: u64,
    /// Owned ID3D11Resource reference so the pointer stays valid after eviction.
    held: SyncPtr,
}

/// Backup texture for `DepthCopyBeforeClears` (generic_depth_device_data's
/// depth_stencil_backups entry, reduced to create-once-per-resource).
struct Backup {
    depth: usize,
    backup_tex: SyncPtr,
}

#[derive(Clone)]
struct StateTracking {
    current_viewport: Viewport,
    /// Resource pointer of the currently bound depth-stencil (0 = none).
    current_depth_stencil: usize,
    stats_per_used_depth_stencil: HashMap<usize, DepthStencilFrameStats>,
    best_copy_stats: DrawStats,
    first_draw_since_bind: bool,
}

impl Default for StateTracking {
    fn default() -> Self {
        Self {
            current_viewport: Viewport::default(),
            current_depth_stencil: 0,
            stats_per_used_depth_stencil: HashMap::new(),
            best_copy_stats: DrawStats::default(),
            first_draw_since_bind: true,
        }
    }
}

impl StateTracking {
    /// `state_tracking::merge`: a recorded command list executed on a context
    /// inherits its state; statistics accumulate.
    fn merge_from(&mut self, src: &StateTracking) {
        self.current_depth_stencil = src.current_depth_stencil;
        if src.best_copy_stats.better_than(&self.best_copy_stats) {
            self.best_copy_stats = src.best_copy_stats;
        }
        if src.stats_per_used_depth_stencil.is_empty() {
            return;
        }
        for (&tex, s) in &src.stats_per_used_depth_stencil {
            let e = self
                .stats_per_used_depth_stencil
                .entry(tex)
                .or_insert_with(DepthStencilFrameStats::default);
            e.total.merge(&s.total);
            e.current.merge(&s.current);
            e.clears.extend_from_slice(&s.clears);
            e.copied_during_frame |= s.copied_during_frame;
            e.reversed_clear_value |= s.reversed_clear_value;
        }
    }

    /// `state_tracking::reset_on_present`: per-frame statistics are committed
    /// into the resource list and the accumulator starts fresh.
    fn reset_on_present(&mut self) {
        self.stats_per_used_depth_stencil.clear();
        self.best_copy_stats = DrawStats::default();
    }
}

struct DeviceData {
    frame_index: u64,
    resources: HashMap<usize, DepthStencilResource>,
    /// Insertion order of resource keys, for bounded eviction.
    order: Vec<usize>,
    dsv_to_resource: HashMap<usize, usize>,
    contexts: HashMap<usize, StateTracking>,
    backups: Vec<Backup>,
    /// Currently selected depth-stencil resource (0 = none) and its SRV.
    selected: usize,
    selected_srv: SyncPtr,
    selected_sample: SyncPtr,
    selected_w: u32,
    selected_h: u32,
    selected_fmt: u32,
}

static DEVICE: OnceLock<Mutex<DeviceData>> = OnceLock::new();
const RESOURCE_CAP: usize = 64;
static NOSEL_LOGGED: AtomicU32 = AtomicU32::new(0);
static SRV_FAIL_LOGGED: AtomicU32 = AtomicU32::new(0);
// TODO(probe): temporary diagnostics for the depth-debug regression — whether clears
// reach the selected depth-stencil and whether the clear-time backup copy ever fires.
// Remove both counters and all [probe] log lines once the regression is fixed.
static PROBE_SEL_CLEARS: AtomicU64 = AtomicU64::new(0);
static PROBE_COPIES: AtomicU64 = AtomicU64::new(0);
// Diagnostics for why a present produces no selection: how often on_present runs,
// how many draws the hooks see and how many of those had a depth-stencil bound.
static PRESENTS: AtomicU64 = AtomicU64::new(0);
static DRAW_SEEN: AtomicU64 = AtomicU64::new(0);
static DRAW_WITH_DSV: AtomicU64 = AtomicU64::new(0);

fn device_data() -> &'static Mutex<DeviceData> {
    DEVICE.get_or_init(|| {
        Mutex::new(DeviceData {
            frame_index: 0,
            resources: HashMap::new(),
            order: Vec::new(),
            dsv_to_resource: HashMap::new(),
            contexts: HashMap::new(),
            backups: Vec::new(),
            selected: 0,
            selected_srv: SyncPtr(std::ptr::null_mut()),
            selected_sample: SyncPtr(std::ptr::null_mut()),
            selected_w: 0,
            selected_h: 0,
            selected_fmt: 0,
        })
    })
}

type CreateTex2DFn = unsafe extern "system" fn(
    *mut c_void, *const Tex2DDesc, *const c_void, *mut *mut c_void,
) -> i32;
type CopyResourceFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);

// ---------------------------------------------------------------------------
// Event entry points. Every one is gated on the switch by its caller in
// `thunks.rs`; the functions themselves stay cheap no-ops when the tracker has
// not been initialised (which only happens once the switch is on).
// ---------------------------------------------------------------------------

/// ReShade's `on_create_resource`, D3D11 branch: make a depth-stencil texture
/// shader-accessible by rewriting its format to typeless and adding the
/// shader-resource bind flag. Returns the rewritten descriptor, or `None` when
/// the texture is not a single-sample depth-stencil (ReShade rewrites MSAA
/// depth too when the device supports depth resolve; this port has no such
/// capability path, so MSAA depth stays untouched and unselectable).
#[must_use]
pub fn rewrite_texture_desc(desc: &Tex2DDesc) -> Option<Tex2DDesc> {
    if desc.bind_flags & BIND_DEPTH_STENCIL == 0 || desc.sample_count > 1 {
        return None;
    }
    let mut out = *desc;
    out.format = format_to_typeless(desc.format);
    out.bind_flags |= BIND_SHADER_RESOURCE;
    Some(out)
}

/// ReShade's `on_init_resource` (D3D11): record every depth-stencil resource
/// with its descriptor and an owned reference, so the selection can dereference
/// it safely later. `orig` is the descriptor as the game passed it; the
/// resource itself was created with the rewritten (typeless) descriptor.
///
/// # Safety
/// `tex` must be a valid, live `ID3D11Texture2D`.
pub unsafe fn note_texture(tex: *mut c_void, orig: &Tex2DDesc) {
    if tex.is_null() {
        return;
    }
    let held = qi(tex, &IID_ID3D11_RESOURCE);
    if held.is_null() {
        log::info!("reshade-depth: QI(ID3D11Resource) failed for {:p}", tex);
        return;
    }
    let key = tex as usize;
    let mut guard = device_data().lock().unwrap();
    let d = &mut *guard;
    if d.resources.contains_key(&key) {
        return;
    }
    if d.resources.len() >= RESOURCE_CAP {
        // Bounded registry: drop the oldest entries (the proxy holds no Release
        // hook in normal mode, so destruction is not observable; ReShade erases
        // on `on_destroy_resource` instead).
        let evict = d.resources.len() / 2;
        for k in d.order.drain(..evict) {
            if let Some(r) = d.resources.remove(&k) {
                release(r.held.0);
            }
        }
    }
    d.resources.insert(
        key,
        DepthStencilResource {
            desc: DepthDesc {
                orig_format: orig.format,
                typeless_format: format_to_typeless(orig.format),
                width: orig.width,
                height: orig.height,
                samples: orig.sample_count,
            },
            last_frame_stats: DepthStencilFrameStats::default(),
            last_used_in_frame: u64::MAX,
            first_used_in_frame: u64::MAX,
            held: SyncPtr(held),
        },
    );
    d.order.push(key);
    log::info!(
        "reshade-depth: track depth-stencil {:p} {}x{} origfmt={} typelessfmt={} samples={}",
        tex, orig.width, orig.height, orig.format, format_to_typeless(orig.format), orig.sample_count
    );
}

/// ReShade's view-to-resource mapping (the addon's `get_resource_from_view`):
/// every DSV the device creates is tied back to its source resource.
///
/// # Safety
/// `dsv` and `resource` must be valid, live objects.
pub unsafe fn note_dsv(dsv: *mut c_void, resource: *mut c_void) {
    if dsv.is_null() || resource.is_null() {
        return;
    }
    device_data()
        .lock()
        .unwrap()
        .dsv_to_resource
        .insert(dsv as usize, resource as usize);
}

/// ReShade's `on_bind_depth_stencil`: track the currently bound depth-stencil
/// per context. The backup-copy-on-unbind branch is D3D12/Vulkan-only in
/// ReShade and is not ported (D3D11 keeps the attachment addressable).
///
/// # Safety
/// `ctx` and `dsv` must be valid, live objects; `dsv` may be null (unbind).
pub unsafe fn on_bind(ctx: *mut c_void, dsv: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let mut guard = device_data().lock().unwrap();
    let d = &mut *guard;
    let res = if dsv.is_null() {
        0
    } else {
        d.dsv_to_resource.get(&(dsv as usize)).copied().unwrap_or(0)
    };
    let state = d.contexts.entry(ctx as usize).or_default();
    if res != state.current_depth_stencil {
        if res != 0 {
            state.first_draw_since_bind = true;
        }
        state.current_depth_stencil = res;
    }
    // FC3 adaptation: every OM state change that binds a depth-stencil is workload
    // for it, which is the only signal this game exposes (its geometry does not
    // reach a hooked context, so `on_draw` stays silent). ReShade's own accounting
    // is untouched; this only feeds the same counters from the bind event.
    if res != 0 {
        let stats = state
            .stats_per_used_depth_stencil
            .entry(res)
            .or_insert_with(DepthStencilFrameStats::default);
        stats.total.binds += 1;
        stats.current.binds += 1;
        if state.current_viewport != Viewport::default() {
            stats.current.last_viewport = state.current_viewport;
        }
    }
}

/// The bind moment is when the incoming depth-stencil still holds the previous
/// frame's written depth: the frame's clear follows the bind, so a copy queued
/// here captures written depth. (The unbind moment reads cleared in this game —
/// master's capture machinery documented the same phase shift.) Copy the live
/// depth into the selected resource's backup so the published SRV holds written
/// depth instead of the born-cleared backup — the clear-time copy never fires
/// for this game's scene depth.
///
/// # Safety
/// `ctx` and `dsv` must be valid, live objects; `dsv` may be null.
pub unsafe fn on_bind_capture(ctx: *mut c_void, dsv: *mut c_void) {
    if ctx.is_null() || dsv.is_null() {
        return;
    }
    let guard = device_data().lock().unwrap();
    let d = &guard;
    let Some(&tex) = d.dsv_to_resource.get(&(dsv as usize)) else {
        return;
    };
    if tex != d.selected {
        return;
    }
    let Some(info) = d.resources.get(&tex) else {
        return;
    };
    let Some(entry) = d.backups.iter().find(|b| b.depth == tex) else {
        return;
    };
    let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
    f_copy(ctx, entry.backup_tex.0, info.held.0);
    // TODO(probe): temporary — count capture copies alongside clear-time ones.
    // Remove once the fix is validated.
    PROBE_COPIES.fetch_add(1, Ordering::Relaxed);
}

/// ReShade's `on_draw` / `on_draw_indexed` / `on_draw_indirect`: accumulate the
/// draw workload for the currently bound depth-stencil. `vertices` is what the
/// API layer reports (vertex count for non-indexed draws, index count for
/// indexed ones), matching ReShade's D3D11 command-list events.
///
/// # Safety
/// `ctx` must be a valid, live device context.
pub unsafe fn on_draw(ctx: *mut c_void, vertices: u64, instances: u64, indirect: bool) {
    if ctx.is_null() {
        return;
    }
    let mut guard = device_data().lock().unwrap();
    let d = &mut *guard;
    let Some(state) = d.contexts.get_mut(&(ctx as usize)) else {
        return;
    };
    let tex = state.current_depth_stencil;
    DRAW_SEEN.fetch_add(1, Ordering::Relaxed);
    if tex == 0 {
        return; // A draw call with no depth-stencil bound.
    }
    DRAW_WITH_DSV.fetch_add(1, Ordering::Relaxed);
    // ReShade treats a 6-vertex single-instance draw as a fullscreen rectangle
    // that may clear the depth-stencil; the copy trigger is skipped (this port
    // copies on clears only), but the stats accounting matches.
    let fullscreen_draw = !indirect && vertices == 6 && instances == 1;
    state.first_draw_since_bind = false;
    let stats = state
        .stats_per_used_depth_stencil
        .entry(tex)
        .or_insert_with(DepthStencilFrameStats::default);
    if indirect {
        stats.total.drawcalls += 1;
        stats.total.drawcalls_indirect += 1;
        stats.current.drawcalls += 1;
        stats.current.drawcalls_indirect += 1;
        stats.current.last_viewport = state.current_viewport;
    } else {
        stats.total.vertices += vertices * instances;
        stats.total.drawcalls += 1;
        stats.current.vertices += vertices * instances;
        stats.current.drawcalls += 1;
        // Skip the viewport update for fullscreen draws (ReShade: keeps a
        // small-viewport clear from filtering out the real one).
        if !fullscreen_draw {
            stats.current.last_viewport = state.current_viewport;
        }
    }
}

/// ReShade's `on_bind_viewport`: the main viewport only.
///
/// # Safety
/// `ctx` must be a valid, live device context.
pub unsafe fn on_viewport(ctx: *mut c_void, width: u32, height: u32) {
    if ctx.is_null() {
        return;
    }
    device_data()
        .lock()
        .unwrap()
        .contexts
        .entry(ctx as usize)
        .or_default()
        .current_viewport = Viewport { width, height };
}

/// ReShade's `on_clear_depth_stencil` plus the `on_clear_depth_impl` backup
/// copy (`DepthCopyBeforeClears`, enabled for this FC3 port): queue a copy of
/// the depth-stencil into its backup texture before the clear executes. The
/// copy is queued on the context before the native clear call, so GPU order is
/// copy-then-clear and the backup holds the written depth.
///
/// # Safety
/// `ctx` and `dsv` must be valid, live objects; `dsv` may be null.
pub unsafe fn on_clear(ctx: *mut c_void, dsv: *mut c_void, clear_flags: u32, depth: f32) {
    if ctx.is_null() {
        return;
    }
    // Stencil-only clears do not affect the depth buffer (ReShade: depth != nullptr).
    if clear_flags & CLEAR_DEPTH == 0 {
        return;
    }
    let mut guard = device_data().lock().unwrap();
    let d = &mut *guard;
    let Some(state) = d.contexts.get_mut(&(ctx as usize)) else {
        return;
    };
    let Some(&tex) = d.dsv_to_resource.get(&(dsv as usize)) else {
        return;
    };
    let stats = state
        .stats_per_used_depth_stencil
        .entry(tex)
        .or_insert_with(DepthStencilFrameStats::default);
    // TODO(probe): temporary — shows whether clears reach the selected
    // depth-stencil and what workload the gate below sees. Remove once fixed.
    if tex == d.selected {
        let n = PROBE_SEL_CLEARS.fetch_add(1, Ordering::Relaxed);
        if n < 5 || n.is_multiple_of(600) {
            log::info!(
                "reshade-depth: [probe] clear on selected {:x} drawcalls={} backups={}",
                tex,
                stats.current.drawcalls,
                d.backups.len()
            );
        }
    }
    // Ignore clears when there was no meaningful workload (start of a frame).
    if stats.current.drawcalls == 0 {
        return;
    }
    let current_stats = stats.current;
    stats.current = DrawStats::default();

    let backup_idx = d.backups.iter().position(|b| b.depth == tex);
    let do_copy = backup_idx.is_some();
    if do_copy {
        let info = &d.resources[&tex];
        let backup = d.backups[backup_idx.unwrap()].backup_tex.0;
        let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
        f_copy(ctx, backup, info.held.0);
        // TODO(probe): temporary — count clear-time backup copies. Remove once fixed.
        PROBE_COPIES.fetch_add(1, Ordering::Relaxed);
        stats.copied_during_frame = true;
        if current_stats.better_than(&state.best_copy_stats) {
            state.best_copy_stats = current_stats;
        }
    }
    stats.clears.push(ClearStats {
        stats: current_stats,
        op: ClearOp::ClearDepthStencilView,
        copied_during_frame: do_copy,
    });
    // Reversed-depth detection (ReShade: a clear value other than 1.0).
    if depth != 1.0 {
        stats.reversed_clear_value = true;
    }
}

/// ReShade's `on_execute_secondary` / `on_execute_primary` merge, for the
/// immediate-context case: a command list executed on a context inherits its
/// recorded state.
///
/// # Safety
/// `dst` and `src` must be valid, live objects.
pub unsafe fn on_execute_command_list(dst: *mut c_void, src: *mut c_void) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let mut guard = device_data().lock().unwrap();
    let d = &mut *guard;
    let src_state = match d.contexts.get(&(src as usize)) {
        Some(s) => (*s).clone(),
        None => return,
    };
    d.contexts
        .entry(dst as usize)
        .or_default()
        .merge_from(&src_state);
}

// ---------------------------------------------------------------------------
// Frame commit + selection + publish (ReShade's `on_present` commit, the
// `on_begin_render_effects` selection loop, and the D3D11 SRV creation).
// ---------------------------------------------------------------------------

/// Commit this frame's statistics, run the selection heuristic, and publish the
/// selected depth-stencil's SRV as the proxy's depth source. Called from
/// `taa::on_present` with the back buffer dimensions for the aspect-ratio
/// filter.
///
/// # Safety
/// `dev`, `ctx` and the swapchain-derived `bw`/`bh` must be valid as used by the
/// caller's resolve path.
pub unsafe fn run(dev: *mut c_void, ctx: *mut c_void, bw: u32, bh: u32) {
    if dev.is_null() {
        return;
    }

    // Phase 1 (locked): commit the frame's statistics and run the selection.
    let plan = {
        let mut guard = device_data().lock().unwrap();
        let d = &mut *guard;

        let presents = PRESENTS.fetch_add(1, Ordering::Relaxed) + 1;
        if presents.is_multiple_of(600) {
            let ctxs = d.contexts.len();
            let tracked = d.resources.len();
            let frame = d.frame_index;
            let with_dsv = d
                .contexts
                .values()
                .filter(|s| !s.stats_per_used_depth_stencil.is_empty())
                .count();
            let draws_seen = DRAW_SEEN.load(Ordering::Relaxed);
            let draws_with_dsv = DRAW_WITH_DSV.load(Ordering::Relaxed);
            log::info!(
                "reshade-depth: diag presents={presents} frame={frame} ctxs={ctxs} tracked={tracked} ctxs_with_stats={with_dsv} draws_seen={draws_seen} draws_with_dsv={draws_with_dsv}"
            );
        }

        // ReShade's `on_present` guards: nothing used -> not a frame; a single
        // depth-stencil with <= 8 draw calls is an emulator-style idle present.
        let used: Vec<&StateTracking> = d
            .contexts
            .values()
            .filter(|s| !s.stats_per_used_depth_stencil.is_empty())
            .collect();
        if used.is_empty() {
            if NOSEL_LOGGED.load(Ordering::Relaxed) < 5 {
                let k = NOSEL_LOGGED.fetch_add(1, Ordering::Relaxed);
                log::info!("reshade-depth: present {k}: no context has per-depth stats (no draw recorded a bound DSV)");
            }
            return;
        }
        if used.len() == 1 {
            let s = used[0];
            if s.stats_per_used_depth_stencil.len() == 1
                && s.stats_per_used_depth_stencil
                    .values()
                    .next()
                    .is_some_and(|st| st.total.workload() <= 8)
            {
                if NOSEL_LOGGED.load(Ordering::Relaxed) < 5 {
                    let k = NOSEL_LOGGED.fetch_add(1, Ordering::Relaxed);
                    log::info!("reshade-depth: present {k}: idle guard (1 ctx, 1 depth, <=8 draws)");
                }
                return;
            }
        }

        d.frame_index += 1;
        // Merge every context's statistics into the frame aggregate, then commit
        // into the resource list (ReShade: queue merge -> `depth_stencil_resources`).
        let mut agg: HashMap<usize, DepthStencilFrameStats> = HashMap::new();
        for s in d.contexts.values_mut() {
            for (&tex, st) in &s.stats_per_used_depth_stencil {
                let e = agg.entry(tex).or_insert_with(DepthStencilFrameStats::default);
                e.total.merge(&st.total);
                e.current.merge(&st.current);
                e.clears.extend_from_slice(&st.clears);
                e.copied_during_frame |= st.copied_during_frame;
                e.reversed_clear_value |= st.reversed_clear_value;
            }
            s.reset_on_present();
        }
        for (&tex, st) in &agg {
            if let Some(info) = d.resources.get_mut(&tex) {
                info.last_frame_stats = st.clone();
                info.last_used_in_frame = d.frame_index;
                if info.first_used_in_frame == u64::MAX {
                    info.first_used_in_frame = d.frame_index;
                }
            }
        }

        // Selection (ReShade's `on_begin_render_effects` loop).
        let mut best: Option<usize> = None;
        for (&tex, info) in &d.resources {
            let st = &info.last_frame_stats;
            if st.total.workload() == 0 || (st.total.vertices <= 3 && st.total.drawcalls_indirect == 0 && st.total.binds == 0) {
                continue; // Skip unused.
            }
            if info.last_used_in_frame < d.frame_index || d.frame_index <= info.first_used_in_frame + 1 {
                continue; // Not used this frame, or only just appeared.
            }
            if info.desc.samples > 1 {
                continue; // No depth-resolve capability in this port.
            }
            // Format filter: ReShade's default (0 = all formats).
            if !check_aspect_ratio(
                info.desc.width as f32,
                info.desc.height as f32,
                bw as f32,
                bh as f32,
            ) {
                continue; // Not a good fit for the frame resolution.
            }
            match best {
                None => best = Some(tex),
                Some(b) => {
                    if st.total.better_than(&d.resources[&b].last_frame_stats.total) {
                        best = Some(tex);
                    }
                }
            }
        }

        let Some(tex) = best else {
            let k = NOSEL_LOGGED.fetch_add(1, Ordering::Relaxed);
            if k < 5 {
                log::info!(
                    "reshade-depth: frame={} no depth-stencil selected (tracked={}, back={}x{})",
                    d.frame_index, d.resources.len(), bw, bh
                );
            }
            return;
        };

        let info = &d.resources[&tex];
        let stats = &info.last_frame_stats;
        let changed = d.selected != tex;
        let need_backup = !d.backups.iter().any(|b| b.depth == tex);
        let srv_pubbed = !changed && !d.selected_srv.0.is_null();
        // What the selection needs outside the lock: the live texture (owned
        // reference kept valid by the registry), its descriptor, and the
        // existing backup texture when there is one.
        let plan = SelectionPlan {
            tex,
            live: info.held.0,
            backup: d.backups.iter().find(|b| b.depth == tex).map(|b| b.backup_tex.0),
            width: info.desc.width,
            height: info.desc.height,
            typeless_format: info.desc.typeless_format,
            orig_format: info.desc.orig_format,
            draws: stats.total.drawcalls,
            drawcalls_indirect: stats.total.drawcalls_indirect,
            vertices: stats.total.vertices,
            binds: stats.total.binds,
            copied_during_frame: stats.copied_during_frame,
            reversed: stats.reversed_clear_value,
            frame: d.frame_index,
            changed,
            need_backup,
            srv_pubbed,
        };
        d.selected = tex;
        plan
    };

    let SelectionPlan {
        tex, live, mut backup, width, height, typeless_format, orig_format,
        draws, drawcalls_indirect, vertices, binds, copied_during_frame, reversed,
        frame, changed, need_backup, srv_pubbed,
    } = plan;

    if changed {
        log::info!(
            "reshade-depth: frame={frame} SELECTED depth {tex:x} {width}x{height} origfmt={orig_format} typelessfmt={typeless_format} draws={draws} (indirect {drawcalls_indirect}) verts={vertices} binds={binds} cleared={copied_during_frame} reversed={reversed}",
        );
    } else if frame.is_multiple_of(120) {
        log::info!(
            "reshade-depth: frame={frame} selected {tex:x} {width}x{height} origfmt={orig_format} draws={draws} verts={vertices}",
        );
        // TODO(probe): temporary — backup presence and copy activity for the
        // published source. Remove once fixed.
        log::info!(
            "reshade-depth: [probe] backup={:p} copies_total={} copied_during_frame={}",
            backup.as_ref().map_or(std::ptr::null_mut(), |&b| b),
            PROBE_COPIES.load(Ordering::Relaxed),
            copied_during_frame
        );
    }

    // Phase 2 (unlocked): device calls. The tracker lock must not be held here —
    // the native CreateTexture2D/CreateShaderResourceView re-enter the hooked
    // thunks, which take the same lock.
    if need_backup {
        let info_desc = BackupDesc { width, height, format: typeless_format };
        match create_backup(dev, &info_desc) {
            Some(b) => {
                let held = qi(b, &IID_ID3D11_RESOURCE);
                device_data().lock().unwrap().backups.push(Backup {
                    depth: tex,
                    backup_tex: SyncPtr(if held.is_null() { b } else { held }),
                });
                backup = Some(b);
            }
            None => log::info!("reshade-depth: failed to create backup depth texture"),
        }
    }

    // Sample source: the backup texture when one exists (it holds the
    // pre-clear copy), otherwise the live depth-stencil.
    let sample = backup.unwrap_or(live);
    let srv_format = format_to_default_typed(typeless_format);

    // Fallback copy when this frame had no clear-time copy yet (ReShade's
    // `copied_during_frame` check in `on_begin_render_effects`): copy the live
    // depth-stencil into the backup. At present time the live depth is already
    // cleared in FC3, so this mostly matters for the bootstrap frame before any
    // backup existed.
    if let Some(b) = backup {
        if !copied_during_frame && !ctx.is_null() && b != live {
            let f_copy: CopyResourceFn = std::mem::transmute(*vt(ctx).add(CTX_COPY_RESOURCE));
            f_copy(ctx, b, live);
        }
    }

    if srv_pubbed {
        return; // SRV already published for this selection.
    }

    // Create the SRV on the sample source (ReShade's D3D11 path: direct SRV on
    // the depth-stencil, no API-layer indirection).
    let held_sample = qi(sample, &IID_ID3D11_RESOURCE);
    if held_sample.is_null() {
        log::info!("reshade-depth: QI(sample {sample:p}) failed; no depth published");
        return;
    }
    let f_srv: CreateSrvFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_SRV));
    let desc = SrvDesc {
        format: srv_format,
        view_dimension: SRV_DIM_TEXTURE2D,
        most_detailed_mip: 0,
        mip_levels: u32::MAX,
        resource_min_lod_clamp: 0,
        tail: [0; 4],
    };
    let mut srv = std::ptr::null_mut();
    let hr = f_srv(dev, sample, &raw const desc, &raw mut srv);
    if hr != 0 || srv.is_null() {
        let k = SRV_FAIL_LOGGED.fetch_add(1, Ordering::Relaxed);
        if k < 5 {
            log::info!(
                "reshade-depth: CreateShaderResourceView fmt={srv_format} hr={hr:#x} on {sample:p}"
            );
        }
        release(held_sample);
        return;
    }

    // Publish into the proxy's depth statics so the resolve consumes it, then
    // retire the previous SRV/sample references (locked, after the device calls).
    crate::taa::publish_depth_source(sample, srv, width, height, typeless_format);
    let mut guard = device_data().lock().unwrap();
    let d = &mut *guard;
    release(d.selected_srv.0);
    release(d.selected_sample.0);
    d.selected_srv = SyncPtr(srv);
    d.selected_sample = SyncPtr(held_sample);
    d.selected_w = width;
    d.selected_h = height;
    d.selected_fmt = typeless_format;
}

struct SelectionPlan {
    tex: usize,
    live: *mut c_void,
    backup: Option<*mut c_void>,
    width: u32,
    height: u32,
    typeless_format: u32,
    #[allow(dead_code)]
    orig_format: u32,
    draws: u64,
    drawcalls_indirect: u64,
    vertices: u64,
    binds: u64,
    copied_during_frame: bool,
    reversed: bool,
    frame: u64,
    changed: bool,
    need_backup: bool,
    srv_pubbed: bool,
}

struct BackupDesc {
    width: u32,
    height: u32,
    format: u32,
}

/// `track_depth_stencil_for_backup`, D3D11 branch: a single-sample, typeless,
/// shader-resource texture matching the depth-stencil's dimensions, used as the
/// copy target for pre-clear backups.
///
/// # Safety
/// `dev` must be a valid, live `ID3D11Device`.
unsafe fn create_backup(dev: *mut c_void, d: &BackupDesc) -> Option<*mut c_void> {
    let desc = Tex2DDesc {
        width: d.width,
        height: d.height,
        mip_levels: 1,
        array_size: 1,
        format: d.format,
        sample_count: 1,
        sample_quality: 0,
        usage: 0, // D3D11_USAGE_DEFAULT: copyable, no CPU access needed.
        bind_flags: BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let f: CreateTex2DFn = std::mem::transmute(*vt(dev).add(DEV_CREATE_TEXTURE2D));
    let mut tex = std::ptr::null_mut();
    let hr = f(dev, &raw const desc, std::ptr::null(), &raw mut tex);
    if hr != 0 || tex.is_null() {
        None
    } else {
        Some(tex)
    }
}
