//! Decode the FC3 camera out of the per-frame buffer, and build the matrices the
//! TAA reprojection needs.
//!
//! The game never stores a complete view matrix, which is why every structural matrix
//! search missed it. What it stores is a per-frame 896-byte buffer holding:
//!
//!   * floats 0..15  — `P * R`, with **no translation in the matrix**
//!   * floats 152..154 — the camera position (x, y, z); float 155 is a separate dynamic
//!     field, not the position's `w` (Run-1 measurement; see the decode guards)
//!
//! Because floats 0..15 are `P * R`, the projection's own entries are readable off the
//! data rather than hardcoded:
//!
//!   row0.head = m00 * `R_row0`          ->  m00 = |row0.head|
//!   row1.head = m11 * `R_row1`          ->  |m11| = |row1.head|
//!   row2.head = m22 * `R_row2`          ->  m22 = -(row2.head . row3.head)/|row3.head|^2
//!   row3.head = -`R_row2`               ->  `R_row2` = -row3.head
//!   float 11   = m23                  ( = zn*zf/(zn-zf), about -zn for a distant far plane )
//!
//! `m22` and `m23` together pin the far plane: with zn = 0.1, zf = m22*zn/(m22+1), which
//! measures about 7993. The far plane is not infinite; `m22` only rounds to -1.
//!
//! The view axis is settled, not guessed: probing points at +/-10 along each decoded row
//! shows rows 0 and 1 give w = 0 (they lie in the camera's image plane, where
//! `w = -z_view = 0`), and only row2 at d = -10 lands inside the frustum. So row2 is the
//! view axis and forward is `-R_row2`.
//!
//! The sign of `m11` is *not* observable here, and does not need to be. It cannot be
//! separated from the sign of `R_row1` by this data — flipping `m11` does not change `w` —
//! but it also cancels out of the reprojection: `inv_view_cur` carries `m11` into
//! `ReconstructView`, while `vp_prev` is built from the same decoded camera, so
//! `yView = ndcY*w/(-m11)` is undone by `clip.y = (-m11)*(-yView)`. Two runs, one with
//! `FC3_TAA_M11SIGN=-1` and one with the default, produced byte-identical frames, exactly
//! as this predicts. `FC3_TAA_M11SIGN` is kept only so the claim stays checkable.
//!
//! Gated on `FC3_TAA_CAM=1` so the shipping configuration pays nothing.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};


#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(
        h_file: *mut c_void,
        p_sa: *const c_void,
        fl_protect: u32,
        dw_max_high: u32,
        dw_max_low: u32,
        p_name: *const u16,
    ) -> *mut c_void;
    fn MapViewOfFile(
        h_mapping: *mut c_void,
        dw_access: u32,
        dw_off_high: u32,
        dw_off_low: u32,
        dw_bytes: usize,
    ) -> *mut c_void;
}

const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_READ: u32 = 0x0004;
const FILE_MAP_WRITE: u32 = 0x0002;

/// The camera is decoded in the Map/Unmap hooks and read by the resolve at the
/// Present hook — different hook paths, and the section between them is also what
/// external tools (`fc3_state.py`, `tools/live_depth.py`) read. The proxy used to
/// ship as two DLL images (`d3d11.dll`, `dxgi.dll`) with private statics, which
/// is why a plain `static` hands the resolve nothing: the decode ran, and the
/// log showed no camera line at all. A named section is shared by every part of
/// the process; the first toucher creates it and it lives as long as the process
/// because the handle is never closed.
pub const SHM_NAME: &str = "Local\\FC3TAA_Cam";

// Offsets into the section. seq is odd while a writer is mid-update, so a reader can
// tell a torn read from a complete one without locking.
const OFF_SEQ: usize = 0;
const OFF_VALID: usize = 4;
const OFF_CAM: usize = 8; // m00, m11, m22, m23, r[9], pos[3] — 16 floats
const OFF_DECODES: usize = 72;
const OFF_REJECTS: usize = 80;
/// The resource that published the camera currently in the section.
const OFF_RES: usize = 88;
/// Index of the frame that is about to be rendered.
const OFF_NXT: usize = 96;
/// Index of the frame that *produced* the camera currently in the section.
///
/// This is not the same claim as `OFF_NXT` read at present time. `cam_frame` reports the
/// frame the resolve consumed the camera *for*; this reports the frame it was captured
/// *during*. A frozen value here under a running `OFF_NXT` is a stale camera, and nothing
/// else in the log could tell that apart from a correctly advancing one. Occupies the
/// padding between `OFF_NXT` (96..100) and `OFF_WH` (104), so the layout is unchanged.
const OFF_PUBFRAME: usize = 100;
/// Render size as two f32, written by whichever side knows the swapchain description.
const OFF_WH: usize = 104;
/// Jitter patch outcomes. These live in the section rather than in a `static`
/// because the jitter patcher and the `cam #N` line that reports them sit on
/// different hook paths, and the section keeps one source of truth that external
/// readers see too — the same trap as `BACK_W`.
const OFF_PATCH_OK: usize = 112;
const OFF_PATCH_SKIP: usize = 120;
/// Runtime TAA pause.
///
/// It lives here so the jitter patcher and the resolve — different hook paths,
/// historically different DLL images — cannot disagree. A per-path `static` let
/// them drift, which is the failure mode camera.rs:667 warns about: jitter left
/// in while the resolve is stopped, or a resolve running against an un-jittered
/// frame.
///
/// Only one place polls the key (the diag marker thread), because two pollers
/// flipping one shared flag would cancel each other out and the toggle would do
/// nothing.
pub const OFF_TAA_OFF: usize = 128;
/// The depth-stencil view the render path bound last (`ID3D11DepthStencilView*`).
///
/// Published by the path that hooks `OMSetRenderTargets` so the resolve/readback
/// path can read back the buffer the renderer actually used. The DSV is a
/// process-wide COM pointer, so the raw address is enough; the reader
/// `QueryInterfaces` it in-process.
const OFF_DSV: usize = 200;
/// [dsv2] Last NON-NULL DSV bound. The plain `OFF_DSV` word also records null
/// unbinds, so at readback time it can be 0 even though the scene pass bound a
/// real DSV moments earlier; this word keeps the last real bind for diagnosis.
const OFF_DSV_NONNULL: usize = 204;

static LOCAL_PAUSED: AtomicU32 = AtomicU32::new(0);

/// Whether TAA is paused right now. Falls back to a per-image flag when there is no
/// section yet, so an early press before the camera exists still registers.
pub fn taa_paused() -> bool {
    match shared() {
        Some(p) => unsafe { read_u32(p, OFF_TAA_OFF) != 0 },
        None => LOCAL_PAUSED.load(Ordering::Relaxed) != 0,
    }
}

/// Flip the pause. Returns the new paused state.
pub fn toggle_taa_paused() -> bool {
    let now = !taa_paused();
    match shared() {
        Some(p) => unsafe { write_u32(p, OFF_TAA_OFF, u32::from(now)) },
        None => LOCAL_PAUSED.store(u32::from(now), Ordering::Relaxed),
    }
    now
}

/// Publish the depth-stencil view the rendering image just bound. The address is
/// written as a pointer-sized word; the resolve image `QueryInterfaces` it in-process.
/// Called from the `OMSetRenderTargets` / `OMSetRenderTargetsAndUnorderedAccessViews`
/// thunks in the image that hooks the context (`[d3d11.dll]`).
///
/// # Safety
/// `dsv` must point to a live `ID3D11DepthStencilView`: the pointer-sized word
/// is later dereferenced in-process by the resolve image. the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
#[allow(clippy::cast_possible_truncation)]  // i686 target: pointer values fit u32; shared-memory word format
pub unsafe fn publish_dsv(dsv: *mut c_void) {
    if let Some(p) = shared() {
        write_u32(p, OFF_DSV, dsv as usize as u32);
    }
}

/// The depth-stencil view published via the shared section, or null if none has been
/// published yet (or the section is unavailable).
#[must_use]
///
/// # Safety
/// a non-null result was published by the hooked image; the caller must ensure
/// the object is still alive before dereferencing it. the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
pub unsafe fn read_dsv() -> *mut c_void {
    match shared() {
        Some(p) => (read_u32(p, OFF_DSV) as usize) as *mut c_void,
        None => std::ptr::null_mut(),
    }
}

/// [dsv2] Record the last non-null DSV bind (nulls are ignored, unlike `OFF_DSV`).
///
/// # Safety
/// `dsv` must point to a live `ID3D11DepthStencilView`: the pointer-sized word
/// is later dereferenced in-process by the resolve image. the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
#[allow(clippy::cast_possible_truncation)]  // i686 target: pointer values fit u32; shared-memory word format
pub unsafe fn publish_dsv_nonnull(dsv: *mut c_void) {
    if dsv.is_null() {
        return;
    }
    if let Some(p) = shared() {
        write_u32(p, OFF_DSV_NONNULL, dsv as usize as u32);
    }
}

