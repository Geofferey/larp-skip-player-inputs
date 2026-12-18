//! Step 1b: hardware write watches on the `boot_flow` state stack, so the code
//! that moves past the ACCOUNT PICKER / PLAYER screen is caught in the act.
//!
//! Debug registers 0-2 of every thread watch the stack's count (+4), its array
//! pointer (+8) and the current state's slot. A write raises a single-step
//! exception after the instruction; the vectored handler records the
//! instruction, a few registers and the call chain (unwound from the
//! exception's context), and lets the title carry on. The watcher thread
//! writes the records to the log. Nothing in the title is changed.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: Handler) -> *mut c_void;
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> Handle;
    fn Thread32First(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn SuspendThread(thread: Handle) -> u32;
    fn ResumeThread(thread: Handle) -> u32;
    fn GetThreadContext(thread: Handle, context: *mut Context) -> i32;
    fn SetThreadContext(thread: Handle, context: *const Context) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn RtlLookupFunctionEntry(pc: u64, image_base: *mut u64, history: *mut c_void) -> *mut c_void;
    fn RtlVirtualUnwind(
        kind: u32,
        image_base: u64,
        pc: u64,
        entry: *mut c_void,
        context: *mut Context,
        handler_data: *mut *mut c_void,
        establisher: *mut u64,
        pointers: *mut c_void,
    ) -> *mut c_void;
}

type Handler = unsafe extern "system" fn(*mut ExceptionPointers) -> i32;

#[repr(C)]
struct ExceptionPointers {
    record: *mut ExceptionRecord,
    context: *mut Context,
}

#[repr(C)]
struct ExceptionRecord {
    code: u32,
}

/// x64 `CONTEXT`, used through the field offsets below.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Context([u8; 0x4d0]);

impl Context {
    const FLAGS: usize = 0x30;
    const DR0: usize = 0x48;
    const DR6: usize = 0x68;
    const DR7: usize = 0x70;
    const RCX: usize = 0x80;
    const RDX: usize = 0x88;
    const RSP: usize = 0x98;
    const R8: usize = 0xb8;
    const RIP: usize = 0xf8;

    fn get(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.0[at..at + 8].try_into().unwrap())
    }
    fn set(&mut self, at: usize, value: u64) {
        self.0[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
}

#[repr(C)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_process_id: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

const TH32CS_SNAPTHREAD: u32 = 0x4;
const THREAD_ACCESS: u32 = 0x0002 | 0x0008 | 0x0010; // suspend/resume, get, set context
const CONTEXT_DEBUG_REGISTERS: u32 = 0x0010_0010;
const STATUS_SINGLE_STEP: u32 = 0x8000_0004;
const CONTINUE_EXECUTION: i32 = -1;
const CONTINUE_SEARCH: i32 = 0;

pub const FRAMES: usize = 24;
/// The ring keeps the latest records; older ones are overwritten if the watcher falls behind.
const CAPACITY: usize = 1024;
/// `EFLAGS.RF`: resume past an execute breakpoint without hitting it again.
const RESUME_FLAG: u32 = 0x1_0000;

/// What a debug register catches.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Writes of 4 or 8 bytes at the address.
    Write(usize),
    /// Execution of the instruction at the address.
    #[allow(dead_code)]
    Execute,
}

/// Bytes copied from where `rdx` points (a call's second argument) at the hit.
pub const ARG_BYTES: usize = 0x60;

/// One caught write or call.
#[derive(Clone, Copy)]
pub struct Hit {
    pub thread: u32,
    /// Which debug registers fired (DR6 bits 0-3).
    pub which: u64,
    pub rip: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub r8: u64,
    pub frames: [u64; FRAMES],
    /// `*rdx`, if it was readable; `rdx_read` says so.
    pub rdx_bytes: [u8; ARG_BYTES],
    pub rdx_read: bool,
    /// `*rcx` (an object's vtable), 0 if not readable.
    pub rcx_vtable: u64,
}

const EMPTY: Hit = Hit {
    thread: 0,
    which: 0,
    rip: 0,
    rcx: 0,
    rdx: 0,
    r8: 0,
    frames: [0; FRAMES],
    rdx_bytes: [0; ARG_BYTES],
    rdx_read: false,
    rcx_vtable: 0,
};

struct Ring(UnsafeCell<[Hit; CAPACITY]>);
// SAFETY: a slot is written by the handler that claimed its sequence number,
// and its SEQ is stored after; readers copy it and check SEQ again.
unsafe impl Sync for Ring {}

