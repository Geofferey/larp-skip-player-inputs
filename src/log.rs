//! Messages: fixed ones to the debugger and stderr (safe under the loader
//! lock), and the watcher's lines also to `larp-skip-player-account.log` next
//! to this DLL, so a run can be sent back as one file.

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

/// One fixed message, without allocating (this can run under the loader lock).
pub fn say(message: &'static str) {
    let mut text = [0u8; 160];
    let len = message.len().min(text.len() - 1);
    text[..len].copy_from_slice(&message.as_bytes()[..len]);
    // SAFETY: `text` is NUL-terminated; the handle is checked before use.
    unsafe {
        OutputDebugStringA(text.as_ptr());
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        if !handle.is_null() && handle as isize != -1 {
            let mut written = 0u32;
            WriteFile(handle, message.as_ptr(), message.len() as u32, &mut written, ptr::null_mut());
            WriteFile(handle, b"\n".as_ptr(), 1, &mut written, ptr::null_mut());
        }
    }
}

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// The log file beside this DLL (`mods\larp-skip-player-account.log`), made new for each run.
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
    std::fs::File::create(dll.with_file_name("larp-skip-player-account.log")).ok()
}

/// The folder this DLL is in.
fn own_folder() -> Option<std::path::PathBuf> {
    let mut module: Handle = ptr::null_mut();
    let mut buffer = [0u16; 1024];
    // SAFETY: an address inside this DLL, and a local buffer of its length.
    let len = unsafe {
        if GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, own_folder as *const u16, &mut module) == 0 {
            return None;
        }
        GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) as usize
    };
    std::path::PathBuf::from(String::from_utf16_lossy(&buffer[..len])).parent().map(|p| p.to_path_buf())
}

/// Writes `bytes` to the file `name` beside this DLL; returns its path.
pub fn write_beside(name: &str, bytes: &[u8]) -> Result<String, String> {
    let path = own_folder().ok_or("this DLL's folder is not known")?.join(name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

/// A line to the log file, the debugger and stderr. Only from the watcher thread.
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
    // SAFETY: NUL-terminated; the handle is checked before use.
    unsafe {
        OutputDebugStringA(z.as_ptr());
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        if !handle.is_null() && handle as isize != -1 {
            let mut written = 0u32;
            WriteFile(handle, full.as_ptr(), full.len() as u32, &mut written, ptr::null_mut());
        }
    }
}
