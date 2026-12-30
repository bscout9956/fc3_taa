//! Dear `ImGui` control HUD, rendered over the resolved back buffer inside `thunk_present`
//! — the single proxy image owns Present and the TAA resolve, so that is the only place
//! the HUD can draw and the Home hotkey is polled.
//!
//! Threading: everything Dear `ImGui` owns lives on the Present thread, in a
//! `thread_local`. The game's window procedure is *not* known to run there, so the
//! subclassed `WndProc` never calls into `ImGui`: it queues the message and the Present
//! thread feeds the queue. The `WndProc` swallows messages based on atomics the Present
//! thread publishes after draining — one frame of input latency, and no two threads ever
//! touch `ImGui` state.
//!
//! Lifecycle, all on the Present thread: `toggle()` flips `HUD_VISIBLE` (atomic only);
//! the first visible Present builds the Context, initialises both backends and subclasses
//! the game window; the first hidden Present tears everything down in reverse; a
//! swapchain change while visible tears down and rebuilds, because every D3D11 object
//! the backends own belongs to the old chain.
//!
//! The proxy console (`console.rs`, backtick toggle) shares this session: the
//! overlay stays up while *either* window is visible, both draw in the same
//! frame, and teardown runs when the last one closes.
//!
//! A closed HUD records frame intervals and returns before any COM calls.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::mem::ManuallyDrop;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use dear_imgui_rs::sys as sys;
use dear_imgui_rs::sys::backend_shim::{dx11, win32};
use dear_imgui_rs::internal::RawWrapper;
use dear_imgui_rs::texture::get_format_bytes_per_pixel;
use dear_imgui_rs::{
    BackendFlags, ChildFlags, Condition, Context, FontSource, StyleColor, TextureFormat, TextureId, TreeNodeFlags,
    Ui, WindowFlags,
};
use dear_imgui_rs::render::{
    SnapshotTextureId, SynchronousRendererConsumer, TextureFeedback, TextureOp, TextureRequest,
    TextureUploadIdentity, TextureUploadRect,
};

use crate::{camera, cfg, console, game::gamepatch, resolve::taa, intercept::thunks};

// ---------------------------------------------------------------------------
// Win32. Hand-declared rather than pulled from a crate: the project links no
// winapi dependency, and every signature was read out of the local SDK
// (10.0.26100.0) um/winuser.h.
//
// GetWindowLongW/SetWindowLongW rather than the *Ptr variants: this DLL is
// i686-only, and on 32-bit Windows the LONG overloads are the real API.
// GWL_WNDPROC = -4 in winuser.h.
// ---------------------------------------------------------------------------

const GWL_WNDPROC: i32 = -4;

#[link(name = "user32")]
extern "system" {
    fn GetWindowLongW(hwnd: *mut c_void, index: i32) -> i32;
    fn SetWindowLongW(hwnd: *mut c_void, index: i32, value: i32) -> i32;
    fn CallWindowProcW(
        proc: *mut c_void,
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
}

// ---------------------------------------------------------------------------
// DXGI_SWAP_CHAIN_DESC, 32-bit layout. Only OutputWindow is read here.
//
// Mirrors crate::LegacySwapChainDesc in lib.rs, offsets checked against the SDK
// header and a real desc dump from thunk_create_swapchain: MODE_DESC is 28
// bytes, so OutputWindow lands at 44, not 40.
// ---------------------------------------------------------------------------

#[repr(C)]
struct ScDesc {
    _mode: [u32; 7],
    _sample: [u32; 2],
    _usage: u32,
    _buffer_count: u32,
    output_window: *mut c_void,
}

const _: () = assert!(std::mem::offset_of!(ScDesc, output_window) == 44);

/// `IDXGISwapChain::GetDesc` — dxgi.h member order, `IUnknown` 0-2, `IDXGIObject` 3-6,
/// then `GetDesc` at 12. Verified with tools/input/vtslot.py.
const SC_GET_DESC: usize = 12;

// ---------------------------------------------------------------------------
// Shared state. Atomics and one mutex, all cross-thread: the key thread writes
// HUD_VISIBLE, the game thread writes HUD_HWND, the WndProc reads the capture
// flags. Nothing here owns a COM reference or an ImGui object.
// ---------------------------------------------------------------------------

pub(crate) static HUD_VISIBLE: AtomicBool = AtomicBool::new(false);
pub(crate) static HUD_HWND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_WNDPROC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SUBCLASS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// True from the moment a backend is initialised until teardown takes it back down.
/// The two `ImGui` backends are process-global, not owned by the `Hud`, so a build
/// that fails or panics part-way leaves them up with nothing referencing them; ImGui
/// then asserts "Forgot to shutdown Platform backend?" on the way out — a modal
/// dialog on Windows, so the game hangs instead of exiting.
static BACKENDS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// What `ImGui` asked for last frame, published by the Present thread after draining
/// the queue and read by the `WndProc` to decide what to swallow. One frame stale by
/// construction; that is the normal arrangement for deferred input.
static WANT_MOUSE: AtomicBool = AtomicBool::new(false);
static WANT_KEYBOARD: AtomicBool = AtomicBool::new(false);
static WANT_TEXT: AtomicBool = AtomicBool::new(false);

/// FC3 hides the hardware cursor and draws its own reticle, so asking the OS for a
/// pointer gets nothing: the overlay cannot un-hide a cursor the game owns. `ImGui`
/// draws its own arrow into the draw data instead, copied over the back buffer like
/// any other geometry. On by default; a checkbox turns it off.
static SOFT_CURSOR: AtomicBool = AtomicBool::new(true);

// One-shot failure notices: a hook logging once per frame would spend the whole line
// budget on its own failure (the problem LOGBUDGET exists to avoid), so each latches
// after the first line.
static NO_HWND_LOGGED: AtomicBool = AtomicBool::new(false);
static RTV_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static BACKBUF_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static PANIC_LOGGED: AtomicBool = AtomicBool::new(false);

// Managed-texture lifecycle notices, one line each: a completed create proves the
// upload path works, a completed update proves the font atlas can still grow (the
// failure mode that leaves glyphs blank). The atlas re-issues a create on every
// rebuild, so per-frame lines would spend the whole log budget.
static TEX_CREATE_LOGGED: AtomicBool = AtomicBool::new(false);
static TEX_UPDATE_LOGGED: AtomicBool = AtomicBool::new(false);
static TEX_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Message queue. The WndProc pushes, the Present thread drains before building the
// frame. Bounded, and a full or contended queue drops the message rather than
// blocking the game's window procedure — losing one input event is recoverable,
// stalling the message loop is not.
// ---------------------------------------------------------------------------

const MSG_QUEUE_MAX: usize = 512;

#[derive(Clone, Copy)]
struct QueuedMsg {
    msg: u32,
    wp: usize,
    lp: isize,
}

static MSG_QUEUE: Mutex<VecDeque<QueuedMsg>> = Mutex::new(VecDeque::new());
static MSG_DROPPED: AtomicU64 = AtomicU64::new(0);

/// What the subclass actually saw while the HUD was open, so the close log can say
/// whether the game's `PeekMessage` loop is consuming input before dispatch.
static MSG_SEEN_MOUSE: AtomicU64 = AtomicU64::new(0);
static MSG_SEEN_KEY: AtomicU64 = AtomicU64::new(0);
static MSG_SEEN_CHAR: AtomicU64 = AtomicU64::new(0);
static MSG_SEEN_SWALLOWED: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Per-thread HUD state.
//
// Box, not a bare value: Context owns a texture registry and raw ImGui pointers,
// and moving it would be a second lifetime hazard. The Present thread is stable
// for the life of the process, so a thread_local is the right scope.
//
// `dev`, `dctx` and `rtv` are owned COM references, taken once at build and
// released once at teardown; no frame path may release them. The managed
// font-atlas textures are the exception: each is replaced or released as ImGui
// requests it, and the whole set is released by teardown().
// ---------------------------------------------------------------------------

/// `D3D11_SUBRESOURCE_DATA`, 32-bit layout (um/d3d11.h). Only the initial-data form is
/// used here: every upload recreates the texture, so no staging or Map is involved.
#[repr(C)]
struct SubresourceData {
    p_sys_mem: *const c_void,
    sys_mem_pitch: u32,
    sys_mem_slice_pitch: u32,
}

const _: () = assert!(std::mem::size_of::<SubresourceData>() == 12);

/// One managed texture Dear `ImGui` asked for, and the D3D11 objects standing in for it.
///
/// `tid` is not an index into anything: it goes into `ImTextureData::TexID`, which
/// `ImGui_ImplDX11_RenderDrawData` casts straight to an `ID3D11ShaderResourceView*`
/// before `PSSetShaderResources`. So the identifier has to *be* the SRV pointer —
/// which is also why an update recreates the texture and reports a fresh id.
struct HudTexture {
    tid: TextureId,
    tex: *mut c_void,
    srv: *mut c_void,
    /// Identity of the upload this object already holds, so a repeated request for
    /// unchanged content reuses it instead of re-uploading every frame.
    upload: TextureUploadIdentity,
    /// Tight (width * bytes-per-pixel) copy of the whole texture. Updates arrive as
    /// sub-rectangles, so the previous content has to be kept to recomposite.
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    bpp: usize,
}

impl HudTexture {
    fn release(&mut self) {
        unsafe {
            if !self.srv.is_null() {
                taa::release(self.srv);
                self.srv = std::ptr::null_mut();
            }
            if !self.tex.is_null() {
                taa::release(self.tex);
                self.tex = std::ptr::null_mut();
            }
        }
    }
}

struct Hud {
    ctx: Context,
    /// Owned for the renderer's lifetime. Every managed texture request is answered
    /// through it, and it is dropped only at teardown.
    consumer: SynchronousRendererConsumer,
    textures: HashMap<SnapshotTextureId, HudTexture>,
    dev: *mut c_void,
    dctx: *mut c_void,
    /// Swapchain the device objects were built against. A change means the game
    /// recreated its chain (resize, alt-tab, device reset) and every cached view
    /// below belongs to the old one.
    swapchain: *mut c_void,
    /// Private surface `ImGui` draws into, plus its view.
    ///
    /// Not the swapchain back buffer: the HUD draws into a texture shaped to match the
    /// back buffer exactly, then `CopyResource`s it over the top — the proven path the
    /// TAA resolve already uses (`taa.rs`: `f_copy(ctx, surface, render_tex)`); an RTV
    /// on the back buffer was never proven to.
    tex: *mut c_void,
    rtv: *mut c_void,
    tex_w: u32,
    tex_h: u32,
    tex_fmt: u32,
    last_ms: u64,
    frames: u64,
}

// `ManuallyDrop`, not a bare `Box`: a thread_local whose value needs a destructor runs
// it at process shutdown from inside LdrShutdownProcess, by which point ImGui's own
// thread-local state is already gone and dropping the Context panics ("cannot access a
// Thread Local Storage value during or after destruction"). teardown() still frees the
// Hud explicitly on hide and on rebuild; the only case ManuallyDrop gives up is a
// process exiting with the HUD still open — it leaks, and the process is going away.
thread_local! {
    static HUD: RefCell<Option<ManuallyDrop<Box<Hud>>>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Home handler, called from the key thread: flips the flag and logs; the actual build
/// and teardown happen on the Present thread, the only thread that may touch `ImGui`
/// or the window procedure.
/// `FC3_TAA_HUDTEST` opens the HUD at load for unattended captures.
pub fn test_force_open() {
    if crate::cfg::hudtest() {
        HUD_VISIBLE.store(true, Ordering::Relaxed);
        log::info!("taa: [hud] TEST BUILD: forced open");
    }
}

pub fn toggle() {
    // fetch_xor returns the value from *before* the flip, so "was hidden" is what
    // means "is now open".
    let was_hidden = !HUD_VISIBLE.fetch_xor(true, Ordering::Relaxed);
    let ms = crate::now_ms();
    if was_hidden {
        // Reset the observation counters so the close log only sees this session.
        take_input_counters();
        log::info!("taa: HUD opened ts_ms={ms}");
        return;
    }
    // What the WndProc actually received while the HUD was up. FC3 runs its own
    // PeekMessage loop, and PeekMessage hands the game each message *before* dispatch
    // reaches us — so if this count is near zero while the pointer was being moved, the
    // pump consumes input ahead of the subclass and swallowing at the WndProc cannot
    // block it.
    let (mouse, key, chr, swallowed) = take_input_counters();
    log::info!(
        "taa: HUD closed ts_ms={ms} msgs_while_open mouse={mouse} key={key} char={chr} swallowed={swallowed}"
    );
}

/// Read and reset the WndProc observation counters. Shared by the HUD and
/// console close logs: both sessions run under the same subclass, and the
/// counts say whether the game's message pump delivers input to us at all.
pub(crate) fn take_input_counters() -> (u64, u64, u64, u64) {
    (
        MSG_SEEN_MOUSE.swap(0, Ordering::Relaxed),
        MSG_SEEN_KEY.swap(0, Ordering::Relaxed),
        MSG_SEEN_CHAR.swap(0, Ordering::Relaxed),
        MSG_SEEN_SWALLOWED.swap(0, Ordering::Relaxed),
    )
}

/// Record the game window from a swapchain creation description; the swapchain desc is
/// the only place the HWND is guaranteed present (`IDXGISwapChain` has no `GetWindow`).
pub unsafe fn note_hwnd(p_desc: *const c_void) {
    if p_desc.is_null() {
        return;
    }
    let desc = unsafe { std::ptr::read(p_desc.cast::<ScDesc>()) };
    let hwnd = desc.output_window;
    if hwnd.is_null() || !HUD_HWND.load(Ordering::Relaxed).is_null() {
        return;
    }
    HUD_HWND.store(hwnd, Ordering::Relaxed);
    log::info!("taa: [hud] window handle captured {hwnd:p}");
}

/// Called from `thunk_present` after the TAA resolve and before the original Present.
/// The session lives while either the HUD or the console is visible.
pub unsafe fn render_frame(swapchain: *mut c_void) {
    FRAME_TIMES.with(|times| times.borrow_mut().record(swapchain, Instant::now()));
    if !HUD_VISIBLE.load(Ordering::Relaxed) && !console::console_visible() {
        if BACKENDS_ACTIVE.load(Ordering::Relaxed) || SUBCLASS_ACTIVE.load(Ordering::Relaxed) {
            // Session ending: drop the console's transient input so a half-typed
            // command never leaks into the next session.
            console::reset();
            teardown();
        }
        return;
    }
    // A panic inside a hook would unwind into the system DLL, which has no idea what a
    // Rust unwind is. Catch it, say so, and leave the HUD hidden — otherwise the same
    // panic fires again on the next Present, forever, with nothing to explain the dark
    // screen.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        unsafe { render_frame_inner(swapchain) }
    }));
    if let Err(panic_payload) = result {
        if !PANIC_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "taa: [hud] panic while drawing ({}); HUD and console disabled until toggled again",
                panic_text(&panic_payload)
            );
        }
        HUD_VISIBLE.store(false, Ordering::Relaxed);
        console::CONSOLE_VISIBLE.store(false, Ordering::Relaxed);
        // Safe here: the unwinding frame already released the HUD borrow.
        teardown();
    }
}

