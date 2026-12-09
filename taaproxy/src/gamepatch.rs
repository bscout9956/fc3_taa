//! Runtime patches to `FC3_d3d11.dll` that stop gameplay input while the HUD is up.
//!
//! Why patching rather than hooking. `GHIDRA_FINDINGS.md` §9i established that gameplay
//! input is polled below the message layer: the keyboard through a buffered
//! `IDirectInputDevice8::GetDeviceData`, the mouse through a per-frame `GetCursorPos`.
//! §9j then recorded that the low-level-hook route failed in game — it suppressed zero
//! keys and froze the hardware cursor, which stuck the overlay's own pointer. Patching
//! the reader is the lever that sits at the same layer the input actually arrives on.
//!
//! The target and its exact bytes were read out of Ghidra before writing anything, and
//! both readings changed the patch:
//!
//!   * Ghidra addresses carry the 0x10000000 image base. `FUN_1160e140` is file RVA
//!     **0x160e140**; using 0x1160e140 as an RVA would land far outside the image and
//!     fault on the first write.
//!   * The prologue is `55 8B EC` (`push ebp; mov ebp,esp; and esp,-8`), three bytes.
//!     Both of the function's returns are **`ret 4`**, so it cleans four bytes of stack
//!     arguments. Replacing the prologue with a bare `ret` would leak four bytes per
//!     call and crash the game minutes later instead of failing cleanly. The patch is
//!     therefore `C2 04 00` — `ret 4` — which is also exactly three bytes, so nothing
//!     else has to be moved.
//!
//! Reversible by construction: the original bytes are saved before the write and put
//! back on teardown, and the section's protection is restored either way.
//!
//! Known risk, stated rather than hidden: the write is not atomic with respect to the
//! game thread, which calls this function once per frame. The window is microseconds,
//! but a fault inside it would take the game down.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

// ---------------------------------------------------------------------------
// Win32. Hand-declared; the project links no winapi dependency.
// ---------------------------------------------------------------------------

#[link(name = "kernel32")]
extern "system" {
    fn VirtualProtect(
        address: *mut c_void,
        size: usize,
        new_prot: u32,
        old_prot: *mut u32,
    ) -> i32;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
}

const PAGE_EXECUTE_READWRITE: u32 = 0x40;

/// File RVA of `FUN_1160e140`, the keyboard reader. See the module comment for how
/// this was derived and why it is not the Ghidra address.
const KB_FUNC_RVA: usize = 0x0160e140;
const KB_PATCH_LEN: usize = 3;
/// `ret 4`, matching both of the function's own returns.
const KB_PATCH_BYTES: [u8; KB_PATCH_LEN] = [0xC2, 0x04, 0x00];

static PATCHED: AtomicBool = AtomicBool::new(false);
/// The three original bytes, packed little-endian so they can live in an atomic.
static SAVED_BYTES: AtomicU32 = AtomicU32::new(0);
static FAIL_LOGGED: AtomicBool = AtomicBool::new(false);

