//! Runtime patches to `FC3_d3d11.dll`: they stop gameplay input while the HUD is
//! up, and force the game's FXAA off by default.
//!
//! Why patching rather than hooking. `GHIDRA_FINDINGS.md` §9i established that gameplay
//! input is polled below the message layer. §9l then located both readers precisely:
//!
//!   * **Keyboard** — `FUN_1160e140` (file RVA `0x160e140`), reached only through a
//!     vtable, reads a buffered `GetDeviceData` off the `DirectInput` device at
//!     `param_1 + 0x2e28` and walks a 256-slot key table at `param_1 + 8`.
//!   * **Mouse** — `FUN_116094c0` (file RVA `0x16094c0`), vtable slot +7 of the mouse
//!     driver's vtable at file RVA `0x1f60c18` (stored into the input manager at
//!     offset `0x2e78` by the constructor `FUN_1161f990`). It reads a buffered
//!     `GetDeviceData` off the device at `param_1 + 0x2c`.
//!
//! Both are the same shape, and that is what made the mouse fixable the same way. The
//! earlier attempts failed because they aimed at the wrong layer:
//!
//!   * Parking `GetCursorPos` froze the *menu* pointer but not the camera — the in-game
//!     deltas arrive through `GetDeviceData`, never through the cursor position.
//!   * Swallowing every `WM_MOUSEMOVE` while the HUD was open was verified to work
//!     (2246 seen, 2246 withheld, the game's window proc never called) and the camera
//!     still turned — confirming the look is polled, not messaged.
//!
//! Both functions are `__thiscall` with one stack argument and a single `ret 4`, and both
//! open with the same three-byte prologue `55 8B EC`. So each patch is `C2 04 00`
//! (`ret 4`) over three bytes: nothing else has to move, and the stack is cleaned
//! exactly as the real function would. A bare `ret` would leak four bytes per call and
//! crash the game minutes later instead of failing cleanly.
//!
//! Reversible by construction: the original bytes are saved before the write and put
//! back on teardown, and the section's protection is restored either way.
//!
//! Known risk, stated rather than hidden: the write is not atomic with respect to the
//! game thread, which calls these functions once per frame. The window is microseconds,
//! but a fault inside it would take the game down. Stubbing the mouse update also skips
//! its first-call action-name registration, the same trade the keyboard patch makes.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::Mutex;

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
    fn GetCurrentProcess() -> *mut c_void;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
}

const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_READWRITE: u32 = 0x04;

/// `ret 4` — matches both readers' own single return.
const RET4: [u8; 3] = [0xC2, 0x04, 0x00];

/// File RVAs. Ghidra addresses carry the 0x10000000 image base, so the file RVA is
/// the Ghidra address minus that base; using the Ghidra address directly would land
/// outside the image and fault on the first write.
const KB_FUNC_RVA: usize = 0x0160_e140;
const MOUSE_FUNC_RVA: usize = 0x0160_94c0;
const PATCH_LEN: usize = RET4.len();

// ---------------------------------------------------------------------------
// The game reads FXAALevel before building the post state for the frame:
// cmp dword ptr [edi+0x390], 0; seta al. Comparing an unsigned value with zero
// never sets CF, so setb al always produces the engine's level-zero AA flags.
// Change only the condition byte. The preset value stays available to the game.
const AA_GATE_RVA: usize = 0x015C_1987;
const AA_GATE_EXPECT: [u8; 10] = [0x83, 0xBF, 0x90, 0x03, 0x00, 0x00, 0x00, 0x0F, 0x97, 0xC0];
const AA_CONDITION_OFFSET: usize = 8;
const AA_FORCE_OFF: u8 = 0x92;
const AA_FORCE_ON: u8 = 0x93; // setae after an unsigned comparison against zero

static KB_PATCHED: AtomicBool = AtomicBool::new(false);
static KB_SAVED: AtomicU32 = AtomicU32::new(0);
static MOUSE_PATCHED: AtomicBool = AtomicBool::new(false);
static MOUSE_SAVED: AtomicU32 = AtomicU32::new(0);
static AA_PATCHED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0x97);
static AA_ON: AtomicBool = AtomicBool::new(false);
static AA_SITE_MISMATCH: AtomicBool = AtomicBool::new(false);
static AA_PATCH_LOCK: Mutex<()> = Mutex::new(());
/// Separate from `MOUSE_PATCHED`: cursor parking and the mouse code patch are
/// independent, reversible operations and must not share one flag.
static CURSOR_PATCHED: AtomicBool = AtomicBool::new(false);
static FAIL_LOGGED: AtomicBool = AtomicBool::new(false);

