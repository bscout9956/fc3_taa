//! ReShade-style D3D11 depth detection, ported to Rust and modified for the FC3 TAA proxy.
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
// The port originally kept ReShade's method intact: depth-stencil resources
// tracked with their creation descriptors, DSV bindings tracked per context,
// draw workloads accumulated per resource, and a frame-end selection loop.
// Stage 7 of the depth rewrite (REDESIGN_SPEC §2.2 `run` REPLACED row, §7
// stage-7 row) deleted the selection authority and its publication: depth
// selection belongs to `depthsys`' `DepthSelector` alone. What remains here
// is the observation layer the spec keeps (adjustment D): per-resource
// descriptors, per-context bind/draw/viewport/clear statistics recorded for
// diagnostics, and the typeless-rewrite helpers (`rewrite_texture_desc`,
// `dsv_view_format`, `resource_typeless_format`) that the creation and DSV
// hooks still consume.
//
// FC3 adaptations, documented where they diverge:
//   - The proxy renders through immediate contexts only, so there is one state
//     tracking per context pointer instead of per command queue, and
//     `ExecuteCommandList` merges the recorded list's state into the context.
//   - `DepthCopyBeforeClears` (ReShade's backup-copy feature, a config option
//     there) is NOT ported: stage 4 of the depth rewrite (REDESIGN_SPEC §2.2
//     `on_clear` row) deletes the per-clear backup copy — clears are recorded
//     as observations only, and the proxy's own CaptureManager holds the one
//     proven acquisition mechanism (K1, OM-unbind async copy). The tracker
//     samples the live depth-stencil for its migration-period diagnostics.
//   - Multisampled depth-stencils are recorded but never selected: this port
//     has no depth-resolve capability path (ReShade gates on
//     `device_caps::resolve_depth_stencil`).
//   - The backup-reuse and delayed-destruction logic of
//     `track_depth_stencil_for_backup` is not ported at all (stage 4 removed
//     the backup copy; see above); the proxy holds owned references and evicts
//     bounded registries instead.
//   - The aspect-ratio heuristic is ReShade's default (`similar_aspect_ratio`);
//     the resolution-multiples and exact-match variants and the clear-index
//     override config are not ported.
//   - FC3's geometry never traverses a hooked context (the measurement `taa.rs`
//     records in its snapshot note), so ReShade's draw-call and vertex counters
//     stay at zero in this game; the OM-bind counts recorded here are
//     observation data only (stage 7: they were never a selection input the
//     new system consumes — REVIEW.md F7/A7).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::taa::{qi, release, IID_ID3D11_RESOURCE, SyncPtr, Tex2DDesc};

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
/// (typeless) depth resource. Stage 7 deleted the tracker's SRV creation (its
/// selection authority); the mapping stays as a pure spec-KEEP helper (§2.2
/// format-helpers row) for the registry's descriptor handling.
#[allow(dead_code)]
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
/// dimensions are near-exact multiples in the 0.5..1.85 range. Stage 7 deleted
/// the tracker selection loop that called it (§2.2 `run` REPLACED row); the
/// pure helper stays per the spec's format-helpers KEEP row.
#[allow(dead_code)]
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
    /// count is recorded as observation only (stage 7 deleted the `better_than`
    /// heuristic — REVIEW.md A7: a degraded input is never a selection signal).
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
}

#[derive(Clone, Copy)]
enum ClearOp {
    ClearDepthStencilView,
}

/// A recorded clear observation (stage 7: clears are recorded for the phase
/// model's diagnostics; nothing consumes the record as a selection input).
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ClearStats {
    stats: DrawStats,
    op: ClearOp,
    copied_during_frame: bool,
}

#[derive(Default, Clone)]
#[allow(dead_code)]  // observation record (stage 7): fields accumulated, not consumed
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

#[allow(dead_code)]  // observation record (stage 7): descriptor kept for diagnostics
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
    /// Owned ID3D11Resource reference so the pointer stays valid after eviction.
    held: SyncPtr,
}

#[derive(Clone)]
struct StateTracking {
    current_viewport: Viewport,
    /// Resource pointer of the currently bound depth-stencil (0 = none).
    current_depth_stencil: usize,
    stats_per_used_depth_stencil: HashMap<usize, DepthStencilFrameStats>,
}

impl Default for StateTracking {
    fn default() -> Self {
        Self {
            current_viewport: Viewport::default(),
            current_depth_stencil: 0,
            stats_per_used_depth_stencil: HashMap::new(),
        }
    }
}

impl StateTracking {
    /// `state_tracking::merge`: a recorded command list executed on a context
    /// inherits its state; statistics accumulate.
    fn merge_from(&mut self, src: &StateTracking) {
        self.current_depth_stencil = src.current_depth_stencil;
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
}

struct DeviceData {
    resources: HashMap<usize, DepthStencilResource>,
    /// Insertion order of resource keys, for bounded eviction.
    order: Vec<usize>,
    dsv_to_resource: HashMap<usize, usize>,
    contexts: HashMap<usize, StateTracking>,
}

static DEVICE: OnceLock<Mutex<DeviceData>> = OnceLock::new();
const RESOURCE_CAP: usize = 64;

fn device_data() -> &'static Mutex<DeviceData> {
    DEVICE.get_or_init(|| {
        Mutex::new(DeviceData {
            resources: HashMap::new(),
            order: Vec::new(),
            dsv_to_resource: HashMap::new(),
            contexts: HashMap::new(),
        })
    })
}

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
    state.current_depth_stencil = res;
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
    if tex == 0 {
        return; // A draw call with no depth-stencil bound.
    }
    // ReShade treats a 6-vertex single-instance draw as a fullscreen rectangle
    // that may clear the depth-stencil; the copy trigger is skipped (this port
    // copies on clears only), but the stats accounting matches.
    let fullscreen_draw = !indirect && vertices == 6 && instances == 1;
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

/// ReShade's `on_clear_depth_stencil`, demoted to observation (stage 4,
/// REDESIGN_SPEC §2.2 `on_clear` row): the per-clear backup copy is deleted —
/// clears are recorded as clear observations only. The proxy's capture
/// mechanism (K1, OM-unbind) is the sole acquisition path.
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
    // Ignore clears when there was no meaningful workload (start of a frame).
    if stats.current.drawcalls == 0 {
        return;
    }
    let current_stats = stats.current;
    stats.current = DrawStats::default();

    stats.clears.push(ClearStats {
        stats: current_stats,
        op: ClearOp::ClearDepthStencilView,
        copied_during_frame: false,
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
