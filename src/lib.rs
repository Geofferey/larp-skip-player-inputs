//! Skip Player Account: a standalone native mod for LARP-based runners.
//!
//! The runner loads every `.dll` in `mods` before the title starts (the
//! convention shared by VODKA, LarpCity and other forks). This DLL registers
//! for loader notifications and finds the mapped title image by checking the
//! code it reads.
//!
//! Step 1 (this version) changes nothing: it watches the title's `boot_flow`
//! UI app and logs its state stack, so the ACCOUNT PICKER / PLAYER screen's
//! own code can be found. Step 2 will use that to continue past the screen as
//! PLAYER, without pressing anything.

#![cfg(windows)]
#![cfg_attr(test, allow(dead_code))]

mod assign;
mod boot_flow;
mod diff;
mod gate;
mod image;
mod input;
mod log;
mod notify;
mod player;
mod skip;
mod watch;
mod watchpoint;

/// Runs when the runner loads this DLL, before the title is mapped.
#[cfg(not(test))]
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static INIT: unsafe extern "C" fn() = notify::init;
