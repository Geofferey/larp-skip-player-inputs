//! Player 1's controller: what the first input after the start screen does.
//!
//! The user service (+0x9ab3020) keeps a pending list (count +0x564, 0x48-byte
//! entries at +0x568) and per-player input slots (+0x28, +0xc8, ...). Every
//! frame, +0x6aeb00 looks for activity on a slot; on the first it runs the
//! block at +0x6aeb98:
//!
//! ```text
//! build(svc, &item, count, entries)   +0x6aece0   merge the pending entries
//! if valid(&item):                    +0x6aec10
//!     apply(svc, &item)               +0x2211520  every slot; clears the pending list
//!     assign(slot, &item)             +0x22115f0  the slot is now assigned (+0x9d = 1)
//! release item+0x20                   its vtable's +0x10
//! ```
//!
//! A real press on the start screen does this on the same frame as PLAYER.
//! The skip does not press anything, so the pending entry stays and the game
//! later shows "Controller Disconnected". [`run`] does the same block for
//! player 1's slot (+0x28), on the main thread, once.

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

pub const SERVICE: usize = 0x09ab_3020;
pub const PENDING_COUNT: usize = 0x564;
const PENDING_ENTRIES: usize = 0x568;
const SLOT: usize = 0x28;

const BLOCK: usize = 0x006a_eb98;
#[rustfmt::skip]
const BLOCK_CODE: [u8; 96] = [
    0x44, 0x8B, 0x86, 0x64, 0x05, 0x00, 0x00, 0x4C, 0x8B, 0x8E, 0x68, 0x05, 0x00, 0x00, 0x48, 0x8D,
    0x5C, 0x24, 0x28, 0x48, 0x89, 0xF1, 0x48, 0x89, 0xDA, 0xE8, 0x2A, 0x01, 0x00, 0x00, 0x48, 0x89,
    0xD9, 0xE8, 0x52, 0x00, 0x00, 0x00, 0x84, 0xC0, 0x75, 0x12, 0x48, 0x8B, 0x4C, 0x24, 0x48, 0x48,
    0x85, 0xC9, 0x75, 0x25, 0x48, 0x83, 0xC4, 0x70, 0x5B, 0x5F, 0x5E, 0xC3, 0x48, 0x8D, 0x5C, 0x24,
    0x28, 0x48, 0x89, 0xF1, 0x48, 0x89, 0xDA, 0xE8, 0x3C, 0x29, 0xB6, 0x01, 0x48, 0x89, 0xF9, 0x48,
    0x89, 0xDA, 0xE8, 0x01, 0x2A, 0xB6, 0x01, 0xEB, 0xD1, 0x48, 0x8B, 0x01, 0xFF, 0x50, 0x10, 0xEB,
];
// The calls in the block (their targets are part of the bytes checked).
/// The build step: walks the pending entries (each a GameInput device id,
/// 32 bytes, then the device object at +0x20) and asks each device's current
/// reading for its gamepad state (larp-hle's `gamepad_state`, vt+0xb0); only
/// one with a button held is copied into the item. So it waits for a press.
#[allow(dead_code)]
const BUILD: usize = 0x006a_ece0;
/// What the build step does with that entry (+0x6aee88): copy it into the
/// item (the id, the device object with a reference taken, then defaults).
const COPY: usize = 0x0221_1310;
const COPY_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xEC, 0x20, 0xC5, 0xFC, 0x10, 0x02, 0x48, 0x89, 0xCE, 0xC5, 0xFC, 0x11, 0x01];
const VALID: usize = 0x006a_ec10;
const APPLY: usize = 0x0221_1520;
const ASSIGN: usize = 0x0221_15f0;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// 0: nothing asked, 1: asked, 2: assigned, 3: nothing pending, 4: not valid.
pub static STATE: AtomicU8 = AtomicU8::new(0);

/// The item the block builds on its stack (0x48 bytes at rsp+0x28).
#[repr(C, align(16))]
struct Item([u8; 0x80]);

fn code_is(at: usize, code: &[u8]) -> bool {
    crate::boot_flow::readable(at, code.len())
        // SAFETY: checked readable just before.
        && unsafe { core::slice::from_raw_parts(at as *const u8, code.len()) } == code
}

pub fn matches(base: usize) -> bool {
    code_is(base + BLOCK, &BLOCK_CODE) && code_is(base + COPY, &COPY_CODE)
}

/// Asks for the assignment on the next frame.
pub fn request(base: usize) {
    BASE.store(base, Ordering::Release);
    STATE.store(1, Ordering::Release);
}

/// On the main thread, once a frame.
pub fn on_frame() {
    if STATE.compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    let base = BASE.load(Ordering::Acquire);
    let svc = base + SERVICE;
    // SAFETY: the user service is a static object of the title; the block's
    // code was checked (`matches`) before asking; this runs on the main
    // thread, where the title runs the same block.
    unsafe {
        let count = ((svc + PENDING_COUNT) as *const u32).read_volatile();
        if count == 0 {
            STATE.store(3, Ordering::Release);
            return;
        }
        let entries = ((svc + PENDING_ENTRIES) as *const usize).read_volatile();
        let copy: unsafe extern "system" fn(*mut Item, usize) = core::mem::transmute(base + COPY);
        let valid: unsafe extern "system" fn(*mut Item) -> u8 = core::mem::transmute(base + VALID);
        let apply: unsafe extern "system" fn(usize, *mut Item) = core::mem::transmute(base + APPLY);
        let assign: unsafe extern "system" fn(usize, *mut Item) = core::mem::transmute(base + ASSIGN);
        let mut item = Item([0; 0x80]);
        // The first pending entry, as the build step copies it once its
        // device shows a button: no reading is made up, the press is not needed.
        copy(&mut item, entries);
        let ok = valid(&mut item) != 0;
        if ok {
            apply(svc, &mut item);
            assign(svc + SLOT, &mut item);
        }
        let held = (item.0.as_ptr().add(0x20) as *const usize).read();
        if held != 0 {
            let release: unsafe extern "system" fn(usize) = core::mem::transmute(*((*(held as *const usize)) as *const usize).add(2));
            release(held);
        }
        STATE.store(if ok { 2 } else { 4 }, Ordering::Release);
    }
}
