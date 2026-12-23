//! profiles.json: named sets of mouse settings that switch with the app in focus.
//!
//! ```text
//! {"profiles": {"Gaming": {"classes": ["cs2"], "settings": {"speed": 0.0, "accel": "flat", "dpi": 1600}}},
//!  "manual": "Gaming"|null,   forced on by the quick toggle, beats app matching
//!  "base_dpi": 800}           DPI to go back to when no profile sets one
//! ```
//! A profile only overrides the keys it has.

use crate::backends::Backend;
use crate::ctx::Ctx;
use crate::devices::{Device, Light};
use crate::pyjson::{self, Map, int, text};
use crate::settings::{self, ALL, entry_mut, read_map, update, write_atomic};
use serde_json::{Value, json};
use std::path::PathBuf;

pub const GAMING: &str = "Gaming";

pub fn path(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("profiles.json")
}

/// The whole file; unknown keys are kept.
#[derive(Debug, Clone, PartialEq)]
pub struct Profiles(pub Map);

impl Profiles {
    pub fn from_map(mut m: Map) -> Self {
        if !m.get("profiles").is_some_and(Value::is_object) {
            m.insert("profiles".into(), json!({}));
        }
        m.entry("manual").or_insert(Value::Null);
        Profiles(m)
    }

    pub fn load(ctx: &Ctx) -> Self {
        Self::from_map(read_map(&path(ctx)).unwrap_or_default())
    }

    pub fn save(&self, ctx: &Ctx) -> std::io::Result<()> {
        write_atomic(&path(ctx), &pyjson::dumps_pretty(&Value::Object(self.0.clone())))
    }

    pub fn list(&self) -> &Map {
        self.0["profiles"].as_object().expect("from_map made it an object")
    }

    fn list_mut(&mut self) -> &mut Map {
        entry_mut(&mut self.0, "profiles")
    }

    pub fn manual(&self) -> Option<&str> {
        self.0["manual"].as_str()
    }

    pub fn settings(&self, name: &str) -> Map {
        self.list().get(name).and_then(|p| p["settings"].as_object()).cloned().unwrap_or_default()
    }

    pub fn settings_mut(&mut self, name: &str) -> &mut Map {
        entry_mut(entry_mut(self.list_mut(), name), "settings")
    }

    pub fn classes(&self, name: &str) -> Vec<String> {
        let l = self.list().get(name).and_then(|p| p["classes"].as_array());
        l.into_iter().flatten().filter_map(|c| Some(c.as_str()?.to_owned())).collect()
    }

    /// The first profile that lists this window class, ignoring case.
    pub fn matching(&self, class: &str) -> Option<&str> {
        let c = class.trim().to_lowercase();
        let hit = |n: &&String| self.classes(n).iter().any(|x| x.trim().to_lowercase() == c);
        self.list().keys().filter(|_| !c.is_empty()).find(hit).map(String::as_str)
    }

    /// The quick toggle wins, then the app's profile, then none.
    pub fn choose(&self, class: &str) -> Option<&str> {
        self.manual().filter(|m| self.list().contains_key(*m)).or_else(|| self.matching(class))
    }

    pub fn add(&mut self, name: &str, settings: Value) -> bool {
        let name = name.trim();
        if name.is_empty() || self.list().contains_key(name) {
            return false;
        }
        self.list_mut().insert(name.into(), json!({"classes": [], "settings": settings}));
        true
    }

    /// Keeps the profile's place in the list.
    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty() || !self.list().contains_key(old) || (new != old && self.list().contains_key(new)) {
            return false;
        }
        let all = std::mem::take(self.list_mut());
        let renamed = all.into_iter().map(|(k, v)| (if k == old { new.to_owned() } else { k }, v));
        *self.list_mut() = renamed.collect();
        if self.manual() == Some(old) {
            self.0["manual"] = new.into();
        }
        true
    }

    pub fn delete(&mut self, name: &str) {
        self.list_mut().shift_remove(name);
        if self.manual() == Some(name) {
            self.0["manual"] = Value::Null;
        }
    }

    pub fn set_classes<'a>(&mut self, name: &str, classes: impl IntoIterator<Item = &'a str>) {
        let mut out: Vec<String> = vec![];
        for c in classes.into_iter().map(str::trim) {
            if !c.is_empty() && !out.iter().any(|o| o.to_lowercase() == c.to_lowercase()) {
                out.push(c.into());
            }
        }
        entry_mut(self.list_mut(), name).insert("classes".into(), out.into());
    }

    pub fn status(&self, name: &str) -> bool {
        self.manual() == Some(name)
    }

    /// Flip a quick profile. "Gaming" is made on first use. None if there's no such profile.
    pub fn toggle(&mut self, name: &str) -> Option<bool> {
        if !self.list().contains_key(name) {
            if name != GAMING {
                return None;
            }
            let v = json!({"classes": [], "settings": {"speed": 0.0, "accel": "flat", "scroll": 1.0}});
            self.list_mut().insert(name.into(), v);
        }
        let on = !self.status(name);
        self.0["manual"] = if on { name.into() } else { Value::Null };
        Some(on)
    }
}

