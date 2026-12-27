//! Charge of wireless mice and keyboards, from the kernel and UPower, without duplicates.

use crate::ctx::Ctx;
use crate::glorious;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub name: String,
    pub percent: i64,
    pub status: String,
    pub kind: &'static str,
    pub source: &'static str,
    pub id: String,
    /// "critical", "low", "normal" or "charging"
    pub level: &'static str,
}

impl Battery {
    fn new(name: String, percent: i64, status: &str, kind: &'static str, source: &'static str, id: String) -> Self {
        let level = match percent {
            _ if status == "Charging" => "charging",
            ..11 => "critical",
            11..21 => "low",
            _ => "normal",
        };
        Battery { name, percent, status: status.into(), kind, source, id, level }
    }

    pub fn json(&self) -> Value {
        json!({"name": self.name, "percent": self.percent, "status": self.status, "kind": self.kind,
               "source": self.source, "id": self.id, "level": self.level})
    }

    pub fn line(&self) -> String {
        format!("{}: {}% ({})", self.name, self.percent, self.status)
    }

    pub fn icon(&self) -> String {
        let step = ((self.percent + 5) / 10 * 10).min(100);
        format!("battery-level-{step}{}-symbolic", if self.status == "Charging" { "-charging" } else { "" })
    }
}

pub fn from_sysfs(dir: &Path) -> Vec<Battery> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut dirs: Vec<_> = rd.filter_map(|e| Some(e.ok()?.path())).collect();
    dirs.sort();
    let one = |d: &Path| {
        let read = |f: &str| Some(std::fs::read_to_string(d.join(f)).ok()?.trim().to_owned());
        if read("scope")? != "Device" {
            return None; // laptop batteries and AC adapters
        }
        let pct = read("capacity").and_then(|c| c.parse().ok()).or_else(|| {
            Some(match read("capacity_level")?.as_str() {
                "Critical" => 5,
                "Low" => 15,
                "Normal" => 60,
                "High" => 85,
                "Full" => 100,
                _ => return None,
            })
        })?;
        let id = d.file_name()?.to_string_lossy().into_owned();
        let name = read("model_name").filter(|n| !n.is_empty()).unwrap_or_else(|| id.clone());
        let kind = if name.to_lowercase().contains("keyboard") { "keyboard" } else { "mouse" };
        let status = read("status").filter(|s| !s.is_empty()).unwrap_or_else(|| "Unknown".into());
        Some(Battery::new(name, pct.clamp(0, 100), &status, kind, "kernel", id))
    };
    dirs.iter().filter_map(|d| one(d)).collect()
}

/// The UPower properties we look at.
#[derive(Debug, Clone, Default)]
pub struct UpowerDevice {
    pub path: String,
    pub kind: u32,
    pub present: bool,
    pub model: String,
    pub native_path: String,
    pub percentage: f64,
    pub state: u32,
}

pub fn from_upower(devs: Vec<UpowerDevice>) -> Vec<Battery> {
    let one = |d: UpowerDevice| {
        let kind = match d.kind {
            5 => "mouse",
            6 => "keyboard",
            _ => return None,
        };
        let status = match d.state {
            1 => "Charging",
            2 | 6 => "Discharging",
            3 => "Empty",
            4 => "Full",
            5 => "Not charging",
            _ => "Unknown",
        };
        let last = d.path.rsplit('/').next().unwrap_or_default().to_owned();
        let name = [&d.model, &d.native_path, &last].into_iter().find(|s| !s.is_empty()).cloned()?;
        let id = if d.native_path.is_empty() { d.path } else { d.native_path };
        let pct = d.percentage.round_ties_even() as i64;
        d.present.then(|| Battery::new(name, pct, status, kind, "upower", id))
    };
    devs.into_iter().filter_map(one).collect()
}

fn upower() -> zbus::Result<Vec<UpowerDevice>> {
    const BUS: &str = "org.freedesktop.UPower";
    zbus::block_on(async {
        let b = zbus::connection::Builder::system().method_timeout(Duration::from_secs(2));
        let conn = b.build().await?;
        let m = conn.call_method(Some(BUS), "/org/freedesktop/UPower", Some(BUS), "EnumerateDevices", &()).await?;
        let paths: Vec<zbus::OwnedObjectPath> = m.body().deserialize()?;
        let mut out = vec![];
        for path in paths {
            let props = "org.freedesktop.DBus.Properties";
            let iface = "org.freedesktop.UPower.Device";
            let m = conn.call_method(Some(BUS), &path, Some(props), "GetAll", &(iface)).await?;
            let p: HashMap<String, zbus::OwnedVariant> = m.body().deserialize()?;
            let num = |k: &str| p.get(k).and_then(|v| u32::try_from(&**v).ok()).unwrap_or(0);
            let text = |k: &str| p.get(k).and_then(|v| <&str>::try_from(&**v).ok()).unwrap_or("").to_owned();
            out.push(UpowerDevice {
                path: path.to_string(),
                kind: num("Type"),
                present: p.get("IsPresent").and_then(|v| bool::try_from(&**v).ok()).unwrap_or(true),
                model: text("Model"),
                native_path: text("NativePath"),
                percentage: p.get("Percentage").and_then(|v| f64::try_from(&**v).ok()).unwrap_or(0.0),
                state: num("State"),
            });
        }
        Ok(out)
    })
}

/// UPower repeats the kernel's entries: the first source wins.
pub fn unique(all: Vec<Battery>) -> Vec<Battery> {
    let (mut seen, mut out) = (vec![], vec![]);
    for b in all {
        let keys = [b.name.to_lowercase(), b.id.clone()];
        if !keys.iter().any(|k| seen.contains(k)) {
            seen.extend(keys);
            out.push(b);
        }
    }
    out
}

pub fn levels(ctx: &Ctx) -> Vec<Battery> {
    let dir = match ctx.var("CLICKWELL_POWER_SUPPLY") {
        "" => ctx.root.join("sys/class/power_supply"),
        d => d.into(),
    };
    let mut all = from_sysfs(&dir);
    if let Some(p) = glorious::battery(ctx) {
        let id = "glorious-i2".into();
        all.push(Battery::new(glorious::NAME.into(), p.into(), "Discharging", "mouse", "receiver", id));
    }
    all.extend(from_upower(upower().unwrap_or_default())); // no UPower: fine
    unique(all)
}

/// The battery belonging to a device called `name`.
pub fn matching<'a>(bats: &'a [Battery], name: &str) -> Option<&'a Battery> {
    let n = name.to_lowercase();
    bats.iter().filter(|_| !n.is_empty()).find(|b| {
        let b = b.name.to_lowercase();
        n.contains(&b) || b.contains(&n)
    })
}

/// Output of `--battery --waybar`.
pub fn waybar(bats: &[Battery]) -> Value {
    let mice = bats.iter().filter(|b| b.kind == "mouse").min_by_key(|b| b.percent);
    let Some(worst) = mice.or_else(|| bats.iter().min_by_key(|b| b.percent)) else {
        return json!({"text": "", "tooltip": "No wireless mouse battery found", "class": "none"});
    };
    let tip: Vec<_> = bats.iter().map(Battery::line).collect();
    json!({"text": format!("\u{1F5B1} {}%", worst.percent), "tooltip": tip.join("\n"),
           "class": worst.level, "percentage": worst.percent})
}
