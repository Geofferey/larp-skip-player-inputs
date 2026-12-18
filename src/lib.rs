//! Skip Player Inputs: a standalone native mod for LARP-based runners.
//!
//! The runner loads every `.dll` in `mods` before the title starts (the
//! convention shared by Vodka, LarpCity and other forks). This DLL registers
//! for loader notifications, finds the mapped title image by checking the
//! code it uses, and hooks the main loop's per-frame call ([`skip`]). Once
//! the ACCOUNT PICKER / PLAYER screen is up, it hands the screen its own
//! PLAYER event ([`player`]) and gives player 1 the controller the game is
//! waiting on ([`assign`]), as a real press does, without sending any input.

#![cfg(windows)]

mod assign;
mod boot_flow;
mod image;
mod log;
mod notify;
mod skip;
mod transition;
mod ui;

/// Runs when the runner loads this DLL, before the title is mapped.
#[cfg(not(test))]
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static INIT: unsafe extern "C" fn() = notify::init;