unsafe fn render_frame_inner(swapchain: *mut c_void) {
    let hwnd = ensure_hwnd(swapchain);
    if hwnd.is_null() {
        return;
    }

    // Rebuild before drawing if the chain changed. This has to go through the full
    // teardown, not just drop the struct: the backends, RTV and owned COM references
    // must be released in order, and the window procedure handed back before it is
    // taken again.
    let stale = HUD.with(|h| {
        h.borrow()
            .as_ref()
            .is_some_and(|hud| hud.swapchain != swapchain)
    });
    if stale {
        log::info!("taa: [hud] swapchain changed; rebuilding");
        teardown();
    }

    if HUD.with(|h| h.borrow().is_none()) {
        if let Some(hud) = build(hwnd, swapchain) { HUD.with(|h| *h.borrow_mut() = Some(ManuallyDrop::new(hud))) } else {
            // Backend init failed. Stop retrying until the operator asks again;
            // a HUD that fails to initialise must not burn a frame per attempt.
            HUD_VISIBLE.store(false, Ordering::Relaxed);
            console::CONSOLE_VISIBLE.store(false, Ordering::Relaxed);
            return;
        }
    }

    HUD.with(|h| {
        if let Some(hud) = h.borrow_mut().as_mut() {
            frame(hud, swapchain);
        }
    });
}

#[allow(clippy::cast_precision_loss)]  // frame times and display sizes are bounded, exact in f32
#[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
unsafe fn frame(hud: &mut Hud, swapchain: *mut c_void) {
    drain_messages();

    // The back buffer texture stays alive across the copy below; GetBuffer hands
    // back a reference the caller owns, released on every path out.
    let Some((back, bw, bh, bfmt)) = back_buffer(swapchain) else {
        if !BACKBUF_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!("taa: [hud] back buffer unavailable; HUD idle");
        }
        return;
    };
    if bw == 0 || bh == 0 {
        taa::release(back);
        return;
    }

    // Owned by the Hud and reused across frames; only a resize, a format change or a
    // teardown replaces it. Nothing on this path may release it.
    if !ensure_target(hud, bw, bh, bfmt) {
        taa::release(back);
        return;
    }

    // The ImGui DX11 backend backs up and restores every pipeline state it touches
    // (rasteriser, blend, DS, shaders, SRVs, samplers, buffers, topology, IL,
    // scissors, viewports) but never a render target — that binding is ours: save,
    // put the HUD surface in, draw, restore.
    let saved = save_render_targets(hud.dctx);
    let copy: taa::CopyResourceFn =
        std::mem::transmute(*taa::vt(hud.dctx).add(taa::CTX_COPY_RESOURCE));

    // Seed the private surface with the frame the game just produced: CopyResource
    // *replaces* pixels and ImGui only draws inside its own windows, so copying first
    // makes the overlay composite instead of erase (one full-screen copy per frame,
    // only while the HUD is open).
    copy(hud.dctx, hud.tex, back);

    bind_render_target(hud.dctx, hud.rtv);

    let now = crate::now_ms();
    let dt = if hud.last_ms == 0 {
        1.0 / 60.0
    } else {
        now.saturating_sub(hud.last_ms).max(1) as f32 / 1000.0
    };
    hud.last_ms = now;
    hud.frames += 1;

    {
        let io = hud.ctx.io_mut();
        io.set_display_size([bw as f32, bh as f32]);
        io.set_delta_time(dt);
        io.set_mouse_draw_cursor(SOFT_CURSOR.load(Ordering::Relaxed));
    }
    // The arrow is ~11x19 px before scaling and RenderMouseCursor multiplies by the
    // viewport DPI scale on top (`imgui.cpp:4294`), so a scaled desktop draws the same
    // number larger — exposed as a slider rather than guessed at.
    {
        let scale = UI_STATE.with(|s| s.borrow().cursor_scale);
        hud.ctx.style_mut().set_mouse_cursor_scale(scale);
    }

    dx11::dear_imgui_backend_dx11_new_frame();
    win32::dear_imgui_backend_win32_new_frame();

    {
        let ui = hud.ctx.frame();
        // The session can be alive for the console alone now: the HUD windows
        // draw only while the HUD itself is visible.
        if HUD_VISIBLE.load(Ordering::Relaxed) {
            draw_panel(ui);
            draw_perf_window(ui);
        }
        if console::console_visible() {
            console::draw(ui);
        }
    }

    // Managed render: `pending` holds the only mutable borrow of the Context, so
    // nothing between here and the reconcile may go through `hud` as a whole — the
    // texture answers reach `hud.textures`/`hud.dev` as separate fields.
    let pending = hud.ctx.render(&hud.consumer);

    let mut feedback: Vec<TextureFeedback> = Vec::with_capacity(pending.texture_requests().len());
    for request in pending.texture_requests() {
        feedback.push(answer_texture(request, &mut hud.textures, hud.dev));
    }

    let reconciled = match pending.reconcile_texture_feedback(feedback) {
        Ok(f) => f,
        Err(e) => {
            if !TEX_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
                log::info!(
                    "taa: [hud] texture feedback rejected ({e:?}); HUD frame skipped"
                );
            }
            restore_render_targets(hud.dctx, &saved);
            taa::release(back);
            return;
        }
    };
    let raw: *mut sys::ImDrawData = {
        let dd = reconciled.draw_data();
        unsafe { std::ptr::from_ref::<sys::ImDrawData>(dd.raw()).cast_mut() }
    };
    dx11::dear_imgui_backend_dx11_render_draw_data(raw);

    // Objective evidence that ImGui produced geometry, first frames only: proves the
    // draw path ran and carried vertices; glyph legibility is not log-readable —
    // visual confirmation is the operator's.
    if hud.frames <= 2 {
        let d = unsafe { &*raw };
        // The cursor fields say whether ImGui was asked to draw its own arrow and what
        // shape it drew; `cursor_shape` (Arrow = 0, None = -1) prints by name rather
        // than as a number that reads backwards.
        let io_at_render = unsafe { sys::igGetIO_Nil() };
        let (soft, shape_name, mouse_txt) = if io_at_render.is_null() {
            (0, "no-io", "n/a".to_string())
        } else {
            let io = unsafe { &*io_at_render };
            let shape = unsafe { sys::igGetMouseCursor() };
            let name = match shape {
                s if s == sys::ImGuiMouseCursor_None => "none",
                s if s == sys::ImGuiMouseCursor_Arrow => "arrow",
                s if s == sys::ImGuiMouseCursor_ResizeNS => "resize-ns",
                s if s == sys::ImGuiMouseCursor_ResizeEW => "resize-ew",
                _ => "other",
            };
            let (mx, my) = (io.MousePos.x, io.MousePos.y);
            // ImGui parks MousePos at -FLT_MAX until the platform delivers a position.
            let mtxt = if mx.abs() > 1.0e6 || my.abs() > 1.0e6 {
                "off-window".to_string()
            } else {
                format!("({mx:.0},{my:.0})")
            };
            (i32::from(io.MouseDrawCursor), name, mtxt)
        };
        log::info!(
            "taa: [hud] frame #{} draw valid={} lists={} vtx={} idx={} display={:.0}x{:.0} \
             soft_cursor={} cursor_shape={} mouse={}",
            hud.frames,
            d.Valid,
            unsafe { (*raw).CmdLists.Size },
            d.TotalVtxCount,
            d.TotalIdxCount,
            d.DisplaySize.x,
            d.DisplaySize.y,
            soft,
            shape_name,
            mouse_txt
        );
    }
    drop(reconciled);

    // Put the seeded, drawn-into surface over the resolved frame. CopyResource needs
    // identical format, extent and sample count — hence shaping the private surface
    // from the back buffer's own descriptor, not a constant.
    copy(hud.dctx, back, hud.tex);

    restore_render_targets(hud.dctx, &saved);
    taa::release(back);
}

