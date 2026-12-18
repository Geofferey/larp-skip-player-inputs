//! Step 2: leave the ACCOUNT PICKER / PLAYER screen as PLAYER does.
//!
//! What PLAYER does (caught by the step 1 watch): the screen's state asks its
//! state machine to remove it, and the machine's pop (`+0x22fec20(owner,
//! state)`) takes it off the stack, cleans it up and activates the state
//! under it; boot_flow then finishes and the game goes on. The pop does
//! nothing unless the state is the current one.
//!
//! The pop must run on the title's main thread, where the UI runs. The main
//! loop's call of the game update (`+0x11f744: call +0x2257700`, once a
//! frame) is redirected through a trampoline that saves the call's argument
//! registers, runs [`frame`], restores them and goes on to the update. About
//! every 16 ms it checks whether the screen is current, and once it has been
//! for [`SETTLE_MS`], it pops it, once. Then the trampoline only forwards.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::boot_flow::{self, INITIAL_INTERACTION};
use crate::image;

/// The main loop's call of the game update, once a frame.
pub const FRAME_CALL_SITE: usize = 0x0011_f744;
pub const GAME_UPDATE: usize = 0x0225_7700;
pub const GAME_UPDATE_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xEC, 0x30, 0xC5, 0xF8, 0x29, 0x74, 0x24, 0x20, 0x80, 0x3D, 0xC3, 0xC7, 0x1F];
/// The state machine's pop: `(owner, state)`.
pub const POP_STATE: usize = 0x022f_ec20;
pub const POP_STATE_CODE: [u8; 16] =
    [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x59, 0x08, 0x8B, 0x43, 0x04, 0x85, 0xC0];

/// How long the screen is left current before it is popped, so it has entered fully.
const SETTLE_MS: u64 = 300;
/// How often the hook looks (it runs many times a frame).
const LOOK_EVERY_MS: u64 = 16;

type Pop = unsafe extern "system" fn(usize, usize) -> usize;

static BASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);
/// Set once the screen has been popped, or once it can no longer appear.
pub static DONE: AtomicBool = AtomicBool::new(false);
/// Whether the per-frame hook also pops the screen state (`LARP_SKIP_PLAYER_ACCOUNT=pop`).
pub static POP_ENABLED: AtomicBool = AtomicBool::new(false);
/// What happened, for the watcher to log: 0 nothing yet, 1 popped, 2 pop refused.
pub static OUTCOME: AtomicUsize = AtomicUsize::new(0);
static LAST_LOOK: AtomicU64 = AtomicU64::new(0);
static SEEN_AT: AtomicU64 = AtomicU64::new(0);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
    fn GetCurrentProcess() -> *mut c_void;
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualProtect(address: *const c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
}

const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

/// Whether `code` (5 bytes at `site`) is `call target`.
fn is_call_to(code: &[u8], site: usize, target: usize) -> bool {
    code.len() >= 5
        && code[0] == 0xE8
        && (site as i64 + 5 + i64::from(i32::from_le_bytes([code[1], code[2], code[3], code[4]]))) as usize == target
}

/// The trampoline: keep the call's argument registers, run `hook`, then go on to `target`.
///
/// ```text
/// push rcx / rdx / r8 / r9          ; rsp is 16-aligned after these and the sub below
/// sub rsp, 0x68                     ; 0x20 shadow space, then xmm0-3
/// movups [rsp+0x20..0x50], xmm0-3
/// mov rax, hook ; call rax
/// movups xmm0-3, [rsp+0x20..0x50]
/// add rsp, 0x68 ; pop r9 / r8 / rdx / rcx
/// jmp qword ptr [rip+0] ; target
/// ```
fn trampoline(hook: usize, target: usize) -> Vec<u8> {
    let mut c = vec![0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x48, 0x83, 0xEC, 0x68];
    for (reg, disp) in [(0x44u8, 0x20u8), (0x4C, 0x30), (0x54, 0x40), (0x5C, 0x50)] {
        c.extend_from_slice(&[0x0F, 0x11, reg, 0x24, disp]);
    }
    c.extend_from_slice(&[0x48, 0xB8]);
    c.extend_from_slice(&(hook as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]);
    for (reg, disp) in [(0x44u8, 0x20u8), (0x4C, 0x30), (0x54, 0x40), (0x5C, 0x50)] {
        c.extend_from_slice(&[0x0F, 0x10, reg, 0x24, disp]);
    }
    c.extend_from_slice(&[0x48, 0x83, 0xC4, 0x68, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]);
    c.extend_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
    c.extend_from_slice(&(target as u64).to_le_bytes());
    c
}

/// A zeroed read/write page within a 32-bit jump of `near` (from larp-exit-game's patch.rs).
fn alloc_near(near: usize) -> Option<usize> {
    const GRANULARITY: usize = 0x10000;
    let around = near & !(GRANULARITY - 1);
    for step in 1..=0x7fff {
        for candidate in [around.checked_add(step * GRANULARITY), around.checked_sub(step * GRANULARITY)] {
            let Some(address) = candidate else { continue };
            // SAFETY: reserving free address space; failure returns null.
            let page = unsafe { VirtualAlloc(address as *mut c_void, 0x1000, 0x3000, PAGE_READWRITE) };
            if !page.is_null() {
                return Some(page as usize);
            }
        }
    }
    None
}

