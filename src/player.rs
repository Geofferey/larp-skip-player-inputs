//! PLAYER: hand the start screen its own PLAYER event.
//!
//! The screen's UI event handler (+0x27ed5f0, `(screen, event)`, in its
//! class's vtable) checks that the event and its action (`event + 0x18`) are
//! of the expected kinds (the first virtual function of each, given a kind,
//! answers yes) and reads the action's id at `action + 8`. On PLAYER
//! (0xbba288ab) it sets the screen's transition into the game, as a real
//! press does.

use crate::boot_flow::code_is;

pub const HANDLER: usize = 0x027e_d5f0;
const HANDLER_CODE: [u8; 16] =
    [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x70, 0x48, 0x8D, 0x5C, 0x24, 0x30, 0x48, 0x89, 0xCE, 0x48];
/// `cmp eax, 0xbba288ab` in the handler.
const PLAYER_CHECK: usize = 0x027e_d673;
const PLAYER_CHECK_CODE: [u8; 5] = [0x3D, 0xAB, 0x88, 0xA2, 0xBB];
/// The PLAYER action's id.
const PLAYER_ACTION: u32 = 0xbba2_88ab;

/// "Are you of this kind?": yes.
extern "system" fn is_kind(_this: usize, _kind: usize) -> usize {
    1
}

/// One virtual function, [`is_kind`], in every slot (read by the title, not by us).
#[repr(C)]
#[allow(dead_code)]
struct Vtable([usize; 4]);
/// An action: its vtable, then its id at +8.
#[repr(C)]
struct Action {
    vtable: *const Vtable,
    id: u64,
}
/// An event: its vtable, then the action at +0x18.
#[repr(C)]
struct Event {
    vtable: *const Vtable,
    _pad: [usize; 2],
    action: *const Action,
    _rest: [usize; 4],
}

/// Whether the handler is the expected code.
pub fn matches(base: usize) -> bool {
    code_is(base + HANDLER, &HANDLER_CODE) && code_is(base + PLAYER_CHECK, &PLAYER_CHECK_CODE)
}

/// Hands `screen` the PLAYER event.
///
/// # Safety
/// On the title's main thread, with [`matches`] true and `screen` the start
/// screen's object (its class holds [`HANDLER`]).
pub unsafe fn deliver(base: usize, screen: usize) {
    let vtable = Vtable([is_kind as extern "system" fn(usize, usize) -> usize as usize; 4]);
    let action = Action { vtable: &vtable, id: u64::from(PLAYER_ACTION) };
    let event = Event { vtable: &vtable, _pad: [0; 2], action: &action, _rest: [0; 4] };
    // SAFETY: per the caller: the screen's own handler, with its object and
    // an event shaped as it reads one.
    unsafe {
        let handler: unsafe extern "system" fn(usize, *const Event) = core::mem::transmute(base + HANDLER);
        handler(screen, &event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_event_is_laid_out_as_the_handler_reads_it() {
        // The handler reads the action at event + 0x18 and its id at action + 8.
        assert_eq!(core::mem::offset_of!(Event, action), 0x18);
        assert_eq!(core::mem::offset_of!(Action, id), 8);
        assert_eq!(is_kind(0, 0), 1);
    }
}
