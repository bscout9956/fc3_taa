//! Dear `ImGui` control HUD.
//!
//! Renders over the resolved back buffer inside `thunk_present`. The single proxy
//! image owns Present and the TAA resolve, so that is the only place the HUD can
//! draw and the only place the F10 hotkey is polled.
//!
//! Threading. Everything Dear `ImGui` owns lives on the Present thread, in a
//! `thread_local`. The game's window procedure is *not* known to run there, so the
//! subclassed `WndProc` never calls into `ImGui`: it queues the message and the Present
//! thread feeds the queue. The `WndProc` decides whether to swallow a message from
//! three atomics the Present thread publishes after draining, which costs one frame
//! of input latency and removes any chance of two threads touching `ImGui` state.
//!
//! Lifecycle, all of it on the Present thread:
//!   * `toggle()` flips `HUD_VISIBLE` from the key thread. That thread touches no
//!     `ImGui` state, only an atomic.
//!   * The first visible Present builds the Context, initialises both backends and
//!     subclasses the game window.
//!   * The first hidden Present tears everything down in reverse order.
//!   * A swapchain change while visible tears down and rebuilds on the next Present,
//!     because every D3D11 object the backends own belongs to the old chain.
//!
//! Hidden is the common case and must stay free: `render_frame` returns before any
//! COM call, so a closed HUD costs one atomic load per frame.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::mem::ManuallyDrop;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::Mutex;

use dear_imgui_rs::sys as sys;
use dear_imgui_rs::sys::backend_shim::{dx11, win32};
use dear_imgui_rs::internal::RawWrapper;
use dear_imgui_rs::texture::get_format_bytes_per_pixel;
use dear_imgui_rs::{BackendFlags, Condition, Context, StyleColor, TextureFormat, TextureId, Ui};
use dear_imgui_rs::render::{
    SnapshotTextureId, SynchronousRendererConsumer, TextureFeedback, TextureOp, TextureRequest,
    TextureUploadIdentity, TextureUploadRect,
};

use crate::{camera, cfg, gamepatch, taa, thunks};

// ---------------------------------------------------------------------------
// Win32. Hand-declared rather than pulled from a crate: the project links no
// winapi dependency, and every signature below was read out of the local SDK
// (10.0.26100.0) um/winuser.h.
//
// GetWindowLongW/SetWindowLongW rather than the *Ptr variants: this DLL is
// i686-only, and on 32-bit Windows the LONG overloads are the real API — the
// Ptr names are 64-bit conveniences. GWL_WNDPROC = -4 in winuser.h.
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
// Mirrors crate::LegacySwapChainDesc in lib.rs, whose offsets were checked both
// against the SDK header and against a real desc dump from thunk_create_swapchain:
// MODE_DESC is 28 bytes (width, height, rational numerator, denominator, format,
// scanline ordering, scaling), so OutputWindow lands at 44, not 40.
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
/// then `GetDesc` at 12. Verified with tools/vtslot.py.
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
///
/// The two `ImGui` backends are process-global, not owned by the `Hud`, so a build that
/// fails or panics part-way leaves them up with nothing holding a reference to them.
/// `ImGui` then asserts "Forgot to shutdown Platform backend?" on the way out, and on
/// Windows that assert is a modal dialog — the game hangs instead of exiting.
static BACKENDS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// What `ImGui` asked for last frame, published by the Present thread after draining
/// the queue and read by the `WndProc` to decide what to swallow. One frame stale by
/// construction; that is the normal arrangement for deferred input.
static WANT_MOUSE: AtomicBool = AtomicBool::new(false);
static WANT_KEYBOARD: AtomicBool = AtomicBool::new(false);
static WANT_TEXT: AtomicBool = AtomicBool::new(false);

/// FC3 hides the hardware cursor and draws its own reticle, so asking the OS for a
/// pointer gets nothing: the overlay cannot un-hide a cursor the game owns. `ImGui` draws
/// its own arrow into the draw data instead, which lands in our private surface and is
/// copied over the back buffer like any other geometry. On by default; a checkbox turns
/// it off if the arrow ever gets in the way.
static SOFT_CURSOR: AtomicBool = AtomicBool::new(true);

// One-shot failure notices. A hook that logs once per frame would spend the whole
// line budget on its own failure, which is exactly the problem LOGBUDGET exists to
// avoid, so each of these latches after the first line.
static NO_HWND_LOGGED: AtomicBool = AtomicBool::new(false);
static RTV_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static BACKBUF_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static PANIC_LOGGED: AtomicBool = AtomicBool::new(false);

