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
        let h = GetModuleHandleA(c"kernel32.dll".as_ptr().cast::<u8>());
        println!("GetModuleHandleA(kernel32.dll) = {h:?} err={}", GetLastError());
        let h2 = GetModuleHandleA(c"KERNEL32.DLL".as_ptr().cast::<u8>());
        println!("GetModuleHandleA(KERNEL32.DLL) = {h2:?}");
    }
}
