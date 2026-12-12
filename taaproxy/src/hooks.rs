//! Vtable hook installation and the hook-state statics.
//!
//! `hook_slot` is the only writer of a vtable slot. Every `ORIG_*` static lives
//! here and is read by `thunks` to forward to the native function. Installation is
//! idempotent: the guards (`FACTORY_HOOKED`, `CTX_HOOKED`, ...) and `hook_slot`'s
//! already-hooked check make double-hooking impossible, and a failed patch never
//! leaves a guard set.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::Mutex;

use crate::thunks::{
    thunk_clear_dsv, thunk_create_deferred, thunk_create_dsv, thunk_create_srv,
    thunk_create_swapchain, thunk_create_texture2d, thunk_draw, thunk_draw_auto, thunk_draw_i_ind,
    thunk_draw_ii_ind, thunk_draw_indexed, thunk_draw_indexed_instanced, thunk_draw_instanced,
    thunk_execute_command_list, thunk_get_imm_ctx, thunk_map, thunk_om_set_dss, thunk_omset_rt,
    thunk_omset_rt_cap, thunk_omset_rt_uav, thunk_present, thunk_pscb, thunk_psr,
    thunk_qi_probe_ctx, thunk_qi_probe_dev, thunk_release_dsv, thunk_release_tex,
    thunk_set_viewports, thunk_unmap, thunk_update_subresource, thunk_vscb,
};
use crate::{cfg, taa, CTX, DEVICE};

const PAGE_EXECUTE_READWRITE: u32 = 0x40;

#[link(name = "kernel32")]
extern "system" {
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
}

// ---------------------------------------------------------------------------
// Stage 2a: in-place vtable hooks (discovery logging only, no jitter yet).
// ---------------------------------------------------------------------------

pub(crate) static SWAPCHAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) static ORIG_MAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_UNMAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_OMSET_RT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
// Chain slot for the capture-observer thunk (thunk_omset_rt_cap), the second
// OMSetRenderTargets callback restored after the merge deduped it away. Like
// ORIG_OMSET_RT it is a single global with last-wins semantics across vtables;
// in practice one context issues all OM events (s60/s67 [mdctx]), so the same
// property has held for the primary slot without incident.
pub(crate) static ORIG_OMSET_RT_CAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_OMSET_RTUAV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_SET_VIEWPORTS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_UPDATE_SUBRES: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_PSCB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_VSCB: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_PRESENT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_CREATE_SC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static FACTORY_HOOKED: AtomicU32 = AtomicU32::new(0);
// vtable of a swapchain whose Present slot is already hooked — swapchains of one
// class share a vtable, so re-hooking it would overwrite ORIG_PRESENT with the
// thunk itself (infinite recursion). The SC_VTABLE guard + the hook_slot re-hook
// guard below together make double-hooking impossible.
pub(crate) static SC_VTABLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static CTX_HOOKED: AtomicU32 = AtomicU32::new(0);
static DEV_HOOKED: AtomicU32 = AtomicU32::new(0);
pub(crate) static SC_HOOKED: AtomicU32 = AtomicU32::new(0);
pub(crate) static ORIG_CREATE_TEX2D: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
// [dsv2] discovery hooks for the native depth-read investigation: the game never
// calls OMSetRenderTargets on the hooked immediate context, so we log every DSV
// the device creates and observation-hook every context it hands out.
pub(crate) static ORIG_CREATE_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_CREATE_DEFERRED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_GET_IMM_CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OBS_SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Patch one vtable slot to `new_fn`, keeping the previous pointer in `orig`.
///
/// Returns true only when the slot is confirmed to hold `new_fn` afterwards, so a
/// failed `VirtualProtect` or a write that did not stick can never leave a caller's
/// "already hooked" guard set — which would permanently block a retry. The page
/// protection is restored on every exit path.
pub(crate) unsafe fn hook_slot(
    name: &str,
    obj: *mut c_void,
    slot: usize,
    new_fn: *mut c_void,
    orig: &AtomicPtr<c_void>,
) -> bool {
    if cfg::nohooks() || cfg::hook_skipped(name) {
        log::info!("hook {name}: skipped (NOHOOKS={} SKIP={:?})", cfg::nohooks(), cfg::hook_skipped(name));
        return false;
    }
    if obj.is_null() {
        log::info!("hook {name}: null object");
        return false;
    }
    let vtable = *obj.cast::<*mut c_void>();
    if vtable.is_null() {
        log::info!("hook {name}: null vtable");
        return false;
    }
    let slot_addr = vtable.cast::<*mut c_void>().add(slot);
    let mut old_prot: u32 = 0;
    if VirtualProtect(slot_addr.cast::<c_void>(), 4, PAGE_EXECUTE_READWRITE, &raw mut old_prot) == 0 {
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
        log::info!("hook {name}: VirtualProtect failed err={err}");
        return false;
    }
    let mut p2: u32 = 0;
    let old = *slot_addr;
    if old == new_fn {
        // Already hooked (shared vtable, second object): do NOT overwrite orig,
        // which would replace the real function with our thunk and recurse.
        let restored = VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
        log::info!(
            "hook {name} slot={slot}: already hooked on vtable={vtable:p}, skipping (prot_restored={})",
            restored != 0
        );
        // The slot does hold our thunk, so callers may still set their guard.
        return true;
    }
    *slot_addr = new_fn;
    if *slot_addr != new_fn {
        *slot_addr = old;
        VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
        log::info!("hook {name} slot={slot}: write did not stick, rolled back");
        return false;
    }
    let restored = VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
    if restored == 0 {
        log::info!("hook {name} slot={slot}: could not restore page protection");
    }
    orig.store(old, Ordering::Relaxed);
    log::info!(
        "hook {name} slot={slot} obj={obj:p} vtable={vtable:p} old={old:p}"
    );
    true
}


