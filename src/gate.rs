//! Step 2: jump past the ACCOUNT PICKER / PLAYER screen.
//!
//! What the step 1 runs found: while the screen is up, the UI manager is in
//! the middle of a transition. The next app is already running; the current
//! one is closing (lifecycle state 3, `app + 0x58`) and stays so until it may
//! finish. Each frame the app lifecycle (`+0x1969770`) asks it, in its
//! "closing" branch:
//!
//! ```text
//! +0x196981b  call +0x5e7a70     ; may this closing app finish?
//! +0x1969820  or   sil, al
//! +0x1969823  cmp  sil, 1
//! +0x1969827  jne  return        ; 75 95: not yet, keep waiting
//! +0x1969829  ...                ; finish closing; the game goes on
//! ```
//!
//! PLAYER is what makes it fall through. The skip writes `jmp +0` (EB 00) over
//! that `jne` while the screen is up, so the closing app finishes as it does
//! after PLAYER, and writes `jne` back as soon as the screen is gone: the
//! branch serves every closing UI app, so it is changed for no longer.

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

/// `call +0x5e7a70 ; or sil, al ; cmp sil, 1` and the `jne` after them.
const CHECK_AT: usize = 0x0196_981b;
const CHECK: [u8; 14] = [0xE8, 0x50, 0xE2, 0xC7, 0xFE, 0x40, 0x08, 0xC6, 0x40, 0x80, 0xFE, 0x01, 0x75, 0x95];
/// The `jne` (two bytes) and what replaces it.
const BRANCH_AT: usize = CHECK_AT + 12;
const WAIT: [u8; 2] = [0x75, 0x95];
const GO_ON: [u8; 2] = [0xEB, 0x00];

/// Where the branch was patched (0: not patched).
static PATCHED: AtomicUsize = AtomicUsize::new(0);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn VirtualProtect(address: *const c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
}

const PAGE_EXECUTE_READWRITE: u32 = 0x40;

/// Whether the title holds the expected check at `base`.
pub fn matches(base: usize) -> bool {
    // SAFETY: inside the matched title image.
    unsafe { core::slice::from_raw_parts((base + CHECK_AT) as *const u8, CHECK.len()) == CHECK }
}

/// Two bytes written in one aligned-or-not 16-bit store (the branch does not
/// cross a cache line), so the main thread sees the old or the new branch,
/// never half of each.
///
/// # Safety
/// `at` is the checked branch in the title's code.
unsafe fn write(at: usize, bytes: [u8; 2]) -> bool {
    let mut old = 0u32;
    // SAFETY: the caller's checked two bytes of title code.
    unsafe {
        if VirtualProtect(at as *const c_void, 2, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        (at as *mut u16).write_volatile(u16::from_le_bytes(bytes));
        VirtualProtect(at as *const c_void, 2, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const c_void, 2);
    }
    true
}

/// Writes `jmp +0` over the `jne`: the closing app finishes.
pub fn begin(base: usize) -> Result<(), &'static str> {
    if PATCHED.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    if !matches(base) {
        return Err("the closing check is not the expected code");
    }
    let at = base + BRANCH_AT;
    if (at & 63) == 63 {
        return Err("the branch crosses a cache line");
    }
    // SAFETY: the branch just checked.
    if !unsafe { write(at, GO_ON) } {
        return Err("the branch could not be made writable");
    }
    PATCHED.store(at, Ordering::Release);
    Ok(())
}

/// Writes the `jne` back.
pub fn end() {
    let at = PATCHED.swap(0, Ordering::AcqRel);
    if at != 0 {
        // SAFETY: the branch this module patched, given back its own bytes.
        unsafe { write(at, WAIT) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_patch_is_the_jne_after_the_check() {
        assert_eq!(BRANCH_AT, 0x0196_9827);
        assert_eq!(CHECK[12..14], WAIT);
        // jne rel8 -0x6b back to the return; jmp +0 goes on to the next instruction.
        assert_eq!(GO_ON, [0xEB, 0x00]);
    }
}
