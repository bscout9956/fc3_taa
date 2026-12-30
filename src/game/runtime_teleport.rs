//! Experimental campaign teleport, enabled for isolated save sessions.

use std::arch::naked_asm;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LOOK_UPDATE: usize = 0x012d_ff20;
const VIEW_VTABLE: usize = 0x01fb_938c;
const PLAYER_POSITION: usize = 0x0282_b100;
const PROLOGUE: [u8; 6] = [0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf8];

static ENGINE: AtomicUsize = AtomicUsize::new(0);
static RESUME: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
struct Request {
    values: [f32; 6],
    expires: Instant,
}

static REQUEST: Mutex<Option<Request>> = Mutex::new(None);
static PENDING: AtomicBool = AtomicBool::new(false);

pub(super) unsafe fn install() {
    let Some(base) = super::gamepatch::module_base() else { return };
    let entry = base + LOOK_UPDATE;
    if !crate::region_readable(entry, PROLOGUE.len())
        || (entry as *const [u8; 6]).read_unaligned() != PROLOGUE
    {
        log::warn!("tp: player look update does not match the verified build");
        return;
    }
    ENGINE.store(base, Ordering::Release);
    RESUME.store(entry + PROLOGUE.len(), Ordering::Release);
    let mut patch = [0x90; 6];
    patch[0] = 0xe9;
    let displacement = (look_thunk as *const () as usize).wrapping_sub(entry + 5);
    patch[1..5].copy_from_slice(&(displacement as u32).to_le_bytes());
    if super::gamepatch::write_code(base, LOOK_UPDATE, &patch).is_some() {
        INSTALLED.store(true, Ordering::Release);
        log::info!("tp: isolated-session player update hook installed");
    }
}

pub(crate) fn request(values: [f32; 6]) -> Result<(), &'static str> {
    if !INSTALLED.load(Ordering::Acquire) {
        return Err("requires an isolated save session and the supported campaign build");
    }
    let mut request = REQUEST.lock().map_err(|_| "request queue unavailable")?;
    let now = Instant::now();
    if request.as_ref().is_some_and(|waiting| now < waiting.expires) {
        return Err("a request is already waiting for the player update");
    }
    *request = Some(Request { values, expires: now + Duration::from_secs(5) });
    PENDING.store(true, Ordering::Release);
    Ok(())
}

#[unsafe(naked)]
unsafe extern "C" fn look_thunk() {
    naked_asm!(
        "pushfd", "pushad",
        "cmp byte ptr [{pending}], 0", "je 2f",
        "mov ebx, esp", "and esp, -16", "sub esp, 512", "fxsave [esp]",
        "sub esp, 12", "push edi", "call {apply}", "add esp, 16",
        "fxrstor [esp]", "mov esp, ebx",
        "2:", "popad", "popfd",
        "push ebp", "mov ebp, esp", "and esp, -8", "jmp dword ptr [{resume}]",
        pending = sym PENDING, apply = sym apply_request, resume = sym RESUME,
    );
}

unsafe fn word(address: usize) -> Option<usize> {
    crate::region_readable(address, 4).then(|| (address as *const usize).read_unaligned())
}

unsafe fn writable(address: usize, length: usize) -> bool {
    let mut info = std::mem::MaybeUninit::<crate::MEMORY_BASIC_INFORMATION>::uninit();
    if crate::VirtualQuery(address as *const _, info.as_mut_ptr(), std::mem::size_of_val(&info) as u32) == 0 {
        return false;
    }
    let info = info.assume_init();
    info.state == crate::MEM_COMMIT && info.protect == 0x04
        && address.checked_add(length).is_some_and(|end| end <= info.base_address + info.region_size)
}

unsafe fn player_fields(input: usize) -> Option<(usize, usize)> {
    let base = ENGINE.load(Ordering::Acquire);
    let owner = word(input + 0xa4)?;
    let view = word(owner + 0x24)?;
    if word(view + 0x10)? != base + VIEW_VTABLE || word(view)? != owner {
        return None;
    }
    let mut body = view;
    for offset in [0x1c, 0x1f0, 0x38, 0x154, 0x60, 0x18] {
        body = word(body + offset)?;
        if body == 0 { return None; }
    }
    let position = body + 0x30;
    let look = view + 0x584;
    if !writable(position, 12) || !writable(look, 12) { return None; }
    let current = (position as *const [f32; 3]).read_unaligned();
    let reference = ((base + PLAYER_POSITION) as *const [f32; 3]).read_unaligned();
    if reference == [0.0; 3] || !current.into_iter().zip(reference).all(|(a, b)| (a - b).abs() < 1.0) {
        return None;
    }
    Some((position, look))
}

unsafe extern "C" fn apply_request(input: usize) {
    let Ok(mut request) = REQUEST.try_lock() else { return };
    let Some(waiting) = request.as_ref() else { return };
    if Instant::now() >= waiting.expires {
        *request = None;
        PENDING.store(false, Ordering::Release);
        log::warn!("tp: request expired before a matching player update");
        return;
    }
    let [x, y, z, yaw, pitch, roll] = waiting.values;
    let Some((position, look)) = player_fields(input) else { return };
    (position as *mut [f32; 3]).write_unaligned([x, y, z]);
    (look as *mut [f32; 3]).write_unaligned([pitch.to_radians(), 0.0, yaw.to_radians()]);
    super::native_roll::set_roll(roll);
    *request = None;
    PENDING.store(false, Ordering::Release);
    log::info!("tp: applied ({x}, {y}, {z}) with yaw {yaw}, pitch {pitch}, roll {roll}");
}