/// Neutralise the keyboard reader. Called when the HUD opens; safe to call repeatedly.
pub unsafe fn apply() -> bool {
    if PATCHED.load(Ordering::Relaxed) {
        return true;
    }
    let mut name: Vec<u16> = "FC3_d3d11.dll".encode_utf16().collect();
    name.push(0);
    let base = unsafe { GetModuleHandleW(name.as_ptr()) };
    if base.is_null() {
        // The game loads this module as a static import, so a null handle means the
        // module name is wrong rather than that it is missing.
        log_once("FC3_d3d11.dll not found; keyboard patch not applied");
        return false;
    }

    let addr = ((base as usize) + KB_FUNC_RVA) as *mut c_void;
    let mut old = 0u32;
    if unsafe { VirtualProtect(addr, KB_PATCH_LEN, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        log_once(format!("VirtualProtect failed on keyboard reader at {addr:p}"));
        return false;
    }

    let mut saved = [0u8; KB_PATCH_LEN];
    std::ptr::copy_nonoverlapping(addr as *const u8, saved.as_mut_ptr(), KB_PATCH_LEN);
    SAVED_BYTES.store(
        (saved[0] as u32) | ((saved[1] as u32) << 8) | ((saved[2] as u32) << 16),
        Ordering::Relaxed,
    );

    std::ptr::copy_nonoverlapping(KB_PATCH_BYTES.as_ptr(), addr as *mut u8, KB_PATCH_LEN);

    let mut ignore = 0u32;
    unsafe {
        VirtualProtect(addr, KB_PATCH_LEN, old, &mut ignore);
    }
    PATCHED.store(true, Ordering::Relaxed);
    crate::log(format!(
        "taa: [patch] keyboard reader neutralised at {addr:p} (was {:02X} {:02X} {:02X}, now ret 4)",
        saved[0], saved[1], saved[2]
    ));
    true
}

/// Put the original bytes back. Called when the HUD closes.
pub unsafe fn revert() {
    if !PATCHED.load(Ordering::Relaxed) {
        return;
    }
    let packed = SAVED_BYTES.load(Ordering::Relaxed);
    let saved = [
        (packed & 0xFF) as u8,
        ((packed >> 8) & 0xFF) as u8,
        ((packed >> 16) & 0xFF) as u8,
    ];
    let mut name: Vec<u16> = "FC3_d3d11.dll".encode_utf16().collect();
    name.push(0);
    let base = unsafe { GetModuleHandleW(name.as_ptr()) };
    if base.is_null() {
        log_once("FC3_d3d11.dll not found; keyboard patch left in place");
        PATCHED.store(false, Ordering::Relaxed);
        return;
    }
    let addr = ((base as usize) + KB_FUNC_RVA) as *mut c_void;
    let mut old = 0u32;
    if unsafe { VirtualProtect(addr, KB_PATCH_LEN, PAGE_EXECUTE_READWRITE, &mut old) } != 0 {
        std::ptr::copy_nonoverlapping(saved.as_ptr(), addr as *mut u8, KB_PATCH_LEN);
        let mut ignore = 0u32;
        unsafe {
            VirtualProtect(addr, KB_PATCH_LEN, old, &mut ignore);
        }
    }
    PATCHED.store(false, Ordering::Relaxed);
    crate::log(format!(
        "taa: [patch] keyboard reader restored at {addr:p} ({:02X} {:02X} {:02X})",
        saved[0], saved[1], saved[2]
    ));
}

// ---------------------------------------------------------------------------
// Mouse: park the cursor instead of failing the poll.
//
// The first idea was to make GetCursorPos return FALSE, which skips FUN_11608da0's
// whole cursor block. That is wrong: the block is what resets this[0x13..0x17], so
// skipping it leaves those fields holding their previous values and the camera can keep
// drifting on stale deltas rather than stopping.
//
// Returning a *constant* position instead keeps the block running, so the fields are
// reset and rewritten every frame — just always to the same point. Whatever computes
// look deltas from consecutive positions then sees zero motion. ClipCursor still runs,
// and the game's own cursor stays wherever it was when the HUD opened rather than
// jumping to a fixed screen coordinate.
//
// Only one function in the module calls GetCursorPos (§9i), so repointing its IAT slot
// cannot affect anything else. This is a data write, not a code write, and restoring the
// saved pointer puts the original behaviour back exactly.
// ---------------------------------------------------------------------------

const GETCURSORPOS_IAT_RVA: usize = 0x01BE17A8;
const PAGE_READWRITE: u32 = 0x04;

#[repr(C)]
#[derive(Clone, Copy)]
struct POINT {
    x: i32,
    y: i32,
}

type GetCursorPosFn = unsafe extern "system" fn(*mut POINT) -> i32;

/// The real GetCursorPos, kept so the stub can learn the position once and freeze it.
static REAL_GCP: AtomicU32 = AtomicU32::new(0);
static PARK_X: AtomicI32 = AtomicI32::new(i32::MIN);
static PARK_Y: AtomicI32 = AtomicI32::new(0);
static MOUSE_PATCHED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn gcp_stub(pt: *mut POINT) -> i32 {
    let mut px = PARK_X.load(Ordering::Relaxed);
    if px == i32::MIN {
        // First call of this HUD session: learn where the cursor actually is, then
        // every later call reports that same point.
        let real = REAL_GCP.load(Ordering::Relaxed);
        if real != 0 {
            let f: GetCursorPosFn = unsafe { std::mem::transmute(real as *const c_void) };
            let mut p = POINT { x: 0, y: 0 };
            if unsafe { f(&mut p) } != 0 {
                PARK_X.store(p.x, Ordering::Relaxed);
                PARK_Y.store(p.y, Ordering::Relaxed);
            }
        }
        px = PARK_X.load(Ordering::Relaxed);
    }
    if px != i32::MIN {
        if !pt.is_null() {
            unsafe {
                *pt = POINT {
                    x: px,
                    y: PARK_Y.load(Ordering::Relaxed),
                };
            }
        }
        return 1;
    }
    // No real pointer to learn from: report success with a fixed point rather than
    // failing, so the caller's block still runs and resets its state.
    if !pt.is_null() {
        unsafe {
            *pt = POINT { x: 0, y: 0 };
        }
    }
    1
}

/// Park the cursor while the HUD is open. Independent of the keyboard patch.
pub unsafe fn apply_mouse() -> bool {
    if MOUSE_PATCHED.load(Ordering::Relaxed) {
        return true;
    }
    let mut name: Vec<u16> = "FC3_d3d11.dll".encode_utf16().collect();
    name.push(0);
    let base = unsafe { GetModuleHandleW(name.as_ptr()) };
    if base.is_null() {
        return false;
    }
    let slot = ((base as usize) + GETCURSORPOS_IAT_RVA) as *mut u32;
    let mut old = 0u32;
    if unsafe { VirtualProtect(slot as *mut c_void, 4, PAGE_READWRITE, &mut old) } == 0 {
        log_once("VirtualProtect failed on the GetCursorPos IAT slot");
        return false;
    }
    let saved = unsafe { *slot };
    if saved == 0 {
        unsafe {
            VirtualProtect(slot as *mut c_void, 4, old, &mut old);
        }
        return false;
    }
    REAL_GCP.store(saved, Ordering::Relaxed);
    PARK_X.store(i32::MIN, Ordering::Relaxed);
    PARK_Y.store(0, Ordering::Relaxed);
    unsafe {
        *slot = gcp_stub as *const c_void as u32;
        VirtualProtect(slot as *mut c_void, 4, old, &mut old);
    }
    MOUSE_PATCHED.store(true, Ordering::Relaxed);
    crate::log(format!(
        "taa: [patch] cursor parked (GetCursorPos IAT {slot:p} {:08x} -> stub)",
        saved
    ));
    true
}

/// Restore the original GetCursorPos pointer.
pub unsafe fn revert_mouse() {
    if !MOUSE_PATCHED.load(Ordering::Relaxed) {
        return;
    }
    let saved = REAL_GCP.load(Ordering::Relaxed);
    let mut name: Vec<u16> = "FC3_d3d11.dll".encode_utf16().collect();
    name.push(0);
    let base = unsafe { GetModuleHandleW(name.as_ptr()) };
    if base.is_null() {
        log_once("FC3_d3d11.dll not found; cursor patch left in place");
        MOUSE_PATCHED.store(false, Ordering::Relaxed);
        return;
    }
    let slot = ((base as usize) + GETCURSORPOS_IAT_RVA) as *mut u32;
    let mut old = 0u32;
    if unsafe { VirtualProtect(slot as *mut c_void, 4, PAGE_READWRITE, &mut old) } != 0 {
        unsafe {
            *slot = saved;
            VirtualProtect(slot as *mut c_void, 4, old, &mut old);
        }
    }
    MOUSE_PATCHED.store(false, Ordering::Relaxed);
    crate::log("taa: [patch] cursor unparked");
}

fn log_once(msg: impl AsRef<str>) {
    if !FAIL_LOGGED.swap(true, Ordering::Relaxed) {
        crate::log(format!("taa: [patch] {}", msg.as_ref()));
    }
}