//! Getting a colour into the mouse without anyone feeling it.
//!
//! Storing one in a HyperX takes 208 transfers, about 0.6 s, and the pointer stands still
//! meanwhile. Even the three transfers that only show a colour seem to halve its report rate for a
//! second or more. So nothing at all is sent while the mouse is in use: a new colour is written
//! down as unsaved, and a small process (`--store-light`) waits until the choice has settled and
//! nobody has touched the mouse for a while, and stores it, once. It is separate from the window,
//! so closing or killing the window loses nothing; if it dies too, the note is still there for the
//! next start.

use crate::Rgb;
use crate::ctx::Ctx;
use crate::devices::native;
use crate::effects;
use crate::hyperx::{self, Wire, hex, parse_hex};
use crate::power;
use crate::rest::Hand;
use crate::settings::write_atomic;
use crate::status::{Lock, runtime};
use crate::units::cli_path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The choice hasn't changed for this long, and the mouse wasn't touched for this long.
const SETTLED: f64 = 2.0;
const STILL: f64 = 3.0;
/// When input devices can't be read, nobody knows whether the mouse moves.
const BLIND: f64 = 10.0;
/// Refused answers in a row before giving up; the colour stays noted for the next start.
const REFUSED: u32 = 3;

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
    let _ = std::fs::remove_file(trouble(ctx));
    write_atomic(&note(ctx), &hex(rgb))
}

fn trouble(ctx: &Ctx) -> PathBuf {
    runtime(ctx, "clickwell-light-problem")
}

/// Why the last try to store the pending colour failed.
pub fn problem(ctx: &Ctx) -> Option<String> {
    std::fs::read_to_string(trouble(ctx)).ok()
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

/// Store it now. If that fails the note stays, together with the reason.
pub fn store(ctx: &Ctx, wire: &mut dyn Wire, rgb: Rgb) -> std::io::Result<()> {
    let done = hyperx::show(wire, rgb, 100, true, true);
    match &done {
        Ok(()) => stored(ctx, rgb),
        Err(e) => drop(write_atomic(&trouble(ctx), &e.to_string())),
    }
    done
}

fn stored(ctx: &Ctx, rgb: Rgb) {
    let _lock = exclusive(ctx);
    let _ = std::fs::remove_file(trouble(ctx));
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

// ------------------------------------------------------------------ when to store

/// Decides, from plain numbers.
#[derive(Default)]
pub struct Plan {
    want: Option<Rgb>,
    since: f64,
}

impl Plan {
    /// `still`: seconds since the mouse was last touched, None if that can't be known.
    pub fn now(&mut self, now: f64, want: Rgb, still: Option<f64>) -> bool {
        if self.want.replace(want) != Some(want) {
            self.since = now;
        }
        let quiet = match still {
            Some(s) => s >= STILL,
            None => now - self.since >= BLIND,
        };
        quiet && now - self.since >= SETTLED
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
    let (mut plan, mut hand, start, mut failed) = (Plan::default(), Hand::on_haste(ctx), Instant::now(), 0);
    while !stop.load(Ordering::Relaxed) {
        let Some(want) = pending(ctx) else { return true };
        let still = hand.still();
        let mut wait = Duration::from_millis(200);
        if plan.now(start.elapsed().as_secs_f64(), want, still) {
            match store(ctx, wire, want) {
                Ok(()) => println!("clickwell: stored #{} in the mouse", hex(want)),
                Err(e) => {
                    failed += 1;
                    let odd = e.kind() == std::io::ErrorKind::InvalidData;
                    if failed >= if odd { REFUSED } else { 20 } {
                        eprintln!("clickwell: the colour isn't stored yet: {e}");
                        return false;
                    }
                    wait = Duration::from_secs(3);
                }
            }
        }
        std::thread::sleep(wait);
    }
    true
}