// ---------------------------------------------------------------------------
// Managed textures.
//
// Dear ImGui 1.92 hands the renderer texture work as explicit requests: every request
// in a frame must receive exactly one outcome — `uploaded`, `destroyed`, `superseded`
// or `retry` — and the reconciler refuses the whole frame if one is missing. Three
// properties shape the code below:
//
// * The identifier is a pointer: `uploaded(tid)` lands in `ImTextureData::TexID`,
//   which the vendored DX11 backend casts to an `ID3D11ShaderResourceView*`. So `tid`
//   is the SRV address; an update must report a *new* id whenever the GPU object
//   changes, and reusing an unchanged object is correct and free.
// * No staging: HUD textures are `USAGE_DEFAULT` (no Map/UpdateSubresource), so an
//   update composites into the retained CPU buffer and recreates texture+view —
//   font-atlas updates are rare, so recreating beats a staging buffer.
// * Failure means retry, not drop: a failed create leaves the request pending, so
//   ImGui re-issues it later instead of drawing against a view that never existed.
// ---------------------------------------------------------------------------

/// DXGI formats for Dear `ImGui`'s two managed pixel formats. Only those two exist, so
/// the mapping is total. 28 is `R8G8B8A8_UNORM`, 41 is `R8_UNORM`.
fn dxgi_format(format: TextureFormat) -> u32 {
    match format {
        TextureFormat::RGBA32 => 28,
        TextureFormat::Alpha8 => 41,
    }
}

fn note_tex_fail(what: &str, detail: impl std::fmt::Debug) {
    if !TEX_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!(
            "taa: [hud] {what} failed ({detail:?}); request retried next frame"
        );
    }
}

fn uploaded(request: &TextureRequest, tid: TextureId) -> TextureFeedback {
    match request.uploaded(tid) {
        Ok(f) => f,
        Err(e) => {
            note_tex_fail("texture feedback", e);
            request.retry()
        }
    }
}

/// Answer one request. Takes the texture map and device as separate arguments rather
/// than `&mut Hud`: the caller holds a mutable borrow of `hud.ctx` through the pending
/// frame, so only field-level borrows of `hud` are allowed alongside it.
#[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
unsafe fn answer_texture(
    request: &TextureRequest,
    textures: &mut HashMap<SnapshotTextureId, HudTexture>,
    dev: *mut c_void,
) -> TextureFeedback {
    let id = request.texture();
    match request.operation() {
        TextureOp::Create {
            format,
            width,
            height,
            row_pitch,
            pixels,
        } => {
            let Some(upload) = request.upload_identity() else {
                return request.retry();
            };
            // Identical content asked for again: keep the object already on the GPU.
            if let Some(t) = textures.get(&id) {
                if t.upload == upload && !t.srv.is_null() {
                    return uploaded(request, t.tid);
                }
            }
            let bpp = get_format_bytes_per_pixel(*format) as usize;
            let fmt = dxgi_format(*format);
            let Some(pixels) = tight_pixels(*width, *height, *row_pitch, pixels, bpp) else {
                note_tex_fail(
                    "texture row pitch",
                    "smaller than one tightly packed row",
                );
                return request.retry();
            };
            if let Some(mut old) = textures.remove(&id) {
                old.release();
            }
            match recreate(textures, id, dev, upload, pixels, *width, *height, bpp, fmt) {
                Some(tid) => {
                    if !TEX_CREATE_LOGGED.swap(true, Ordering::Relaxed) {
                        log::info!(
                            "taa: [hud] managed texture created {}x{} fmt={fmt} srv={:#x}",
                            width, height, tid.id()
                        );
                    }
                    uploaded(request, tid)
                }
                None => request.retry(),
            }
        }

        TextureOp::Update {
            format,
            width,
            height,
            rects,
        } => {
            let Some(upload) = request.upload_identity() else {
                return request.retry();
            };
            let bpp = get_format_bytes_per_pixel(*format) as usize;
            // Nothing to update. Leave the request pending; ImGui re-issues the create.
            if textures.get(&id).is_none_or(|t| t.srv.is_null()) {
                return request.retry();
            }
            if let Some(t) = textures.get(&id) {
                if t.upload == upload {
                    return uploaded(request, t.tid);
                }
            }
            {
                let t = textures.get_mut(&id).expect("presence checked above");
                if t.w != *width || t.h != *height || t.bpp != bpp {
                    // Layout changed underneath us. Drop it and let a create rebuild.
                    drop(textures.remove(&id));
                    return request.retry();
                }
                for r in rects {
                    apply_rect(t, r);
                }
                t.upload = upload;
            }
            let mut old = textures.remove(&id).expect("presence checked above");
            let pixels = std::mem::take(&mut old.pixels);
            old.release();
            match recreate(
                textures, id, dev, upload, pixels, *width, *height, bpp, dxgi_format(*format),
            ) {
                Some(tid) => {
                    if !TEX_UPDATE_LOGGED.swap(true, Ordering::Relaxed) {
                        log::info!(
                            "taa: [hud] managed texture updated {} rects, {}x{}",
                            rects.len(),
                            width,
                            height
                        );
                    }
                    uploaded(request, tid)
                }
                None => request.retry(),
            }
        }

        TextureOp::Destroy => {
            if let Some(mut old) = textures.remove(&id) {
                old.release();
            }
            // The kind is Destroy, so this outcome is always accepted. Falling back to
            // superseded rather than retry keeps a destroy from being re-issued forever.
            match request.destroyed() {
                Ok(f) => f,
                Err(e) => {
                    note_tex_fail("texture destroy", e);
                    request.superseded()
                }
            }
        }
    }
}

/// Build the texture and view pair for one managed texture and record it. The old entry,
/// if any, has already been removed and released by the caller.
#[allow(clippy::too_many_arguments)]  // argument list mirrors the D3D11/companion call it forwards to; regrouping would be a restructure
unsafe fn recreate(
    textures: &mut HashMap<SnapshotTextureId, HudTexture>,
    id: SnapshotTextureId,
    dev: *mut c_void,
    upload: TextureUploadIdentity,
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    bpp: usize,
    fmt: u32,
) -> Option<TextureId> {
    let (tex, srv) = create_texture(dev, w, h, fmt, bpp, &pixels)?;
    let tid = TextureId::new(srv as u64);
    textures.insert(
        id,
        HudTexture {
            tid,
            tex,
            srv,
            upload,
            pixels,
            w,
            h,
            bpp,
        },
    );
    Some(tid)
}

#[allow(clippy::cast_possible_truncation)]  // bounded value; u32 is the shared-memory word format
unsafe fn create_texture(
    dev: *mut c_void,
    w: u32,
    h: u32,
    fmt: u32,
    bpp: usize,
    pixels: &[u8],
) -> Option<(*mut c_void, *mut c_void)> {
    let tight = (w as usize).checked_mul(bpp)?;
    let desc = taa::Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: 0, // D3D11_USAGE_DEFAULT
        bind_flags: 0x8, // D3D11_BIND_SHADER_RESOURCE
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let init = SubresourceData {
        p_sys_mem: pixels.as_ptr().cast::<c_void>(),
        sys_mem_pitch: tight as u32,
        sys_mem_slice_pitch: 0,
    };
    let create_tex: taa::CreateTexture2DFn =
        std::mem::transmute(*taa::vt(dev).add(taa::DEV_CREATE_TEXTURE2D));
    let mut tex: *mut c_void = std::ptr::null_mut();
    let hr = create_tex(dev, &raw const desc, (&raw const init).cast::<c_void>(), &raw mut tex);
    if hr != 0 || tex.is_null() {
        if !TEX_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "taa: [hud] CreateTexture2D failed hr={hr:#x} for {w}x{h} fmt={fmt}"
            );
        }
        return None;
    }
    // Null descriptor: one view over the whole resource, which is all an atlas needs.
    let create_srv: taa::CreateSrvFn =
        std::mem::transmute(*taa::vt(dev).add(taa::DEV_CREATE_SRV));
    let mut srv: *mut c_void = std::ptr::null_mut();
    let hr = create_srv(dev, tex, std::ptr::null(), &raw mut srv);
    if hr != 0 || srv.is_null() {
        taa::release(tex);
        if !TEX_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "taa: [hud] CreateShaderResourceView failed hr={hr:#x} on {w}x{h}"
            );
        }
        return None;
    }
    Some((tex, srv))
}

/// Repack a source buffer whose rows are `row_pitch` apart into tight rows, or None when
/// the pitch is too small to contain a full row.
fn tight_pixels(
    width: u32,
    height: u32,
    row_pitch: usize,
    source: &[u8],
    bpp: usize,
) -> Option<Vec<u8>> {
    let tight = (width as usize).checked_mul(bpp)?;
    if row_pitch < tight {
        return None;
    }
    let mut out = vec![0u8; tight.checked_mul(height as usize)?];
    for row in 0..height as usize {
        let start = row.checked_mul(row_pitch)?;
        let src = source.get(start..start.checked_add(tight)?)?;
        out[row * tight..(row + 1) * tight].copy_from_slice(src);
    }
    Some(out)
}

/// Composite one sub-rectangle into the retained buffer. A rectangle that does not fit
/// is skipped rather than trusted: guessing an offset smears glyphs across the screen.
fn apply_rect(t: &mut HudTexture, r: &TextureUploadRect) {
    let tight = (r.rect.w as usize).checked_mul(t.bpp);
    let Some(tight) = tight else { return };
    if r.row_pitch < tight {
        return;
    }
    let tex_row = (t.w as usize).checked_mul(t.bpp);
    let Some(tex_row) = tex_row else { return };
    let x_off = (r.rect.x as usize).checked_mul(t.bpp);
    let Some(x_off) = x_off else { return };
    for row in 0..r.rect.h as usize {
        let Some(src_start) = row.checked_mul(r.row_pitch) else {
            return;
        };
        let Some(src_end) = src_start.checked_add(tight) else {
            return;
        };
        let Some(src) = r.data.get(src_start..src_end) else {
            return;
        };
        let dst_start = (r.rect.y as usize)
            .checked_add(row)
            .and_then(|y| y.checked_mul(tex_row))
            .and_then(|y| y.checked_add(x_off));
        let Some(dst_start) = dst_start else {
            return;
        };
        let Some(dst_end) = dst_start.checked_add(tight) else {
            return;
        };
        if let Some(dst) = t.pixels.get_mut(dst_start..dst_end) {
            dst.copy_from_slice(src);
        }
    }
}

// ---------------------------------------------------------------------------
// Build and teardown
// ---------------------------------------------------------------------------

