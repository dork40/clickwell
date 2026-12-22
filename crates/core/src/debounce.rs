//! Click debounce and click-lock, as plain logic with no devices.
//!
//! Debounce lets the first edge of a button through at once, then ignores that button for N ms.
//! If the button really changed meanwhile, the real state is sent when the time is up, so a
//! button can't be left stuck.

use crate::pyjson::Map;
use std::collections::BTreeMap;

/// BTN_LEFT .. BTN_TASK
pub const BUTTONS: std::ops::Range<u16> = 0x110..0x118;

#[derive(Default, Clone, Copy)]
struct Button {
    sent: i32,
    real: i32,
    until: Option<f64>,
}

pub struct Lockout {
    time: f64,
    buttons: BTreeMap<u16, Button>,
}

impl Lockout {
    pub fn new(ms: i64) -> Self {
        Lockout { time: ms as f64 / 1000.0, buttons: BTreeMap::new() }
    }

    /// A physical edge in; the value to send now, or None to hold it back.
    pub fn feed(&mut self, code: u16, value: i32, now: f64) -> Option<i32> {
        let b = self.buttons.entry(code).or_default();
        b.real = value;
        if b.until.is_some_and(|u| now < u) || b.sent == value {
            return None;
        }
        b.sent = value;
        b.until = Some(now + self.time);
        Some(value)
    }

    /// Edges to send because their time is up and the button had moved on.
    pub fn expire(&mut self, now: f64) -> Vec<(u16, i32)> {
        let mut out = vec![];
        for (&code, b) in &mut self.buttons {
            if b.until.is_some_and(|u| now >= u) {
                b.until = None;
                if b.real != b.sent {
                    b.sent = b.real;
                    b.until = Some(now + self.time);
                    out.push((code, b.real));
                }
            }
        }
        out
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.buttons.values().filter_map(|b| b.until).min_by(f64::total_cmp)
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
