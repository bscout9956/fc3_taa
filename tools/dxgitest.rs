use std::ffi::{c_void, CString};
use std::ptr;
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    fn GetProcAddress(h: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetLastError() -> u32;
}
fn ll(name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    unsafe { LoadLibraryA(c.as_bytes().as_ptr()) }
}
fn gp(h: *mut c_void, name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    unsafe { GetProcAddress(h, c.as_bytes().as_ptr()) }
}
fn main() {
    unsafe {
        let h = ll("dxvk_dxgi.dll");
        println!("dxvk_dxgi = {h:?} err={}", GetLastError());
        if h.is_null() { return; }
        let p = gp(h, "CreateDXGIFactory1");
        println!("CreateDXGIFactory1 export = {p:?}");
        if p.is_null() { return; }
        type F = unsafe extern "system" fn(*const u8, *mut *mut c_void) -> i32;
        let f: F = std::mem::transmute_copy(&p);
        // IID_IDXGIFactory  {7b7166ec-21c7-44ae-b21a-c9ae321ae369}
        let iid_factory: [u8; 16] = [0xec, 0x66, 0x71, 0x7b, 0xc7, 0x21, 0xae, 0x44,
            0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69];
        // IID_IDXGIFactory1 {770aae78-f26f-4dba-a829-253c83d1b387}
        let iid_factory1: [u8; 16] = [0x78, 0xae, 0x0a, 0x77, 0x6f, 0xf2, 0xba, 0x4d,
            0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87];
        for (name, iid) in [("IID_IDXGIFactory", iid_factory), ("IID_IDXGIFactory1", iid_factory1)] {
            let mut factory: *mut c_void = ptr::null_mut();
            let hr = f(iid.as_ptr(), &mut factory);
            println!("CreateDXGIFactory1({name}) hr={hr:#x} factory={factory:?}");
        }
    }
}