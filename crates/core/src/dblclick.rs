//! Double-click time. Every toolkit has its own place for it:
//!
//! - GTK apps on Wayland, Firefox included, take GNOME's setting on *every* desktop. It is always
//!   there and always wins over settings.ini. They follow a change at once.
//! - GTK apps on X11 and XWayland without a settings daemon read settings.ini when they start.
//! - Qt apps with KDE's theme read kdeglobals, and again when told.
//! - Chrome and everything built on it (Electron) have 500 ms built in.

use crate::backends::Backend;
use crate::ctx::{Ctx, Output};
use crate::settings::write_atomic;
use std::path::Path;
use std::time::Duration;

const SCHEMA: &str = "org.gnome.desktop.peripherals.mouse";
const GTK_FILES: [&str; 2] = ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"];

/// Shorter than this and most people can't click twice fast enough.
pub const HARD: i64 = 200;

/// Who follows the setting, said plainly.
pub fn note(desktop: &str) -> &'static str {
    match desktop {
        "KDE Plasma" => {
            "KDE and Qt apps follow at once. GTK apps get it from Plasma, some only after reopening. \
             Chrome and apps built on it (Discord, VS Code) always use 500 ms."
        }
        "GNOME" => {
            "GTK apps and Firefox follow at once. Qt apps have their own setting. \
             Chrome and apps built on it (Discord, VS Code) always use 500 ms."
        }
        "X11" => {
            "GTK apps, Firefox and Qt apps use it after you reopen them. \
             Chrome and apps built on it (Discord, VS Code) always use 500 ms."
        }
        _ => {
            "GTK apps, Firefox and KDE apps follow at once. GTK apps running through XWayland need \
             reopening, and Qt apps without KDE's theme ignore it. Chrome and apps built on it \
             (Discord, VS Code) always use 500 ms. Games decide for themselves."
        }
    }
}

/// What apps really use now, in ms. None: nothing set, so each has its own default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InUse {
    /// GNOME's setting.
    pub desktop: Option<i64>,
    pub gtk_file: Option<i64>,
    pub kde: Option<i64>,
}

impl InUse {
    pub fn read(ctx: &Ctx) -> InUse {
        let ini = |f: &str, s: &str, k: &str| {
            let text = std::fs::read_to_string(ctx.host_conf().join(f)).ok()?;
            read_ini(&text, s, k).filter(|v| *v != 0)
        };
        let out = ctx.run(&["gsettings", "get", SCHEMA, "double-click"]).unwrap_or_default();
        InUse {
            desktop: out.split_whitespace().last().and_then(|w| w.parse().ok()),
            gtk_file: GTK_FILES.iter().find_map(|f| ini(f, "Settings", "gtk-double-click-time")),
            kde: ini("kdeglobals", "KDE", "DoubleClickInterval"),
        }
    }

    /// The one most apps of this desktop use.
    pub fn main(&self, desktop: &str) -> i64 {
        let order = match desktop {
            "KDE Plasma" => [self.kde, self.gtk_file, None],
            "X11" => [self.gtk_file, self.desktop, self.kde],
            _ => [self.desktop, self.gtk_file, None],
        };
        order.into_iter().flatten().next().unwrap_or(400)
    }

    /// "GTK apps and Firefox: 400 ms. Qt and KDE apps: 100 ms."
    pub fn describe(&self, desktop: &str) -> String {
        let say = |who: &str, ms: Option<i64>| ms.map(|v| format!("{who}: {v} ms."));
        let (gtk, old) = match desktop {
            "KDE Plasma" => (say("GTK apps", self.gtk_file), None),
            "GNOME" => (say("GTK apps and Firefox", self.desktop), None),
            "X11" => (say("GTK apps and Firefox", self.gtk_file.or(self.desktop)), None),
            _ => (say("GTK apps and Firefox", self.desktop), say("GTK apps through XWayland", self.gtk_file)),
        };
        let kde = if desktop == "GNOME" { None } else { say("Qt and KDE apps", self.kde) };
        [gtk, old, kde].into_iter().flatten().collect::<Vec<_>>().join(" ")
    }
}

/// `[section]` on this line?
fn header(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

fn key_of(line: &str) -> Option<&str> {
    let l = line.trim();
    if l.starts_with(['#', ';']) {
        return None;
    }
    Some(l.split_once('=')?.0.trim_end())
}

pub fn read_ini(text: &str, section: &str, key: &str) -> Option<i64> {
    let mut inside = false;
    let mut found = None;
    for l in text.lines() {
        if let Some(h) = header(l) {
            inside = h == section;
        } else if inside && key_of(l) == Some(key) {
            found = l.split_once('=')?.1.trim().parse().ok();
        }
    }
    found
}

/// Change or add one key and leave every other line, comments included, as it was.
pub fn write_ini(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let new = format!("{key}={value}");
    let Some(start) = lines.iter().position(|l| header(l) == Some(section)) else {
        if lines.last().is_some_and(|l| !l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.extend([format!("[{section}]"), new]);
        return lines.join("\n") + "\n";
    };
    let end = lines[start + 1..].iter().position(|l| header(l).is_some()).map_or(lines.len(), |i| start + 1 + i);
    match (start + 1..end).find(|&i| key_of(&lines[i]) == Some(key)) {
        Some(i) => lines[i] = new,
        None => {
            // after the section's last real line, before the blank ones
            let at = (start..end).rev().find(|&i| !lines[i].trim().is_empty()).unwrap_or(start);
            lines.insert(at + 1, new);
        }
    }
    lines.join("\n") + "\n"
}

pub fn get(ctx: &Ctx, desktop: &str) -> i64 {
    InUse::read(ctx).main(desktop)
}

fn put(path: &Path, section: &str, key: &str, ms: i64) -> Result<(), String> {
    let say = |e: std::io::Error| format!("Couldn't change {}: {e}", path.display());
    let old = match std::fs::read_to_string(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(say(e)),
        old => old.unwrap_or_default(),
    };
    write_atomic(path, &write_ini(&old, section, key, &ms.to_string())).map_err(say)
}

pub fn set(ctx: &Ctx, backend: &dyn Backend, ms: i64) -> Result<(), String> {
    let ms = ms.clamp(100, 2000);
    let desktop = backend.name();
    if desktop != "KDE Plasma" {
        // not every system has GNOME's settings, but GTK uses them wherever they are
        let there = desktop == "GNOME"
            || ctx.run(&["gsettings", "writable", SCHEMA, "double-click"]).is_some_and(|o| o.trim() == "true");
        if there {
            let cmd = ["gsettings", "set", SCHEMA, "double-click", &ms.to_string()];
            match ctx.host.exec(&cmd, Duration::from_secs(5)) {
                Some(Output { code: 0, .. }) => {}
                Some(o) if !o.err.trim().is_empty() => return Err(o.err.trim().into()),
                _ => return Err("gsettings failed".into()),
            }
        }
    }
    if desktop == "GNOME" {
        return Ok(());
    }
    let conf = ctx.host_conf();
    put(&conf.join("kdeglobals"), "KDE", "DoubleClickInterval", ms)?;
    // tell running KDE apps
    let signal = "org.kde.KGlobalSettings.notifyChange";
    ctx.run(&["dbus-send", "--session", "--type=signal", "/KGlobalSettings", signal, "int32:3", "int32:0"]);
    if desktop == "KDE Plasma" {
        return Ok(());
    }
    GTK_FILES.iter().try_for_each(|f| put(&conf.join(f), "Settings", "gtk-double-click-time", ms))
}
