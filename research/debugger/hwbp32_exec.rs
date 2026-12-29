use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

extern "system" {
    fn DebugActiveProcess(pid: u32) -> i32;
    fn DebugActiveProcessStop(pid: u32) -> i32;
    fn DebugSetProcessKillOnExit(on: i32) -> i32;
    fn WaitForDebugEvent(de: *mut DebugEvent, timeout: u32) -> i32;
    fn ContinueDebugEvent(pid: u32, tid: u32, status: u32) -> i32;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> *mut c_void;
    fn SuspendThread(h: *mut c_void) -> u32;
    fn ResumeThread(h: *mut c_void) -> u32;
    fn CloseHandle(h: *mut c_void) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn ReadProcessMemory(h: *mut c_void, addr: *const c_void, buf: *mut u8, len: usize, got: *mut usize) -> i32;
    fn GetLastError() -> u32;
    fn GetThreadContext(h: *mut c_void, ctx: *mut c_void) -> i32;
    fn SetThreadContext(h: *mut c_void, ctx: *mut c_void) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Thread32First(snap: *mut c_void, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snap: *mut c_void, entry: *mut ThreadEntry32) -> i32;
}

#[repr(C)]
struct ThreadEntry32 {
    dwSize: u32,
    cntUsage: u32,
    th32ThreadID: u32,
    th32OwnerProcessID: u32,
    tpBasePri: i32,
    tpDeltaPri: i32,
    dwFlags: u32,
}

#[repr(C)]
struct DebugEvent {
    code: u32,
    process_id: u32,
    thread_id: u32,
    data: [u8; 256],
}

const THREAD_ALL: u32 = 0x001F03FF;
const DEBUG_ONLY: u32 = 0x00010010;
const ALL_CONTEXT: u32 = 0x0001001F;
const SLOT0_MASK: u32 = 0x000F0003;
// Slot 0 execute breakpoint: local enable plus the reserved DR7 bit.
const EXEC_DR7: u32 = 0x0000_0401;
const DBG_CONTINUE: u32 = 0x0001_0002;
const DBG_EXCEPTION: u32 = 0x8001_0001;

fn thread_ids(pid: u32) -> Vec<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x0004, 0);
        if snap.is_null() { return Vec::new(); }
        let mut entry = ThreadEntry32 {
            dwSize: size_of::<ThreadEntry32>() as u32,
            cntUsage: 0,
            th32ThreadID: 0,
            th32OwnerProcessID: 0,
            tpBasePri: 0,
            tpDeltaPri: 0,
            dwFlags: 0,
        };
        let mut ids = Vec::new();
        if Thread32First(snap, &mut entry) != 0 {
            loop {
                if entry.th32OwnerProcessID == pid { ids.push(entry.th32ThreadID); }
                if Thread32Next(snap, &mut entry) == 0 { break; }
            }
        }
        CloseHandle(snap);
        ids
    }
}

fn set_bp(tid: u32, addr: u32, enable: bool) {
    unsafe {
        let h = OpenThread(THREAD_ALL, 0, tid);
        if h.is_null() { return; }
        SuspendThread(h);
        let mut ctx = [0u32; 192];
        ctx[0] = DEBUG_ONLY;
        if GetThreadContext(h, ctx.as_ptr() as *mut c_void) != 0 {
            if enable {
                ctx[1] = addr;
                ctx[5] = 0;
                ctx[6] = (ctx[6] & !SLOT0_MASK) | EXEC_DR7;
            } else {
                ctx[1] = 0;
                ctx[6] &= !SLOT0_MASK;
            }
            if SetThreadContext(h, ctx.as_ptr() as *mut c_void) == 0 {
                eprintln!("SetThreadContext failed for thread {tid}");
            }
        } else {
            eprintln!("GetThreadContext failed for thread {tid}");
        }
        ResumeThread(h);
        CloseHandle(h);
    }
}

fn read_memory(pid: u32, addr: u32, buf: &mut [u8]) -> bool {
    unsafe {
        let h = OpenProcess(0x0010 | 0x0400, 0, pid);
        if h.is_null() { return false; }
        let mut got = 0usize;
        let ok = ReadProcessMemory(h, addr as *const c_void, buf.as_mut_ptr(), buf.len(), &mut got) != 0;
        CloseHandle(h);
        ok && got == buf.len()
    }
}

fn dump_floats(pid: u32, addr: u32, count: usize) {
    let mut buf = vec![0u8; count * 4];
    if read_memory(pid, addr, &mut buf) {
        for i in 0..count {
            let w = u32::from_le_bytes([buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2], buf[i * 4 + 3]]);
            println!("float[{i}] addr=0x{:x} word=0x{:x} value={}", addr + i as u32 * 4, w, f32::from_bits(w));
        }
    } else {
        eprintln!("ReadProcessMemory failed for 0x{addr:x}");
    }
}

