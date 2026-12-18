//! Finding the title image among the process's loaded modules: retail build
//! 1.0.2.1 (BLAKE3 `b99f876b74d4a77f...`), told by the code this mod reads.

use core::ffi::c_void;
use core::mem;
use core::ptr;
use core::slice;

type Handle = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn K32EnumProcessModules(process: Handle, modules: *mut Handle, size: u32, needed: *mut u32) -> i32;
}

/// `fwuiAppManager::GetAppState(entries, count, out, app_hash)` (found by ReVIctory).
pub const APP_STATE: usize = 0x006a_ffb0;
pub const APP_STATE_CODE: [u8; 16] =
    [0x56, 0x57, 0x66, 0x85, 0xD2, 0x74, 0x5B, 0x0F, 0xB7, 0xD2, 0x48, 0x89, 0xC8, 0x49, 0x89, 0xD2];
/// The app's state, through its state-machine getter (vtable slot 0x28).
pub const APP_STATE_OF: usize = 0x0230_7af0;
pub const APP_STATE_OF_CODE: [u8; 16] =
    [0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x01, 0x48, 0x89, 0xD6, 0xFF, 0x50, 0x28, 0x48, 0x8B];
/// The top of a state stack: `count` at +4, the entries at +8.
pub const TOP_STATE: usize = 0x0131_c350;
pub const TOP_STATE_CODE: [u8; 16] =
    [0x8B, 0x41, 0x04, 0x85, 0xC0, 0x75, 0x03, 0x31, 0xC0, 0xC3, 0x48, 0x8B, 0x49, 0x08, 0xFF, 0xC8];

/// The base of the first loaded module that is the supported title build.
pub fn matching_title_image() -> Option<usize> {
    let mut modules = [ptr::null_mut(); 1024];
    let mut needed = 0u32;
    // SAFETY: the current process's pseudo handle and a local array.
    let listed = unsafe {
        K32EnumProcessModules(
            GetCurrentProcess(),
            modules.as_mut_ptr(),
            mem::size_of_val(&modules) as u32,
            &mut needed,
        )
    };
    if listed == 0 {
        return None;
    }
    let count = (needed as usize / mem::size_of::<Handle>()).min(modules.len());
    modules[..count].iter().map(|&m| m as usize).find(|&base| matches_title(base))
}

/// True when `base` is a PE image holding the expected code at the three sites.
pub fn matches_title(base: usize) -> bool {
    // SAFETY: base is a module handle from the loader; the header is checked first.
    unsafe {
        let Some(size) = size_of_image(base) else { return false };
        if size < 0x0a00_0000 {
            return false; // far smaller than the title: not worth reading
        }
        let at = |rva: usize, len: usize| slice::from_raw_parts((base + rva) as *const u8, len);
        at(APP_STATE, 16) == APP_STATE_CODE
            && at(APP_STATE_OF, 16) == APP_STATE_OF_CODE
            && at(TOP_STATE, 16) == TOP_STATE_CODE
    }
}

/// `SizeOfImage` of the PE at `base`, if it is one.
///
/// # Safety
/// `base` is a mapped image or 0.
pub unsafe fn size_of_image(base: usize) -> Option<usize> {
    // SAFETY: the caller's mapped image; each header field is checked before the next.
    unsafe {
        if base == 0 || ptr::read_unaligned(base as *const u16) != 0x5a4d {
            return None;
        }
        let nt = base + ptr::read_unaligned((base + 0x3c) as *const u32) as usize;
        if ptr::read_unaligned(nt as *const u32) != u32::from_le_bytes(*b"PE\0\0") {
            return None;
        }
        Some(ptr::read_unaligned((nt + 0x50) as *const u32) as usize)
    }
}
