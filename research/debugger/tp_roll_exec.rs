use std::ffi::c_void;
use std::convert::TryInto;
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
    fn WriteProcessMemory(h: *mut c_void, addr: *mut c_void, buf: *const u8, len: usize, got: *mut usize) -> i32;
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
// L0=bit 0, RW0=read/write at bits 16-17, LEN0=4 bytes, reserved bit 10.
const WRITE4_DR7: u32 = 0x00000401; // execution breakpoint

fn thread_ids(pid: u32) -> Vec<u32> {
    unsafe {
    let snap = CreateToolhelp32Snapshot(0x0004, 0);
    if snap.is_null() { return Vec::new(); }
    let mut entry = ThreadEntry32 { dwSize: size_of::<ThreadEntry32>() as u32, cntUsage: 0, th32ThreadID: 0, th32OwnerProcessID: 0, tpBasePri: 0, tpDeltaPri: 0, dwFlags: 0 };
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
            ctx[6] = (ctx[6] & !SLOT0_MASK) | WRITE4_DR7;
        } else {
            ctx[1] = 0;
            ctx[5] = 0;
            ctx[6] &= !SLOT0_MASK;
        }
        if SetThreadContext(h, ctx.as_ptr() as *mut c_void) == 0 {
            eprintln!("SetThreadContext failed for thread {tid}");
        } else {
            let mut verify = [0u32; 192];
            verify[0] = DEBUG_ONLY;
            if GetThreadContext(h, verify.as_ptr() as *mut c_void) != 0 {
                println!("verify thread={tid} dr0=0x{:x} dr7=0x{:x}", verify[1], verify[6]);
            }
        }
    } else {
        eprintln!("GetThreadContext failed for thread {tid}");
    }
    ResumeThread(h);
    CloseHandle(h);
    }
}

fn dump_floats(pid: u32, addr: u32, count: usize) {
    unsafe {
    let h = OpenProcess(0x0010 | 0x0400, 0, pid);
    if h.is_null() { eprintln!("OpenProcess failed"); return; }
    let mut buf = vec![0u8; count * 4];
    let mut got = 0usize;
    if ReadProcessMemory(h, addr as *const c_void, buf.as_mut_ptr(), buf.len(), &mut got) != 0 {
        for i in 0..count {
            let w = u32::from_le_bytes([buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2], buf[i * 4 + 3]]);
            let f = f32::from_bits(w);
            println!("mem addr=0x{:x} word=0x{:x} float={}", addr + i as u32 * 4, w, f);
        }
    } else {
        eprintln!("ReadProcessMemory failed error={}", GetLastError());
    }
    CloseHandle(h);
    }
}

fn read_regs(tid: u32, pid: u32) {
    unsafe {
    let h = OpenThread(THREAD_ALL, 0, tid);
    if h.is_null() { return; }
    SuspendThread(h);
    let mut ctx = [0u32; 192];
    ctx[0] = ALL_CONTEXT;
    if GetThreadContext(h, ctx.as_ptr() as *mut c_void) != 0 {
        println!("thread={tid} eip=0x{:x} esp=0x{:x} eax=0x{:x} ecx=0x{:x} edx=0x{:x} ebx=0x{:x} edi=0x{:x} esi=0x{:x} ebp=0x{:x} dr0=0x{:x} dr7=0x{:x}", ctx[46], ctx[49], ctx[44], ctx[43], ctx[42], ctx[41], ctx[39], ctx[40], ctx[45], ctx[1], ctx[6]);
        println!("context 30..60: {:?}", &ctx[30..61]);
        println!("stack words:");
        dump_floats(pid, ctx[49], 64);
        println!("source floats [esi+0x84..0x9c]");
        dump_floats(pid, ctx[40] + 0x84, 7);
        println!("destination floats [edi+0x2c..0x44]");
        dump_floats(pid, ctx[39] + 0x2c, 7);
        println!("destination camera buffer [edi+8..edi+0x40]");
        dump_floats(pid, ctx[39] + 8, 13);
    }
    ResumeThread(h);
    CloseHandle(h);
    }
}

