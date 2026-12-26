//! Opt-in, first-chance full process dumps independent of WER.
//!
//! The first matching hardware exception consumes the capture even if the game
//! handles that exception and continues. The handler leaves exception dispatch
//! to Windows after the dedicated writer thread finishes.

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

// MiniDumpWithFullMemory | MiniDumpWithHandleData | MiniDumpWithUnloadedModules |
// MiniDumpWithThreadInfo.
const DUMP_FLAGS: u32 = 0x2 | 0x4 | 0x20 | 0x1000;
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
const INFINITE: u32 = u32::MAX;
const WAIT_OBJECT_0: u32 = 0;

const DUMP_CODES: [u32; 6] = [
    0xC000_0005, // ACCESS_VIOLATION
    0xC000_0006, // IN_PAGE_ERROR
    0xC000_001D, // ILLEGAL_INSTRUCTION
    0xC000_0094, // INT_DIVIDE_BY_ZERO
    0xC000_0096, // PRIVILEGED_INSTRUCTION
    0xC000_00FD, // STACK_OVERFLOW
];

/// Prefix of the SDK's EXCEPTION_RECORD. Windows owns the full record.
#[repr(C)]
struct ExceptionRecord {
    code: u32,
}

#[repr(C)]
struct ExceptionPointers {
    record: *const ExceptionRecord,
    context: *const c_void,
}

// minidumpapiset.h uses four-byte packing, including on 64-bit builds.
#[repr(C, packed(4))]
struct DumpExceptionInfo {
    thread_id: u32,
    exception: *const ExceptionPointers,
    client_pointers: i32,
}

struct DumpWorker {
    wake: Arc<OwnedHandle>,
    thread: JoinHandle<()>,
}

static WORKER: OnceLock<DumpWorker> = OnceLock::new();
static DUMPED: AtomicBool = AtomicBool::new(false);
static REQUEST: AtomicPtr<DumpExceptionInfo> = AtomicPtr::new(ptr::null_mut());

#[link(name = "kernel32")]
extern "system" {
    fn AddVectoredExceptionHandler(
        first: u32,
        handler: unsafe extern "system" fn(*const ExceptionPointers) -> i32,
    ) -> *mut c_void;
    fn CreateEventW(
        attributes: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn SetEvent(event: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "dbghelp")]
extern "system" {
    fn MiniDumpWriteDump(
        process: *mut c_void,
        process_id: u32,
        file: *mut c_void,
        dump_type: u32,
        exception_info: *const DumpExceptionInfo,
        user_stream: *const c_void,
        callback: *const c_void,
    ) -> i32;
}

/// Called once from proxy initialization. Prepare the writer before arming the VEH.
pub(crate) fn install(dir: PathBuf) {
    if let Err(err) = arm(&dir) {
        log::warn!("crashdump: could not arm {}: {err}", dir.display());
    } else {
        log::info!(
            "crashdump: armed (first-chance full dump) in {}",
            dir.display()
        );
    }
}

fn arm(dir: &std::path::Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let pid = std::process::id();
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let path = dir.join(format!("farcry3-{pid}-{}.dmp", start.as_nanos()));

    // The handler and writer are process-lifetime callbacks into this DLL.
    const PIN_FROM_ADDRESS: u32 = 0x01 | 0x04;
    let mut module = ptr::null_mut();
    if unsafe {
        crate::GetModuleHandleExA(
            PIN_FROM_ADDRESS,
            crash_handler as *const () as *const c_void,
            &mut module,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    let wake = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
    if wake.is_null() {
        return Err(io::Error::last_os_error());
    }
    let wake = Arc::new(unsafe { OwnedHandle::from_raw_handle(wake) });
    let writer_wake = wake.clone();
    let thread = thread::Builder::new()
        .name("fc3taadump".into())
        .spawn(move || {
            if unsafe { WaitForSingleObject(writer_wake.as_raw_handle(), INFINITE) }
                == WAIT_OBJECT_0
            {
                let info = REQUEST.load(Ordering::Acquire);
                if !info.is_null() {
                    if let Err(err) = unsafe { write_dump(&path, pid, info) } {
                        log::warn!("crashdump: failed to write {}: {err}", path.display());
                    } else {
                        log::info!("crashdump: wrote {}", path.display());
                    }
                }
            }
        })?;
    let worker = WORKER.get_or_init(|| DumpWorker { wake, thread });
    if unsafe { AddVectoredExceptionHandler(1, crash_handler) }.is_null() {
        let err = io::Error::last_os_error();
        // A wake with no request lets the writer exit after failed registration.
        unsafe { SetEvent(worker.wake.as_raw_handle()) };
        return Err(err);
    }
    Ok(())
}

unsafe extern "system" fn crash_handler(exception: *const ExceptionPointers) -> i32 {
    let Some(exception) = exception.as_ref() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    let Some(record) = exception.record.as_ref() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if exception.context.is_null()
        || !DUMP_CODES.contains(&record.code)
        || DUMPED.swap(true, Ordering::Relaxed)
    {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let Some(worker) = WORKER.get() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    let mut info = DumpExceptionInfo {
        thread_id: GetCurrentThreadId(),
        exception,
        client_pointers: 0, // Both the writer and exception pointers are in this process.
    };
    REQUEST.store(&mut info, Ordering::Release);
    if SetEvent(worker.wake.as_raw_handle()) != 0 {
        // Keep the original exception record and registers alive until DbgHelp is done.
        if WaitForSingleObject(worker.thread.as_raw_handle(), INFINITE) != WAIT_OBJECT_0 {
            std::process::abort();
        }
    }
    REQUEST.store(ptr::null_mut(), Ordering::Relaxed);
    EXCEPTION_CONTINUE_SEARCH
}

unsafe fn write_dump(
    path: &std::path::Path,
    pid: u32,
    info: *const DumpExceptionInfo,
) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = if MiniDumpWriteDump(
        GetCurrentProcess(),
        pid,
        file.as_raw_handle(),
        DUMP_FLAGS,
        info,
        ptr::null(),
        ptr::null(),
    ) == 0
    {
        // Capture DbgHelp's error before closing the file or making another Win32 call.
        Err(io::Error::last_os_error())
    } else {
        file.sync_all()
    };
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}
