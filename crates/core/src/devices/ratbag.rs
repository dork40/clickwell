//! libratbag through ratbagd's D-Bus service `org.freedesktop.ratbag1`: Logitech G, SteelSeries,
//! Roccat, some Razer, Glorious and more. Changes are written into the mouse by `Commit`.

use super::{Caps, Device, Info, Light};
use crate::Res;
use std::collections::HashMap;
use std::time::Duration;
use zbus::Variant;

const BUS: &str = "org.freedesktop.ratbag1";
const ROOT: &str = "/org/freedesktop/ratbag1";
const PROPS: &str = "org.freedesktop.DBus.Properties";

const LED_OFF: u32 = 0;
const LED_ON: u32 = 1;
const LED_NAMES: [(u32, &str); 3] = [(LED_ON, "Solid"), (2, "Colour cycle"), (3, "Breathing")];
const ACTION_BUTTON: u32 = 1;
const ACTION_SPECIAL: u32 = 2;
const BUTTON_NAMES: [(u32, &str); 5] =
    [(1, "Left click"), (2, "Right click"), (3, "Middle click"), (4, "Back"), (5, "Forward")];
/// `ratbag_button_action_special` from libratbag.h.
const SPECIALS: [(u32, &str); 9] = [
    ((1 << 30) + 1, "Wheel left"),
    ((1 << 30) + 2, "Wheel right"),
    ((1 << 30) + 3, "Wheel up"),
    ((1 << 30) + 4, "Wheel down"),
    ((1 << 30) + 6, "DPI up"),
    ((1 << 30) + 7, "DPI down"),
    ((1 << 30) + 8, "DPI cycle up"),
    ((1 << 30) + 11, "Profile cycle up"),
    ((1 << 30) + 15, "DPI shift"),
];

/// The D-Bus value types ratbagd uses.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    U(u32),
    Bool(bool),
    Text(String),
    List(Vec<Val>),
    Struct(Vec<Val>),
    Variant(Box<Val>),
}

impl Val {
    fn u32(&self) -> Option<u32> {
        match self {
            Val::U(u) => Some(*u),
            Val::Variant(v) => v.u32(),
            Val::Struct(f) => f.first()?.u32(), // (x, y) resolution
            _ => None,
        }
    }

    fn from_variant(v: &Variant) -> Option<Val> {
        let all = |l: &[Variant]| l.iter().map(Val::from_variant).collect::<Option<Vec<_>>>();
        Some(match v {
            Variant::U32(u) => Val::U(*u),
            Variant::I32(i) => Val::U(u32::try_from(*i).ok()?),
            Variant::Bool(b) => Val::Bool(*b),
            Variant::Str(s) => Val::Text(s.to_string()),
            Variant::ObjectPath(p) => Val::Text(p.to_string()),
            Variant::Array(a) => Val::List(all(a.inner())?),
            Variant::Structure(s) => Val::Struct(all(s.fields())?),
            Variant::Variant(v) => Val::Variant(Box::new(Val::from_variant(v)?)),
            _ => return None,
        })
    }

    fn to_variant(&self) -> Option<Variant<'static>> {
        Some(match self {
            Val::U(u) => Variant::U32(*u),
            Val::Bool(b) => Variant::Bool(*b),
            Val::Text(t) => Variant::from(t.clone()),
            Val::Variant(v) => Variant::Variant(Box::new(v.to_variant()?)),
            Val::Struct(f) => {
                let mut s = zbus::wire::StructureBuilder::new();
                for x in f {
                    s = s.append_field(x.to_variant()?);
                }
                Variant::Structure(s.build().ok()?)
            }
            Val::List(_) => return None, // never written
        })
    }
}

/// ratbagd, or a stand-in for tests.
pub trait Bus: Send {
    fn get(&mut self, path: &str, iface: &str, prop: &str) -> Option<Val>;
    fn set(&mut self, path: &str, iface: &str, prop: &str, v: Val) -> Res<()>;
    fn call(&mut self, path: &str, iface: &str, method: &str) -> Res<()>;
}

