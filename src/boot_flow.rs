//! Reading the title's `boot_flow` UI app: its stack of states, top last.
//!
//! The UI app manager (`fwuiAppManager`, a pointer at [`APP_MANAGER`]) keeps a
//! sorted table of `{ u32 app_hash, _, *app }` entries at +0x20, their count at
//! +0x28 (found by ReVIctory, `boot_screen.rs`). An app's vtable slot 0x28
//! returns its state machine, whose +8 is a stack: `count` at +4, an array of
//! state objects at +8, the current one last. A state's hash is at +8; on the
//! ACCOUNT PICKER / PLAYER screen it is [`INITIAL_INTERACTION`].
//!
//! Everything here only reads, and checks each address before it does.

use core::ffi::c_void;

pub const APP_MANAGER: usize = 0x09e2_4e10;
/// `joaat("boot_flow")`.
pub const BOOT_FLOW: u32 = 0xbaab_6434;
/// The ACCOUNT PICKER / PLAYER screen's state.
pub const INITIAL_INTERACTION: u32 = 0x4511_6851;

/// One state on the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub object: usize,
    pub vtable: usize,
    pub hash: u32,
}

/// The stack as read, current state last.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Stack {
    /// What the app's getter returns: its +8 is the machine; the game's pop takes it.
    pub owner: usize,
    pub machine: usize,
    /// The array of state pointers (`machine + 8` holds it).
    pub array: usize,
    pub states: Vec<State>,
}

impl Stack {
    pub fn top(&self) -> Option<State> {
        self.states.last().copied()
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualQuery(address: *const c_void, info: *mut MemoryInfo, size: usize) -> usize;
}

#[repr(C)]
struct MemoryInfo {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

const MEM_COMMIT: u32 = 0x1000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;

/// Whether `len` bytes at `address` are committed and readable now.
pub fn readable(address: usize, len: usize) -> bool {
    if address < 0x1_0000 || len == 0 {
        return false;
    }
    let mut info: MemoryInfo = unsafe { core::mem::zeroed() };
    // SAFETY: a query of our own process with a local record.
    let got = unsafe { VirtualQuery(address as *const c_void, &mut info, size_of::<MemoryInfo>()) };
    got != 0
        && info.state == MEM_COMMIT
        && info.protect & (PAGE_NOACCESS | PAGE_GUARD) == 0
        && address.saturating_add(len) <= info.base.saturating_add(info.region_size)
}

fn read<T: Copy>(address: usize) -> Option<T> {
    // SAFETY: checked readable for the whole value just before.
    readable(address, size_of::<T>()).then(|| unsafe { (address as *const T).read_unaligned() })
}

/// The `boot_flow` stack, or None while the app does not exist (before boot, after it).
///
/// # Safety
/// `base` is the mapped title image ([`crate::image::matches_title`]).
pub unsafe fn sample(base: usize, image_size: usize) -> Option<Stack> {
    let in_image = |a: usize| a >= base && a < base + image_size;
    let manager: usize = read(base + APP_MANAGER)?;
    let entries: usize = read(manager + 0x20)?;
    let count: u16 = read(manager + 0x28)?;
    if count == 0 || count > 512 || !readable(entries, count as usize * 16) {
        return None;
    }
    let app = (0..count as usize).find_map(|i| {
        let entry = entries + i * 16;
        (read::<u32>(entry)? == BOOT_FLOW).then(|| read::<usize>(entry + 8)).flatten()
    })?;
    let vtable: usize = read(app)?;
    let getter: usize = read(vtable + 0x28)?;
    if !in_image(getter) {
        return None; // not the title's code: do not call it
    }
    // SAFETY: the title's own getter on its own app, as GetAppState calls it.
    let getter: unsafe extern "system" fn(usize) -> usize = unsafe { core::mem::transmute(getter) };
    let owner = unsafe { getter(app) };
    let machine: usize = read(owner + 8)?;
    let depth: u32 = read(machine + 4)?;
    let array: usize = read(machine + 8)?;
    if depth > 64 || (depth > 0 && !readable(array, depth as usize * 8)) {
        return None;
    }
    let states = (0..depth as usize)
        .filter_map(|i| {
            let object: usize = read(array + i * 8)?;
            Some(State { object, vtable: read(object)?, hash: read(object + 8)? })
        })
        .collect();
    Some(Stack { owner, machine, array, states })
}