// Managed-texture lifecycle notices. A completed create proves the upload path works
// at all; a completed update proves the font atlas can still grow afterwards, which is
// the failure mode that leaves glyphs blank. One line each, because the atlas re-issues
// a create on every rebuild and a per-frame line would spend the whole log budget.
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
static MSG_SEEN_SWALLOWED: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Per-thread HUD state.
//
// Box, not a bare value: Context owns a texture registry and raw ImGui pointers,
// and moving it would be a second lifetime hazard on top of the ones it already
// has. The Present thread is stable for the life of the process, so a thread_local
// is the right scope — the Context is never shared, and !Send is not a problem.
//
// `dev`, `dctx` and `rtv` are owned COM references. They are taken once when the
// Hud is built and released once when it is torn down; no frame path may release
// them, because the next frame reuses all three. The managed font-atlas textures
// are the exception: each one is replaced or released as ImGui requests it, and
// the whole set is released by teardown().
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
/// `tid` is not an index into anything. It is handed to `TextureRequest::uploaded`, which
/// the reconciler writes into `ImTextureData::TexID` — and `ImGui_ImplDX11_RenderDrawData`
/// reads `GetTexID()` and casts it straight to an `ID3D11ShaderResourceView*` before
/// `PSSetShaderResources`. So the identifier has to *be* the SRV pointer, or the backend
/// binds whatever integer we invent and draws garbage. That is also why an update
/// recreates the texture and reports a fresh id rather than reusing the old one.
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
    /// Not the swapchain back buffer: the HUD draws into a texture of its own, shaped
    /// to match the back buffer exactly, and `CopyResource`s it over the top
    /// afterwards. That copy is the mechanism the TAA resolve already uses to put
    /// its result back (`taa.rs`: `f_copy(ctx, surface, render_tex)`), so it is the
    /// proven path — an RTV on the back buffer was never proven to.
    tex: *mut c_void,
    rtv: *mut c_void,
    tex_w: u32,
    tex_h: u32,
    tex_fmt: u32,
    last_ms: u64,
    frames: u64,
}

// `ManuallyDrop`, not a bare `Box`. A thread_local whose value needs a destructor
// registers one, and at process shutdown that destructor runs from inside
// LdrShutdownProcess — by which point ImGui's own thread-local state is already
// gone, and dropping the Context from there panics ("cannot access a Thread Local
// Storage value during or after destruction"). Verified with a forced-open smoketest
// run whose backtrace ran exit -> LdrShutdownProcess -> our TLS destructor -> the
// Win32 backend.
//
// teardown() still frees the Hud explicitly on hide and on rebuild, which is the
// only path that matters. The one case ManuallyDrop gives up is a process that
// exits with the HUD still open: the Hud leaks, and the process is going away
// regardless.
thread_local! {
    static HUD: RefCell<Option<ManuallyDrop<Box<Hud>>>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// F10 handler, called from the key thread. Flips the flag and logs; the actual
/// build and teardown happen on the Present thread, which is the only thread that
/// may touch `ImGui` or the window procedure.
/// TEMPORARY verification hook — delete before shipping. F10 needs a real
/// keypress (`GetAsyncKeyState` ignores injected keys), so the render path cannot be
/// exercised from a script. This opens the HUD at load when `FC3_TAA_HUDTEST` is set,
/// which is the only way to learn whether the ImGui/DX11 sequence survives the
/// native chain.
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
        MSG_SEEN_MOUSE.store(0, Ordering::Relaxed);
        MSG_SEEN_KEY.store(0, Ordering::Relaxed);
        MSG_SEEN_SWALLOWED.store(0, Ordering::Relaxed);
        log::info!("taa: HUD opened ts_ms={ms}");
        return;
    }
    // What the WndProc actually received while the HUD was up. FC3 runs its own
    // PeekMessage loop (PeekMessageA + DispatchMessageA, no raw input), and PeekMessage
    // hands the game each message *before* dispatch reaches us — so if this count is
    // near zero while the pointer was being moved, the pump is consuming input ahead of
    // the subclass and no amount of swallowing at the WndProc can block it.
    let mouse = MSG_SEEN_MOUSE.swap(0, Ordering::Relaxed);
    let key = MSG_SEEN_KEY.swap(0, Ordering::Relaxed);
    let swallowed = MSG_SEEN_SWALLOWED.swap(0, Ordering::Relaxed);
    log::info!(
        "taa: HUD closed ts_ms={ms} msgs_while_open mouse={mouse} key={key} swallowed={swallowed}"
    );
}

