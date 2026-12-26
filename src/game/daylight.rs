//! Opt-in campaign time-of-day probe and native frame capture.
use crate::resolve::taa::*;
use std::ffi::{c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{OnceLock};
use std::path::{Path, PathBuf};

static DIRECTORY: OnceLock<Option<PathBuf>> = OnceLock::new();
static ORIGINAL_SCALE: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleA(name: *const i8) -> *mut c_void;
}

struct Clock {
    get: unsafe extern "C" fn(*mut [f32; 3]),
    set: unsafe extern "C" fn(u32, u32, u32),
    set_scale: unsafe extern "C" fn(f32),
    scale: f32,
}

impl Clock {
    unsafe fn campaign() -> Result<Self, String> {
        let module = engine()?;
        // The C-ABI functions called by the campaign's GetTimeOfDay,
        // SetTimeOfDay and SetTimeScale Lua registrations on this x86 build.
        let get = module.add(0x01aa_c190);
        let set = module.add(0x01aa_cb80);
        let set_scale = module.add(0x01aa_c670);
        let getter = code(get, 20)?;
        let setter = code(set, 25)?;
        let scaler = code(set_scale, 17)?;
        if getter[..10] != [0x55, 0x8b, 0xec, 0x83, 0xec, 0x10, 0x53, 0x56, 0x8b, 0x35]
            || getter[14..20] != [0x33, 0xc9, 0x8d, 0x46, 0x08, 0x57]
            || setter[8..19]
                != [
                    0x80, 0x78, 0x08, 0, 0x53, 0x56, 0x57, 0x75, 0x6e, 0x8b, 0x35,
                ]
            || scaler[..8] != [0x55, 0x8b, 0xec, 0x51, 0x53, 0x56, 0x8b, 0x35]
            || getter[10..14] != setter[19..23]
            || getter[10..14] != scaler[8..12]
        {
            return Err("campaign clock does not match the verified build".into());
        }
        let owner = pointer_at(immediate(&getter[10..14]), 16, "campaign clock owner")?;
        let world = pointer_at(owner + 12, 0x760, "campaign world")?;
        pointer_at(immediate(&setter[4..8]), 9, "campaign mode flag")?;
        let scale = ((world + 0x754) as *const f32).read_unaligned();
        if !scale.is_finite() || !(0.0..=100.0).contains(&scale) {
            return Err(format!("invalid campaign clock scale {scale}"));
        }
        Ok(Self {
            get: std::mem::transmute::<*mut u8, unsafe extern "C" fn(*mut [f32; 3])>(get),
            set: std::mem::transmute::<*mut u8, unsafe extern "C" fn(u32, u32, u32)>(set),
            set_scale: std::mem::transmute::<*mut u8, unsafe extern "C" fn(f32)>(set_scale),
            scale,
        })
    }

    unsafe fn hour(&self) -> f32 {
        let mut time = [0.0; 3];
        (self.get)(&raw mut time);
        time[0] + time[1] / 60.0 + time[2] / 3600.0
    }
}

fn immediate(bytes: &[u8]) -> usize {
    u32::from_le_bytes(bytes.try_into().unwrap()) as usize
}

unsafe fn engine() -> Result<*mut u8, String> {
    let module = GetModuleHandleA(c"FC3_d3d11.dll".as_ptr());
    if module.is_null() {
        return Err("FC3_d3d11.dll is absent".into());
    }
    Ok(module.cast())
}

unsafe fn code<'a>(address: *mut u8, size: usize) -> Result<&'a [u8], String> {
    if address.is_null() || !crate::region_readable(address as usize, size) {
        return Err("clock routine is unreadable".into());
    }
    Ok(std::slice::from_raw_parts(address, size))
}

unsafe fn pointer_at(slot: usize, size: usize, name: &str) -> Result<usize, String> {
    if !crate::region_readable(slot, 4) {
        return Err(format!("{name} slot is unreadable"));
    }
    let pointer = (slot as *const u32).read_unaligned() as usize;
    if pointer == 0 || !crate::region_readable(pointer, size) {
        return Err(format!("{name} is uninitialized or unreadable"));
    }
    Ok(pointer)
}

