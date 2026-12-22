//! The Rust code against what the Python version did (tests/fixtures, recorded by
//! tests/parity/gen_fixtures.py).

use crate::backends::{self, Backend, Gnome, Hyprland, Kde, Sway, X11};
use crate::ctx::Ctx;
use crate::debounce::{ClickLock, Lockout, norm};
use crate::devices::openrgb::{Client, Controller, OpenRgbMouse, parse_controller};
use crate::devices::{Device, Light, ratbag, same_mouse};
use crate::fakes::{self, FakeHost};
use crate::hyperx::{self, Op};
use crate::profiles::Profiles;
use crate::pyjson::{Map, dumps, dumps_pretty, text};
use crate::remap::{self, MacroEvent, Out, Remapper};
use crate::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

macro_rules! fixture {
    ($n:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!("../tests/fixtures/", $n, ".json"))).unwrap()
    };
}

fn arr(v: &Value) -> &Vec<Value> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}"))
}
fn obj(v: &Value) -> &Map {
    v.as_object().unwrap_or_else(|| panic!("not an object: {v}"))
}
fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not text: {v}"))
}
fn rgb(v: &Value) -> Rgb {
    let c = |i: usize| v[i].as_u64().unwrap() as u8;
    (c(0), c(1), c(2))
}
fn strings(v: &Value) -> Vec<String> {
    arr(v).iter().map(|x| s(x).to_owned()).collect()
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn unhex(h: &str) -> Vec<u8> {
    (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
}
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1e-9)
}
fn temp(vars: &[(&str, &str)]) -> (tempfile::TempDir, Ctx, Arc<FakeHost>) {
    let d = tempfile::tempdir().unwrap();
    let (c, h) = fakes::ctx(d.path(), vars);
    (d, c, h)
}

#[test]
fn settings_files_are_byte_identical() {
    for c in arr(&fixture!("settings")) {
        let (_d, ctx, _) = temp(&[]);
        std::fs::create_dir_all(ctx.dir()).unwrap();
        std::fs::write(settings::path(&ctx), s(&c["file"])).unwrap();
        let state = settings::load(&ctx);
        assert_eq!(Value::Object(state.clone()), c["state"]);
        settings::save(&ctx, &state).unwrap();
        assert_eq!(std::fs::read_to_string(settings::path(&ctx)).unwrap(), s(&c["file"]));
        assert_eq!(dumps(&c["state"]), s(&c["compact"]));
        for (dev, want) in obj(&c["merged"]) {
            assert_eq!(dumps(&Value::Object(settings::merged(&state, dev))), dumps(want));
        }
    }
}

#[test]
fn desktop_texts_match() {
    for c in arr(&fixture!("desktop")["text"]) {
        let (st, names) = (obj(&c["state"]), strings(&c["names"]));
        assert_eq!(backends::lua_text(st, &names), s(&c["lua"]));
        assert_eq!(backends::conf_text(st, &names), s(&c["conf"]));
        assert_eq!(backends::sway_lines(st, &names), strings(&c["sway"]));
        for (dev, want) in obj(&c["gnome"]) {
            assert_eq!(json!(backends::gnome_commands(&settings::merged(st, dev))), *want);
        }
        for (dev, want) in obj(&c["kde"]) {
            let p: Map = backends::kde_props(&settings::merged(st, dev))
                .map(|(k, v)| (k.into(), v.into()))
                .into_iter()
                .collect();
            assert_eq!(Value::Object(p), *want);
        }
        for (dev, want) in obj(&c["x11"]) {
            assert_eq!(json!(backends::x11_props(&settings::merged(st, dev))), *want);
        }
    }
}

