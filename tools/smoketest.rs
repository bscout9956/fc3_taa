// 32-bit smoke test: load the proxy d3d11.dll from the local dir (the proxy
// ships as this single DLL), forward-create a DXGI factory and a D3D11 device
// through them, then (v3.3) create a swapchain through the FACTORY vtable
// (slot 10, the FC3 path) and Present it, so the new hook chain is exercised
// without the game.
// The factory creation goes through the REAL dxgi.dll: the proxy detours its
// CreateDXGIFactory* exports in-process at init (taaproxy/src/dxgi_patch.rs),
// so the factory hook installs for this call exactly as it does for the game.
// NOTE: all names must be NUL-terminated (CString) for the Windows loader.
use std::ffi::{c_void, CString};
use std::ptr;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassA(wndclass: *const WNDCLASSA) -> u16;
    fn CreateWindowExA(
        exstyle: u32, classname: *const u8, windowname: *const u8, style: u32,
        x: i32, y: i32, w: i32, h: i32,
        parent: *mut c_void, menu: *mut c_void, hinst: *mut c_void, param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcA(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize;
}

#[repr(C)]
// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
struct WNDCLASSA {
    style: u32,
    lpfn_wnd_proc: usize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u8,
    lpsz_class_name: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DxRational { num: u32, den: u32 }

#[repr(C)]
#[derive(Clone, Copy)]
// DXGI_MODE_DESC (dxgitype.h): Width, Height, RefreshRate, Format,
// ScanlineOrdering, Scaling — Format comes BEFORE the ordering/scaling fields.
struct ModeDesc {
    width: u32,
    height: u32,
    refresh: DxRational,
    format: i32,
    scanline: i32,
    scaling: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SampleDesc { count: u32, quality: u32 }

// Legacy DXGI_SWAP_CHAIN_DESC (IDXGIFactory::CreateSwapChain, slot 10).
// Full layout matters: a short struct shifts OutputWindow and native DXGI
// rejects the garbage HWND with DXGI_ERROR_INVALID_CALL.
#[repr(C)]
#[derive(Clone, Copy)]
struct SwapChainDesc {
    buffer: ModeDesc,
    sample: SampleDesc,
    usage: u32,             // DXGI_USAGE_RENDER_TARGET_OUTPUT = 0x20 (dxgi.h)
    buffer_count: u32,
    output_window: *mut c_void, // HWND
    windowed: i32,
    effect: i32, // DXGI_SWAP_EFFECT: 0 = DISCARD, 1 = SEQUENTIAL, 3 = FLIP_SEQUENTIAL, 4 = FLIP_DISCARD
    flags: u32,  // last field of DXGI_SWAP_CHAIN_DESC is Flags, not scaling
}

fn ll(name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    unsafe { LoadLibraryA(c.as_bytes().as_ptr()) }
}

fn gp(h: *mut c_void, name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    unsafe { GetProcAddress(h, c.as_bytes().as_ptr()) }
}

/// Proxy log path — hardcoded in the proxy itself (`taaproxy/src/lib.rs` `log()`),
/// so this must stay in sync. Rotated at startup (see `main`) before any hook line
/// can land, and read back at the end as the hook-chain evidence.
const LOGP: &str = "C:/vibedev/fc3_taa/logs/proxy.log";

/// Print the failure reason and exit non-zero. Every FAIL path goes through here
/// so `run_tests.ps1` can gate on the exit code instead of scraping stdout.
fn fail(msg: impl AsRef<str>) -> ! {
    println!("SMOKE TEST FAIL: {}", msg.as_ref());
    std::process::exit(1);
}

extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { DefWindowProcA(hwnd, msg, wparam, lparam) }
}

#[allow(clippy::too_many_lines)]  // smoketest main runs the whole scenario sequence; splitting would be a restructure
fn main() {
    // The proxy logs "present #N" only under FC3_TAA_VERBOSE; the PASS check
    // below needs that line, so turn it on before any proxy export is called.
    std::env::set_var("FC3_TAA_VERBOSE", "1");
    // Rotate the shared proxy log before the proxy loads: the hook-chain check
    // at the end must only see hits from this run, not from a previous game or
    // smoke run. The proxy opens the log lazily (first export call), so rotating
    // now is race-free. A live game proxy holds the file open and the rotation
    // fails harmlessly then — run this tier with no game running.
    let logpath = std::path::Path::new(LOGP);
    if logpath.exists() {
        let prev = logpath.with_file_name("proxy_smoke_prev.log");
        let _ = std::fs::remove_file(&prev);
        let _ = std::fs::rename(logpath, &prev);
    }
    unsafe {
        type FnCreateDevice = unsafe extern "system" fn(
            *mut c_void, i32, *mut c_void, u32, *const u32, u32, u32,
            *mut *mut c_void, *mut u32, *mut *mut c_void) -> i32;
        type FnCreateDXGIFactory1 = unsafe extern "system" fn(*const u8, *mut *mut c_void) -> i32;
        type CreateScV = unsafe extern "system" fn(*mut c_void, *mut c_void, *const SwapChainDesc, *mut *mut c_void) -> i32;
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Desc1 {
            width: u32, height: u32, format: i32, stereo: i32,
            sample_count: u32, sample_quality: u32,
            buffer_usage: u32, buffer_count: u32,
            scaling: i32, swap_effect: i32, alpha_mode: i32, flags: u32,
        }
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct DescFs {
            refresh_num: u32, refresh_den: u32,
            scanline: i32, scaling: i32, windowed: i32,
        }
        type CreateScHwndV = unsafe extern "system" fn(
            *mut c_void, *mut c_void, *mut c_void, *const Desc1, *const DescFs,
            *mut c_void, *mut *mut c_void) -> i32;
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Tex2DDesc {
            width: u32, height: u32, mip_levels: u32, array_size: u32,
            format: u32, sample_count: u32, sample_quality: u32,
            usage: u32, bind_flags: u32, cpu_access_flags: u32, misc_flags: u32,
        }
        type CreateTex2DV = unsafe extern "system" fn(
            *mut c_void, *const Tex2DDesc, *const c_void, *mut *mut c_void) -> i32;
        type PresentV = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;
        let h_proxy_d3d11 = ll("d3d11.dll");
        println!("LoadLibrary(d3d11.dll proxy) = {h_proxy_d3d11:?} err={}", GetLastError());
        if h_proxy_d3d11.is_null() {
            fail("LoadLibrary(d3d11.dll) failed");
        }
        // The real system dxgi.dll — the proxy no longer ships a dxgi.dll, and
        // run_tests.ps1 removes any stale copy from this directory, so this
        // resolves to SysWOW64. The proxy's init (triggered by the first export
        // call below) detours this module's CreateDXGIFactory* exports.
        let h_dxgi = ll("dxgi.dll");
        println!("LoadLibrary(dxgi.dll real) = {h_dxgi:?} err={}", GetLastError());
        if h_dxgi.is_null() {
            fail("LoadLibrary(dxgi.dll) failed");
        }

        // --- D3D11 device through the proxy (context hooks) ---
        let p_create_raw = gp(h_proxy_d3d11, "D3D11CreateDevice");
        if p_create_raw.is_null() {
            fail("no D3D11CreateDevice export in proxy");
        }
        let p_create: FnCreateDevice = std::mem::transmute_copy(&p_create_raw);
        let levels: [u32; 3] = [0xb000, 0xa000, 0x9300];
        let mut device: *mut c_void = ptr::null_mut();
        let mut ctx: *mut c_void = ptr::null_mut();
        let mut feature_level: u32 = 0;
        let hr = p_create(ptr::null_mut(), 1 /*D3D_DRIVER_TYPE_HARDWARE*/, ptr::null_mut(), 0,
            levels.as_ptr(), 3, 7 /*D3D11_SDK_VERSION*/,
            &raw mut device, &raw mut feature_level, &raw mut ctx);
        println!("D3D11CreateDevice hr={hr:#x} device={device:?} ctx={ctx:?} fl={feature_level:#x}");
        if hr != 0 || device.is_null() {
            fail(format!("device creation hr={hr:#x}"));
        }

        // --- Factory through the patched real dxgi.dll (proxy detours the export,
        //     so the factory vtable gets hooked exactly as in the game) ---
        let p_factory1_raw = gp(h_dxgi, "CreateDXGIFactory1");
        if p_factory1_raw.is_null() {
            fail("no CreateDXGIFactory1 export in dxgi.dll");
        }
        let p_factory1: FnCreateDXGIFactory1 = std::mem::transmute_copy(&p_factory1_raw);
        // IID_IDXGIFactory1 {770aae78-f26f-4dba-a829-253c83d1b387}
        let iid_dxgi_factory1: [u8; 16] = [0x78, 0xae, 0x0a, 0x77, 0x6f, 0xf2, 0xba, 0x4d,
            0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87];
        let mut factory: *mut c_void = ptr::null_mut();
        let hr = p_factory1(iid_dxgi_factory1.as_ptr(), &raw mut factory);
        println!("CreateDXGIFactory1 hr={hr:#x} factory={factory:?}");
        if hr != 0 || factory.is_null() {
            fail(format!("CreateDXGIFactory1 hr={hr:#x}"));
        }

        // --- Hidden window for the swapchain (never shown) ---
        let hinst = GetModuleHandleA(ptr::null());
        let cls = CString::new("SmoketestWindow").unwrap();
        let wc = WNDCLASSA {
            style: 0,
            lpfn_wnd_proc: (wnd_proc as extern "system" fn(*mut c_void, u32, usize, isize) -> isize) as usize,
            cb_cls_extra: 0, cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: ptr::null_mut(), h_cursor: ptr::null_mut(), hbr_background: ptr::null_mut(),
            lpsz_menu_name: ptr::null(),
            lpsz_class_name: cls.as_ptr().cast::<u8>(),
        };
        let atom = RegisterClassA(&raw const wc);
        println!("RegisterClassA atom={atom} err={}", GetLastError());
        if atom == 0 {
            fail("RegisterClassA failed");
        }
        let wname = CString::new("smoketest").unwrap();
        let hwnd = CreateWindowExA(0, cls.as_ptr().cast::<u8>(), wname.as_ptr().cast::<u8>(),
            0x00CF_0000 /*WS_OVERLAPPEDWINDOW*/, 0, 0, 640, 480,
            ptr::null_mut(), ptr::null_mut(), hinst, ptr::null_mut());
        println!("CreateWindowExA hwnd={hwnd:?} err={}", GetLastError());
        if hwnd.is_null() {
            fail("CreateWindowExA failed");
        }

        // --- Swapchain via factory vtable slot 10 (the FC3 path) ---
        // IDXGIFactory::CreateSwapChain is 4-arg: (this, pDevice, pDesc, ppSwapChain).
        let fvt: *mut *mut c_void = *factory.cast::<*mut *mut c_void>();
        let slot_cs: *mut c_void = *(fvt.add(10));
        println!("factory vtable={fvt:?} slot10(CreateSwapChain)={slot_cs:?}");
        let p_create_sc: CreateScV = std::mem::transmute_copy(&slot_cs);
        let desc = SwapChainDesc {
            buffer: ModeDesc {
                width: 640, height: 480,
                refresh: DxRational { num: 60, den: 1 },
                format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
                scanline: 0, scaling: 0,
            },
            sample: SampleDesc { count: 1, quality: 0 },
            usage: 0x20, // DXGI_USAGE_RENDER_TARGET_OUTPUT
            buffer_count: 2,
            output_window: hwnd,
            windowed: 1,
            effect: 1, // DXGI_SWAP_EFFECT_SEQUENTIAL
            flags: 0,
        };
        // --- Isolation probe: slot 15 (CreateSwapChainForHwnd) with DESC1 ---
        // Bypasses the proxy's legacy->DESC1 conversion. If this succeeds while
        // slot 10 fails with Format:0, the bug is in the legacy path.
        let slot15: *mut c_void = *(fvt.add(15));
        println!("slot15(CreateSwapChainForHwnd)={slot15:?}");
        let p_create_hwnd: CreateScHwndV = std::mem::transmute_copy(&slot15);
        let desc1 = Desc1 {
            width: 640, height: 480, format: 28, stereo: 0,
            sample_count: 1, sample_quality: 0,
            buffer_usage: 0x20, buffer_count: 2,
            scaling: 0, swap_effect: 1, alpha_mode: 0, flags: 0,
        };
        let desc_fs = DescFs { refresh_num: 60, refresh_den: 1, scanline: 0, scaling: 0, windowed: 1 };
        let mut sc_probe: *mut c_void = ptr::null_mut();
        let hr15 = p_create_hwnd(factory, device, hwnd, &raw const desc1, &raw const desc_fs,
            ptr::null_mut(), &raw mut sc_probe);
        println!("slot15 CreateSwapChainForHwnd hr={hr15:#x} sc={sc_probe:?}");

        // Release the probe swapchain so the slot-10 call below can create its own
        // chain on this HWND instead of colliding with a live one.
        if !sc_probe.is_null() {
            let pvt: *mut *mut c_void = *sc_probe.cast::<*mut *mut c_void>();
            let rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&(*pvt.add(2)));
            println!("release probe sc hr={:#x}", rel(sc_probe));
        }

        let mut sc1: *mut c_void = ptr::null_mut();
        println!("desc size={} bytes={:02x?}", std::mem::size_of::<SwapChainDesc>(),
            std::slice::from_raw_parts(
                (&raw const desc).cast::<u8>(),
                std::mem::size_of::<SwapChainDesc>()));
        println!("calling slot10 now (desc 640x480 fmt28 win=1 effect=SEQUENTIAL)...");
        let hr = p_create_sc(factory, device, &raw const desc, &raw mut sc1);
        println!("factory->CreateSwapChain hr={hr:#x} sc1={sc1:?}");
        if hr != 0 || sc1.is_null() {
            fail(format!("factory->CreateSwapChain hr={hr:#x}"));
        }

        // --- Depth-stencil texture, so the proxy's depth discovery runs offline ---
        // ID3D11Device::CreateTexture2D is vtable slot 5. The proxy hooks it and
        // forwards BIND_DEPTH_STENCIL textures to note_depth_texture; on the next
        // Present, probe_depth tries to make an SRV of it. DXGI_FORMAT 45 is the
        // typed D24_UNORM_S8_UINT, whose compatible *view* format is
        // R24_UNORM_X8_TYPELESS (46) — the format that was missing until Priority 3.
        let dvt: *mut *mut c_void = *device.cast::<*mut *mut c_void>();
        let p_create_tex: CreateTex2DV = std::mem::transmute_copy(&(*dvt.add(5)));
        let make_depth = |w: u32, h: u32| -> (*mut c_void, i32) {
            let d = Tex2DDesc {
                width: w, height: h, mip_levels: 1, array_size: 1,
                format: 45, // DXGI_FORMAT_D24_UNORM_S8_UINT
                sample_count: 1, sample_quality: 0,
                usage: 0, // D3D11_USAGE_DEFAULT
                bind_flags: 0x40, // D3D11_BIND_DEPTH_STENCIL
                cpu_access_flags: 0, misc_flags: 0,
            };
            let mut t: *mut c_void = ptr::null_mut();
            let hr = p_create_tex(device, &raw const d, ptr::null_mut(), &raw mut t);
            (t, hr)
        };
        let (depth_ok, hr_depth) = make_depth(640, 480);
        println!("CreateTexture2D(D24S8 640x480) hr={hr_depth:#x} tex={depth_ok:?}");

        // --- Present twice through slot 8 (hook must log both frames) ---
        let svt: *mut *mut c_void = *sc1.cast::<*mut *mut c_void>();
        let slot_pr: *mut c_void = *(svt.add(8));
        let p_present: PresentV = std::mem::transmute_copy(&slot_pr);
        let hr1 = p_present(sc1, 0, 0);
        println!("Present#1 hr={hr1:#x}");
        let hr2 = p_present(sc1, 0, 0);
        println!("Present#2 hr={hr2:#x}");

        // --- Second swapchain from the same factory: re-hook must be skipped ---
        let mut sc2: *mut c_void = ptr::null_mut();
        let hr = p_create_sc(factory, device, &raw const desc, &raw mut sc2);
        println!("factory->CreateSwapChain#2 hr={hr:#x} sc2={sc2:?} vtable_same={}",
            !sc2.is_null() && *sc2.cast::<*mut *mut c_void>() == svt);
        if hr == 0 && !sc2.is_null() {
            let svt2: *mut *mut c_void = *sc2.cast::<*mut *mut c_void>();
            let slot_pr2: *mut c_void = *(svt2.add(8));
            let p_present2: PresentV = std::mem::transmute_copy(&slot_pr2);
            println!("Present#3 hr={:#x}", p_present2(sc2, 0, 0));
        }

        // --- Depth of the wrong size: exercises the dimension check ---
        // note_depth_texture always replaces the held candidate, so this second
        // texture supersedes the good one. probe_depth must reject it on size and
        // must NOT latch DEPTH_MODE, leaving room for a later real depth buffer.
        let (depth_bad, hr_depth2) = make_depth(320, 240);
        println!("CreateTexture2D(D24S8 320x240) hr={hr_depth2:#x} tex={depth_bad:?}");
        if hr == 0 && !sc2.is_null() {
            let svt2: *mut *mut c_void = *sc2.cast::<*mut *mut c_void>();
            let slot_pr2: *mut c_void = *(svt2.add(8));
            let p_present2: PresentV = std::mem::transmute_copy(&slot_pr2);
            println!("Present#4 hr={:#x}", p_present2(sc2, 0, 0));
        }

        // --- Verify the proxy log shows the hook chain ---
        let logp = LOGP;
        if let Ok(txt) = std::fs::read_to_string(logp) {
            let hits: Vec<&str> = txt.lines()
                .filter(|l| l.contains("dxgi patch")
                    || l.contains("hook CreateSwapChain")
                    || l.contains("hook Present")
                    || l.contains("factory CreateSwapChain")
                    || l.contains("already hooked")
                    || l.contains("present #"))
                .collect();
            println!("--- proxy.log hits ({} total) ---", hits.len());
            for h in hits.iter().take(20) { println!("{h}"); }
            let ok = hits.iter().any(|l| l.contains("dxgi patch: CreateDXGIFactory1"))
                && hits.iter().any(|l| l.contains("hook CreateSwapChain"))
                && hits.iter().any(|l| l.contains("hook Present"))
                && hits.iter().any(|l| l.contains("present #"));
            if hr1 == 0 && hr2 == 0 && ok {
                println!("SMOKE TEST PASS: full proxy -> native D3D11 chain works, \
                    dxgi export detour + factory->CreateSwapChain->Present hook chain verified");
                std::process::exit(0);
            } else {
                fail(format!("hook chain incomplete (hr1={hr1:#x} hr2={hr2:#x} loghits={ok})"));
            }
        } else {
            fail(format!("cannot read {logp}"));
        }
    }
}