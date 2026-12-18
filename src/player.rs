//! The skip: hand the start screen its own PLAYER event.
//!
//! The screen's UI event handler (+0x27ed5f0, `(screen, event)`) checks that
//! the event and its action (`event + 0x18`) are of the expected kinds (the
//! first virtual function of each, given a type, answers yes) and reads the
//! action's id at `action + 8`. On PLAYER (0xbba288ab) it ties the controller
//! (+0x5268610's pad) to the signed-in user if none is tied yet, through the
//! user service, and sets the screen's transition (0x3ccaf19b) - exactly what
//! a real press does, so the game has its controller afterwards.
//!
//! [`request`] is called from the watcher thread; the event is delivered on
//! the title's main thread by [`on_frame`], from the per-frame trampoline
//! ([`crate::skip`]).

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

pub const HANDLER: usize = 0x027e_d5f0;
pub const HANDLER_CODE: [u8; 16] =
    [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x70, 0x48, 0x8D, 0x5C, 0x24, 0x30, 0x48, 0x89, 0xCE, 0x48];
/// The PLAYER action's id.
pub const PLAYER_ACTION: u32 = 0xbba2_88ab;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// The screen object waiting for its event (0: none).
static TARGET: AtomicUsize = AtomicUsize::new(0);
/// 0: nothing asked, 1: asked, 2: delivered.
pub static STATE: AtomicU8 = AtomicU8::new(0);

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
    crate::boot_flow::readable(base + HANDLER, HANDLER_CODE.len())
        // SAFETY: checked readable just before.
        && unsafe { core::slice::from_raw_parts((base + HANDLER) as *const u8, HANDLER_CODE.len()) } == HANDLER_CODE
}

/// Asks for the PLAYER event to be handed to `screen` on the next frame.
pub fn request(base: usize, screen: usize) {
    BASE.store(base, Ordering::Release);
    TARGET.store(screen, Ordering::Release);
    STATE.store(1, Ordering::Release);
}

/// On the main thread, once a frame: deliver a requested event.
pub fn on_frame() {
    let screen = TARGET.swap(0, Ordering::AcqRel);
    if screen == 0 {
        return;
    }
    let base = BASE.load(Ordering::Acquire);
    let vtable = Vtable([is_kind as extern "system" fn(usize, usize) -> usize as usize; 4]);
    let action = Action { vtable: &vtable, id: u64::from(PLAYER_ACTION) };
    let event = Event { vtable: &vtable, _pad: [0; 2], action: &action, _rest: [0; 4] };
    let handler: unsafe extern "system" fn(usize, *const Event) = unsafe { core::mem::transmute(base + HANDLER) };
    // SAFETY: the screen's own handler (checked by `matches`), on the main
    // thread, with its screen object and an event shaped as it reads one.
    unsafe { handler(screen, &event) };
    STATE.store(2, Ordering::Release);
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