/// The same commands in the same order, and the same files, on every desktop.
#[test]
fn applying_runs_the_same_commands() {
    for c in arr(&fixture!("desktop")["apply"]) {
        let name = s(&c["backend"]);
        let (_d, ctx, host) = temp(&[]);
        for (k, v) in obj(&c["replies"]) {
            host.reply(k, s(v));
        }
        for m in strings(&c["mains"]) {
            let p = ctx.conf.join(m);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "-- mine").unwrap();
        }
        let b: Box<dyn Backend> = match name {
            "sway" => Box::new(Sway),
            "gnome" => Box::new(Gnome),
            "kde" => Box::new(Kde),
            "x11" => Box::new(X11),
            _ => Box::new(Hyprland::new(&ctx)),
        };
        assert_eq!(b.mice(&ctx), strings(&c["mice"]), "{name}");
        assert_eq!(Value::Object(b.current(&ctx)), c["current"], "{name}");
        host.take();
        b.apply(&ctx, obj(&c["state"])).unwrap();
        assert_eq!(json!(host.take()), c["calls"], "{name}");
        for (f, want) in obj(&c["files"]) {
            // the autostart entry starts this program, under its own name
            let f = f.replace("clickwell-apply", &format!("{BIN}-apply"));
            let want = s(want).replace("Exec=clickwell ", &format!("Exec={BIN} "));
            assert_eq!(std::fs::read_to_string(ctx.conf.join(&f)).unwrap(), want, "{name} {f}");
        }
    }
}

#[test]
fn hook_line_is_added_once_with_a_backup() {
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("hyprland.lua");
    std::fs::write(&main, "-- mine\n").unwrap();
    for _ in 0..3 {
        backends::hook_line(&main, "pcall(x) -- clickwell").unwrap();
    }
    assert_eq!(std::fs::read_to_string(&main).unwrap(), "-- mine\npcall(x) -- clickwell\n");
    assert_eq!(std::fs::read_to_string(d.path().join("hyprland.lua.bak-clickwell")).unwrap(), "-- mine\n");
}

#[test]
fn desktop_detection() {
    let name = |v: &[(&str, &str)]| backends::detect(&temp(v).1).name();
    assert_eq!(name(&[("HYPRLAND_INSTANCE_SIGNATURE", "x")]), "Hyprland");
    assert_eq!(name(&[("SWAYSOCK", "x")]), "Sway");
    assert_eq!(name(&[("XDG_CURRENT_DESKTOP", "KDE"), ("XDG_SESSION_TYPE", "wayland")]), "KDE Plasma");
    assert_eq!(name(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]), "GNOME");
    assert_eq!(name(&[("XDG_SESSION_TYPE", "x11"), ("XDG_CURRENT_DESKTOP", "XFCE")]), "X11");
    assert_eq!(name(&[("XDG_CURRENT_DESKTOP", "niri")]), "none");
}

#[test]
fn hyperx_packets_are_byte_identical() {
    let f = fixture!("hyperx");
    for c in arr(&f["frames"]) {
        let got = hyperx::frame(rgb(&c["rgb"]), c["brightness"].as_i64().unwrap(), c["effect"] == "solid");
        assert_eq!(got.map(|p| hex(&p)).to_vec(), strings(&c["packets"]));
    }
    for c in arr(&f["saves"]) {
        let ops = hyperx::save_sequence(rgb(&c["rgb"]));
        let got: Vec<Value> =
            ops.iter().map(|o| if let Op::Set(p) = o { hex(p).into() } else { Value::Null }).collect();
        assert_eq!(got.len(), 208);
        for (i, (g, w)) in got.iter().zip(arr(&c["ops"])).enumerate() {
            assert_eq!(g, w, "packet {i}");
        }
    }
    for c in arr(&f["scale"]) {
        let v = c[0].as_u64().unwrap() as u8;
        assert_eq!(u64::from(hyperx::scale((v, v, v), c[1].as_i64().unwrap()).0), c[2].as_u64().unwrap());
    }
    assert_eq!(sys::USBDEVFS_CONTROL, f["ioctl"].as_u64().unwrap());
    let (set, get) = hyperx::REQUESTS;
    assert_eq!((json!(set), json!(get)), (f["set"].clone(), f["get"].clone()));
}

#[test]
fn hyperx_is_found_by_usb_id() {
    let (_d, ctx, _) = temp(&[]);
    let d = ctx.root.join("sys/bus/usb/devices/3-1");
    std::fs::create_dir_all(&d).unwrap();
    for (k, v) in [("idVendor", "03f0"), ("idProduct", "0f8f"), ("busnum", "3"), ("devnum", "2")] {
        std::fs::write(d.join(k), format!("{v}\n")).unwrap();
    }
    assert_eq!(hyperx::find_device(&ctx.root).unwrap().to_str(), Some("/dev/bus/usb/003/002"));
    std::fs::write(d.join("idProduct"), "1234\n").unwrap();
    assert_eq!(hyperx::find_device(&ctx.root), None);
}

