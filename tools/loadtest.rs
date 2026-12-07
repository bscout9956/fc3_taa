// Test whether ANY name-based LoadLibrary works in a 32-bit process.
use std::ffi::c_void;
use std::ptr;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn LoadLibraryExA(name: *const u8, hfile: *mut c_void, flags: u32) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
}

unsafe fn z(name: &str) -> *const u8 {
    name.as_bytes().as_ptr()
}

fn main() {
    unsafe {
        // Already-loaded modules (should succeed via module list / known DLLs):
        for n in ["kernel32.dll", "kernelbase.dll", "ntdll.dll", "user32.dll"] {
            let h = GetModuleHandleA(z(n));
            println!("GetModuleHandleA({n}) = {h:?}");
        }
        // Name-based loads of system DLLs:
        for n in ["user32.dll", "gdi32.dll", "C:\\Windows\\SysWOW64\\d3d11.dll",
                  "C:\\Windows\\SysWOW64\\user32.dll"] {
            let h = LoadLibraryA(z(n));
            println!("LoadLibraryA({n}) = {h:?} err={}", GetLastError());
        }
        // Our proxy by absolute path, then GetProcAddress through it:
        let h = LoadLibraryA(z("C:\\vibedev\\fc3_taa\\smoketest_bin\\d3d11.dll"));
        println!("proxy abs = {h:?} err={}", GetLastError());
        if !h.is_null() {
            let p = GetProcAddress(h, z("D3D11CreateDevice"));
            println!("GetProcAddress(proxy, D3D11CreateDevice) = {p:?}");
            let p2 = GetProcAddress(h, z("CreateDXGIFactory1"));
            println!("GetProcAddress(proxy, CreateDXGIFactory1) = {p2:?}");
        }
        // And dxvk directly by absolute path:
        let h2 = LoadLibraryA(z("C:\\vibedev\\fc3_taa\\smoketest_bin\\dxvk_d3d11.dll"));
        println!("dxvk_d3d11 abs = {h2:?} err={}", GetLastError());
    }
}