/// Installs the hook. Every byte is checked first; nothing is written unless
/// all of them are as expected.
///
/// # Safety
/// `base` is the mapped title image, before its main loop runs.
pub unsafe fn install(base: usize) -> Result<(), &'static str> {
    // SAFETY: the caller's mapped image.
    let size = unsafe { image::size_of_image(base) }.ok_or("no image")?;
    let code = |rva: usize| unsafe { core::slice::from_raw_parts((base + rva) as *const u8, 16) };
    let site = base + FRAME_CALL_SITE;
    if code(GAME_UPDATE) != GAME_UPDATE_CODE || code(POP_STATE) != POP_STATE_CODE {
        return Err("the game update or the pop is not the expected code");
    }
    if !is_call_to(code(FRAME_CALL_SITE), site, base + GAME_UPDATE) {
        return Err("the main loop does not call the game update where expected");
    }
    BASE.store(base, Ordering::Release);
    SIZE.store(size, Ordering::Release);

    let page = alloc_near(site).ok_or("no memory near the main loop for the trampoline")?;
    let thunk = trampoline(frame as unsafe extern "system" fn() as usize, base + GAME_UPDATE);
    let jump = i32::try_from(page as i64 - (site as i64 + 5)).map_err(|_| "the trampoline is out of reach")?;
    let mut call = [0xE8, 0, 0, 0, 0];
    call[1..].copy_from_slice(&jump.to_le_bytes());
    let mut old = 0u32;
    // SAFETY: our fresh page, then the checked 5-byte call of the title, before the main loop runs.
    unsafe {
        core::ptr::copy_nonoverlapping(thunk.as_ptr(), page as *mut u8, thunk.len());
        if VirtualProtect(page as *const _, 0x1000, PAGE_EXECUTE_READ, &mut old) == 0 {
            return Err("the trampoline could not be made executable");
        }
        FlushInstructionCache(GetCurrentProcess(), page as *const _, thunk.len());
        if VirtualProtect(site as *const _, 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("the main loop's call could not be made writable");
        }
        core::ptr::copy_nonoverlapping(call.as_ptr(), site as *mut u8, 5);
        VirtualProtect(site as *const _, 5, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), site as *const _, 5);
    }
    INSTALLED.store(true, Ordering::Release);
    Ok(())
}

/// Whether the per-frame trampoline is in place.
pub fn installed() -> bool {
    INSTALLED.load(Ordering::Acquire)
}

static INSTALLED: AtomicBool = AtomicBool::new(false);

/// How many frames the hook ran (for the log).
pub static CALLS: AtomicU64 = AtomicU64::new(0);

/// Once a frame on the main thread, before the game update: maybe leave the screen.
unsafe extern "system" fn frame() {
    crate::player::on_frame();
    crate::assign::on_frame();
    if POP_ENABLED.load(Ordering::Acquire) && !DONE.load(Ordering::Acquire) {
        CALLS.fetch_add(1, Ordering::Relaxed);
        look();
    }
}

fn look() {
    // SAFETY: a plain clock read.
    let now = unsafe { GetTickCount64() };
    let last = LAST_LOOK.load(Ordering::Relaxed);
    if now.wrapping_sub(last) < LOOK_EVERY_MS
        || LAST_LOOK.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return; // looked very recently, or another caller is looking now
    }
    let (base, size) = (BASE.load(Ordering::Acquire), SIZE.load(Ordering::Acquire));
    // SAFETY: the title image the hook was installed in.
    let Some(stack) = (unsafe { boot_flow::sample(base, size) }) else { return };
    let Some(top) = stack.top() else { return };
    if top.hash != INITIAL_INTERACTION {
        SEEN_AT.store(0, Ordering::Release);
        return;
    }
    let seen = SEEN_AT.load(Ordering::Acquire);
    if seen == 0 {
        SEEN_AT.store(now, Ordering::Release);
        return;
    }
    if now.wrapping_sub(seen) < SETTLE_MS {
        return;
    }
    DONE.store(true, Ordering::Release);
    let pop: Pop = unsafe { core::mem::transmute(base + POP_STATE) };
    // SAFETY: the title's own pop, on its UI thread, with the machine's owner
    // and its current state, as the screen's own "remove me" event calls it.
    unsafe { pop(stack.owner, top.object) };
    // SAFETY: sampled again on the same thread right after.
    let left = unsafe { boot_flow::sample(base, size) }
        .and_then(|s| s.top())
        .is_none_or(|t| t.object != top.object);
    OUTCOME.store(if left { 1 } else { 2 }, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    static HOOK_RAN: AtomicU64 = AtomicU64::new(0);

    extern "system" fn test_hook() {
        HOOK_RAN.fetch_add(1, Ordering::SeqCst);
    }

    extern "system" fn target(a: u64, b: u64, c: u64, d: f64) -> u64 {
        a * 1000 + b * 100 + c * 10 + d as u64
    }

    #[test]
    fn the_trampoline_runs_the_hook_and_keeps_the_arguments() {
        let code = trampoline(test_hook as extern "system" fn() as usize, target as extern "system" fn(u64, u64, u64, f64) -> u64 as usize);
        // SAFETY: a private executable test page holding the trampoline.
        let f: extern "system" fn(u64, u64, u64, f64) -> u64 = unsafe {
            let page = VirtualAlloc(core::ptr::null_mut(), 0x1000, 0x3000, PAGE_EXECUTE_READWRITE);
            assert!(!page.is_null());
            core::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
            FlushInstructionCache(GetCurrentProcess(), page, code.len());
            core::mem::transmute(page)
        };
        assert_eq!(f(1, 2, 3, 4.0), 1234);
        assert_eq!(f(5, 6, 7, 8.0), 5678);
        assert_eq!(HOOK_RAN.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_call_is_read_from_its_bytes() {
        // FRAME_CALL_SITE's bytes on 1.0.2.1: call +0x2257700 from +0x11f744.
        let bytes = [0xE8, 0xB7, 0x7F, 0x13, 0x02];
        assert!(is_call_to(&bytes, 0x1_4011_f744, 0x1_4225_7700));
        assert!(!is_call_to(&bytes, 0x1_4011_f744, 0x1_4225_7701));
    }
}