/// Resolve the game module. It is a static import, so a null handle means the name is
/// wrong rather than that the module is missing.
fn module_base() -> Option<usize> {
    let mut name: Vec<u16> = "FC3_d3d11.dll".encode_utf16().collect();
    name.push(0);
    let base = unsafe { GetModuleHandleW(name.as_ptr()) };
    if base.is_null() {
        return None;
    }
    Some(base as usize)
}

/// Overwrite `patch.len()` bytes at `base + rva` with `patch`, returning the originals.
unsafe fn write_code<const N: usize>(base: usize, rva: usize, patch: &[u8; N]) -> Option<[u8; N]> {
    let addr = (base + rva) as *mut c_void;
    let mut old = 0u32;
    if unsafe { VirtualProtect(addr, patch.len(), PAGE_EXECUTE_READWRITE, &raw mut old) } == 0 {
        return None;
    }
    let mut saved = [0u8; N];
    std::ptr::copy_nonoverlapping(addr as *const u8, saved.as_mut_ptr(), patch.len());
    std::ptr::copy_nonoverlapping(patch.as_ptr(), addr.cast::<u8>(), patch.len());
    let mut ignore = 0u32;
    unsafe {
        VirtualProtect(addr, patch.len(), old, &raw mut ignore);
    }
    Some(saved)
}

/// Put previously saved bytes back and restore the section protection.
unsafe fn restore_code<const N: usize>(base: usize, rva: usize, saved: &[u8; N]) -> bool {
    let addr = (base + rva) as *mut c_void;
    let mut old = 0u32;
    if unsafe { VirtualProtect(addr, saved.len(), PAGE_EXECUTE_READWRITE, &raw mut old) } == 0 {
        return false;
    }
    std::ptr::copy_nonoverlapping(saved.as_ptr(), addr.cast::<u8>(), saved.len());
    let mut ignore = 0u32;
    unsafe {
        VirtualProtect(addr, saved.len(), old, &raw mut ignore);
    }
    true
}

fn pack(saved: [u8; PATCH_LEN]) -> u32 {
    (u32::from(saved[0])) | ((u32::from(saved[1])) << 8) | ((u32::from(saved[2])) << 16)
}

fn unpack(packed: u32) -> [u8; PATCH_LEN] {
    [
        (packed & 0xFF) as u8,
        ((packed >> 8) & 0xFF) as u8,
        ((packed >> 16) & 0xFF) as u8,
    ]
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

fn log_once(msg: impl AsRef<str>) {
    if !FAIL_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!("taa: [patch] {}", msg.as_ref());
    }
}

/// Neutralise the keyboard reader. Called when the HUD opens; safe to call repeatedly.
pub unsafe fn apply() -> bool {
    if KB_PATCHED.load(Ordering::Relaxed) {
        return true;
    }
    let Some(base) = module_base() else {
        log_once("FC3_d3d11.dll not found; keyboard patch not applied");
        return false;
    };
    if let Some(saved) = unsafe { write_code(base, KB_FUNC_RVA, &RET4) } {
        KB_SAVED.store(pack(saved), Ordering::Relaxed);
        KB_PATCHED.store(true, Ordering::Relaxed);
        log::info!(
            "taa: [patch] keyboard reader neutralised at {:p} (was {:02X} {:02X} {:02X}, now ret 4)",
            (base + KB_FUNC_RVA) as *const c_void, saved[0], saved[1], saved[2]
        );
        true
    } else {
        log_once("VirtualProtect failed on keyboard reader");
        false
    }
}

/// Put the keyboard reader's original bytes back. Called when the HUD closes.
pub unsafe fn revert() {
    if !KB_PATCHED.load(Ordering::Relaxed) {
        return;
    }
    KB_PATCHED.store(false, Ordering::Relaxed);
    let Some(base) = module_base() else {
        log_once("FC3_d3d11.dll not found; keyboard patch left in place");
        return;
    };
    let saved = unpack(KB_SAVED.load(Ordering::Relaxed));
    if unsafe { restore_code(base, KB_FUNC_RVA, &saved) } {
        log::info!(
            "taa: [patch] keyboard reader restored at {:p} ({:02X} {:02X} {:02X})",
            (base + KB_FUNC_RVA) as *const c_void, saved[0], saved[1], saved[2]
        );
    }
}

