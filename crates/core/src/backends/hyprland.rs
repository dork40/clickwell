use super::{Backend, Values, persist};
use crate::ctx::Ctx;
use crate::pyjson::{Map, float_repr, num, quote, round, text, truthy};
use crate::settings::{self, ALL, merged};
use serde_json::Value;

/// Hyprland, with either its Lua or its classic config.
pub struct Hyprland {
    lua: bool,
}

/// A number as the Python version writes it: "1" at the end of its range, "0.5" inside it.
fn number(v: f64, digits: usize, ends: &[f64]) -> String {
    if ends.contains(&v) { format!("{v}") } else { float_repr(round(v, digits)) }
}

/// Field and value pairs; the global `input` block has no middle-button emulation.
fn fields(s: &Map, device: bool) -> Vec<(&'static str, String)> {
    let v = Values::of(s);
    let mut f = vec![
        ("sensitivity", number(v.speed, 3, &[-1.0, 1.0])),
        ("accel_profile", quote(v.accel)),
        ("natural_scroll", v.natural.to_string()),
        ("left_handed", v.left.to_string()),
    ];
    if device {
        f.push(("middle_button_emulation", v.middle.to_string()));
    }
    f.push(("scroll_factor", number(v.scroll, 2, &[3.0])));
    f
}

fn lua_body(s: &Map, device: bool) -> String {
    let f: Vec<_> = fields(s, device).iter().map(|(k, v)| format!("{k} = {v}")).collect();
    f.join(", ")
}

pub fn lua_text(state: &Map, mice: &[String]) -> String {
    let mut t = String::from("-- written by Clickwell (mouse settings). Edit in the app, not here.\n");
    t += &format!("hl.config({{ input = {{ {} }} }})\n", lua_body(&merged(state, ALL), false));
    for dev in mice.iter().filter(|d| state.contains_key(*d)) {
        t += &format!("hl.device({{ name = {}, {} }})\n", quote(dev), lua_body(&merged(state, dev), true));
    }
    t
}

pub fn conf_text(state: &Map, mice: &[String]) -> String {
    let mut t = String::from("# written by Clickwell (mouse settings). Edit in the app, not here.\n");
    let block =
        |s: &Map, device| -> String { fields(s, device).iter().map(|(k, v)| format!("    {k} = {v}\n")).collect() };
    t += &format!("input {{\n{}}}\n", block(&merged(state, ALL), false));
    for dev in mice.iter().filter(|d| state.contains_key(*d)) {
        t += &format!("device {{\n    name = {dev}\n{}}}\n", block(&merged(state, dev), true));
    }
    t
}

impl Hyprland {
    pub fn new(ctx: &Ctx) -> Self {
        Hyprland { lua: ctx.host_conf().join("hypr/hyprland.lua").exists() }
    }
}

impl Backend for Hyprland {
    fn name(&self) -> &'static str {
        "Hyprland"
    }

    fn mice(&self, ctx: &Ctx) -> Vec<String> {
        let out = ctx.run(&["hyprctl", "devices", "-j"]).unwrap_or_default();
        let v: Value = serde_json::from_str(&out).unwrap_or_default();
        let not = ["consumer-control", "system-control", "keyboard", "touchpad"];
        let names = v["mice"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str());
        names.filter(|n| !not.iter().any(|x| n.contains(x))).map(str::to_owned).collect()
    }

    fn current(&self, ctx: &Ctx) -> Map {
        let opt = |name: &str| -> Map {
            let out = ctx.run(&["hyprctl", "getoption", name, "-j"]).unwrap_or_default();
            crate::pyjson::parse_map(&out).unwrap_or_default()
        };
        let mut s = settings::defaults();
        s.insert("speed".into(), num(opt("input:sensitivity").get("float"), 0.0).into());
        let flat = text(opt("input:accel_profile").get("str")).trim() == "flat";
        s.insert("accel".into(), if flat { "flat" } else { "adaptive" }.into());
        for (key, name) in [("natural", "input:natural_scroll"), ("left_handed", "input:left_handed")] {
            let o = opt(name);
            s.insert(key.into(), truthy(o.get("bool").or(o.get("int"))).into());
        }
        let f = num(opt("input:scroll_factor").get("float"), 1.0);
        s.insert("scroll".into(), if f == 0.0 { 1.0 } else { f }.into());
        s
    }

    fn apply(&self, ctx: &Ctx, state: &Map) -> Result<(), String> {
        let (mice, dir) = (self.mice(ctx), ctx.host_conf().join("hypr"));
        if self.lua {
            let text = lua_text(state, &mice);
            let hook = r#"pcall(dofile, os.getenv("HOME") .. "/.config/hypr/clickwell.lua") -- clickwell"#;
            persist(&dir.join("clickwell.lua"), &text, &dir.join("hyprland.lua"), hook)?;
            for stmt in text.lines().skip(1) {
                let out = ctx.run(&["hyprctl", "eval", stmt]).unwrap_or_default();
                if !matches!(out.trim(), "ok" | "") {
                    return Err("Hyprland refused a setting".into());
                }
            }
        } else {
            let hook = "source = ~/.config/hypr/clickwell.conf # clickwell";
            persist(&dir.join("clickwell.conf"), &conf_text(state, &mice), &dir.join("hyprland.conf"), hook)?;
            ctx.run(&["hyprctl", "reload"]);
        }
        Ok(())
    }
}
