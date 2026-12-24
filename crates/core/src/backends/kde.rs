use super::{Backend, Values};
use crate::ctx::Ctx;
use crate::pyjson::Map;
use crate::settings::merged;

/// KDE Plasma on Wayland: live through KWin's D-Bus, kept in kcminputrc.
pub struct Kde;

const BUS: &str = "org.kde.KWin";
const IFACE: &str = "org.kde.KWin.InputDevice";
const PROPS: &str = "org.freedesktop.DBus.Properties";

struct Dev {
    name: String,
    path: String,
    vendor: String,
    product: String,
}

pub fn props(s: &Map) -> [(&'static str, String); 7] {
    let v = Values::of(s);
    [
        ("pointerAcceleration", format!("{:.3}", v.speed)),
        ("pointerAccelerationProfileFlat", v.flat().to_string()),
        ("pointerAccelerationProfileAdaptive", (!v.flat()).to_string()),
        ("naturalScroll", v.natural.to_string()),
        ("leftHanded", v.left.to_string()),
        ("middleEmulation", v.middle.to_string()),
        ("scrollFactor", format!("{:.2}", v.scroll)),
    ]
}

fn qdbus(ctx: &Ctx) -> Option<String> {
    let p = ctx.host.which("qdbus6").or_else(|| ctx.host.which("qdbus"))?;
    Some(p.to_string_lossy().into_owned())
}

fn devices(ctx: &Ctx, q: &str) -> Vec<Dev> {
    let root = "/org/kde/KWin/InputDevice";
    let out = ctx.run(&[q, BUS, root]).unwrap_or_default();
    let mut found: Vec<Dev> = vec![];
    for path in out.split_whitespace() {
        let Some(n) = path.strip_prefix(root).and_then(|p| p.strip_prefix("/event")) else { continue };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let get = |p: &str| {
            ctx.run(&[q, BUS, path, &format!("{PROPS}.Get"), IFACE, p]).unwrap_or_default().trim().to_owned()
        };
        if get("pointer") == "true" && get("touchpad") != "true" {
            let (vendor, product, name) = (get("vendor"), get("product"), get("name"));
            let d = Dev { name, path: path.into(), vendor, product };
            match found.iter_mut().find(|x| x.name == d.name) {
                Some(x) => *x = d,
                None => found.push(d),
            }
        }
    }
    found
}

impl Backend for Kde {
    fn name(&self) -> &'static str {
        "KDE Plasma"
    }

    fn mice(&self, ctx: &Ctx) -> Vec<String> {
        qdbus(ctx).map(|q| devices(ctx, &q).into_iter().map(|d| d.name).collect()).unwrap_or_default()
    }

    fn apply(&self, ctx: &Ctx, state: &Map) -> Result<(), String> {
        let Some(q) = qdbus(ctx) else {
            return Err("Plasma's qdbus tool is missing (package qt6-tools)".into());
        };
        for d in devices(ctx, &q) {
            let p = props(&merged(state, &d.name));
            for (prop, val) in &p {
                ctx.run(&[&q, BUS, &d.path, &format!("{PROPS}.Set"), IFACE, prop, val]);
            }
            let val = |k: &str| p.iter().find(|x| x.0 == k).map_or("", |x| x.1.as_str());
            let profile = if val("pointerAccelerationProfileFlat") == "true" { "1" } else { "2" };
            for (key, v) in [
                ("PointerAcceleration", val("pointerAcceleration")),
                ("PointerAccelerationProfile", profile),
                ("NaturalScroll", val("naturalScroll")),
                ("LeftHanded", val("leftHanded")),
                ("MiddleButtonEmulation", val("middleEmulation")),
                ("ScrollFactor", val("scrollFactor")),
            ] {
                ctx.run(&[
                    "kwriteconfig6",
                    "--file",
                    "kcminputrc",
                    "--group",
                    "Libinput",
                    "--group",
                    &d.vendor,
                    "--group",
                    &d.product,
                    "--group",
                    &d.name,
                    "--key",
                    key,
                    v,
                ]);
            }
        }
        Ok(())
    }
}
