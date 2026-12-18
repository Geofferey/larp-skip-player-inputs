//! The load-time entry: watch for the title image and hand it to [`crate::watch`].
//! Adapted from SavageCore/larp-exit-game (GPL-3.0-or-later).

use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::{image, log, skip, watch};

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
}

#[allow(dead_code)] // the fields document the loader's record; only dll_base is read
#[repr(C)]
struct LdrDllNotificationData {
    flags: u32,
    full_dll_name: *const c_void,
    base_dll_name: *const c_void,
    dll_base: *mut c_void,
    size_of_image: u32,
}

const LDR_DLL_NOTIFICATION_REASON_LOADED: u32 = 1;

type Notification = unsafe extern "system" fn(u32, *const LdrDllNotificationData, *mut c_void);
type Register =
    unsafe extern "system" fn(u32, Option<Notification>, *mut c_void, *mut *mut c_void) -> i32;

const fn wide<const N: usize>(text: &str) -> [u16; N] {
    let bytes = text.as_bytes();
    let mut units = [0u16; N];
    let mut i = 0;
    while i < bytes.len() {
        units[i] = bytes[i] as u16;
        i += 1;
    }
    units
}

const NTDLL: [u16; 10] = wide("ntdll.dll");
const REGISTER_NAME: &[u8] = b"LdrRegisterDllNotification\0";
const SWITCH: [u16; 26] = wide("LARP_SKIP_PLAYER_ACCOUNT");

/// Once the title is found, the mod starts once.
static STARTED: AtomicBool = AtomicBool::new(false);
/// `LARP_SKIP_PLAYER_ACCOUNT=pop`: install the pop-only skip (it leaves the
/// screen's state but not the screen: research).
static POP: AtomicBool = AtomicBool::new(false);
/// `LARP_SKIP_PLAYER_ACCOUNT=watch`: the step 1 diagnostic, nothing changed.
static WATCH: AtomicBool = AtomicBool::new(false);
/// `LARP_SKIP_PLAYER_ACCOUNT=jmp`: the branch patch of 0.3.1 (it did not skip the screen).
static JMP: AtomicBool = AtomicBool::new(false);
/// `LARP_SKIP_PLAYER_ACCOUNT=diff`: the .data comparison.
static DIFF: AtomicBool = AtomicBool::new(false);

fn value_is(name: &str) -> bool {
    match name {
        "diff" => DIFF.load(Ordering::Acquire),
        _ => false,
    }
}

/// `LdrRegisterDllNotification` is exported by ntdll but absent from the SDK's
/// import library, so it is resolved by name.
fn register_function() -> Option<Register> {
    // SAFETY: ntdll is always loaded and the name is NUL-terminated.
    unsafe {
        let module = GetModuleHandleW(NTDLL.as_ptr());
        if module.is_null() {
            return None;
        }
        let address = GetProcAddress(module, REGISTER_NAME.as_ptr());
        (!address.is_null()).then(|| core::mem::transmute::<*mut c_void, Register>(address))
    }
}

/// On unless `LARP_SKIP_PLAYER_ACCOUNT=0` (spaces around it ignored).
pub fn wanted(value: Option<&str>) -> bool {
    value.map(str::trim) != Some("0")
}

/// `LARP_SKIP_PLAYER_ACCOUNT=pop` (any case): the pop-only skip.
pub fn pop_mode(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("pop"))
}

fn switch_value() -> Option<String> {
    let mut buffer = [0u16; 64];
    // SAFETY: a NUL-terminated name and a local buffer of its length.
    let len = unsafe {
        GetEnvironmentVariableW(SWITCH.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32)
    } as usize;
    (len > 0 && len < buffer.len()).then(|| String::from_utf16_lossy(&buffer[..len]))
}