/// Record the game window from a swapchain creation description. Both creation
/// paths call this; the swapchain desc is the only place the HWND is guaranteed
/// present, since `IDXGISwapChain` itself has no `GetWindow` (18 slots, none of them it).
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
pub unsafe fn render_frame(swapchain: *mut c_void) {
    if !HUD_VISIBLE.load(Ordering::Relaxed) {
        if SUBCLASS_ACTIVE.load(Ordering::Relaxed) {
            teardown();
        }
        return;
    }
    // A panic inside a hook would unwind into the system DLL, which has no idea
    // what a Rust unwind is. Catch it, say so, and leave the HUD hidden —
    // otherwise the same panic would fire again on the next Present, forever,
    // with nothing in the log to explain the dark screen.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        unsafe { render_frame_inner(swapchain) }
    }));
    if let Err(panic_payload) = result {
        if !PANIC_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "taa: [hud] panic while drawing ({}); HUD disabled until F10 again",
                panic_text(&panic_payload)
            );
        }
        HUD_VISIBLE.store(false, Ordering::Relaxed);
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
    // teardown, not just drop the struct: the backends, the RTV and the owned
    // device/context references all have to be released in order, and the window
    // procedure has to be handed back before it is taken again.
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

    // The back buffer texture is kept alive across the copy below, so this returns
    // the texture rather than just its shape. GetBuffer hands back a reference the
    // caller owns; it is released on every path out of this function.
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
    // — rasteriser, blend, depth-stencil, shaders, SRVs, samplers, vertex/index
    // buffers, topology, input layout, scissors, viewports — but it never binds a
    // render target and never restores one. That binding is ours: save what the
    // game had, put the HUD surface in, draw, put the game's state back.
    let saved = save_render_targets(hud.dctx);
    let copy: taa::CopyResourceFn =
        std::mem::transmute(*taa::vt(hud.dctx).add(taa::CTX_COPY_RESOURCE));

    // Seed the private surface with the frame the game has just produced. CopyResource
    // *replaces* pixels, it does not blend them, and ImGui only draws inside its own
    // windows — everything else in the surface would reach the screen as whatever the
    // texture happened to hold. Copying the back buffer in first is what makes the
    // overlay composite instead of erase; it costs one extra full-screen copy per frame
    // and only while the HUD is open.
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

    // Frame-time sample for the graph: this frame's present-to-present period.
    UI_STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.ft_ring.len() != FT_RING_LEN {
            s.ft_ring = vec![0.0; FT_RING_LEN];
            s.ft_idx = 0;
        }
        let idx = s.ft_idx;
        s.ft_ring[idx] = dt * 1000.0;
        s.ft_idx = (idx + 1) % FT_RING_LEN;
    });

    {
        let io = hud.ctx.io_mut();
        io.set_display_size([bw as f32, bh as f32]);
        io.set_delta_time(dt);
        io.set_mouse_draw_cursor(SOFT_CURSOR.load(Ordering::Relaxed));
    }
    // The arrow is ~11x19 px before scaling, and RenderMouseCursor multiplies this by
    // the viewport's DPI scale on top (`imgui.cpp:4294`), so a scaled desktop makes the
    // same number draw larger. Exposed as a slider rather than guessed at.
    {
        let scale = UI_STATE.with(|s| s.borrow().cursor_scale);
        hud.ctx.style_mut().set_mouse_cursor_scale(scale);
    }

    dx11::dear_imgui_backend_dx11_new_frame();
    win32::dear_imgui_backend_win32_new_frame();

    {
        let ui = hud.ctx.frame();
        draw_panel(ui);
        draw_perf_window(ui);
    }

    // Managed render. `pending` holds the only mutable borrow of the Context, so
    // nothing between here and the reconcile may go through `hud` as a whole — the
    // texture answers below reach `hud.textures` and `hud.dev` as separate fields,
    // which is what keeps the borrow checker happy without restructuring this function.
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

    // Objective evidence that ImGui produced geometry, for the first frames of a Hud
    // only. Whether the glyphs are actually *legible* cannot be read out of a log, so
    // this proves the draw path ran and carried vertices; visual confirmation is the
    // operator's, in game.
    if hud.frames <= 2 {
        let d = unsafe { &*raw };
        // The cursor fields say whether ImGui was asked to draw its own arrow and what
        // shape it drew. `soft_cursor=0` with the arrow missing means the flag never
        // reached io. `cursor_shape` is the ImGui enum, where Arrow is 0 and None is -1,
        // so it is printed by name rather than as a number that reads backwards.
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
    // identical format, extent and sample count, which is why the private surface is
    // shaped from the back buffer's own descriptor rather than from a constant.
    copy(hud.dctx, back, hud.tex);

    restore_render_targets(hud.dctx, &saved);
    taa::release(back);
}

