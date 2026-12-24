//! What a press counts as. One switch for all mice, turned only by hand: no game, window or profile
//! ever changes it.
//!
//! In settings.json, under "*": `debounce_ms` is the time of [`Mode::Single`]. [`Mode::Butterfly`] is
//! `"butterfly": true` with `debounce_ms` 0 and the time kept in `debounce_kept`, so the Python
//! version, which doesn't know this, blocks nothing then either.

use crate::ctx::Ctx;
use crate::pyjson::{Map, int, truthy};
use crate::settings::{self, ALL, entry, entry_mut};
use crate::status::{Lock, runtime};
use crate::units;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// One press is one click: presses closer together than the chosen time are one.
    Single,
    /// Every press the mouse sends is a click, for butterfly clicking.
    Butterfly,
    /// Neither was ever chosen, or the old switch was turned off: the desktop does what it does.
    Off,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Single => "single",
            Mode::Butterfly => "butterfly",
            Mode::Off => "off",
        }
    }
}

/// The time to start with. Longer than the bounces of worn switches seen so far (7 to 8 ms) and
/// than libinput's 25 ms, shorter than the gaps of 15 clicks a second with one finger.
pub const USUAL_MS: i64 = 30;
/// A chosen time below this blocks next to nothing, so it isn't brought back.
const USEFUL_MS: i64 = 10;

const TIME: &str = "debounce_ms";
const KEPT: &str = "debounce_kept";
const EVERY: &str = "butterfly";
/// Everything the switch writes.
pub const KEYS: [&str; 3] = [TIME, KEPT, EVERY];

pub fn mode(state: &Map) -> Mode {
    let time = |m: Option<&Map>| int(m.and_then(|m| m.get(TIME)));
    let all = entry(state, ALL);
    // a time set by a version that doesn't know the flag is newer than the flag
    if time(all) <= 0 && truthy(all.and_then(|m| m.get(EVERY))) {
        Mode::Butterfly
    } else if state.values().any(|v| time(v.as_object()) > 0) {
        Mode::Single
    } else {
        Mode::Off
    }
}

/// What the switch turns to next. From off that is butterfly: the desktop's own 25 ms are already a kind
/// of single clicks, and a button that seems to do nothing the first time looks broken.
pub fn next(state: &Map) -> Mode {
    if mode(state) == Mode::Butterfly { Mode::Single } else { Mode::Butterfly }
}

pub fn set_mode(state: &mut Map, to: Mode) {
    let single = mode(state) == Mode::Single;
    let own = state.iter().any(|(k, v)| k != ALL && int(v.get(TIME)) > 0);
    let all = entry_mut(state, ALL);
    let (time, kept) = (int(all.get(TIME)), int(all.get(KEPT)));
    match to {
        Mode::Single if single => drop(all.shift_remove(EVERY)),
        Mode::Single => {
            all.shift_remove(EVERY);
            all.shift_remove(KEPT);
            // mice that have times of their own just get those back
            if kept > 0 || !own {
                all.insert(TIME.into(), if kept >= USEFUL_MS { kept } else { USUAL_MS }.into());
            }
        }
        Mode::Butterfly | Mode::Off => {
            if time > 0 {
                all.insert(KEPT.into(), time.into());
            }
            all.insert(TIME.into(), 0.into());
            all.insert(EVERY.into(), (to == Mode::Butterfly).into());
        }
    }
}

/// `--click-mode`: change it, or with None turn it over. The new mode.
pub fn switch(ctx: &Ctx, to: Option<Mode>) -> Result<Mode, String> {
    let _one = Lock::wait(&runtime(ctx, "clickwell-click-mode.lock"));
    let mut state = settings::load(ctx);
    let to = to.unwrap_or_else(|| next(&state));
    set_mode(&mut state, to);
    settings::save(ctx, &state).map_err(|e| e.to_string())?;
    units::apply_filter(ctx, &state)?;
    Ok(to)
}
