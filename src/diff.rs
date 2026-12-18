//! Step 1i: what in the title's globals changes when PLAYER is pressed.
//!
//! The screen takes any "accept" input (Shift, a click, A on a pad): it is the
//! console's engagement step, which records which device is used. That record
//! is expected to be a global. While the screen is up, `.data` is copied every
//! [`EVERY`]; every 8 bytes that change between copies are noise (timers,
//! counters). When the screen goes (the press), one more copy is taken, and
//! the 8-byte values that changed then and never before are logged.

use std::time::{Duration, Instant};

use crate::boot_flow;
use crate::log;

/// `.data` of retail 1.0.2.1.
const DATA: usize = 0x067e_2000;
const DATA_SIZE: usize = 0x043e_c398 & !7;
pub const EVERY: Duration = Duration::from_millis(100);
/// At most this many changes are logged (the first ones by address).
const MAX_LOGGED: usize = 600;

pub struct Diff {
    base: usize,
    last: Vec<u64>,
    noise: Vec<bool>,
    unreadable: Vec<bool>,
    taken: Instant,
    copies: u32,
}

impl Diff {
    /// The first copy, as the screen comes up.
    pub fn start(base: usize) -> Diff {
        let mut d = Diff {
            base,
            last: vec![0; DATA_SIZE / 8],
            noise: vec![false; DATA_SIZE / 8],
            unreadable: vec![false; DATA_SIZE / 8],
            taken: Instant::now(),
            copies: 0,
        };
        let first = d.copy();
        d.last = first;
        d
    }

    /// Copies `.data` page by page; pages that cannot be read are marked and stay 0.
    fn copy(&mut self) -> Vec<u64> {
        let mut out = vec![0u64; DATA_SIZE / 8];
        let start = self.base + DATA;
        for page in (0..DATA_SIZE).step_by(0x1000) {
            let len = 0x1000.min(DATA_SIZE - page);
            let words = len / 8;
            if boot_flow::readable(start + page, len) {
                // SAFETY: checked readable just before; plain reads of the title's globals.
                let src = unsafe { core::slice::from_raw_parts((start + page) as *const u64, words) };
                out[page / 8..page / 8 + words].copy_from_slice(src);
            } else {
                self.unreadable[page / 8..page / 8 + words].fill(true);
            }
        }
        self.copies += 1;
        self.taken = Instant::now();
        out
    }

    /// While the screen is up: another copy; what changed is noise.
    pub fn tick(&mut self) {
        if self.taken.elapsed() < EVERY {
            return;
        }
        let now = self.copy();
        for (i, (a, b)) in self.last.iter().zip(&now).enumerate() {
            if a != b {
                self.noise[i] = true;
            }
        }
        self.last = now;
    }

    /// The screen is gone: log what changed now and never while it was up.
    pub fn finish(self, when: f32) {
        self.finish_into(when, "larp-skip-player-account.diff");
    }

    /// As [`Diff::finish`], writing the full list to `file` beside the log.
    pub fn finish_into(mut self, when: f32, file: &str) {
        let since_last = self.taken.elapsed();
        let now = self.copy();
        let noisy = self.noise.iter().filter(|&&n| n).count();
        let changed: Vec<usize> = (0..now.len())
            .filter(|&i| !self.noise[i] && !self.unreadable[i] && now[i] != self.last[i])
            .collect();
        log::line(&format!(
            "[{when:8.2}s] .data diff: {} copies while the screen was up, {noisy} noisy values ignored; the last copy was {} ms before the press. {} value(s) changed at the press:",
            self.copies - 1,
            since_last.as_millis(),
            changed.len()
        ));
        // Every change goes to a file beside the log: (rva u64, before u64, after u64) each.
        let mut bytes = Vec::with_capacity(changed.len() * 24);
        for &i in &changed {
            bytes.extend_from_slice(&((DATA + i * 8) as u64).to_le_bytes());
            bytes.extend_from_slice(&self.last[i].to_le_bytes());
            bytes.extend_from_slice(&now[i].to_le_bytes());
        }
        match log::write_beside(file, &bytes) {
            Ok(path) => log::line(&format!("      all of them are in {path}")),
            Err(e) => log::line(&format!("      the full list could not be written: {e}")),
        }
        // In the log: only the small ones (flags, counts, states), the likeliest kind.
        let small: Vec<usize> = changed.iter().copied().filter(|&i| self.last[i] < 0x1_0000 && now[i] < 0x1_0000).collect();
        log::line(&format!("      {} of them are small values (both below 0x10000):", small.len()));
        for &i in small.iter().take(MAX_LOGGED) {
            let rva = DATA + i * 8;
            log::line(&format!("      +{rva:#x}: {:#x} -> {:#x}", self.last[i], now[i]));
        }
        if small.len() > MAX_LOGGED {
            log::line(&format!("      ... and {} more small ones (all in the file)", small.len() - MAX_LOGGED));
        }
    }
}
