//! Getting a colour into the mouse: seen at once, kept for good, and without anyone feeling it.
//!
//! A *shown* colour takes three transfers and lasts some seconds; then the mouse falls back to the
//! one it has stored. *Storing* takes 208, about 0.6 to 1.4 s, and the pointer stands still meanwhile. So
//! a new colour is written down as unsaved, and a small process (`--store-light`) shows it right
//! away and stores it, once, when nobody has touched the mouse for a while. Nothing is sent while the mouse
//! moves, except that one showing. The process is separate from the window, so closing or killing
//! the window loses nothing; if it dies too, the note is still there.
//!
//! Switching the light off or on is different: it is one deliberate action, and an "off" that comes
//! back on after some seconds is no off. So that is stored in the first short pause, and after two
//! seconds at the latest, even if the pointer stops for it once.
//!
//! The colour is shown once more just before and after the storing, as part of the same sequence.
//! While the mouse shows a colour it shouldn't look at the stored one, so neither the old one nor a
//! half-written one should be seen (assumed: see docs/hyperx-protocol.md).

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

/// The choice hasn't changed for this long, and the mouse wasn't touched for this long. The second
/// is long on purpose: a short rest is only a pause between two movements, and storing then stops
/// the pointer in the next one.
const SETTLED: f64 = 0.7;
const STILL: f64 = 20.0;
/// Someone who chose again within [`TRYING`] is trying colours out: wait for the last one.
const SETTLED_AGAIN: f64 = 2.0;
const TRYING: f64 = 5.0;
/// Switched off or on: a pause this long is enough, and after [`SWITCH_LATEST`] it doesn't wait for one.
const SWITCH_STILL: f64 = 0.25;
const SWITCH_LATEST: f64 = 2.0;
/// When input devices can't be read, nobody knows whether the mouse moves.
const BLIND: f64 = 20.0;
/// While a colour can't be stored yet, show it again this long after the last time, if the mouse
/// makes a pause this long. After [`FADED`] the mouse may have gone back to its stored colour.
const SHOW_AGAIN: f64 = 2.5;
const PAUSE: f64 = 1.0;
const FADED: f64 = 5.0;
/// Refused answers in a row before giving up; the colour stays noted for the next start.
const REFUSED: u32 = 3;

fn note(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("light-unsaved")
}

/// Reading, comparing and removing the note must not overlap with writing a new one.
fn exclusive(ctx: &Ctx) -> Option<Lock> {
    Lock::wait(&runtime(ctx, "clickwell-light-note.lock"))
}

/// This colour is what the mouse should have, but doesn't yet. It gets it when it rests.
pub fn queue(ctx: &Ctx, rgb: Rgb) -> std::io::Result<()> {
    let _lock = exclusive(ctx);
    let _ = std::fs::remove_file(trouble(ctx));
    write_atomic(&note(ctx), &hex(rgb))
}

/// The same for a colour somebody just picked, who wants to see it now. `switch`: the light was
/// switched off or on with it, so it is stored at once too.
pub fn choose(ctx: &Ctx, rgb: Rgb, switch: bool) -> std::io::Result<()> {
    queue(ctx, rgb)?;
    write_atomic(&asked(ctx), if switch { SWITCH } else { "colour" })?;
    store_soon(ctx);
    Ok(())
}

/// Here while a picked colour hasn't been shown yet.
fn asked(ctx: &Ctx) -> PathBuf {
    runtime(ctx, "clickwell-light-now")
}

const SWITCH: &str = "switch";

/// What was asked for since the last look. Moved away before it is read, so that a newer one
/// written meanwhile isn't lost.
fn take_ask(ctx: &Ctx) -> Ask {
    let mine = runtime(ctx, "clickwell-light-taken");
    if std::fs::rename(asked(ctx), &mine).is_err() {
        return Ask::Nothing;
    }
    let what = std::fs::read_to_string(&mine).unwrap_or_default();
    let _ = std::fs::remove_file(&mine);
    if what == SWITCH { Ask::Switch } else { Ask::Colour }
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
    /// Waits for the mouse to rest.
    Waiting,
    /// The mouse shows it; storing waits for the mouse to rest.
    Shown,
    /// Switched off or on: stored within the next two seconds.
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
        "shown" if is(want) => Progress::Shown,
        "soon" if is(want) => Progress::Soon,
        "storing" if is(want) => Progress::Storing,
        _ => Progress::Waiting,
    }
}

/// Is something on its way to the mouse right now?
pub fn working(ctx: &Ctx) -> bool {
    Lock::taken(&running(ctx))
}

/// A software effect is playing; it takes the new colour by itself, and a still one in between
/// would only flicker.
fn plays(ctx: &Ctx) -> bool {
    effects::soft_wanted(&effects::load_light(ctx))
}