// Hook the factory's CreateSwapChain slot once per process. The factory vtable is
// shared by all factory instances of that class, so one hook covers them all.
pub(crate) unsafe fn hook_factory(factory: *mut c_void) {
    if factory.is_null() || FACTORY_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    if hook_slot(
        "CreateSwapChain",
        factory,
        10,
        thunk_create_swapchain as *mut c_void,
        &ORIG_CREATE_SC,
    ) {
        FACTORY_HOOKED.store(1, Ordering::Relaxed);
    }
}

pub(crate) static ORIG_CLEAR_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CLEAR_HOOKED: AtomicU32 = AtomicU32::new(0);

/// Install the `ClearDepthStencilView` hook on `ctx`.
///
/// The resolve runs wherever Present was hooked, and that is where `BACK_W` gets
/// set; a capture taken without the back-buffer size cannot be validated against
/// it, and its capture texture would be invisible to the resolve regardless.
///
/// Kept out of `install_context_hooks` on purpose: that function is all-or-nothing and
/// leaves its guard unset when any slot fails, which would make the next device
/// creation retry and double-hook the slots that already succeeded.
pub(crate) unsafe fn ensure_clear_hook(ctx: *mut c_void) {
    if ctx.is_null() || CLEAR_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    if hook_slot(
        "ClearDepthStencilView",
        ctx,
        53,
        thunk_clear_dsv as *mut c_void,
        &ORIG_CLEAR_DSV,
    ) {
        CLEAR_HOOKED.store(1, Ordering::Relaxed);
    }
}

