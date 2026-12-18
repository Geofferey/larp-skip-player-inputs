//! Diagnostics only: whether a button is being pressed right now, read the
//! same way the runner reads input (XInput pads, and the keyboard keys that
//! dismiss dialogs). Nothing is sent anywhere; this only looks.

use core::ffi::c_void;
use std::sync::OnceLock;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

type GetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

/// `XInputGetState` from xinput1_4.dll, looked up once (None without XInput).
fn get_state() -> Option<GetState> {
    static FOUND: OnceLock<usize> = OnceLock::new();
    let address = *FOUND.get_or_init(|| {
        let name: Vec<u16> = "xinput1_4.dll\0".encode_utf16().collect();
        // SAFETY: a NUL-terminated name and a NUL-terminated export name.
        unsafe {
            let module = LoadLibraryW(name.as_ptr());
            if module.is_null() { 0 } else { GetProcAddress(module, b"XInputGetState\0".as_ptr()) as usize }
        }
    });
    // SAFETY: XInputGetState's documented signature.
    (address != 0).then(|| unsafe { core::mem::transmute::<usize, GetState>(address) })
}

#[repr(C)]
#[derive(Default)]
struct XInputState {
    packet: u32,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumbs: [i16; 4],
}

/// Enter, Space, Left/Right Shift.
const KEYS: [i32; 4] = [0x0D, 0x20, 0xA0, 0xA1];

#[link(name = "user32")]
unsafe extern "system" {
    fn GetCursorPos(point: *mut [i32; 2]) -> i32;
}

/// The cursor position (read only), for logging mouse movement.
pub fn cursor() -> Option<(i32, i32)> {
    let mut p = [0i32; 2];
    // SAFETY: a plain query into a local.
    (unsafe { GetCursorPos(&mut p) } != 0).then_some((p[0], p[1]))
}

/// What is held right now, for the log: "key 0x41", "pad 0 buttons 0x1000",
/// "mouse", or None. Every key and mouse button, every pad, triggers included.
pub fn held() -> Option<String> {
    if let Some(get) = get_state() {
        for user in 0..4 {
            let mut state = XInputState::default();
            // SAFETY: a plain query into a local record; an empty slot just fails.
            if unsafe { get(user, &mut state) } == 0
                && (state.buttons != 0 || state.left_trigger > 30 || state.right_trigger > 30)
            {
                return Some(format!("pad {user} buttons {:#06x}", state.buttons));
            }
        }
    }
    // 0x01..0x06 mouse buttons, the rest keys (the generic Shift/Ctrl/Alt
    // codes duplicate the left/right ones, so skip them).
    (0x01..0xff)
        .filter(|k| !matches!(k, 0x10 | 0x11 | 0x12))
        // SAFETY: plain queries.
        .find(|&k| unsafe { GetAsyncKeyState(k) } < 0)
        .map(|k| if k <= 0x06 { format!("mouse button {k:#04x}") } else { format!("key {k:#04x}") })
}

/// Any XInput pad button held, or one of [`KEYS`].
pub fn any_button_down() -> bool {
    if let Some(get) = get_state() {
        for user in 0..4 {
            let mut state = XInputState::default();
            // SAFETY: a plain query into a local record; an empty slot just fails.
            if unsafe { get(user, &mut state) } == 0 && state.buttons != 0 {
                return true;
            }
        }
    }
    // SAFETY: plain queries.
    KEYS.iter().any(|&k| unsafe { GetAsyncKeyState(k) } < 0)
}
