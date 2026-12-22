//! Double-click time. GNOME and Plasma have a setting; elsewhere each toolkit reads its own
//! file, so it's written for GTK (settings.ini) and Qt/KDE apps (kdeglobals).

use crate::backends::Backend;
use crate::ctx::{Ctx, Output};
use crate::settings::write_atomic;
use std::path::Path;
use std::time::Duration;

const SCHEMA: &str = "org.gnome.desktop.peripherals.mouse";
const GTK_FILES: [&str; 2] = ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"];

pub fn note(desktop: &str) -> String {
    match desktop {
        "GNOME" => "Uses GNOME's own double-click setting.".into(),
        "KDE Plasma" => "Uses Plasma's double-click interval.".into(),
        d => format!(
            "{d} has no global double-click setting. Clickwell writes it for GTK and Qt apps \
             instead (gtk settings.ini and kdeglobals); reopen apps to pick it up."
        ),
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
    if desktop == "GNOME" {
        let out = ctx.run(&["gsettings", "get", SCHEMA, "double-click"]).unwrap_or_default();
        if let Some(ms) = out.split_whitespace().last().and_then(|w| w.parse().ok()) {
            return ms;
        }
    }
    let read = |f: &str, s: &str, k: &str| {
        let text = std::fs::read_to_string(ctx.host_conf().join(f)).ok()?;
        read_ini(&text, s, k).filter(|v| *v != 0)
    };
    let kde = (desktop == "KDE Plasma").then(|| read("kdeglobals", "KDE", "DoubleClickInterval")).flatten();
    kde.or_else(|| GTK_FILES.iter().find_map(|f| read(f, "Settings", "gtk-double-click-time"))).unwrap_or(400)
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
    if desktop == "GNOME" {
        let cmd = ["gsettings", "set", SCHEMA, "double-click", &ms.to_string()];
        return match ctx.host.exec(&cmd, Duration::from_secs(5)) {
            Some(Output { code: 0, .. }) => Ok(()),
            Some(o) if !o.err.trim().is_empty() => Err(o.err.trim().into()),
            _ => Err("gsettings failed".into()),
        };
    }
    let conf = ctx.host_conf();
    put(&conf.join("kdeglobals"), "KDE", "DoubleClickInterval", ms)?;
    if desktop == "KDE Plasma" {
        // tell running KDE apps
        let signal = "org.kde.KGlobalSettings.notifyChange";
        ctx.run(&["dbus-send", "--session", "--type=signal", "/KGlobalSettings", signal, "int32:3", "int32:0"]);
        return Ok(());
    }
    GTK_FILES.iter().try_for_each(|f| put(&conf.join(f), "Settings", "gtk-double-click-time", ms))
}