#[test]
fn debounce_and_click_lock_decide_the_same() {
    let f = fixture!("input");
    for run in arr(&f["lockout"]) {
        let mut l = Lockout::new(run["ms"].as_i64().unwrap());
        for (i, st) in arr(&run["steps"]).iter().enumerate() {
            let t = st[1].as_f64().unwrap();
            if st[0] == "expire" {
                let mut want: Vec<_> = arr(&st[2])
                    .iter()
                    .map(|x| (x[0].as_u64().unwrap() as u16, x[1].as_i64().unwrap() as i32))
                    .collect();
                want.sort_unstable(); // two buttons due at once: the order is free
                assert_eq!(l.expire(t), want, "step {i}");
            } else {
                let (c, v) = (st[2].as_u64().unwrap() as u16, st[3].as_i64().unwrap() as i32);
                assert_eq!(json!(l.feed(c, v, t)), st[4], "step {i}");
            }
        }
    }
    for run in arr(&f["clicklock"]) {
        let mut l = ClickLock::new(run["ms"].as_i64().unwrap());
        for st in arr(&run["steps"]) {
            let got = l.feed(st[0].as_i64().unwrap() as i32, st[1].as_f64().unwrap());
            assert_eq!(json!([got, l.locked, l.releasing]), json!([st[2], st[3], st[4]]));
        }
    }
    for c in arr(&f["norm"]) {
        assert_eq!(norm(s(&c[0])), s(&c[1]));
    }
    for c in arr(&f["config"]) {
        let r = filter::rules_for(obj(&f["state"]), s(&c[0]), s(&c[1]));
        assert_eq!(json!([r.debounce_ms, r.remap, r.click_lock_ms]), json!([c[2], c[3], c[4]]), "{c}");
    }
    for c in arr(&f["wanted"]) {
        assert_eq!(json!(filter::wanted(obj(&c[0]))), c[1], "{c}");
    }
}

fn events(ev: &[MacroEvent]) -> Value {
    let one = |e: &MacroEvent| match e {
        MacroEvent::Key(c, v) => json!([c, v]),
        MacroEvent::Sleep(t) => json!(["sleep", t]),
    };
    Value::Array(ev.iter().map(one).collect())
}

fn same_result(got: Res<Value>, want: &Value, what: &Value) {
    match got {
        Ok(v) => assert_eq!(dumps(&v), dumps(&want["ok"]), "{what}"),
        Err(e) => assert_eq!(e, text(want.get("err")), "{what}"),
    }
}

#[test]
fn remaps_behave_the_same() {
    let f = fixture!("input");
    for c in arr(&f["combos"]) {
        same_result(remap::parse_combo(s(&c[0])).map(|k| json!(k)), &c[1], &c[0]);
    }
    for c in arr(&f["macros"]) {
        let got = remap::parse_macro(s(&c[0])).map(|m| events(&remap::macro_events(&m)));
        // 1.0 and 1 are the same wait
        let norm = |v: &Value| dumps(v).replace("2.0]", "2]");
        match got {
            Ok(v) => assert_eq!(norm(&v), norm(&c[1]["ok"]), "{c}"),
            Err(e) => assert_eq!(e, text(c[1].get("err")), "{c}"),
        }
    }
    for c in arr(&f["validate"]) {
        same_result(remap::compile(obj(&c[0])).map(|_| c[0].clone()), &c[1], &c[0]);
    }
    for c in arr(&f["describe"]) {
        assert_eq!(remap::describe(obj(&c[0])), s(&c[1]));
    }
    let r = Remapper::new(obj(&f["remap"]));
    assert_eq!(json!(r.needed_keys()), f["needed"]);
    for c in arr(&f["handle"]) {
        let out = r.handle(c[0].as_u64().unwrap() as u16, c[1].as_i64().unwrap() as i32);
        let one = |o: &Out| match o {
            Out::Emit(c, v) => json!(["emit", c, v]),
            Out::Macro(m) => json!(["macro", events(m)]),
            Out::Command(c) => json!(["command", c]),
        };
        assert_eq!(Value::Array(out.iter().map(one).collect()), c[2], "{c}");
    }
}