/// Build the HUD against the current swapchain. Returns None — having released
/// everything it took — if the device, context or either backend refuses, so the
/// caller disables the HUD instead of drawing into a half-built one.
unsafe fn build(hwnd: *mut c_void, swapchain: *mut c_void) -> Option<Box<Hud>> {
    let dev = swapchain_device(swapchain)?;
    let Some(dctx) = dev_immediate_context(dev) else {
        taa::release(dev);
        return None;
    };

    let mut ctx = Context::create();
    // No .ini file. The working directory is the game's own bin folder, and a
    // diagnostics HUD has no business leaving window-layout files beside the install.
    let _ = ctx.set_ini_filename(None::<&str>);

    ctx.font_atlas().add_font(&[FontSource::default_vector_with_size(15.0)]);
    {
        let st = ctx.style_mut();
        st.set_font_size_base(15.0);
        st.set_window_padding([14.0, 12.0]);
        st.set_window_rounding(9.0);
        st.set_window_border_size(1.0);
        st.set_child_rounding(7.0);
        st.set_frame_rounding(5.0);
        st.set_frame_padding([8.0, 5.0]);
        st.set_grab_rounding(3.0);
        st.set_scrollbar_size(9.0);
        st.set_item_spacing([10.0, 7.0]);
        for (role, color) in [
            (StyleColor::Text, TEXT),
            (StyleColor::TextDisabled, DIM),
            (StyleColor::WindowBg, [0.047, 0.062, 0.081, 0.98]),
            (StyleColor::ChildBg, PANEL),
            (StyleColor::PopupBg, [0.085, 0.111, 0.139, 1.0]),
            (StyleColor::Border, [0.15, 0.19, 0.23, 1.0]),
            (StyleColor::Separator, [0.15, 0.19, 0.23, 1.0]),
            (StyleColor::FrameBg, [0.115, 0.148, 0.18, 1.0]),
            (StyleColor::FrameBgHovered, [0.15, 0.22, 0.25, 1.0]),
            (StyleColor::FrameBgActive, [0.15, 0.28, 0.29, 1.0]),
            (StyleColor::TitleBg, [0.065, 0.083, 0.106, 1.0]),
            (StyleColor::TitleBgActive, [0.079, 0.106, 0.129, 1.0]),
            (StyleColor::CheckMark, ACCENT),
            (StyleColor::SliderGrab, ACCENT),
            (StyleColor::SliderGrabActive, OK),
            (StyleColor::Button, [0.12, 0.17, 0.21, 1.0]),
            (StyleColor::ButtonHovered, [0.15, 0.27, 0.28, 1.0]),
            (StyleColor::ButtonActive, [0.18, 0.35, 0.34, 1.0]),
            (StyleColor::Header, [0.12, 0.26, 0.26, 1.0]),
            (StyleColor::HeaderHovered, [0.13, 0.21, 0.25, 1.0]),
            (StyleColor::HeaderActive, [0.16, 0.33, 0.33, 1.0]),
            (StyleColor::ResizeGrip, [0.14, 0.22, 0.26, 1.0]),
            (StyleColor::ResizeGripHovered, ACCENT),
        ] {
            st.set_color(role, color);
        }
    }

    // Managed-texture mode, in the order the vendored crate's mode tests use: the
    // consumer must exist before the atlas mode is decided — with
    // RENDERER_HAS_TEXTURES set, Context::frame() asserts unless the font atlas is
    // already managed-owned, which comes from the consumer. Claiming the legacy
    // renderer first makes the atlas refuse it outright (the dark-screen panic).
    let consumer = match ctx.create_synchronous_renderer_consumer() {
        Ok(c) => c,
        Err(e) => {
            log::info!("taa: [hud] renderer consumer failed: {e:?}; HUD disabled");
            drop(ctx);
            taa::release(dev);
            return None;
        }
    };

    if !dx11::dear_imgui_backend_dx11_init(dev, dctx) {
        log::info!("taa: [hud] dx11 backend init failed; HUD disabled");
        drop(consumer);
        drop(ctx);
        taa::release(dev);
        return None;
    }
    // Raised as soon as either backend is up, so teardown can take them back down even
    // if the build fails or panics before a Hud ever exists to own them.
    BACKENDS_ACTIVE.store(true, Ordering::Relaxed);
    if !win32::dear_imgui_backend_win32_init(hwnd) {
        log::info!("taa: [hud] win32 backend init failed; HUD disabled");
        dx11::dear_imgui_backend_dx11_shutdown();
        BACKENDS_ACTIVE.store(false, Ordering::Relaxed);
        drop(consumer);
        drop(ctx);
        taa::release(dev);
        return None;
    }

    // RendererHasTextures is deliberately *not* written here: `Io::set_backend_flags`
    // validates every bit against the wrapper's known set, and the C++ backends OR in
    // bits the wrapper only declares under `multi-viewport` — reading/writing them
    // panics ("unsupported ImGuiBackendFlags bits"), which killed the first
    // managed-render attempt. The DX11 backend sets the bit itself at init, so
    // verifying it is sufficient and honest about its origin.
    if !ctx.io().backend_flags().contains(BackendFlags::RENDERER_HAS_TEXTURES) {
        log::info!("taa: [hud] dx11 backend did not advertise texture support; HUD disabled");
        dx11::dear_imgui_backend_dx11_shutdown();
        win32::dear_imgui_backend_win32_shutdown();
        BACKENDS_ACTIVE.store(false, Ordering::Relaxed);
        drop(consumer);
        drop(ctx);
        taa::release(dev);
        return None;
    }

    install_wndproc(hwnd);
    // Drain gameplay keyboard input while the overlay is up: FC3 polls below
    // the message layer (§9i). Returns false
    // when the module is not present (the smoke test's case).
    gamepatch::apply();
    gamepatch::apply_mouse_reader();
    gamepatch::apply_mouse();
    log::info!(
        "taa: [hud] initialised dev={dev:p} ctx={dctx:p} hwnd={hwnd:p}"
    );
    Some(Box::new(Hud {
        ctx,
        consumer,
        textures: HashMap::new(),
        dev,
        dctx,
        swapchain,
        tex: std::ptr::null_mut(),
        rtv: std::ptr::null_mut(),
        tex_w: 0,
        tex_h: 0,
        tex_fmt: 0,
        last_ms: 0,
        frames: 0,
    }))
}

/// Release everything this module owns in dependency order: GPU objects, then the
/// backends, then the owned COM references, then the window procedure. Safe to call
/// when nothing is built.
fn teardown() {
    // Move the Hud out before touching it: dropping it inside the borrow would run
    // Context's destructor while the backends are still up and leave the owned COM
    // references and render target unreleased.
    let mut hud = HUD.with(|h| h.borrow_mut().take()).map(ManuallyDrop::into_inner);
    let had_hud = hud.is_some();

    if let Some(h) = hud.as_mut() {
        let hud: &mut Hud = h;
        unsafe {
            // Managed font-atlas textures first: the only COM references the renderer
            // owns beyond the surface — dropping the Hud would leave them referenced by
            // the device with nothing left to release them.
            for (_, mut texture) in std::mem::take(&mut hud.textures) {
                texture.release();
            }
            if !hud.rtv.is_null() {
                taa::release(hud.rtv);
            }
            if !hud.tex.is_null() {
                taa::release(hud.tex);
            }
        }
    }

    // Backends come down whether or not a Hud survived: a failed/panicked build leaves
    // process-global ImGui state live with nothing owning it, and ImGui asserts on the
    // way out — a modal dialog on Windows.
    if BACKENDS_ACTIVE.swap(false, Ordering::Relaxed) {
        unsafe {
            dx11::dear_imgui_backend_dx11_shutdown();
            win32::dear_imgui_backend_win32_shutdown();
        }
    }

    // Dropped last, so the Context is destroyed only after both backends are gone.
    drop(hud);
    // End input capture; the keyboard hook discards any remaining buffered events
    // on the next game poll before resuming normal input.
    unsafe {
        gamepatch::revert();
        gamepatch::revert_mouse_reader();
        gamepatch::revert_mouse();
    }
    remove_wndproc();
    if had_hud {
        log::info!("taa: [hud] torn down");
    }
}

// ---------------------------------------------------------------------------
// Window procedure
// ---------------------------------------------------------------------------

/// `ImGui`'s handler only feeds io, so the thunk asks the published capture flags and
/// swallows messages itself. The handler is *not* called here: the game's window
/// procedure may run on a different thread than Present and Dear `ImGui`'s context is
/// thread-local, so calling it here would race the Present thread's frame — messages
/// are queued and fed on the Present thread.
///
/// The window-message swallow complements the keyboard reader hook: FC3 also polls
/// `DirectInput` below the window queue, where swallowing WM_KEYDOWN cannot help.
unsafe extern "system" fn hud_wndproc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        0x0200..=0x020E => {
            MSG_SEEN_MOUSE.fetch_add(1, Ordering::Relaxed);
        }
        // CHAR/DEADCHAR count as key messages too, so the two counters stay
        // comparable (key = every key-family message, char = the text subset).
        0x0105 | 0x0106 => {
            MSG_SEEN_KEY.fetch_add(1, Ordering::Relaxed);
            MSG_SEEN_CHAR.fetch_add(1, Ordering::Relaxed);
        }
        0x0100 | 0x0101 | 0x0102 | 0x0104 => {
            MSG_SEEN_KEY.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
    queue_msg(msg, wparam, lparam);
    let orig = ORIG_WNDPROC.load(Ordering::Relaxed);
    if orig.is_null() {
        return 0;
    }
    if imgui_takes(msg) {
        MSG_SEEN_SWALLOWED.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    CallWindowProcW(orig, hwnd, msg, wparam, lparam)
}

pub(crate) fn queue_msg(msg: u32, wp: usize, lp: isize) {
    let ok = match MSG_QUEUE.lock() {
        Ok(mut q) => {
            if q.len() >= MSG_QUEUE_MAX {
                false
            } else {
                q.push_back(QueuedMsg { msg, wp, lp });
                true
            }
        }
        Err(_) => false,
    };
    if !ok {
        MSG_DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

fn imgui_takes(msg: u32) -> bool {
    match msg {
        // WM_MOUSEMOVE .. WM_MOUSEHWHEEL
        //
        // Not gated on WANT_MOUSE alone: ImGui only claims the mouse over its own
        // windows, so keying the swallow off it handed every WM_MOUSEMOVE outside the
        // HUD back to the game — the camera kept turning with the HUD open (look is
        // driven by those deltas, not GetCursorPos). ImGui still gets the event:
        // hud_wndproc queues before it asks this.
        0x0200..=0x020E => {
            WANT_MOUSE.load(Ordering::Relaxed)
                || HUD_VISIBLE.load(Ordering::Relaxed)
                || console::console_visible()
        }
        // The console owns keyboard input even before ImGui publishes its capture
        // flags (or if its input field temporarily loses focus).
        // WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP
        0x0100 | 0x0101 | 0x0104 | 0x0105 => console::console_visible() || WANT_KEYBOARD.load(Ordering::Relaxed),
        // WM_CHAR, WM_DEADCHAR, WM_SYSCHAR, WM_SYSDEADCHAR, WM_UNICHAR
        0x0102 | 0x0103 | 0x0106 | 0x0107 | 0x0109 => console::console_visible() || WANT_KEYBOARD.load(Ordering::Relaxed) || WANT_TEXT.load(Ordering::Relaxed),
        _ => false,
    }
}

/// Feed every queued message to the Win32 backend on the Present thread, then
/// publish what `ImGui` wants for the next frame's swallow decision.
unsafe fn drain_messages() {
    let hwnd = HUD_HWND.load(Ordering::Relaxed);
    // The io pointer goes through `..._ex`: the plain handler needs a current context
    // on this thread, which the HUD thread only binds inside the frame helpers — that
    // silently dropped every queued message before it.
    let io_ptr = sys::igGetIO_Nil();
    let mut count = 0usize;
    if let Ok(mut q) = MSG_QUEUE.lock() {
        while let Some(m) = q.pop_front() {
            if io_ptr.is_null() {
                win32::dear_imgui_backend_win32_wnd_proc_handler(hwnd, m.msg, m.wp, m.lp);
            } else {
                win32::dear_imgui_backend_win32_wnd_proc_handler_ex(hwnd, m.msg, m.wp, m.lp, io_ptr);
            }
            count += 1;
        }
    }
    if count > 0 {
        let dropped = MSG_DROPPED.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            log::info!(
                "taa: [hud] {dropped} queued message(s) dropped (queue full)"
            );
        }
    }
    let io = sys::igGetIO_Nil();
    if io.is_null() {
        return;
    }
    let io = unsafe { &*io };
    WANT_MOUSE.store(io.WantCaptureMouse, Ordering::Relaxed);
    WANT_KEYBOARD.store(io.WantCaptureKeyboard, Ordering::Relaxed);
    WANT_TEXT.store(io.WantTextInput, Ordering::Relaxed);
}

unsafe fn install_wndproc(hwnd: *mut c_void) {
    if SUBCLASS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let cur = unsafe { GetWindowLongW(hwnd, GWL_WNDPROC) as *mut c_void };
    if cur.is_null() || cur == hud_wndproc as *mut c_void {
        return;
    }
    ORIG_WNDPROC.store(cur, Ordering::Relaxed);
    let prev =
        unsafe { SetWindowLongW(hwnd, GWL_WNDPROC, hud_wndproc as *mut c_void as i32) };
    if prev as *mut c_void == cur {
        SUBCLASS_ACTIVE.store(true, Ordering::Relaxed);
        log::info!("taa: [hud] subclassed {hwnd:p}, orig={cur:p}");
    } else {
        ORIG_WNDPROC.store(std::ptr::null_mut(), Ordering::Relaxed);
        log::info!(
            "taa: [hud] SetWindowLongW rejected ({prev:#x}); input passthrough"
        );
    }
}

fn remove_wndproc() {
    if !SUBCLASS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    SUBCLASS_ACTIVE.store(false, Ordering::Relaxed);
    let orig = ORIG_WNDPROC.load(Ordering::Relaxed);
    let hwnd = HUD_HWND.load(Ordering::Relaxed);
    if !hwnd.is_null() && !orig.is_null() {
        unsafe {
            SetWindowLongW(hwnd, GWL_WNDPROC, orig as i32);
        }
    }
    ORIG_WNDPROC.store(std::ptr::null_mut(), Ordering::Relaxed);
    WANT_MOUSE.store(false, Ordering::Relaxed);
    WANT_KEYBOARD.store(false, Ordering::Relaxed);
    WANT_TEXT.store(false, Ordering::Relaxed);
    log::info!("taa: [hud] window procedure restored");
}

// ---------------------------------------------------------------------------
// COM helpers: slot numbers come from taa.rs (verified against the SDK headers
// with tools/input/vtslot.py); hud.rs deliberately does not restate them.
// ---------------------------------------------------------------------------

unsafe fn ensure_hwnd(swapchain: *mut c_void) -> *mut c_void {
    let hwnd = HUD_HWND.load(Ordering::Relaxed);
    if !hwnd.is_null() {
        return hwnd;
    }
    // Fallback for a swapchain created before this build started watching, or one
    // whose creation path is not one of the two we hook.
    if swapchain.is_null() {
        if !NO_HWND_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!("taa: [hud] no window handle yet; HUD idle");
        }
        return std::ptr::null_mut();
    }
    let mut desc = unsafe { std::mem::zeroed::<ScDesc>() };
    let get_desc: unsafe extern "system" fn(*mut c_void, *mut ScDesc) -> i32 =
        std::mem::transmute(*taa::vt(swapchain).add(SC_GET_DESC));
    if get_desc(swapchain, &raw mut desc) != 0 || desc.output_window.is_null() {
        if !NO_HWND_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!("taa: [hud] swapchain carries no window handle; HUD idle");
        }
        return std::ptr::null_mut();
    }
    HUD_HWND.store(desc.output_window, Ordering::Relaxed);
    log::info!(
        "taa: [hud] window handle recovered from swapchain {:p}",
        desc.output_window
    );
    desc.output_window
}