/// [dsv2] Observation hooks on a context: `OMSetRT` (33), `OMSetRTUAV` (34),
/// `ClearDepthStencilView` (53). The immediate context returned by
/// `D3D11CreateDevice` never sees `OMSetRenderTargets` in the native run, so every
/// context the game obtains — from any device, immediate or deferred — gets the
/// same observation set. Deduped per context; `hook_slot`'s already-hooked guard
/// keeps shared vtables from being patched twice.
pub(crate) unsafe fn ensure_obs_hooks(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let key = ctx as usize;
    {
        let mut seen = OBS_SEEN.lock().unwrap();
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
    }
    log::info!(
        "obs: hooking context {:p} vtable={:p}",
        ctx,
        *ctx.cast::<*mut c_void>()
    );
    // Chain the capture observer first so the slot order ends up rt -> cap -> native.
    chain_capture_observer(ctx);
    hook_slot("obs OMSetRenderTargets", ctx, 33, thunk_omset_rt as *mut c_void, &ORIG_OMSET_RT);
    hook_slot("obs OMSetRTUAV", ctx, 34, thunk_omset_rt_uav as *mut c_void, &ORIG_OMSET_RTUAV);
    hook_slot("obs ClearDepthStencilView", ctx, 53, thunk_clear_dsv as *mut c_void, &ORIG_CLEAR_DSV);
    // Geometry workload hooks belong here, not in install_context_hooks: FC3
    // creates several devices and the world renders on a later immediate context
    // that only ever gets the observation hooks, so draw-call instrumentation on
    // the first context saw zero calls while OMSetRenderTargets kept firing.
    hook_slot("obs DrawIndexed", ctx, 12, thunk_draw_indexed as *mut c_void, &ORIG_DRAW_INDEXED);
    hook_slot("obs Draw", ctx, 13, thunk_draw as *mut c_void, &ORIG_DRAW);
    hook_slot("obs DrawIndexedInstanced", ctx, 20, thunk_draw_indexed_instanced as *mut c_void, &ORIG_DRAW_INDEXED_INSTANCED);
    hook_slot("obs DrawInstanced", ctx, 21, thunk_draw_instanced as *mut c_void, &ORIG_DRAW_INSTANCED);
    hook_slot("obs OMSetDepthStencilState", ctx, 36, thunk_om_set_dss as *mut c_void, &ORIG_OM_SET_DSS);
    // Slot 8 per the SDK vtable (slot 5 is SetPrivateData — hooking it there
    // misreads GUID args as slot counts; fixed 2026-12-11 after slot audit).
    hook_slot("obs PSSetShaderResources", ctx, 8, thunk_psr as *mut c_void, &ORIG_PSR);
    hook_slot("obs DrawAuto", ctx, 38, thunk_draw_auto as *mut c_void, &ORIG_DRAW_AUTO);
    hook_slot("obs DrawIndexedInstancedIndirect", ctx, 39, thunk_draw_ii_ind as *mut c_void, &ORIG_DRAW_II_IND);
    hook_slot("obs DrawInstancedIndirect", ctx, 40, thunk_draw_i_ind as *mut c_void, &ORIG_DRAW_I_IND);
    hook_slot("obs ExecuteCommandList", ctx, 58, thunk_execute_command_list as *mut c_void, &ORIG_EXECUTE_COMMAND_LIST);
    // QI probe: catch extended-interface wrappers the engine may draw through.
    if cfg::qiprobe() {
        hook_slot("obs QI", ctx, 0, thunk_qi_probe_ctx as *mut c_void, &ORIG_QI_CTX);
    }
}