/// settings.json with the profile's pointer settings laid over every mouse.
pub fn effective(state: &Map, p: &Profiles, name: Option<&str>) -> Map {
    let mut out = state.clone();
    let Some(name) = name.filter(|n| p.list().contains_key(*n)) else { return out };
    let known = settings::defaults();
    let over: Map = p.settings(name).into_iter().filter(|(k, _)| known.contains_key(k)).collect();
    entry_mut(&mut out, ALL);
    for (_, v) in out.iter_mut() {
        if let Some(m) = v.as_object_mut() {
            update(m, &over);
        }
    }
    out
}

/// Applies a profile, or the plain settings, once; repeats are skipped.
pub struct Applier {
    backend: Box<dyn Backend>,
    applied: Option<Option<String>>,
    /// The colour of the profile that is on. It is only shown, never stored in the mouse.
    pub light: Option<Light>,
}

impl Applier {
    pub fn new(backend: Box<dyn Backend>) -> Self {
        Applier { backend, applied: None, light: None }
    }

    /// `dev` is asked for only when the profile needs the mouse itself (DPI, lighting).
    pub fn apply<'d>(
        &mut self,
        ctx: &Ctx,
        name: Option<&str>,
        force: bool,
        dev: impl FnOnce() -> Option<&'d mut (dyn Device + 'static)>,
    ) -> Result<(), String> {
        let name = name.map(str::to_owned);
        if self.applied.as_ref() == Some(&name) && !force {
            return Ok(());
        }
        let mut p = Profiles::load(ctx);
        let done = self.backend.apply(ctx, &effective(&settings::load(ctx), &p, name.as_deref()));
        let own = name.as_deref().map(|n| p.settings(n)).unwrap_or_default();
        self.applied = Some(name);
        let want = [own.get("dpi"), p.0.get("base_dpi")].into_iter().map(int).find(|d| *d > 0);
        let light = own.get("light").and_then(Value::as_object).map(as_light);
        self.light = light.clone();
        if want.is_none() && light.is_none() {
            return done;
        }
        if let Some(dev) = dev()
            && let Err(e) = hardware(ctx, &mut p, dev, int(own.get("dpi")) > 0, want, light)
        {
            println!("clickwell: hardware profile failed: {e}"); // best effort
        }
        done
    }
}

fn hardware(
    ctx: &Ctx,
    p: &mut Profiles,
    dev: &mut dyn Device,
    own_dpi: bool,
    want: Option<i64>,
    light: Option<Light>,
) -> Result<(), String> {
    let caps = dev.info().caps;
    if let Some(want) = want.filter(|_| caps.dpi) {
        if own_dpi
            && int(p.0.get("base_dpi")) == 0
            && let Some(cur) = dev.dpi()
        {
            p.0.insert("base_dpi".into(), cur.into()); // remember what to go back to
            p.save(ctx).map_err(|e| e.to_string())?;
        }
        dev.set_dpi(want as u32)?;
    }
    // a HyperX gets it from the background service, while nobody uses the mouse
    if let Some(l) = light.filter(|_| caps.lighting && !dev.info().native()) {
        dev.set_light(&l, false)?;
    }
    Ok(())
}

fn as_light(l: &Map) -> Light {
    let c = |i: usize| l.get("rgb").and_then(|v| v[i].as_u64()).map_or(255, |v| v.min(255) as u8);
    let brightness = l.get("brightness").map_or(100, |b| int(Some(b)));
    let effect = Some(text(l.get("effect")).to_owned()).filter(|e| !e.is_empty());
    Light { rgb: (c(0), c(1), c(2)), brightness, effect, on: true }
}