fn main() {
    unsafe {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: tp_roll_exec pid code_address seconds camera_object");
        return;
    }
    let pid = args[1].parse::<u32>().unwrap();
    let addr = u32::from_str_radix(args[2].trim_start_matches("0x"), 16).unwrap();
    let seconds = if args.len() > 3 { args[3].parse::<u64>().unwrap() } else { 8 };
    let camera = u32::from_str_radix(args[4].trim_start_matches("0x"), 16).unwrap();
    let process = OpenProcess(0x0038 | 0x0400, 0, pid);
    if process.is_null() { eprintln!("OpenProcess failed"); return; }
    println!("attach pid={pid} watch=0x{addr:x}");
    if DebugActiveProcess(pid) == 0 { eprintln!("DebugActiveProcess failed"); return; }
    DebugSetProcessKillOnExit(0);
    let ids = thread_ids(pid);
    println!("threads={ids:?}");
    for tid in &ids { set_bp(*tid, addr, true); }
    let start = Instant::now();
    let mut hit = false;
    let mut sites = std::collections::BTreeMap::<u32, u32>::new();
    let mut saved: Option<(u32, [u8; 12], [u8; 12])> = None;
    let mut matched = 0u32;
    let mut failed_writes = 0u32;
    loop {
        let mut de = DebugEvent { code: 0, process_id: 0, thread_id: 0, data: [0; 256] };
        if WaitForDebugEvent(&mut de, 200) == 0 {
            if start.elapsed().as_secs() >= seconds { break; }
            continue;
        }
        println!("event code={} pid={} tid={}", de.code, de.process_id, de.thread_id);
        match de.code {
            1 => {
                let ec = u32::from_le_bytes([de.data[0], de.data[1], de.data[2], de.data[3]]);
                let ea = u32::from_le_bytes([de.data[12], de.data[13], de.data[14], de.data[15]]);
                println!("exception=0x{ec:x} thread={} address=0x{ea:x} raw={:?}", de.thread_id, &de.data[0..32]);
                if ec == 0x80000004 {
                    *sites.entry(ea).or_default() += 1;
                    let thread = OpenThread(THREAD_ALL, 0, de.thread_id);
                    if !thread.is_null() {
                        let mut ctx = [0u32; 192];
                        ctx[0] = ALL_CONTEXT;
                        if GetThreadContext(thread, ctx.as_mut_ptr().cast()) != 0 {
                            // Resume once past the execution breakpoint instead of
                            // immediately faulting on the same instruction again.
                            ctx[48] |= 0x10000;
                            SetThreadContext(thread, ctx.as_ptr().cast_mut().cast());
                        if ctx[39] == camera {
                            matched += 1;
                            let source = ctx[44];
                            if saved.is_none() {
                                let mut right = [0u8; 12];
                                let mut up = [0u8; 12];
                                let mut got = 0usize;
                                if ReadProcessMemory(process, (source + 0x80) as *const c_void, right.as_mut_ptr(), 12, &mut got) != 0 && got == 12
                                    && ReadProcessMemory(process, (source + 0x74) as *const c_void, up.as_mut_ptr(), 12, &mut got) != 0 && got == 12 {
                                    let mut rolled = [0u8; 12];
                                    for i in 0..3 {
                                        let k = i * 4;
                                        let a = f32::from_le_bytes(right[k..k + 4].try_into().unwrap());
                                        let b = f32::from_le_bytes(up[k..k + 4].try_into().unwrap());
                                        rolled[k..k + 4].copy_from_slice(&(a * 0.6f32.cos() + b * 0.6f32.sin()).to_le_bytes());
                                    }
                                    saved = Some((source, right, rolled));
                                    println!("roll source=0x{source:x}");
                                }
                            }
                            if let Some((saved_source, original, rolled)) = saved {
                                if source == saved_source {
                                    let value = if start.elapsed().as_secs() >= seconds || sites.values().sum::<u32>() >= 5000 { &original } else { &rolled };
                                    let mut got = 0usize;
                                    if WriteProcessMemory(process, (source + 0x80) as *mut c_void, value.as_ptr(), 12, &mut got) == 0 || got != 12 {
                                        failed_writes += 1;
                                    }
                                }
                            }
                        }
                        }
                        CloseHandle(thread);
                    }
                    if start.elapsed().as_secs() >= seconds || sites.values().sum::<u32>() >= 5000 {
                        read_regs(de.thread_id, de.process_id);
                        // Disarm while the debug event still suspends the process.
                        for tid in thread_ids(pid) { set_bp(tid, addr, false); }
                        hit = true;
                    }
                    ContinueDebugEvent(de.process_id, de.thread_id, 0x00010002);
                    if hit { break; }
                } else if ec == 0x80000003 {
                    ContinueDebugEvent(de.process_id, de.thread_id, 0x00010002);
                } else {
                    ContinueDebugEvent(de.process_id, de.thread_id, 0x80010001);
                }
            }
            5 => {
                set_bp(de.thread_id, addr, true);
                ContinueDebugEvent(de.process_id, de.thread_id, 0x00010002);
            }
            _ => {
                let ok = ContinueDebugEvent(de.process_id, de.thread_id, 0x00010002);
                println!("continue={} error={}", ok, GetLastError());
            },
        }
    }
    if !hit { println!("no hit"); }
    for (site, count) in sites { println!("access site=0x{site:x} count={count}"); }
    println!("matched={matched} failed_writes={failed_writes}");
    for tid in thread_ids(pid) { set_bp(tid, addr, false); }
    println!("detach={}", DebugActiveProcessStop(pid));
    CloseHandle(process);
    }
}