// ---------------------------------------------------------------------------
// Managed textures.
//
// Dear ImGui 1.92 hands the renderer its texture work as explicit requests instead of
// letting a backend poke pixels through PlatformIO. The contract is strict: every request
// in a frame must receive exactly one outcome — `uploaded`, `destroyed`, `superseded` or
// `retry` — and the reconciler refuses the whole frame if one is missing or mismatched.
//
// Three properties of that contract shape the code below.
//
// The identifier is a pointer. `uploaded(tid)` ends up in `ImTextureData::TexID`, and the
// vendored DX11 backend casts `GetTexID()` to an `ID3D11ShaderResourceView*`. So `tid` is
// the SRV address. An update therefore has to report a *new* id whenever the GPU object
// changes, and reusing an unchanged object is both correct and free.
//
// No staging. The HUD texture is `USAGE_DEFAULT`, which forbids Map and
// UpdateSubresource, so an update composites into the retained CPU buffer and recreates
// the texture and view from it. Font-atlas updates are rare — they happen while glyphs
// are still being rasterised — so recreating is cheaper than a staging buffer plus a
// copy, and it keeps the SRV identity honest.
//
// Failure means retry, not drop. A failed create leaves the request pending, so ImGui
// re-issues it on a later frame instead of drawing against a view that never existed.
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

/// Answer one request. Takes the texture map and the device as separate arguments rather
/// than `&mut Hud`: the caller holds a mutable borrow of `hud.ctx` through the pending
/// frame, and only field-level borrows of `hud` are allowed alongside it.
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
/// is skipped rather than trusted: the atlas buffer is ours, and guessing an offset is
/// how a HUD ends up smearing glyphs across the screen.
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
/// everything it took — if the device, the context or either backend refuses, so
/// the caller can disable the HUD instead of drawing into a half-built one.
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

    // One coherence pass over the chrome: soft corners on windows, frames, grabs
    // and tabs, and a touch more vertical breathing room between rows.
    {
        let st = ctx.style_mut();
        st.set_window_rounding(6.0);
        st.set_window_border_size(1.0);
        st.set_frame_rounding(4.0);
        st.set_grab_rounding(3.0);
        st.set_tab_rounding(4.0);
        st.set_item_spacing([8.0, 6.0]);
    }

    // Managed-texture mode, in the order the vendored crate's own mode tests use.
    //
    // The consumer has to exist before the atlas mode is decided: with
    // RENDERER_HAS_TEXTURES set, Context::frame() asserts unless the font atlas is
    // already owned in managed mode, and managed ownership comes from the consumer.
    // Claiming the legacy renderer first instead would make the atlas refuse the
    // managed renderer outright ("clear and repopulate the atlas before creating a
    // renderer consumer"), which is the panic that dark screen came from.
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

    // RendererHasTextures is deliberately *not* written here. `Io::set_backend_flags`
    // validates every bit against the Rust wrapper's known set, and the C++ backends
    // have already OR'd in RendererHasViewports / PlatformHasViewports — bits the
    // wrapper only declares under the `multi-viewport` feature. Reading the flags back,
    // inserting and writing them therefore panics on "unsupported ImGuiBackendFlags
    // bits", which is how the first managed-render attempt died.
    //
    // The DX11 backend sets RendererHasTextures itself at init, which is the same bit
    // the Rust context tests to choose managed over legacy rendering, so verifying it
    // is both sufficient and honest about where the value came from.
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
    // Stop the game reading the keyboard while the HUD is up. This patches FC3's own
    // code rather than the message layer, because §9i showed input is polled below it.
    // Returns false when the module is not present, which is the smoke test's case.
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

