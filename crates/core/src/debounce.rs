//! Click debounce and click-lock, as plain logic with no devices.
//!
//! A click may not feel slow, so nothing waits without a reason:
//!
//! - A press goes through at once. Only one that comes sooner after the button opened than the
//!   chosen time, or than any finger can, is still the same click. It is dropped; if the button
//!   then stays down for [`SAME_CLICK`], something is being dragged, and it counts after all.
//! - A release goes through at once too. A worn switch, though, also opens for some ms in the middle
//!   of a click, and at that moment nobody can tell that from a release. A button that was seen
//!   doing it has its releases wait, a little longer than its own longest gap and never more than
//!   [`LONGEST`]. A button that doesn't do it never pays for it.
//! - Within [`DESKTOP_MS`] of the press a release waits for the end of that time. libinput does the
//!   same to a mouse without the filter, but leaves virtual ones like the filter's copy alone.
//!
//! The first gap in the middle of a click thus still ends it for apps, but doesn't start another.
//! With no time chosen (the filter runs for other reasons) a press waits as long as libinput would
//! make it wait, and counts if the button is still down then. That is the only press that ever waits.
//!
//! In butterfly mode none of this happens: two fingers taking turns on one button open it for only a
//! few ms, just like a worn switch, so there every edge goes through as it comes.

use crate::pyjson::Map;

/// BTN_LEFT .. BTN_TASK
pub const BUTTONS: std::ops::Range<u16> = 0x110..0x118;
/// What libinput does by itself for a mouse without the filter.
pub const DESKTOP_MS: i64 = 25;
const DESKTOP: f64 = DESKTOP_MS as f64 / 1000.0;
/// The longest a release waits for a contact to close again. No finger is that quick.
pub const LONGEST: f64 = 0.015;
/// A press that belongs to the click before it is forgotten, unless it is held for this long.
pub const SAME_CLICK: f64 = 0.250;
/// Closed again for this long, the button was never let go.
const STEADY: f64 = 0.010;
/// Clicks without a gap after which a button counts as healthy again.
const FORGET: u32 = 300;

#[derive(Default, Clone, Copy)]
struct Button {
    /// What was passed on.
    down: bool,
    /// When to pass on the other state, if the switch still has it by then.
    due: Option<f64>,
    /// The press that was passed on.
    pressed: Option<f64>,
    /// The opening that was passed on as a release.
    released: Option<f64>,
    /// The contact itself: when it last closed and opened.
    closed: f64,
    opened: Option<f64>,
    /// A gap that may have been in the middle of a click; the next moments tell.
    gap: Option<f64>,
    /// The longest one that was, and the clicks since the last.
    worst: f64,
    clean: u32,
}

impl Button {
    /// How long a release waits.
    fn hold(&self) -> f64 {
        if self.worst > 0.0 { (self.worst * 1.5 + 0.001).min(LONGEST) } else { 0.0 }
    }

    /// The contact is still closed: was the gap before that one in the middle of a click?
    fn learn(&mut self, now: f64) {
        if now - self.closed >= STEADY
            && let Some(g) = self.gap.take()
        {
            self.worst = self.worst.max(g);
            self.clean = 0;
        }
    }

    fn press(&mut self, at: f64) {
        self.down = true;
        self.pressed = Some(at);
        self.clean += 1;
        if self.clean > FORGET {
            self.worst = 0.0;
        }
    }
}

/// What became of a press.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Click {
    pub at: f64,
    /// How long the button had been up.
    pub gap: Option<f64>,
    pub passed: bool,
}

/// The last ones are enough: the window looks several times a second.
const REMEMBERED: usize = 12;
/// Oldest first, the newest always at the end.
pub type Recent = [Option<Click>; REMEMBERED];

fn remember(all: &mut Recent, at: f64, gap: Option<f64>, passed: bool) {
    all.rotate_left(1);
    all[REMEMBERED - 1] = Some(Click { at, gap, passed });
}

#[derive(Default)]
pub struct Debounce {
    time: f64,
    /// Butterfly: every edge passes.
    every: bool,
    /// In the order of [`BUTTONS`].
    buttons: [Button; 8],
    pub recent: Recent,
    /// How long the contact was open in the last bounce that was stopped, in seconds.
    pub last_gap: Option<f64>,
}

