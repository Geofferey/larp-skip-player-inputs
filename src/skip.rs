//! The skip, on the title's main thread.
//!
//! The main loop's call of the game update (`+0x11f744: call +0x2257700`, once
//! a frame) is redirected through a trampoline that saves the call's argument
//! registers, runs [`frame`], restores them and goes on to the update. Until
//! it is done, [`frame`] reads `boot_flow`'s current state:
//!
//! 1. While the ACCOUNT PICKER / PLAYER screen is current, it asks the
//!    layer's own gate whether it takes a new transition
//!    ([`transition::accepting`]: the screen's opening transition is done).
//!    On the first frame it does, it starts the screen's transition into the
//!    game, once, the way the layer does after PLAYER ([`transition::start`]).
//!    No event is made.
//! 2. From then on, on the first frame a controller is pending, it gives it to
//!    player 1 ([`crate::assign`]), once, as a real press does.
//!
//! If `boot_flow` ends without the screen, it stops without doing anything.
//! After that the trampoline only forwards (one atomic load a frame).

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};

use crate::boot_flow::{self, INITIAL_INTERACTION};
use crate::{assign, image, log, transition, ui};

/// The main loop's call of the game update, once a frame.
const FRAME_CALL_SITE: usize = 0x0011_f744;
const GAME_UPDATE: usize = 0x0225_7700;
const GAME_UPDATE_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xEC, 0x30, 0xC5, 0xF8, 0x29, 0x74, 0x24, 0x20, 0x80, 0x3D, 0xC3, 0xC7, 0x1F];

/// Only for the log: how long the screen may stay current after its transition started
/// before the log says so (nothing is done again).
const REPORT_AFTER_MS: u64 = 5000;
/// Only for the log: how long after the transition started a pending controller is waited for.
const ASSIGN_WITHIN_MS: u64 = 30_000;

static BASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);
static STARTED_AT: AtomicU64 = AtomicU64::new(0);

/// The screen step.
const WAITING: u8 = 0;
const DELIVERED: u8 = 1;
const DONE: u8 = 2;
static PHASE: AtomicU8 = AtomicU8::new(WAITING);
/// When the screen became current, and when its transition started (ms on [`now`]).
static SEEN_AT: AtomicU64 = AtomicU64::new(0);
static DELIVERED_AT: AtomicU64 = AtomicU64::new(0);
static BOOT_SEEN: AtomicBool = AtomicBool::new(false);
static NOT_FOUND_LOGGED: AtomicBool = AtomicBool::new(false);

/// The controller step: not yet, waiting for a pending controller, finished.
const NOT_YET: u8 = 0;
const PENDING: u8 = 1;
const FINISHED: u8 = 2;
static ASSIGN: AtomicU8 = AtomicU8::new(NOT_YET);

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

fn now() -> u64 {
    // SAFETY: a plain clock read.
    unsafe { GetTickCount64() }
}

/// A log line stamped with the seconds since the title was found.
fn say(text: &str) {
    let t = now().saturating_sub(STARTED_AT.load(Ordering::Acquire)) as f64 / 1000.0;
    log::line(&format!("[{t:8.2}s] {text}"));
}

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

/// Installs the hook. Every byte the skip uses is checked first; nothing is
/// written unless all of them are as expected.
///
/// # Safety
/// `base` is the mapped title image, before its main loop runs.
pub unsafe fn install(base: usize) -> Result<(), &'static str> {
    STARTED_AT.store(now(), Ordering::Release);
    // SAFETY: the caller's mapped image.
    let size = unsafe { image::size_of_image(base) }.ok_or("no image")?;
    let site = base + FRAME_CALL_SITE;
    if !boot_flow::code_is(base + GAME_UPDATE, &GAME_UPDATE_CODE) {
        return Err("the game update is not the expected code");
    }
    if !transition::matches(base) {
        return Err("the start screen's transition code is not the expected code");
    }
    if !assign::matches(base) {
        return Err("the controller assignment is not the expected code");
    }
    // SAFETY: the caller's mapped image; 5 bytes of its code.
    if !is_call_to(unsafe { core::slice::from_raw_parts(site as *const u8, 5) }, site, base + GAME_UPDATE) {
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
    Ok(())
}

