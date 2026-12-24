use super::{Backend, Values, persist};
use crate::ctx::Ctx;
use crate::pyjson::{Map, quote};
use crate::settings::{ALL, merged};
use serde_json::Value;

pub struct Sway;

pub fn lines(state: &Map, mice: &[String]) -> Vec<String> {
    let one = |sel: &str, s: &Map| {
        let v = Values::of(s);
        let yn = |b: bool| if b { "enabled" } else { "disabled" };
        [
            format!("input {sel} pointer_accel {:.3}", v.speed),
            format!("input {sel} accel_profile {}", v.accel),
            format!("input {sel} natural_scroll {}", yn(v.natural)),
            format!("input {sel} left_handed {}", yn(v.left)),
            format!("input {sel} middle_emulation {}", yn(v.middle)),
            format!("input {sel} scroll_factor {:.2}", v.scroll),
        ]
    };
    let mut out = one("type:pointer", &merged(state, ALL)).to_vec();
    for dev in mice.iter().filter(|d| state.contains_key(*d)) {
        out.extend(one(&quote(dev), &merged(state, dev)));
    }
    out
}

impl Backend for Sway {
    fn name(&self) -> &'static str {
        "Sway"
    }

    fn mice(&self, ctx: &Ctx) -> Vec<String> {
        let out = ctx.run(&["swaymsg", "-t", "get_inputs", "-r"]).unwrap_or_default();
        let v: Value = serde_json::from_str(&out).unwrap_or_default();
        let ids = v.as_array().into_iter().flatten().filter(|i| i["type"] == "pointer");
        ids.filter_map(|i| i["identifier"].as_str())
            .filter(|n| !n.to_lowercase().contains("touchpad"))
            .map(str::to_owned)
            .collect()
    }

    fn apply(&self, ctx: &Ctx, state: &Map) -> Result<(), String> {
        let lines = lines(state, &self.mice(ctx));
        let dir = ctx.host_conf().join("sway");
        let body = format!("# written by Clickwell\n{}\n", lines.join("\n"));
        persist(&dir.join("clickwell"), &body, &dir.join("config"), "include ~/.config/sway/clickwell # clickwell")?;
        for l in &lines {
            ctx.run(&["swaymsg", l]);
        }
        Ok(())
    }
}