/// CRT constructor: runs when the runner loads this DLL from `mods`.
///
/// # Safety
/// Called by the C runtime during DLL initialization, under the loader lock.
pub unsafe extern "C" fn init() {
    let value = switch_value();
    if !wanted(value.as_deref()) {
        log::say("Skip Player Account: off (LARP_SKIP_PLAYER_ACCOUNT=0).");
        return;
    }
    POP.store(pop_mode(value.as_deref()), Ordering::Release);
    WATCH.store(value.as_deref().is_some_and(|v| v.trim().eq_ignore_ascii_case("watch")), Ordering::Release);
    JMP.store(value.as_deref().is_some_and(|v| v.trim().eq_ignore_ascii_case("jmp")), Ordering::Release);
    DIFF.store(value.as_deref().is_some_and(|v| v.trim().eq_ignore_ascii_case("diff")), Ordering::Release);
    let Some(register) = register_function() else {
        log::say("Skip Player Account: loader notifications unavailable; nothing watched.");
        return;
    };
    let mut cookie = ptr::null_mut();
    // SAFETY: registration is process-wide and the callback is 'static.
    if unsafe { register(0, Some(notification), ptr::null_mut(), &mut cookie) } < 0 {
        log::say("Skip Player Account: loader notifications unavailable; nothing watched.");
        return;
    }
    // A host that loads mods after the title is already mapped: check now.
    if let Some(base) = image::matching_title_image() {
        start(base);
    }
}

unsafe extern "system" fn notification(
    reason: u32,
    data: *const LdrDllNotificationData,
    _context: *mut c_void,
) {
    if reason != LDR_DLL_NOTIFICATION_REASON_LOADED || data.is_null() {
        return;
    }
    // SAFETY: the loader passes a valid record for the duration of the call.
    let base = unsafe { (*data).dll_base } as usize;
    if image::matches_title(base) {
        start(base);
    }
}

fn start(base: usize) {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    // This test build compares the title's globals around the press; `jmp`
    // runs 0.4.2's close-branch jmp with the screen state's pop.
    // This test build watches the writers of the globals the diff found;
    // `LARP_SKIP_PLAYER_ACCOUNT=diff` runs the .data comparison again.
    if value_is("diff") {
        log::say("Skip Player Account: diagnostic run (which globals change at the press).");
        watch::start(base, watch::Mode::Diff);
        return;
    }
    if !WATCH.load(Ordering::Acquire) && !POP.load(Ordering::Acquire) && !JMP.load(Ordering::Acquire) {
        // The per-frame trampoline delivers the PLAYER event on the main thread.
        // SAFETY: the matched title, mapped and not yet running.
        match unsafe { skip::install(base) } {
            Ok(()) => log::say("Skip Player Account: the ACCOUNT PICKER / PLAYER screen will be skipped."),
            Err(_) => log::say("Skip Player Account: no frame hook; the screen will be skipped without its controller step."),
        }
        watch::start(base, watch::Mode::Transition);
        return;
    }
    if JMP.load(Ordering::Acquire) {
        skip::POP_ENABLED.store(true, Ordering::Release);
        // SAFETY: the matched title, mapped and not yet running.
        let _ = unsafe { skip::install(base) };
        watch::start(base, watch::Mode::Gate);
        return;
    }
    if WATCH.load(Ordering::Acquire) {
        log::say("Skip Player Account: title found; diagnostic run (nothing in the game is changed).");
        watch::start(base, watch::Mode::Watch);
        return;
    }
    if !POP.load(Ordering::Acquire) {
        log::say("Skip Player Account: title found; the ACCOUNT PICKER / PLAYER screen will be jumped past.");
        watch::start(base, watch::Mode::Gate);
        return;
    }
    skip::POP_ENABLED.store(true, Ordering::Release);
    // SAFETY: the matched title, mapped and not yet running.
    match unsafe { skip::install(base) } {
        Ok(()) => {
            log::say("Skip Player Account: the ACCOUNT PICKER / PLAYER screen will be left as PLAYER.");
            watch::start(base, watch::Mode::Skip);
        }
        Err(why) => {
            log::say("Skip Player Account: this title build is not the one supported; nothing changed.");
            watch::start(base, watch::Mode::Refused(why));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_on_unless_asked_off() {
        assert!(wanted(None));
        assert!(wanted(Some("1")));
        assert!(!wanted(Some("0")));
        assert!(!wanted(Some(" 0 ")));
    }

    #[test]
    fn the_pop_skip_is_asked_by_name() {
        assert!(pop_mode(Some("pop")));
        assert!(pop_mode(Some(" POP ")));
        assert!(!pop_mode(None));
        assert!(!pop_mode(Some("1")));
    }
}