/// `IDXGISwapChain::GetDevice`, `QueryInterface`'d to `ID3D11Device`. The Hud owns
/// the returned reference until teardown; called only when building, never per frame.
unsafe fn swapchain_device(swapchain: *mut c_void) -> Option<*mut c_void> {
    if swapchain.is_null() {
        return None;
    }
    let get_device: taa::GetDeviceFn =
        std::mem::transmute(*taa::vt(swapchain).add(taa::SC_GET_DEVICE));
    let mut dev: *mut c_void = std::ptr::null_mut();
    if get_device(swapchain, &taa::IID_ID3D11_DEVICE, &raw mut dev) != 0 || dev.is_null() {
        log::info!("taa: [hud] swapchain GetDevice failed; HUD disabled");
        return None;
    }
    Some(dev)
}

/// `ID3D11Device::GetImmediateContext` returns **void**: the only failure signal is a
/// null out-parameter. Declaring it HRESULT reads whatever the callee left in EAX —
/// taa.rs:553 records a session lost to exactly that.
unsafe fn dev_immediate_context(dev: *mut c_void) -> Option<*mut c_void> {
    let f: taa::GetImmediateContextFn =
        std::mem::transmute(*taa::vt(dev).add(taa::DEV_GET_IMMEDIATE_CONTEXT));
    let mut ctx: *mut c_void = std::ptr::null_mut();
    f(dev, &raw mut ctx);
    if ctx.is_null() {
        log::info!("taa: [hud] GetImmediateContext returned null; HUD disabled");
        return None;
    }
    Some(ctx)
}

/// Fetch the back buffer and its descriptor. The texture is an owned reference the
/// caller must release; the descriptor travels with it because the private surface
/// has to match the back buffer exactly.
unsafe fn back_buffer(swapchain: *mut c_void) -> Option<(*mut c_void, u32, u32, u32)> {
    let get_buffer: taa::GetBufferFn =
        std::mem::transmute(*taa::vt(swapchain).add(taa::SC_GET_BUFFER));
    let mut tex: *mut c_void = std::ptr::null_mut();
    if get_buffer(swapchain, 0, &taa::IID_ID3D11_TEXTURE2D, &raw mut tex) != 0 || tex.is_null() {
        return None;
    }
    let mut desc = std::mem::zeroed::<taa::Tex2DDesc>();
    // GetDesc also returns void; for a texture we just fetched there is no status to
    // check, and a zero extent is caught by the caller.
    let get_desc: taa::TexGetDescFn =
        std::mem::transmute(*taa::vt(tex).add(taa::TEX_GET_DESC));
    get_desc(tex, &raw mut desc);
    Some((tex, desc.width, desc.height, desc.format))
}

/// Create the private HUD surface and its view, or keep the existing pair when the
/// back buffer shape is unchanged. A resize or format change invalidates both —
/// `CopyResource` requires the two textures to match exactly.
unsafe fn ensure_target(hud: &mut Hud, w: u32, h: u32, fmt: u32) -> bool {
    if !hud.rtv.is_null() && hud.tex_w == w && hud.tex_h == h && hud.tex_fmt == fmt {
        return true;
    }
    if !hud.rtv.is_null() {
        taa::release(hud.rtv);
        hud.rtv = std::ptr::null_mut();
    }
    if !hud.tex.is_null() {
        taa::release(hud.tex);
        hud.tex = std::ptr::null_mut();
    }
    hud.tex_w = 0;
    hud.tex_h = 0;
    hud.tex_fmt = 0;

    let desc = taa::Tex2DDesc {
        width: w,
        height: h,
        mip_levels: 1,
        array_size: 1,
        // The back buffer's own format, not a chosen one: CopyResource refuses a
        // mismatch, and the view has to exist on whatever format the game presents in.
        format: fmt,
        sample_count: 1,
        sample_quality: 0,
        usage: 0, // D3D11_USAGE_DEFAULT
        bind_flags: taa::BIND_RENDER_TARGET,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let create_tex: unsafe extern "system" fn(
        *mut c_void,
        *const taa::Tex2DDesc,
        *const c_void,
        *mut *mut c_void,
    ) -> i32 = std::mem::transmute(*taa::vt(hud.dev).add(taa::DEV_CREATE_TEXTURE2D));
    let mut tex: *mut c_void = std::ptr::null_mut();
    let hr = create_tex(hud.dev, &raw const desc, std::ptr::null(), &raw mut tex);
    if hr != 0 || tex.is_null() {
        if !RTV_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "taa: [hud] CreateTexture2D failed hr={hr:#x} for {w}x{h} fmt={fmt}; HUD will stay dark"
            );
        }
        return false;
    }
    let create_rtv: taa::CreateRtvFn =
        std::mem::transmute(*taa::vt(hud.dev).add(taa::DEV_CREATE_RTV));
    let mut rtv: *mut c_void = std::ptr::null_mut();
    let hr = create_rtv(hud.dev, tex, std::ptr::null(), &raw mut rtv);
    if hr != 0 || rtv.is_null() {
        taa::release(tex);
        if !RTV_FAIL_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "taa: [hud] CreateRenderTargetView failed hr={hr:#x} on the HUD surface; HUD will stay dark"
            );
        }
        return false;
    }
    hud.tex = tex;
    hud.rtv = rtv;
    hud.tex_w = w;
    hud.tex_h = h;
    hud.tex_fmt = fmt;
    log::info!(
        "taa: [hud] private surface {w}x{h} fmt={fmt} tex={tex:p} rtv={rtv:p}"
    );
    true
}

struct SavedTargets {
    rt: [*mut c_void; 8],
    dsv: *mut c_void,
}

impl Drop for SavedTargets {
    fn drop(&mut self) {
        // OMGetRenderTargets hands back AddRef'd interfaces, so the save owns them.
        for p in &self.rt {
            unsafe { taa::release(*p) };
        }
        unsafe { taa::release(self.dsv) };
    }
}

/// `OMGetRenderTargets` returns **void** as well, so there is no status to check;
/// the eight saved slots are whatever the context held, null where it held nothing.
unsafe fn save_render_targets(dctx: *mut c_void) -> SavedTargets {
    let mut saved = SavedTargets {
        rt: [std::ptr::null_mut(); 8],
        dsv: std::ptr::null_mut(),
    };
    let get_rt: taa::GetOmRtFn =
        std::mem::transmute(*taa::vt(dctx).add(taa::CTX_OM_GET_RT));
    get_rt(dctx, 8, saved.rt.as_mut_ptr(), &raw mut saved.dsv);
    saved
}

unsafe fn bind_render_target(dctx: *mut c_void, rtv: *mut c_void) {
    let set_rt: taa::OmRtFn = std::mem::transmute(*taa::vt(dctx).add(taa::CTX_OM_RT));
    set_rt(dctx, 1, &raw const rtv, std::ptr::null_mut());
}

unsafe fn restore_render_targets(dctx: *mut c_void, saved: &SavedTargets) {
    let set_rt: taa::OmRtFn = std::mem::transmute(*taa::vt(dctx).add(taa::CTX_OM_RT));
    set_rt(dctx, 8, saved.rt.as_ptr(), saved.dsv);
}

fn panic_text(e: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "no message".to_string()
    }
}

// ---------------------------------------------------------------------------
// The UI.
//
// Tabbed layout (TAA, Post FX, Stats, Output, Logging, Startup) with an at-a-glance
// status strip above the tab bar so switching tabs never hides the readouts. Every
// control writes through `cfg` (which logs the change), so a captured log
// reconstructs the run. Row grammar: labels at `LABEL_COL`, controls to its right.
//
// Editable numeric fields keep their in-progress text in `UiState` (thread_local),
// not the `Hud`: `draw_panel` runs while `hud.ctx` is mutably borrowed and cannot
// also take `&mut Hud`.
// ---------------------------------------------------------------------------

/// SHOWDEPTH entries: the value goes into the reserved `gResolve.z` slot; the
/// `taa_resolve.hlsl` branches are selected descending, so 5 is tested first there.
const SHOWDEPTH_MODES: [&str; 6] = [
    "off",
    "raw depth (grayscale)",
    "reprojection validity mask",
    "history feedback pulse",
    "linearised depth",
    "rejection reason map",
];

#[derive(Default)]
struct UiState {
    loaded: bool,
    showdepth: usize,
    log_budget: i32,
    posw: f32,
    cursor_scale: f32,
    /// The separate frame-time window's open state (its close button writes it
    /// back; the Stats tab checkbox mirrors it).
    perf_win: bool,
    page: HudPage,
}

/// Samples kept in the frame-time ring — ~4 s of history at 60 fps.
const FT_RING_LEN: usize = 240;

#[derive(Default)]
struct FrameTimes {
    swapchain: usize,
    last: Option<Instant>,
    samples: VecDeque<f32>,
}

impl FrameTimes {
    fn record(&mut self, swapchain: *mut c_void, now: Instant) {
        if self.swapchain != swapchain as usize {
            self.swapchain = swapchain as usize;
            self.samples.clear();
            self.last = None;
        }
        let Some(previous) = self.last.replace(now) else { return; };
        if self.samples.len() == FT_RING_LEN {
            self.samples.pop_front();
        }
        self.samples.push_back(now.duration_since(previous).as_secs_f32() * 1000.0);
    }
}

