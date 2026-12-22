//! Getting a colour into the mouse without anyone feeling it.
//!
//! Storing one in a HyperX takes 208 transfers, about 0.6 s, and the pointer stands still
//! meanwhile. So a new colour is only *shown*, and written down as unsaved. A small process
//! (`--store-light`) keeps it alight, waits until the choice has settled and nobody has touched
//! the mouse for a while, and stores it once. It is separate from the window, so closing or
//! killing the window loses nothing; if it dies too, the note is still there for the next start.

use crate::Rgb;
use crate::ctx::Ctx;
use crate::devices::native;
use crate::effects;
use crate::hyperx::{self, Wire, hex, parse_hex};
use crate::power;
use crate::settings::write_atomic;
use crate::status::{Lock, runtime};
use crate::units::cli_path;
use evdev::raw_stream::RawDevice;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// The choice hasn't changed for this long, and the mouse wasn't touched for this long.
const SETTLED: f64 = 2.0;
const STILL: f64 = 3.0;
/// When input devices can't be read, nobody knows whether the mouse moves.
const BLIND: f64 = 10.0;
/// A shown colour fades after a few seconds. Showing it again takes the mouse about 8 ms, so it
/// waits a moment for a pause in the movement.
const REFRESH: f64 = 1.0;
const REFRESH_LATEST: f64 = 2.0;
const PAUSE: f64 = 0.2;

fn note(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("light-unsaved")
}

/// Reading, comparing and removing the note must not overlap with writing a new one.
fn exclusive(ctx: &Ctx) -> Option<Lock> {
    Lock::wait(&runtime(ctx, "clickwell-light-note.lock"))
}

/// This colour is what the mouse should have, but doesn't yet.
pub fn queue(ctx: &Ctx, rgb: Rgb) -> std::io::Result<()> {
    let _lock = exclusive(ctx);
    write_atomic(&note(ctx), &hex(rgb))
}

/// The colour still to be stored.
pub fn pending(ctx: &Ctx) -> Option<Rgb> {
    let wanted = parse_hex(&std::fs::read_to_string(note(ctx)).ok()?)?;
    let written = |p: PathBuf| p.metadata().and_then(|m| m.modified()).ok();
    let light = effects::load_light(ctx);
    if written(effects::light_file(ctx)) > written(note(ctx)) && !power::config(&light).enabled {
        return Some(effects::static_rgb(&light)); // chosen later, for example in the Python app
    }
    Some(wanted)
}

fn stored(ctx: &Ctx, rgb: Rgb) {
    let _lock = exclusive(ctx);
    if pending(ctx) == Some(rgb) {
        let _ = std::fs::remove_file(note(ctx));
    }
}

fn running(ctx: &Ctx) -> PathBuf {
    runtime(ctx, "clickwell-light.lock")
}

/// Have the pending colour stored at the next quiet moment. Cheap to call again and again.
pub fn store_soon(ctx: &Ctx) {
    if pending(ctx).is_some() && native::present(ctx) && !Lock::taken(&running(ctx)) {
        let exe = cli_path();
        if let Err(e) = ctx.host.spawn(&[&exe.to_string_lossy(), "--store-light"]) {
            eprintln!("clickwell: can't store the colour: {e}");
        }
    }
}

// ------------------------------------------------------------------ when to do what

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Wait,
    Show,
    Store,
}

/// Decides, from plain numbers.
#[derive(Default)]
pub struct Plan {
    want: Option<Rgb>,
    since: f64,
    shown: f64,
}

impl Plan {
    /// `still`: seconds since the mouse was last touched, None if that can't be known.
    /// `playing`: the filter plays an effect, which must not be painted over.
    pub fn next(&mut self, now: f64, want: Rgb, still: Option<f64>, playing: bool) -> Act {
        match self.want.replace(want) {
            Some(old) if old == want => {}
            // whoever chose a new colour has shown it too; the first one may be from yesterday
            old => (self.since, self.shown) = (now, if old.is_some() { now } else { f64::NEG_INFINITY }),
        }
        let quiet = match still {
            Some(s) => s >= STILL,
            None => now - self.since >= BLIND,
        };
        if quiet && now - self.since >= SETTLED {
            return Act::Store;
        }
        let age = now - self.shown;
        if !playing && (age >= REFRESH_LATEST || (age >= REFRESH && still.is_none_or(|s| s >= PAUSE))) {
            self.shown = now;
            return Act::Show;
        }
        Act::Wait
    }
}