#[test]
fn light_effects_and_wallpaper_colours_match() {
    let f = fixture!("light");
    for c in arr(&f["lights"]) {
        let l = effects::with_defaults(obj(&c["in"]));
        assert_eq!(dumps(&Value::Object(l.clone())), s(&c["loaded"]));
        assert_eq!(json!(effects::soft_wanted(&l)), c["wanted"]);
        assert_eq!(effects::static_rgb(&l), rgb(&c["static"]));
        for fr in arr(&c["frames"]) {
            assert_eq!(effects::frame_at(&l, fr[0].as_f64().unwrap()), rgb(&fr[1]), "{c}");
        }
    }
    for c in arr(&f["dominant"]) {
        assert_eq!(wallpaper::dominant(&unhex(s(&c["hex"])), c["nc"].as_u64().unwrap() as usize), rgb(&c["rgb"]));
    }
}

#[test]
fn wallpaper_programs_are_understood() {
    let (d, ctx, host) = temp(&[]);
    let img = d.path().join("wall paper, 100%.png");
    std::fs::write(&img, "x").unwrap();
    let p = img.to_str().unwrap();
    let home = d.path();
    let swww = format!("DP-1: 2560x1440, scale: 1, currently displaying: image: {p}\n");
    assert_eq!(wallpaper::from_swww_query(home, &swww), Some(img.clone()));
    assert_eq!(wallpaper::from_swww_query(home, "DP-1: currently displaying: color: 000000"), None);
    assert_eq!(wallpaper::from_hyprpaper(home, &format!("preload = {p}\nwallpaper = DP-1,{p}\n")), Some(img.clone()));
    assert_eq!(wallpaper::from_hyprpaper(home, &format!("DP-1 = {p}")), Some(img.clone()));
    assert_eq!(wallpaper::path(&ctx), None);
    let link = format!("'file://{}'\n", p.replace('%', "%25").replace(' ', "%20"));
    host.reply("gsettings get org.gnome.desktop.background picture-uri", &link);
    assert_eq!(wallpaper::path(&ctx), Some(img));
}