fn show(ctx: &Ctx, wire: &mut dyn Wire, rgb: Rgb, soon: bool) {
    let stage = if soon { "soon" } else { "shown" };
    if plays(ctx) {
        if soon {
            tell(ctx, rgb, stage);
        }
        return;
    }
    match hyperx::show(wire, rgb, 100, true, false) {
        Ok(()) => tell(ctx, rgb, stage),
        Err(e) => drop(write_atomic(&trouble(ctx), &e.to_string())),
    }
}

/// Store it now. If that fails the note stays, together with the reason.
pub fn store(ctx: &Ctx, wire: &mut dyn Wire, rgb: Rgb) -> std::io::Result<()> {
    tell(ctx, rgb, "storing");
    let done = wire.send(&if plays(ctx) { hyperx::save_sequence(rgb) } else { hyperx::seen_save(rgb) });
    match &done {
        Ok(()) => {
            tell(ctx, rgb, "stored");
            stored(ctx, rgb);
        }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Wait,
    Show,
    Store,
}

/// What somebody just asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Nothing,
    /// To see this colour.
    Colour,
    /// To have the light off, or on again.
    Switch,
}

/// Decides, from plain numbers.
#[derive(Default)]
pub struct Plan {
    want: Option<Rgb>,
    /// When it was chosen.
    since: Option<f64>,
    /// Not the first choice in a row.
    again: bool,
    shown: Option<f64>,
    /// The light was switched, and the mouse doesn't have that stored yet.
    switched: bool,
}

impl Plan {
    /// `before`: another colour was chosen just before this one.
    pub fn new(before: bool) -> Plan {
        Plan { again: before, ..Plan::default() }
    }

    /// `still`: seconds since the mouse was last touched, None if that can't be known.
    pub fn now(&mut self, now: f64, want: Rgb, ask: Ask, still: Option<f64>) -> Step {
        let asked = ask != Ask::Nothing;
        self.switched |= ask == Ask::Switch;
        if self.want.replace(want) != Some(want) || asked {
            self.again |= self.since.is_some_and(|t| now - t < TRYING);
            (self.since, self.shown) = (Some(now), None);
        }
        let waited = now - self.since.unwrap_or(now);
        let quiet = still.map_or(waited >= BLIND, |s| s >= STILL);
        if asked {
            self.shown = Some(now);
            return Step::Show;
        }
        if self.switched {
            let paused = still.is_some_and(|s| s >= SWITCH_STILL) && waited >= SWITCH_STILL;
            return if paused || waited >= SWITCH_LATEST { Step::Store } else { Step::Wait };
        }
        if quiet && waited >= if self.again { SETTLED_AGAIN } else { SETTLED } {
            return Step::Store;
        }
        if self.shown.is_some_and(|t| now - t >= SHOW_AGAIN) && still.is_some_and(|s| s >= PAUSE) {
            self.shown = Some(now);
            return Step::Show;
        }
        Step::Wait
    }

    /// The mouse has it stored.
    pub fn stored(&mut self) {
        self.switched = false;
    }

    /// It is stored within the next two seconds.
    pub fn soon(&self) -> bool {
        self.switched
    }

    /// Shown so long ago that the mouse may have forgotten it.
    pub fn faded(&self, now: f64) -> bool {
        self.shown.is_some_and(|t| now - t >= FADED)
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
    // the process before this one ended a moment ago: these are colours being tried out
    let ago = stage(ctx).metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    let mut plan = Plan::new(ago.is_some_and(|t| t.as_secs_f64() < TRYING));
    let (mut hand, start, mut failed) = (Hand::on_haste(ctx), Instant::now(), 0);
    while !stop.load(Ordering::Relaxed) {
        // the note is written first, so this order never shows the colour before the last
        let ask = take_ask(ctx);
        let Some(want) = pending(ctx) else { return true };
        let still = hand.still();
        let now = start.elapsed().as_secs_f64();
        let mut wait = Duration::from_millis(40);
        match plan.now(now, want, ask, still) {
            Step::Wait if plan.faded(now) => tell_once(ctx, want, "waiting"),
            Step::Wait => {}
            Step::Show => show(ctx, wire, want, plan.soon()),
            Step::Store => match store(ctx, wire, want) {
                Ok(()) => {
                    plan.stored();
                    println!("clickwell: stored #{} in the mouse", hex(want));
                }
                Err(e) => {
                    failed += 1;
                    let odd = e.kind() == std::io::ErrorKind::InvalidData;
                    if failed >= if odd { REFUSED } else { 20 } {
                        eprintln!("clickwell: the colour isn't stored yet: {e}");
                        return false;
                    }
                    wait = Duration::from_secs(3);
                }
            },
        }
        std::thread::sleep(wait);
    }
    true
}

fn tell_once(ctx: &Ctx, rgb: Rgb, what: &str) {
    if text(read_map(&stage(ctx)).unwrap_or_default().get("stage")) != what {
        tell(ctx, rgb, what);
    }
}