/// (object path, interface) to its properties; None when ratbagd didn't answer for it.
type Cache = HashMap<(String, String), Option<HashMap<String, Val>>>;

pub struct SystemBus {
    conn: zbus::Connection,
    cache: Cache,
}

impl SystemBus {
    /// The system bus, or another address in tests.
    pub fn connect(address: Option<&str>) -> zbus::Result<Self> {
        use zbus::connection::Builder;
        let b = address.map_or_else(Builder::system, Builder::address).method_timeout(Duration::from_secs(5));
        Ok(SystemBus { conn: zbus::block_on(b.build())?, cache: HashMap::new() })
    }

    fn read_all(&self, path: &str, iface: &str) -> zbus::Result<HashMap<String, Val>> {
        zbus::block_on(async {
            let m = self.conn.call_method(Some(BUS), path, Some(PROPS), "GetAll", &(iface)).await?;
            let all: HashMap<String, zbus::OwnedVariant> = m.body().deserialize()?;
            Ok(all.into_iter().filter_map(|(k, v)| Some((k, Val::from_variant(&v)?))).collect())
        })
    }
}

impl Bus for SystemBus {
    fn get(&mut self, path: &str, iface: &str, prop: &str) -> Option<Val> {
        let iface = format!("{BUS}.{iface}");
        let key = (path.to_owned(), iface);
        if !self.cache.contains_key(&key) {
            let v = self.read_all(path, &key.1).ok();
            self.cache.insert(key.clone(), v);
        }
        self.cache[&key].as_ref()?.get(prop).cloned()
    }

