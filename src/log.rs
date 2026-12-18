//! Messages: fixed ones to the debugger and stderr (safe under the loader
//! lock), and the skip's lines also to `larp-skip-player-account.log` next to
//! this DLL, made new for each run.

use core::ffi::c_void;
use core::ptr;
use std::io::Write;
use std::sync::Mutex;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OutputDebugStringA(text: *const u8);
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(handle: Handle, data: *const u8, len: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut Handle) -> i32;
    fn GetModuleFileNameW(module: Handle, buffer: *mut u16, size: u32) -> u32;
}

const STD_ERROR_HANDLE: u32 = -12i32 as u32;
const FROM_ADDRESS: u32 = 0x4;
const UNCHANGED_REFCOUNT: u32 = 0x2;

fn to_stderr(text: &[u8]) {
    // SAFETY: the handle is checked before use.
    unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        if !handle.is_null() && handle as isize != -1 {
            let mut written = 0u32;
            WriteFile(handle, text.as_ptr(), text.len() as u32, &mut written, ptr::null_mut());
        }
    }
}

/// One fixed message, without allocating (this can run under the loader lock).
pub fn say(message: &'static str) {
    let mut text = [0u8; 160];
    let len = message.len().min(text.len() - 1);
    text[..len].copy_from_slice(&message.as_bytes()[..len]);
    // SAFETY: `text` is NUL-terminated.
    unsafe { OutputDebugStringA(text.as_ptr()) };
    to_stderr(message.as_bytes());
    to_stderr(b"\n");
}

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// The log file beside this DLL (`mods\larp-skip-player-account.log`).
fn open() -> Option<std::fs::File> {
    let mut module: Handle = ptr::null_mut();
    let mut buffer = [0u16; 1024];
    // SAFETY: an address inside this DLL, and a local buffer of its length.
    let len = unsafe {
        if GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, open as *const u16, &mut module) == 0 {
            return None;
        }
        GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) as usize
    };
    let dll = std::path::PathBuf::from(String::from_utf16_lossy(&buffer[..len]));
    let mut file = std::fs::File::create(dll.with_file_name("larp-skip-player-account.log")).ok()?;
    let _ = writeln!(file, "larp-skip-player-account {}", env!("CARGO_PKG_VERSION"));
    Some(file)
}

/// A line to the log file, the debugger and stderr (not under the loader lock).
pub fn line(text: &str) {
    let full = format!("{text}\n");
    if let Ok(mut file) = FILE.lock() {
        if file.is_none() {
            *file = open();
        }
        if let Some(file) = file.as_mut() {
            let _ = file.write_all(full.as_bytes());
            let _ = file.flush();
        }
    }
    let mut z = full.clone().into_bytes();
    z.push(0);
    // SAFETY: NUL-terminated.
    unsafe { OutputDebugStringA(z.as_ptr()) };
    to_stderr(full.as_bytes());
}