/// Once a frame on the main thread, before the game update.
unsafe extern "system" fn frame() {
    let phase = PHASE.load(Ordering::Acquire);
    let assign = ASSIGN.load(Ordering::Acquire);
    if phase == DONE && assign != PENDING {
        return;
    }
    let now = now();
    let base = BASE.load(Ordering::Acquire);
    if phase != DONE {
        // SAFETY: the title image the hook was installed in, on its main thread.
        screen_step(base, now, unsafe { boot_flow::current(base, SIZE.load(Ordering::Acquire)) });
    }
    if ASSIGN.load(Ordering::Acquire) == PENDING {
        controller_step(base, now);
    }
}

fn screen_step(base: usize, now: u64, current: Option<Option<u32>>) {
    let on_screen = current == Some(Some(INITIAL_INTERACTION));
    if current.is_some() {
        BOOT_SEEN.store(true, Ordering::Release);
    }
    if PHASE.load(Ordering::Acquire) == DELIVERED {
        let since = now.saturating_sub(DELIVERED_AT.load(Ordering::Acquire));
        if !on_screen {
            say(&format!("SKIPPED: the start screen is gone {since} ms after its transition started."));
            PHASE.store(DONE, Ordering::Release);
        } else if since > REPORT_AFTER_MS {
            say(&format!("the start screen is still up {since} ms after its transition started; press as usual."));
            PHASE.store(DONE, Ordering::Release);
        }
        return;
    }
    if !on_screen {
        if current.is_none() && BOOT_SEEN.load(Ordering::Acquire) {
            say("boot_flow ended without the ACCOUNT PICKER / PLAYER screen; nothing done.");
            PHASE.store(DONE, Ordering::Release);
        }
        SEEN_AT.store(0, Ordering::Release);
        return;
    }
    let seen = match SEEN_AT.load(Ordering::Acquire) {
        0 => {
            SEEN_AT.store(now, Ordering::Release);
            now
        }
        t => t,
    };
    let Some(screen) = ui::screen_with(base, base + transition::HANDLER) else {
        if now.saturating_sub(seen) > REPORT_AFTER_MS && !NOT_FOUND_LOGGED.swap(true, Ordering::AcqRel) {
            say("the start screen is up but its object was not found; still looking.");
        }
        return;
    };
    if screen.state != ui::RUNNING || !transition::accepting(screen.layer) {
        return;
    }
    // SAFETY: checked at install (`transition::matches`); the start screen's
    // layer and app, the layer accepting; the main thread, before the update.
    if !unsafe { transition::start(base, screen.layer, screen.app) } {
        say("the start screen's app has no transition into the game; nothing done.");
        PHASE.store(DONE, Ordering::Release);
        return;
    }
    say(&format!(
        "the start screen's transition into the game started {} ms after it came up, on the first frame its layer takes it.",
        now.saturating_sub(seen)
    ));
    DELIVERED_AT.store(now, Ordering::Release);
    PHASE.store(DELIVERED, Ordering::Release);
    ASSIGN.store(PENDING, Ordering::Release);
}

fn controller_step(base: usize, now: u64) {
    let since = now.saturating_sub(DELIVERED_AT.load(Ordering::Acquire));
    if assign::pending(base).unwrap_or(0) == 0 {
        if since > ASSIGN_WITHIN_MS {
            say(&format!("no controller was pending within {} s of the transition; left to the game.", ASSIGN_WITHIN_MS / 1000));
            ASSIGN.store(FINISHED, Ordering::Release);
        }
        return;
    }
    // SAFETY: checked at install (`assign::matches`); the main thread.
    let outcome = unsafe { assign::run(base) };
    say(&format!(
        "player 1's controller {} {since} ms after the transition started; pending now {:?}.",
        match outcome {
            assign::Outcome::Assigned => "assigned",
            assign::Outcome::NothingPending => "not assigned (nothing pending)",
            assign::Outcome::NotValid => "not assigned (its entry is not valid; left to the game)",
        },
        assign::pending(base)
    ));
    ASSIGN.store(FINISHED, Ordering::Release);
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
        let code = trampoline(
            test_hook as extern "system" fn() as usize,
            target as extern "system" fn(u64, u64, u64, f64) -> u64 as usize,
        );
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
