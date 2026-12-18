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
    code_is(base + HANDLER, &HANDLER_CODE)
}

/// The "connect a controller" screen (inner class +0x62edd90) after the skip:
/// its UI event handler, shaped like the start screen's: event kind, action
/// at +0x18, the action's id at +8, then +0x27e6650 maps the id to one of
/// the screen's transitions.
pub const DIALOG_CLASS: usize = 0x062e_dd90;
pub const DIALOG_HANDLER: usize = 0x027e_65e0;
pub const DIALOG_HANDLER_CODE: [u8; 16] =
    [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x5C, 0x24, 0x28, 0x48, 0x89, 0xCE, 0x48];
/// The action map: `cmp edx, 0x13acf072` ... (the press's action is 0x13acf073).
pub const DIALOG_ACTIONS: usize = 0x027e_6650;
pub const DIALOG_ACTIONS_CODE: [u8; 6] = [0x81, 0xFA, 0x72, 0xF0, 0xAC, 0x13];
/// The action the press is (it sets transition 0x6ab4c06d, which closes the dialog).
pub const DIALOG_ACTION: u32 = 0x13ac_f073;

/// The popup's pending transition: its update (+0x27d1a00, from slot 14
/// +0x27d2040) sets the transition stored here and clears it. Any key stores
/// [`POPUP_CLOSE`] here.
pub const POPUP_PENDING: usize = 0x70;
pub const POPUP_CLOSE: u32 = 0xebd1_9c80;
/// The popup update's check (`cmp dword [rcx+0x70], 0`, then the set from it).
pub const POPUP_CHECK: usize = 0x027d_1a00;
pub const POPUP_CHECK_CODE: [u8; 9] = [0x56, 0x48, 0x83, 0xEC, 0x20, 0x83, 0x79, 0x70, 0x00];
/// The popup object waiting for its close (0: none).
static POPUP_TARGET: AtomicUsize = AtomicUsize::new(0);
/// 0: nothing asked, 1: asked, 2: stored, 3: something else was pending.
pub static POPUP_STATE: AtomicU8 = AtomicU8::new(0);

pub fn popup_matches(base: usize) -> bool {
    code_is(base + POPUP_CHECK, &POPUP_CHECK_CODE)
}

/// Asks for `popup`'s close to be stored on the next frame.
pub fn request_popup_close(base: usize, popup: usize) {
    BASE.store(base, Ordering::Release);
    POPUP_TARGET.store(popup, Ordering::Release);
    POPUP_STATE.store(1, Ordering::Release);
}

/// The dialog object waiting for its event (0: none).
static DIALOG_TARGET: AtomicUsize = AtomicUsize::new(0);
/// 0: nothing asked, 1: asked, 2: delivered.
pub static DIALOG_STATE: AtomicU8 = AtomicU8::new(0);

fn code_is(at: usize, code: &[u8]) -> bool {
    crate::boot_flow::readable(at, code.len())
        // SAFETY: checked readable just before.
        && unsafe { core::slice::from_raw_parts(at as *const u8, code.len()) } == code
}

/// Whether the dialog's handler and action map are the expected code.
pub fn dialog_matches(base: usize) -> bool {
    code_is(base + DIALOG_HANDLER, &DIALOG_HANDLER_CODE) && code_is(base + DIALOG_ACTIONS, &DIALOG_ACTIONS_CODE)
}

/// Asks for the PLAYER event to be handed to `screen` on the next frame.
pub fn request(base: usize, screen: usize) {
    BASE.store(base, Ordering::Release);
    TARGET.store(screen, Ordering::Release);
    STATE.store(1, Ordering::Release);
}

/// Asks for the dialog's own press to be handed to `dialog` on the next frame.
pub fn request_dialog(base: usize, dialog: usize) {
    BASE.store(base, Ordering::Release);
    DIALOG_TARGET.store(dialog, Ordering::Release);
    DIALOG_STATE.store(1, Ordering::Release);
}

/// Calls `handler(object, event)` with an event carrying `action`.
///
/// # Safety
/// On the main thread, with a handler of the shape this event is laid out for.
unsafe fn deliver(handler: usize, object: usize, action: u32) {
    let vtable = Vtable([is_kind as extern "system" fn(usize, usize) -> usize as usize; 4]);
    let action = Action { vtable: &vtable, id: u64::from(action) };
    let event = Event { vtable: &vtable, _pad: [0; 2], action: &action, _rest: [0; 4] };
    // SAFETY: per the caller.
    let handler: unsafe extern "system" fn(usize, *const Event) = unsafe { core::mem::transmute(handler) };
    unsafe { handler(object, &event) };
}

/// On the main thread, once a frame: deliver a requested event.
pub fn on_frame() {
    let base = BASE.load(Ordering::Acquire);
    let screen = TARGET.swap(0, Ordering::AcqRel);
    if screen != 0 {
        // SAFETY: the screen's own handler (checked by `matches`), on the main
        // thread, with its screen object and an event shaped as it reads one.
        unsafe { deliver(base + HANDLER, screen, PLAYER_ACTION) };
        STATE.store(2, Ordering::Release);
        // What a real press also does on that frame: player 1's slot takes
        // the pending controller (crate::assign), right after this.
        if crate::assign::matches(base) {
            crate::assign::request(base);
        } else {
            crate::assign::STATE.store(5, Ordering::Release);
        }
    }
    let popup = POPUP_TARGET.swap(0, Ordering::AcqRel);
    if popup != 0 {
        let at = (popup + POPUP_PENDING) as *mut u32;
        // SAFETY: the popup's own pending-transition field (the watcher found
        // the popup by class this frame's predecessor; UI objects live on the
        // main thread, where this runs, so nothing frees it under us).
        let stored = unsafe {
            if at.read_volatile() == 0 {
                at.write_volatile(POPUP_CLOSE);
                true
            } else {
                false
            }
        };
        POPUP_STATE.store(if stored { 2 } else { 3 }, Ordering::Release);
    }
    let dialog = DIALOG_TARGET.swap(0, Ordering::AcqRel);
    if dialog != 0 {
        // SAFETY: the dialog's own handler (checked by `dialog_matches`), the
        // same event shape, its own object (the watcher found it by class).
        unsafe { deliver(base + DIALOG_HANDLER, dialog, DIALOG_ACTION) };
        DIALOG_STATE.store(2, Ordering::Release);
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
