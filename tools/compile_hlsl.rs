// Offline HLSL compile harness for the Far Cry 3 TAA mod.
//
// Compiles tools/taa_resolve.hlsl to DXBC bytecode (.cso) using D3DCompile from
// d3dcompiler_47.dll, so shader syntax/type errors are caught at build time
// instead of at runtime inside the game.
//
// WHY THIS IS A 64-BIT HOST PROGRAM
// ---------------------------------
// The proxy (taaproxy) is i686, but this harness deliberately builds for the
// native x86_64 host and loads C:\Windows\System32\d3dcompiler_47.dll. Two
// reasons:
//
//  1. On x86 the calling convention matters. Scanning the export epilogues of
//     the 32-bit DLL showed `ret 12` for the 3-argument D3DWriteBlobToFile and
//     `ret 8` for the 2-argument D3DReadFileToBlob, so the family is __stdcall
//     (callee cleans the stack). D3DCompile's epilogue is `ret 44` and
//     D3DCompile2's is `ret 56`, which pins their parameter counts at 11 and 14
//     -- the full documented signatures, ppErrorMsgs included. Guessing wrong on
//     x86 corrupts the stack; on x64 there is a single ABI and the caller
//     cleans, so a declared-parameter-count mismatch is merely harmless.
//  2. DXBC bytecode is architecture-neutral: a blob compiled by the 64-bit
//     compiler loads unchanged in a 32-bit D3D11 device.
//
// The harness also never touches the ID3D10Blob vtable, whose slot order could
// not be confirmed from any header available here. Bytecode is extracted with
// the exported helper D3DWriteBlobToFile instead; its parameter is named
// `pcwszFileName` in the SDK, and the pcsz/pcwsz naming is reliable, so the
// path is passed as UTF-16.
//
// BUILD (native x64 host -- do NOT pass --target i686):
//   rustc --edition 2021 tools/compile_hlsl.rs -o tools/compile_hlsl.exe
// RUN:
//   tools/compile_hlsl.exe tools/taa_resolve.hlsl tools/shaders
//   tools/compile_hlsl.exe tools/diag_const.hlsl tools/shaders diagconst
//
// The optional third argument is the output filename stem (default "taa"), so
// diagnostic shaders write diagconst_ps_nodepth.cso instead of clobbering the
// real taa_ps_nodepth.cso. Output files are always {stem}_vs_{variant}.cso and
// {stem}_ps_{variant}.cso.

use std::ffi::{c_char, c_void, CString};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

#[repr(C)]
struct D3DMacro {
    name: *const c_char,
    definition: *const c_char,
}

// D3DCompile: 11 parameters, ending in ppErrorMsgs. Both string arguments
// (p_entry_point and p_target) must be NUL-terminated C strings -- passing a
// bare byte literal makes the compiler read past its end and reject the call
// with D3DERR_INVALIDCALL (0x8876086c).
type D3DCompileFn = unsafe extern "system" fn(
    p_src_data: *const c_char,
    src_data_size: usize,
    p_source_name: *const c_char,
    p_defines: *const D3DMacro,
    p_include: *mut c_void,
    p_entry_point: *const c_char,
    p_target: *const c_char,
    flags1: u32,
    flags2: u32,
    pp_code: *mut *mut c_void,
    pp_error_msgs: *mut *mut c_void,
) -> i32;

// ID3D10Blob*, UTF-16 path, overwrite flag.
type WriteBlobFn = unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const c_char) -> *mut c_void;
}

const S_OK: i32 = 0;
const DXBC_MAGIC: [u8; 4] = [0x44, 0x58, 0x42, 0x43]; // "DXBC"

fn wide(s: &Path) -> Vec<u16> {
    s.as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect()
}