/// Neutralise the mouse reader — the in-game look producer. Same patch shape as the
/// keyboard: `ret 4` over the three-byte prologue.
pub unsafe fn apply_mouse_reader() -> bool {
    if MOUSE_PATCHED.load(Ordering::Relaxed) {
        return true;
    }
    let Some(base) = module_base() else {
        return false;
    };
    if let Some(saved) = unsafe { write_code(base, MOUSE_FUNC_RVA, &RET4) } {
        MOUSE_SAVED.store(pack(saved), Ordering::Relaxed);
        MOUSE_PATCHED.store(true, Ordering::Relaxed);
        log::info!(
            "taa: [patch] mouse reader neutralised at {:p} (was {:02X} {:02X} {:02X}, now ret 4)",
            (base + MOUSE_FUNC_RVA) as *const c_void, saved[0], saved[1], saved[2]
        );
        true
    } else {
        log_once("VirtualProtect failed on mouse reader");
        false
    }
}

/// Put the mouse reader's original bytes back.
pub unsafe fn revert_mouse_reader() {
    if !MOUSE_PATCHED.load(Ordering::Relaxed) {
        return;
    }
    MOUSE_PATCHED.store(false, Ordering::Relaxed);
    let Some(base) = module_base() else {
        log_once("FC3_d3d11.dll not found; mouse patch left in place");
        return;
    };
    let saved = unpack(MOUSE_SAVED.load(Ordering::Relaxed));
    if unsafe { restore_code(base, MOUSE_FUNC_RVA, &saved) } {
        log::info!(
            "taa: [patch] mouse reader restored at {:p} ({:02X} {:02X} {:02X})",
            (base + MOUSE_FUNC_RVA) as *const c_void, saved[0], saved[1], saved[2]
        );
    }
}

pub fn fxaa_mode() -> usize {
    if crate::cfg::fxaa_off() { 1 } else if AA_ON.load(Ordering::Relaxed) { 2 } else { 0 }
}

pub fn set_fxaa_mode(mode: usize) {
    AA_ON.store(mode == 2, Ordering::Relaxed);
    crate::cfg::set_fxaa_off(mode == 1);
}

fn fxaa_condition() -> u8 {
    match fxaa_mode() { 1 => AA_FORCE_OFF, 2 => AA_FORCE_ON, _ => AA_GATE_EXPECT[AA_CONDITION_OFFSET] }
}

/// Synchronize the FXAA override at initialization and at the Present boundary.
pub unsafe fn sync_fxaa() {
    if AA_SITE_MISMATCH.load(Ordering::Relaxed)
        || fxaa_condition() == AA_PATCHED.load(Ordering::Relaxed)
    {
        return;
    }

    let Ok(_lock) = AA_PATCH_LOCK.lock() else {
        return;
    };
    let want = fxaa_condition();
    let patched = AA_PATCHED.load(Ordering::Relaxed);
    if want == patched || AA_SITE_MISMATCH.load(Ordering::Relaxed) {
        return;
    }
    let Some(base) = module_base() else {
        log_once("FC3_d3d11.dll not found; FXAA override unavailable");
        return;
    };

    let addr = (base + AA_GATE_RVA) as *const u8;
    let mut expected = AA_GATE_EXPECT;
    expected[AA_CONDITION_OFFSET] = patched;
    let found = unsafe { std::slice::from_raw_parts(addr, expected.len()) };
    if found != expected {
        AA_SITE_MISMATCH.store(true, Ordering::Relaxed);
        log::error!(
            "taa: [patch] FXAA level gate check failed at {addr:p}: found {}, expected {}",
            hex(found),
            hex(&expected)
        );
        return;
    }

    let condition_rva = AA_GATE_RVA + AA_CONDITION_OFFSET;
    if !unsafe { restore_code(base, condition_rva, &[want]) } {
        log_once("VirtualProtect failed on the FXAA level gate");
        return;
    }

    let changed = (base + condition_rva) as *const c_void;
    if unsafe { FlushInstructionCache(GetCurrentProcess(), changed, 1) } == 0 {
        log_once("FlushInstructionCache failed on the FXAA level gate");
    }
    AA_PATCHED.store(want, Ordering::Relaxed);
    let state = match want { AA_FORCE_OFF => "active", AA_FORCE_ON => "forced on", _ => "removed" };
    log::info!("taa: [patch] FXAA override {state} at level gate {addr:p}");
}