thread_local! {
    static FRAME_TIMES: RefCell<FrameTimes> = RefCell::new(FrameTimes::default());
}

thread_local! {
    // Written out rather than `UiState::default()`: a `const` block cannot call a
    // non-const associated function; seeded fields are filled on first use anyway.
    static UI_STATE: RefCell<UiState> = const {
        RefCell::new(UiState {
            loaded: false,
            showdepth: 0,
            log_budget: 0,
            posw: 0.0,
            cursor_scale: 1.0,
            perf_win: true,
            page: HudPage::AntiAliasing,
        })
    };
}

/// Run `f` against the UI's editable state, seeding it from cfg the first time.
#[allow(clippy::cast_sign_loss)]  // showdepth is a small non-negative config float, bounded by clamp(0, 5)
#[allow(clippy::cast_possible_wrap)]  // bounded config values fit comfortably in i32
#[allow(clippy::cast_possible_truncation)]  // showdepth is an integral mode stored as f32
fn with_ui<R>(f: impl FnOnce(&mut UiState) -> R) -> R {
    UI_STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.loaded {
            s.loaded = true;
            s.showdepth = (cfg::showdepth() as i32).clamp(0, 5) as usize;
            s.log_budget = cfg::log_budget() as i32;
            s.posw = cfg::pos_w_tol();
        }
        f(&mut s)
    })
}

// ---------------------------------------------------------------------------
// Design tokens and row grammar.
// ---------------------------------------------------------------------------

/// The control column starts here; labels live to its left.
const LABEL_COL: f32 = 193.0;

const OK: [f32; 4] = [0.35, 0.85, 0.5, 1.0];
const WARN: [f32; 4] = [1.0, 0.75, 0.3, 1.0];
const BAD: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const DIM: [f32; 4] = [0.60, 0.67, 0.73, 1.0];
const TEXT: [f32; 4] = [0.91, 0.94, 0.96, 1.0];
const ACCENT: [f32; 4] = [0.46, 0.86, 0.78, 1.0];
const PANEL: [f32; 4] = [0.068, 0.089, 0.111, 1.0];
const CARD: [f32; 4] = [0.090, 0.117, 0.142, 1.0];

/// Label in the left column, control in the right one.
fn row<R>(ui: &Ui, label: &str, control: impl FnOnce() -> R) -> R {
    ui.align_text_to_frame_padding();
    ui.text(label);
    ui.same_line_with_pos(LABEL_COL);
    ui.set_next_item_width(-1.0);
    control()
}

/// A readout row: dim key, coloured value, same columns as the control rows.
fn stat(ui: &Ui, key: &str, value: impl AsRef<str>, color: [f32; 4]) {
    ui.text_colored(DIM, key);
    ui.same_line_with_pos(LABEL_COL);
    ui.text_colored(color, value.as_ref());
}

/// Group header with the accent colour and a rule under it.
fn section(ui: &Ui, title: &str) {
    ui.spacing();
    ui.text_colored(ACCENT, title);
    ui.separator();
}

/// Hover help for a knob whose name alone does not say what it does.
fn tip(ui: &Ui, text: &str) {
    if ui.is_item_hovered() {
        ui.tooltip_text(text);
    }
}

/// Thousands separators, read-side only: Rust's format strings have no `{:,}`.
fn grouped<T: std::fmt::Display>(n: T) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum HudPage {
    #[default]
    AntiAliasing,
    PostFx,
    Diagnostics,
    Performance,
    Advanced,
}

impl HudPage {
    const ALL: [Self; 5] = [Self::AntiAliasing, Self::PostFx, Self::Diagnostics, Self::Performance, Self::Advanced];

    fn name(self) -> &'static str {
        match self {
            Self::AntiAliasing => "Anti-aliasing",
            Self::PostFx => "Post FX",
            Self::Diagnostics => "Diagnostics",
            Self::Performance => "Performance",
            Self::Advanced => "Advanced",
        }
    }
}

/// Compact render status that stays visible while navigating or scrolling.
fn status_strip(ui: &Ui) {
    let (bw, bh) = taa::back_size();
    let (resolve, color) = if !cfg::taa_enabled() {
        ("Off", DIM)
    } else if taa::runtime_paused() {
        ("Paused", WARN)
    } else if taa::history_valid() {
        ("Active", OK)
    } else {
        ("Building history", WARN)
    };
    let depth_live = taa::depth_mode_name() == "published";
    let width = (ui.content_region_avail_width() - 20.0) / 3.0;
    let _card = ui.push_style_color(StyleColor::ChildBg, CARD);
    for (index, (label, value, accent)) in [
        ("TAA", resolve.to_owned(), color),
        ("Render size", if bw == 0 || bh == 0 { "Waiting".into() } else { format!("{bw} x {bh}") }, TEXT),
        ("Depth", if depth_live { "Published".into() } else { "Unavailable".into() },
         if depth_live { TEXT } else { WARN }),
    ].into_iter().enumerate() {
        if index > 0 { ui.same_line(); }
        ui.child_window(label).size([width, 66.0])
            .child_flags(ChildFlags::ALWAYS_USE_WINDOW_PADDING)
            .flags(WindowFlags::NO_SCROLLBAR)
            .build(ui, || {
                ui.with_font_and_size(None, 12.0, || ui.text_colored(DIM, label));
                ui.text_colored(accent, value);
            });
    }
}

fn draw_panel(ui: &Ui) {
    let [width, height] = ui.io().display_size();
    let max_width = (width - 42.0).max(490.0);
    let max_height = (height - 42.0).max(370.0);
    ui.window("Far Cry 3 TAA")
        .size([660.0f32.min(max_width), 550.0f32.min(max_height)], Condition::FirstUseEver)
        .position([22.0, 24.0], Condition::FirstUseEver)
        .size_constraints([490.0, 370.0], [max_width, max_height])
        .flags(WindowFlags::NO_SCROLLBAR)
        .build(|| {
            status_strip(ui);
            let page_height = (ui.content_region_avail_height() - 34.0).max(130.0);
            let mut page = with_ui(|state| state.page);
            ui.child_window("navigation").size([138.0, page_height])
                .child_flags(ChildFlags::ALWAYS_USE_WINDOW_PADDING)
                .flags(WindowFlags::NO_SCROLLBAR)
                .build(ui, || {
                    for item in HudPage::ALL {
                        let _accent = (item == page).then(|| ui.push_style_color(StyleColor::Text, ACCENT));
                        if ui.selectable_config(item.name()).selected(item == page).size([0.0, 29.0]).build() {
                            page = item;
                        }
                    }
                });
            with_ui(|state| state.page = page);
            ui.same_line();
            ui.child_window(page.name()).size([0.0, page_height])
                .child_flags(ChildFlags::ALWAYS_USE_WINDOW_PADDING)
                .build(ui, || {
                    ui.with_font_and_size(None, 23.0, || ui.text(page.name()));
                    match page {
                        HudPage::AntiAliasing => taa_section(ui),
                        HudPage::PostFx => post_fx_section(ui),
                        HudPage::Diagnostics => diagnostics_section(ui),
                        HudPage::Performance => stats_section(ui),
                        HudPage::Advanced => advanced_section(ui),
                    }
                });
            ui.separator();
            ui.text_colored(DIM, "Home  Close settings    /    F9  Pause TAA");
        });
}

/// The frame-time graph lives in its own top-level window (movable/resizable, ImGui
/// defaults), a sibling of the main panel; the Stats tab checkbox mirrors its close
/// button.
fn draw_perf_window(ui: &Ui) {
    let mut open = with_ui(|s| s.perf_win);
    if !open {
        return;
    }
    let samples: Vec<_> = FRAME_TIMES.with(|times| times.borrow().samples.iter().copied().collect());
    ui.window("Frame time")
        .opened(&mut open)
        .size([465.0, 204.0], Condition::FirstUseEver)
        .position([(ui.io().display_size()[0] - 489.0).max(12.0), 24.0], Condition::FirstUseEver)
        .build(|| {
            let Some(&last) = samples.last() else {
                ui.text("Waiting for presents");
                return;
            };
            const BUDGET: f32 = 1000.0 / 60.0;
            let mut sorted = samples.clone();
            sorted.sort_unstable_by(f32::total_cmp);
            let p95 = sorted[(sorted.len() * 95).div_ceil(100) - 1];
            let peak = sorted[sorted.len() - 1];
            let avg = samples.iter().sum::<f32>() / samples.len() as f32;
            ui.text_colored(if last > BUDGET { WARN } else { OK }, format!("{last:.2} ms now"));
            ui.same_line();
            ui.text_colored(TEXT, format!("{:.0} fps avg", 1000.0 / avg.max(0.001)));

            let [x, y] = ui.cursor_screen_pos();
            let width = ui.content_region_avail_width().max(80.0);
            let height = 91.0;
            let left = x + 65.0;
            let right = x + width - 4.0;
            let ceiling = ((p95 / BUDGET).ceil() + 1.0).clamp(2.0, 8.0) * BUDGET;
            let graph_y = |ms: f32| y + height - ms.min(ceiling) / ceiling * height;
            let graph_x = |i: usize| right - (samples.len() - i - 1) as f32
                * (right - left) / (FT_RING_LEN - 1) as f32;
            let draw = ui.get_window_draw_list();
            draw.add_rect([x, y], [x + width, y + height], [0.07, 0.08, 0.10, 1.0]).filled(true).build();
            draw.add_text([x + 4.0, y + 2.0], DIM, format!("{ceiling:.0} ms"));
            draw.add_line([left, graph_y(BUDGET)], [right, graph_y(BUDGET)], WARN).build();
            draw.add_text([x + 4.0, graph_y(BUDGET) - 5.0], WARN, "16.67 ms");
            for (i, pair) in samples.windows(2).enumerate() {
                let color = if pair[1] > BUDGET { WARN } else { OK };
                draw.add_line([graph_x(i), graph_y(pair[0])], [graph_x(i + 1), graph_y(pair[1])], color).build();
            }
            drop(draw);
            ui.dummy([width, height]);
            let mouse = ui.mouse_pos();
            if ui.is_item_hovered() && mouse[0] >= graph_x(0) {
                let fraction = (mouse[0] - graph_x(0)) / (right - graph_x(0)).max(1.0);
                let index = (fraction.clamp(0.0, 1.0) * (samples.len() - 1) as f32).round() as usize;
                ui.tooltip_text(format!("{:.2} ms | {} frames ago", samples[index], samples.len() - index - 1));
            }
            ui.text_colored(DIM, format!("Avg {avg:.2}   P95 {p95:.2}   Peak {peak:.2} ms   |   {} frames", samples.len()));
        });
    with_ui(|s| s.perf_win = open);
}