static HITS: Ring = Ring(UnsafeCell::new([EMPTY; CAPACITY]));
static SEQ: [AtomicU32; CAPACITY] = [const { AtomicU32::new(0) }; CAPACITY];
static NEXT: AtomicU32 = AtomicU32::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);
static HANDLER: AtomicUsize = AtomicUsize::new(0);
/// The debug registers every thread should have now: DR0-DR3, then DR7. A
/// thread that is in [`handler`] while they change would otherwise get its
/// old ones back from its exception context, so the handler applies these.
static DESIRED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Records a hit of one of our breakpoints; anything else goes on to other handlers.
unsafe extern "system" fn handler(info: *mut ExceptionPointers) -> i32 {
    // SAFETY: the system passes valid exception pointers.
    let (record, context) = unsafe { (&*(*info).record, &mut *(*info).context) };
    if record.code != STATUS_SINGLE_STEP || !ARMED.load(Ordering::Acquire) {
        return CONTINUE_SEARCH;
    }
    let dr6 = context.get(Context::DR6);
    if dr6 & 0b1111 == 0 {
        return CONTINUE_SEARCH; // not one of ours (a debugger's single step ...)
    }
    let index = NEXT.fetch_add(1, Ordering::AcqRel);
    let slot = index as usize % CAPACITY;
    let mut hit = Hit {
        // SAFETY: plain query of this thread.
        thread: unsafe { GetCurrentThreadId() },
        which: dr6 & 0b1111,
        rip: context.get(Context::RIP),
        rcx: context.get(Context::RCX),
        rdx: context.get(Context::RDX),
        r8: context.get(Context::R8),
        frames: [0; FRAMES],
        rdx_bytes: [0; ARG_BYTES],
        rdx_read: false,
        rcx_vtable: 0,
    };
    let (rcx, rdx) = (hit.rcx as usize, hit.rdx as usize);
    if crate::boot_flow::readable(rdx, ARG_BYTES) {
        // SAFETY: checked readable just before.
        unsafe { core::ptr::copy_nonoverlapping(rdx as *const u8, hit.rdx_bytes.as_mut_ptr(), ARG_BYTES) };
        hit.rdx_read = true;
    }
    if crate::boot_flow::readable(rcx, 8) {
        // SAFETY: checked readable just before.
        hit.rcx_vtable = unsafe { (rcx as *const u64).read_unaligned() };
    }
    unwind(*context, &mut hit.frames);
    SEQ[slot].store(0, Ordering::Release); // being written
    // SAFETY: the slot of the sequence number this handler claimed.
    unsafe { (*HITS.0.get())[slot] = hit };
    SEQ[slot].store(index.wrapping_add(1), Ordering::Release);
    // An execute breakpoint fires before its instruction: resume past it once.
    // Told by the registers that fired (RW bits 00 in this context's DR7), not
    // by what is wanted now, so a breakpoint changed meanwhile cannot loop.
    let fired_dr7 = context.get(Context::DR7);
    let executed = (0..4).any(|i| dr6 & (1 << i) != 0 && (fired_dr7 >> (16 + i * 4)) & 0b11 == 0);
    if executed {
        let flags = u32::from_le_bytes(context.0[0x44..0x48].try_into().unwrap()) | RESUME_FLAG;
        context.0[0x44..0x48].copy_from_slice(&flags.to_le_bytes());
    }
    context.set(Context::DR6, 0);
    // The thread goes on with the breakpoints wanted now, not the ones it had.
    for i in 0..4 {
        context.set(Context::DR0 + i * 8, DESIRED[i].load(Ordering::Acquire));
    }
    context.set(Context::DR7, DESIRED[4].load(Ordering::Acquire));
    CONTINUE_EXECUTION
}

/// The return addresses above the faulting instruction, from its context.
fn unwind(mut context: Context, frames: &mut [u64; FRAMES]) {
    for frame in frames.iter_mut() {
        let pc = context.get(Context::RIP);
        if pc == 0 {
            break;
        }
        *frame = pc;
        let mut image = 0u64;
        // SAFETY: lookups and unwinds on a copy of a real thread context.
        unsafe {
            let entry = RtlLookupFunctionEntry(pc, &mut image, core::ptr::null_mut());
            if entry.is_null() {
                // A leaf function: the return address is on top of the stack.
                let rsp = context.get(Context::RSP);
                if !crate::boot_flow::readable(rsp as usize, 8) {
                    break;
                }
                context.set(Context::RIP, (rsp as *const u64).read_unaligned());
                context.set(Context::RSP, rsp + 8);
            } else {
                let mut data = core::ptr::null_mut();
                let mut establisher = 0u64;
                RtlVirtualUnwind(0, image, pc, entry, &mut context, &mut data, &mut establisher, core::ptr::null_mut());
            }
        }
    }
}

