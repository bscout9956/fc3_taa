//! Teleport roll on the native viewport basis, before the engine builds matrices.

use std::arch::naked_asm;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const SITE: usize = 0x018a_c8cc;
const PLAYER_POSITION: usize = 0x0282_b100;
const ORIGINAL: [u8; 8] = [0xf3, 0x0f, 0x10, 0x86, 0x10, 0x04, 0, 0];

static ENGINE: AtomicUsize = AtomicUsize::new(0);
static ROLL: AtomicU32 = AtomicU32::new(0);

pub(super) fn set_roll(degrees: f32) {
    ROLL.store(degrees.to_radians().to_bits(), Ordering::Release);
}

/// Runs once during proxy startup, before the first D3D device is forwarded.
pub(super) unsafe fn install() -> bool {
    let Some(base) = super::gamepatch::module_base() else { return false };
    let site = base + SITE;
    if !crate::region_readable(site, ORIGINAL.len())
        || (site as *const [u8; 8]).read_unaligned() != ORIGINAL
    {
        log::warn!("native roll: camera setup instruction does not match");
        return false;
    }

    ENGINE.store(base, Ordering::Release);
    let mut patch = [0x90; 8];
    patch[0] = 0xe8;
    let displacement = (roll_thunk as *const () as usize).wrapping_sub(site + 5);
    patch[1..5].copy_from_slice(&(displacement as u32).to_le_bytes());
    if super::gamepatch::write_code(base, SITE, &patch).is_some() {
        log::info!("native roll: installed at {site:#x}");
        true
    } else {
        log::warn!("native roll: could not install camera setup hook");
        false
    }
}

#[unsafe(naked)]
unsafe extern "C" fn roll_thunk() {
    // EBP belongs to the engine camera builder, ESI points to the destination,
    // and EDI points to the source. Preserve the engine's live x87/SSE state.
    naked_asm!(
        "pushfd", "pushad",
        "mov ebx, esp", "and esp, -16", "sub esp, 512", "fxsave [esp]",
        "sub esp, 8", "push edi", "push esi",
        "call {apply}", "add esp, 16", "fxrstor [esp]",
        "mov esp, ebx", "popad", "popfd",
        "movss xmm0, dword ptr [esi + 0x410]", "ret",
        apply = sym apply_roll,
    );
}

unsafe extern "C" fn apply_roll(camera: *mut u8, source: *const u8) {
    let base = ENGINE.load(Ordering::Acquire);
    let roll = f32::from_bits(ROLL.load(Ordering::Acquire));
    if roll == 0.0 { return; }
    // The engine builds several views. Limit the probe to views originating
    // at the player, including gameplay views that use a different projection.
    let eye = source.add(4).cast::<[f32; 3]>().read_unaligned();
    let player = ((base + PLAYER_POSITION) as *const [f32; 3]).read_unaligned();
    if !eye.into_iter().zip(player).all(|(a, b)| (a - b).abs() < 3.0)
        || player == [0.0; 3]
    {
        return;
    }
    let [fx, fy, fz] = camera.add(0x400).cast::<[f32; 3]>().read_unaligned();
    let up = camera.add(0x40c).cast::<[f32; 3]>();
    let [ux, uy, uz] = up.read_unaligned();
    let (sin, cos) = roll.sin_cos();
    let right = [fy * uz - fz * uy, fz * ux - fx * uz, fx * uy - fy * ux];
    up.write_unaligned([
        cos * ux - sin * right[0],
        cos * uy - sin * right[1],
        cos * uz - sin * right[2],
    ]);
}