/// A stand-in OpenRGB server on a pair of buffers.
struct FakeSock {
    sent: Arc<Mutex<Vec<u8>>>,
    replies: Vec<u8>,
}
impl Read for FakeSock {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = b.len().min(self.replies.len());
        b[..n].copy_from_slice(&self.replies[..n]);
        self.replies.drain(..n);
        Ok(n)
    }
}
impl Write for FakeSock {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.sent.lock().unwrap().extend(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn openrgb_packets_are_byte_identical() {
    use crate::devices::openrgb::{CONTROLLER_DATA, PROTOCOL_VERSION, packet};
    for c in arr(&fixture!("providers")["openrgb"]) {
        let blob = unhex(s(&c["blob"]));
        let sent = Arc::new(Mutex::new(vec![]));
        let mut replies = packet(0, 100, b"unasked"); // a notification comes first
        replies.extend(packet(0, PROTOCOL_VERSION, &4u32.to_le_bytes()));
        replies.extend(packet(1, CONTROLLER_DATA, &blob));
        let mut client = Client::new(FakeSock { sent: sent.clone(), replies }).unwrap();
        let ctl: Controller = client.controller(1).unwrap();
        let mut m = OpenRgbMouse::new(Arc::new(Mutex::new(client)), 1, ctl);
        let i = m.info().clone();
        assert_eq!((i.id.as_str(), i.default_effect.as_str()), (s(&c["id"]), s(&c["default"])));
        assert_eq!(i.effects, strings(&c["effects"]));
        assert_eq!(i.caps.effects, arr(&c["caps"]).contains(&"effects".into()));
        for op in arr(&c["ops"]) {
            sent.lock().unwrap().clear();
            let a = &op["args"];
            let effect = a[2].as_str().map(str::to_owned);
            let l = Light { rgb: rgb(&a[0]), brightness: a[1].as_i64().unwrap(), effect, on: a[3] == true };
            match m.set_light(&l, a[4] == true) {
                Ok(()) => assert_eq!(hex(&sent.lock().unwrap()), strings(&op["sent"]).concat(), "{a}"),
                Err(e) => assert_eq!(e, text(op.get("err")), "{a}"),
            }
        }
        for cut in 0..blob.len() {
            let _ = parse_controller(&blob[..cut]); // a short reply must not panic
        }
    }
    let old = FakeSock { sent: Arc::default(), replies: packet(0, PROTOCOL_VERSION, &2u32.to_le_bytes()) };
    assert!(Client::new(old).is_err());
}

#[test]
fn provider_names_match() {
    let f = fixture!("providers");
    for c in arr(&f["same"]) {
        assert_eq!(json!(same_mouse(s(&c[0]), s(&c[1]))), c[2], "{c}");
    }
    for c in arr(&f["labels"]) {
        assert_eq!(ratbag::action_label(s(&c[0])), s(&c[1]));
    }
    assert_eq!(json!(ratbag::button_actions()), f["actions"]);
}

#[test]
fn profiles_match() {
    let f = fixture!("misc");
    let p = Profiles::from_map(obj(&f["profiles"]).clone());
    assert_eq!(dumps_pretty(&Value::Object(p.0.clone())), s(&f["profiles_file"]));
    for c in arr(&f["effective"]) {
        let got = profiles::effective(obj(&c[0]), &p, c[1].as_str());
        assert_eq!(dumps(&Value::Object(got)), dumps(&c[2]), "{c}");
    }
    for c in arr(&f["choose"]) {
        assert_eq!(json!(p.choose(s(&c[0]))), c[1]);
    }
    let mut fresh = Profiles::from_map(Map::new());
    assert_eq!(fresh.toggle("nope"), None);
    assert_eq!(fresh.toggle("Gaming"), Some(true));
    assert_eq!(dumps(&Value::Object(fresh.0.clone())), dumps(&f["gaming"]));
    assert_eq!(fresh.toggle("Gaming"), Some(false));
}

#[test]
fn window_events_match() {
    let f = fixture!("misc");
    for c in arr(&f["hypr_lines"]) {
        assert_eq!(json!(windows::parse_hypr_event(s(&c[0]))), c[1]);
    }
    for c in arr(&f["sway_lines"]) {
        assert_eq!(json!(windows::parse_sway_event(s(&c[0]))), c[1]);
    }
    let (_d, ctx, _) = temp(&[("XDG_CURRENT_DESKTOP", "KDE")]);
    assert_eq!(windows::unsupported_note(&ctx), s(&f["note"]).replace("(clickwell", &format!("({BIN}")));
}

#[test]
fn batteries_match() {
    let f = fixture!("misc");
    for c in arr(&f["battery"]) {
        let b = &c[0];
        let from = |b: &Value| {
            let state = ["Charging", "Discharging", "Empty", "Full"].iter().position(|x| *x == b["status"]);
            let d = battery::UpowerDevice {
                path: "/p".into(),
                kind: 5,
                present: true,
                model: s(&b["name"]).into(),
                native_path: s(&b["id"]).into(),
                percentage: b["percent"].as_f64().unwrap(),
                state: state.map_or(0, |i| i as u32 + 1),
            };
            battery::from_upower(vec![d]).remove(0)
        };
        let got = from(b);
        assert_eq!(got.icon(), s(&c[1]));
        if got.level != "charging" {
            assert_eq!(dumps(&battery::waybar(&[got])), s(&c[2]));
        }
    }
    assert_eq!(dumps(&battery::waybar(&[])), s(&f["battery_none"]));
}

#[test]
fn sensitivity_maths_matches() {
    let f = fixture!("misc");
    let game = |k: &Value| sens::GAMES.iter().find(|g| *k == g.key).unwrap();
    for c in arr(&f["sens"]) {
        let (g, h, v) = (game(&c[0]), game(&c[2]), c[1].as_f64().unwrap());
        assert!(close(g.cm360(v, 800.0, 0.022), c[3].as_f64().unwrap()), "{c}");
        assert!(close(sens::convert((g, 800.0, 0.03), v, (h, 1600.0, 0.05)), c[4].as_f64().unwrap()), "{c}");
    }
    let four =
        [(0.31428571, "0.3143"), (12345.6, "1.235e+04"), (1.0, "1"), (0.00001234, "1.234e-05"), (250.0, "250")];
    for (v, want) in four {
        assert_eq!(sens::four_digits(v), want);
    }
}

#[test]
fn report_rate_maths_matches() {
    for c in arr(&fixture!("misc")["polling"]) {
        let mut st = polling::Stats::default();
        assert_eq!(st.summary(), None);
        arr(&c[0]).iter().for_each(|t| st.add(t.as_f64().unwrap()));
        let (g, w) = (st.summary().unwrap(), &c[1]);
        for (got, k) in [(g.hz, "hz"), (g.median_hz, "median_hz"), (g.min_hz, "min_hz"), (g.max_hz, "max_hz")] {
            assert!(close(got, w[k].as_f64().unwrap()), "{k}");
        }
        assert!((g.jitter_ms - w["jitter_ms"].as_f64().unwrap()).abs() < 1e-9);
        assert_eq!(
            json!([g.nominal, g.skipped, g.irregular, g.n]),
            json!([w["nominal"], w["skipped"], w["irregular"], w["n"]])
        );
    }
}

#[test]
fn import_checks_match() {
    let f = fixture!("misc");
    for c in arr(&f["transfer"]) {
        same_result(transfer::validate(&c[0]).map(|m| transfer::summary(&m).into()), &c[1], &c[0]);
    }
    for c in arr(&f["dbl_notes"]) {
        assert_eq!(dblclick::note(s(&c[0])), s(&c[1]));
    }
}

#[test]
fn power_profile_rules_match() {
    let f = fixture!("power");
    for c in arr(&f["config"]) {
        let cfg = power::config(obj(&c[0]));
        let colors: Map = cfg.colors.into_iter().map(|(k, v)| (k, v.into())).collect();
        assert_eq!(json!({"enabled": cfg.enabled, "colors": colors}), c[1]);
    }
    let (_d, ctx, _) = temp(&[]);
    let file = ctx.root.join("sys/firmware/acpi/platform_profile");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    for (raw, want) in obj(&f["profiles"]) {
        std::fs::write(&file, format!("{raw}\n")).unwrap();
        assert_eq!(json!(power::profile(&ctx)), *want);
    }
    for c in arr(&f["push"]) {
        let got = power::push(&ctx, s(&c[0]));
        assert_eq!(got.is_err(), c[1] == 2);
        assert_eq!(got.err().map(|e| e + "\n").unwrap_or_default(), s(&c[2]));
        let now = std::fs::read_to_string(ctx.runtime.join("clickwell-power-state")).ok();
        assert_eq!(json!(now), c[3]);
    }
    let names: Vec<_> = power::STATES.iter().map(|x| x.0).collect();
    assert_eq!(json!(names), f["states"]);
}

#[test]
fn flatpak_runs_tools_on_the_host() {
    use crate::ctx::wrap;
    assert_eq!(wrap(&["hyprctl", "clients"], false), ["hyprctl", "clients"]);
    assert_eq!(wrap(&["hyprctl", "clients"], true), ["flatpak-spawn", "--host", "hyprctl", "clients"]);
    assert_eq!(wrap(&["/app/bin/x"], true), ["/app/bin/x"]);
    let (_d, mut ctx, _) = temp(&[]);
    let unit = |c: &Ctx| units::unit_text(c, units::Service::Daemon, "/opt/a b/clickwell-rs".as_ref());
    assert!(unit(&ctx).contains("ExecStart=\"/opt/a b/clickwell-rs\" --daemon\n"));
    ctx.flatpak = true;
    assert!(unit(&ctx).contains(&format!("ExecStart=/usr/bin/flatpak run --command={BIN} {} --daemon", app_id())));
    assert_eq!(ctx.host_conf(), ctx.home.join(".config"));
    assert!(ctx.host.which("anything").is_some());
}