fn read_note(tid: u32, pid: u32, target: u32, show_all: bool) -> bool {
    unsafe {
        let h = OpenThread(THREAD_ALL, 0, tid);
        if h.is_null() { return false; }
        SuspendThread(h);
        let mut ctx = [0u32; 192];
        ctx[0] = ALL_CONTEXT;
        if GetThreadContext(h, ctx.as_ptr() as *mut c_void) != 0 {
            let esp = ctx[49];
            println!("thread={tid} eip=0x{:x} esp=0x{:x} dr0=0x{:x} dr7=0x{:x}", ctx[46], esp, ctx[1], ctx[6]);
            let mut args = [0u32; 5];
            let mut raw = [0u8; 20];
            if read_memory(pid, esp + 4, &mut raw) {
                for i in 0..5 {
                    args[i] = u32::from_le_bytes([raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]]);
                }
                println!("note args res=0x{:x} type={} ptr=0x{:x} data=0x{:x} len={}", args[0], args[1], args[2], args[3], args[4]);
                if show_all || args[0] == target {
                    println!("target={} stack={:x?}", args[0] == target, args);
                    if args[4] >= 624 && args[3] != 0 {
                        dump_floats(pid, args[3], 16);
                        dump_floats(pid, args[3] + 152 * 4, 4);
                    }
                    ResumeThread(h);
                    CloseHandle(h);
                    return args[0] == target;
                }
            } else {
                eprintln!("Could not read note stack at 0x{:x}", esp + 4);
            }
        } else {
            eprintln!("GetThreadContext failed for thread {tid}");
        }
        ResumeThread(h);
        CloseHandle(h);
        false
    }
}

fn main() {
    unsafe {
        let args: Vec<String> = std::env::args().collect();
        if args.len() < 4 {
            eprintln!("usage: hwbp32_exec pid note_address target_res [seconds]");
            return;
        }
        let pid = args[1].parse::<u32>().unwrap();
        let note = u32::from_str_radix(args[2].trim_start_matches("0x"), 16).unwrap();
        let target = u32::from_str_radix(args[3].trim_start_matches("0x"), 16).unwrap();
        let seconds = if args.len() > 4 { args[4].parse::<u64>().unwrap() } else { 10 };
        println!("attach pid={pid} note=0x{note:x} target=0x{target:x}");
        if DebugActiveProcess(pid) == 0 {
            eprintln!("DebugActiveProcess failed error={}", GetLastError());
            return;
        }
        DebugSetProcessKillOnExit(0);
        let ids = thread_ids(pid);
        println!("threads={} hits=0", ids.len());
        for tid in &ids { set_bp(*tid, note, true); }
        let start = Instant::now();
        let mut hits = 0u32;
        let mut found = false;
        while start.elapsed().as_secs() < seconds && !found {
            let mut de = DebugEvent { code: 0, process_id: 0, thread_id: 0, data: [0; 256] };
            if WaitForDebugEvent(&mut de, 200) == 0 {
                println!("wait failed error={}", GetLastError());
                continue;
            }
            match de.code {
                1 => {
                    let ec = u32::from_le_bytes([de.data[0], de.data[1], de.data[2], de.data[3]]);
                    let ea = u32::from_le_bytes([de.data[12], de.data[13], de.data[14], de.data[15]]);
                    if ec == 0x80000004 {
                        hits += 1;
                        if hits <= 8 || ea == note {
                            println!("breakpoint event={} thread={} address=0x{ea:x}", hits, de.thread_id);
                        }
                        found = read_note(de.thread_id, de.process_id, target, hits <= 3);
                        ContinueDebugEvent(de.process_id, de.thread_id, DBG_CONTINUE);
                    } else if ec == 0x80000003 {
                        ContinueDebugEvent(de.process_id, de.thread_id, DBG_CONTINUE);
                    } else {
                        ContinueDebugEvent(de.process_id, de.thread_id, DBG_EXCEPTION);
                    }
                }
                2 => {
                    set_bp(de.thread_id, note, true);
                    ContinueDebugEvent(de.process_id, de.thread_id, DBG_CONTINUE);
                }
                _ => {
                    ContinueDebugEvent(de.process_id, de.thread_id, DBG_CONTINUE);
                }
            }
        }
        println!("hits={hits} found={found}");
        for tid in thread_ids(pid) { set_bp(tid, note, false); }
        println!("detach={}", DebugActiveProcessStop(pid));
    }
}