/// Chain the capture-observer thunk onto `OMSetRenderTargets` (slot 33) of `ctx`'s
/// vtable, preserving whatever the slot held into `ORIG_OMSET_RT_CAP`.
///
/// This restores the two-image architecture's chained observation pair inside the
/// merged image: the primary `thunk_omset_rt` is installed as the OUTER callback and
/// this one sits between it and native, so every OM call runs the outer callback's
/// snapshot/probe GPU work first and the inner capture probe is queued after it —
/// the GPU-timeline phase shift the two-image build had by accident (two DLL images
/// chaining the same slot). Must run BEFORE `hook_slot(..., 33, thunk_omset_rt, ...)`
/// on each vtable so the chain order ends up slot -> rt -> cap -> native.
/// Deduped per vtable (mirrors `hook_slot`'s already-hooked guard); the global orig
/// is last-wins across vtables, mirroring `ORIG_OMSET_RT`'s existing semantics.
pub(crate) unsafe fn chain_capture_observer(ctx: *mut c_void) {
    if ctx.is_null() || cfg::nohooks() {
        return;
    }
    let vtable = *ctx.cast::<*mut c_void>();
    if vtable.is_null() {
        log::info!("chain omset_rt_cap: null vtable");
        return;
    }
    {
        let mut seen = CHAIN_SEEN.lock().unwrap();
        if seen.contains(&(vtable as usize)) {
            return;
        }
        seen.push(vtable as usize);
    }
    let slot_addr = vtable.cast::<*mut c_void>().add(33);
    let new_fn = thunk_omset_rt_cap as *mut c_void;
    let mut old_prot: u32 = 0;
    if VirtualProtect(slot_addr.cast::<c_void>(), 4, PAGE_EXECUTE_READWRITE, &raw mut old_prot) == 0 {
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
        log::info!("chain omset_rt_cap: VirtualProtect failed err={err}");
        CHAIN_SEEN.lock().unwrap().pop();
        return;
    }
    let mut p2: u32 = 0;
    let old = *slot_addr;
    if old == new_fn {
        VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
        log::info!(
            "chain omset_rt_cap slot=33: already chained on vtable={vtable:p}, skipping"
        );
        return;
    }
    *slot_addr = new_fn;
    if *slot_addr != new_fn {
        *slot_addr = old;
        VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
        log::info!("chain omset_rt_cap slot=33: write did not stick, rolled back");
        CHAIN_SEEN.lock().unwrap().pop();
        return;
    }
    if VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2) == 0 {
        log::info!("chain omset_rt_cap slot=33: could not restore page protection");
    }
    ORIG_OMSET_RT_CAP.store(old, Ordering::Relaxed);
    log::info!(
        "chain omset_rt_cap slot=33 obj={ctx:p} vtable={vtable:p} old={old:p}"
    );
}

static CHAIN_SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

pub(crate) static ORIG_DRAW_INDEXED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_DRAW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_DRAW_INDEXED_INSTANCED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_DRAW_INSTANCED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_OM_SET_DSS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_CREATE_SRV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_PSR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_EXECUTE_COMMAND_LIST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_QI_CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_QI_DEV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// QI-probe variant of `hook_slot` for extended-interface wrappers: the native
/// pointer can differ per wrapper object, so the original is stored in a
/// (object, slot) map instead of a global static. Same write/verify/protect
/// discipline as `hook_slot`.
pub(crate) unsafe fn hook_wrap_slot(
    name: &str,
    obj: *mut c_void,
    slot: usize,
    new_fn: *mut c_void,
    orig: &std::sync::Mutex<std::collections::HashMap<(usize, usize), usize>>,
) -> bool {
    if cfg::nohooks() || obj.is_null() {
        return false;
    }
    let vtable = *obj.cast::<*mut c_void>();
    if vtable.is_null() {
        return false;
    }
    let slot_addr = vtable.cast::<*mut c_void>().add(slot);
    let mut old_prot: u32 = 0;
    if VirtualProtect(slot_addr.cast::<c_void>(), 4, PAGE_EXECUTE_READWRITE, &raw mut old_prot) == 0 {
        return false;
    }
    let old = *slot_addr;
    if old == new_fn {
        let mut p2: u32 = 0;
        VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
        return true;
    }
    *slot_addr = new_fn;
    if *slot_addr != new_fn {
        *slot_addr = old;
        let mut p2: u32 = 0;
        VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
        log::info!("hook {name} slot={slot}: write did not stick, rolled back");
        return false;
    }
    let mut p2: u32 = 0;
    VirtualProtect(slot_addr.cast::<c_void>(), 4, old_prot, &raw mut p2);
    orig.lock().unwrap().insert((obj as usize, slot), old as usize);
    log::info!(
        "hook {name} slot={slot} obj={obj:p} vtable={vtable:p} old={old:p}"
    );
    true
}
pub(crate) static ORIG_DRAW_AUTO: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_DRAW_II_IND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_DRAW_I_IND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Patch the context slots we observe. Returns true only if every slot is hooked,
/// so the caller's guard is left unset when any patch failed and a later attempt
/// can retry them.

