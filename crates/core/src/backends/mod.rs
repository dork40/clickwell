//! Desktops. Each one lists mice, reads the current settings, applies new ones live and makes
//! them stick.

mod gnome;
mod hyprland;
mod kde;
mod sway;
mod x11;

pub use gnome::Gnome;
pub use hyprland::Hyprland;
pub use kde::Kde;
pub use sway::Sway;
pub use x11::X11;
#[cfg(test)]
pub(crate) use {
    gnome::commands as gnome_commands,
    hyprland::{conf_text, lua_text},
    kde::props as kde_props,
    sway::lines as sway_lines,
    x11::props as x11_props,
};

use crate::ctx::Ctx;
use crate::pyjson::{Map, num, text, truthy};
use crate::settings::{self, write_atomic};
use std::path::Path;

/// Which pointer settings a desktop has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Has {
    pub pointer: bool,
    pub scroll: bool,
    pub per_device: bool,
}

pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;
    fn has(&self) -> Has {
        Has { pointer: true, scroll: true, per_device: true }
    }
    fn note(&self) -> &'static str {
        ""
    }
    fn mice(&self, ctx: &Ctx) -> Vec<String>;
    /// What the desktop uses now. Seeds the first run, so opening Clickwell changes nothing.
    fn current(&self, _ctx: &Ctx) -> Map {
        settings::defaults()
    }
    /// Apply live and persist.
    fn apply(&self, ctx: &Ctx, state: &Map) -> Result<(), String>;
}

/// No supported desktop: settings are still saved, nothing is applied.
pub struct Unsupported;

impl Backend for Unsupported {
    fn name(&self) -> &'static str {
        "none"
    }
    fn mice(&self, _: &Ctx) -> Vec<String> {
        vec![]
    }
    fn apply(&self, _: &Ctx, _: &Map) -> Result<(), String> {
        Ok(())
    }
}

pub fn detect(ctx: &Ctx) -> Box<dyn Backend> {
    let desk = ctx.var("XDG_CURRENT_DESKTOP").to_lowercase();
    if !ctx.var("HYPRLAND_INSTANCE_SIGNATURE").is_empty() {
        Box::new(Hyprland::new(ctx))
    } else if !ctx.var("SWAYSOCK").is_empty() {
        Box::new(Sway)
    } else if ctx.var("XDG_SESSION_TYPE") == "x11" && ctx.host.which("xinput").is_some() {
        Box::new(X11)
    } else if desk.contains("kde") {
        Box::new(Kde)
    } else if ["gnome", "unity", "pantheon", "budgie"].iter().any(|d| desk.contains(d)) {
        Box::new(Gnome)
    } else {
        Box::new(Unsupported)
    }
}

/// One mouse's settings as plain values, clamped to what desktops accept.
pub(crate) struct Values<'a> {
    pub speed: f64,
    pub accel: &'a str,
    pub natural: bool,
    pub left: bool,
    pub middle: bool,
    pub scroll: f64,
}

impl<'a> Values<'a> {
    pub fn of(s: &'a Map) -> Self {
        Values {
            speed: num(s.get("speed"), 0.0).clamp(-1.0, 1.0),
            accel: text(s.get("accel")),
            natural: truthy(s.get("natural")),
            left: truthy(s.get("left_handed")),
            middle: truthy(s.get("middle_emu")),
            scroll: num(s.get("scroll"), 1.0).clamp(0.1, 3.0),
        }
    }
    pub fn flat(&self) -> bool {
        self.accel == "flat"
    }
}

/// Add one include line to the user's own config, once, keeping a copy of the original.
pub fn hook_line(main: &Path, line: &str) -> std::io::Result<()> {
    let old = std::fs::read_to_string(main)?;
    if old.contains("clickwell") {
        return Ok(());
    }
    let mut bak = main.file_name().unwrap_or_default().to_os_string();
    bak.push(".bak-clickwell");
    let bak = main.with_file_name(bak);
    if !bak.exists() {
        std::fs::copy(main, bak)?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(main)?;
    writeln!(f, "{}{line}", if old.ends_with('\n') { "" } else { "\n" })
}

/// Write our snippet and hook it into the main config.
pub(crate) fn persist(snippet: &Path, body: &str, main: &Path, line: &str) -> Result<(), String> {
    write_atomic(snippet, body).map_err(|e| format!("Couldn't write {}: {e}", snippet.display()))?;
    let _ = hook_line(main, line); // no main config: the settings still work until the next login
    Ok(())
}
