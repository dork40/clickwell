//! Click debounce and click-lock, as plain logic with no devices.
//!
//! A press goes through at once. A release waits until the button has stayed up for N ms; when the
//! contact closes again before that, it was a bounce and nothing is sent. So a worn switch that
//! opens for a moment in the middle of a click gives one click, and a drag doesn't let go.
//!
//! libinput does something similar for real mice (25 ms around each edge) but leaves virtual ones
//! alone, and the filter's copy is virtual. [`DESKTOP_MS`] puts that part back, whatever N is.

use crate::pyjson::Map;
use std::collections::BTreeMap;

/// BTN_LEFT .. BTN_TASK
pub const BUTTONS: std::ops::Range<u16> = 0x110..0x118;
/// What libinput does by itself for a mouse without the filter.
pub const DESKTOP_MS: i64 = 25;
const DESKTOP: f64 = DESKTOP_MS as f64 / 1000.0;

#[derive(Default, Clone, Copy)]
struct Button {
    /// What was passed on.
    down: bool,
    /// When to pass on the other state, if the switch still has it by then.
    due: Option<f64>,
    pressed: Option<f64>,
    released: Option<f64>,
}

#[derive(Default)]
pub struct Debounce {
    time: f64,
    buttons: BTreeMap<u16, Button>,
    /// How long the contact was open in the last bounce that was stopped, in seconds.
    pub last_gap: Option<f64>,
}

impl Debounce {
    /// Edges already waiting keep the time they were given.
    pub fn set_ms(&mut self, ms: i64) {
        self.time = ms.max(0) as f64 / 1000.0;
    }

    /// A physical edge in; the value to send now, or None to hold it back.
    pub fn feed(&mut self, code: u16, value: i32, now: f64) -> Option<i32> {
        let b = self.buttons.entry(code).or_default();
        let recent = |t: Option<f64>| t.is_some_and(|t| now < t + DESKTOP);
        let press = value != 0;
        let waiting = b.due.is_some();
        // the time since the opposite edge, measured before this one is noted
        let bounced = recent(if press { b.released } else { b.pressed });
        let gap = b.released.map(|t| now - t);
        *(if press { &mut b.pressed } else { &mut b.released }) = Some(now);
        if b.down == press {
            if waiting {
                b.due = None; // back before its time was up: a bounce
                if press {
                    self.last_gap = gap;
                }
            }
            return None;
        }
        if waiting {
            return None;
        }
        let wait = match (press, bounced) {
            (true, true) => DESKTOP - gap.unwrap_or(0.0),
            (true, false) => 0.0,
            (false, true) => self.time.max(DESKTOP),
            (false, false) => self.time,
        };
        if wait > 0.0 {
            b.due = Some(now + wait);
            return None;
        }
        b.down = press;
        Some(value)
    }

    /// Edges to send because their time is up.
    pub fn expire(&mut self, now: f64) -> Vec<(u16, i32)> {
        let mut out = vec![];
        for (&code, b) in &mut self.buttons {
            if b.due.is_some_and(|t| now >= t) {
                b.due = None;
                b.down = !b.down;
                out.push((code, i32::from(b.down)));
            }
        }
        out
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.buttons.values().filter_map(|b| b.due).min_by(f64::total_cmp)
    }

    /// Presses that may still be passed on.
    pub fn presses_waiting(&self) -> u64 {
        self.buttons.values().filter(|b| b.due.is_some() && !b.down).count() as u64
    }
}

/// Hold the left button for a while and it stays down until the next click. Off at 0 ms.
pub struct ClickLock {
    time: f64,
    down_at: Option<f64>,
    pub locked: bool,
    /// The click that ends the lock: its press is swallowed, its release is sent.
    pub releasing: bool,
}

impl ClickLock {
    pub fn new(ms: i64) -> Self {
        ClickLock { time: ms as f64 / 1000.0, down_at: None, locked: false, releasing: false }
    }

    pub fn feed(&mut self, value: i32, now: f64) -> Option<i32> {
        if self.time == 0.0 {
            return Some(value);
        }
        if value == 1 {
            if self.locked {
                (self.locked, self.releasing) = (false, true);
                return None;
            }
            self.down_at = Some(now);
            return Some(1);
        }
        if std::mem::take(&mut self.releasing) {
            return Some(0);
        }
        if self.down_at.take().is_some_and(|t| now - t >= self.time) {
            self.locked = true;
            return None;
        }
        Some(0)
    }
}

/// How desktops spell device names: "HP, Inc X" -> "hp--inc-x".
pub fn norm(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    s.trim_matches('-').to_owned()
}

/// What the filter should do to one mouse.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
    pub debounce_ms: i64,
    pub click_lock_ms: i64,
    pub remap: Map,
}

impl Rules {
    pub fn any(&self) -> bool {
        self.debounce_ms != 0 || self.click_lock_ms != 0 || !self.remap.is_empty()
    }
}