unsafe fn install_context_hooks(ctx: *mut c_void) -> bool {
    if ctx.is_null() {
        return false;
    }
    let mut ok = true;
    ok &= hook_slot("Map", ctx, 14, thunk_map as *mut c_void, &ORIG_MAP);
    ok &= hook_slot("Unmap", ctx, 15, thunk_unmap as *mut c_void, &ORIG_UNMAP);
    // Chain the capture observer before the primary hook (see chain_capture_observer).
    chain_capture_observer(ctx);
    ok &= hook_slot("OMSetRenderTargets", ctx, 33, thunk_omset_rt as *mut c_void, &ORIG_OMSET_RT);
    ok &= hook_slot("OMSetRTUAV", ctx, 34, thunk_omset_rt_uav as *mut c_void, &ORIG_OMSET_RTUAV);
    ok &= hook_slot("RSSetViewports", ctx, 44, thunk_set_viewports as *mut c_void, &ORIG_SET_VIEWPORTS);
    ok &= hook_slot("UpdateSubresource", ctx, 48, thunk_update_subresource as *mut c_void, &ORIG_UPDATE_SUBRES);
    ok &= hook_slot("PSSetConstantBuffers", ctx, 16, thunk_pscb as *mut c_void, &ORIG_PSCB);
    ok &= hook_slot("VSSetConstantBuffers", ctx, 7, thunk_vscb as *mut c_void, &ORIG_VSCB);
    ok
}

pub(crate) unsafe fn install_swapchain_hooks(sc: *mut c_void) -> bool {
    if sc.is_null() {
        return false;
    }
    hook_slot("Present", sc, 8, thunk_present as *mut c_void, &ORIG_PRESENT)
}

pub(crate) unsafe fn on_device_created(dev: *mut c_void, ctx: *mut c_void) {
    if !dev.is_null() {
        log::info!("device={dev:p}");
    }
    // Store the device only alongside the context that gets hooked. Far Cry 3
    // creates several devices, and overwriting DEVICE on each one left it
    // pointing at a different — often already freed — object than CTX, so
    // CreateBuffer was called through a dead vtable (slot 3 read back as
    // 0xaaaaaa00, the freed-memory fill) and took the process down.
    if !ctx.is_null() && CTX_HOOKED.load(Ordering::Relaxed) == 0 {
        if !dev.is_null() {
            DEVICE.store(dev, Ordering::Relaxed);
            log::info!("paired device for hooked context={dev:p}");
        }
        CTX.store(ctx, Ordering::Relaxed);
        log::info!("immediate context={ctx:p}");
        if install_context_hooks(ctx) {
            CTX_HOOKED.store(1, Ordering::Relaxed);
        }
        ensure_clear_hook(ctx);
    }
    // [dsv2] Every device's immediate context gets the observation hooks, not
    // just the first: on native the render path may live on a later device's
    // context, and LAST_DSV staying null means we are looking at the wrong one.
    ensure_obs_hooks(ctx);
    ensure_device_hooks(dev);
}

