//! lighting.json and the software effects for mice that can only store one colour.
//!
//! ```text
//! {"color": "rrggbb", "brightness": 100, "effect": "solid"|"off", "mode": "<hardware effect>",
//!  "soft_effect": "none"|"breathing"|"rainbow", "soft_period": 4, "power": {...}}
//! ```

use crate::Rgb;
use crate::ctx::Ctx;
use crate::devices::{Info, Light};
use crate::hyperx::{self, parse_hex};
use crate::pyjson::{Map, dumps, int, num, text};
use crate::settings::{read_map, update, write_atomic};
use serde_json::json;
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const SOFT_EFFECTS: [(&str, &str); 3] =
    [("none", "Off (static colour)"), ("breathing", "Breathing"), ("rainbow", "Rainbow cycle")];
/// Frames a second sent to the mouse, the same as the Python version.
const FPS: f64 = 8.0;

pub fn light_file(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("lighting.json")
}

pub fn with_defaults(d: &Map) -> Map {
    let v = json!({"color": "ffffff", "brightness": 100, "effect": "solid",
                   "soft_effect": "none", "soft_period": 4});
    let mut m = v.as_object().cloned().unwrap_or_default();
    update(&mut m, d);
    m
}

pub fn load_light(ctx: &Ctx) -> Map {
    with_defaults(&read_map(&light_file(ctx)).unwrap_or_default())
}

/// One mouse's saved light: lighting.json for the built-in driver, else its entry in
/// hardware.json.
pub fn stored(ctx: &Ctx, info: &Info) -> Map {
    if info.write_only {
        return with_plain_defaults(crate::glorious::sent_light(ctx));
    }
    let m = match info.native() {
        true => read_map(&light_file(ctx)),
        false => read_map(&hardware_file(ctx)).and_then(|m| m.get(&info.id)?.as_object().cloned()),
    };
    with_plain_defaults(m)
}

fn with_plain_defaults(m: Option<Map>) -> Map {
    let v = json!({"color": "ffffff", "brightness": 100, "effect": "solid"});
    let mut out = v.as_object().cloned().unwrap_or_default();
    update(&mut out, &m.unwrap_or_default());
    out
}

fn hardware_file(ctx: &Ctx) -> PathBuf {
    ctx.dir().join("hardware.json")
}

pub fn store(ctx: &Ctx, info: &Info, light: &Map) -> std::io::Result<()> {
    if info.native() {
        return write_atomic(&light_file(ctx), &dumps(&light.clone().into()));
    }
    let mut all = read_map(&hardware_file(ctx)).unwrap_or_default();
    all.insert(info.id.clone(), light.clone().into());
    write_atomic(&hardware_file(ctx), &dumps(&all.into()))
}

/// The same light with a new colour; the software effect and power-profile parts are kept.
pub fn with_light(old: &Map, l: &Light) -> Map {
    let keep = |k: &str| k.starts_with("soft_") || k == "power";
    let mut m: Map = old.iter().filter(|(k, _)| keep(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
    m.insert("color".into(), hyperx::hex(l.rgb).into());
    m.insert("brightness".into(), l.brightness.into());
    m.insert("effect".into(), if l.on { "solid" } else { "off" }.into());
    if let Some(e) = &l.effect {
        m.insert("mode".into(), e.clone().into());
    }
    m
}

pub fn as_light(m: &Map) -> Light {
    Light {
        rgb: colour(m),
        brightness: int(m.get("brightness")).clamp(5, 100),
        effect: Some(text(m.get("mode")).to_owned()).filter(|e| !e.is_empty()),
        on: text(m.get("effect")) != "off",
    }
}

pub fn soft_wanted(light: &Map) -> bool {
    matches!(text(light.get("soft_effect")), "breathing" | "rainbow") && text(light.get("effect")) != "off"
}

fn round_u8(f: f64) -> u8 {
    f.round_ties_even() as u8
}

/// A smooth breath between 5 % and the set brightness.
pub fn breathing(t: f64, (r, g, b): Rgb, brightness: i64, period: f64) -> Rgb {
    let k = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * (t % period) / period).cos();
    let level = (0.05 + 0.95 * k) * brightness.clamp(0, 100) as f64 / 100.0;
    let f = |c: u8| round_u8(f64::from(c) * level);
    (f(r), f(g), f(b))
}

pub fn rainbow(t: f64, brightness: i64, period: f64) -> Rgb {
    let (r, g, b) = hsv_to_rgb((t % period) / period, 1.0, brightness.clamp(0, 100) as f64 / 100.0);
    (round_u8(r * 255.0), round_u8(g * 255.0), round_u8(b * 255.0))
}

/// Python's colorsys, everything 0..1.
pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (v, v, v);
    }
    let i = (h * 6.0).trunc();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max == min {
        return (0.0, 0.0, max);
    }
    let d = max - min;
    let (rc, gc, bc) = ((max - r) / d, (max - g) / d, (max - b) / d);
    let h = if r == max {
        bc - gc
    } else if g == max {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    ((h / 6.0).rem_euclid(1.0), d / max, max)
}

pub fn colour(light: &Map) -> Rgb {
    parse_hex(text(light.get("color"))).unwrap_or((255, 255, 255))
}

/// The colour the mouse shows `t` seconds into its effect.
pub fn frame_at(light: &Map, t: f64) -> Rgb {
    let p = num(light.get("soft_period"), 4.0);
    let period = if p == 0.0 { 4.0 } else { p }.max(1.0);
    let brightness = int(light.get("brightness"));
    if text(light.get("soft_effect")) == "rainbow" {
        rainbow(t, brightness, period * 2.0)
    } else {
        breathing(t, colour(light), brightness, period)
    }
}

pub fn static_rgb(light: &Map) -> Rgb {
    if text(light.get("effect")) == "off" {
        (0, 0, 0)
    } else {
        hyperx::scale(colour(light), int(light.get("brightness")))
    }
}

/// Shows one colour; an error means "not there now, try again later".
pub type Show = Box<dyn FnMut(Rgb) -> std::io::Result<()> + Send>;

/// Is the mouse left alone right now? For about two seconds after a frame the pointer crawls.
pub type Resting = Box<dyn FnMut() -> bool + Send>;

/// Plays a software effect until dropped. Pauses while the mouse is used; it falls back to its stored
/// colour by itself then, and afterwards. Someone who picks the mouse up less than two seconds after
/// a frame still feels it: nobody can know that in advance.
pub struct Player {
    light: Arc<Mutex<Map>>,
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    pub fn start(light: Map, mut resting: Resting, mut show: Show) -> Player {
        let (stop, stopped) = channel();
        let light = Arc::new(Mutex::new(light));
        let shared = light.clone();
        let now = move || shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let thread = std::thread::spawn(move || {
            let t0 = Instant::now();
            loop {
                let ok = !resting() || show(frame_at(&now(), t0.elapsed().as_secs_f64())).is_ok();
                let wait = if ok { Duration::from_secs_f64(1.0 / FPS) } else { Duration::from_secs(3) };
                if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                    break;
                }
            }
        });
        Player { light, stop, thread: Some(thread) }
    }

    /// Go on with another colour, brightness, speed or effect.
    pub fn set(&self, light: Map) {
        *self.light.lock().unwrap_or_else(|e| e.into_inner()) = light;
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
