use std::ffi::c_void;
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
    fn GetLastError() -> u32;
}
fn main() {
    unsafe {
        println!("GetCurrentProcessId = {}", GetCurrentProcessId());
        let h = GetModuleHandleA(b"kernel32.dll\0".as_ptr());
        println!("GetModuleHandleA(kernel32.dll) = {h:?} err={}", GetLastError());
        let h2 = GetModuleHandleA(b"KERNEL32.DLL\0".as_ptr());
        println!("GetModuleHandleA(KERNEL32.DLL) = {h2:?}");
    }
}
