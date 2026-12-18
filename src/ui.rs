//! Finding a UI screen's object by the handler its class holds.
//!
//! The main loop passes a global (`lea rcx, [rip+...]` at +0x14eac70) to the
//! UI managers' update (+0x528cd20). Its managers: an array at +0x348, count
//! (i32) at +0x350; each array slot heads a chain of items linked at +0x10,
//! each item's +8 is a manager, and a manager's +0x30 is its main layer. A
//! layer's apps: array at +0xd8, u16 count at +0xe0; each app's screen
//! object is at +0x40.
//!
//! Everything here only reads, and checks each address before it does.

use crate::boot_flow::read;

const UI_MANAGERS: usize = 0x0745_7fa8;

/// Every UI manager's main layer.
fn layers(base: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let g = base + UI_MANAGERS;
    let count = read::<i32>(g + 0x350).unwrap_or(0).clamp(0, 32) as usize;
    let Some(array) = read::<usize>(g + 0x348) else { return out };
    for i in 0..count {
        let Some(mut node) = read::<usize>(array + i * 8).filter(|&p| p != 0) else { continue };
        for _ in 0..16 {
            if let Some(layer) = read::<usize>(node + 8).filter(|&m| m != 0).and_then(|m| read::<usize>(m + 0x30))
                && layer != 0
                && !out.contains(&layer)
            {
                out.push(layer);
            }
            match read::<usize>(node + 0x10).filter(|&n| n != 0) {
                Some(next) => node = next,
                None => break,
            }
        }
    }
    out
}

/// An app's lifecycle state (+0x58): the layer acts on a screen's transition
/// only while its app is running.
pub const RUNNING: u32 = 2;

/// A screen: its layer, its app, the app's screen object (+0x40) and lifecycle state (+0x58).
#[derive(Clone, Copy)]
pub struct Screen {
    pub layer: usize,
    pub app: usize,
    pub object: usize,
    pub state: u32,
}

/// A layer's apps.
fn apps(layer: usize) -> impl Iterator<Item = Screen> {
    let count = read::<u16>(layer + 0xe0).unwrap_or(0).min(32) as usize;
    let array = read::<usize>(layer + 0xd8).unwrap_or(0);
    (0..count).filter_map(move |i| {
        let app = read::<usize>(array + i * 8).filter(|&a| a != 0)?;
        let object = read::<usize>(app + 0x40).filter(|&o| o != 0)?;
        Some(Screen { layer, app, object, state: read::<u32>(app + 0x58)? })
    })
}

/// The first screen whose class's vtable (its first 0x80 slots) holds `handler`.
pub fn screen_with(base: usize, handler: usize) -> Option<Screen> {
    layers(base).into_iter().flat_map(apps).find(|s| {
        read::<usize>(s.object).is_some_and(|vtable| (0..0x80).any(|i| read::<usize>(vtable + i * 8) == Some(handler)))
    })
}
