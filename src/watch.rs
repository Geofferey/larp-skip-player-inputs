//! The log: watch the `boot_flow` state stack and log every change, with each
//! state's vtable and the first functions in it (as image offsets), and what
//! the skip did. With `LARP_SKIP_PLAYER_ACCOUNT=watch` it also sets the write
//! watches of step 1 ([`crate::watchpoint`]) and the skip is not installed.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::boot_flow::{self, INITIAL_INTERACTION, Stack};
use crate::{gate, image, log, skip, watchpoint};

/// The UI app manager's layers (its update, +0x45e430): the main layer at
/// `manager + 0x30`, more in a list at `manager + 0x10` (count, u16, at
/// +0x18). Each layer (+0x45e6e0) has a transition queue (count +0xfc,
/// entries +0x100, 0xc0 bytes each) and a pending request: the app at +0x110
/// and its kind at +0x114 (1: +0x4042cd0, 2: +0x402ded0), carried out by the
/// update and then cleared.
/// The UI manager's transition update `(queue, dt, ...)`: on PLAYER it closes the current app.
const TRANSITION_UPDATE: usize = 0x0402_e340;

/// The global the main loop passes to the UI managers' update (+0x528cd20):
/// `lea rcx, [rip + ...]` at +0x14eac70. Its managers: an array at +0x348,
/// count (i32) at +0x350; each item's +8 is a manager, whose +0x30 is its main
/// layer; a layer's transition queue is at +0xe8 (count +0xfc, entries +0x100).
const UI_MANAGERS: usize = 0x0745_7fa8;

/// The start screen's UI event handler (+0x27ed5f0, in its class's vtable). On
/// PLAYER (action 0xbba288ab) with a signed-in user it calls +0x864100
/// (`mov [rcx+0x18], edx`) with the screen's object and TRANSITION_TO_GAME;
/// the layer then transitions on the next frame.
pub const PLAYER_HANDLER: usize = 0x027e_d5f0;
pub const TRANSITION_TO_GAME: u32 = 0x3cca_f19b;
/// `mov rcx, rsi ; mov edx, 0x3ccaf19b ; call +0x864100` in the handler, checked before use.
const PLAYER_CALL_AT: usize = 0x027e_d6e2;
const PLAYER_CALL: [u8; 8] = [0x48, 0x89, 0xF1, 0xBA, 0x9B, 0xF1, 0xCA, 0x3C];
const SET_TRANSITION_AT: usize = 0x0086_4100;
const SET_TRANSITION: [u8; 4] = [0x89, 0x51, 0x18, 0xC3];

/// Whether this title holds the PLAYER handler and the setter as expected.
fn player_code_matches(base: usize) -> bool {
    let at = |rva: usize, len: usize| boot_flow::readable(base + rva, len).then(|| unsafe { core::slice::from_raw_parts((base + rva) as *const u8, len) });
    at(PLAYER_CALL_AT, 8) == Some(&PLAYER_CALL[..]) && at(SET_TRANSITION_AT, 4) == Some(&SET_TRANSITION[..])
}

/// The user service (+0x9ab3020) field +0x564: 1 while the controller dialog
/// was up, 0 after it was dismissed (0.7.2's comparison).
const CONTROLLER_FLAG: usize = 0x09ab_3584;

/// The "connect a controller" popup's inner class (opened by the hub's
/// transition 0x6ab4c06d).
const POPUP_CLASS: usize = 0x062f_2540;
/// The engaged pad index (u32; +0x5268610 returns it, 0..3 valid).
const ENGAGED_PAD: usize = 0x06c3_1b50;
/// The pads table: 4 entries of 0x150 bytes; flags byte at +0x144, bit 1 connected (+0x5229610).
const PADS: usize = 0x0984_82b8;
const PAD_SIZE: usize = 0x150;
const PAD_FLAGS: usize = 0x144;

/// Sets the screen's transition id to what PLAYER sets, if it is still 0 (0.6.0's skip; no controller step).
fn set_transition(object: usize, t: f32) {
    let id_at = object + 0x18;
    match read_usize(id_at).map(|v| v as u32) {
        Some(0) => {
            // SAFETY: the screen object's 4-byte transition id, found by its class's PLAYER
            // handler; the store is the one the handler itself makes.
            unsafe { (id_at as *mut u32).write_volatile(TRANSITION_TO_GAME) };
            log::line(&format!("[{t:8.2}s] start screen object {object:#x}: transition id set to {TRANSITION_TO_GAME:#010x}."));
        }
        other => log::line(&format!("[{t:8.2}s] the start screen's transition id is {other:?}, not 0; left alone.")),
    }
}

/// The start screen's object: the app object whose vtable holds the PLAYER handler.
fn start_screen_object(base: usize) -> Option<usize> {
    for (_, layer) in manager_queues(base) {
        for (_, _, inner, _) in layer_apps(layer) {
            let Some(vtable) = read_usize(inner) else { continue };
            if (0..0x80).any(|i| read_usize(vtable + i * 8) == Some(base + PLAYER_HANDLER)) {
                return Some(inner);
            }
        }
    }
    None
}

/// A layer's apps (array at +0xd8, u16 count at +0xe0): (app, lifecycle state
/// at +0x58, inner object at +0x40, the inner's transition id at +0x18).
fn layer_apps(layer: usize) -> Vec<(usize, u32, usize, u32)> {
    let count = read_usize(layer + 0xe0).map_or(0, |c| c & 0xffff).min(32);
    let Some(array) = read_usize(layer + 0xd8) else { return Vec::new() };
    (0..count)
        .filter_map(|i| {
            let app = read_usize(array + i * 8).filter(|&a| a != 0)?;
            let state = read_usize(app + 0x58)? as u32;
            let inner = read_usize(app + 0x40).filter(|&o| o != 0)?;
            let id = read_usize(inner + 0x18)? as u32;
            Some((app, state, inner, id))
        })
        .collect()
}

