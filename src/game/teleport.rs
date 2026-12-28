//! Runtime player teleport via the engine's editor position API (FCE_*).
//!
//! Research: `research/TELEPORT_FEASIBILITY.md` (Ghidra passes 1-7). The player
//! is the unique ObjectManager entity whose player-flag byte `+0x40` is
//! non-zero; `FCE_Object_SetPos` writes its 3D position and syncs the physics
//! body. The `+0x40` filter is the engine's own teleport native's
//! (`FUN_111d1100`) player discriminator.
//!
//! **Session-only diagnostic.** A position write is not persisted to saves —
//! saves and `data_win32/` are read-only per the project's hard limits, so a
//! teleport must never be followed by a save. Every engine deref is guarded by
//! `region_readable`, and the SetPos prologue is checked fail-closed
//! (prefix + function-specific `JZ` discriminator), like `daylight.rs`.
//!
//! Layout caveat (Q1): the Lua entity layout (X float@+0x28, zone int@+0x2c,
//! Y float@+0x30 — 2D+zone) is *not* the FCE object layout (X/Y/Z floats at
//! +0x2c/+0x30/+0x34 — 3D). `dump_player` exists to confirm the 3D offsets on
//! the live object before `set_pos` writes to them.

use std::ffi::c_void;

// FCE_Object_SetPos prologue (17 bytes incl. the JZ displacement): a fixed
// prefix, then a function-specific `JZ rel8 +0x6f` (the null-object exit).
const SETPOS_PREFIX: [u8; 15] = [
    0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf8, 0x83, 0xec, 0x0c, 0x56, 0x8b, 0x75, 0x08, 0x85, 0xf6,
];
const SETPOS_JZ: [u8; 2] = [0x74, 0x6f];

// Route B — runtime entity list (research pass 7): circular intrusive list
// walked by FUN_11161b10; head at ctx+0x28, entity pointer at node+0x18,
// advance via FUN_106bdd10. The game-context global DAT_12829bf0 feeds it
// (option 2's accessor FUN_1130b750 returns the same object).
const CTX_OFF: usize = 0x0282_9bf0;
const CTX_HEAD: usize = 0x28;
const NODE_ENTITY: usize = 0x18;
const ADVANCE_OFF: usize = 0x6bdd10; // FUN_106bdd10
const MAX_WALK: usize = 4096;

// FCE object layout (3D position), distinct from the Lua entity layout.
const PLAYER_FLAG: usize = 0x40; // byte != 0 uniquely marks the player
const PHYSICS_ID: usize = 0x0c;  // physics-body id; >= 0 gates the sync
const POS_X: usize = 0x2c;
const POS_Y: usize = 0x30;
const POS_Z: usize = 0x34;