/// Hook `ID3D11Device::CreateTexture2D` so the game's depth-stencil texture can be
/// found. Idempotent.
///
/// This is called from two places on purpose: FC3 reaches the device through
/// D3D11CreateDevice/D3D11CreateDeviceAndSwapChain, and the factory path reaches
/// it again through `CreateSwapChain` (see `taa::device_and_context`). Hooking twice
/// is harmless: the second caller captures the first caller's thunk as its
/// "original" and the calls chain through to the native DLL exactly once each.
pub(crate) unsafe fn ensure_device_hooks(dev: *mut c_void) {
    if dev.is_null() || DEV_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    let mut ok = true;
    if !hook_slot(
        "CreateTexture2D",
        dev,
        5,
        thunk_create_texture2d as *mut c_void,
        &ORIG_CREATE_TEX2D,
    ) {
        ok = false;
    }
    // [dsv2] discovery hooks: DSV creation (slot 10), deferred contexts (27),
    // GetImmediateContext (40). Device vtables are shared across devices, so
    // hooking once covers every device the runtime creates.
    if !hook_slot("CreateDepthStencilView", dev, 10, thunk_create_dsv as *mut c_void, &ORIG_CREATE_DSV) {
        ok = false;
    }
    if !hook_slot("CreateDeferredContext", dev, 27, thunk_create_deferred as *mut c_void, &ORIG_CREATE_DEFERRED) {
        ok = false;
    }
    if !hook_slot("GetImmediateContext", dev, 40, thunk_get_imm_ctx as *mut c_void, &ORIG_GET_IMM_CTX) {
        ok = false;
    }
    if !hook_slot("CreateShaderResourceView", dev, 7, thunk_create_srv as *mut c_void, &ORIG_CREATE_SRV) {
        ok = false;
    }
    // QI probe: catch extended-interface wrappers (ID3D11Device1..4) the engine
    // may use to create deferred contexts or fetch contexts past the base hooks.
    if cfg::qiprobe() {
        hook_slot("dev QI", dev, 0, thunk_qi_probe_dev as *mut c_void, &ORIG_QI_DEV);
    }
    if ok {
        DEV_HOOKED.store(1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Crashlog resource-destruction trace.
// ---------------------------------------------------------------------------
//
// Release (ID3D11Resource vtable slot 2) is hooked per resource class, not per
// object: the vtable is shared by every instance of a class, so hooking the
// first object the game creates covers all later ones, exactly like the
// swapchain/OM hooks above. The two classes need separate orig statics and
// thunks because their vtables hold different native Release implementations.
// Installed only while the crashlog trace is enabled (callers gate on
// cfg::crashlog()); hook_slot's already-hooked guard makes repeat calls cheap.

pub(crate) static ORIG_RELEASE_TEX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
pub(crate) static ORIG_RELEASE_DSV: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static RELEASE_TEX_HOOKED: AtomicU32 = AtomicU32::new(0);
static RELEASE_DSV_HOOKED: AtomicU32 = AtomicU32::new(0);

/// Observe destruction of every `ID3D11Texture2D` instance (crashlog only).
pub(crate) unsafe fn ensure_release_hook_tex(obj: *mut c_void) {
    if obj.is_null() || RELEASE_TEX_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    if hook_slot(
        "release tex",
        obj,
        taa::OBJ_RELEASE,
        thunk_release_tex as *mut c_void,
        &ORIG_RELEASE_TEX,
    ) {
        RELEASE_TEX_HOOKED.store(1, Ordering::Relaxed);
    }
}

/// Observe destruction of every `ID3D11DepthStencilView` instance (crashlog only).
pub(crate) unsafe fn ensure_release_hook_dsv(obj: *mut c_void) {
    if obj.is_null() || RELEASE_DSV_HOOKED.load(Ordering::Relaxed) != 0 {
        return;
    }
    if hook_slot(
        "release dsv",
        obj,
        taa::OBJ_RELEASE,
        thunk_release_dsv as *mut c_void,
        &ORIG_RELEASE_DSV,
    ) {
        RELEASE_DSV_HOOKED.store(1, Ordering::Relaxed);
    }
}