/// Every UI manager in that list, with its main layer.
fn manager_queues(base: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let g = base + UI_MANAGERS;
    let count = read_usize(g + 0x350).map_or(0, |c| (c & 0xffff_ffff) as u32 as i32).clamp(0, 32) as usize;
    let Some(array) = read_usize(g + 0x348) else { return out };
    for i in 0..count {
        let Some(item) = read_usize(array + i * 8).filter(|&p| p != 0) else { continue };
        // Each array slot heads a chain of items linked at +0x10.
        let mut node = item;
        for _ in 0..16 {
            if let Some(manager) = read_usize(node + 8).filter(|&m| m != 0) {
                if let Some(layer) = read_usize(manager + 0x30).filter(|&l| l != 0) {
                    if !out.iter().any(|&(_, l)| l == layer) {
                        out.push((manager, layer));
                    }
                }
            }
            match read_usize(node + 0x10).filter(|&n| n != 0) {
                Some(next) => node = next,
                None => break,
            }
        }
    }
    out
}

/// The transition update's paths each frame (+0x402e340).
const TRANSITION_PATHS: [(usize, &str); 4] = [
    (0x0402_e440, "not ready yet"),
    (0x0402_e5e6, "ready: close the current app"),
    (0x0402_e61c, "tick the closing app"),
    (0x0402_e7c9, "transition done"),
];

/// Points along the transition update's way to "close the current app now"
/// (+0x402e743, the press frame's first step in 0.5.2).
const DECISION_POINTS: [(usize, &str); 4] = [
    (0x0402_e6b3, "A passed: +0x88b5a0 said no"),
    (0x0402_e6c6, "B passed: +0x5861d20 said no"),
    (0x0402_e6d1, "C passed: byte [rsp+0x2f] is 0"),
    (0x0402_e708, "D passed: close now"),
];

/// Globals the 0.5.1 diff saw change at the press, near the boot and sign-in code.
const PRESS_GLOBALS: [(usize, &str); 4] = [
    (0x078a_ce50, "async job (1->0; +0x27edef0 waits on it)"),
    (0x078a_eed8, "nesting counter (1->0; +0x2258e10/+0x2258e50)"),
    (0x0712_75e8, "sign-in area (0->1; +0x21b7200)"),
    (0x06f1_1530, "flag (0->1; +0x5601240)"),
];
/// A transition queue entry's size; its current app is at +8, the next app at +0x10.
const QUEUE_ENTRY: usize = 0xc0;

/// A transition queue: its count (+0x14), entries (+0x18) and each entry's current and next app.
fn describe_queue(q: usize) -> String {
    let count = read_usize(q + 0x14).map_or(-1, |v| (v & 0xffff_ffff) as i64);
    let entries = read_usize(q + 0x18).unwrap_or(0);
    let mut text = format!("queue {q:#x}: count {count}, entries {entries:#x}; bytes +0x00..+0x40 {}", bytes_at(q, 0x40));
    for i in 0..count.clamp(0, 4) as usize {
        let e = entries + i * QUEUE_ENTRY;
        text.push_str(&format!(
            "; [{i}] current {:#x} next {:#x} +0x00..+0x30 {}",
            read_usize(e + 8).unwrap_or(0),
            read_usize(e + 0x10).unwrap_or(0),
            bytes_at(e, 0x30)
        ));
    }
    text
}