/// The detailed readouts: resolve health, camera and patch counters with
/// thousands separators, pointer position, and the per-stage microsecond line.
fn stats_section(ui: &Ui) {
    let (bw, bh) = taa::back_size();
    let (notes, decoded) = camera::stats();
    let (patched, rejected) = camera::patch_stats();
    let stale = taa::camera_stale();
    let valid = taa::history_valid();

    let mut perf_win = with_ui(|s| s.perf_win);
    if ui.checkbox("Show frame-time graph", &mut perf_win) {
        with_ui(|s| s.perf_win = perf_win);
    }
    section(ui, "Frame stages");
    stat(ui, "TAA", format!("{} us", thunks::stage_taa_us()), TEXT);
    stat(ui, "Settings overlay", format!("{} us", thunks::stage_hud_us()), TEXT);
    stat(ui, "Present", format!("{} us", thunks::stage_present_us()), TEXT);

    section(ui, "Resolve counters");
    stat(ui, "Resolve count", format!("#{}", taa::resolve_count()), TEXT);
    stat(ui, "Depth source", taa::depth_mode_name(), OK);
    stat(ui, "Back buffer", format!("{}x{}", bw, bh), TEXT);

    section(ui, "Camera and patches");
    stat(ui, "Camera decoded", grouped(decoded), TEXT);
    stat(ui, "Camera notes", grouped(notes), TEXT);
    stat(
        ui,
        "Patches",
        format!("{} patched / {} rejected", grouped(patched), grouped(rejected)),
        TEXT,
    );
    stat(
        ui,
        "History valid",
        if valid { "yes" } else { "no" },
        if valid { OK } else { WARN },
    );
    stat(
        ui,
        "Camera stale",
        if stale { "yes (not reprojecting)" } else { "no" },
        if stale { WARN } else { OK },
    );

    // Where ImGui thinks the pointer is: the game reads the mouse through DirectInput
    // as well as window messages, so this is the only way to tell whether the arrow
    // tracks the real pointer or is parked at a stale coordinate.
    let io_ptr = unsafe { sys::igGetIO_Nil() };
    if !io_ptr.is_null() {
        let io = unsafe { &*io_ptr };
        stat(
            ui,
            "Mouse",
            format!("{:.0},{:.0}", io.MousePos.x, io.MousePos.y),
            DIM,
        );
    }

}

// ---------------------------------------------------------------------------
// TAA
// ---------------------------------------------------------------------------

const JPAT_MODES: [&str; 2] = ["Rook 2 x 2", "Halton (2,3)"];

fn post_fx_section(ui: &Ui) {
    const EFFECTS: [(&str, &str); 4] = [
        ("Motion blur", "The game's own motion blur effect."),
        ("Gameplay DoF", "Depth of field during gameplay."),
        ("Cinematic DoF", "Depth of field during cutscenes."),
        ("FXAA", "The game's built-in post-process anti-aliasing."),
    ];
    const CHOICES: [&str; 3] = ["Game preset", "Off", "On"];
    section(ui, "Game effects");
    for (i, (label, help)) in EFFECTS.into_iter().enumerate() {
        let mode = if i == 3 { Some(crate::game::gamepatch::fxaa_mode()) } else { crate::game::gamepatch::post_fx_mode(i) };
        row(ui, label, || {
            let Some(mut selected) = mode else {
                ui.text_colored(WARN, "Unavailable");
                return;
            };
            if ui.combo_simple_string(format!("##{label}"), &mut selected, &CHOICES) {
                if i == 3 {
                    crate::game::gamepatch::set_fxaa_mode(selected);
                } else {
                    unsafe { crate::game::gamepatch::set_post_fx_mode(i, selected) };
                }
            }
        });
        tip(ui, help);
    }
}

fn taa_section(ui: &Ui) {
    section(ui, "Resolve preset");
    if crate::resolve::motion_grid::requested() {
        const MODES: [(&str, &str); 3] = [
            ("Adaptive", "Smooth settled edges and adapt history during motion."),
            ("Prefer motion clarity", "Use depth-checked motion history even when the camera is still."),
            ("Off", "Disable temporal anti-aliasing and projection jitter."),
        ];
        let current = if !cfg::taa_enabled() {
            Some(2)
        } else if cfg::cyclic() {
            None
        } else {
            Some(usize::from(cfg::motion_clarity()))
        };
        let inline_presets = ui.content_region_avail_width() >= 416.0;
        for (index, (label, description)) in MODES.into_iter().enumerate() {
            if index > 0 && inline_presets { ui.same_line(); }
            if ui.radio_button(label, current == Some(index)) && current != Some(index) {
                if index != 2 {
                    if cfg::cyclic() {
                        cfg::set_cyclic(false);
                    }
                    cfg::set_motion_clarity(index == 1);
                }
                taa::request_history_clear();
                cfg::set_taa_enabled(index != 2);
            }
            tip(ui, description);
        }
        if current.is_none() {
            ui.text_colored(WARN, "Cyclic raw-frame override is active.");
        } else if cfg::taa_enabled() && (!cfg::jitter() || cfg::jitter_pattern() != cfg::JPAT_ROOK) {
            let _color = ui.push_style_color(StyleColor::Text, WARN);
            ui.text_wrapped("Using the standard resolve. Motion Grid requires Rook jitter.");
        }
    } else {
        let mut enabled = cfg::taa_enabled();
        if ui.checkbox("Enable resolve", &mut enabled) {
            taa::request_history_clear();
            cfg::set_taa_enabled(enabled);
        }
        tip(ui, "Disable the resolve and projection jitter.");
    }

    // Read from the resolve, not from cfg: the pause is runtime state the F9 poll also
    // writes, and the checkbox has to show whatever it is now.
    let mut paused = taa::runtime_paused();
    if ui.checkbox("Pause TAA", &mut paused) {
        let _ = taa::toggle_runtime();
    }
    tip(ui, "F9 also pauses or resumes the resolve.");

    section(ui, "Sampling");
    if cfg::taa_enabled() {
        let mut jitter = cfg::jitter();
        if ui.checkbox("Jitter", &mut jitter) {
            cfg::set_jitter(jitter);
        }
        tip(ui, "Per-frame sample jitter that drives the TAA history.");
    } else {
        ui.text_colored(DIM, "Projection jitter is inactive while TAA is Off.");
    }

    if crate::resolve::motion_grid::requested() {
        let mut mask = cfg::weapon_mask();
        if ui.checkbox("Protect weapon and arms", &mut mask) {
            cfg::set_weapon_mask(mask);
        }
        tip(ui, "Motion Grid uses current color within 1.5 world units and rejects older samples in this range. Nearby scenery can also fall inside the mask.");
        // The mask only does work inside the resolve: while TAA is Off the toggle stays
        // visible but is flagged inactive (the same indication the jitter control gives).
        if !cfg::taa_enabled() {
            ui.text_colored(DIM, "Weapon and arm protection is inactive while TAA is Off.");
        }
    }

    // Index into JPAT_MODES, which is ordered JPAT_ROOK=0, JPAT_HALTON=1.
    let mut jpat = cfg::jitter_pattern() as usize;
    row(ui, "Jitter pattern", || {
        if ui.combo_simple_string("##jitter_pattern", &mut jpat, &JPAT_MODES) {
            cfg::set_jitter_pattern(u32::try_from(jpat).unwrap_or(cfg::JPAT_ROOK));
        }
    });
    tip(ui, "Sub-pixel sample pattern: the rook 2x2 grid, or a Halton(2,3) sequence spanning one pixel. Switching mid-run costs one frame of offset mismatch while the patcher and the resolve catch up.");

    let mut stable_current = cfg::stable_current();
    if ui.checkbox("Stable current reconstruction (experimental)", &mut stable_current) {
        cfg::set_stable_current(stable_current);
    }
    tip(ui, "Reconstruct current color on a stable grid. Requires Halton and camera/depth; object or foliage vector replay takes priority.");
    if stable_current && (!cfg::taa_enabled() || cfg::jitter_pattern() != cfg::JPAT_HALTON) {
        ui.text_colored(DIM, "Inactive unless TAA and Halton jitter are enabled.");
    }

    section(ui, "Image detail");
    let mut sharpen = cfg::sharpen();
    if ui.checkbox("Sharpen resolved image", &mut sharpen) {
        cfg::set_sharpen(sharpen);
    }
    if sharpen {
        let mut amount = cfg::sharpen_amount();
        row(ui, "Sharpen amount", || {
            if ui.slider_f32("##sharpen_amount", &mut amount, 0.0, 1.0) {
                cfg::set_sharpen_amount(amount);
            }
        });
        tip(ui, "Higher values can make temporal noise more visible.");
    }

    section(ui, "Foliage wind vectors");
    let mut foliage = cfg::foliage_vectors();
    if ui.checkbox("Enable foliage wind vectors", &mut foliage) { cfg::set_foliage_vectors(foliage); }
    tip(ui, "Uses traced wind-foliage draws for depth-checked history with Halton jitter at the game's current resolution.");
    if foliage && !crate::vectors::foliage_vectors::enabled() {
        ui.text_colored(WARN, "Requires active Halton jitter and normal resolve output.");
    } else if foliage && crate::vectors::foliage_vectors::history_bound() {
        ui.text_colored(OK, "Foliage history active");
    } else if foliage {
        ui.text_colored(DIM, "Waiting for a matching foliage draw and fresh depth.");
    }

    section(ui, "Auto NPC vectors");
    let mut autonpc = cfg::auto_npc_vectors();
    if ui.checkbox("Enable auto NPC vectors", &mut autonpc) { cfg::set_auto_npc_vectors(autonpc); }
    tip(ui, "Replays verified opaque NPC skin/cloth draws as world motion vectors against the 1440p G-buffer history.");
    if autonpc && !crate::vectors::object_vector_rules::automatic_npc() {
        ui.text_colored(WARN, "Inactive while a fan/object rule profile is selected.");
    }

}

fn advanced_section(ui: &Ui) {
    let flags = TreeNodeFlags::empty();
    if ui.collapsing_header("Resolve tuning", TreeNodeFlags::DEFAULT_OPEN) {
        resolve_tuning(ui);
    }
    if ui.collapsing_header("Camera decode", flags) {
        camera_controls(ui);
    }
    if ui.collapsing_header("Cursor", flags) {
        cursor_controls(ui);
    }
    if ui.collapsing_header("Logging", flags) {
        logging_section(ui);
    }
    if ui.collapsing_header("Startup options", flags) {
        startup_section(ui);
    }
}

fn resolve_tuning(ui: &Ui) {
    let mut hw = cfg::history_weight();
    row(ui, "History weight", || {
        if ui.slider_f32("##history_weight", &mut hw, 0.0, 1.0) {
            cfg::set_history_weight(hw);
        }
    });
    tip(ui, "Previous-frame blend in the standard resolve. Motion Grid and Cyclic Raw use a frame ring.");

    let mut dt = cfg::depth_threshold();
    row(ui, "Depth-reject threshold", || {
        if ui.slider_f32("##depth_threshold", &mut dt, 0.0, 1.0) {
            cfg::set_depth_threshold(dt);
        }
    });
    tip(ui, "Applies to the standard resolve. Motion Grid checks each history sample separately.");

    let mut cyclic = cfg::cyclic();
    if ui.checkbox("Cyclic raw-frame ring", &mut cyclic) {
        cfg::set_cyclic(cyclic);
    }
    tip(ui, "Average a ring of raw frames for comparison.");
    let mut force = cfg::force_accept();
    if ui.checkbox("Force accept phase history", &mut force) {
        cfg::set_force_accept(force);
    }
    tip(ui, "Bypass the phase-repeat history check when Motion Grid's static path is active.");

    let mut skygeom = cfg::skygeom();
    row(ui, "Sky-onto-geometry", || {
        if ui.slider_f32("##skygeom", &mut skygeom, 0.0, 1.0) {
            cfg::set_skygeom(skygeom);
        }
    });
    tip(ui, "Relax the sky-history guard: 0 keeps sky taps on earlier sky, 1 lets sky history land on geometry.");
}

fn camera_controls(ui: &Ui) {
    let mut cam = cfg::cam_watch();
    if ui.checkbox("Decode camera uploads", &mut cam) {
        cfg::set_cam_watch(cam);
    }
    tip(ui, "Log camera matrix uploads to the proxy log.");

    let mut posw = with_ui(|s| s.posw);
    row(ui, "Position-W tolerance", || {
        if ui.input_float("##pos_w_tol", &mut posw) {
            cfg::set_pos_w_tol(posw);
        }
    });
    with_ui(|s| s.posw = posw);
    tip(ui, "Camera decode: accepted tolerance on the position-W coordinate.");
}

// ---------------------------------------------------------------------------
// Display diagnostics and cursor settings.
// ---------------------------------------------------------------------------