/// [dsv2] The last non-null DSV published via the shared section, or null.
#[must_use]
///
/// # Safety
/// a non-null result was published by the hooked image; the caller must ensure
/// the object is still alive before dereferencing it. the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
pub unsafe fn read_dsv_nonnull() -> *mut c_void {
    match shared() {
        Some(p) => (read_u32(p, OFF_DSV_NONNULL) as usize) as *mut c_void,
        None => std::ptr::null_mut(),
    }
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
pub(crate) unsafe fn read_u32(p: *mut u8, off: usize) -> u32 {
    ptr::read_volatile(p.add(off) as *const u32)
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
pub(crate) unsafe fn write_u32(p: *mut u8, off: usize, v: u32) {
    ptr::write_volatile(p.add(off).cast::<u32>(), v);
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
unsafe fn read_u64(p: *mut u8, off: usize) -> u64 {
    ptr::read_volatile(p.add(off) as *const u64)
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
unsafe fn write_u64(p: *mut u8, off: usize, v: u64) {
    ptr::write_volatile(p.add(off).cast::<u64>(), v);
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
unsafe fn read_f32(p: *mut u8, off: usize) -> f32 {
    ptr::read_volatile(p.add(off) as *const f32)
}

#[allow(clippy::cast_ptr_alignment)]  // shared-memory word accessor; offset alignment is an invariant of the mapped block layout
unsafe fn write_f32(p: *mut u8, off: usize, v: f32) {
    ptr::write_volatile(p.add(off).cast::<f32>(), v);
}

unsafe fn init_shared() -> Option<*mut u8> {
    let name: Vec<u16> = SHM_NAME.encode_utf16().chain(std::iter::once(0)).collect();
    let h = CreateFileMappingW(ptr::null_mut(), ptr::null(), PAGE_READWRITE, 0, 4096, name.as_ptr());
    if h.is_null() {
        return None;
    }
    let v = MapViewOfFile(h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 4096);
    if v.is_null() {
        None
    } else {
        Some(v.cast::<u8>())
    }
}

/// Wrapper so the mapped pointer can sit in a `static`. The section outlives every
/// reader by construction: the handle is never closed, and only the process holds it.
struct SharedPtr(*mut u8);
unsafe impl Send for SharedPtr {}
unsafe impl Sync for SharedPtr {}

fn shared() -> Option<*mut u8> {
    static P: OnceLock<Option<SharedPtr>> = OnceLock::new();
    P.get_or_init(|| unsafe { init_shared() }.map(SharedPtr))
    .as_ref()
    .map(|s| s.0)
}

/// Same section, exposed for the modules that publish their own words into it
/// (`gamestate` uses the free gap at 132..140).
pub(crate) fn shared_mut() -> Option<*mut u8> {
    shared()
}

/// Index of the camera position's first component (x); the position is floats 152..154.
const POS_IDX: usize = 152;

/// Loose enough to accept float noise, tight enough to reject arbitrary buffers.
const ORTHO_TOL: f32 = 1e-3;

/// Smallest mapped buffer that can hold the camera. The position is floats 152..154 and
/// the decode reads the projection rows at 0..15; the extra floats are a conservative margin.
pub const MIN_LEN: usize = (POS_IDX + 4) * 4;

#[derive(Clone, Copy)]
pub struct Camera {
    pub m00: f32,
    pub m11: f32,
    pub m22: f32,
    pub m23: f32,
    /// World-to-view rotation rows. Row 2 is the view axis; forward is `-row[2]`.
    pub r: [[f32; 3]; 3],
    pub pos: [f32; 3],
}

type M4 = [[f32; 4]; 4];

#[must_use]
pub fn watch_enabled() -> bool {
    crate::cfg::cam_watch()
}

/// `FC3_TAA_CAMSEL=1` publishes only cameras the driver actually bound to a hooked
/// shader stage, instead of letting the last Unmap of the frame win. Off by default:
/// nothing yet proves the scene camera is among the bound candidates, so the bound
/// filter is an experiment rather than a fix.
#[must_use]
pub fn cam_select_enabled() -> bool {
    crate::cfg::cam_select()
}

fn m11_sign() -> f32 {
    crate::cfg::m11_sign()
}

fn norm3(v: &[f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn dot3(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The matrix of the frame presented immediately before the current one, and the frame
/// index it was stored under. Local to the image that runs the resolve, which is also the
/// only image that reads the camera.
///
/// One structure under one lock. These were previously a `Mutex<Option<M4>>` beside an
/// independent `AtomicU32`, updated separately, so a reader could pair a matrix from one
/// frame with an index from another. Present is serialised in practice, but that was an
/// assumption the code did not enforce — and the frame index is the whole point of the
/// pairing diagnostic, so it has to be atomic with the matrix it describes.
#[derive(Clone, Copy)]
struct PrevFrame {
    vp: M4,
    frame: u32,
}

static CAM_PREV: Mutex<Option<PrevFrame>> = Mutex::new(None);

/// Publication count at the previous Present. Compared against the current count to
/// tell "a new camera arrived" from "the same camera is being re-labelled every frame".
/// `u64::MAX` so the first Present is never reported as stale.
static LAST_PUB_STAMP: AtomicU64 = AtomicU64::new(u64::MAX);

/// Monotonic count of camera publications. `publish()` increments it, so two consecutive
/// Presents reading the same value had no new camera upload between them.
#[must_use]
///
/// # Safety
/// the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
pub unsafe fn cam_pub_stamp() -> u64 {
    match shared() {
        Some(p) => read_u64(p, OFF_DECODES),
        None => 0,
    }
}

/// Store a decoded camera for the resolve's image to pick up. Seqlock: mark the section
/// busy, write, mark it clean. A reader that catches it busy simply skips the frame.
unsafe fn publish(res: usize, cam: &Camera) {
    let Some(p) = shared() else { return };
    let seq = read_u32(p, OFF_SEQ).wrapping_add(1) | 1;
    write_u32(p, OFF_SEQ, seq);
    write_f32(p, OFF_CAM, cam.m00);
    write_f32(p, OFF_CAM + 4, cam.m11);
    write_f32(p, OFF_CAM + 8, cam.m22);
    write_f32(p, OFF_CAM + 12, cam.m23);
    for i in 0..3 {
        for j in 0..3 {
            write_f32(p, OFF_CAM + 16 + (i * 3 + j) * 4, cam.r[i][j]);
        }
    }
    for i in 0..3 {
        write_f32(p, OFF_CAM + 52 + i * 4, cam.pos[i]);
    }
    write_u64(p, OFF_RES, res as u64);
    write_u32(p, OFF_VALID, 1);
    // Stamp the frame this camera belongs to. Unmap runs while the frame is being drawn
    // and Present is the only thing that advances OFF_NXT, so this is the frame being
    // rendered right now — which is exactly the frame the depth buffer about to be
    // resolved was drawn with.
    write_u32(p, OFF_PUBFRAME, frame_index());
    write_u32(p, OFF_SEQ, seq.wrapping_add(1));
    write_u64(p, OFF_DECODES, read_u64(p, OFF_DECODES) + 1);
}

/// Pick up the latest camera published to the shared section. Returns None when nothing has
/// been published yet, or when every attempt caught a writer mid-update.
unsafe fn subscribe() -> Option<Camera> {
    let p = shared()?;
    if read_u32(p, OFF_VALID) == 0 {
        return None;
    }
    for _ in 0..4 {
        let s1 = read_u32(p, OFF_SEQ);
        if s1 & 1 != 0 {
            continue;
        }
        let mut r = [[0f32; 3]; 3];
        let cam = Camera {
            m00: read_f32(p, OFF_CAM),
            m11: read_f32(p, OFF_CAM + 4),
            m22: read_f32(p, OFF_CAM + 8),
            m23: read_f32(p, OFF_CAM + 12),
            r: {
                for (i, row) in r.iter_mut().enumerate() {
                    for (j, cell) in row.iter_mut().enumerate() {
                        *cell = read_f32(p, OFF_CAM + 16 + (i * 3 + j) * 4);
                    }
                }
                r
            },
            pos: [
                read_f32(p, OFF_CAM + 52),
                read_f32(p, OFF_CAM + 56),
                read_f32(p, OFF_CAM + 60),
            ],
        };
        if read_u32(p, OFF_SEQ) == s1 {
            return Some(cam);
        }
    }
    None
}

/// Try to decode a mapped buffer. Called from the Unmap hook, where the mapped pointer
/// is still valid; a miss costs a handful of comparisons and no allocation.
///
/// `res` and `map_type` are carried in only for attribution. Keying the reject log by
/// buffer *length* was not enough: several buffers share a size, and a zeroed one mapped
/// for reading looks identical to a camera buffer that failed a guard.
/// Why a candidate buffer did or did not decode, with the leading floats that decided it.
/// `note()` only logs a rejection once per resource, so a resource that already has a
/// reject on file reports nothing on later attempts — which is exactly the case the
/// persistent-mapping probe runs into.
#[must_use]
///
/// # Safety
/// `data` is reinterpreted as 32-bit floats, so it must be 4-byte aligned;
/// callers pass slices of page-aligned mapped buffers. The slice must be
/// valid for its whole length.
#[allow(clippy::cast_ptr_alignment)]  // documented precondition: callers pass slices of page-aligned mapped buffers
pub unsafe fn explain(data: &[u8]) -> String {
    let nf = data.len() / 4;
    let f = std::slice::from_raw_parts(data.as_ptr().cast::<f32>(), nf);
    let head: Vec<String> = (0..8.min(nf))
        .map(|i| format!("{:08x}", f[i].to_bits()))
        .collect();
    match decode(f) {
        Ok(c) => format!(
            "OK pos=({:.1},{:.1},{:.1}) m00={:.6} m11={:.6} head=[{}]",
            c.pos[0], c.pos[1], c.pos[2], c.m00, c.m11, head.join(" ")
        ),
        Err(w) => format!("ERR {w} head=[{}]", head.join(" ")),
    }
}

#[allow(clippy::cast_ptr_alignment)]  // documented precondition: callers pass slices of page-aligned mapped buffers
#[allow(clippy::too_many_lines)]  // cohesive long FFI/diagnostic function; splitting it would be a restructure (out of scope)
pub fn note(res: usize, map_type: u32, ptr: usize, data: &[u8]) {
    if !watch_enabled() {
        return;
    }
    if data.len() < (POS_IDX + 4) * 4 {
        return;
    }
    let nf = data.len() / 4;
    // SAFETY: `data` is a live mapped buffer of at least nf*4 bytes; f32 is Pod.
    let f = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<f32>(), nf) };

    // Constant-buffer-shaped buffers only. The question this answers is whether such a
    // buffer is ever written at all: the first Unmap of several 896-byte buffers reads
    // all zeros, and a first observation cannot tell "written later" from "never".
    // Observing the first three per resource distinguishes those.
    if data.len() >= MIN_LEN && data.len() <= 4096 {
        let n = observe_count().lock().map_or(0, |mut g| {
            crate::cap_clear(&mut g);
            *g.entry(res).or_insert(0u32) += 1;
            g[&res]
        });
        if n <= 3 {
            let nf = data.len() / 4;
            let head: Vec<String> = (0..8usize)
                .map(|i| {
                    let v = if i < nf { f[i].to_bits() } else { 0 };
                    format!("{v:08x}")
                })
                .collect();
            log::info!(
                "cam: obs #{n} res={res:#x} len={} type={map_type} data={ptr:#x} head=[{}]",
                data.len(), head.join(" ")
            );
        }
    }

    // One-shot, from the path that decodes. Without this a silent no-op is
    // indistinguishable from a working pipeline: the resolve's own log line cannot see
    // a decode that happened on the other hook path.
    if !WATCH_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!(
            "cam: watch active in this image, section={}, min_len={}, buf_len={}",
            if shared().is_some() { "ok" } else { "FAILED" },
            MIN_LEN,
            data.len()
        );
    }

    match decode(f) {
        // publish() also bumps the decode counter, which lives in the section rather
        // than in a local static: the log line that reports it is emitted by the *other*
        // image, the one running the resolve, so a local counter would be invisible
        // exactly where it is needed.
        Ok(cam) => {
            // Which resource published, and how many distinct ones there are. About
            // twenty buffers per frame decode, so "last write wins" is not automatically
            // the main camera: a shadow or reflection camera carries the same shape with
            // a different projection. Without this the winner is anonymous.
            // Whether the driver ever bound this buffer to a hooked shader stage, and
            // how often it decodes. The main camera updates every frame and is consumed
            // by a draw; a probe may upload without ever being bound, and a second
            // projection at the same position may belong to a pass we do not care about.
            // Counting separates "once at startup" from "once per frame".
            let bound = crate::res_bound_at_stage(res);
            // "Ever bound" is true for every camera-shaped buffer after its second upload,
            // so the gate has to ask *when* it was bound. One frame of slack: the bind and
            // the Unmap both happen inside the frame being rendered, but the binding and
            // resolve sides advance the shared frame counter on their own sides.
            let bindf = crate::res_bound_frame(res);
            let now = unsafe { frame_index() };
            let bound_now = bindf.is_some_and(|f| now.wrapping_sub(f) <= 1);
            let n = decode_counts().lock().map_or(0, |mut g| {
                crate::cap_clear(&mut g);
                *g.entry(res).or_insert(0u64) += 1;
                g[&res]
            });
            if cam_select_enabled() {
                if bound_now {
                    unsafe { publish(res, &cam) };
                } else if camsel_skip_logged().lock().is_ok_and(|mut g| {
                    crate::cap_clear_set(&mut g);
                    g.insert(res)
                }) {
                    // One line per distinct buffer the filter throws away, so the run says
                    // which candidates were rejected and why.
                    log::info!(
                        "cam: camsel skip res={res:#x} len={} decodes #{n} bound={} bindf={} now={} {}",
                        data.len(), i32::from(bound),
                        bindf.map_or(String::from("-"), |f| f.to_string()), now,
                        if bound { "(ever bound, not this frame)" } else { "(never bound)" }
                    );
                }
                camsel_account(bound_now);
            } else {
                unsafe { publish(res, &cam) };
            }
            // Heartbeat every 2048 decodes on top of the fixed milestones: a hot
            // resource's decode timeline then has points dense enough to say WHEN
            // it stopped decoding, which the five milestones alone cannot.
            if n == 1 || n == 2 || n == 60 || n == 600 || n == 6000 || n.is_multiple_of(2048) {
                log::info!(
                    "cam: decode #{n} res={res:#x} len={} bound={} bindf={} now={} m00={:.6} m11={:.6}                      m22={:.6} m23={:.6} pos=({:.1},{:.1},{:.1})",
                    data.len(), i32::from(bound),
                    bindf.map_or(String::from("-"), |f| f.to_string()), now,
                    cam.m00, cam.m11, cam.m22, cam.m23,
                    cam.pos[0], cam.pos[1], cam.pos[2]
                );
            }
        }
        Err(why) => {
            let sec = shared();
            if let Some(p) = sec {
                unsafe { write_u64(p, OFF_REJECTS, read_u64(p, OFF_REJECTS) + 1) };
            }
            // The first rejection of each distinct *resource*, then every REJECT_LOG_EVERYth
            // one, with the guard values and the leading bytes that decided it. This is what
            // turns "241k rejects" into a diagnosis: it says which buffer failed, how it was
            // mapped, and whether the bytes were ever written at all.
            //
            // The repeat matters. A session that logged only first-rejections had 5.15M
            // rejects spread over 315 resources and could not say what was being rejected
            // *now* — and a buffer that decoded during scene init and starts failing in
            // gameplay is exactly the case a first-only log hides, because the resource was
            // already in the set.
            let rn = reject_counts().lock().map_or(0, |mut g| {
                crate::cap_clear(&mut g);
                *g.entry(res).or_insert(0u64) += 1;
                g[&res]
            });
            if reject_logged().lock().is_ok_and(|mut g| {
                crate::cap_clear_set(&mut g);
                g.insert(res)
            }) || rn.is_multiple_of(REJECT_LOG_EVERY)
            {
                let nf = data.len() / 4;
                let g = |i: usize| if i < nf { f[i] } else { 0.0 };
                let m00 = norm3(&[g(0), g(1), g(2)]);
                let m11a = norm3(&[g(4), g(5), g(6)]);
                let n3 = dot3(&[g(12), g(13), g(14)], &[g(12), g(13), g(14)]);
                let head: Vec<String> = (0..8usize)
                    .map(|i| format!("{:08x}", g(i).to_bits()))
                    .collect();
                // The position row itself, and the float after it. `head` stops at float 7
                // and the position lives at 152, so a rejection could not say whether the
                // buffer holds a real position there or a different field altogether.
                let posrow: Vec<String> = (POS_IDX..POS_IDX + 5)
                    .map(|i| format!("{:08x}", g(i).to_bits()))
                    .collect();
                // --- measurement fields (session 53) ---
                // Why this line can now answer "what is being rejected, and against what":
                //  * tol/pwdev: the (now non-gating) pos_w tolerance and float 155's
                //    deviation from 1.0, kept purely as a diagnostic of that dynamic field.
                //  * nz: nonzero float count over the matrix head and the position row.
                //    nz=0 means the buffer was mapped but never written (the §11.0
                //    zero-position case); nz>0 with a failing guard means written content
                //    the guard rejects — the two causes, told apart on one line.
                //  * wasdec: how many times THIS resource decoded successfully before.
                //    >0 is the "decoded at scene init, starts failing in gameplay" case
                //    that a first-rejection-only log hides.
                //  * pubres/same/pubf/nxt/age: which resource published the camera the
                //    resolve is stuck on, whether this reject IS that resource, and how
                //    stale the published camera is (nxt - pubframe) at this instant. Every
                //    reject line is now placed on the frozen-camera timeline.
                //  * pub/d: the published camera's m00/m11 and this candidate's deltas, so
                //    "is the rejected 896-byte buffer the scene camera or a different
                //    structure sharing its size" (§2c) is answered per line: d near zero
                //    means same projection scalars, an order of magnitude off means not.
                let tol = pos_w_tol();
                let pw = g(POS_IDX + 3);
                let nz = (0..16usize).chain(POS_IDX..POS_IDX + 4)
                    .filter(|&i| g(i) != 0.0)
                    .count();
                let wasdec = decode_counts().lock().map_or(0, |g| g.get(&res).copied().unwrap_or(0));
                let (pubres, pubf, pub_m00, pub_m11) = match sec {
                    Some(p) => unsafe {
                        (
                            read_u64(p, OFF_RES),
                            read_u32(p, OFF_PUBFRAME),
                            read_f32(p, OFF_CAM),
                            read_f32(p, OFF_CAM + 4),
                        )
                    },
                    None => (0u64, 0u32, 0.0f32, 0.0f32),
                };
                let nxt = unsafe { frame_index() };
                log::info!(
                    "cam: reject #{rn} res={res:#x} len={} type={map_type} why={why} \
                     tol={} pwdev={} nz={} wasdec={} \
                     pubres={pubres:#x} same={} pubf={} nxt={} age={} \
                     pub=({:.6},{:.6}) d=({:.6},{:.6}) \
                     pos_w={} f3={} f7={} f15={} f11={:.6} m00={:.6} m11abs={:.6} n3={:.6} \
                     head=[{}] posrow=[{}]",
                    data.len(), tol, (pw - 1.0).abs(), nz, wasdec,
                    (res as u64) == pubres, pubf, nxt, nxt.wrapping_sub(pubf),
                    pub_m00, pub_m11, m00 - pub_m00, m11a - pub_m11.abs(),
                    pw, g(3), g(7), g(15), g(11), m00, m11a, n3,
                    head.join(" "), posrow.join(" ")
                );
            }
        }
    }
}

/// Unbound resources whose camsel skip has already been logged, so a probe buffer that
/// Unmaps every frame still says something readable.
fn camsel_skip_logged() -> &'static Mutex<std::collections::HashSet<usize>> {
    static S: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Per-frame tally of decodes and bound publishes under camsel.
struct CamselFrame {
    frame: u32,
    decodes: u64,
    bound: u64,
    logged: u32,
}

static CAMSEL_FRAME: Mutex<Option<CamselFrame>> = Mutex::new(None);

/// A frame that decoded cameras but published none means the bound filter threw away
/// everything — including, possibly, the scene camera, which would leave the resolve
/// running on a stale or absent camera. Say so, for the first few frames only.
fn camsel_account(bound: bool) {
    let f = unsafe { frame_index() };
    if let Ok(mut g) = CAMSEL_FRAME.lock() {
        let st = g.get_or_insert(CamselFrame { frame: f, decodes: 0, bound: 0, logged: 0 });
        if st.frame != f {
            if st.decodes > 0 && st.bound == 0 && st.logged < 3 {
                st.logged += 1;
                log::info!(
                    "cam: camsel frame {} decoded {} camera(s), published none — the scene camera may not be bound to a hooked stage",
                    st.frame, st.decodes
                );
            }
            st.frame = f;
            st.decodes = 0;
            st.bound = 0;
        }
        st.decodes += 1;
        if bound {
            st.bound += 1;
        }
    }
}

/// Per-resource decode counts, so a resource that updates every frame is told apart
/// from one that uploaded a single projection at startup.
fn decode_counts() -> &'static Mutex<std::collections::HashMap<usize, u64>> {
    static D: OnceLock<Mutex<std::collections::HashMap<usize, u64>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Per-resource Unmap observation counts, for the `cam: obs` lines above.
fn observe_count() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    static C: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Re-log a resource's rejection this often, so a buffer that decodes during scene init
/// and starts failing in gameplay is still attributable. Bounded: 5.15M rejects over ~315
/// resources is ~1.3k lines at this spacing.
const REJECT_LOG_EVERY: u64 = 4096;

/// Per-resource rejection counts, for the periodic re-log above.
fn reject_counts() -> &'static Mutex<std::collections::HashMap<usize, u64>> {
    static C: OnceLock<Mutex<std::collections::HashMap<usize, u64>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Resources whose first rejection has already been logged, so a run that rejects the
/// same buffer a hundred thousand times still says something readable.
fn reject_logged() -> &'static Mutex<std::collections::HashSet<usize>> {
    static R: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Sizes of the per-resource camera maps, for the verbose map-size heartbeat.
pub(crate) fn cam_map_sizes() -> String {
    format!(
        "cam: obs={} decode={} camsel_skip={} reject={} rej_logged={}",
        observe_count().lock().map_or(0, |g| g.len()),
        decode_counts().lock().map_or(0, |g| g.len()),
        camsel_skip_logged().lock().map_or(0, |g| g.len()),
        reject_counts().lock().map_or(0, |g| g.len()),
        reject_logged().lock().map_or(0, |g| g.len()),
    )
}

static WATCH_LOGGED: AtomicBool = AtomicBool::new(false);

/// Why the resolve sees no camera. Reported by the reading image, which otherwise has
/// no way to tell "nothing decoded" from "the section is not shared" from "the watch
/// never turned on in this process".
#[must_use]
pub fn diagnose() -> String {
    let p = shared();
    let (valid, d, r) = match p {
        Some(p) => unsafe { (read_u32(p, OFF_VALID), read_u64(p, OFF_DECODES), read_u64(p, OFF_REJECTS)) },
        None => (0u32, 0u64, 0u64),
    };
    format!(
        "watch={} section={} valid={} decodes={} rejects={}",
        watch_enabled(),
        if p.is_some() { "ok" } else { "FAILED" },
        valid, d, r
    )
}

/// `Err` carries the guard that rejected the buffer, so a live rejection can be
/// attributed instead of merely counted. Counting alone proved nothing: 241k buffers
/// were rejected and the first one seen was 896 bytes — the camera's own size.
/// Position-W tolerance. No longer gates acceptance: Run-1 measurement showed float 155
/// is a dynamic field (drifts to ~1.20-1.27 in gameplay, shared across several buffers),
/// not the position's `w`, so gating on it rejected the real scene camera after 947k good
/// decodes. Retained only so the reject log can still report the deviation (`pwdev=`).
fn pos_w_tol() -> f32 {
    crate::cfg::pos_w_tol()
}

fn decode(f: &[f32]) -> Result<Camera, &'static str> {
    decode_with(f, m11_sign())
}

/// Pure core of [`decode`]: `m11_sign` arrives as a parameter instead of being read from
/// the cfg section, so every guard below is unit-testable without shared state. `decode`
/// is the only production caller.
fn decode_with(f: &[f32], m11_sign: f32) -> Result<Camera, &'static str> {
    // Float 155, immediately after the position at 152..154, used to be gated as the
    // position's `w` == 1.0. Run-1 measurement disproved that: it is a dynamic field that
    // drifts to ~1.20-1.27 during gameplay and is shared across buffers, so it identifies
    // no camera, and the gate rejected the real scene camera. The structural guards below
    // are what single out the camera; arbitrary buffers fail them.
    // P*R carries no translation, so the matrix's w column is empty except for m23.
    if f[3] != 0.0 || f[7] != 0.0 || f[15] != 0.0 {
        return Err("w_col");
    }

    let mut head = [[0f32; 3]; 4];
    for r in 0..4 {
        head[r] = [f[r * 4], f[r * 4 + 1], f[r * 4 + 2]];
    }
    let m00 = norm3(&head[0]);
    let m11_abs = norm3(&head[1]);
    let n3 = dot3(&head[3], &head[3]);
    if !(m00 > 1e-4 && m11_abs > 1e-4 && n3 > 1e-8) {
        return Err("norms");
    }
    // row2.head = -m22 * row3.head, so the dot product gives m22.
    let m22 = -dot3(&head[2], &head[3]) / n3;
    let m23 = f[11];
    // m23 is a projection term (about -zn); anything larger is not this buffer.
    // Negated form on purpose: a NaN comparison must fail the guard, which `>=` would pass.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]  // negated form deliberate: NaN must fail the guard
    if !(m23.abs() < 1.0) || !(m22.abs() > 1e-4) {
        return Err("m22m23");
    }

    // A camera standing exactly on the world origin has not been filled in. FC3's world
    // coordinates run into the thousands, so (0,0,0) is an unwritten or identity buffer,
    // not somewhere the player is. Publishing one is what latched the resolve onto a
    // frozen camera (m00=m11=1, pitch +90) for twenty-one straight minutes: publish() is
    // last-write-wins, and once the real camera stopped updating, this one held the slot.
    // Rejecting it costs nothing when the camera is genuinely static, because a static
    // camera reprojects to itself and any correct value gives the same answer.
    let pos = [f[POS_IDX], f[POS_IDX + 1], f[POS_IDX + 2]];
    if pos[0] == 0.0 && pos[1] == 0.0 && pos[2] == 0.0 {
        return Err("identity");
    }

    let s = m11_sign;
    let r = [
        [head[0][0] / m00, head[0][1] / m00, head[0][2] / m00],
        [s * head[1][0] / m11_abs, s * head[1][1] / m11_abs, s * head[1][2] / m11_abs],
        [-head[3][0], -head[3][1], -head[3][2]],
    ];

    // Falsifiable: the decoded rows must be orthonormal. Arbitrary buffers fail here.
    for i in 0..3 {
        if (norm3(&r[i]) - 1.0).abs() > ORTHO_TOL {
            return Err("ortho_norm");
        }
        for j in (i + 1)..3 {
            if dot3(&r[i], &r[j]).abs() > ORTHO_TOL {
                return Err("ortho_dot");
            }
        }
    }

    Ok(Camera {
        m00,
        m11: s * m11_abs,
        m22,
        m23,
        r,
        pos,
    })
}

/// V = [R | -R*p], then VP = P*V. Row-major, matching the shader's layout.
///
/// `jitter` is the NDC offset the frame was rendered with. In view-space P the offset
/// belongs in column 2: clip.x = m00*`x_view` + P[0][2]*`z_view`, and w = -`z_view`, so
/// P[0][2] = -jx contributes exactly +jx*w and nothing depth-dependent. Baking it into
/// the matrix that becomes the *next* frame's `vp_prev` is what keeps the history chain
/// consistent — each stored matrix already carries the offset its own frame used.
/// World -> view, built from the decoded camera. Exposed separately so the provenance
/// diagnostic can check inv(V) against the V it claims to invert, rather than trusting
/// that the two were built from the same rows by construction.
fn build_v(cam: &Camera) -> M4 {
    let t = [
        -dot3(&cam.r[0], &cam.pos),
        -dot3(&cam.r[1], &cam.pos),
        -dot3(&cam.r[2], &cam.pos),
    ];
    [
        [cam.r[0][0], cam.r[0][1], cam.r[0][2], t[0]],
        [cam.r[1][0], cam.r[1][1], cam.r[1][2], t[1]],
        [cam.r[2][0], cam.r[2][1], cam.r[2][2], t[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn build_vp(cam: &Camera, jitter: Option<(f32, f32)>) -> M4 {
    let v = build_v(cam);
    let (jx, jy) = jitter.unwrap_or((0.0, 0.0));
    let p: M4 = [
        [cam.m00, 0.0, -jx, 0.0],
        [0.0, cam.m11, -jy, 0.0],
        [0.0, 0.0, cam.m22, cam.m23],
        [0.0, 0.0, -1.0, 0.0],
    ];
    let mut out = [[0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = (0..4).map(|k| p[i][k] * v[k][j]).sum();
        }
    }
    out
}

/// inv(V), the world-from-view matrix of the current frame.
///
/// `inv(V) = [R^T | pos]`, exact because the decode rejects anything whose rows are not
/// orthonormal. The translation is `+pos`, not `-R^T pos`: V maps a world point p to
/// `R*p - R*pos`, so its inverse maps a view point x back to `R^T*x + pos`. Getting that
/// sign wrong offsets every reprojected pixel by twice the camera position.
///
/// This is deliberately *not* `inv(VP)`. `cond(VP)` measures 4.4e7 on this camera,
/// because zn=0.1 against zf~=7993 spans world units of thousands against clip units of
/// ~1; in float32 the composed inverse leaves a residual of 0.26 even for numpy's own.
/// `inv(V)` alone has unit rotation and a translation of ~1254, so handing it to the
/// shader separately keeps every intermediate bounded. `tools/check_vp_inv.py` checks the
/// product against a numeric inverse.
fn inv_view(cam: &Camera) -> M4 {
    let mut out = [[0f32; 4]; 4];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = match (i, j) {
                (3, 3) => 1.0,
                (3, _) => 0.0,
                (_, 3) => cam.pos[i],
                _ => cam.r[j][i],
            };
        }
    }
    out
}

/// What the resolve needs for one present.
pub struct PresentMatrices {
    /// World space <- view space, current frame. Bounded intermediates; see `inv_view`.
    pub inv_view_cur: M4,
    /// World space -> clip space of the frame history was drawn with.
    pub vp_prev: M4,
    /// The current projection's own entries (m00, m11, m22, m23). The shader needs them
    /// to recover `w` from the depth buffer: `z_view = -m23 / (z_ndc + m22)`, and
    /// `w = -z_view`. Without them an unprojection has no way to scale the clip vector.
    pub proj_cur: [f32; 4],
    /// The offset the current frame was rendered with, in pixels. `ReconstructView` has to
    /// remove it from the NDC it recovers from depth, or every reprojected pixel lands
    /// off by the jitter. gJitterPrev stays zero: the previous frame's offset is already
    /// baked into `vp_prev`, so the shader has nothing to undo there.
    pub jitter_cur: [f32; 4],
    /// The frame index `inv_view_cur` was built from, and the one `vp_prev` came from.
    /// Reported so a run can rule out pairing the current frame's depth with a stale
    /// camera: if these are equal, or if prev lags cur by more than one, the two frames
    /// being reprojected against each other are not adjacent. `u32::MAX` means "none yet".
    pub cam_frame: u32,
    pub prev_frame: u32,
    /// True when no new camera was published between this Present and the previous one.
    /// `take_for_present` rebuilds `inv_view_cur` from the last published camera every
    /// Present regardless, so without this the matrices are labelled current while
    /// describing a camera the game has not rendered with — and `cam_frame`/`prev_frame`
    /// cannot see it, because both advance from `frame_index()` rather than from the
    /// publication.
    pub stale: bool,

    // --- Provenance -------------------------------------------------------------
    // The question these answer is not "are the matrices sane" but "are the matrices the
    // shader consumes the same ones the decoder produced, and where did they come from".
    // Carried on the struct rather than re-read from the shared section afterwards, so
    // the values cannot drift between the decode and the upload.
    /// Resource the camera bytes were decoded from.
    pub cam_res: u64,
    /// The decoded projection scalars (m00, m11, m22, m23), for tying the matrices back
    /// to their source in one log line.
    pub cam_m: [f32; 4],
    pub cam_pos: [f32; 3],
    /// max |V * inv(V) - I|. Near zero means `inv_view` really inverts the V these rows
    /// describe; it is not tautological, because `inv_view` builds from r/pos while V is
    /// composed separately.
    pub inv_residual: f32,
    /// VP * (pos, 1). Must be (0, 0, m23, 0): the camera origin sits at the principal
    /// point, one near-plane unit down the axis. A nonzero x or y means the rotation and
    /// translation do not describe the same camera.
    pub vp_at_pos: [f32; 4],
    /// Whether every matrix entry handed to the shader is finite.
    pub finite: bool,
}

/// (current, previous) frame matrices for the resolve. The previous slot is the matrix
/// of the frame presented immediately before this one, which is what history was drawn
/// with. Set after reading, so the frame just presented becomes the next frame's previous.
pub fn take_for_present() -> Option<PresentMatrices> {
    if !watch_enabled() {
        return None;
    }
    let cam = unsafe { subscribe() }?;
    // Matrix and frame index are read under one lock, so they cannot describe different
    // frames. A poisoned lock drops the history rather than inventing one.
    let (prev, prev_k) = match CAM_PREV.lock() {
        Ok(g) => match *g {
            Some(p) => (Some(p.vp), p.frame),
            None => (None, u32::MAX),
        },
        Err(_) => (None, u32::MAX),
    };
    // The frame index is read here, before advancing: d3d11 patched this frame's buffer
    // with the same index, so both sides agree on which offset was rendered.
    let k = unsafe { frame_index() };
    // Gated on the same flag the buffer patcher reads. Reporting an offset the game never
    // rendered with makes the shader un-invert a jitter that is not in the image, so a
    // Jit=0 run carries a permanent sub-pixel error and stops being a usable reference
    // for a Jit=1 run.
    let jit = if jitter_enabled() { unsafe { jitter_ndc(k) } } else { None };
    let cur = build_vp(&cam, jit);
    if let Ok(mut g) = CAM_PREV.lock() {
        *g = Some(PrevFrame { vp: cur, frame: k });
    }
    // Advance only once the frame has been consumed, so a present that finds no camera
    // does not skip an index the patcher is still using.
    unsafe { advance_frame() };
    let (px, py) = if jitter_enabled() { jitter_px(k) } else { (0.0, 0.0) };
    let inv = inv_view(&cam);

    // inv(V) * V must be the identity. Composed here rather than assumed: inv_view builds
    // from cam.r and cam.pos, and V is composed from the same rows by build_v, but a sign
    // or transpose slip in either would show up as a residual and not as a crash.
    let v = build_v(&cam);
    let mut inv_residual = 0.0f32;
    #[allow(clippy::needless_range_loop)] // reads matrix columns (inv[t][j]); iterator form would restructure the product
    for i in 0..4 {
        for j in 0..4 {
            let prod: f32 = (0..4).map(|t| v[i][t] * inv[t][j]).sum();
            let want = if i == j { 1.0 } else { 0.0 };
            inv_residual = inv_residual.max((prod - want).abs());
        }
    }

    // VP * (pos, 1) == (0, 0, m23, 0). Same check report() runs, computed on the matrix
    // the shader is about to receive rather than on a freshly built one.
    let mut vp_at_pos = [0.0f32; 4];
    for i in 0..4 {
        vp_at_pos[i] = cur[i][0] * cam.pos[0]
            + cur[i][1] * cam.pos[1]
            + cur[i][2] * cam.pos[2]
            + cur[i][3];
    }

    // Staleness: the publication count is read before this Present advances it, so a value
    // identical to the previous Present's means the decoder published nothing in between
    // and `cur` was rebuilt from a camera the game has not rendered with.
    let stamp = unsafe { cam_pub_stamp() };
    let stale = LAST_PUB_STAMP.swap(stamp, Ordering::Relaxed) == stamp;

    let finite = cur.iter().chain(inv.iter()).flatten().all(|x| x.is_finite());
    let (cam_res, cam_m, cam_pos) = shared().map_or(
        (0u64, [0.0f32; 4], [0.0f32; 3]),
        |p| unsafe {
            (
                read_u64(p, OFF_RES),
                [
                    read_f32(p, OFF_CAM),
                    read_f32(p, OFF_CAM + 4),
                    read_f32(p, OFF_CAM + 8),
                    read_f32(p, OFF_CAM + 12),
                ],
                [
                    read_f32(p, OFF_CAM + 52),
                    read_f32(p, OFF_CAM + 56),
                    read_f32(p, OFF_CAM + 60),
                ],
            )
        },
    );

    Some(PresentMatrices {
        inv_view_cur: inv,
        vp_prev: prev.unwrap_or(cur),
        proj_cur: [cam.m00, cam.m11, cam.m22, cam.m23],
        jitter_cur: [px, py, 0.0, 0.0],
        cam_frame: k,
        prev_frame: prev_k,
        stale,
        cam_res,
        cam_m,
        cam_pos,
        inv_residual,
        vp_at_pos,
        finite,
    })
}

#[must_use]
pub fn stats() -> (u64, u64) {
    match shared() {
        Some(p) => unsafe { (read_u64(p, OFF_DECODES), read_u64(p, OFF_REJECTS)) },
        None => (0, 0),
    }
}

// ---------------------------------------------------------------------------
// Sub-pixel jitter
// ---------------------------------------------------------------------------
//
// Accumulating frames that were rendered on the same pixel grid cannot sharpen
// anything: every frame samples the same point, so the average is a blur. The
// offset that turns accumulation into supersampling has to be *in the rendered
// image*, which means patching the projection the game draws with.
//
// Where the offset goes is the part that is easy to get wrong. The stored buffer
// is `P * R`, so its row 0 head is `m00 * R_row0`; adding a constant to element
// [0][2] scales with that element's z, i.e. it shifts by depth and warps the image
// instead of moving it. What moves a pixel is a term that multiplies `w`, and
// `w = -z_view = R_row2 . (pos - world)`. So the offset has to be spread across the
// whole row in proportion to `R_row2`:
//
//     row0[j] += jx * R_row2[j]      ->  clip.x += jx * w  ->  ndc.x += jx
//     row1[j] += jy * R_row2[j]      ->  clip.y += jy * w  ->  ndc.y += jy
//
// with `R_row2 = -row3.head`, which is already in the buffer. The w column
// (floats 3, 7, 15) stays zero, so the decode's own guards still accept the buffer.

/// A 2x2 grid at +-0.25 px. Four distinct sub-pixel positions, so four frames
/// together sample the area of one pixel rather than stacking on one point.
#[must_use]
pub fn jitter_px(k: u32) -> (f32, f32) {
    match k % 4 {
        0 => (-0.25, -0.25),
        1 => (0.25, -0.25),
        2 => (-0.25, 0.25),
        _ => (0.25, 0.25),
    }
}

#[must_use]
pub fn jitter_enabled() -> bool {
    // Jitter follows the TAA pause. An "off" segment has to be the plain game image:
    // leave the offset in and the raw frames stay sub-pixel shifted with nothing to
    // resolve them, so there is no stable baseline to compare the resolved ones to.
    if crate::taa::runtime_paused() {
        return false;
    }
    crate::cfg::jitter()
}

/// Camera provenance diagnostic (`FC3_TAA_CAMPROV=1`).
///
/// It answers one question and no others: are the matrices the resolve shader receives
/// the matrices the decoder produced, and which resource were they decoded from? That is
/// a different claim from "the camera is live", which the `taa: cam` line already covers,
/// and the two were previously conflated.
///
/// Rate-limited to the `taa: cam` cadence: at 120 FPS a per-frame line would bury the run
/// in log and trip the line budget before it said anything useful.
#[must_use]
pub fn camprov_enabled() -> bool {
    crate::cfg::camprov()
}

/// Frame index of the frame about to be rendered. Both images read this: d3d11 while
/// patching, the resolve before advancing, so they agree on which frame is which.
#[must_use]
///
/// # Safety
/// the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
pub unsafe fn frame_index() -> u32 {
    match shared() {
        Some(p) => read_u32(p, OFF_NXT),
        None => 0,
    }
}

/// Advance the shared frame counter by one.
///
/// # Safety
/// read-modify-write of one word in the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it. Both images advance the same counter; the wrapping arithmetic
/// tolerates interleaving.
pub unsafe fn advance_frame() {
    if let Some(p) = shared() {
        let i = read_u32(p, OFF_NXT);
        write_u32(p, OFF_NXT, i.wrapping_add(1));
    }
}

/// Publish the render size via the shared section. Named for what crosses the boundary:
/// the patcher reads it to convert a pixel offset into NDC.
///
/// # Safety
/// the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
#[allow(clippy::cast_precision_loss)]  // screen dimensions fit exactly in the f32 mantissa (well under 2^24)
pub unsafe fn set_size_shared(w: u32, h: u32) {
    if let Some(p) = shared() {
        write_f32(p, OFF_WH, w as f32);
        write_f32(p, OFF_WH + 4, h as f32);
    }
}

/// Frame `k`'s jitter in NDC units, or None until the render size is known.
/// The resolve needs pixels for the shader's own bookkeeping; the buffer patch
/// needs NDC, because that is the unit the projection matrix works in.
#[must_use]
///
/// # Safety
/// the shared section. `shared()` maps it on first call and it outlives every reader; the function only touches fixed-offset words in it.
pub unsafe fn jitter_ndc(k: u32) -> Option<(f32, f32)> {
    let w = if let Some(p) = shared() { read_f32(p, OFF_WH) } else { 0.0 };
    let h = if let Some(p) = shared() { read_f32(p, OFF_WH + 4) } else { 0.0 };
    // Negated form on purpose: a NaN comparison must fail the guard, which `<=` would pass.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]  // negated form deliberate: NaN must fail the guard
    if !(w > 0.0) || !(h > 0.0) {
        return None;
    }
    let (px, py) = jitter_px(k);
    Some((2.0 * px / w, 2.0 * py / h))
}

/// Resources already patched for a given frame. A buffer can be mapped and unmapped
/// more than once per frame, and patching on every Unmap would add the offset again
/// each time, doubling it and then some.
fn patched_frames() -> &'static Mutex<std::collections::HashMap<usize, u32>> {
    static P: OnceLock<Mutex<std::collections::HashMap<usize, u32>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Buffers the jitter patch has been asked about, split by whether the camera decode
/// accepted them. The second counter is the interesting one: every one of those was a
/// buffer the old guard admitted and the decode rejects, i.e. something that is not the
/// camera and must not be touched.
static PATCH_FIRST_LOGGED: AtomicBool = AtomicBool::new(false);
static SKIP_FIRST_LOGGED: AtomicBool = AtomicBool::new(false);

/// Count a jitter patch outcome. Written to the shared section so the image that runs
/// the resolve — and logs it — can see what the image that hooks Unmap did.
unsafe fn bump_patch(skip: bool) {
    if let Some(p) = shared() {
        let off = if skip { OFF_PATCH_SKIP } else { OFF_PATCH_OK };
        write_u64(p, off, read_u64(p, off) + 1);
    }
}

/// (patched, skipped) so far. Read by the resolve image, which cannot see the local
/// state of the image that hooks Unmap.
#[must_use]
pub fn patch_stats() -> (u64, u64) {
    match shared() {
        Some(p) => unsafe { (read_u64(p, OFF_PATCH_OK), read_u64(p, OFF_PATCH_SKIP)) },
        None => (0, 0),
    }
}

/// One line per *distinct* camera the patch accepts, ever, plus a count of how many
/// distinct resources have carried it.
///
/// This exists to answer the question the resolve cannot answer for itself. The
/// publisher settles on whichever camera-shaped buffer arrives first, and one run showed
/// three distinct `(m00, m11)` pairs sharing an identical position — different FOV or
/// aspect, i.e. genuinely different cameras, not one camera measured three ways. The
/// resolve reprojects against the camera it publishes; the jitter patch offsets whatever
/// `Unmap` hands it. If those two are not the same camera, then the subpixel offset is
/// baked into a projection the scene is not drawn with, the renderer sees an unshifted
/// grid every frame, and accumulating it changes nothing — which is what the A/B probe
/// measures. So the signatures have to be comparable on one page, and this is the half
/// the resolve side has no way to produce.
///
/// `m00`/`m11` are row *norms*, so they identify the projection's scale and are unchanged
/// by rotation. `pos` disambiguates cameras that differ only in where they sit.
fn log_patch_signature(cam: &Camera, res: usize) {
    #[allow(clippy::type_complexity)]  // diagnostic dedup key type; an alias would add indirection without clarity
    static SEEN: OnceLock<Mutex<std::collections::HashMap<(u32, u32), (u64, std::collections::HashSet<usize>)>>> =
        OnceLock::new();
    let key = (cam.m00.to_bits(), cam.m11.to_bits());
    let (n, nres) = SEEN
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .map_or((0, 0), |mut g| {
            if g.len() >= crate::RES_MAP_CAP {
                g.clear();
            }
            let e = g.entry(key).or_insert((0, std::collections::HashSet::new()));
            e.0 += 1;
            crate::cap_clear_set(&mut e.1);
            e.1.insert(res);
            (e.0, e.1.len())
        });
    if n == 1 {
        log::info!(
            "cam: jitter signature m00={:.6} m11={:.6} m22={:.6} m23={:.6} pos=({:.1},{:.1},{:.1})",
            cam.m00, cam.m11, cam.m22, cam.m23, cam.pos[0], cam.pos[1], cam.pos[2]
        );
    } else if n % 1000 == 0 {
        log::info!(
            "cam: jitter signature m00={:.6} m11={:.6} seen={} times over {} resources",
            cam.m00, cam.m11, n, nres
        );
    }
}

/// The cheapest of `decode()`'s guards, tested before reading the whole buffer.
///
/// Four volatile reads reject nearly every buffer on this path: the matrix's w column must
/// be empty, and `m23` must sit within a projection's range (about -zn). Only a buffer that
/// passes all four pays for the full 156-float read and the orthonormality check.
/// Cheap pre-filter, so it has to agree with `decode()` about which cheap guards to run.
/// It used to also test the position row's `w` (float 155); that field is dynamic and is no
/// longer a decode gate, so the hint dropped it too — if the two disagreed the jitter patch
/// would skip the very buffer that decodes.
unsafe fn camera_shape_hint(p: *mut u8) -> bool {
    read_f32(p, 3 * 4) == 0.0
        && read_f32(p, 7 * 4) == 0.0
        && read_f32(p, 15 * 4) == 0.0
        && read_f32(p, 11 * 4).abs() < 1.0
}

/// Add frame `k`'s jitter to a mapped camera buffer, in place. Returns true when the
/// offset was applied.
///
/// The buffer must pass the camera decode, not merely look matrix-shaped. Every mapped
/// buffer of at least `MIN_LEN` bytes reaches this hook, and the previous guard -- floats
/// 12..14 merely non-zero -- admitted shadow matrices and other uploads that share this
/// path. Because the dedup below is keyed per resource per frame, a *different* buffer
/// took the offset on different frames, which is what made shadows spazz and geometry
/// stretch into slivers across the viewport. Confirmed by A/B on one build: the only
/// difference was `FC3_TAA_JITTER`, and the artifacts disappeared.
///
/// `decode()`'s own guards are what exclude those: an empty w column, m23 within a
/// projection's range, a non-origin position, and orthonormal rows. Arbitrary buffers
/// fail them.
///
/// # Safety
/// `ptr` must point to a live, mapped, writable buffer region of at least
/// `len` bytes, and `len` must be the mapping's real size: the function
/// reads `POS_IDX+4` floats and writes the first 8 back in place.
pub unsafe fn patch_jitter(res: usize, ptr: usize, len: usize) -> bool {
    if !jitter_enabled() || len < MIN_LEN {
        return false;
    }
    let k = frame_index();
    // Dedup BEFORE the decode, so a resource is examined at most once per frame. The
    // decode reads 156 floats through read_volatile, which the compiler cannot cache or
    // vectorise; put it ahead of this check and it becomes a per-Unmap cost on every
    // buffer that is not the camera, forever. That ordering cost 7x framerate (110 ->
    // 15.6 FPS measured on the same build and scene).
    if patched_frames()
        .lock()
        .is_ok_and(|mut g| {
            crate::cap_clear(&mut g);
            if g.get(&res) == Some(&k) {
                true // already examined this frame
            } else {
                g.insert(res, k);
                false
            }
        })
    {
        return false;
    }
    let Some((jx, jy)) = jitter_ndc(k) else { return false };
    let p = ptr as *mut u8;
    if !camera_shape_hint(p) {
        bump_patch(true);
        if !SKIP_FIRST_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "cam: jitter patch skipped res={res:#x} len={len}: not the camera \
                 (shape hint failed; first of many)"
            );
        }
        return false;
    }
    let mut f = [0f32; POS_IDX + 4];
    for (i, slot) in f.iter_mut().enumerate() {
        *slot = read_f32(p, i * 4);
    }
    let Ok(cam) = decode(&f) else {
        bump_patch(true);
        if !SKIP_FIRST_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!(
                "cam: jitter patch skipped res={res:#x} len={len}: not the camera \
                 (decode rejected; first of many)"
            );
        }
        return false;
    };
    bump_patch(false);
    if !PATCH_FIRST_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!(
            "cam: jitter patch applied res={res:#x} jx={jx:.3e} jy={jy:.3e} frame={k}"
        );
    }
    log_patch_signature(&cam, res);
    let get = |i: usize| -> f32 { f[i] };
    // row3.head is the negated view axis.
    let r2 = [-get(12), -get(13), -get(14)];
    // Negated, and the sign is not arbitrary. row3.head is -R_row2, so adding
    // `A * R_row2` to row 0 changes clip.x by A * (R_row2 . (world - pos)) = A * z_view
    // = -A * w, i.e. ndc.x moves by -A. The shader inverts +jx, so A must be -jx.
    // tools/jitter_check.py measures both: -jx reprojects to 3.6e-15, +jx to 2.3e-3,
    // which is roughly three pixels of smear at 1280 wide -- enough to turn TAA into
    // the smear it exists to remove.
    for (j, r) in r2.iter().enumerate() {
        write_f32(p, j * 4, get(j) - jx * r);
        write_f32(p, (4 + j) * 4, get(4 + j) - jy * r);
    }
    true
}

/// A live self-check of the decode, in the game's own numbers rather than offline.
///
/// `VP * (pos, 1)` must land on `(0, 0, m23, 0)`: the camera's own origin sits at the
/// principal point, one near-plane unit down the axis, so `w = -z_view = 0` and
/// `z = m22*0 + m23`. If the live decode disagrees with the offline one in
/// `tools/check_vp.py`, the plumbing — not the math — is what broke.
#[must_use]
pub fn report() -> Option<String> {
    let cam = unsafe { subscribe() }?;
    let vp = build_vp(&cam, None);
    let mut clip = [0f32; 4];
    for i in 0..4 {
        clip[i] = vp[i][0] * cam.pos[0]
            + vp[i][1] * cam.pos[1]
            + vp[i][2] * cam.pos[2]
            + vp[i][3];
    }
    // Orientation, because it is the half of the camera that reprojection actually
    // depends on. m00/m11 are row *norms*, so they cannot change when the camera merely
    // rotates — a report without these cannot tell a live camera from a frozen one.
    // Forward is -R_row2, the view axis settled by the +/-10 frustum probe.
    let fwd = [-cam.r[2][0], -cam.r[2][1], -cam.r[2][2]];
    let yaw = fwd[2].atan2(fwd[0]).to_degrees();
    let pitch = (-fwd[1]).atan2((fwd[0] * fwd[0] + fwd[2] * fwd[2]).sqrt()).to_degrees();
    let (d, r) = stats();
    let (winner, pubframe) = shared().map_or((0u64, 0u32), |p| unsafe {
        (read_u64(p, OFF_RES), read_u32(p, OFF_PUBFRAME))
    });
    // pubframe beside nxt is the stale-camera test on one line: if pubframe is frozen
    // while nxt keeps running, the camera being reprojected against is not this frame's.
    let nxt = unsafe { frame_index() };
    Some(format!(
        "cam res={winner:#x} pubframe={pubframe} nxt={nxt} m00={:.6} m11={:.6} m22={:.6} m23={:.6} pos=({:.1},{:.1},{:.1}) \
         fwd=({:+.3},{:+.3},{:+.3}) yaw={:+.1} pitch={:+.1} \
         vp*pos=({:.2e},{:.2e},{:.6},{:.2e}) decodes={} rejects={}",
        cam.m00, cam.m11, cam.m22, cam.m23, cam.pos[0], cam.pos[1], cam.pos[2],
        fwd[0], fwd[1], fwd[2], yaw, pitch,
        clip[0], clip[1], clip[2], clip[3], d, r
    ))
}

// ---------------------------------------------------------------------------
// Unit tests: the decode guards and the camera matrix builders. Pure logic
// only — nothing here touches the shared section, WinAPI, or the environment.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn valid_cam() -> Camera {
        Camera {
            m00: 0.8,
            m11: 1.4,
            m22: -0.5,
            m23: -0.1,
            r: [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            pos: [100.0, 200.0, 300.0],
        }
    }

    /// Build the float layout `decode` consumes from a camera: matrix rows
    /// [m00*r0 | 0], [m11*r1 | 0], [-m22*r3head | m23], [-r2 | 0], then the
    /// position at `POS_IDX`. Inverse of the decode's own extraction, so the
    /// round-trip tests exercise the real field recovery, not a mirror of it.
    fn encode(cam: &Camera, pos_w: f32) -> Vec<f32> {
        let mut f = vec![0.0f32; POS_IDX + 4];
        let head3 = [-cam.r[2][0], -cam.r[2][1], -cam.r[2][2]];
        let head2 = [-cam.m22 * head3[0], -cam.m22 * head3[1], -cam.m22 * head3[2]];
        let rows: [[f32; 3]; 4] = [
            [cam.m00 * cam.r[0][0], cam.m00 * cam.r[0][1], cam.m00 * cam.r[0][2]],
            [cam.m11 * cam.r[1][0], cam.m11 * cam.r[1][1], cam.m11 * cam.r[1][2]],
            head2,
            head3,
        ];
        for r in 0..4 {
            f[r * 4] = rows[r][0];
            f[r * 4 + 1] = rows[r][1];
            f[r * 4 + 2] = rows[r][2];
        }
        f[11] = cam.m23;
        f[POS_IDX] = cam.pos[0];
        f[POS_IDX + 1] = cam.pos[1];
        f[POS_IDX + 2] = cam.pos[2];
        f[POS_IDX + 3] = pos_w;
        f
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-6
    }

    fn expect_err(f: &[f32], sign: f32) -> &'static str {
        match decode_with(f, sign) {
            Err(guard) => guard,
            Ok(_) => panic!("expected rejection, got Ok"),
        }
    }

    #[test]
    fn decode_round_trips_a_camera() {
        let cam = valid_cam();
        let out = decode_with(&encode(&cam, 1.0), 1.0).expect("valid buffer decodes");
        assert!(close(out.m00, cam.m00) && close(out.m11, cam.m11));
        assert!(close(out.m22, cam.m22) && close(out.m23, cam.m23));
        for i in 0..3 {
            for j in 0..3 {
                assert!(close(out.r[i][j], cam.r[i][j]), "r[{i}][{j}]");
            }
            assert!(close(out.pos[i], cam.pos[i]), "pos[{i}]");
        }
    }

    #[test]
    fn decode_round_trips_a_rotated_camera() {
        // 90-degree rotation about z, with the in-world projection scalars the
        // audit observed (m00=0.804_380, m11=1.430_009) at a realistic position.
        let cam = Camera {
            m00: 0.804_380,
            m11: 1.430_009,
            m22: -0.25,
            m23: -0.1,
            r: [
                [0.0, -1.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            pos: [1254.0, -37.5, 89.25],
        };
        let out = decode_with(&encode(&cam, 1.0), 1.0).expect("decodes");
        assert!(close(out.m00, cam.m00) && close(out.m11, cam.m11));
        assert!(close(out.m22, cam.m22) && close(out.m23, cam.m23));
        for i in 0..3 {
            for j in 0..3 {
                assert!(close(out.r[i][j], cam.r[i][j]));
            }
        }
    }

    #[test]
    fn decode_ignores_position_w_float_155() {
        // Regression for the Run-1 reject: float 155 is a dynamic field, not the position's
        // `w`. The real scene camera was rejected once it drifted to ~1.26. Any value there
        // must still decode — the structural guards, not this float, decide acceptance.
        let cam = valid_cam();
        for pw in [1.0f32, 1.1, 1.2578, 1.5, 0.0, -3.0, 12.0] {
            assert!(decode_with(&encode(&cam, pw), 1.0).is_ok(), "pos_w={pw} must decode");
        }
    }

    #[test]
    fn decode_rejects_nonzero_w_column() {
        let cam = valid_cam();
        let mut f = encode(&cam, 1.0);
        f[3] = 1.0; // P*R carries no translation; a nonzero w column is not it.
        assert_eq!(expect_err(&f, 1.0), "w_col");
    }

    #[test]
    fn decode_rejects_degenerate_row_norms() {
        let cam = valid_cam();
        let mut f = encode(&cam, 1.0);
        f[0] = 0.0;
        f[1] = 0.0;
        f[2] = 0.0; // m00 decodes to 0, below the 1e-4 floor.
        assert_eq!(expect_err(&f, 1.0), "norms");
    }

    #[test]
    fn decode_rejects_out_of_range_m22_and_m23() {
        let cam = valid_cam();
        let mut f = encode(&cam, 1.0);
        f[11] = 2.0; // m23 is about -zn; anything >= 1 is not this buffer.
        assert_eq!(expect_err(&f, 1.0), "m22m23");
        // m22 collapsing to zero (row2 head orthogonal to row3 head) also fails.
        let mut cam0 = valid_cam();
        cam0.m22 = 0.0;
        assert_eq!(expect_err(&encode(&cam0, 1.0), 1.0), "m22m23");
    }

    #[test]
    fn decode_rejects_the_identity_position() {
        // A camera standing exactly on the world origin is unwritten or identity,
        // not a player location; publishing it latched a frozen resolve once.
        let mut cam = valid_cam();
        cam.pos = [0.0, 0.0, 0.0];
        assert_eq!(expect_err(&encode(&cam, 1.0), 1.0), "identity");
    }

    #[test]
    fn decode_rejects_non_unit_view_axis() {
        let cam = valid_cam();
        let mut f = encode(&cam, 1.0);
        // Scale row3's head to length 2: r[2] decodes to (0,0,2), norm 2.
        // m22 still recovers (head2 is orthogonal-consistent), so the failure
        // is the orthogonality guard itself.
        f[12] = 0.0;
        f[13] = 0.0;
        f[14] = -2.0;
        assert_eq!(expect_err(&f, 1.0), "ortho_norm");
    }

    #[test]
    fn decode_rejects_non_orthogonal_rotation_rows() {
        // Two unit rows that are not perpendicular: r1 = (0.6, 0.8, 0).
        let cam = Camera {
            m00: 0.8,
            m11: 1.4,
            m22: -0.5,
            m23: -0.1,
            r: [
                [1.0, 0.0, 0.0],
                [0.6, 0.8, 0.0],
                [0.0, 0.0, 1.0],
            ],
            pos: [100.0, 200.0, 300.0],
        };
        assert_eq!(expect_err(&encode(&cam, 1.0), 1.0), "ortho_dot");
    }

    #[test]
    fn decode_applies_m11_sign() {
        let cam = valid_cam(); // r[1] = (0,1,0), m11 = 1.4
        // s = -1 flips the decoded row and negates m11.
        let out = decode_with(&encode(&cam, 1.0), -1.0).expect("decodes");
        assert!(close(out.m11, -1.4));
        assert!(close(out.r[1][1], -1.0));
        // s = +1 leaves it untouched.
        let out2 = decode_with(&encode(&cam, 1.0), 1.0).expect("decodes");
        assert!(close(out2.m11, 1.4));
        assert!(close(out2.r[1][1], 1.0));
    }

    #[test]
    fn norm3_and_dot3_basics() {
        assert!(close(norm3(&[3.0, 4.0, 0.0]), 5.0));
        assert!(close(norm3(&[0.0, 0.0, 0.0]), 0.0));
        assert!(close(dot3(&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]), 32.0));
        assert!(close(dot3(&[1.0, 0.0, 0.0], &[0.0, 1.0, 0.0]), 0.0));
    }

    fn mat_mul(a: &M4, b: &M4) -> M4 {
        let mut out = [[0f32; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                out[i][j] = (0..4).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        out
    }

    #[test]
    #[allow(clippy::float_cmp)]  // test asserts bit-exact expected constants
    fn build_v_is_rotation_plus_minus_rotation_times_position() {
        let cam = Camera {
            m00: 0.8,
            m11: 1.4,
            m22: -0.5,
            m23: -0.1,
            r: [
                [0.0, -1.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            pos: [1.5, -2.5, 4.0],
        };
        let v = build_v(&cam);
        // Rotation rows are r itself.
        for (i, vrow) in v.iter().enumerate().take(3) {
            for (j, cell) in vrow.iter().enumerate().take(3) {
                assert!(close(*cell, cam.r[i][j]));
            }
        }
        // Translation is -R*pos: R*pos = (2.5, 1.5, 4) -> (-2.5, -1.5, -4).
        assert!(close(v[0][3], -2.5));
        assert!(close(v[1][3], -1.5));
        assert!(close(v[2][3], -4.0));
        assert_eq!(v[3], [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn inv_view_inverts_build_v() {
        let cam = Camera {
            m00: 0.804_380,
            m11: 1.430_009,
            m22: -0.25,
            m23: -0.1,
            r: [
                [0.0, -1.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            pos: [1254.0, -37.5, 89.25],
        };
        // V*inv(V) = I: the rotation is orthonormal by the decode's own guard,
        // and the translations cancel (R*pos - R*pos = 0).
        let p = mat_mul(&build_v(&cam), &inv_view(&cam));
        for (i, prow) in p.iter().enumerate() {
            for (j, cell) in prow.iter().enumerate() {
                let expect = if i == j { 1.0 } else { 0.0 };
                assert!((cell - expect).abs() < 1e-4, "V*inv(V)[{i}][{j}] = {cell}");
            }
        }
        // inv_view carries +pos (world-from-view), not -R^T*pos: the wrong sign
        // offsets every reprojected pixel by twice the camera position.
        let iv = inv_view(&cam);
        assert!(close(iv[0][3], cam.pos[0]));
        assert!(close(iv[1][3], cam.pos[1]));
        assert!(close(iv[2][3], cam.pos[2]));
    }

    #[test]
    fn build_vp_is_p_times_v_with_jitter_in_column_two() {
        let cam = Camera {
            m00: 2.0,
            m11: 3.0,
            m22: -0.5,
            m23: -0.1,
            r: [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            pos: [10.0, 20.0, 30.0],
        };
        // V = [I | -pos]. Hand-computed P*V (row-major):
        //   row0 = 2*v0        = [2, 0, 0, -20]
        //   row1 = 3*v1        = [0, 3, 0, -60]
        //   row2 = -0.5*v2 - 0.1*v3 = [0, 0, -0.5, 14.9]
        //   row3 = -v2         = [0, 0, -1, 30]
        let vp = build_vp(&cam, None);
        let expect: M4 = [
            [2.0, 0.0, 0.0, -20.0],
            [0.0, 3.0, 0.0, -60.0],
            [0.0, 0.0, -0.5, 14.9],
            [0.0, 0.0, -1.0, 30.0],
        ];
        for i in 0..4 {
            for j in 0..4 {
                assert!((vp[i][j] - expect[i][j]).abs() < 1e-4, "vp[{i}][{j}]");
            }
        }
        // Jitter (0.25, -0.25) enters P column 2 as (-jx, -jy) = (-0.25, +0.25),
        // shifting rows 0 and 1 by -0.25*v2 and +0.25*v2 respectively.
        let vpj = build_vp(&cam, Some((0.25, -0.25)));
        let expectj: M4 = [
            [2.0, 0.0, -0.25, -12.5],
            [0.0, 3.0, 0.25, -67.5],
            [0.0, 0.0, -0.5, 14.9],
            [0.0, 0.0, -1.0, 30.0],
        ];
        for i in 0..4 {
            for j in 0..4 {
                assert!((vpj[i][j] - expectj[i][j]).abs() < 1e-4, "vpj[{i}][{j}]");
            }
        }
    }
}