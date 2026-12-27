//! Export and import of every setting as one `.clickwell.json` file.

use crate::Res;
use crate::ctx::Ctx;
use crate::pyjson::{self, Map};
use crate::remap::py_repr;
use crate::settings::{update, write_atomic};
use crate::{VERSION, backends, settings, units};
use serde_json::{Value, json};
use std::path::Path;

const FORMAT: &str = "clickwell-settings";

/// Every *.json Clickwell owns, by its name inside the settings folder. Not what a mouse was last sent:
/// that is true only here.
pub fn export_data(ctx: &Ctx) -> Value {
    let mut files = Map::new();
    for sub in ["", "profiles/"] {
        let Ok(rd) = std::fs::read_dir(ctx.dir().join(sub)) else { continue };
        let mut names: Vec<_> = rd.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        for n in names.iter().filter(|n| n.ends_with(".json") && *n != crate::glorious::FILE) {
            let text = std::fs::read_to_string(ctx.dir().join(sub).join(n)).unwrap_or_default();
            if let Ok(v) = serde_json::from_str(&text) {
                files.insert(format!("{sub}{n}"), v);
            }
        }
    }
    json!({"format": FORMAT, "version": 1, "clickwell": VERSION, "files": files})
}

/// The names of the exported files.
pub fn export_file(ctx: &Ctx, path: &Path) -> Res<Vec<String>> {
    let data = export_data(ctx);
    std::fs::write(path, pyjson::dumps_pretty(&data)).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = data["files"].as_object().into_iter().flatten().map(|f| f.0.clone()).collect();
    names.sort();
    Ok(names)
}

fn name_ok(name: &str) -> bool {
    let file = name.strip_prefix("profiles/").unwrap_or(name);
    let ok = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
    file.len() > 5 && file.ends_with(".json") && file.chars().all(ok)
}

/// The files inside, or what's wrong with them.
pub fn validate(data: &Value) -> Res<Map> {
    if data["format"] != FORMAT {
        return Err("not a Clickwell settings file".into());
    }
    if data["version"].as_i64().is_none_or(|v| v > 1) {
        return Err("made by a newer Clickwell".into());
    }
    let files = data["files"].as_object().ok_or("no settings inside")?;
    for (name, val) in files {
        if !name_ok(name) {
            return Err(format!("bad file name {}", py_repr(name)));
        }
        if !val.is_object() && !val.is_array() {
            return Err(format!("{name} is not a settings object"));
        }
    }
    let good = |st: &Value| st.as_object().is_some_and(|m| m.values().all(Value::is_object));
    if files.get("settings.json").is_some_and(|s| !good(s)) {
        return Err("settings.json must map each mouse to its settings".into());
    }
    Ok(files.clone())
}

pub fn load_file(path: &Path) -> Res<Map> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    validate(&serde_json::from_str(&text).map_err(|e| format!("not valid JSON ({e})"))?)
}

pub fn summary(files: &Map) -> String {
    let mice = files.get("settings.json").and_then(Value::as_object).map_or(0, Map::len);
    let mut names: Vec<_> = files.keys().map(String::as_str).collect();
    names.sort_unstable();
    let entries = if mice == 1 { "entry" } else { "entries" };
    format!("{} file(s), settings for {mice} mouse {entries}: {}", files.len(), names.join(", "))
}

/// Per mouse: what's in the import wins, everything else is kept.
pub fn merge(old: &Value, new: &Value) -> Value {
    let (Some(old), Some(new_map)) = (old.as_object(), new.as_object()) else { return new.clone() };
    let mut out = old.clone();
    for (k, v) in new_map {
        match (out.get_mut(k).and_then(Value::as_object_mut), v.as_object()) {
            (Some(have), Some(add)) => update(have, add),
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

pub fn import_files(ctx: &Ctx, files: &Map) -> Res<()> {
    for (name, val) in files {
        let p = ctx.dir().join(name);
        let old = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok());
        let v = old.map_or_else(|| val.clone(), |o: Value| merge(&o, val));
        write_atomic(&p, &pyjson::dumps_pretty(&v)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Send imported settings to the desktop and the click filter.
pub fn apply_now(ctx: &Ctx) -> Res<()> {
    let state = settings::load(ctx);
    let done = if state.is_empty() { Ok(()) } else { backends::detect(ctx).apply(ctx, &state) };
    units::apply_filter(ctx, &state).and(done)
}