extern "system" {
    fn GetModuleHandleA(name: *const i8) -> *mut c_void;
    // Matches the existing declarations in intercept/{proxy,dxgi_patch}.rs so
    // clashing_extern_declarations stays quiet (same name, same signature).
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

/// The resolved player object plus its position, for logging.
pub struct PlayerInfo {
    pub obj: *mut c_void,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub physics_id: i32,
}

unsafe fn engine() -> Result<*mut c_void, String> {
    let module = GetModuleHandleA(c"FC3_d3d11.dll".as_ptr());
    if module.is_null() {
        return Err("FC3_d3d11.dll is absent".into());
    }
    Ok(module)
}

unsafe fn region(ptr: usize, len: usize) -> Result<(), String> {
    if crate::region_readable(ptr, len) {
        Ok(())
    } else {
        Err(format!("0x{ptr:x} (+{len}) is unreadable"))
    }
}

unsafe fn read_u32(ptr: usize) -> Result<u32, String> {
    region(ptr, 4)?;
    Ok((ptr as *const u32).read_unaligned())
}

unsafe fn read_f32(ptr: usize) -> Result<f32, String> {
    region(ptr, 4)?;
    Ok((ptr as *const f32).read_unaligned())
}

/// Resolve the player object: the unique entity whose player flag byte
/// (`+0x40`) is non-zero.
///
/// Route A (ObjectManager singleton `DAT_1282aec4`) is **verified dead** in
/// retail SP: the singleton reads null (evidence/fc3_teleport/05_tpglobals),
/// the API is editor-only with zero internal callers, and calling its exports
/// faults (0xc0000005 at 0xcbb405 inside FCE_Editor_IsIngame). Route B walks
/// the runtime entity list the engine's own teleport native enumerates:
/// head at `ctx+0x28`, entity pointer at `node+0x18`, advance `FUN_106bdd10`.
unsafe fn resolve_player() -> Result<*mut c_void, String> {
    let base = engine()? as usize;
    let ctx = read_u32(base + CTX_OFF)? as usize;
    if ctx == 0 {
        return Err("game context DAT_12829bf0 is null".into());
    }
    region(ctx, CTX_HEAD + 4)?;
    let head = read_u32(ctx + CTX_HEAD)? as usize;
    if head == 0 {
        return Err("entity list head (ctx+0x28) is null".into());
    }
    region(base + ADVANCE_OFF, 16)?;
    let adv: unsafe extern "C" fn(*mut c_void) -> *mut c_void =
        std::mem::transmute(base + ADVANCE_OFF);
    let mut player: usize = 0;
    let mut hits = 0u32;
    let mut node = head;
    let mut walked = 0u32;
    for _ in 0..MAX_WALK {
        region(node, NODE_ENTITY + 4)?;
        let ent = read_u32(node + NODE_ENTITY)? as usize;
        if ent != 0 {
            region(ent + PLAYER_FLAG, 1)?;
            if (ent as *const u8).add(PLAYER_FLAG).read_unaligned() != 0 {
                player = ent;
                hits += 1;
            }
        }
        node = adv(node as *mut c_void) as usize;
        walked += 1;
        if node == 0 || node == head {
            break;
        }
    }
    log::info!(
        "teleport: entity walk ctx=0x{ctx:x} head=0x{head:x} nodes={walked} hits={hits} player=0x{player:x}"
    );
    if hits != 1 {
        return Err(format!(
            "entity walk over {walked} nodes: expected exactly one player-flagged entity, found {hits}"
        ));
    }
    Ok(player as *mut c_void)
}

/// Read-only: the player's current position and physics id.
pub unsafe fn player_info() -> Result<PlayerInfo, String> {
    let obj = resolve_player()?;
    let o = obj as usize;
    region(o, POS_Z + 4)?;
    Ok(PlayerInfo {
        obj,
        x: read_f32(o + POS_X)?,
        y: read_f32(o + POS_Y)?,
        z: read_f32(o + POS_Z)?,
        physics_id: read_u32(o + PHYSICS_ID)? as i32,
    })
}

/// Read-only: dump the player object's `+0x20..+0x48` window as raw words plus
/// the float position, to confirm the 3D offsets before any write.
pub unsafe fn dump_player() -> Result<String, String> {
    let obj = resolve_player()?;
    let o = obj as usize;
    region(o, 0x48)?;
    let mut out = format!("player obj={obj:p} (unique +0x40 flag)\n");
    for off in (0x20..0x48).step_by(4) {
        out += &format!("  +0x{off:02x}: {:08x}\n", read_u32(o + off)?);
    }
    out += &format!(
        "  pos f32 @+0x2c/30/34: {:.3} {:.3} {:.3}  phys_id(+0x0c)={}\n",
        read_f32(o + POS_X)?,
        read_f32(o + POS_Y)?,
        read_f32(o + POS_Z)?,
        read_u32(o + PHYSICS_ID)? as i32,
    );
    // Lua entity layout (feeds the engine move request): X float@+0x28,
    // zone int@+0x2c, Y float@+0x30, coords stored +50.0 (research Q1).
    out += &format!(
        "  lua x/y f32 @+0x28/30: {:.3} {:.3}  zone int@+0x2c={}\n",
        read_f32(o + 0x28)?,
        read_f32(o + 0x30)?,
        read_u32(o + 0x2c)? as i32,
    );
    Ok(out)
}

/// Teleport: call `FCE_Object_SetPos` on the resolved player. Fail-closed on
/// the prologue. Returns the pre- and post-write positions.
pub unsafe fn set_pos(x: f32, y: f32, z: f32) -> Result<(PlayerInfo, PlayerInfo), String> {
    let base = engine()?;
    let func = GetProcAddress(base, c"FCE_Object_SetPos".as_ptr().cast::<u8>());
    if func.is_null() {
        return Err("FCE_Object_SetPos export not found".into());
    }
    let f = func as usize;
    region(f, 17)?;
    let code = std::slice::from_raw_parts(func as *const u8, 17);
    if code[..15] != SETPOS_PREFIX || code[15..] != SETPOS_JZ {
        return Err("FCE_Object_SetPos prologue does not match the verified build".into());
    }
    let setpos: unsafe extern "C" fn(*mut c_void, f32, f32, f32) =
        std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, f32, f32, f32)>(func);
    let before = player_info()?;
    setpos(before.obj, x, y, z);
    let after = player_info()?;
    log::info!(
        "teleport: SetPos target=({x},{y},{z}) obj={:p} before=({:.2},{:.2},{:.2}) after=({:.2},{:.2},{:.2}) phys_id={}",
        before.obj, before.x, before.y, before.z, after.x, after.y, after.z, after.physics_id
    );
    Ok((before, after))
}

