//! Step 1: watch the `boot_flow` state stack and log every change, with each
//! state's vtable and the first functions in it (as image offsets), so the
//! ACCOUNT PICKER / PLAYER screen's own code can be read in the exe.
//! Nothing in the title is written.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::boot_flow::{self, INITIAL_INTERACTION, Stack};
use crate::{image, log};

/// How many vtable slots to list for each new state class.
const SLOTS: usize = 16;
/// How many bytes of the screen's state object to dump.
const OBJECT_BYTES: usize = 0x80;
/// After boot_flow has gone for this long, the watcher stops.
const DONE_AFTER: Duration = Duration::from_secs(120);

pub fn start(base: usize) {
    let _ = std::thread::Builder::new()
        .name("skip-player-account".into())
        .spawn(move || run(base));
}

fn rva(base: usize, size: usize, address: usize) -> String {
    if address >= base && address < base + size {
        format!("+{:#x}", address - base)
    } else {
        format!("{address:#x}")
    }
}

fn run(base: usize) {
    // SAFETY: the matched title image.
    let size = unsafe { image::size_of_image(base) }.unwrap_or(0);
    log::line(&format!(
        "larp-skip-player-account {} (step 1: watch only). Title at {base:#x}, size {size:#x}.",
        env!("CARGO_PKG_VERSION")
    ));
    let started = Instant::now();
    let mut last: Option<Stack> = None;
    let mut seen_vtables = HashSet::new();
    let mut gone_since: Option<Instant> = None;
    let mut seen_boot = false;
    loop {
        // SAFETY: the title stays mapped for the life of the process.
        let now = unsafe { boot_flow::sample(base, size) };
        if now != last {
            let t = started.elapsed().as_secs_f32();
            match &now {
                None => log::line(&format!("[{t:8.2}s] boot_flow: not present")),
                Some(stack) => {
                    seen_boot = true;
                    log::line(&format!(
                        "[{t:8.2}s] boot_flow: machine {:#x}, {} state(s), current {}",
                        stack.machine,
                        stack.states.len(),
                        stack.top().map_or("none".into(), |s| format!("{:#010x}", s.hash))
                    ));
                    for (i, s) in stack.states.iter().enumerate() {
                        let mark = if s.hash == INITIAL_INTERACTION { "  <= ACCOUNT PICKER / PLAYER" } else { "" };
                        log::line(&format!(
                            "    [{i}] hash {:#010x} object {:#x} vtable {}{mark}",
                            s.hash, s.object, rva(base, size, s.vtable)
                        ));
                        if seen_vtables.insert(s.vtable) {
                            log_vtable(base, size, s.vtable);
                        }
                        if s.hash == INITIAL_INTERACTION {
                            log_object(s.object);
                        }
                    }
                }
            }
            last = now.clone();
        }
        // Stop once boot_flow has been seen and then gone for a while.
        if now.is_none() && seen_boot {
            let since = *gone_since.get_or_insert_with(Instant::now);
            if since.elapsed() > DONE_AFTER {
                log::line("boot_flow has ended; the watcher stops. Send this log file.");
                return;
            }
        } else {
            gone_since = None;
        }
        std::thread::sleep(Duration::from_millis(if seen_boot { 5 } else { 50 }));
    }
}

fn log_vtable(base: usize, size: usize, vtable: usize) {
    let mut slots = Vec::new();
    for i in 0..SLOTS {
        let at = vtable + i * 8;
        if !boot_flow::readable(at, 8) {
            break;
        }
        // SAFETY: checked readable just before.
        let f = unsafe { (at as *const usize).read_unaligned() };
        if f < base || f >= base + size {
            break; // past the end of the vtable
        }
        slots.push(format!("{:#04x}:{}", i * 8, rva(base, size, f)));
    }
    log::line(&format!("      vtable {}: {}", rva(base, size, vtable), slots.join(" ")));
}

fn log_object(object: usize) {
    if !boot_flow::readable(object, OBJECT_BYTES) {
        return;
    }
    // SAFETY: checked readable just before.
    let bytes = unsafe { core::slice::from_raw_parts(object as *const u8, OBJECT_BYTES) };
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        log::line(&format!("      +{:#04x}: {}", row * 16, hex.join(" ")));
    }
}