    fn set(&mut self, path: &str, iface: &str, prop: &str, v: Val) -> Res<()> {
        let iface = format!("{BUS}.{iface}");
        let v = v.to_variant().ok_or("unsupported value")?;
        self.cache.remove(&(path.to_owned(), iface.clone()));
        let body = (iface.as_str(), prop, v);
        zbus::block_on(self.conn.call_method(Some(BUS), path, Some(PROPS), "Set", &body))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn call(&mut self, path: &str, iface: &str, method: &str) -> Res<()> {
        let iface = format!("{BUS}.{iface}");
        zbus::block_on(self.conn.call_method(Some(BUS), path, Some(iface.as_str()), method, &()))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

pub struct RatbagMouse<B: Bus> {
    bus: B,
    path: String,
    profile: String,
    info: Info,
}

impl<B: Bus> RatbagMouse<B> {
    pub fn new(mut bus: B, path: &str) -> Self {
        let mut text = |prop| match bus.get(path, "Device", prop) {
            Some(Val::Text(t)) if !t.is_empty() => Some(t),
            _ => None,
        };
        let name = text("Name").unwrap_or_else(|| "Mouse".into());
        let id = format!("ratbag:{}", text("Model").unwrap_or_else(|| path.to_owned()));
        let info = Info { provider: "libratbag", name, id, writable: true, ..Info::default() };
        let mut m = RatbagMouse { bus, path: path.into(), profile: String::new(), info };
        let Some(profile) = m.active("Device", path, "Profiles", "Profile") else { return m };
        m.profile = profile;

        let leds = m.paths("Leds");
        let modes = leds.first().map(|l| m.numbers(l, "Led", "Modes")).unwrap_or_default();
        let named = modes.iter().filter_map(|x| LED_NAMES.iter().find(|n| n.0 == *x));
        m.info.effects = named.map(|n| n.1.to_owned()).collect();
        m.info.default_effect = m.info.effects.first().cloned().unwrap_or_default();
        m.info.caps = Caps {
            lighting: !leds.is_empty(),
            effects: m.info.effects.len() > 1,
            dpi: !m.dpi_choices().is_empty(),
            rate: m.rate_choices().len() > 1,
            buttons: m.buttons().iter().any(|b| b.1 != "none"), // all "none": can't remap
            levels: false,
        };
        m
    }

    fn list(&mut self, path: &str, iface: &str, prop: &str) -> Vec<Val> {
        match self.bus.get(path, iface, prop) {
            Some(Val::List(l)) => l,
            _ => vec![],
        }
    }

    fn objects(&mut self, path: &str, iface: &str, prop: &str) -> Vec<String> {
        let l = self.list(path, iface, prop).into_iter();
        l.filter_map(|v| if let Val::Text(t) = v { Some(t) } else { None }).collect()
    }

    fn numbers(&mut self, path: &str, iface: &str, prop: &str) -> Vec<u32> {
        self.list(path, iface, prop).iter().filter_map(Val::u32).collect()
    }

    /// Objects listed by the active profile.
    fn paths(&mut self, prop: &str) -> Vec<String> {
        let p = self.profile.clone();
        self.objects(&p, "Profile", prop)
    }

    /// The object marked active in a list, else the first.
    fn active(&mut self, iface: &str, path: &str, prop: &str, item: &str) -> Option<String> {
        let all = self.objects(path, iface, prop);
        let on = all.iter().find(|p| self.bus.get(p, item, "IsActive") == Some(Val::Bool(true)));
        on.or(all.first()).cloned()
    }

    fn resolution(&mut self) -> Option<String> {
        let p = self.profile.clone();
        self.active("Profile", &p, "Resolutions", "Resolution")
    }

    fn commit(&mut self) -> Res<()> {
        self.bus.call(&self.path, "Device", "Commit")
    }
}

impl<B: Bus> Device for RatbagMouse<B> {
    fn info(&self) -> &Info {
        &self.info
    }

    fn set_light(&mut self, l: &Light, _save: bool) -> Res<()> {
        let named = LED_NAMES.iter().find(|n| Some(n.1) == l.effect.as_deref()).map_or(LED_ON, |n| n.0);
        for led in self.paths("Leds") {
            self.bus.set(&led, "Led", "Mode", Val::U(if l.on { named } else { LED_OFF }))?;
            if l.on {
                let rgb = [l.rgb.0, l.rgb.1, l.rgb.2].map(|c| Val::U(u32::from(c)));
                self.bus.set(&led, "Led", "Color", Val::Struct(rgb.to_vec()))?;
                let b = (255.0 * l.brightness as f64 / 100.0).round_ties_even() as u32;
                self.bus.set(&led, "Led", "Brightness", Val::U(b))?;
            }
        }
        self.commit()
    }

    fn dpi_choices(&mut self) -> Vec<u32> {
        self.resolution().map(|r| self.numbers(&r, "Resolution", "Resolutions")).unwrap_or_default()
    }

    fn dpi(&mut self) -> Option<u32> {
        let r = self.resolution()?;
        self.bus.get(&r, "Resolution", "Resolution")?.u32()
    }

    fn set_dpi(&mut self, dpi: u32) -> Res<()> {
        let r = self.resolution().ok_or("the mouse has no DPI setting")?;
        let two = |v: &Val| match v {
            Val::Variant(v) => matches!(**v, Val::Struct(_)),
            v => matches!(v, Val::Struct(_)),
        };
        let pair = self.bus.get(&r, "Resolution", "Resolution").is_some_and(|v| two(&v));
        let v = if pair { Val::Struct(vec![Val::U(dpi), Val::U(dpi)]) } else { Val::U(dpi) };
        // the property's own type is "v", so it goes inside another variant
        self.bus.set(&r, "Resolution", "Resolution", Val::Variant(Box::new(v)))?;
        self.commit()
    }

    fn rate_choices(&mut self) -> Vec<u32> {
        let p = self.profile.clone();
        self.numbers(&p, "Profile", "ReportRates")
    }

    fn rate(&mut self) -> Option<u32> {
        self.bus.get(&self.profile, "Profile", "ReportRate")?.u32()
    }

    fn set_rate(&mut self, hz: u32) -> Res<()> {
        self.bus.set(&self.profile, "Profile", "ReportRate", Val::U(hz))?;
        self.commit()
    }

    fn buttons(&mut self) -> Vec<(u32, String)> {
        let mut out = vec![];
        for b in self.paths("Buttons") {
            if let Some(i) = self.bus.get(&b, "Button", "Index").and_then(|v| v.u32()) {
                out.push((i, action_key(self.bus.get(&b, "Button", "Mapping").as_ref())));
            }
        }
        out
    }

    fn set_button(&mut self, index: u32, key: &str) -> Res<()> {
        for b in self.paths("Buttons") {
            if self.bus.get(&b, "Button", "Index") != Some(Val::U(index)) {
                continue;
            }
            let (kind, val) = key.split_once(':').unwrap_or((key, "0"));
            let t = match kind {
                "button" => ACTION_BUTTON,
                "special" => ACTION_SPECIAL,
                _ => 0,
            };
            let inner = Val::Variant(Box::new(Val::U(val.parse().map_err(|_| "unknown action")?)));
            self.bus.set(&b, "Button", "Mapping", Val::Struct(vec![Val::U(t), inner]))?;
            return self.commit();
        }
        Err(format!("no button {index}"))
    }
}

/// (type, value) from ratbagd to "button:4", "special:N", "key:N", "macro" or "none".
pub fn action_key(mapping: Option<&Val>) -> String {
    let Some(Val::Struct(f)) = mapping else { return "none".into() };
    let v = f.get(1).and_then(Val::u32).unwrap_or(0);
    match f.first().and_then(Val::u32) {
        Some(ACTION_BUTTON) => format!("button:{v}"),
        Some(ACTION_SPECIAL) => format!("special:{v}"),
        Some(3) => format!("key:{v}"),
        Some(4) => "macro".into(),
        _ => "none".into(),
    }
}

pub fn action_label(key: &str) -> String {
    let (kind, val) = key.split_once(':').unwrap_or((key, ""));
    let named = |l: &[(u32, &str)]| l.iter().find(|x| x.0.to_string() == val).map(|x| x.1.to_owned());
    match kind {
        "button" => named(&BUTTON_NAMES).unwrap_or_else(|| format!("Button {val}")),
        "special" => named(&SPECIALS).unwrap_or_else(|| "Special".into()),
        "key" => "Keyboard key".into(),
        "macro" => "Macro".into(),
        "none" => "Disabled".into(),
        _ => key.into(),
    }
}

/// (key, label) of everything a button can be set to.
pub fn button_actions() -> Vec<(String, String)> {
    let b = BUTTON_NAMES.iter().map(|(n, l)| (format!("button:{n}"), l.to_string()));
    let s = SPECIALS.iter().map(|(n, l)| (format!("special:{n}"), l.to_string()));
    b.chain(s).chain([("none".into(), "Disabled".into())]).collect()
}

/// ratbagd's mice, or a hint why there are none. No ratbagd is not an error.
pub fn probe() -> (Vec<Box<dyn Device>>, Option<String>) {
    let missing = "Install libratbag (ratbagd) for DPI, polling rate and button settings.";
    let mut bus = match SystemBus::connect(None) {
        Ok(b) => b,
        Err(e) => return (vec![], Some(format!("libratbag unavailable ({e})"))),
    };
    let Some(Val::List(paths)) = bus.get(ROOT, "Manager", "Devices") else {
        return (vec![], Some(missing.into()));
    };
    let mut out: Vec<Box<dyn Device>> = vec![];
    for p in paths {
        let Val::Text(p) = p else { continue };
        let own = SystemBus { conn: bus.conn.clone(), cache: HashMap::new() };
        out.push(Box::new(RatbagMouse::new(own, &p)));
    }
    (out, None)
}
