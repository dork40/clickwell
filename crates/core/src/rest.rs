//! Is a mouse being used? Everything that would disturb it waits for the answer to be no.

use crate::ctx::Ctx;
use crate::hyperx;
use evdev::KeyCode;
use evdev::raw_stream::RawDevice;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::path::Path;
use std::time::{Instant, SystemTime};

/// Untouched for this long, a mouse is resting: time for a frame of an effect. (Its slowdown lasts two
/// seconds, so it can reach into the next movement whatever is chosen here.)
const REST: f64 = 1.0;

/// Notices any use of a mouse, without taking it or looking at what is done with it. Looks
/// only when asked, so a moving mouse doesn't wake it up a thousand times a second.
pub struct Hand {
    ctx: Ctx,
    /// Only the HyperX; else every mouse.
    haste: bool,
    /// The mouse's own parts and, while the filter holds it, the filter's copy.
    nodes: Vec<RawDevice>,
    seen: Option<SystemTime>,
    last: Instant,
}

impl Hand {
    pub fn on_haste(ctx: &Ctx) -> Hand {
        Hand { ctx: ctx.clone(), haste: true, nodes: vec![], seen: None, last: Instant::now() }
    }

    pub fn on_any(ctx: &Ctx) -> Hand {
        Hand { haste: false, ..Hand::on_haste(ctx) }
    }

    fn open(&mut self) {
        let is = |d: &Path, f: &str, id: u32| {
            let t = std::fs::read_to_string(d.join("device/id").join(f)).unwrap_or_default();
            u32::from_str_radix(t.trim(), 16) == Ok(id)
        };
        let all = std::fs::read_dir(self.ctx.root.join("sys/class/input")).into_iter().flatten().flatten();
        let ours = all.filter(|e| {
            let p = e.path();
            !self.haste || (is(&p, "vendor", hyperx::VENDOR) && is(&p, "product", hyperx::PRODUCT))
        });
        let events = ours.filter(|e| e.file_name().to_string_lossy().starts_with("event"));
        let mouse = |d: &RawDevice| d.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_LEFT));
        self.nodes = events
            .filter_map(|e| RawDevice::open(self.ctx.root.join("dev/input").join(e.file_name())).ok())
            .filter(|d| self.haste || mouse(d))
            .collect();
        self.last = Instant::now();
    }

    /// Seconds since the last touch; a button held down is one. None if that can't be known.
    pub fn still(&mut self) -> Option<f64> {
        let dir = self.ctx.root.join("dev/input").metadata().and_then(|m| m.modified()).ok();
        if dir != self.seen || self.seen.is_none() {
            self.seen = dir; // plugged in again, or the filter came or went
            self.open();
        }
        let (mut used, mut lost) = (false, false);
        for d in &mut self.nodes {
            let now = Timespec { tv_sec: 0, tv_nsec: 0 };
            while !lost && poll(&mut [PollFd::new(&*d, PollFlags::IN)], Some(&now)).is_ok_and(|n| n > 0) {
                match d.fetch_events() {
                    Ok(e) => used |= e.count() > 0,
                    Err(_) => lost = true,
                }
            }
            used |= d.get_key_state().is_ok_and(|k| k.iter().next().is_some());
        }
        if lost {
            self.seen = None;
        }
        if used || lost {
            self.last = Instant::now();
        }
        (!self.nodes.is_empty()).then(|| self.last.elapsed().as_secs_f64())
    }

    /// Nobody uses it. True as well where input devices can't be read: nothing could ever be
    /// sent there otherwise.
    pub fn resting(&mut self) -> bool {
        self.still().is_none_or(|s| s >= REST)
    }
}