// Each gate compares its native quality value with zero. The short JE is the
// stock off branch. JMP takes it unconditionally, while JB never takes it
// because an unsigned value cannot be below zero. Other gates still apply.
const MOTION_BLUR_GATES: &[(usize, [u8; 9])] = &[
    (0x0155_fa35, [0x83, 0xb9, 0x7c, 3, 0, 0, 0, 0x74, 3]),
    (0x0155_fc8e, [0x83, 0xb8, 0x7c, 3, 0, 0, 0, 0x74, 0x13]),
    (0x015b_ad20, [0x83, 0xb9, 0x7c, 3, 0, 0, 0, 0x74, 0x1c]),
];
const GAME_DOF_GATES: &[(usize, [u8; 9])] = &[
    (0x0155_8cfb, [0x83, 0xb8, 0x70, 3, 0, 0, 0, 0x74, 8]),
];
const CINEMATIC_DOF_GATES: &[(usize, [u8; 9])] = &[
    (0x0155_8d0e, [0x83, 0xb8, 0x74, 3, 0, 0, 0, 0x74, 8]),
];
const POST_EFFECTS: [(&str, &[(usize, [u8; 9])]); 3] = [
    ("Motion blur", MOTION_BLUR_GATES),
    ("Gameplay depth of field", GAME_DOF_GATES),
    ("Cinematic depth of field", CINEMATIC_DOF_GATES),
];
const POST_BRANCH: [u8; 3] = [0x74, 0xeb, 0x72];
const POST_BRANCH_OFFSET: usize = 7;
static POST_STATE: Mutex<[Option<usize>; 3]> = Mutex::new([Some(0); 3]);

/// Apply the native motion blur default before the first game frame.
pub unsafe fn apply_post_fx_defaults() {
    set_post_fx_mode(0, 1);
}

pub fn post_fx_mode(effect: usize) -> Option<usize> {
    POST_STATE.lock().ok()?[effect]
}

/// Apply one override on the render thread, validating the complete group first.
pub unsafe fn set_post_fx_mode(effect: usize, mode: usize) {
    let Ok(mut applied) = POST_STATE.lock() else { return };
    let Some(previous) = applied[effect] else { return };
    if previous == mode { return; }
    let Some(base) = module_base() else { return };
    let (name, gates) = POST_EFFECTS[effect];
    for &(rva, mut expected) in gates {
        let addr = base + rva;
        expected[POST_BRANCH_OFFSET] = POST_BRANCH[previous];
        if !crate::region_readable(addr, expected.len())
            || std::slice::from_raw_parts(addr as *const u8, expected.len()) != expected
        {
            applied[effect] = None;
            log::error!("taa: [patch] {name} gate mismatch at RVA {rva:#x}");
            return;
        }
    }
    for (i, &(rva, _)) in gates.iter().enumerate() {
        if !write_post_branch(base, rva, POST_BRANCH[mode]) {
            let restored = gates[..i].iter().fold(true, |ok, &(rva, _)| {
                write_post_branch(base, rva, POST_BRANCH[previous]) && ok
            });
            if !restored {
                applied[effect] = None;
            }
            log::error!("taa: [patch] {name} write failed at RVA {rva:#x}");
            return;
        }
    }
    applied[effect] = Some(mode);
    log::info!("taa: [patch] {name} mode={mode}");
}

unsafe fn write_post_branch(base: usize, rva: usize, opcode: u8) -> bool {
    let rva = rva + POST_BRANCH_OFFSET;
    if !restore_code(base, rva, &[opcode]) { return false; }
    if FlushInstructionCache(GetCurrentProcess(), (base + rva) as *const c_void, 1) == 0 {
        log_once("FlushInstructionCache failed on a Post FX gate");
    }
    true
}

// ---------------------------------------------------------------------------
// Cursor parking. Kept because it demonstrably stops the *menu* pointer: FC3's
// menu UI reads the cursor position, and freezing it there costs nothing now that
// the in-game reader is patched separately.
//
// Returning a *constant* position rather than making the call fail is deliberate:
// the caller's cursor block is what resets its own state fields, so skipping it
// would leave stale deltas behind and the camera could drift on its own. A constant
// keeps the block running every frame — just always reporting the same point.
// ---------------------------------------------------------------------------

const GETCURSORPOS_IAT_RVA: usize = 0x01BE_17A8;

#[repr(C)]
#[derive(Clone, Copy)]
// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
struct POINT {
    x: i32,
    y: i32,
}

type GetCursorPosFn = unsafe extern "system" fn(*mut POINT) -> i32;

/// The real `GetCursorPos`, kept so the stub can learn the position once and freeze it.
static REAL_GCP: AtomicU32 = AtomicU32::new(0);
static PARK_X: AtomicI32 = AtomicI32::new(i32::MIN);
static PARK_Y: AtomicI32 = AtomicI32::new(0);

