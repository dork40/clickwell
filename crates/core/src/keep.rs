//! Getting a colour into the mouse, and without anyone feeling more of it than needed.
//!
//! *Storing* takes 208 transfers, about 0.6 to 1.4 s, and the pointer stands still meanwhile. A direct
//! frame, which shows a colour without storing it, costs more: after one the pointer crawls for two
//! seconds (measured, see docs/hyperx-protocol.md). So a still colour never gets a frame. It is
//! written down as unsaved, and a small process (`--store-light`) stores it, once, and sends nothing
//! afterwards. The process is separate from the window, so closing or killing the window loses
//! nothing; if it dies too, the note is still there.
//!
//! Whoever picks a colour, or switches the light, expects something to happen: that is stored in
//! the first short pause, and after two seconds at the latest, even if the pointer stops for it. A
//! colour nobody picked just now (the power profile's, or one left over) waits for a long rest.

use crate::Rgb;
use crate::ctx::Ctx;
use crate::devices::native;
use crate::effects;
use crate::hyperx::{self, Wire, hex, parse_hex};
use crate::power;
use crate::pyjson::text;
use crate::rest::Hand;
use crate::settings::{read_map, write_atomic};
use crate::status::{Lock, runtime};
use crate::units::cli_path;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The choice hasn't changed for this long: someone dragging or trying out colours gets only the last.
const SETTLED: f64 = 0.7;
/// Picked by hand: a pause this long is enough, and after [`LATEST`] it doesn't wait for one.
const PAUSE: f64 = 0.25;
const LATEST: f64 = 2.0;
/// Not picked by hand: untouched for this long. A shorter rest is only a pause between two
/// movements, and storing then stops the pointer in the next one. The same time passes when input
/// devices can't be read and nobody knows whether the mouse moves.
const STILL: f64 = 20.0;
/// Refused answers in a row before giving up; the colour stays noted for the next start.
const REFUSED: u32 = 3;

fn note(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("light-unsaved")
}

/// Reading, comparing and removing the note must not overlap with writing a new one.
fn exclusive(ctx: &Ctx) -> Option<Lock> {
    Lock::wait(&runtime(ctx, "clickwell-light-note.lock"))
}

/// This colour is what the mouse should have, but doesn't yet. It gets it after a long rest.
pub fn queue(ctx: &Ctx, rgb: Rgb) -> std::io::Result<()> {
    let _lock = exclusive(ctx);
    let _ = std::fs::remove_file(trouble(ctx));
    let _ = std::fs::remove_file(asked(ctx));
    write_atomic(&note(ctx), &hex(rgb))
}

/// The same for a colour somebody just picked, or for switching the light off or on: stored soon.
pub fn choose(ctx: &Ctx, rgb: Rgb) -> std::io::Result<()> {
    queue(ctx, rgb)?;
    write_atomic(&asked(ctx), &hex(rgb))?;
    store_soon(ctx);
    Ok(())
}

/// The colour that was picked by hand and isn't stored yet.
fn asked(ctx: &Ctx) -> PathBuf {
    runtime(ctx, "clickwell-light-now")
}

fn picked(ctx: &Ctx, rgb: Rgb) -> bool {
    std::fs::read_to_string(asked(ctx)).is_ok_and(|t| parse_hex(&t) == Some(rgb))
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

// ------------------------------------------------------------------ how far it is

fn stage(ctx: &Ctx) -> PathBuf {
    runtime(ctx, "clickwell-light-state")
}

fn tell(ctx: &Ctx, rgb: Rgb, stage_: &str) {
    let _ = write_atomic(&stage(ctx), &json!({"color": hex(rgb), "stage": stage_}).to_string()); // only for show
}

/// How far the chosen colour got, for the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Nothing is known about the colour in lighting.json.
    Unknown,
    /// Not stored, and nobody is at it: left over from a crash or a shutdown.
    Left,
    /// Waits until the mouse is left alone.
    Waiting,
    /// Picked by hand: stored within about two seconds.
    Soon,
    Storing,
    Stored,
    Failed(String),
}

pub fn progress(ctx: &Ctx) -> Progress {
    let s = read_map(&stage(ctx)).unwrap_or_default();
    let is = |rgb: Rgb| text(s.get("color")) == hex(rgb);
    let Some(want) = pending(ctx) else {
        let done = text(s.get("stage")) == "stored" && is(effects::static_rgb(&effects::load_light(ctx)));
        return if done { Progress::Stored } else { Progress::Unknown };
    };
    if let Some(why) = problem(ctx) {
        return Progress::Failed(why);
    }
    match text(s.get("stage")) {
        _ if !working(ctx) => Progress::Left,
        "storing" if is(want) => Progress::Storing,
        _ if picked(ctx, want) => Progress::Soon,
        _ => Progress::Waiting,
    }
}

/// Is something on its way to the mouse right now?
pub fn working(ctx: &Ctx) -> bool {
    Lock::taken(&running(ctx))
}

/// Store it now. If that fails the note stays, together with the reason.
pub fn store(ctx: &Ctx, wire: &mut dyn Wire, rgb: Rgb) -> std::io::Result<()> {
    tell(ctx, rgb, "storing");
    let done = wire.send(&hyperx::save_sequence(rgb));
    match &done {
        Ok(()) => {
            tell(ctx, rgb, "stored");
            stored(ctx, rgb);
        }
        Err(e) => {
            // the next try may stop the pointer again, so that one waits for a long rest
            let _ = std::fs::remove_file(asked(ctx));
            let _ = write_atomic(&trouble(ctx), &e.to_string());
        }
    }
    done
}

fn stored(ctx: &Ctx, rgb: Rgb) {
    let _lock = exclusive(ctx);
    let _ = std::fs::remove_file(trouble(ctx));
    if pending(ctx) == Some(rgb) {
        let _ = std::fs::remove_file(asked(ctx));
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
    /// The colour, and when it was chosen.
    want: Option<(Rgb, f64)>,
}

impl Plan {
    /// `still`: seconds since the mouse was last touched, None if that can't be known.
    pub fn store_now(&mut self, now: f64, want: Rgb, picked: bool, still: Option<f64>) -> bool {
        let since = match self.want {
            Some((c, t)) if c == want => t,
            _ => now,
        };
        self.want = Some((want, since));
        let waited = now - since;
        if picked {
            return waited >= LATEST || (waited >= SETTLED && still.is_some_and(|s| s >= PAUSE));
        }
        waited >= SETTLED && still.unwrap_or(waited) >= STILL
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
    let (mut plan, start, mut failed) = (Plan::default(), Instant::now(), 0);
    let mut hand = Hand::on_haste(ctx);
    while !stop.load(Ordering::Relaxed) {
        let Some(want) = pending(ctx) else { return true };
        let mut wait = Duration::from_millis(40);
        if plan.store_now(start.elapsed().as_secs_f64(), want, picked(ctx, want), hand.still()) {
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
