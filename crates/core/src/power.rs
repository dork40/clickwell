//! Mouse colour that follows the laptop's power profile.
//!
//! The profile is the kernel's `platform_profile`, so it works whatever tool or key changes it.
//! Scripts can push extra states with `--power-state game` and go back with `--power-state auto`.
//! In lighting.json: `"power": {"enabled": true, "colors": {"quiet": "2ec27e", ...}}`.

use crate::ctx::Ctx;
use crate::devices::{Device, Light};
use crate::effects::light_file;
use crate::hyperx::parse_hex;
use crate::keep;
use crate::pyjson::{Map, truthy};
use crate::remap::py_repr;
use crate::settings::read_map;
use std::path::PathBuf;

/// (key, label, default colour)
pub const STATES: [(&str, &str, &str); 5] = [
    ("quiet", "Quiet", "2ec27e"),
    ("balanced", "Balanced", "3584e4"),
    ("performance", "Performance", "ff7800"),
    ("game", "Game mode", "c061cb"),
    ("turbo", "Turbo", "e01b24"),
];

pub struct Config {
    pub enabled: bool,
    /// (state, "rrggbb"), the known states first and in order.
    pub colors: Vec<(String, String)>,
}

impl Config {
    pub fn color(&self, state: &str) -> Option<&str> {
        self.colors.iter().find(|c| c.0 == state).map(|c| c.1.as_str())
    }
}

pub fn config(light: &Map) -> Config {
    let p = light.get("power").and_then(|p| p.as_object());
    let mut colors: Vec<_> = STATES.iter().map(|s| (s.0.to_owned(), s.2.to_owned())).collect();
    for (k, v) in p.and_then(|p| p.get("colors")?.as_object()).into_iter().flatten() {
        let v = v.as_str().unwrap_or_default().to_owned();
        match colors.iter_mut().find(|c| c.0 == *k) {
            Some(c) => c.1 = v,
            None => colors.push((k.clone(), v)),
        }
    }
    Config { enabled: truthy(p.and_then(|p| p.get("enabled"))), colors }
}

fn override_file(ctx: &Ctx) -> PathBuf {
    ctx.runtime.join("clickwell-power-state")
}

/// The laptop's own profile, in our three names.
pub fn profile(ctx: &Ctx) -> Option<&'static str> {
    let raw = std::fs::read_to_string(ctx.root.join("sys/firmware/acpi/platform_profile")).ok()?;
    match raw.trim() {
        "low-power" | "cool" | "quiet" => Some("quiet"),
        "balanced" | "balanced-performance" => Some("balanced"),
        "performance" | "max-power" => Some("performance"),
        _ => None,
    }
}

pub fn available(ctx: &Ctx) -> bool {
    profile(ctx).is_some()
}

/// A pushed state wins over the profile.
pub fn current(ctx: &Ctx) -> Option<&'static str> {
    let pushed = std::fs::read_to_string(override_file(ctx)).unwrap_or_default();
    STATES.iter().map(|s| s.0).find(|s| *s == pushed.trim()).or_else(|| profile(ctx))
}

/// `--power-state NAME|auto`. The error is what to print.
pub fn push(ctx: &Ctx, state: &str) -> Result<(), String> {
    let f = override_file(ctx);
    if matches!(state, "auto" | "off" | "none" | "") {
        return match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    if !STATES.iter().any(|s| s.0 == state) {
        let names: Vec<_> = STATES.iter().map(|s| s.0).collect();
        return Err(format!("unknown state {}; use one of: {}, auto", py_repr(state), names.join(", ")));
    }
    std::fs::write(&f, format!("{state}\n")).map_err(|e| e.to_string())
}

/// Asked about once a second by the background service; writes to the mouse only on a change.
#[derive(Default)]
pub struct Follower {
    last: Option<&'static str>,
}

impl Follower {
    pub fn tick(&mut self, ctx: &Ctx, dev: Option<&mut (dyn Device + '_)>) -> Option<&'static str> {
        let state = self.wanted(ctx)?;
        let cfg = config(&read_map(&light_file(ctx)).unwrap_or_default());
        let rgb = parse_hex(cfg.color(state)?)?;
        let dev = dev.filter(|d| d.info().caps.lighting)?;
        let native = dev.info().native();
        let l = Light { rgb, ..Light::default() };
        // stored, so the mouse keeps it without anything re-sending it: at once where that is
        // quick, else as soon as nobody is moving the mouse
        let done = dev.set_light(&l, !native);
        if let Err(e) = done {
            println!("clickwell: power lighting failed: {e}");
            return None;
        }
        if native {
            if let Err(e) = keep::queue(ctx, rgb) {
                println!("clickwell: can't note the colour: {e}");
            }
            keep::store_soon(ctx);
        }
        self.last = Some(state);
        println!("clickwell: power profile {state} -> #{}", cfg.color(state)?);
        Some(state)
    }

    /// The state to show if it isn't showing yet; lets the caller skip looking for a mouse.
    pub fn wanted(&mut self, ctx: &Ctx) -> Option<&'static str> {
        if !config(&read_map(&light_file(ctx)).unwrap_or_default()).enabled {
            self.last = None;
            return None;
        }
        current(ctx).filter(|s| self.last != Some(*s))
    }
}