/// Read-only diagnostic: the state of the Ghidra globals window and the FCE_*
/// name exports in the loaded engine module. Discriminates three open questions
/// after `tpdump` failed at the null ObjectManager singleton:
///   1. is the globals window live at all (camera `DAT_1282ae94` is referenced by
///      runtime code, so a non-null read proves the offsets/base are right),
///   2. is `FCE_Object_SetPos` a real export, or only a Ghidra name for the raw
///      address `base+0xcbfd70` (the prologue check below answers that),
///   3. is the manager singleton genuinely null in retail (editor-only API).
pub unsafe fn globals() -> String {
    let mut out = String::new();
    let base = match engine() {
        Ok(b) => b as usize,
        Err(e) => return format!("globals: {e}"),
    };
    out += &format!("FC3_d3d11.dll base=0x{base:x}\n");
    for (name, off) in [
        ("editor-ingame DAT_1282ae8c", 0x0282_ae8c),
        ("objmgr      DAT_1282aec4", 0x0282_aec4),
        ("camera      DAT_1282ae94", 0x0282_ae94),
    ] {
        match read_u32(base + off) {
            Ok(v) => out += &format!("  {name} = 0x{v:08x}\n"),
            Err(e) => out += &format!("  {name} unreadable ({e})\n"),
        }
    }
    for ename in [
        c"FCE_Object_SetPos",
        c"FCE_Camera_SetAngles",
        c"FCE_Editor_IsIngame",
        c"FCE_Editor_IsInitialized",
        c"FCE_ObjectManager_GetObject",
        c"FCE_ObjectManager_GetObjectCount",
    ] {
        // `&str::as_ptr` is NOT NUL-terminated; CStr literals are.
        let p = GetProcAddress(engine().unwrap_or(std::ptr::null_mut()), ename.as_ptr().cast::<u8>());
        out += &format!(
            "  export {}: {}\n",
            String::from_utf8_lossy(ename.to_bytes()),
            if p.is_null() { "-".into() } else { format!("0x{:x}", p as usize) }
        );
    }
    // Living-route probe: DAT_12829bf0 is the game-context global that the
    // engine's own teleport native reaches through FUN_1130b750 (research
    // option 2). A non-null read means the runtime context — and with it the
    // entity list (Route B) — is alive in retail, unlike the dormant editor
    // globals above.
    match read_u32(base + 0x0282_9bf0) {
        Ok(v) => out += &format!("  game-context DAT_12829bf0 = 0x{v:08x}\n"),
        Err(e) => out += &format!("  game-context DAT_12829bf0 unreadable ({e})\n"),
    }
    // NOTE: do NOT call FCE_Editor_IsInitialized / FCE_Editor_IsIngame here —
    // verified 2026-12-28 (evidence/fc3_teleport): the fault offset 0xcbb405
    // lands inside FCE_Editor_IsIngame (va 0x10cbb400), 0xc0000005. The editor
    // subsystem is dormant in retail SP, so its functions deref uninitialised
    // state. Reads of the globals window are safe; calls are not.
    // Raw-address prologue: base+0xcbfd70 must carry the verified SetPos prologue
    // even if the export table does not name it.
    let raw = base + 0xcb_fd70;
    match region(raw, 17) {
        Ok(()) => {
            let code = std::slice::from_raw_parts(raw as *const u8, 17);
            out += &format!(
                "  raw 0x{raw:x} prologue: {} ({})\n",
                code.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
                if code[..15] == SETPOS_PREFIX && code[15..] == SETPOS_JZ {
                    "matches SetPos"
                } else {
                    "MISMATCH"
                }
            );
        }
        Err(e) => out += &format!("  raw 0x{raw:x} unreadable ({e})\n"),
    }
    out
}