unsafe extern "system" fn gcp_stub(pt: *mut POINT) -> i32 {
    let mut px = PARK_X.load(Ordering::Relaxed);
    if px == i32::MIN {
        // First call of this HUD session: learn where the cursor actually is, then
        // every later call reports that same point.
        let real = REAL_GCP.load(Ordering::Relaxed);
        if real != 0 {
            let f: GetCursorPosFn = unsafe { std::mem::transmute(real as *const c_void) };
            let mut p = POINT { x: 0, y: 0 };
            if unsafe { f(&raw mut p) } != 0 {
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

/// Park the cursor while the HUD is open. Independent of the code patches.
pub unsafe fn apply_mouse() -> bool {
    if CURSOR_PATCHED.load(Ordering::Relaxed) {
        return true;
    }
    let Some(base) = module_base() else {
        return false;
    };
    let slot = (base + GETCURSORPOS_IAT_RVA) as *mut u32;
    let mut old = 0u32;
    if unsafe { VirtualProtect(slot.cast::<c_void>(), 4, PAGE_READWRITE, &raw mut old) } == 0 {
        log_once("VirtualProtect failed on the GetCursorPos IAT slot");
        return false;
    }
    let saved = unsafe { *slot };
    if saved == 0 {
        unsafe {
            VirtualProtect(slot.cast::<c_void>(), 4, old, &raw mut old);
        }
        return false;
    }
    REAL_GCP.store(saved, Ordering::Relaxed);
    PARK_X.store(i32::MIN, Ordering::Relaxed);
    PARK_Y.store(0, Ordering::Relaxed);
    CURSOR_PATCHED.store(true, Ordering::Relaxed);
    unsafe {
        *slot = gcp_stub as *const c_void as u32;
        VirtualProtect(slot.cast::<c_void>(), 4, old, &raw mut old);
    }
    log::info!(
        "taa: [patch] cursor parked (GetCursorPos IAT {slot:p} {saved:08x} -> stub)"
    );
    true
}

/// Restore the original `GetCursorPos` pointer.
pub unsafe fn revert_mouse() {
    if !CURSOR_PATCHED.load(Ordering::Relaxed) {
        return;
    }
    CURSOR_PATCHED.store(false, Ordering::Relaxed);
    let saved = REAL_GCP.load(Ordering::Relaxed);
    if saved == 0 {
        return;
    }
    let Some(base) = module_base() else {
        log_once("FC3_d3d11.dll not found; cursor patch left in place");
        return;
    };
    let slot = (base + GETCURSORPOS_IAT_RVA) as *mut u32;
    let mut old = 0u32;
    if unsafe { VirtualProtect(slot.cast::<c_void>(), 4, PAGE_READWRITE, &raw mut old) } != 0 {
        unsafe {
            *slot = saved;
            VirtualProtect(slot.cast::<c_void>(), 4, old, &raw mut old);
        }
    }
    REAL_GCP.store(0, Ordering::Relaxed);
    log::info!("taa: [patch] cursor unparked");
}

// ---------------------------------------------------------------------------
// Unit tests: the 3-byte patch-word packing. Pure — no VirtualProtect, no module.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_unpack_round_trip() {
        for bytes in [
            RET4, // the actual keyboard/mouse patch: ret 4
            [0x00, 0x00, 0x00],
            [0xFF, 0xFF, 0xFF],
            [0x90, 0x12, 0x34],
        ] {
            assert_eq!(unpack(pack(bytes)), bytes);
        }
    }

    #[test]
    fn fxaa_level_gate_changes_only_the_setcc_condition() {
        let mut forced = AA_GATE_EXPECT;
        forced[AA_CONDITION_OFFSET] = AA_FORCE_OFF;
        assert_eq!(AA_GATE_EXPECT, [0x83, 0xBF, 0x90, 0x03, 0, 0, 0, 0x0F, 0x97, 0xC0]);
        assert_eq!(forced, [0x83, 0xBF, 0x90, 0x03, 0, 0, 0, 0x0F, 0x92, 0xC0]);
    }

    #[test]
    fn pack_is_little_endian_and_covers_every_patch_byte() {
        // Byte 0 lands in the low byte, so the word reads in memory order —
        // the same order write_code stores and restore_code restores.
        assert_eq!(pack(RET4), 0x4C2);
        assert_eq!(unpack(0x4C2), RET4);
        // PATCH_LEN is exactly 3: pack reads every byte, unpack writes every byte.
        assert_eq!(PATCH_LEN, 3);
    }
}
