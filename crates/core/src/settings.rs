//! settings.json: `{"*": {...}, "<mouse>": {...}}`, where "*" is every mouse.
//!
//! ```text
//! speed -1..1, accel "flat"|"adaptive", natural, left_handed, middle_emu, scroll 0.1..3,
//! debounce_ms, debounce_kept and butterfly (see clickmode.rs), click_lock_ms, remap {"BTN_SIDE": {"type": ...}}
//! ```

use crate::ctx::Ctx;
use crate::pyjson::{self, Map};
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};

pub const ALL: &str = "*";

pub fn defaults() -> Map {
    let v = json!({"speed": 0.0, "accel": "adaptive", "natural": false, "left_handed": false,
                   "middle_emu": false, "scroll": 1.0});
    v.as_object().cloned().unwrap_or_default()
}

pub fn path(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("settings.json")
}

/// Unreadable or broken file: empty, as if Clickwell had never run.
pub fn load(ctx: &Ctx) -> Map {
    read_map(&path(ctx)).unwrap_or_default()
}

pub fn save(ctx: &Ctx, state: &Map) -> io::Result<()> {
    write_atomic(&path(ctx), &pyjson::dumps_pretty(&Value::Object(state.clone())))
}

pub fn read_map(p: &Path) -> Option<Map> {
    pyjson::parse_map(&std::fs::read_to_string(p).ok()?)
}

/// Write next to the file, then rename: a crash never leaves half a file.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".clickwell-tmp");
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// One mouse's own entry.
pub fn entry<'a>(state: &'a Map, dev: &str) -> Option<&'a Map> {
    state.get(dev).and_then(Value::as_object)
}

pub fn entry_mut<'a>(state: &'a mut Map, dev: &str) -> &'a mut Map {
    let v = state.entry(dev).or_insert_with(|| json!({}));
    if !v.is_object() {
        *v = json!({});
    }
    match v {
        Value::Object(m) => m,
        _ => unreachable!("made an object just above"),
    }
}

pub fn update(into: &mut Map, from: &Map) {
    for (k, v) in from {
        into.insert(k.clone(), v.clone());
    }
}

/// Defaults, then "every mouse", then this mouse.
pub fn merged(state: &Map, dev: &str) -> Map {
    let mut s = defaults();
    for d in [Some(ALL), (dev != ALL).then_some(dev)].into_iter().flatten() {
        if let Some(m) = entry(state, d) {
            update(&mut s, m);
        }
    }
    s
}
