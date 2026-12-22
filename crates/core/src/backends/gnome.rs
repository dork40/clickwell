use super::{Backend, Has, Values};
use crate::ctx::Ctx;
use crate::pyjson::Map;
use crate::settings::{self, ALL, merged};

/// GNOME and its relatives, through gsettings: one setting for every mouse.
pub struct Gnome;

pub(crate) const SCHEMA: &str = "org.gnome.desktop.peripherals.mouse";

pub fn commands(s: &Map) -> Vec<[String; 3]> {
    let v = Values::of(s);
    [
        ("speed", format!("{:.3}", v.speed)),
        ("accel-profile", v.accel.to_owned()),
        ("natural-scroll", v.natural.to_string()),
        ("left-handed", v.left.to_string()),
        ("middle-click-emulation", v.middle.to_string()),
    ]
    .map(|(k, v)| [SCHEMA.to_owned(), k.to_owned(), v])
    .to_vec()
}

impl Backend for Gnome {
    fn name(&self) -> &'static str {
        "GNOME"
    }
    fn has(&self) -> Has {
        Has { pointer: true, scroll: false, per_device: false }
    }
    fn note(&self) -> &'static str {
        "GNOME applies one setting to every mouse."
    }
    fn mice(&self, _: &Ctx) -> Vec<String> {
        vec![]
    }

    fn current(&self, ctx: &Ctx) -> Map {
        let get = |k: &str| ctx.run(&["gsettings", "get", SCHEMA, k]).unwrap_or_default().trim().to_owned();
        let mut s = settings::defaults();
        s.insert("speed".into(), get("speed").parse::<f64>().unwrap_or(0.0).into());
        let flat = get("accel-profile") == "'flat'";
        s.insert("accel".into(), if flat { "flat" } else { "adaptive" }.into());
        let keys =
            [("natural", "natural-scroll"), ("left_handed", "left-handed"), ("middle_emu", "middle-click-emulation")];
        for (key, name) in keys {
            s.insert(key.into(), (get(name) == "true").into());
        }
        s
    }

    fn apply(&self, ctx: &Ctx, state: &Map) -> Result<(), String> {
        for [schema, key, val] in commands(&merged(state, ALL)) {
            ctx.run(&["gsettings", "set", &schema, &key, &val]);
        }
        Ok(())
    }
}