/// Records not yet handed out (`from` is the next sequence number to read),
/// and how many were overwritten before they could be read.
pub fn take(from: &mut u32) -> (Vec<Hit>, u32) {
    let next = NEXT.load(Ordering::Acquire);
    let mut lost = 0;
    if next.wrapping_sub(*from) as usize > CAPACITY {
        lost = next.wrapping_sub(*from) - CAPACITY as u32;
        *from = next - CAPACITY as u32;
    }
    let mut out = Vec::new();
    while *from != next {
        let slot = *from as usize % CAPACITY;
        if SEQ[slot].load(Ordering::Acquire) != from.wrapping_add(1) {
            break; // still being written: read it next time
        }
        // SAFETY: a complete slot; checked below that it was not rewritten meanwhile.
        let hit = unsafe { (*HITS.0.get())[slot] };
        if SEQ[slot].load(Ordering::Acquire) == from.wrapping_add(1) {
            out.push(hit);
        } else {
            lost += 1;
        }
        *from = from.wrapping_add(1);
    }
    (out, lost)
}

/// Sets up to four breakpoints on every thread of the process but this one.
/// Returns how many threads were set.
pub fn arm(points: &[(usize, Kind)]) -> usize {
    if HANDLER.load(Ordering::Acquire) == 0 {
        // SAFETY: a 'static handler, registered first so it sees our breakpoints before anyone else.
        let h = unsafe { AddVectoredExceptionHandler(1, handler) };
        HANDLER.store(h as usize, Ordering::Release);
    }
    let mut dr7 = 0u64;
    let mut addresses = [0u64; 4];
    for (i, &(address, kind)) in points.iter().enumerate().take(4) {
        addresses[i] = address as u64;
        dr7 |= 1 << (i * 2); // local enable
        match kind {
            Kind::Execute => {} // RW 00, LEN 00
            Kind::Write(len) => {
                let len_bits = if len == 8 { 0b10 } else { 0b11 }; // 8 or 4 bytes
                dr7 |= 0b01 << (16 + i * 4);
                dr7 |= len_bits << (18 + i * 4);
            }
        }
    }
    set_desired(addresses, dr7);
    ARMED.store(true, Ordering::Release);
    for_each_thread(|context| {
        for (i, &address) in addresses.iter().enumerate() {
            context.set(Context::DR0 + i * 8, address);
        }
        context.set(Context::DR7, dr7);
    })
}

fn set_desired(addresses: [u64; 4], dr7: u64) {
    // DR7 off first, so a thread never takes new addresses with old kinds.
    DESIRED[4].store(0, Ordering::Release);
    for (i, &address) in addresses.iter().enumerate() {
        DESIRED[i].store(address, Ordering::Release);
    }
    DESIRED[4].store(dr7, Ordering::Release);
}

/// Clears the watches on every thread.
pub fn disarm() {
    set_desired([0; 4], 0);
    for_each_thread(|context| {
        for i in 0..4 {
            context.set(Context::DR0 + i * 8, 0);
        }
        context.set(Context::DR7, 0);
    });
}

fn for_each_thread(mut change: impl FnMut(&mut Context)) -> usize {
    let mut done = 0;
    // SAFETY: a thread snapshot of our own process; each thread is suspended
    // around reading and writing its debug registers, then resumed.
    unsafe {
        let me = GetCurrentThreadId();
        let process = GetCurrentProcessId();
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot as isize == -1 {
            return 0;
        }
        let mut entry = ThreadEntry { size: size_of::<ThreadEntry>() as u32, usage: 0, thread_id: 0, owner_process_id: 0, base_priority: 0, delta_priority: 0, flags: 0 };
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.owner_process_id == process && entry.thread_id != me {
                let thread = OpenThread(THREAD_ACCESS, 0, entry.thread_id);
                if !thread.is_null() {
                    if SuspendThread(thread) != u32::MAX {
                        let mut context = Context([0; 0x4d0]);
                        context.0[Context::FLAGS..Context::FLAGS + 4].copy_from_slice(&CONTEXT_DEBUG_REGISTERS.to_le_bytes());
                        if GetThreadContext(thread, &mut context) != 0 {
                            change(&mut context);
                            if SetThreadContext(thread, &context) != 0 {
                                done += 1;
                            }
                        }
                        ResumeThread(thread);
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    done
}