fn lossy(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).to_string()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: compile_hlsl.exe <shader.hlsl> <outdir> [stem]");
        std::process::exit(2);
    }
    let src_path = PathBuf::from(&args[0]);
    let out_dir = PathBuf::from(&args[1]);
    let out_stem = args.get(2).map(|s| s.as_str()).unwrap_or("taa");

    let src = match fs::read(&src_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot read {}: {}", src_path.display(), e);
            std::process::exit(2);
        }
    };
    if let Err(e) = fs::create_dir_all(&out_dir) {
        eprintln!("cannot create {}: {}", out_dir.display(), e);
        std::process::exit(2);
    }

    let dll = r"C:\Windows\System32\d3dcompiler_47.dll";
    let dll_c = CString::new(dll).unwrap();
    let (compile, write_blob) = unsafe {
        let handle = LoadLibraryA(dll_c.as_ptr());
        if handle.is_null() {
            eprintln!("LoadLibraryA({}) failed", dll);
            std::process::exit(3);
        }
        let p_compile = GetProcAddress(handle, b"D3DCompile\0".as_ptr() as *const c_char);
        let p_write = GetProcAddress(handle, b"D3DWriteBlobToFile\0".as_ptr() as *const c_char);
        if p_compile.is_null() {
            eprintln!("GetProcAddress(D3DCompile) failed");
            std::process::exit(3);
        }
        if p_write.is_null() {
            eprintln!("GetProcAddress(D3DWriteBlobToFile) failed -- cannot dump bytecode");
            std::process::exit(3);
        }
        (
            std::mem::transmute::<*mut c_void, D3DCompileFn>(p_compile),
            std::mem::transmute::<*mut c_void, WriteBlobFn>(p_write),
        )
    };

    let src_name = CString::new(
        src_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .as_bytes(),
    )
    .unwrap();

    // NUL-terminated: D3DCompile reads these as C strings.
    let entries = [b"MainVS\0".as_slice(), b"MainPS\0".as_slice()];
    let targets = [b"vs_5_0\0".as_slice(), b"ps_5_0\0".as_slice()];

    // DEPTH_REJECTION=1 -> full reprojection + depth rejection (binds t2).
    // DEPTH_REJECTION=0 -> jitter-only 2D fallback, t2 not declared at all.
    let variants = [("1", "depth"), ("0", "nodepth")];

    let mut all_ok = true;
    let mut produced = 0usize;

    for (macro_value, variant) in variants.iter() {
        let name_c = CString::new("DEPTH_REJECTION").unwrap();
        let value_c = CString::new(*macro_value).unwrap();
        let defines = [
            D3DMacro {
                name: name_c.as_ptr(),
                definition: value_c.as_ptr(),
            },
            D3DMacro {
                name: ptr::null(),
                definition: ptr::null(),
            },
        ];

        for (i, entry) in entries.iter().enumerate() {
            let target = targets[i];
            let stage = if i == 0 { "vs" } else { "ps" };
            let stem = format!("{}_{}", out_stem, stage);
            let out_path = out_dir.join(format!("{}_{}.cso", stem, variant));

            let mut code: *mut c_void = ptr::null_mut();
            let mut errs: *mut c_void = ptr::null_mut();
            let hr = unsafe {
                compile(
                    src.as_ptr() as *const c_char,
                    src.len(),
                    src_name.as_ptr(),
                    defines.as_ptr(),
                    ptr::null_mut(),
                    entry.as_ptr() as *const c_char,
                    target.as_ptr() as *const c_char,
                    0,
                    0,
                    &mut code,
                    &mut errs,
                )
            };

            let entry_s = lossy(entry);
            let target_s = lossy(target);

            if hr != S_OK {
                println!("FAIL {:6} {:7} [{}] hr=0x{:08x}", entry_s, target_s, variant, hr);
                // Dump the compiler's error blob so the message is visible.
                if !errs.is_null() {
                    let err_path = out_dir.join(format!("{}_{}_errmsg.txt", stem, variant));
                    let ew = wide(&err_path);
                    if unsafe { write_blob(errs, ew.as_ptr(), 1) } == S_OK {
                        if let Ok(b) = fs::read(&err_path) {
                            println!("{}", String::from_utf8_lossy(&b));
                        }
                    }
                }
                all_ok = false;
                continue;
            }

            let whr = unsafe { write_blob(code, wide(&out_path).as_ptr(), 1) };
            if whr != S_OK {
                println!(
                    "WARN {:6} {:7} [{}] compiled (hr=0) but D3DWriteBlobToFile hr=0x{:08x}",
                    entry_s, target_s, variant, whr
                );
                all_ok = false;
                continue;
            }

            match fs::read(&out_path) {
                Ok(bytes) => {
                    let magic_ok = bytes.len() >= 4 && bytes[..4] == DXBC_MAGIC;
                    if magic_ok {
                        produced += 1;
                        println!(
                            "OK   {:6} {:7} [{}] {} bytes DXBC -> {}",
                            entry_s,
                            target_s,
                            variant,
                            bytes.len(),
                            out_path.display()
                        );
                    } else {
                        println!(
                            "FAIL {:6} {:7} [{}] wrote {} bytes but magic is not DXBC",
                            entry_s,
                            target_s,
                            variant,
                            bytes.len()
                        );
                        all_ok = false;
                    }
                }
                Err(e) => {
                    println!("WARN cannot re-read {}: {}", out_path.display(), e);
                    all_ok = false;
                }
            }
        }
    }

    if all_ok && produced == 4 {
        println!("HARNESS PASS: 4/4 entry points compiled, bytecode written and magic-checked");
        std::process::exit(0);
    }
    println!("HARNESS FAIL: produced {}/4 blobs", produced);
    std::process::exit(1);
}