fn cursor_controls(ui: &Ui) {
    let mut soft = SOFT_CURSOR.load(Ordering::Relaxed);
    if ui.checkbox("Software cursor", &mut soft) {
        SOFT_CURSOR.store(soft, Ordering::Relaxed);
    }
    tip(ui, "Draw ImGui's own cursor instead of letting the game hide it.");
    if soft {
        // ImGui multiplies this by the viewport DPI scale, so the right number depends
        // on the desktop's scaling and on the resolution — dial it rather than fix it.
        let mut scale = with_ui(|s| s.cursor_scale);
        row(ui, "Cursor scale", || {
            if ui.slider_f32("##cursor_scale", &mut scale, 0.4, 3.0) {
                with_ui(|s| s.cursor_scale = scale);
            }
        });
    }

}

#[allow(clippy::cast_precision_loss)]  // showdepth is a small bounded config float
fn diagnostics_section(ui: &Ui) {
    section(ui, "Camera view");
    if let Some(cam) = camera::hud_snapshot() {
        stat(ui, "Camera XYZ", format!("{:.2}, {:.2}, {:.2}", cam.pos[0], cam.pos[1], cam.pos[2]), TEXT);
        // FC3's world is Z-up. Derive angles from the rendered world-to-view
        // basis; these are view angles, not the player's look-controller values.
        let horizontal = cam.r[2][0].hypot(cam.r[2][1]);
        if horizontal > 1.0e-4 {
            let yaw = cam.r[2][0].atan2(-cam.r[2][1]).to_degrees();
            let pitch = (-cam.r[2][2]).atan2(horizontal).to_degrees();
            let roll = cam.r[0][2].atan2(cam.r[1][2]).to_degrees();
            stat(ui, "Yaw / pitch / roll", format!("{yaw:.1} / {pitch:.1} / {roll:.1} deg"), TEXT);
        } else {
            stat(ui, "Yaw / pitch / roll", "Undefined at vertical view", WARN);
        }
        ui.text_colored(DIM, "Last decoded view; XYZ is camera position.");
    } else {
        stat(ui, "Camera", "Waiting for a decoded view", DIM);
    }

    section(ui, "Motion vectors");
    let mut motion = cfg::motion_debug() as usize;
    row(ui, "Motion debug view", || {
        if ui.combo_simple_string("##motion_debug", &mut motion, &["Off", "Vectors", "Source", "History"]) {
            cfg::set_motion_debug(motion as u32);
            if motion != 0 {
                cfg::set_showdepth(0.0);
                with_ui(|s| s.showdepth = 0);
            }
        }
    });
    match motion {
        1 => ui.text_wrapped("Hue shows direction toward the previous sample. Brightness reaches full at 8 pixels. Gray is zero motion; dark means no vector."),
        2 => ui.text_wrapped("Blue: camera | Green: foliage | Orange: tracked objects (fan/NPC) | Cyan: estimate | Purple: weapon probe | Gray: fixed grid, jitter, or mask"),
        3 => ui.text_wrapped("Green: history used | Red: current frame only | Amber: protected foreground | Purple: weapon probe only | Dark: unavailable"),
        _ => {}
    }

    let mut motionvec = cfg::motion_vector();
    if ui.checkbox("Object motion vectors", &mut motionvec) {
        cfg::set_motion_vector(motionvec);
    }
    tip(ui, "Search a window of the history frame per pixel that camera-only reprojection misses, supplying independent object motion.");
    if motionvec {
        let mut radius = cfg::motion_radius();
        row(ui, "Search radius", || {
            if ui.slider_f32("##mv_radius", &mut radius, cfg::MIN_MVRAD, cfg::MAX_MVRAD) {
                cfg::set_motion_radius(radius);
            }
        });
        tip(ui, "History search window radius in pixels; 3 is a 7x7 window.");
    }

    section(ui, "Depth and rejection");
    let mut sd = with_ui(|s| s.showdepth);
    row(ui, "Depth view", || {
        if ui.combo_simple_string("##showdepth", &mut sd, &SHOWDEPTH_MODES) {
            cfg::set_showdepth(sd as f32);
            if sd != 0 { cfg::set_motion_debug(0); }
        }
    });
    with_ui(|s| s.showdepth = sd);
    tip(ui, "Selects which debug view the resolve shader draws.");
    if sd == 4 {
        let mut range = cfg::depth_debug_range();
        row(ui, "White at (world units)", || {
            if ui.slider_f32("##depth_debug_range", &mut range, cfg::MIN_DEPTH_DEBUG_RANGE,
                             cfg::MAX_DEPTH_DEBUG_RANGE) {
                cfg::set_depth_debug_range(range);
            }
        });
        tip(ui, "Lower the range for interiors. More distant geometry is white.");
    }
    // Mode 3 replaces the reprojection and history path entirely, so a run with it
    // set says nothing about TAA working.
    if sd == 3 {
        ui.text_colored(
            BAD,
            "WARNING: feedback pulse bypasses reprojection and history."
        );
        ui.text_colored(
            BAD,
            "Jitter and blending observed in this mode are not the real path."
        );
    }

    section(ui, "Trials and validation");
    let mut static_edge = cfg::static_edge_trial();
    if ui.checkbox("Static-edge trial", &mut static_edge) {
        cfg::set_static_edge_trial(static_edge);
    }
    tip(ui, "Motion Grid diagnostic trial for static-path edge handling.");

    let mut motion_edge = cfg::motion_edge_coverage();
    if ui.checkbox("Motion-edge coverage", &mut motion_edge) {
        cfg::set_motion_edge_coverage(motion_edge);
    }
    tip(ui, "Motion Grid diagnostic: mark motion-edge coverage in the resolve.");

    let mut validate = cfg::validation();
    if ui.checkbox("Depth validation (stage 6)", &mut validate) {
        cfg::set_validation(validate);
    }
    tip(ui, "Stage-6 async depth validation (staging ring + event queries, Present-time ingestion).");

    let mut vsample = cfg::vsample();
    if ui.checkbox("Sample validation (contract R)", &mut vsample) {
        cfg::set_vsample(vsample);
    }
    tip(ui, "Contract-R sample validation; fail-closed while the issuance gate is unresolved.");
}

// ---------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------

#[allow(clippy::cast_sign_loss)]  // max(0) guarantees non-negative; bounded budget value
fn logging_section(ui: &Ui) {
    section(ui, "Diagnostics");
    let mut diag = cfg::diag();
    if ui.checkbox("Diagnostics (ml/probe/discovery logs)", &mut diag) {
        cfg::set_diag_enabled(diag);
    }
    tip(ui, "Enables the ml/probe/discovery log lines; off keeps them silent.");

    let mut ring = cfg::ring_log();
    if ui.checkbox("Ring phase logging ([mg] ring)", &mut ring) {
        cfg::set_ring_log(ring);
    }
    tip(ui, "§14 diagnostic: once per second, log the Motion Grid window shots' jitter phases to expose ring misalignment.");
    ui.text_colored(
        DIM,
        "Off: no lifecycle scans or discovery lines; functional paths unchanged."
    );

    section(ui, "Line budget");
    let mut lb = with_ui(|s| s.log_budget);
    row(ui, "Log line budget", || {
        if ui.input_int("##log_budget", &mut lb) {
            // The setter re-opens the line counter itself (it bumps the counter
            // generation), so a fresh ceiling is also a fresh capture.
            cfg::set_log_budget(lb.max(0) as u32);
        }
    });
    with_ui(|s| s.log_budget = lb);
    tip(ui, "Ceiling on proxy log lines for this run; raising it reopens the counter.");

    let lines = crate::log_lines();
    let budget = cfg::log_budget();
    stat(ui, "Captured", format!("{} / {}", grouped(lines), grouped(budget)), TEXT);
    if crate::log_exhausted() {
        ui.text_colored(
            BAD,
            "BUDGET EXHAUSTED: the log is now silent by design."
        );
    }
}

// ---------------------------------------------------------------------------
// Startup-only configuration
// ---------------------------------------------------------------------------

fn startup_section(ui: &Ui) {
    ui.text_colored(
        DIM,
        "Hooks are installed once, at load. These cannot change at runtime."
    );
    stat(
        ui,
        "NOHOOKS",
        if cfg::nohooks() { "on" } else { "off" },
        TEXT,
    );
    let skip = cfg::skip_hooks_list();
    stat(
        ui,
        "SKIP_HOOKS",
        if skip.is_empty() { "(none)" } else { &skip },
        TEXT,
    );
    stat(
        ui,
        "HUDTEST",
        if cfg::hudtest() { "on" } else { "off" },
        TEXT,
    );
    ui.text_colored(
        DIM,
        "Change any of these by relaunching with the environment set."
    );
}

// ---------------------------------------------------------------------------
// The key-poll thread: Home toggles the HUD, F9 pauses the resolve. Both are
// edge-triggered off `GetAsyncKeyState` — the same raw-input path the game uses, so
// an injected keypress registers here too.
// ---------------------------------------------------------------------------

const HUD_VK: i32 = 0x24; // VK_HOME
const TOGGLE_VK: i32 = 0x78; // VK_F9
const CONSOLE_VK: i32 = 0xC0; // VK_OEM_3 — backtick: FC3's own console key, inert in retail (docs/FCXCONSOLE.md)

#[link(name = "kernel32")]
extern "system" {
    fn Sleep(dw_ms: u32);
}

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn GetForegroundWindow() -> *mut c_void;
}

/// True when the game window owns the foreground. `GetAsyncKeyState` is global,
/// so without this gate a backtick typed in another app (e.g. a chat code
/// fence) would toggle the console while the game is out of focus.
fn game_foreground() -> bool {
    let hwnd = HUD_HWND.load(Ordering::Relaxed);
    !hwnd.is_null() && unsafe { GetForegroundWindow() } == hwnd
}

#[allow(clippy::cast_sign_loss)]  // i16->u16 is a deliberate bit reinterpretation of the Win32 pressed bit (0x8000)
pub fn spawn_key_thread() {
    std::thread::spawn(|| {
        // FC3_TAA_HUDTEST: force the HUD open at load, for unattended captures.
        test_force_open();

        let mut was_down = false;
        let mut was_toggled = false;
        let mut was_console = false;
        loop {
            // Home opens and closes the HUD. The single proxy image owns Present,
            // and therefore the HUD, so one poller is enough.
            let pressed = (unsafe { GetAsyncKeyState(HUD_VK) } as u16 & 0x8000) != 0;
            if pressed && !was_down && game_foreground() {
                toggle();
            }
            was_down = pressed;

            // Backtick opens and closes the proxy console (console.rs). FC3's own
            // console is gated off in retail, so the key is free for the mod; the
            // game's keyboard reader is patched while the session is up, so the
            // press cannot reach it either way.
            let con = (unsafe { GetAsyncKeyState(CONSOLE_VK) } as u16 & 0x8000) != 0;
            // Gate on the startup latch (FC3_TAA_CONSOLE=1) and on foreground: a
            // backtick pressed while another app has focus (chat, editor) must not
            // open/close the console, and the console is absent unless enabled.
            if con && !was_console && game_foreground() && cfg::console_enabled() {
                console::toggle();
            }
            was_console = con;

            // F9 toggles the resolve at runtime. Same polling as Home. The pause is
            // shared, so a press has to be counted once.
            let tog = (unsafe { GetAsyncKeyState(TOGGLE_VK) } as u16 & 0x8000) != 0;
            if tog && !was_toggled {
                taa::toggle_runtime();
            }
            was_toggled = tog;

            unsafe { Sleep(20) };
        }
    });
}

// ---------------------------------------------------------------------------
// Unit tests: pure — no cfg section access, no ImGui.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_lists_have_the_pinned_lengths() {
        assert_eq!(SHOWDEPTH_MODES.len(), 6);
    }
}
