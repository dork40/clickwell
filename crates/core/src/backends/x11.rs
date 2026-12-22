use super::{Backend, Values};
use crate::ctx::Ctx;
use crate::pyjson::Map;
use crate::settings::{merged, write_atomic};

/// Any X11 desktop with the libinput driver, through xinput.
pub struct X11;

pub fn props(s: &Map) -> Vec<(&'static str, Vec<String>)> {
    let v = Values::of(s);
    let b = |x: bool| vec![String::from(if x { "1" } else { "0" })];
    let profile = if v.flat() { ["0", "1", "0"] } else { ["1", "0", "0"] };
    vec![
        ("libinput Accel Speed", vec![format!("{:.3}", v.speed)]),
        ("libinput Accel Profile Enabled", profile.map(String::from).to_vec()),
        ("libinput Natural Scrolling Enabled", b(v.natural)),
        ("libinput Left Handed Enabled", b(v.left)),
        ("libinput Middle Emulation Enabled", b(v.middle)),
        ("libinput Scrolling Pixel Distance", vec![format!("{}", (15.0 / v.scroll).round_ties_even() as i64)]),
    ]
}

impl Backend for X11 {
    fn name(&self) -> &'static str {
        "X11"
    }
    fn note(&self) -> &'static str {
        "Settings are re-applied each login by Clickwell's autostart entry."
    }

    fn mice(&self, ctx: &Ctx) -> Vec<String> {
        let out = ctx.run(&["xinput", "list", "--name-only"]).unwrap_or_default();
        let names = out.lines().map(str::trim).filter(|l| !l.is_empty());
        names
            .filter(|n| {
                let p = ctx.run(&["xinput", "list-props", n]).unwrap_or_default();
                p.contains("libinput Accel Speed") && !p.contains("Tapping Enabled")
            })
            .map(str::to_owned)
            .collect()
    }

    fn apply(&self, ctx: &Ctx, state: &Map) -> Result<(), String> {
        for name in self.mice(ctx) {
            for (prop, vals) in props(&merged(state, &name)) {
                let mut cmd = vec!["xinput", "set-prop", &name, prop];
                cmd.extend(vals.iter().map(String::as_str));
                ctx.run(&cmd);
            }
        }
        let file = ctx.host_conf().join(format!("autostart/{}-apply.desktop", crate::BIN));
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=Clickwell (apply mouse settings)\n\
             Exec={} --apply\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
            crate::BIN
        );
        write_atomic(&file, &text).map_err(|e| format!("Couldn't add the autostart entry: {e}"))
    }
}
