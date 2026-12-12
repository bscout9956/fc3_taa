// Offline HLSL compile harness for the Far Cry 3 TAA mod.
//
// Compiles a .hlsl source to DXBC bytecode (.cso) using D3DCompile from
// d3dcompiler_47.dll, so shader syntax/type errors are caught at build time
// instead of at runtime inside the game. taaproxy/build.rs includes this
// module to compile tools/*.hlsl into OUT_DIR/shaders/ on every proxy build;
// the `compile_hlsl` bin (src/main.rs) exposes the same logic as a standalone
// CLI for one-off recompiles.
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
//     D3DCompile2's is `ret 56`, which pins their parameter counts at 11 and
//     14 -- the full documented signatures, ppErrorMsgs included. Guessing
//     wrong on x86 corrupts the stack; on x64 there is a single ABI and the
//     caller cleans, so a declared-parameter-count mismatch is merely harmless.
//  2. DXBC bytecode is architecture-neutral: a blob compiled by the 64-bit
//     compiler loads unchanged in a 32-bit D3D11 device.
//
// The harness also never touches the ID3D10Blob vtable, whose slot order could
// not be confirmed from any header available here. Bytecode is extracted with
// the exported helper D3DWriteBlobToFile instead; its parameter is named
// `pcwszFileName` in the SDK, and the pcsz/pcwsz naming is reliable, so the
// path is passed as UTF-16.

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

/// One successfully compiled+written blob, for reporting.
pub struct BlobInfo {
    pub stage: &'static str,
    pub target: &'static str,
    pub variant: &'static str,
    pub bytes: usize,
    pub path: PathBuf,
}

/// Loaded D3DCompile/D3DWriteBlobToFile pair. Holds the module handle so the
/// DLL stays resident for the lifetime of the compiler.
pub struct Compiler {
    compile: D3DCompileFn,
    write_blob: WriteBlobFn,
    #[allow(dead_code)]
    hmodule: *mut c_void,
}

impl Compiler {
    /// Must be called inside an `unsafe` block (loads a DLL by path).
    ///
    /// # Safety
    /// Loads `d3dcompiler_47.dll` by absolute path and transmutes its exports
    /// into function pointers: the DLL must be present and expose
    /// `D3DCompile` and `D3DWriteBlobToFile` with the signatures declared here.
    ///
    /// # Panics
    /// Panics if the DLL path literal contained a NUL byte (it does not).
    ///
    /// # Errors
    /// Returns `Err` if the DLL or either export cannot be resolved.
    pub unsafe fn load() -> Result<Compiler, String> {
        let dll = r"C:\Windows\System32\d3dcompiler_47.dll";
        let dll_c = CString::new(dll).unwrap();
        let handle = LoadLibraryA(dll_c.as_ptr());
        if handle.is_null() {
            return Err(format!("LoadLibraryA({dll}) failed"));
        }
        let p_compile = GetProcAddress(handle, c"D3DCompile".as_ptr());
        let p_write = GetProcAddress(handle, c"D3DWriteBlobToFile".as_ptr());
        if p_compile.is_null() {
            return Err("GetProcAddress(D3DCompile) failed".to_string());
        }
        if p_write.is_null() {
            return Err("GetProcAddress(D3DWriteBlobToFile) failed".to_string());
        }
        Ok(Compiler {
            compile: std::mem::transmute::<*mut c_void, D3DCompileFn>(p_compile),
            write_blob: std::mem::transmute::<*mut c_void, WriteBlobFn>(p_write),
            hmodule: handle,
        })
    }

    /// Compile one .hlsl source for both stages and both `DEPTH_REJECTION`
    /// variants, writing `{stem}_{vs|ps}_{depth|nodepth}.cso` into `out_dir`
    /// (created if missing). Every written blob is re-read and magic-checked.
    /// Returns the 4 blobs, or Err with the compiler's message (an
    /// `_errmsg.txt` is dropped next to the outputs on a compile failure).
    ///
    /// # Panics
    /// Panics if `src_path` has no file name, or if any fixed C-string literal
    /// contained a NUL byte (none do).
    ///
    /// # Errors
    /// Returns `Err` if the source cannot be read, the output directory cannot
    /// be created, compilation fails, or a written blob fails its re-read
    /// magic check.
    pub fn compile_source(
        &self,
        src_path: &Path,
        out_dir: &Path,
        stem: &str,
    ) -> Result<Vec<BlobInfo>, String> {
        let src =
            fs::read(src_path).map_err(|e| format!("cannot read {}: {}", src_path.display(), e))?;
        fs::create_dir_all(out_dir)
            .map_err(|e| format!("cannot create {}: {}", out_dir.display(), e))?;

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

        let mut produced = Vec::new();

        for (macro_value, variant) in &variants {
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
                let (stage, target_s) = if i == 0 {
                    ("vs", "vs_5_0")
                } else {
                    ("ps", "ps_5_0")
                };
                let out_path = out_dir.join(format!("{stem}_{stage}_{variant}.cso"));

                let mut code: *mut c_void = ptr::null_mut();
                let mut errs: *mut c_void = ptr::null_mut();
                let hr = unsafe {
                    (self.compile)(
                        src.as_ptr().cast::<c_char>(),
                        src.len(),
                        src_name.as_ptr(),
                        defines.as_ptr(),
                        ptr::null_mut(),
                        entry.as_ptr().cast::<c_char>(),
                        target.as_ptr().cast::<c_char>(),
                        0,
                        0,
                        &raw mut code,
                        &raw mut errs,
                    )
                };

                if hr != S_OK {
                    let mut msg = format!(
                        "D3DCompile {} {} [{}] hr=0x{:08x}",
                        lossy(entry),
                        lossy(target),
                        variant,
                        hr
                    );
                    // Dump the compiler's error blob so the message is visible.
                    if !errs.is_null() {
                        let err_path =
                            out_dir.join(format!("{stem}_{stage}_{variant}_errmsg.txt"));
                        let ew = wide(&err_path);
                        if unsafe { (self.write_blob)(errs, ew.as_ptr(), 1) } == S_OK {
                            if let Ok(b) = fs::read(&err_path) {
                                msg.push_str(&String::from_utf8_lossy(&b));
                            }
                        }
                    }
                    return Err(msg);
                }

                let whr = unsafe { (self.write_blob)(code, wide(&out_path).as_ptr(), 1) };
                if whr != S_OK {
                    return Err(format!(
                        "D3DWriteBlobToFile {stage} {target_s} [{variant}] hr=0x{whr:08x}"
                    ));
                }

                let bytes = fs::read(&out_path)
                    .map_err(|e| format!("cannot re-read {}: {}", out_path.display(), e))?;
                if bytes.len() < 4 || bytes[..4] != DXBC_MAGIC {
                    return Err(format!(
                        "{}: wrote {} bytes but magic is not DXBC",
                        out_path.display(),
                        bytes.len()
                    ));
                }

                produced.push(BlobInfo {
                    stage,
                    target: target_s,
                    variant,
                    bytes: bytes.len(),
                    path: out_path,
                });
            }
        }

        Ok(produced)
    }
}