/// `len` bytes at `at` as hex, or "unreadable".
fn bytes_at(at: usize, len: usize) -> String {
    if !boot_flow::readable(at, len) {
        return "unreadable".into();
    }
    // SAFETY: checked readable just before.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, len) };
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn read_usize(a: usize) -> Option<usize> {
    // SAFETY: checked readable just before.
    boot_flow::readable(a, 8).then(|| unsafe { (a as *const usize).read_unaligned() })
}

/// What the mod does in this run.
pub enum Mode {
    /// The skip: set the start screen's transition id as PLAYER does.
    Transition,
    /// Diagnostic: the title's globals that change at the press ([`crate::diff`]).
    Diff,
    /// Jump past the screen: the closing app may finish ([`crate::gate`]).
    Gate,
    /// The skip is installed.
    Skip,
    /// Watch only, with the write watches.
    Watch,
    /// The skip refused this build (why); watch only, without write watches.
    Refused(&'static str),
}

/// How many vtable slots to list for each new state class.
const SLOTS: usize = 16;
/// How many bytes of the screen's state object to dump.
const OBJECT_BYTES: usize = 0x80;
/// After boot_flow has gone for this long, the watcher stops.
const DONE_AFTER: Duration = Duration::from_secs(120);

pub fn start(base: usize, mode: Mode) {
    let _ = std::thread::Builder::new()
        .name("skip-player-account".into())
        .spawn(move || run(base, mode));
}

fn rva(base: usize, size: usize, address: usize) -> String {
    if address >= base && address < base + size {
        format!("+{:#x}", address - base)
    } else {
        format!("{address:#x}")
    }
}

fn run(base: usize, mode: Mode) {
    // SAFETY: the matched title image.
    let size = unsafe { image::size_of_image(base) }.unwrap_or(0);
    let what = match mode {
        Mode::Transition => "skips the ACCOUNT PICKER / PLAYER screen (sets the transition PLAYER sets)".to_string(),
        Mode::Diff => "diagnostic: which globals change at the press; changes nothing".to_string(),
        Mode::Gate => "jumps past the ACCOUNT PICKER / PLAYER screen".to_string(),
        Mode::Skip => "pops the ACCOUNT PICKER / PLAYER state (LARP_SKIP_PLAYER_ACCOUNT=pop)".to_string(),
        Mode::Watch => "diagnostic: watches what PLAYER sets off; changes nothing".to_string(),
        Mode::Refused(why) => format!("skip NOT installed: {why}; watch only"),
    };
    log::line(&format!(
        "larp-skip-player-account {}: {what}. Title at {base:#x}, size {size:#x}.",
        env!("CARGO_PKG_VERSION")
    ));
    let started = Instant::now();
    let mut last: Option<Stack> = None;
    let mut seen_vtables = HashSet::new();
    let mut gone_since: Option<Instant> = None;
    let mut seen_boot = false;
    // Only the watch run sets breakpoints.
    let mut armed = !matches!(mode, Mode::Watch);
    let mut taken = 0u32;
    let mut chains: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut activity = 0usize;
    let mut queues: Vec<usize> = Vec::new();
    let mut queues_armed = false;
    let mut collect_since: Option<Instant> = None;
    let mut watched_apps = [0usize; 2];
    let mut watched_inners: Vec<usize> = Vec::new();
    let mut seen_ids: HashSet<(usize, u32)> = HashSet::new();
    let mut skip_done = false;
    let mut skip_seen: Option<Instant> = None;
    let mut skip_written: Option<Instant> = None;
    let mut skip_missing_logged = false;
    let mut skip_object = 0usize;
    let mut last_pads: Option<(u32, Vec<u8>)> = None;
    let mut dialog_diff: Option<crate::diff::Diff> = None;
    let mut dialog_since: Option<Instant> = None;
    let mut dialog_done = false;
    let mut controller_watch_armed: Option<Instant> = None;
    let mut watched_slots: Vec<usize> = Vec::new();
    let mut dialog_object = 0usize;
    let mut popup_watch = 0u8;
    let mut popup_reported = false;
    let mut last_flag: Option<u32> = None;
    let mut flag_armed: Option<Instant> = None;
    let mut last_held: Option<String> = None;
    let mut presses_logged = 0u32;
    let mut assign_logged = false;
    let mut pending_checked = Instant::now();
    let mut last_pending: Option<String> = None;
    let mut pending_logs = 0u32;
    let mut last_cursor: Option<(i32, i32)> = None;
    let mut mouse_logged: Option<Instant> = None;
    let mut input_checked = Instant::now();
    let mut dialog_seen: Option<Instant> = None;
    let mut dialog_reported = false;
    let mut heartbeat = Instant::now();
    let mut last_apps: Option<Vec<(usize, usize, u32, usize)>> = None;
    let mut known_layers: Vec<usize> = Vec::new();
    let mut dialog_inners: Vec<usize> = Vec::new();
    let mut event_logged = false;
    let mut fallback_used = false;
    let mut diff: Option<crate::diff::Diff> = None;
    let mut diff_done = false;
    let mut gate_on = false;
    let mut gate_done = false;
    let mut gate_since: Option<Instant> = None;
    let mut outcome_logged = false;
    let mut screen_since: Option<Instant> = None;
    let mut stalled_logged = false;
    loop {
        // 0.9.1: the user service's pending list from start-up: count, each
        // entry's bytes, and the class of objects the entries point to (the
        // build step asks each one's vt+0xb0 for a state; nonzero = valid).
        if pending_checked.elapsed() >= Duration::from_millis(5) {
            pending_checked = Instant::now();
            let svc = base + crate::assign::SERVICE;
            let count = read_usize(svc + crate::assign::PENDING_COUNT).map_or(0, |v| v as u32 as usize).min(8);
            let entries = read_usize(svc + crate::assign::PENDING_COUNT + 4).unwrap_or(0);
            let mut text = format!("count {count}");
            for i in 0..count {
                let e = entries + i * 0x48;
                text.push_str(&format!("\n      entry {i} at {e:#x}: {}", bytes_at(e, 0x48)));
                for q in 0..9 {
                    let Some(p) = read_usize(e + q * 8) else { continue };
                    let Some(vt) = read_usize(p).filter(|&v| v >= base && v < base + size) else { continue };
                    text.push_str(&format!(
                        "\n        +{:#04x} -> object {p:#x} class {} (vt+0xb0 {}, vt+0x18 {})",
                        q * 8,
                        rva(base, size, vt),
                        rva(base, size, read_usize(vt + 0xb0).unwrap_or(0)),
                        rva(base, size, read_usize(vt + 0x18).unwrap_or(0))
                    ));
                }
            }
            if last_pending.as_deref() != Some(text.as_str()) && pending_logs < 40 {
                pending_logs += 1;
                log::line(&format!("[{:8.2}s] pending list: {text}", started.elapsed().as_secs_f32()));
                last_pending = Some(text);
            }
            let c = crate::input::cursor();
            if c != last_cursor && last_cursor.is_some() && mouse_logged.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                mouse_logged = Some(Instant::now());
                log::line(&format!("[{:8.2}s] MOUSE MOVE to {c:?}", started.elapsed().as_secs_f32()));
            }
            last_cursor = c;
        }
        // SAFETY: the title stays mapped for the life of the process.
        let now = unsafe { boot_flow::sample(base, size) };

        // The screen has been up a while and nothing happened: say how often the hook ran.
        let on_screen = now.as_ref().and_then(Stack::top).is_some_and(|t| t.hash == INITIAL_INTERACTION);
        if on_screen {
            let since = *screen_since.get_or_insert_with(Instant::now);
            if matches!(mode, Mode::Skip) && !stalled_logged && since.elapsed() > Duration::from_secs(3) {
                log::line(&format!(
                    "the screen has been up 3 s and was not left; the per-frame hook ran {} time(s) so far.",
                    skip::CALLS.load(Ordering::Relaxed)
                ));
                stalled_logged = true;
            }
        } else {
            screen_since = None;
        }

        // Controller state (step 2b): the engaged pad index (+0x6c31b50, read by
        // +0x5268610) and each pad's flags byte (+0x144 of 0x150-byte entries at
        // +0x98482b8; bit 1 = connected, per +0x5229610). Logged on change.
        if matches!(mode, Mode::Transition) {
            let pad_index = read_usize(base + ENGAGED_PAD).map_or(u32::MAX, |v| v as u32);
            let flags: Vec<u8> = (0..4)
                .map(|i| read_usize(base + PADS + i * PAD_SIZE + PAD_FLAGS).map_or(0xee, |v| v as u8))
                .collect();
            let now_pads = (pad_index, flags);
            if last_pads.as_ref() != Some(&now_pads) {
                log::line(&format!(
                    "[{:8.2}s] controller: engaged pad {:#x}; pad flags {} (bit 1 = connected){}",
                    started.elapsed().as_secs_f32(),
                    now_pads.0,
                    now_pads.1.iter().map(|f| format!("{f:#04x}")).collect::<Vec<_>>().join(" "),
                    if on_screen { "; start screen up" } else { "" }
                ));
                last_pads = Some(now_pads);
            }
        }

        // Step 2d: the user service's field +0x564 (+0x9ab3584) went 1 -> 0 when
        // the controller dialog was dismissed. Watch every write to it from the
        // start, re-arming each second so threads created later are covered.
        // Step 2e: after the skip, log every UI app (layer, app, state, object
        // class) whenever the list changes, and watch the main layer's app list
        // (count +0xe0, array +0xd8) for the code that adds the dialog.
        if matches!(mode, Mode::Transition) && skip_done && skip_written.is_none() {
            let apps: Vec<(usize, usize, u32, usize)> = manager_queues(base)
                .into_iter()
                .flat_map(|(_, layer)| layer_apps(layer).into_iter().map(move |(app, state, inner, _)| (layer, app, state, inner)))
                .map(|(layer, app, state, inner)| (layer, app, state, read_usize(inner).unwrap_or(0)))
                .collect();
            if last_apps.as_ref() != Some(&apps) {
                log::line(&format!("[{:8.2}s] UI apps: {}", started.elapsed().as_secs_f32(), apps.len()));
                for &(layer, app, state, vtable) in &apps {
                    let known = last_apps.as_ref().is_some_and(|l| l.iter().any(|a| a.1 == app));
                    log::line(&format!(
                        "      {} layer {layer:#x} app {app:#x} state {state} class {}",
                        if known { " " } else { "+" },
                        rva(base, size, vtable)
                    ));
                }
                last_apps = Some(apps);
            }
            // Step 2f: the dialog is its own UI manager. Watch the managers'
            // count (who opens it), and once a new manager appears, its apps'
            // transition ids (what the dismissing press sets).
            let layers: Vec<usize> = manager_queues(base).into_iter().map(|(_, l)| l).collect();
            for &l in &layers {
                if !known_layers.contains(&l) {
                    known_layers.push(l);
                    if known_layers.len() > 1 {
                        dialog_inners = layer_apps(l).into_iter().map(|a| a.2).collect();
                        log::line(&format!(
                            "[{:8.2}s] new UI manager layer {l:#x}: watching its {} app(s)' transition ids.",
                            started.elapsed().as_secs_f32(),
                            dialog_inners.len()
                        ));
                        controller_watch_armed = None; // re-arm with the new apps
                    }
                }
            }
            for &(_, l) in manager_queues(base).iter() {
                for (app, _, inner, id) in layer_apps(l) {
                    if id != 0 && seen_ids.insert((inner, id)) {
                        log::line(&format!(
                            "[{:8.2}s] TRANSITION ID: layer {l:#x} app {app:#x} (class {}) +0x18 = {id:#010x}",
                            started.elapsed().as_secs_f32(),
                            rva(base, size, read_usize(inner).unwrap_or(0))
                        ));
                    }
                }
            }
            // Step 2g: the managers' array has empty slots (its count is a fixed
            // capacity); a new manager such as the dialog is a pointer written
            // into one. Watch the first four empty slots for who registers it.
            // Step 3: the "connect a controller" screen gets its own press
            // (0.8.0), like the start screen got PLAYER.
            // 0.8.1: that action opens the popup (+0x62f2540) rather than closing
            // it. Watch instead: the hub's transition id (who opens the popup),
            // then the popup's app state and id (what any key does to close it).
            // 0.8.4: the hub and popup above close by themselves; the real
            // "Controller Disconnected" dialog is elsewhere. The user service's
            // +0x564 went 1 -> 0 when it was dismissed: log it and catch its writers.
            {
                // Every press, timed by the mod (read only; nothing is sent).
                let now_held = if input_checked.elapsed() >= Duration::from_millis(10) {
                    input_checked = Instant::now();
                    crate::input::held()
                } else {
                    last_held.clone()
                };
                if now_held.is_some() && last_held.is_none() && presses_logged < 50 {
                    presses_logged += 1;
                    log::line(&format!(
                        "[{:8.2}s] PRESS: {} (user service +0x564 is {:?})",
                        started.elapsed().as_secs_f32(),
                        now_held.as_deref().unwrap_or(""),
                        read_usize(base + CONTROLLER_FLAG).map(|v| v as u32)
                    ));
                }
                last_held = now_held;
                let flag = read_usize(base + CONTROLLER_FLAG).map(|v| v as u32);
                if flag != last_flag {
                    log::line(&format!(
                        "[{:8.2}s] user service +0x564 (+{CONTROLLER_FLAG:#x}): {:?} -> {:?}",
                        started.elapsed().as_secs_f32(),
                        last_flag,
                        flag
                    ));
                    last_flag = flag;
                }
                if flag_armed.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                    let threads = watchpoint::arm(&[(base + CONTROLLER_FLAG, watchpoint::Kind::Write(4))]);
                    if flag_armed.is_none() {
                        log::line(&format!(
                            "[{:8.2}s] watching writes to the user service's +0x564 on {threads} thread(s) (again every 3 s for new threads).",
                            started.elapsed().as_secs_f32()
                        ));
                    }
                    flag_armed = Some(Instant::now());
                }
            }
            if false && popup_watch < 2 {
                let with_layer: Vec<_> = manager_queues(base)
                    .into_iter()
                    .flat_map(|(_, l)| layer_apps(l).into_iter().map(move |a| (l, a)))
                    .collect();
                let all: Vec<_> = with_layer.iter().map(|&(_, a)| a).collect();
                let hub = all.iter().find(|a| read_usize(a.2) == Some(base + crate::player::DIALOG_CLASS));
                let hub_layer = with_layer.iter().find(|(_, a)| read_usize(a.2) == Some(base + crate::player::DIALOG_CLASS)).map(|&(l, _)| l);
                let popup = all.iter().find(|a| read_usize(a.2) == Some(base + POPUP_CLASS));
                let t = started.elapsed().as_secs_f32();
                if popup_watch == 0 {
                    if let (Some(&(app, _, inner, id)), Some(layer)) = (hub, hub_layer) {
                        // 0.8.3: who adds the popup to the hub's layer (count +0xe0, array +0xd8).
                        let threads = watchpoint::arm(&[
                            (layer + 0xe0, watchpoint::Kind::Write(4)),
                            (layer + 0xd8, watchpoint::Kind::Write(8)),
                            (inner + 0x18, watchpoint::Kind::Write(4)),
                        ]);
                        log::line(&format!(
                            "[{t:8.2}s] hub app {app:#x} object {inner:#x} (id {id:#010x}) in layer {layer:#x} ({} app(s)): watching the layer's app count and array, and the hub's transition id, on {threads} thread(s).",
                            layer_apps(layer).len()
                        ));
                        popup_watch = 1;
                    }
                }
                if let (Some(&(_, _, hub_inner, _)), Some(&(app, state, inner, id))) = (hub, popup) {
                    let threads = watchpoint::arm(&[
                        (hub_inner + 0x18, watchpoint::Kind::Write(4)),
                        (app + 0x58, watchpoint::Kind::Write(4)),
                        (inner + 0x18, watchpoint::Kind::Write(4)),
                    ]);
                    log::line(&format!(
                        "[{t:8.2}s] popup app {app:#x} (state {state}) object {inner:#x} (id {id:#010x}): watching its state and id, and the hub's id, on {threads} thread(s)."
                    ));
                    popup_watch = 2;
                    // 0.8.2: store the close any key stores; the popup's update commits it.
                    if crate::player::popup_matches(base) && skip::installed() {
                        crate::player::request_popup_close(base, inner);
                        log::line(&format!(
                            "[{t:8.2}s] popup: its close ({:#010x} at +0x70) asked for; +0x70 is {}.",
                            crate::player::POPUP_CLOSE,
                            bytes_at(inner + crate::player::POPUP_PENDING, 4)
                        ));
                    } else {
                        log::line(&format!("[{t:8.2}s] popup: its update is not the expected code; left alone."));
                    }
                }
            }
            if !popup_reported && crate::player::POPUP_STATE.load(Ordering::Acquire) >= 2 {
                popup_reported = true;
                log::line(&format!(
                    "[{:8.2}s] popup: {}",
                    started.elapsed().as_secs_f32(),
                    if crate::player::POPUP_STATE.load(Ordering::Acquire) == 2 {
                        "the close was stored on the main thread."
                    } else {
                        "something else was already pending; left alone."
                    }
                ));
            }
            if false && dialog_object == 0 {
                let found = manager_queues(base).into_iter().flat_map(|(_, l)| layer_apps(l)).find(|&(_, state, inner, _)| {
                    state == 2 && read_usize(inner) == Some(base + crate::player::DIALOG_CLASS)
                });
                if let Some((app, _, inner, id)) = found {
                    let first = *dialog_seen.get_or_insert_with(Instant::now);
                    if first.elapsed() > Duration::from_millis(500) {
                        dialog_object = inner;
                        if crate::player::dialog_matches(base) && skip::installed() {
                            crate::player::request_dialog(base, inner);
                            log::line(&format!(
                                "[{:8.2}s] controller dialog: app {app:#x} object {inner:#x} (transition id {id:#010x}); its press ({:#010x}) asked for.",
                                started.elapsed().as_secs_f32(),
                                crate::player::DIALOG_ACTION
                            ));
                        } else {
                            log::line(&format!(
                                "[{:8.2}s] controller dialog: object {inner:#x}, but its handler is not the expected code; left alone.",
                                started.elapsed().as_secs_f32()
                            ));
                        }
                    }
                }
            } else if !dialog_reported && crate::player::DIALOG_STATE.load(Ordering::Acquire) == 2 {
                dialog_reported = true;
                log::line(&format!(
                    "[{:8.2}s] controller dialog: the press was handled; its transition id is now {}.",
                    started.elapsed().as_secs_f32(),
                    bytes_at(dialog_object + 0x18, 4)
                ));
            }
            if false && controller_watch_armed.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                let g = base + UI_MANAGERS;
                let count = read_usize(g + 0x350).map_or(0, |c| (c & 0xffff_ffff) as u32 as i32).clamp(0, 64) as usize;
                let empty: Vec<usize> = read_usize(g + 0x348)
                    .map(|array| (0..count).map(|i| array + i * 8).filter(|&s| read_usize(s) == Some(0)).take(4).collect())
                    .unwrap_or_default();
                // Only touch the threads' registers when the set changes.
                if empty != watched_slots {
                    log::line(&format!(
                        "[{:8.2}s] UI managers: {count} slot(s); watching empty slot(s) {}.",
                        started.elapsed().as_secs_f32(),
                        empty.iter().map(|s| format!("{s:#x}")).collect::<Vec<_>>().join(" ")
                    ));
                    let points: Vec<_> = empty.iter().map(|&s| (s, watchpoint::Kind::Write(8))).collect();
                    let threads = if points.is_empty() { 0 } else { watchpoint::arm(&points) };
                    log::line(&format!("[{:8.2}s]   armed on {threads} thread(s).", started.elapsed().as_secs_f32()));
                    watched_slots = empty;
                }
                controller_watch_armed = Some(Instant::now());
            }
            if heartbeat.elapsed() > Duration::from_secs(5) {
                heartbeat = Instant::now();
                log::line(&format!(
                    "[{:8.2}s] (watcher alive; {} UI manager layer(s) seen since the skip)",
                    started.elapsed().as_secs_f32(),
                    known_layers.len()
                ));
            }
        }
        let _ = CONTROLLER_FLAG;

        // Step 2c: after the skip, compare .data around the press that dismisses
        // the "connect a controller" dialog (any pad button, or Enter/Space/Shift).
        if false && matches!(mode, Mode::Transition) && skip_done && skip_written.is_none() && !dialog_done {
            match dialog_diff.as_mut() {
                None => {
                    log::line(&format!(
                        "[{:8.2}s] copying .data until a button is pressed (dismiss the controller dialog after about 3 s).",
                        started.elapsed().as_secs_f32()
                    ));
                    dialog_diff = Some(crate::diff::Diff::start(base));
                    dialog_since = Some(Instant::now());
                }
                Some(d) => {
                    let ready = dialog_since.is_some_and(|s| s.elapsed() > Duration::from_secs(2));
                    if ready && crate::input::any_button_down() {
                        if let Some(d) = dialog_diff.take() {
                            d.finish_into(started.elapsed().as_secs_f32(), "larp-skip-player-account.dialog.diff");
                        }
                        dialog_done = true;
                    } else {
                        d.tick();
                    }
                }
            }
        }

        // The skip: once the screen has been up a moment, set its transition
        // id to what PLAYER sets; the game moves on by itself.
        if matches!(mode, Mode::Transition) && !skip_done {
            let t = started.elapsed().as_secs_f32();
            if on_screen {
                let since = *skip_seen.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(300) {
                    if !player_code_matches(base) {
                        log::line(&format!("[{t:8.2}s] the PLAYER code is not as expected; nothing changed. Press PLAYER as usual."));
                        skip_done = true;
                    } else if let Some(object) = start_screen_object(base) {
                        if crate::skip::installed() && crate::player::matches(base) {
                            // The screen's own handler, with a PLAYER event, on the main thread:
                            // it ties the controller to the user and sets the transition.
                            crate::player::request(base, object);
                            log::line(&format!(
                                "[{t:8.2}s] start screen object {object:#x}: PLAYER event asked for (delivered on the next frame)."
                            ));
                            skip_object = object;
                        } else {
                            set_transition(object, t);
                        }
                        skip_written = Some(Instant::now());
                        skip_done = true;
                    } else if !skip_missing_logged {
                        log::line(&format!("[{t:8.2}s] the start screen's object was not found yet."));
                        skip_missing_logged = true;
                    }
                }
            } else {
                skip_seen = None;
            }
        }
        if let Some(w) = skip_written {
            let t = started.elapsed().as_secs_f32();
            if crate::player::STATE.load(Ordering::Acquire) == 2 && !event_logged {
                log::line(&format!("[{t:8.2}s] the PLAYER event was handled by the screen."));
                event_logged = true;
            }
            let a = crate::assign::STATE.load(Ordering::Acquire);
            if a >= 2 && !assign_logged {
                assign_logged = true;
                log::line(&format!(
                    "[{t:8.2}s] player 1's controller: {}; pending count now {:?}.",
                    match a {
                        2 => "assigned through the game's own code",
                        3 => "nothing was pending",
                        4 => "the pending entry was not valid; left alone",
                        _ => "the assignment code is not the expected code; left alone",
                    },
                    read_usize(base + crate::assign::SERVICE + crate::assign::PENDING_COUNT).map(|v| v as u32)
                ));
            }
            if !on_screen {
                log::line(&format!(
                    "[{t:8.2}s] SKIPPED: the ACCOUNT PICKER / PLAYER screen is gone {} ms after the skip{}.",
                    w.elapsed().as_millis(),
                    if fallback_used { " (fallback: transition id only)" } else { "" }
                ));
                skip_written = None;
            } else if skip_object != 0 && !fallback_used && w.elapsed() > Duration::from_secs(2) {
                // The event did not move the screen: set the transition directly, as 0.6.0 did.
                log::line(&format!("[{t:8.2}s] the screen is still up 2 s after the event; setting the transition id directly."));
                set_transition(skip_object, t);
                fallback_used = true;
            } else if w.elapsed() > Duration::from_secs(6) {
                log::line("the screen is still up 6 s after the skip. Press PLAYER as usual.");
                skip_written = None;
            }
        }

        // Step 1i: compare the title's globals before and at the press.
        if matches!(mode, Mode::Diff) {
            if on_screen && diff.is_none() && !diff_done {
                log::line(&format!(
                    "[{:8.2}s] copying .data every {} ms while the screen is up. Wait 5 s, then press PLAYER.",
                    started.elapsed().as_secs_f32(),
                    crate::diff::EVERY.as_millis()
                ));
                diff = Some(crate::diff::Diff::start(base));
            } else if on_screen {
                if let Some(d) = diff.as_mut() {
                    d.tick();
                }
            } else if let Some(d) = diff.take() {
                d.finish(started.elapsed().as_secs_f32());
                diff_done = true;
            }
        }

        // Jump past the screen: once it is up and the transition is waiting
        // on a closing app, let that app finish closing.
        if matches!(mode, Mode::Gate) && !gate_done {
            let t = started.elapsed().as_secs_f32();
            if on_screen && !gate_on {
                match gate::begin(base) {
                    Ok(()) => {
                        log::line(&format!(
                            "[{t:8.2}s] on the screen: jne at +0x1969827 is now jmp (closing apps finish)."
                        ));
                        gate_on = true;
                        gate_since = Some(Instant::now());
                    }
                    Err(why) => {
                        log::line(&format!("[{t:8.2}s] could not jump past the screen: {why}. Press PLAYER as usual."));
                        gate_done = true;
                    }
                }
            }
            // PLAYER's close comes after the screen state's pop, so the jmp stays
            // until boot_flow is empty (the game has moved on), not just until the pop.
            let boot_flow_done = now.as_ref().is_none_or(|s| s.states.is_empty());
            if gate_on && boot_flow_done {
                gate::end();
                log::line(&format!(
                    "[{t:8.2}s] SKIPPED: boot_flow has moved on {:.2} s after the screen came up; jne restored.",
                    gate_since.map_or(0.0, |s| s.elapsed().as_secs_f32())
                ));
                gate_on = false;
                gate_done = true;
            }
            if gate_on && gate_since.is_some_and(|s| s.elapsed() > Duration::from_secs(8)) {
                // Never leave the shared branch changed: give up after 8 s.
                gate::end();
                log::line(&format!(
                    "[{t:8.2}s] boot_flow has not moved on 8 s later; jne restored. Press PLAYER as usual."
                ));
                gate_on = false;
                gate_done = true;
            }
        }

        if !outcome_logged {
            match skip::OUTCOME.load(Ordering::Acquire) {
                1 => {
                    log::line(&format!(
                        "[{:8.2}s] SKIPPED: the ACCOUNT PICKER / PLAYER screen was left as PLAYER.",
                        started.elapsed().as_secs_f32()
                    ));
                    outcome_logged = true;
                }
                2 => {
                    log::line("the pop was called but the screen is still current: press PLAYER as usual.");
                    outcome_logged = true;
                }
                _ => {}
            }
        }

        // On the screen (step 1g): the transition update (+0x402e340) is what
        // leaves the screen on PLAYER: on that frame it takes its "close the
        // current app" path, from its queue (count +0x14, entries +0x18 of the
        // object it gets). Phase 1 breaks on it to learn which queue objects
        // it really gets; phase 2 watches those queues for the write PLAYER makes.
        // On the screen (step 1h): break on the game's user adds. PLAYER may be
        // "this user plays": the add, its completion, or what the completion
        // calls with the new user would run on the press, and their call
        // chains lead back to the code that decides.
        if !armed && on_screen {
            if let Some(stack) = now.as_ref() {
                activity = stack.owner + 0x20;
                // Step 1l: the press writes a new transition (new current and
                // next app) into the queue. Phase 1 finds the queue the
                // transition update gets; phase 2 watches its entry's pointers.
                // Step 1n: find every UI manager's transition queue now, before
                // the press, and watch their counts and entries pointers: the
                // code that writes the transition at the press is caught.
                let _ = (PRESS_GLOBALS, DECISION_POINTS, TRANSITION_PATHS, &mut collect_since);
                // Step 1o: each running app's inner object holds a transition id
                // at +0x18 (0: none); the layer looks it up in the app's table
                // and transitions (+0x8ce070). PLAYER writes it: watch it.
                let found = manager_queues(base);
                let mut points = Vec::new();
                if let Some(&(_, layer)) = found.first() {
                    let apps = layer_apps(layer);
                    log::line(&format!("      main layer {layer:#x}: {} app(s)", apps.len()));
                    for &(app, state, inner, id) in &apps {
                        log::line(&format!("      app {app:#x} state {state} inner {inner:#x} transition id {id:#010x}"));
                    }
                    // The last four apps (0.5.8 watched the first four and saw only clears);
                    // every app's id is also polled below.
                    for &(_, _, inner, _) in apps.iter().rev().take(4) {
                        points.push((inner + 0x18, watchpoint::Kind::Write(4)));
                    }
                    watched_inners = apps.iter().map(|a| a.2).collect();
                }
                let threads = watchpoint::arm(&points);
                log::line(&format!(
                    "[{:8.2}s] watching the transition id (+0x18) of {} app object(s) on {threads} thread(s). Press PLAYER whenever you like.",
                    started.elapsed().as_secs_f32(),
                    points.len()
                ));
                for &(manager, layer) in &found {
                    queues.push(layer + 0xe8);
                    log::line(&format!("      manager {manager:#x}, main layer {layer:#x}: {}", describe_queue(layer + 0xe8)));
                }
                queues_armed = true; // the queues are known already
                armed = true;
            }
        }
        // Poll every app's transition id; log any value other than 0 once.
        for &inner in &watched_inners {
            if let Some(v) = read_usize(inner + 0x18).map(|v| v as u32).filter(|&v| v != 0) {
                if seen_ids.insert((inner, v)) {
                    log::line(&format!(
                        "[{:8.2}s] TRANSITION ID: inner {inner:#x} +0x18 = {v:#010x}",
                        started.elapsed().as_secs_f32()
                    ));
                }
            }
        }
        let (hits, lost) = watchpoint::take(&mut taken);
        if lost > 0 && queues_armed {
            log::line(&format!("      ({lost} record(s) were overwritten before they could be read)"));
        }
        let mut quiet = Vec::new();
        for hit in hits {
            // Phase 1: the transition update's calls are counted, not logged one by one.
            if !queues_armed && hit.rip as usize == base + TRANSITION_UPDATE {
                if !queues.contains(&(hit.rcx as usize)) && queues.len() < 8 {
                    queues.push(hit.rcx as usize);
                    let chain: Vec<String> =
                        hit.frames.iter().take_while(|&&f| f != 0).take(8).map(|&f| rva(base, size, f as usize)).collect();
                    log::line(&format!("      queue {:#x} (from {})", hit.rcx, chain.join(" <- ")));
                }
                continue;
            }
            quiet.push(hit);
        }
        if !queues_armed && collect_since.is_some_and(|t| t.elapsed() > Duration::from_millis(300)) && !queues.is_empty() {
            // Phase 2: the press writes a new transition: the top entry's
            // current (+8) and next (+0x10) app, the count, or a new array.
            let q = queues[0];
            let count = read_usize(q + 0x14).map_or(0, |v| v & 0xffff_ffff);
            let entries = read_usize(q + 0x18).unwrap_or(0);
            let entry = entries + count.saturating_sub(1) * QUEUE_ENTRY;
            let current = read_usize(entry + 8).unwrap_or(0);
            let next = read_usize(entry + 0x10).unwrap_or(0);
            let mut points = vec![(q + 0x14, watchpoint::Kind::Write(4)), (q + 0x18, watchpoint::Kind::Write(8))];
            if entries != 0 {
                points.push((entry + 0x08, watchpoint::Kind::Write(8)));
                points.push((entry + 0x10, watchpoint::Kind::Write(8)));
            }
            let threads = watchpoint::arm(&points);
            log::line(&format!(
                "[{:8.2}s] phase 2: watching queue {q:#x}'s count (dr0), entries pointer (dr1), and entry {entry:#x}'s current app (dr2) and next app (dr3) on {threads} thread(s). Press PLAYER now.",
                started.elapsed().as_secs_f32()
            ));
            log::line(&format!(
                "      current app +0x40..+0x60: {}; next app +0x40..+0x60: {}",
                bytes_at(current + 0x40, 0x20),
                bytes_at(next + 0x40, 0x20)
            ));
            watched_apps = [current, next];
            for &q in &queues {
                log::line(&format!("      {}", describe_queue(q)));
            }
            queues_armed = true;
        }
        for hit in quiet {
            let chain: Vec<String> =
                hit.frames.iter().take_while(|&&f| f != 0).map(|&f| rva(base, size, f as usize)).collect();
            let key = chain.join(" <- ");
            let count = chains.entry(key.clone()).or_insert(0u32);
            *count += 1;
            // Each distinct chain once in full, then a line at 10, 100, 1000 ... calls.
            if *count == 1 {
                log::line(&format!(
                    "[{:8.2}s] HIT dr{:#x} thread {} at {}  rcx={:#x} rdx={:#x} r8={:#x}{}",
                    started.elapsed().as_secs_f32(),
                    hit.which,
                    hit.thread,
                    rva(base, size, hit.rip as usize),
                    hit.rcx,
                    hit.rdx,
                    hit.r8,
                    if on_screen { "" } else { "  (screen gone)" }
                ));
                log::line(&format!("      call chain: {key}"));
                log::line(&format!("      rcx's vtable {}", rva(base, size, hit.rcx_vtable as usize)));
                if hit.rdx_read {
                    for (row, chunk) in hit.rdx_bytes.chunks(16).enumerate() {
                        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
                        log::line(&format!("      *rdx +{:#04x}: {}", row * 16, hex.join(" ")));
                    }
                }
                if activity != 0 {
                    log::line(&format!("      boot_flow owner +0x18..+0x28: {}", bytes_at(activity - 8, 0x10)));
                }
                for &q in &queues {
                    log::line(&format!("      now {}", describe_queue(q)));
                }
                for &inner in &watched_inners {
                    log::line(&format!("      now inner {inner:#x} transition id (+0x18): {}", bytes_at(inner + 0x18, 4)));
                }
                for app in watched_apps.into_iter().filter(|&a| a != 0) {
                    log::line(&format!("      now app {app:#x} +0x40..+0x60: {}", bytes_at(app + 0x40, 0x20)));
                }
            } else if count.is_power_of_two() && *count >= 16 {
                log::line(&format!(
                    "[{:8.2}s]   same chain as {} again: {} times",
                    started.elapsed().as_secs_f32(),
                    rva(base, size, hit.rip as usize),
                    count
                ));
            }
        }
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
            skip::DONE.store(true, Ordering::Release); // the screen cannot come back: the hook only forwards now
            let since = *gone_since.get_or_insert_with(Instant::now);
            if armed && since.elapsed() > Duration::from_secs(5) {
                watchpoint::disarm();
                armed = false;
                log::line("watches cleared.");
            }
            if since.elapsed() > DONE_AFTER {
                log::line("boot_flow has ended; the watcher stops. Send this log file.");
                return;
            }
        } else {
            gone_since = None;
        }
        std::thread::sleep(Duration::from_millis(if !watched_inners.is_empty() || matches!(mode, Mode::Transition) && skip_done { 1 } else if seen_boot { 5 } else { 50 }));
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