unsafe fn snapshot(
    swapchain: *mut c_void,
    directory: &Path,
    label: &str,
) -> Result<String, String> {
    if label.is_empty()
        || !label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err("snapshot label must contain only letters, digits or hyphens".into());
    }
    let (dev, ctx) = device_and_context(swapchain);
    if dev.is_null() || ctx.is_null() {
        return Err("no device or context".into());
    }
    let get: GetBufferFn = std::mem::transmute(*vt(swapchain).add(SC_GET_BUFFER));
    let mut tex = std::ptr::null_mut();
    let hr = get(swapchain, 0, &IID_ID3D11_TEXTURE2D, &raw mut tex);
    let tex = OwnedRef(tex);
    if hr < 0 || tex.0.is_null() {
        return Err("no back buffer".into());
    }
    let get_desc: TexGetDescFn = std::mem::transmute(*vt(tex.0).add(TEX_GET_DESC));
    let mut desc = Tex2DDesc::default();
    get_desc(tex.0, &raw mut desc);
    if (desc.width, desc.height, desc.format, desc.sample_count) != (1280, 720, 87, 1) {
        return Err(format!(
            "expected 1280x720 BGRA8, got {}x{} format {} samples {}",
            desc.width, desc.height, desc.format, desc.sample_count
        ));
    }
    let data = crate::probes::static_capture::readback(dev, ctx, tex.0, &desc)?;
    std::fs::write(directory.join(format!("{label}.bgra")), data).map_err(|e| e.to_string())?;
    Ok(format!("snapshot={label}"))
}

unsafe fn command(swapchain: *mut c_void, directory: &Path, input: &str) -> Result<String, String> {
    let mut words = input.split_whitespace();
    let operation = words.next().unwrap_or("");
    if operation == "snapshot" {
        return snapshot(swapchain, directory, words.next().unwrap_or(""));
    }
    if crate::game::gamestate::poll() != Some(crate::game::gamestate::STATE_IN_GAME) {
        return Err("campaign is not loaded".into());
    }
    if operation == "gameplay-dof" {
        let (mode, label) = match words.next() {
            Some("on") => (2, "on"),
            Some("off") => (1, "off"),
            Some("preset") => (0, "preset"),
            _ => return Err("expected gameplay-dof on, off or preset".into()),
        };
        crate::game::gamepatch::set_post_fx_mode(1, mode);
        if crate::game::gamepatch::post_fx_mode(1) != Some(mode) {
            return Err("gameplay DoF override unavailable".into());
        }
        return Ok(format!("gameplay DoF {label}"));
    }
    let clock = Clock::campaign()?;
    if operation == "miss-pre-hud" && crate::resolve::motion_grid::requested() {
        let after = words.next().unwrap_or("0").parse().map_err(|_| "expected a completed pair count")?;
        crate::resolve::ui_boundary::skip_primary_once(after);
        return Ok(format!("armed one primary pre-HUD miss after {after} captured pairs"));
    }
    if operation == "motion-grid" {
        if clock.scale != 0.0 {
            return Err("lock daylight before switching comparison modes".into());
        }
        crate::probes::static_capture::begin_same_camera_motion_grid()?;
        return Ok("motion-grid trial ready; arm motion-grid/start after settling".into());
    }
    if operation == "release" {
        let original = f32::from_bits(ORIGINAL_SCALE.swap(f32::NAN.to_bits(), Ordering::Relaxed));
        if original.is_finite() {
            (clock.set_scale)(original);
        }
        return Ok("hold released".into());
    }
    let before = clock.hour();
    if operation == "read" {
        return Ok(format!("hour={before:.6} scale={:.3}", clock.scale));
    }
    let hour: f32 = words
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| "expected an hour")?;
    if !matches!(operation, "set" | "hold") || !(0.0..24.0).contains(&hour) {
        return Err("use read, set <hour>, hold <hour>, release or snapshot <label>".into());
    }
    let seconds = (hour * 3600.0).round().min(86_399.0) as u32;
    (clock.set)(seconds / 3600, seconds / 60 % 60, seconds % 60);
    let after = clock.hour();
    if (after - hour).abs() > 0.001 {
        return Err(format!(
            "requested={hour:.6} before={before:.6} after={after:.6}"
        ));
    }
    if operation == "hold" {
        let _ = ORIGINAL_SCALE.compare_exchange(
            f32::NAN.to_bits(),
            clock.scale.to_bits(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        (clock.set_scale)(0.0);
    }
    Ok(format!(
        "{operation} requested={hour:.6} before={before:.6} after={after:.6}"
    ))
}

pub(crate) unsafe fn on_present(swapchain: *mut c_void, present: u32) {
    let Some(directory) =
        DIRECTORY.get_or_init(|| std::env::var_os("FC3_TAA_DAYLIGHT_TEST").map(PathBuf::from))
    else {
        return;
    };
    if !present.is_multiple_of(15) {
        return;
    }
    let path = directory.join("command.txt");
    if let Ok(input) = std::fs::read_to_string(&path) {
        let _ = std::fs::remove_file(&path);
        let status = match command(swapchain, directory, &input) {
            Ok(status) => status,
            Err(error) => format!("error: {error}"),
        };
        log::info!("[daylight] {status}");
        let _ = std::fs::write(directory.join("status.txt"), format!("{status}\n"));
    }
}