impl Debounce {
    /// Edges already waiting keep the time they were given. When everything is to pass from now on they
    /// can't wait any longer: they go to `out`.
    pub fn set(&mut self, ms: i64, every: bool, now: f64, out: &mut Vec<(u16, i32)>) {
        self.time = ms.max(0) as f64 / 1000.0;
        self.every = every;
        if every {
            self.settle(|_| true, now, out);
        }
    }

    /// A physical edge of one of [`BUTTONS`] in; the value to send now, or None to hold it back.
    pub fn feed(&mut self, code: u16, value: i32, now: f64) -> Option<i32> {
        let b = &mut self.buttons[usize::from(code - BUTTONS.start)];
        if self.every {
            if (value != 0) == b.down {
                return None;
            }
            b.down = value != 0;
            if b.down {
                remember(&mut self.recent, now, b.opened.map(|t| now - t), true);
                (b.closed, b.pressed, b.gap) = (now, Some(now), None);
            } else {
                (b.opened, b.released) = (Some(now), Some(now));
            }
            return Some(value);
        }
        if value != 0 {
            let gap = b.opened.map(|t| now - t);
            b.closed = now;
            // right after the press is no middle of a click: every switch bounces there
            let middle = !b.down || b.opened >= b.pressed.map(|t| t + DESKTOP);
            b.gap = gap.filter(|g| middle && *g < LONGEST);
            if b.down {
                if b.due.take().is_some() {
                    self.last_gap = gap;
                    remember(&mut self.recent, now, gap, false);
                }
                return None;
            }
            let until = if self.time == 0.0 {
                b.released.map_or(now, |t| t + DESKTOP)
            } else if gap.is_some_and(|g| g < self.time.max(LONGEST)) {
                now + SAME_CLICK
            } else {
                now
            };
            if now < until {
                b.due = Some(until);
                return None;
            }
            b.press(now);
            remember(&mut self.recent, now, gap, true);
            return Some(value);
        }
        b.learn(now);
        let before = b.opened.replace(now);
        if !b.down {
            if b.due.take().is_some() {
                self.last_gap = before.map(|t| b.closed - t);
                remember(&mut self.recent, b.closed, self.last_gap, false);
            }
            return None;
        }
        let until = b.pressed.map_or(now, |t| t + DESKTOP).max(now + b.hold());
        if now < until {
            b.due = Some(until);
            return None;
        }
        b.down = false;
        b.released = Some(now);
        Some(0)
    }

    /// Edges to send because their time is up.
    pub fn expire(&mut self, now: f64, out: &mut Vec<(u16, i32)>) {
        self.settle(|due| now >= due, now, out);
    }

    fn settle(&mut self, which: impl Fn(f64) -> bool, now: f64, out: &mut Vec<(u16, i32)>) {
        for (code, b) in BUTTONS.zip(&mut self.buttons) {
            if b.due.is_some_and(&which) {
                b.due = None;
                if b.down {
                    b.down = false;
                    b.released = b.opened;
                } else {
                    b.learn(now);
                    b.press(b.closed);
                    remember(&mut self.recent, b.closed, b.opened.map(|t| b.closed - t), true);
                }
                out.push((code, i32::from(b.down)));
            }
        }
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.buttons.iter().filter_map(|b| b.due).min_by(f64::total_cmp)
    }

    /// Presses that may still be passed on.
    pub fn presses_waiting(&self) -> u64 {
        self.buttons.iter().filter(|b| b.due.is_some() && !b.down).count() as u64
    }

    /// How long releases wait now, for the button where it is longest, in seconds. In butterfly mode
    /// none does; what was learned about the switch is only kept.
    pub fn hold(&self) -> f64 {
        if self.every { 0.0 } else { self.buttons.iter().map(Button::hold).fold(0.0, f64::max) }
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
    /// Butterfly: every press passes, whatever the time says.
    pub every: bool,
    pub click_lock_ms: i64,
    pub remap: Map,
}

impl Rules {
    pub fn any(&self) -> bool {
        self.every || self.debounce_ms != 0 || self.click_lock_ms != 0 || !self.remap.is_empty()
    }
}
