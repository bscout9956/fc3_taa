use std::ffi::{c_void, CString};
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn LoadLibraryExA(name: *const u8, hfile: *mut c_void, flags: u32) -> *mut c_void;
    fn GetLastError() -> u32;
    fn SetLastError(e: u32);
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
}
fn ll(name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    unsafe { LoadLibraryA(c.as_bytes().as_ptr()) }
}
fn main() {
    unsafe {
        SetLastError(0);
        let h = ll("C:\\Windows\\SysWOW64\\d3d11.dll");
        println!("abs SysWOW64 d3d11: {h:?} err={}", GetLastError());
        SetLastError(0);
        let c = CString::new("d3d11.dll").unwrap();
        let h2 = LoadLibraryExA(c.as_bytes().as_ptr(), std::ptr::null_mut(), 1);
        println!("rel d3d11 DONT_RESOLVE: {h2:?} err={}", GetLastError());
        SetLastError(0);
        let h3 = ll("d3d11.dll");
        println!("rel d3d11 full: {h3:?} err={}", GetLastError());
        let c2 = CString::new("d3d11.dll").unwrap();
        let h4 = GetModuleHandleA(c2.as_bytes().as_ptr());
        println!("GetModuleHandleA(d3d11.dll): {h4:?}");
    }
}