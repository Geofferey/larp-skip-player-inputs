//! Player 1's controller: what the first press on the start screen also does.
//!
//! The user service (+0x9ab3020) keeps a pending list (count +0x564, 0x48-byte
//! entries at +0x568) and per-player input slots (+0x28, +0xc8, ...). Each
//! entry is a GameInput device id (32 bytes; larp-hle's read `larp` and the
//! pad number) with the device object at +0x20. Every frame, +0x6aeb00 runs
//! the block at +0x6aeb98:
//!
//! ```text
//! build(svc, &item, count, entries)   +0x6aece0   copies an entry (+0x2211310) only
//!                                                 while its device's reading shows a button
//! if valid(&item):                    +0x6aec10
//!     apply(svc, &item)               +0x2211520  every slot; clears the pending list
//!     assign(slot, &item)             +0x22115f0  the slot is now assigned (+0x9d = 1)
//! release item+0x20                   its vtable's +0x10
//! ```
//!
//! So the controller waits for a press. The skip presses nothing, and the
//! game later shows "Controller Disconnected" until one comes. [`run`] makes
//! the copy itself and runs the rest of the block for player 1's slot (+0x28):
//! no reading is made up and no input is sent.

use crate::boot_flow::{code_is, read};

const SERVICE: usize = 0x09ab_3020;
const PENDING_COUNT: usize = 0x564;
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
// The block's calls (their targets are part of the bytes checked).
const VALID: usize = 0x006a_ec10;
const APPLY: usize = 0x0221_1520;
const ASSIGN: usize = 0x0221_15f0;
/// The build step's copy of an entry (+0x6aee88): the id, the device object
/// with a reference taken, then defaults.
const COPY: usize = 0x0221_1310;
const COPY_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xEC, 0x20, 0xC5, 0xFC, 0x10, 0x02, 0x48, 0x89, 0xCE, 0xC5, 0xFC, 0x11, 0x01];

/// What [`run`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Assigned,
    NothingPending,
    NotValid,
}

/// The item the block builds on its stack (0x48 bytes at rsp+0x28).
#[repr(C, align(16))]
struct Item([u8; 0x80]);

/// Whether the block and the copy are the expected code.
pub fn matches(base: usize) -> bool {
    code_is(base + BLOCK, &BLOCK_CODE) && code_is(base + COPY, &COPY_CODE)
}

/// The number of pending entries now.
pub fn pending(base: usize) -> Option<u32> {
    read(base + SERVICE + PENDING_COUNT)
}

/// Gives player 1 the first pending controller.
///
/// # Safety
/// On the title's main thread (where the title runs the same block), with
/// [`matches`] true.
pub unsafe fn run(base: usize) -> Outcome {
    let svc = base + SERVICE;
    let (Some(count), Some(entries)) = (pending(base), read::<usize>(svc + PENDING_ENTRIES)) else {
        return Outcome::NothingPending;
    };
    if count == 0 || entries == 0 {
        return Outcome::NothingPending;
    }
    // SAFETY: per the caller: the title's own functions on its static user
    // service, in the order its block calls them.
    unsafe {
        let copy: unsafe extern "system" fn(*mut Item, usize) = core::mem::transmute(base + COPY);
        let valid: unsafe extern "system" fn(*mut Item) -> u8 = core::mem::transmute(base + VALID);
        let apply: unsafe extern "system" fn(usize, *mut Item) = core::mem::transmute(base + APPLY);
        let assign: unsafe extern "system" fn(usize, *mut Item) = core::mem::transmute(base + ASSIGN);
        let mut item = Item([0; 0x80]);
        copy(&mut item, entries);
        let ok = valid(&mut item) != 0;
        if ok {
            apply(svc, &mut item);
            assign(svc + SLOT, &mut item);
        }
        // The reference the copy took on the device object.
        let held = (item.0.as_ptr().add(0x20) as *const usize).read();
        if held != 0 {
            let vtable = *(held as *const usize);
            let release: unsafe extern "system" fn(usize) = core::mem::transmute(*(vtable as *const usize).add(2));
            release(held);
        }
        if ok { Outcome::Assigned } else { Outcome::NotValid }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_item_has_room_for_an_entry() {
        // The block keeps it at rsp+0x28 with the device object at +0x20 and 0x48 bytes in all.
        assert!(size_of::<Item>() >= 0x48);
        assert_eq!(align_of::<Item>(), 16);
    }
}