// ------------------------------------------------------------------ is the mouse being used?

/// Notices any use of the mouse, without taking it or looking at what is done with it. Looks
/// only when asked, so a moving mouse doesn't wake it up a thousand times a second.
struct Hand {
    ctx: Ctx,
    /// The mouse's own parts and, while the filter holds it, the filter's copy.
    nodes: Vec<RawDevice>,
    seen: Option<SystemTime>,
    last: Instant,
}

impl Hand {
    fn new(ctx: &Ctx) -> Hand {
        Hand { ctx: ctx.clone(), nodes: vec![], seen: None, last: Instant::now() }
    }

    fn open(&mut self) {
        let is = |d: &std::path::Path, f: &str, id: u32| {
            let t = std::fs::read_to_string(d.join("device/id").join(f)).unwrap_or_default();
            u32::from_str_radix(t.trim(), 16) == Ok(id)
        };
        let all = std::fs::read_dir(self.ctx.root.join("sys/class/input")).into_iter().flatten().flatten();
        let ours = all.filter(|e| {
            let p = e.path();
            is(&p, "vendor", hyperx::VENDOR) && is(&p, "product", hyperx::PRODUCT)
        });
        let events = ours.filter(|e| e.file_name().to_string_lossy().starts_with("event"));
        self.nodes = events
            .filter_map(|e| RawDevice::open(self.ctx.root.join("dev/input").join(e.file_name())).ok())
            .collect();
        self.last = Instant::now();
    }

    fn still(&mut self) -> Option<f64> {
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
}

// ------------------------------------------------------------------ --store-light

/// Works until nothing is left to store. The exit code.
pub fn run(ctx: &Ctx) -> i32 {
    let stop = Arc::new(AtomicBool::new(false));
    for s in [1, 2, 15] {
        // a store is never cut in half: the request to stop is looked at between two steps
        let _ = signal_hook::flag::register(s, stop.clone());
    }
    while pending(ctx).is_some() && !stop.load(Ordering::Relaxed) {
        let Some(_one) = Lock::take(&running(ctx)) else { return 0 }; // another one is at it
        let mut wire = hyperx::open(ctx);
        if !work(ctx, wire.as_mut(), &stop) {
            return 1;
        }
        // a colour chosen while this lock was still held had nobody else to store it: look again
    }
    0
}

/// False if the mouse stays away; its colour stays noted.
fn work(ctx: &Ctx, wire: &mut dyn Wire, stop: &AtomicBool) -> bool {
    let (mut plan, mut hand, start, mut failed) = (Plan::default(), Hand::new(ctx), Instant::now(), 0);
    while !stop.load(Ordering::Relaxed) {
        let Some(want) = pending(ctx) else { return true };
        let still = hand.still();
        let playing = effects::soft_wanted(&effects::load_light(ctx));
        let act = plan.next(start.elapsed().as_secs_f64(), want, still, playing);
        let done = match act {
            Act::Wait => Ok(()),
            Act::Show => hyperx::show(wire, want, 100, true, false),
            Act::Store => hyperx::show(wire, want, 100, true, true),
        };
        let mut wait = Duration::from_millis(200);
        match done {
            Ok(()) if act == Act::Store => {
                stored(ctx, want);
                println!("clickwell: stored #{} in the mouse", hex(want));
            }
            Ok(()) if act == Act::Show => failed = 0,
            Ok(()) => {}
            Err(e) => {
                failed += 1;
                if failed > 20 {
                    eprintln!("clickwell: the colour isn't stored yet: {e}");
                    return false;
                }
                wait = Duration::from_secs(3);
            }
        }
        std::thread::sleep(wait);
    }
    true
}