/// Release everything this module owns, in dependency order: GPU objects first,
/// then the backends that use them, then the owned COM references, then the window
/// procedure. Safe to call when nothing is built.
fn teardown() {
    // Move the Hud out before touching it. Dropping it inside the borrow would run
    // Context's destructor while the backends are still up, and would leave the
    // owned COM references and the render target unreleased.
    let mut hud = HUD.with(|h| h.borrow_mut().take()).map(ManuallyDrop::into_inner);
    let had_hud = hud.is_some();

    if let Some(h) = hud.as_mut() {
        let hud: &mut Hud = h;
        unsafe {
            // Managed font-atlas textures first: they are the only COM references the
            // renderer owns beyond the surface, and dropping the Hud would leave them
            // referenced by the device with nothing left to release them.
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

    // Backends come down whether or not a Hud survived. A build that failed or panicked
    // after initialising them leaves process-global ImGui state live with nothing
    // owning it, and ImGui asserts on the way out — which on Windows is a modal dialog.
    if BACKENDS_ACTIVE.swap(false, Ordering::Relaxed) {
        unsafe {
            dx11::dear_imgui_backend_dx11_shutdown();
            win32::dear_imgui_backend_win32_shutdown();
        }
    }

    // Dropped last, so the Context is destroyed only after both backends are gone.
    drop(hud);
    // Undo the code patch before the window procedure goes back, so FC3 is reading the
    // keyboard again by the time the game regains control.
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

/// `ImGui`'s handler only feeds io, so it cannot be used as the decision about who
/// consumes a message; the thunk asks the published capture flags and swallows the
/// message itself.
///
/// The handler is *not* called here. The game's window procedure may run on a
/// different thread than Present, and Dear `ImGui`'s context is thread-local, so
/// calling it from here would race the Present thread's frame. The message is
/// queued instead and fed on the Present thread.
///
/// Best effort on keyboard: Far Cry 3 reads keys through `DirectInput`, which polls
/// the device rather than the window queue, so a swallowed `WM_KEYDOWN` may not stop
/// the game from also seeing the press. Mouse capture is the reliable half — `ImGui`
/// windows are draggable and clickable only if the game does not also get them.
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
        0x0100 | 0x0101 | 0x0102 | 0x0104 | 0x0105 | 0x0106 => {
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
        // Not gated on WANT_MOUSE alone. ImGui only claims the mouse while the pointer
        // is over one of its windows, so keying the swallow off it handed every
        // WM_MOUSEMOVE outside the HUD straight back to the game — which is how the
        // camera kept turning with the HUD open. In-game look is driven by those
        // deltas, not by GetCursorPos (parking that stopped only the menu pointer).
        // ImGui still receives the event either way: hud_wndproc queues before it
        // asks this, so withholding from the game costs the overlay nothing.
        0x0200..=0x020E => WANT_MOUSE.load(Ordering::Relaxed) || HUD_VISIBLE.load(Ordering::Relaxed),
        // WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP
        0x0100 | 0x0101 | 0x0102 | 0x0104 => WANT_KEYBOARD.load(Ordering::Relaxed),
        // WM_CHAR, WM_DEADCHAR
        0x0105 | 0x0106 => WANT_KEYBOARD.load(Ordering::Relaxed) || WANT_TEXT.load(Ordering::Relaxed),
        _ => false,
    }
}

/// Feed every queued message to the Win32 backend on the Present thread, then
/// publish what `ImGui` wants for the next frame's swallow decision.
unsafe fn drain_messages() {
    let hwnd = HUD_HWND.load(Ordering::Relaxed);
    // The io pointer goes through `..._ex`: the plain handler needs a current
    // context on this thread, and the HUD thread only binds one inside the frame
    // helpers, which silently dropped every queued message before it.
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
// COM helpers. Slot numbers come from taa.rs, where each was verified against the
// SDK headers with tools/vtslot.py; hud.rs deliberately does not restate them.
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

/// `IDXGISwapChain::GetDevice`, `QueryInterface`'d to `ID3D11Device`. The returned
/// reference is handed to the Hud, which owns it until teardown. Called only when
/// building, never per frame.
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

/// `ID3D11Device::GetImmediateContext` returns **void**, so the only usable failure
/// signal is a null out-parameter. Declaring it as HRESULT reads whatever the
/// callee left in EAX — taa.rs:553 records a session lost to exactly that.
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

/// Fetch the back buffer and its descriptor. The returned texture is an owned
/// reference the caller must release; the descriptor travels with it because the
/// private surface has to match the back buffer exactly.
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
/// back buffer has not changed shape. A resize or a format change invalidates both,
/// because `CopyResource` requires the two textures to match exactly.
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
// A tabbed layout: TAA behaviour first, then the readouts, output (cursor and
// the depth-debug views), logging, and the startup-only configuration. The
// readouts that matter at a glance (resolve count, depth source, back size,
// camera freshness) live in a status strip above the tab bar, so switching
// tabs never hides them. Every control writes through `cfg`, which logs the
// change, so a captured log reconstructs the run.
//
// Row grammar: one column of left-aligned labels at `LABEL_COL`, one column of
// controls to its right, so sliders, inputs and combos align with the checkbox
// labels instead of floating beside them.
//
// Editable numeric fields keep their in-progress text in `UiState`, a thread_local,
// not in the `Hud`: `draw_panel` is called while `hud.ctx` is mutably borrowed by
// the frame, so it cannot also take `&mut Hud`.
// ---------------------------------------------------------------------------

/// SHOWDEPTH entries. The meanings are the shader's, in `taa.rs`: the value goes into
/// the reserved `gResolve.z` slot and the branches in `taa_resolve.hlsl` are selected
/// descending, so 5 is tested first there.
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
    /// Frame-time ring (ms), one sample per HUD frame. Empty until the first
    /// frame pushes a sample; `ft_idx` is the next write slot, so the oldest
    /// sample sits at `ft_idx` — the plot's `values_offset`.
    ft_ring: Vec<f32>,
    ft_idx: usize,
    /// The separate frame-time window's open state (its close button writes it
    /// back; the Stats tab checkbox mirrors it).
    perf_win: bool,
}

/// Samples kept in the frame-time ring — ~4 s of history at 60 fps.
const FT_RING_LEN: usize = 240;

thread_local! {
    // Written out rather than `UiState::default()`: a `const` block cannot call a
    // non-const associated function, and the seeded fields are filled on first use
    // anyway (`UiState::loaded`).
    static UI_STATE: RefCell<UiState> = const {
        RefCell::new(UiState {
            loaded: false,
            showdepth: 0,
            log_budget: 0,
            posw: 0.0,
            cursor_scale: 1.0,
            ft_ring: Vec::new(),
            ft_idx: 0,
            perf_win: true,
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
const LABEL_COL: f32 = 170.0;

const OK: [f32; 4] = [0.35, 0.85, 0.5, 1.0];
const WARN: [f32; 4] = [1.0, 0.75, 0.3, 1.0];
const BAD: [f32; 4] = [1.0, 0.45, 0.4, 1.0];
const DIM: [f32; 4] = [0.62, 0.62, 0.62, 1.0];
const TEXT: [f32; 4] = [0.85, 0.85, 0.85, 1.0];
const ACCENT: [f32; 4] = [0.45, 0.7, 1.0, 1.0];

/// Label in the left column, control in the right one.
fn row<R>(ui: &Ui, label: &str, control: impl FnOnce() -> R) -> R {
    ui.text(label);
    ui.same_line_with_pos(LABEL_COL);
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

/// The readouts that matter at a glance, visible on every tab.
fn status_strip(ui: &Ui) {
    let (bw, bh) = taa::back_size();
    let stale = taa::camera_stale();
    ui.text_colored(DIM, "resolve");
    ui.same_line_with_pos(52.0);
    ui.text(format!("#{}", taa::resolve_count()));
    ui.same_line_with_pos(110.0);
    ui.text_colored(DIM, "depth");
    ui.same_line_with_pos(150.0);
    ui.text_colored(OK, taa::depth_mode_name());
    ui.same_line_with_pos(210.0);
    ui.text_colored(DIM, "back");
    ui.same_line_with_pos(244.0);
    ui.text(format!("{}x{}", bw, bh));
    ui.same_line_with_pos(320.0);
    ui.text_colored(
        if stale { WARN } else { OK },
        if stale { "camera stale" } else { "camera ok" },
    );
    ui.same_line_with_pos(384.0);
    ui.text_colored(DIM, "jpat");
    ui.same_line_with_pos(418.0);
    ui.text(cfg::jitter_pattern_name());
}

fn draw_panel(ui: &Ui) {
    ui.window("FC3 TAA")
        .size([470.0, 430.0], Condition::FirstUseEver)
        .build(|| {
            status_strip(ui);
            ui.separator();
            // A selected tab must read as selected at a glance: brighter fill than
            // hover, which stays near the window background.
            let _selected = ui.push_style_color(StyleColor::TabSelected, [0.16, 0.32, 0.55, 1.0]);
            let _hovered = ui.push_style_color(StyleColor::TabHovered, [0.1, 0.12, 0.16, 1.0]);
            // The tab tokens are RAII: Drop calls igEndTabItem / igEndTabBar, so each
            // one must stay bound for the whole body of its tab.
            if let Some(_bar) = ui.tab_bar("hud_tabs") {
                if let Some(_tab) = ui.tab_item("TAA") {
                    taa_section(ui);
                }
                if let Some(_tab) = ui.tab_item("Post FX") {
                    post_fx_section(ui);
                }
                if let Some(_tab) = ui.tab_item("Stats") {
                    stats_section(ui);
                }
                if let Some(_tab) = ui.tab_item("Output") {
                    output_section(ui);
                }
                if let Some(_tab) = ui.tab_item("Logging") {
                    logging_section(ui);
                }
                if let Some(_tab) = ui.tab_item("Startup") {
                    startup_section(ui);
                }
            }
            ui.separator();
            ui.dummy([0.0, 4.0]);
            ui.text_colored(
                DIM,
                "F10 closes | F9 pauses | input returns to the game.",
            );
        });
}

/// The frame-time graph lives in its own top-level window — movable and resizable
/// (ImGui defaults), with a close button whose state the Stats tab checkbox mirrors.
/// Drawn as a sibling of the main panel, not inside it.
fn draw_perf_window(ui: &Ui) {
    let mut open = with_ui(|s| s.perf_win);
    if !open {
        return;
    }
    let (ring, idx) = UI_STATE.with(|s| {
        let s = s.borrow();
        (s.ft_ring.clone(), s.ft_idx)
    });
    ui.window("Frame time")
        .opened(&mut open)
        .size([430.0, 150.0], Condition::FirstUseEver)
        .position([1440.0, 30.0], Condition::FirstUseEver)
        .build(|| {
            if ring.is_empty() {
                ui.text("waiting for frames...");
                return;
            }
            // Oldest sample first: `ft_idx` is the next write slot.
            let last = ring[(idx + ring.len() - 1) % ring.len()];
            // A fixed 0..40 ms window keeps the trace's height comparable frame to
            // frame; an auto-scaled axis makes every change look dramatic.
            ui.plot_lines_config("frame ms", &ring)
                .values_offset(idx)
                .scale_min(0.0)
                .scale_max(40.0)
                .graph_size([398.0, 70.0])
                .overlay_text(format!("{last:.2} ms"))
                .build();
            // Unwritten ring slots are 0.0 (samples are >= 1 ms), so they are
            // excluded from the average/max rather than dragging them down.
            let (mut sum, mut max, mut n) = (0.0f32, 0.0f32, 0usize);
            for &v in &ring {
                if v > 0.0 {
                    sum += v;
                    max = max.max(v);
                    n += 1;
                }
            }
            if n > 0 {
                let avg = sum / n as f32;
                ui.text_colored(
                    TEXT,
                    // "~" not "≈": the default font has no U+2248 and renders a '?'.
                    format!("avg {avg:.2} ms   max {max:.2} ms   ~ {:.1} fps", 1000.0 / avg),
                );
                if avg > 16.7 {
                    ui.text_colored(WARN, "above the 60 fps budget (16.67 ms)");
                }
            }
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

    section(ui, "Resolve");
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

    // Where ImGui thinks the pointer is. The game reads the mouse through DirectInput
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

    ui.text_colored(
        DIM,
        format!(
            "stage us: taa={} hud={} present={}",
            thunks::stage_taa_us(),
            thunks::stage_hud_us(),
            thunks::stage_present_us()
        ),
    );
    ui.separator();
    let mut perf_win = with_ui(|s| s.perf_win);
    if ui.checkbox("Frame-time window", &mut perf_win) {
        with_ui(|s| s.perf_win = perf_win);
    }
    ui.text_colored(
        DIM,
        "Movable and resizable; the X closes it, this checkbox reopens.",
    );
}

// ---------------------------------------------------------------------------
// TAA
// ---------------------------------------------------------------------------

const JPAT_MODES: [&str; 2] = ["rook 2x2 (+-0.25 px)", "halton (2,3)"];

fn post_fx_section(ui: &Ui) {
    const EFFECTS: [&str; 4] = ["Motion blur", "Gameplay depth of field", "Cinematic depth of field", "FXAA"];
    const CHOICES: [&str; 3] = ["Game preset", "Off", "On"];
    ui.text_wrapped("Live overrides for this session.");
    for (i, label) in EFFECTS.into_iter().enumerate() {
        ui.text(label);
        ui.same_line_with_pos(200.0);
        let mode = if i == 3 { Some(crate::gamepatch::fxaa_mode()) } else { crate::gamepatch::post_fx_mode(i) };
        let Some(mut selected) = mode else {
            ui.text_colored(WARN, "Unsupported game build");
            continue;
        };
        ui.set_next_item_width(ui.content_region_avail_width());
        if ui.combo_simple_string(format!("##{label}"), &mut selected, &CHOICES) {
            if i == 3 {
                crate::gamepatch::set_fxaa_mode(selected);
            } else {
                unsafe { crate::gamepatch::set_post_fx_mode(i, selected) };
            }
        }
    }
}

fn taa_section(ui: &Ui) {
    section(ui, "Resolve");
    if taa::motion_grid::requested() {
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
        for (index, (label, description)) in MODES.into_iter().enumerate() {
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
            ui.text_colored(WARN, "Motion Grid requires Rook jitter. Using the fallback resolve.");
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
    if ui.checkbox("Paused (also F9)", &mut paused) {
        let _ = taa::toggle_runtime();
    }
    tip(ui, "Freeze the resolve. The last resolved frame stays on screen.");

    section(ui, "Legacy resolve and fallback");
    let mut hw = cfg::history_weight();
    row(ui, "History weight", || {
        if ui.slider_f32("##history_weight", &mut hw, 0.0, 1.0) {
            cfg::set_history_weight(hw);
        }
    });
    tip(ui, "Blend of the previous resolved frame in the legacy resolve and fallback. Motion Grid and Cyclic Raw use a fixed frame ring.");

    let mut dt = cfg::depth_threshold();
    row(ui, "Depth-reject threshold", || {
        if ui.slider_f32("##depth_threshold", &mut dt, 0.0, 1.0) {
            cfg::set_depth_threshold(dt);
        }
    });
    tip(ui, "Legacy depth rejection. Motion Grid uses its own per-sample depth check.");

    section(ui, "Jitter and Motion Grid");
    if cfg::taa_enabled() {
        let mut jitter = cfg::jitter();
        if ui.checkbox("Jitter", &mut jitter) {
            cfg::set_jitter(jitter);
        }
        tip(ui, "Per-frame sample jitter that drives the TAA history.");
    } else {
        ui.text_colored(DIM, "Projection jitter is inactive while TAA is Off.");
    }

    if taa::motion_grid::requested() {
        let mut mask = cfg::weapon_mask();
        if ui.checkbox("Protect weapon and arms", &mut mask) {
            cfg::set_weapon_mask(mask);
        }
        tip(ui, "Motion Grid uses current color within 1.5 world units and rejects older samples in this range. Nearby scenery can also fall inside the mask.");
        // The mask only does work inside the resolve, so while TAA is Off the toggle
        // stays visible (players keep it) but is flagged inactive — the same clear
        // indication the jitter control gives while TAA is Off.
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

    let mut cyclic = cfg::cyclic();
    if ui.checkbox("Cyclic raw-frame ring", &mut cyclic) {
        cfg::set_cyclic(cyclic);
    }
    tip(ui, "Keep a ring of raw frames for the cyclic capture tool. The box average covers one 4-frame rook cycle; with the halton pattern it averages a partial cycle.");

    section(ui, "FXAA override");
    let mut fxaa_off = cfg::fxaa_off();
    if ui.checkbox("FXAA off (force engine's AA-disabled state)", &mut fxaa_off) {
        crate::gamepatch::set_fxaa_mode(usize::from(fxaa_off));
    }
    tip(ui, "On (default): the game's FXAA pass runs disabled, whatever the PostFX preset says — it would compete with the TAA resolve. Off: FXAA follows the game's own PostFX setting.");

    section(ui, "Camera decode");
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
// Output: cursor and the depth-debug views
// ---------------------------------------------------------------------------

#[allow(clippy::cast_precision_loss)]  // showdepth is a small bounded config float
fn output_section(ui: &Ui) {
    section(ui, "Cursor");
    let mut soft = SOFT_CURSOR.load(Ordering::Relaxed);
    if ui.checkbox("Software cursor", &mut soft) {
        SOFT_CURSOR.store(soft, Ordering::Relaxed);
    }
    tip(ui, "Draw ImGui's own cursor instead of letting the game hide it.");
    ui.text_colored(
        DIM,
        "The game hides the OS cursor; this draws ImGui's own."
    );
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

    section(ui, "Depth debug");
    let mut sd = with_ui(|s| s.showdepth);
    row(ui, "SHOWDEPTH", || {
        if ui.combo_simple_string("##showdepth", &mut sd, &SHOWDEPTH_MODES) {
            cfg::set_showdepth(sd as f32);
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
// The key-poll thread: F10 toggles the HUD, F9 pauses the resolve. Both are
// edge-triggered off `GetAsyncKeyState`, so an injected keypress registers here
// only through the same raw-input path the game uses.
// ---------------------------------------------------------------------------

const HUD_VK: i32 = 0x79; // VK_F10 — the HUD toggle, and nothing else
const TOGGLE_VK: i32 = 0x78; // VK_F9

#[link(name = "kernel32")]
extern "system" {
    fn Sleep(dw_ms: u32);
}

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn MessageBeep(u_type: u32);
}

#[allow(clippy::cast_sign_loss)]  // i16->u16 is a deliberate bit reinterpretation of the Win32 pressed bit (0x8000)
pub fn spawn_key_thread() {
    std::thread::spawn(|| {
        // FC3_TAA_HUDTEST: force the HUD open at load, for unattended captures.
        test_force_open();

        let mut was_down = false;
        let mut was_toggled = false;
        loop {
            // F10 opens and closes the HUD. The single proxy image owns Present,
            // and therefore the HUD, so one poller is enough.
            let pressed = (unsafe { GetAsyncKeyState(HUD_VK) } as u16 & 0x8000) != 0;
            if pressed && !was_down {
                toggle();
                // Audible confirmation: the operator cannot read the log, so the
                // beep is what tells them the poll thread is alive and the press
                // registered. MB_OK = 0.
                unsafe { MessageBeep(0) };
            }
            was_down = pressed;

            // F9 toggles the resolve at runtime. Same polling as F10. The pause is
            // shared, so a press has to be counted once.
            let tog = (unsafe { GetAsyncKeyState(TOGGLE_VK) } as u16 & 0x8000) != 0;
            if tog && !was_toggled {
                let paused = taa::toggle_runtime();
                unsafe { MessageBeep(if paused { 0x1001 } else { 0x1000 }) };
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
