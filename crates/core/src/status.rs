//! What the click filter is doing, for the window: a small file in the runtime folder, and a lock
//! that is held for exactly as long as the filter lives.

use crate::ctx::Ctx;
use crate::delay::Added;
use crate::pyjson::{Map, int, text, truthy};
use crate::settings::{read_map, write_atomic};
use crate::units::{self, Service};
use rustix::fs::{FlockOperation, flock};
use serde_json::{Value, json};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Inside a Flatpak only this part of the runtime folder is shared between running copies.
pub fn runtime(ctx: &Ctx, name: &str) -> PathBuf {
    let dir = if ctx.flatpak { ctx.runtime.join("app").join(crate::app_id()) } else { ctx.runtime.clone() };
    dir.join(name)
}

/// Held until dropped, or until the process ends in any way.
pub struct Lock(#[allow(dead_code)] File);

fn open(path: &Path) -> Option<File> {
    File::options().create(true).truncate(false).write(true).open(path).ok()
}

impl Lock {
    pub fn take(path: &Path) -> Option<Lock> {
        let f = open(path)?;
        // `taken` may be looking at this very moment, so one refusal means nothing
        for _ in 0..10 {
            if flock(&f, FlockOperation::NonBlockingLockExclusive).is_ok() {
                return Some(Lock(f));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// Wait for it.
    pub fn wait(path: &Path) -> Option<Lock> {
        let f = open(path)?;
        flock(&f, FlockOperation::LockExclusive).ok()?;
        Some(Lock(f))
    }

    pub fn taken(path: &Path) -> bool {
        File::open(path).is_ok_and(|f| flock(&f, FlockOperation::NonBlockingLockShared).is_err())
    }
}

/// One press, for the click test.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Click {
    /// Time of day, in seconds.
    pub at: f64,
    /// How long the button had been up before it.
    pub gap_ms: Option<f64>,
    pub passed: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mouse {
    pub name: String,
    /// False while waiting for its buttons to be up.
    pub held: bool,
    pub debounce_ms: i64,
    /// Presses the switch made since the filter took the mouse.
    pub clicks: u64,
    /// Presses the desktop got.
    pub passed: u64,
    /// Presses that were bounces.
    pub stopped: u64,
    /// How long the contact was open in the last bounce.
    pub last_gap_ms: Option<f64>,
    /// How long releases wait, because the switch also opens in the middle of clicks. 0: not.
    pub hold_ms: f64,
    /// Butterfly: every press passes.
    pub every: bool,
    /// The last presses.
    pub recent: Vec<Click>,
    /// How long the filter kept what it passed on at once.
    pub added: Option<Added>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub mice: Vec<Mouse>,
    pub error: Option<String>,
}

impl Status {
    pub fn json(&self) -> Value {
        let click = |c: &Click| json!([c.at, c.gap_ms, c.passed]);
        let added = |a: &Added| json!([a.median, a.p99, a.p999, a.worst, a.reports]);
        let mice = self.mice.iter().map(|m| {
            json!({"name": m.name, "held": m.held, "debounce_ms": m.debounce_ms, "clicks": m.clicks,
                   "passed": m.passed, "stopped": m.stopped, "last_gap_ms": m.last_gap_ms, "hold_ms": m.hold_ms,
                   "every": m.every, "recent": m.recent.iter().map(click).collect::<Vec<_>>(),
                   "added_us": m.added.as_ref().map(added)})
        });
        json!({"mice": mice.collect::<Vec<_>>(), "error": self.error})
    }

    fn from_map(m: &Map) -> Status {
        let click = |c: &Value| Some(Click { at: c[0].as_f64()?, gap_ms: c[1].as_f64(), passed: c[2].as_bool()? });
        let added = |a: &Value| {
            let n = |i: usize| a[i].as_u64().map(|n| n as u32);
            Some(Added { median: n(0)?, p99: n(1)?, p999: n(2)?, worst: n(3)?, reports: n(4)? })
        };
        let mouse = |v: &Value| {
            let n = |k: &str| int(v.get(k));
            Mouse {
                name: text(v.get("name")).into(),
                held: truthy(v.get("held")),
                debounce_ms: n("debounce_ms"),
                clicks: n("clicks") as u64,
                passed: n("passed") as u64,
                stopped: n("stopped") as u64,
                last_gap_ms: v["last_gap_ms"].as_f64(),
                hold_ms: v["hold_ms"].as_f64().unwrap_or(0.0),
                every: truthy(v.get("every")),
                recent: v["recent"].as_array().into_iter().flatten().filter_map(click).collect(),
                added: v.get("added_us").and_then(added),
            }
        };
        let mice = m.get("mice").and_then(Value::as_array).into_iter().flatten().map(mouse).collect();
        Status { mice, error: m.get("error").and_then(Value::as_str).map(str::to_owned) }
    }
}

const FILE: &str = "clickwell-filter";
const LOCK: &str = "clickwell-filter.lock";

/// The filter's side.
pub struct Board {
    file: PathBuf,
    _alive: Option<Lock>,
}

impl Board {
    pub fn new(ctx: &Ctx) -> Board {
        let b = Board { file: runtime(ctx, FILE), _alive: Lock::take(&runtime(ctx, LOCK)) };
        b.show(&Status::default());
        b
    }

    pub fn show(&self, s: &Status) {
        let _ = write_atomic(&self.file, &s.json().to_string()); // only for show
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// What the running filter says; None if none runs that reads its settings by itself.
pub fn read(ctx: &Ctx) -> Option<Status> {
    Lock::taken(&runtime(ctx, LOCK))
        .then(|| read_map(&runtime(ctx, FILE)).map(|m| Status::from_map(&m)).unwrap_or_default())
}

/// Why there is no filter although one is wanted. Asks systemd, so not for the window's own thread.
pub fn why_not(ctx: &Ctx) -> String {
    match units::state(ctx, Service::Filter).as_str() {
        "active" | "activating" | "reloading" => "it hasn't answered yet".into(),
        "failed" => "it stopped with an error (journalctl --user -u ".to_owned() + &Service::Filter.unit() + ")",
        "" => "systemd didn't answer".into(),
        _ => "its background service isn't running".into(),
    }
}
