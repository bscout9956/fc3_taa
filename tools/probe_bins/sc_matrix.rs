// Which DXGI_SWAP_CHAIN_DESC parameters does NATIVE CreateSwapChain accept?
// Loads the real system dxgi.dll directly (no proxy) and tries a small matrix.
// 32-bit build: rustc --edition 2021 --target i686-pc-windows-msvc -C target-feature=+crt-static
use std::ffi::{c_void, CString};
use std::ptr;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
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
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
}

#[repr(C)]
// Win32 SDK type name; renaming would diverge from the D3D11/DXGI headers.
#[allow(clippy::upper_case_acronyms)]
#[allow(non_snake_case)]  // fields mirror the Win32 SDK WNDCLASSA header names
struct WNDCLASSA {
    style: u32, lpfnWndProc: usize, cbClsExtra: i32, cbWndExtra: i32,
    hInstance: *mut c_void, hIcon: *mut c_void, hCursor: *mut c_void, hbrBackground: *mut c_void,
    lpszMenuName: *const u8, lpszClassName: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DxRational { num: u32, den: u32 }

#[repr(C)]
#[derive(Clone, Copy)]
struct ModeDesc { width: u32, height: u32, refresh: DxRational, format: i32, scanline: i32, scaling: i32 }

#[repr(C)]
#[derive(Clone, Copy)]
struct SampleDesc { count: u32, quality: u32 }

#[repr(C)]
#[derive(Clone, Copy)]
struct SwapChainDesc {
    buffer: ModeDesc,
    sample: SampleDesc,
    usage: u32,
    buffer_count: u32,
    output_window: *mut c_void,
    windowed: i32,
    effect: i32,
    flags: u32,
}

extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { DefWindowProcA(hwnd, msg, wparam, lparam) }
}

fn main() {
    unsafe {
        type FnFactory1 = unsafe extern "system" fn(*const u8, *mut *mut c_void) -> i32;
        type FnCreateDevice = unsafe extern "system" fn(
            *mut c_void, i32, *mut c_void, u32, *const u32, u32, u32,
            *mut *mut c_void, *mut u32, *mut *mut c_void) -> i32;
        type CreateScV = unsafe extern "system" fn(*mut c_void, *mut c_void, *const SwapChainDesc, *mut *mut c_void) -> i32;
        // Native dxgi.dll by full path — not the proxy.
        let path = CString::new("C:\\WINDOWS\\SysWOW64\\dxgi.dll").unwrap();
        let h_dxgi = LoadLibraryA(path.as_bytes().as_ptr());
        if h_dxgi.is_null() { println!("cannot load native dxgi"); return; }
        let p_factory1_raw = GetProcAddress(h_dxgi, c"CreateDXGIFactory1".as_ptr().cast::<u8>());
        if p_factory1_raw.is_null() { println!("no CreateDXGIFactory1"); return; }
        let p_factory1: FnFactory1 = std::mem::transmute_copy(&p_factory1_raw);
        // NOTE: IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
        let iid: [u8; 16] = [0x78, 0xae, 0x0a, 0x77, 0x6f, 0xf2, 0xba, 0x4d,
            0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87];
        let mut factory: *mut c_void = ptr::null_mut();
        let hr = p_factory1(iid.as_ptr(), &raw mut factory);
        println!("CreateDXGIFactory1 hr={hr:#x} factory={factory:?}");
        if hr != 0 { return; }

        let hinst = GetModuleHandleA(ptr::null());
        let cls = CString::new("ScMatrixWindow").unwrap();
        let wc = WNDCLASSA {
            style: 0, lpfnWndProc: wnd_proc as *const () as usize, cbClsExtra: 0, cbWndExtra: 0,
            hInstance: hinst, hIcon: ptr::null_mut(), hCursor: ptr::null_mut(), hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(), lpszClassName: cls.as_ptr().cast::<u8>(),
        };
        if RegisterClassA(&raw const wc) == 0 { println!("RegisterClassA failed"); return; }
        let wname = CString::new("scmatrix").unwrap();
        let hwnd = CreateWindowExA(0, cls.as_ptr().cast::<u8>(), wname.as_ptr().cast::<u8>(),
            0x00CF_0000, 0, 0, 640, 480, ptr::null_mut(), ptr::null_mut(), hinst, ptr::null_mut());
        if hwnd.is_null() { println!("CreateWindowExA failed"); return; }

        // Native D3D11 device for the swapchain (also by full path).
        let path_d3d = CString::new("C:\\WINDOWS\\SysWOW64\\d3d11.dll").unwrap();
        let h_d3d = LoadLibraryA(path_d3d.as_bytes().as_ptr());
        if h_d3d.is_null() { println!("cannot load native d3d11"); return; }
        let p_create_raw = GetProcAddress(h_d3d, c"D3D11CreateDevice".as_ptr().cast::<u8>());
        let p_create: FnCreateDevice = std::mem::transmute_copy(&p_create_raw);
        let levels: [u32; 1] = [0xb000];
        let mut device: *mut c_void = ptr::null_mut();
        let mut fl: u32 = 0;
        let hr = p_create(ptr::null_mut(), 1, ptr::null_mut(), 0, levels.as_ptr(), 1, 7,
            &raw mut device, &raw mut fl, ptr::null_mut());
        println!("D3D11CreateDevice hr={hr:#x} fl={fl:#x}");
        if hr != 0 { return; }

        let fvt: *mut *mut c_void = *factory.cast::<*mut *mut c_void>();
        let p_create_sc: CreateScV = std::mem::transmute_copy(&(*fvt.add(10)));

        let mut shown = 0;
        for visible in [0, 1] {
            if visible == 1 { ShowWindow(hwnd, 5); } // SW_SHOW
            for (rnum, rden) in [(0u32, 0u32), (60, 1)] {
                for bc in [1u32, 2] {
                    for eff in [0i32, 1, 3] {
                        for fmt in [28i32, 87] {
                            for usage in [0x20u32, 0x60] {
                                let desc = SwapChainDesc {
                                    buffer: ModeDesc { width: 640, height: 480,
                                        refresh: DxRational { num: rnum, den: rden },
                                        format: fmt, scanline: 0, scaling: 0 },
                                    sample: SampleDesc { count: 1, quality: 0 },
                                    usage, buffer_count: bc,
                                    output_window: hwnd, windowed: 1,
                                    effect: eff, flags: 0,
                                };
                                let mut sc: *mut c_void = ptr::null_mut();
                                let hr = p_create_sc(factory, device, &raw const desc, &raw mut sc);
                                if hr == 0 {
                                    shown += 1;
                                    println!("OK  visible={visible} refresh={rnum}/{rden} bc={bc} eff={eff} fmt={fmt} usage={usage:#x} sc={sc:?}");
                                    let pvt: *mut *mut c_void = *sc.cast::<*mut *mut c_void>();
                                    let rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                                        std::mem::transmute_copy(&(*pvt.add(2)));
                                    rel(sc);
                                } else {
                                    println!("hr={hr:#x} visible={visible} refresh={rnum}/{rden} bc={bc} eff={eff} fmt={fmt} usage={usage:#x}");
                                }
                            }
                        }
                    }
                }
            }
        }
        println!("total OK: {shown}");
    }
}