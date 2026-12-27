//! Works the real window with made-up mice and desktops: clicks, slides and types, checks what
//! reaches the mouse and the files, and takes pictures of every page and state.
//!
//! It never runs by accident on a desktop: use tests/ui/run.sh, which gives it a private
//! display, D-Bus and home, and names the folder for the pictures in CLICKWELL_UI_TEST.

use adw::prelude::*;
use clickwell_app::ui::{Ui, World};
use clickwell_app::window::{self, PAGES};
use clickwell_core::battery::{self, UpowerDevice};
use clickwell_core::ctx::{Ctx, Output};
use clickwell_core::devices::{Caps, Device, Info, glorious::ModelI2};
use clickwell_core::fakes::{self, FakeHost, FakeMouse, Log};
use clickwell_core::glorious::{self, Block, Wire};
use clickwell_core::health::Check;
use clickwell_core::status::{self, Board, Status};
use clickwell_core::{backends, keep, settings};
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Haste,
    Gaming,
    NoLight,
    ReadOnly,
    NoMouse,
    NoDesktop,
    /// The real driver, with a recorder where the mouse would be.
    Glorious,
}

/// Writes down each block for a Glorious mouse; fails while the file "unplugged" exists.
struct Tape(Log, PathBuf);

impl Wire for Tape {
    fn send(&mut self, blocks: &[Block]) -> std::io::Result<()> {
        std::thread::sleep(Duration::from_millis(150));
        if self.1.exists() {
            self.0.add("refused".into());
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let one = |b: &Block| match b {
            Block::Performance(p) => {
                let l: Vec<_> = p.levels.iter().map(|l| l.dpi.to_string()).collect();
                format!("levels {} on {} at {}", l.join(" "), p.active + 1, p.rate)
            }
            Block::Lighting(l) => format!("light {} {:?} {}", l.effect, l.colours[0], l.on_cable),
            Block::Profile(p) => format!("profile {p}"),
        };
        self.0.add(blocks.iter().map(one).collect::<Vec<_>>().join(", "));
        Ok(())
    }
}

struct Scene {
    _dir: tempfile::TempDir,
    ctx: Ctx,
    host: Arc<FakeHost>,
    log: Log,
    ui: Rc<Ui>,
}

async fn wait(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

fn walk(w: &gtk::Widget, f: &mut dyn FnMut(&gtk::Widget)) {
    f(w);
    let mut c = w.first_child();
    while let Some(x) = c {
        walk(&x, f);
        c = x.next_sibling();
    }
}

/// Visible widgets of a type, in reading order.
fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
    let mut out = vec![];
    walk(root.upcast_ref(), &mut |w| {
        if let Some(t) = w.downcast_ref::<T>().filter(|w| w.is_mapped()) {
            out.push(t.clone());
        }
    });
    out
}

fn texts(root: &impl IsA<gtk::Widget>) -> String {
    all::<gtk::Label>(root).iter().map(|l| l.label().to_string()).collect::<Vec<_>>().join("\n")
}

/// The two halves of the switch on the Clicks page.
fn modes(root: &impl IsA<gtk::Widget>) -> (gtk::ToggleButton, gtk::ToggleButton) {
    let mut both = all::<gtk::ToggleButton>(root).into_iter().filter(|b| b.has_css_class("cw-mode"));
    (both.next().unwrap(), both.next().unwrap())
}

fn button(root: &impl IsA<gtk::Widget>, text: &str) -> gtk::Button {
    let hit = all::<gtk::Button>(root).into_iter().find(|b| texts(b).contains(text));
    hit.unwrap_or_else(|| panic!("no button {text:?}"))
}

fn picture(dir: &Path) -> PathBuf {
    let p = dir.join("dunes.png");
    let mut s = gtk::cairo::ImageSurface::create(gtk::cairo::Format::Rgb24, 640, 400).unwrap();
    let cr = gtk::cairo::Context::new(&s).unwrap();
    let sky = gtk::cairo::LinearGradient::new(0.0, 0.0, 0.0, 400.0);
    sky.add_color_stop_rgb(0.0, 0.13, 0.10, 0.32);
    sky.add_color_stop_rgb(0.6, 0.86, 0.35, 0.36);
    cr.set_source(&sky).unwrap();
    cr.paint().unwrap();
    cr.set_source_rgb(1.0, 0.75, 0.45);
    cr.arc(430.0, 190.0, 46.0, 0.0, 7.0);
    cr.fill().unwrap();
    for (i, c) in [(0.62, 0.20, 0.33), (0.38, 0.12, 0.30), (0.17, 0.07, 0.20)].into_iter().enumerate() {
        cr.set_source_rgb(c.0, c.1, c.2);
        let y = 235.0 + 55.0 * i as f64;
        cr.move_to(0.0, y);
        cr.curve_to(200.0, y - 90.0 + 60.0 * i as f64, 380.0, y + 70.0, 640.0, y - 30.0);
        cr.line_to(640.0, 400.0);
        cr.line_to(0.0, 400.0);
        cr.fill().unwrap();
    }
    drop(cr);
    let (stride, bytes) = (s.stride() as usize, glib::Bytes::from(&*s.data().unwrap()));
    let format = gtk::gdk::MemoryFormat::B8g8r8x8;
    gtk::gdk::MemoryTexture::new(640, 400, format, &bytes, stride).save_to_png(&p).unwrap();
    p
}

fn check(id: &'static str, title: &'static str, ok: bool, detail: &str) -> Check {
    let fix = if ok { vec![] } else { vec!["/usr/bin/true".into()] };
    Check { id, title, ok, detail: detail.into(), fix, optional: id != "uinput" }
}

impl Scene {
    async fn open(app: &adw::Application, kind: Kind) -> Scene {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let vars: &[(&str, &str)] = if kind == Kind::NoDesktop {
            &[("XDG_CURRENT_DESKTOP", "niri")]
        } else {
            &[("HYPRLAND_INSTANCE_SIGNATURE", "x")]
        };
        let (ctx, host) = fakes::ctx(d, vars);
        let put = |p: PathBuf, t: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        put(ctx.root.join("sys/firmware/acpi/platform_profile"), "balanced\n");
        put(ctx.dir().join("health-seen"), "");
        let bg = "gsettings get org.gnome.desktop.background picture-uri";
        host.reply(bg, &format!("'file://{}'", picture(d).display()));
        if kind == Kind::Haste {
            for (k, v) in [("idVendor", "03f0"), ("idProduct", "0f8f"), ("busnum", "9"), ("devnum", "99")] {
                put(ctx.root.join("sys/bus/usb/devices/3-1").join(k), v);
            }
        }
        // files say one thing, the setting that GTK really uses another
        put(ctx.conf.join("kdeglobals"), "[KDE]\nDoubleClickInterval=100\n");
        host.reply("gsettings get org.gnome.desktop.peripherals.mouse double-click", "400\n");
        host.reply("gsettings writable org.gnome.desktop.peripherals.mouse double-click", "true\n");
        if kind != Kind::NoMouse {
            let name = match kind {
                Kind::Gaming => "logitech-g502-hero",
                Kind::Glorious => "glorious-model-i-2-wireless-mouse",
                _ => "hyperx-pulsefire-haste",
            };
            host.reply(
                "hyprctl devices -j",
                &json!({"mice": [{"name": name}, {"name": "office-mouse"}]}).to_string(),
            );
        }
        host.reply(
            "hyprctl clients -j",
            r#"[{"class": "krita", "title": "Untitled"}, {"class": "cs2", "title": "Counter-Strike 2"}]"#,
        );
        put(
            ctx.dir().join("settings.json"),
            r#"{"*": {"speed": -0.2, "accel": "flat", "natural": false, "scroll": 1.2, "debounce_ms": 12, "remap": {"BTN_SIDE": {"type": "key", "keys": "ctrl+c"}, "BTN_EXTRA": {"type": "macro", "text": "Hello{enter}"}, "BTN_MIDDLE": {"type": "command", "cmd": "playerctl play-pause"}}}}"#,
        );
        put(
            ctx.dir().join("profiles.json"),
            r#"{"profiles": {"Drawing": {"classes": ["krita"], "settings": {"speed": -0.5, "accel": "flat", "scroll": 1.0}}, "Shooter": {"classes": ["cs2", "valorant"], "settings": {"speed": 0.0, "accel": "flat", "dpi": 800}}}, "manual": null}"#,
        );
        put(ctx.dir().join("lighting.json"), r#"{"color": "ff7a3c", "brightness": 80, "effect": "solid"}"#);
        let light = json!({"ratbag:usb:046d:c08b:0": {"color": "24d3e6", "brightness": 100, "effect": "solid", "mode": "Breathing"}});
        put(ctx.dir().join("hardware.json"), &light.to_string());

        let log = Log::default();
        let l = log.clone();
        let off = d.join("unplugged");
        let detect = move |ctx: &Ctx, _: bool| -> (Vec<Box<dyn Device>>, Vec<String>) {
            let mut info = FakeMouse::haste(l.clone()).info().clone();
            let one: Box<dyn Device> = match kind {
                Kind::NoMouse => return (vec![], vec![]),
                Kind::NoLight => {
                    let hint = "Install libratbag (ratbagd) for DPI, polling rate and button settings.";
                    return (vec![], vec![hint.into()]);
                }
                Kind::Gaming => Box::new(FakeMouse::gaming(l.clone())),
                Kind::Glorious => Box::new(ModelI2::new(ctx, Box::new(Tape(l.clone(), off.clone())), true)),
                Kind::ReadOnly => {
                    info.writable = false;
                    Box::new(FakeMouse::new(info, l.clone()))
                }
                _ => Box::new(FakeMouse::haste(l.clone())),
            };
            let mut all = vec![one];
            if kind == Kind::Gaming {
                let caps = Caps { dpi: true, ..Caps::default() };
                let i = Info {
                    name: "Office Mouse".into(),
                    id: "x:2".into(),
                    provider: "libratbag",
                    caps,
                    writable: true,
                    ..Info::default()
                };
                all.push(Box::new(FakeMouse::new(i, l.clone())));
            }
            (all, vec![])
        };
        let world = World {
            backend: backends::detect(&ctx).into(),
            ctx: ctx.clone(),
            detect: Arc::new(detect),
            batteries: Arc::new(move |_| {
                if kind != Kind::Gaming {
                    return vec![];
                }
                battery::from_upower(vec![UpowerDevice {
                    path: "/m".into(),
                    kind: 5,
                    present: true,
                    model: "Logitech G502 HERO".into(),
                    native_path: String::new(),
                    percentage: 72.0,
                    state: 2,
                }])
            }),
            checks: Arc::new(|_| {
                vec![
                    check("udev", "HyperX udev rule", true, "Installed"),
                    check(
                        "uinput",
                        "Input access for click debounce",
                        false,
                        "Debounce needs /dev/uinput and the 'input' group.",
                    ),
                    check("openrgb", "OpenRGB + its udev rules", false, "Lighting for hundreds more mice."),
                ]
            }),
            readable_mice: Arc::new(move || {
                if kind == Kind::NoMouse { vec![] } else { vec![("/dev/null".into(), "Example Mouse".into())] }
            }),
            real: false,
        };
        let ui = window::build(app, world);
        if std::env::var_os("CLICKWELL_UI_HAND").is_some() {
            ui.window.maximize(); // the only way to know where it is on a Wayland display
        }
        ui.window.present();
        wait(900).await;
        Scene { _dir: dir, ctx, host, log, ui }
    }

    async fn page(&self, key: &str) {
        let i = PAGES.iter().position(|p| p.0 == key).unwrap();
        self.tabs()[i].set_active(true);
        wait(350).await;
    }

    fn tabs(&self) -> Vec<gtk::ToggleButton> {
        let is = |b: &gtk::ToggleButton| b.parent().is_some_and(|p| p.has_css_class("cw-tabs"));
        all::<gtk::ToggleButton>(&self.ui.window).into_iter().filter(is).collect()
    }

    fn stored(&self) -> Value {
        Value::Object(settings::load(&self.ctx))
    }

    /// What the window looks like right now, rendered by GTK itself.
    async fn shot(&self, out: &Path, name: &str) {
        wait(300).await;
        let w = &self.ui.window;
        let (width, height) = (w.width(), w.height());
        let p = gtk::WidgetPaintable::new(Some(w));
        let s = gtk::Snapshot::new();
        p.snapshot(&s, f64::from(width), f64::from(height));
        let node = s.to_node().expect("the window draws something");
        let area = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
        let tex = w.native().and_then(|n| n.renderer()).unwrap().render_texture(node, Some(&area));
        tex.save_to_png(out.join(format!("{name}.png"))).unwrap();
    }

    async fn size(&self, w: i32, h: i32) {
        self.ui.window.set_default_size(w, h);
        wait(500).await;
    }

    /// Show the end of the page; a tall window shows all of the DPI levels.
    async fn down(&self) {
        for w in all::<gtk::ScrolledWindow>(&self.ui.window) {
            w.vadjustment().set_value(w.vadjustment().upper());
        }
        wait(200).await;
    }

    async fn close(self) {
        self.ui.window.close();
        wait(200).await;
    }
}

/// The real pointer and keyboard of the private display: goes through X, GTK's gestures and the
/// window's own controllers, like a hand does.
async fn hand(cmd: &str) {
    if let Some(script) = std::env::var_os("CLICKWELL_UI_HAND") {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{ChildStdin, ChildStdout, Command, Stdio};
        type Pipes = (ChildStdin, BufReader<ChildStdout>);
        thread_local!(static HAND: std::cell::RefCell<Option<Pipes>> = const { std::cell::RefCell::new(None) });
        #[allow(clippy::zombie_processes)] // it ends with the test
        HAND.with_borrow_mut(|h| {
            let (to, from) = h.get_or_insert_with(|| {
                let mut c = Command::new("/usr/bin/python3");
                let c = c.arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
                (c.stdin.unwrap(), BufReader::new(c.stdout.unwrap()))
            });
            let mut said = String::new();
            writeln!(to, "{cmd}").unwrap();
            from.read_line(&mut said).unwrap();
            assert_eq!(said, "ok\n", "{cmd}");
        });
        return wait(30).await;
    }
    let mut c = std::process::Command::new("xdotool").args(cmd.split(' ')).spawn().expect("xdotool is installed");
    while c.try_wait().unwrap().is_none() {
        wait(5).await;
    }
    wait(30).await;
}

/// Where on the display a spot of a widget is, from 0 (left) to 1 (right). There is no window
/// manager, so the window sits in the corner.
fn spot(w: &impl IsA<gtk::Widget>, at: f64) -> (i32, i32) {
    let win = w.native().unwrap();
    let p = gtk::graphene::Point::new((f64::from(w.width()) * at) as f32, w.height() as f32 / 2.0);
    let p = w.compute_point(&win, &p).unwrap();
    let (dx, dy) = win.surface_transform();
    ((f64::from(p.x()) + dx) as i32, (f64::from(p.y()) + dy) as i32)
}

async fn go(w: &impl IsA<gtk::Widget>, at: f64) {
    let (x, y) = spot(w, at);
    hand(&format!("mousemove {x} {y}")).await;
}

/// Press at one spot, move in steps, let go at another.
async fn drag(w: &impl IsA<gtk::Widget>, from: f64, to: f64) {
    go(w, from).await;
    hand("mousedown 1").await;
    for i in 1..=12 {
        go(w, from + (to - from) * f64::from(i) / 12.0).await;
    }
    hand("mouseup 1").await;
}

struct Report(Cell<u32>);

impl Report {
    fn is(&self, ok: bool, what: &str) {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        self.0.set(self.0.get() + u32::from(!ok));
    }
}

/// Everything that can be focused has a name for screen readers.
fn unnamed(root: &impl IsA<gtk::Widget>) -> Vec<String> {
    let mut bad = vec![];
    for w in all::<gtk::Widget>(root) {
        let control = w.is::<gtk::Button>()
            || w.is::<gtk::Switch>()
            || w.is::<gtk::Scale>()
            || w.is::<gtk::DropDown>()
            || w.is::<gtk::SpinButton>()
            || w.is::<gtk::Entry>();
        // the +/- of a spin button and other built-in parts are GTK's own
        let inner = std::iter::successors(w.parent(), |p| p.parent()).any(|p| {
            p.is::<gtk::SpinButton>()
                || p.is::<gtk::DropDown>()
                || p.is::<adw::HeaderBar>()
                || p.is::<adw::PreferencesRow>()
                || p.is::<gtk::MenuButton>()
        });
        if control && !inner {
            let has = |p| gtk::test_accessible_has_property(&w, p);
            let rel = gtk::test_accessible_has_relation(&w, gtk::AccessibleRelation::LabelledBy);
            if !has(gtk::AccessibleProperty::Label) && !rel && texts(&w).trim().is_empty() {
                bad.push(format!("{} {:?}", w.type_().name(), w.css_classes()));
            }
        }
    }
    bad
}

async fn haste(app: &adw::Application, r: &Report, out: &Path) {
    let s = Scene::open(app, Kind::Haste).await;
    let win = s.ui.window.clone();
    r.is(s.log.take().is_empty(), "opening the window sends nothing to the mouse");
    r.is(
        !s.host.take().iter().any(|c| c.contains(&"eval".into()) || c[0] == "systemctl"),
        "and changes nothing on the desktop",
    );
    r.is(s.stored()["*"]["speed"] == -0.2, "nor in the settings");
    s.shot(out, "light").await;

    let drops: Vec<gtk::Button> =
        all::<gtk::Button>(&win).into_iter().filter(|b| b.has_css_class("cw-drop")).collect();
    drops[5].emit_clicked();
    wait(300).await;
    r.is(s.ui.mouse.look().rgb == (0x24, 0xd3, 0xe6), "a colour shows in the drawing at once");
    wait(900).await;
    r.is(s.log.take().is_empty(), "and nothing is sent");
    let helpers = |c: Vec<Vec<String>>| c.iter().filter(|c| c.last().is_some_and(|l| l == "--store-light")).count();
    r.is(helpers(s.host.take()) == 1, "by the window: that is left to a process of its own");
    r.is(keep::pending(&s.ctx) == Some((29, 169, 184)), "which knows the colour as it was dimmed");
    wait(300).await;
    r.is(texts(&win).contains("isn't saved in the mouse yet"), "a process that doesn't start is noticed");
    let busy = status::Lock::take(&status::runtime(&s.ctx, "clickwell-light.lock")).unwrap();
    button(&win, "Save it now").emit_clicked();
    let stage = |c: &str, stage: &str| {
        let t = json!({"color": c, "stage": stage}).to_string();
        std::fs::write(s.ctx.runtime.join("clickwell-light-state"), t).unwrap();
    };
    wait(1500).await;
    r.is(texts(&win).contains("The pointer then stops once, for about a second."), "the window says what comes");
    stage("1da9b8", "storing");
    wait(250).await;
    r.is(texts(&win).contains("Saving it in the mouse now. The pointer stops"), "and when it happens");
    std::fs::remove_file(s.ctx.dir().join("light-unsaved")).unwrap(); // what the process does
    stage("1da9b8", "stored");
    drop(busy);
    wait(250).await;
    r.is(texts(&win).contains("Saved in the mouse."), "and when it's done");
    let file = std::fs::read_to_string(s.ctx.dir().join("lighting.json")).unwrap();
    r.is(
        file == r#"{"color": "24d3e6", "brightness": 80, "effect": "solid"}"#,
        "lighting.json is written like Python does",
    );
    r.is(drops[5].has_css_class("chosen"), "the chosen colour is marked");
    s.shot(out, "light-lagoon").await;

    // whatever is changed by hand is asked for as picked: stored soon, not after a long rest
    let ask = s.ctx.runtime.join("clickwell-light-now");
    let asked = || std::fs::read_to_string(&ask).unwrap_or_default();
    s.ui.change_light(|l| l.brightness = 75);
    wait(300).await;
    r.is(asked() == "1b9eac", &format!("a new brightness is stored soon ({})", asked()));
    let on = all::<gtk::Switch>(&win).into_iter().find(|w| w.is_active() && w.is_mapped()).unwrap();
    for (active, rgb) in [(false, (0, 0, 0)), (true, (27, 158, 172))] {
        on.set_active(active);
        wait(300).await;
        let got = (asked(), keep::pending(&s.ctx));
        let want = (clickwell_core::hyperx::hex(rgb), Some(rgb));
        r.is(got == want, &format!("light on = {active} is stored soon {got:?}"));
    }
    std::fs::remove_file(s.ctx.dir().join("light-unsaved")).unwrap();
    std::fs::remove_file(&ask).unwrap();
    s.host.take();

    // `clickwell-rs --light` in a terminal, or the Python app, while the window is open
    let theirs = r#"{"color": "ff0000", "brightness": 40, "effect": "solid"}"#;
    settings::write_atomic(&s.ctx.dir().join("lighting.json"), theirs).unwrap();
    wait(400).await;
    let l = s.ui.light_now();
    r.is((l.rgb, l.brightness) == ((255, 0, 0), 40), "a colour set by another program shows in the window");
    r.is(s.ui.mouse.look().rgb == (255, 0, 0) && !drops[5].has_css_class("chosen"), "in the drawing and the page");
    r.is(keep::pending(&s.ctx).is_none() && s.host.take().is_empty(), "which sends nothing because of it");
    s.ui.change_light(|l| l.brightness = 80);
    wait(300).await;

    let scales = all::<gtk::Scale>(&win);
    for v in 0..60 {
        scales[0].set_value(f64::from(v) * 5.0);
        wait(10).await;
    }
    wait(1000).await;
    // the colour waiting for the mouse, which itself hears nothing
    let waiting = || (keep::pending(&s.ctx), s.log.take().is_empty());
    let last = clickwell_core::hyperx::scale(s.ui.light_now().rgb, 80);
    r.is(waiting() == (Some(last), true), "after many changes in a row the last one waits");
    scales[2].set_value(43.0);
    wait(1000).await;
    r.is(s.ui.light_now().brightness == 45 && waiting().1, "brightness goes in steps of 5");
    let entry = all::<gtk::Entry>(&win).remove(0);
    entry.set_text("#8f4bff");
    entry.emit_activate();
    wait(1000).await;
    r.is(
        waiting() == (Some(clickwell_core::hyperx::scale((0x8f, 0x4b, 0xff), 45)), true),
        "a typed colour code works",
    );
    entry.set_text("purple");
    entry.emit_activate();
    wait(100).await;
    r.is(entry.text() == "8f4bff" && s.log.take().is_empty(), "nonsense is refused and the field put back");

    let tiles: Vec<gtk::ToggleButton> =
        all::<gtk::ToggleButton>(&win).into_iter().filter(|b| b.has_css_class("cw-effect")).collect();
    r.is(tiles.len() == 3 && tiles[0].is_active(), "Still, Breathing and Rainbow are offered");
    tiles[2].set_active(true);
    wait(400).await;
    let unit = s.ctx.conf.join("systemd/user/clickwell-rs-filter.service");
    let on =
        std::fs::read_to_string(s.ctx.dir().join("lighting.json")).unwrap().contains(r#""soft_effect": "rainbow""#);
    r.is(on && unit.exists(), "Rainbow is saved and its service set up");
    r.is(texts(&win).contains("slow for up to 2 seconds when you pick it up"), "and its cost is said next to it");
    s.shot(out, "light-rainbow").await;
    tiles[0].set_active(true);
    let wall = button(&win, "Use it");
    wall.emit_clicked();
    wait(1000).await;
    let got = s.ui.light_now().rgb;
    r.is(got != (0x8f, 0x4b, 0xff) && waiting().1, &format!("the wallpaper's colour is used {got:?}"));
    let sw = all::<gtk::Switch>(&win);
    let page = wall.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
    page.vadjustment().set_value(9999.0);
    sw.last().unwrap().set_active(true);
    wait(500).await;
    r.is(
        std::fs::read_to_string(s.ctx.dir().join("lighting.json")).unwrap().contains(r#""power": {"enabled": true"#),
        "power-profile colours are saved",
    );
    s.shot(out, "light-power").await;
    page.vadjustment().set_value(0.0);
    sw[0].set_active(false);
    wait(1000).await;
    r.is(waiting() == (Some((0, 0, 0)), true), "the light can be switched off");
    s.shot(out, "light-off").await;
    sw[0].set_active(true);

    s.page("pointer").await;
    s.host.take();
    let speed = all::<gtk::Scale>(&win).remove(0);
    for v in [0.1, 0.2, 0.35] {
        speed.set_value(v);
    }
    wait(500).await;
    let calls: Vec<_> = s.host.take().iter().map(|c| c.join(" ")).collect();
    let file = std::fs::read_to_string(s.ctx.conf.join("hypr/clickwell.conf")).unwrap_or_default();
    let live = calls.iter().any(|c| c.starts_with("hyprctl"));
    let ok = s.stored()["*"]["speed"] == 0.35 && file.contains("0.35") && live;
    r.is(ok, &format!("speed is saved and applied {}", if ok { String::new() } else { format!("{calls:?} {file}") }));
    s.shot(out, "pointer").await;

    s.page("buttons").await;
    s.shot(out, "buttons").await;
    clickwell_app::pages::buttons::edit(&s.ui, "BTN_RIGHT");
    wait(500).await;
    s.shot(out, "buttons-edit").await;
    let d = win.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
    all::<gtk::DropDown>(&d)[0].set_selected(2);
    wait(50).await;
    all::<gtk::Entry>(&d)[0].set_text("super+tab");
    button(&d, "Save").emit_clicked();
    wait(600).await;
    r.is(
        s.stored()["*"]["remap"]["BTN_RIGHT"] == json!({"type": "key", "keys": "super+tab"}),
        "a button is remapped",
    );
    clickwell_app::pages::buttons::edit(&s.ui, "BTN_RIGHT");
    wait(500).await;
    let d = win.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
    all::<gtk::Entry>(&d)[0].set_text("super+nonsense");
    button(&d, "Save").emit_clicked();
    wait(600).await;
    r.is(s.stored()["*"]["remap"]["BTN_RIGHT"]["keys"] == "super+tab", "a wrong shortcut is not saved");

    s.page("clicks").await;
    s.shot(out, "clicks").await;
    let deb = all::<gtk::Scale>(&win).remove(0);
    let (single, butterfly) = modes(&win);
    r.is(single.is_active() && !butterfly.is_active() && deb.value() == 12.0, "a saved time shows as single clicks");
    r.is(texts(&win).contains("Turning on…"), "a filter that hasn't answered yet is starting");
    let board = Board::new(&s.ctx);
    let mut m = status::Mouse {
        name: "HyperX".into(),
        held: true,
        debounce_ms: 12,
        clicks: 100,
        passed: 98,
        stopped: 2,
        ..Default::default()
    };
    let show = |m: &status::Mouse| board.show(&Status { mice: vec![m.clone()], error: None });
    show(&m);
    wait(600).await;
    let t = texts(&win);
    r.is(
        t.contains("2\nextra clicks blocked\nOn and watching your mouse. 100 clicks"),
        "the filter's numbers are shown",
    );
    (m.clicks, m.passed, m.stopped, m.last_gap_ms) = (108, 105, 3, Some(4.0));
    let click = |at: f64, gap_ms, passed| status::Click { at, gap_ms, passed };
    m.recent = vec![click(2000.0, None, true), click(2000.2, Some(130.0), true), click(2000.3, Some(4.0), false)];
    show(&m);
    wait(400).await;
    r.is(
        texts(&win).contains("From the mouse 8   Passed on 7   Blocked 1"),
        "the click test compares the mouse with what was passed on",
    );
    let t = texts(&win);
    r.is(
        t.contains("4 ms, blocked\nBefore that: 130 ms, passed  ·  First click passed")
            && t.contains("Less than 15 ms"),
        "and says of each press how long the button was up and whether it passed",
    );
    s.shot(out, "clicks-working").await;
    s.host.take();
    go(&deb, 0.5).await;
    hand("mousedown 1").await;
    for ms in [30.0, 5.0, 300.0, 60.0] {
        deb.set_value(ms);
        wait(400).await;
        let warned = texts(&win).contains("double-clicking on purpose is blocked too");
        r.is(warned == (ms >= 100.0), &format!("{ms} ms: said that it blocks double-clicks: {warned}"));
    }
    let touched = |c: Vec<Vec<String>>| c.iter().any(|c| c[0] == "systemctl");
    r.is(!touched(s.host.take()), "no service is touched while dragging");
    hand("mouseup 1").await;
    wait(500).await;
    r.is(s.stored()["*"]["debounce_ms"] == 60 && !touched(s.host.take()), "a running filter isn't restarted either");
    butterfly.set_active(true);
    wait(500).await;
    let saved = |k: &str| s.stored()["*"][k].clone();
    r.is(saved("butterfly") == true && saved("debounce_ms") == 0, "butterfly is saved at once");
    r.is(!touched(s.host.take()), "and a running filter takes it over by itself");
    r.is(!deb.is_mapped() && texts(&win).contains("Turning on…"), "the slider goes, and the filter is awaited");
    let quick = (0..5).map(|i| click(2001.0 + 0.05 * f64::from(i), Some(8.0), true)).collect();
    let added = Some(clickwell_core::delay::Added { median: 38, p99: 61, p999: 90, worst: 240, reports: 9000 });
    m = status::Mouse { every: true, debounce_ms: 0, clicks: 113, passed: 110, recent: quick, added, ..m };
    show(&m);
    wait(400).await;
    let t = texts(&win);
    r.is(
        t.contains("On. Every press goes straight through.") && t.contains("Nothing is blocked."),
        "then it says so",
    );
    r.is(t.contains("8 ms, passed") && !t.contains("extra click"), "and the click test shows every press");
    r.is(t.contains("Adds 0.04 ms"), "the delay the filter measures is there");
    s.shot(out, "clicks-butterfly").await;
    drop(board);

    // the button in the panel, while the window is open and just changed something else
    s.page("pointer").await;
    all::<gtk::Scale>(&win).remove(0).set_value(0.4);
    clickwell_core::clickmode::switch(&s.ctx, None).unwrap();
    wait(700).await;
    r.is(saved("debounce_ms") == 60 && saved("speed") == 0.4, "switching from outside loses neither change");
    s.page("clicks").await;
    r.is(single.is_active() && deb.value() == 60.0, "the window follows, with the time from before");
    clickwell_core::clickmode::switch(&s.ctx, None).unwrap();
    wait(400).await;
    r.is(butterfly.is_active() && !deb.is_mapped(), "and follows back at once");
    s.host.take();

    s.host.reply("systemctl --user is-active clickwell-rs-filter.service", "failed\n");
    single.set_active(true);
    wait(4500).await;
    r.is(texts(&win).contains("Not working: it stopped with an error"), "a filter that can't start is reported");
    r.is(saved("debounce_ms") == 60 && deb.value() == 60.0, "single clicks have the time from before");
    s.shot(out, "clicks-failed").await;
    s.ui.pick_mouse("office-mouse");
    wait(300).await;
    r.is(single.is_active() && deb.value() == 60.0, "the switch is the same for every mouse");
    s.ui.pick_mouse("*");
    wait(300).await;
    // his case: 5, 80, 5, away and back
    for ms in [5.0, 80.0, 5.0] {
        deb.set_value(ms);
        wait(300).await;
    }
    butterfly.set_active(true);
    wait(300).await;
    single.set_active(true);
    wait(500).await;
    r.is(saved("debounce_ms") == 30 && deb.value() == 30.0, "a useless 5 ms isn't brought back, the usual time is");
    clickwell_core::clickmode::switch(&s.ctx, Some(clickwell_core::clickmode::Mode::Off)).unwrap();
    wait(400).await;
    let t = texts(&win);
    r.is(
        !single.is_active() && !butterfly.is_active() && t.contains("Neither is on."),
        "neither is said to be neither",
    );
    s.shot(out, "clicks-off").await;

    let dbl = all::<gtk::Scale>(&win).remove(0);
    let t = texts(&win);
    r.is(dbl.value() == 400.0, "the double-click time is the one apps really use, not what a file says");
    r.is(
        t.contains("Qt and KDE apps: 100 ms.") && t.contains("Some apps still have 100 ms"),
        "leftovers are pointed out",
    );
    s.host.take();
    dbl.set_value(150.0);
    wait(100).await;
    r.is(texts(&win).contains("150 ms is very short"), "a very short time is warned about");
    dbl.set_value(300.0);
    wait(800).await;
    let set = "gsettings set org.gnome.desktop.peripherals.mouse double-click 300";
    let calls: Vec<_> = s.host.take().iter().map(|c| c.join(" ")).collect();
    r.is(calls.iter().filter(|c| c.starts_with("gsettings set")).eq([set]), "it is set once, where GTK looks for it");
    let kde = std::fs::read_to_string(s.ctx.conf.join("kdeglobals")).unwrap();
    r.is(kde.contains("=300") && !texts(&win).contains("Some apps still"), "and in the files");
    if let Some(p) = dbl.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() {
        p.vadjustment().set_value(420.0);
    }
    s.shot(out, "clicks-double").await;

    wait(300).await;
    s.page("profiles").await;
    let gaming = all::<gtk::Switch>(&win).remove(0);
    gaming.set_active(true);
    wait(500).await;
    let p = clickwell_core::profiles::Profiles::load(&s.ctx);
    r.is(p.manual() == Some("Gaming"), "Gaming mode is switched on");
    button(&win, "New profile").emit_clicked();
    wait(500).await;
    r.is(clickwell_core::profiles::Profiles::load(&s.ctx).list().contains_key("New profile"), "a profile is added");
    s.shot(out, "profiles").await;

    s.page("tools").await;
    s.shot(out, "tools").await;
    r.is(
        texts(&win).contains("0.3143") && texts(&win).contains("51.95 cm"),
        "the calculator shows CS2 1.0 as Valorant 0.3143",
    );
    WidgetExt::activate_action(&win, "win.health", None).unwrap();
    wait(600).await;
    s.shot(out, "health").await;
    win.visible_dialog().unwrap().force_close();
    wait(300).await;

    // names, small sizes, keyboard, light mode, no animations
    for (key, _) in PAGES {
        s.page(key).await;
        let bad = unnamed(&win);
        r.is(bad.is_empty(), &format!("every control on {key} has a name {bad:?}"));
    }
    for (w, h) in [(360, 720), (340, 420)] {
        s.size(w + 10, h + 10).await; // GTK keeps room for its own shadow on this display
        for (key, _) in PAGES {
            s.page(key).await;
            if let Some(v) = all::<gtk::Stack>(&win).first().and_then(|s| s.visible_child()) {
                let min = v.measure(gtk::Orientation::Horizontal, -1).0;
                r.is(min <= w, &format!("{key} can be {min} wide"));
            }
            let need = win.measure(gtk::Orientation::Horizontal, -1).0;
            r.is(win.width() == w && need <= w, &format!("{key} fits {w}x{h} (needs {need}, is {})", win.width()));
            if h == 720 {
                s.shot(out, &format!("narrow-{key}")).await;
            }
        }
        s.page("light").await;
        s.shot(out, &format!("small-{w}x{h}")).await;
    }
    s.size(980, 720).await;
    s.page("light").await;
    s.tabs()[0].grab_focus();
    let mut seen = vec![];
    for _ in 0..60 {
        win.child_focus(gtk::DirectionType::TabForward);
        if let Some(f) = gtk::prelude::GtkWindowExt::focus(&win) {
            if seen.contains(&f) {
                break;
            }
            seen.push(f);
        }
    }
    r.is(
        seen.iter().filter(|w| w.has_css_class("cw-drop")).count() >= 12,
        &format!("Tab reaches the colours ({} stops)", seen.len()),
    );
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
    for key in ["light", "buttons", "profiles"] {
        s.page(key).await;
        s.shot(out, &format!("lightmode-{key}")).await;
    }
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
    let set = gtk::Settings::default().unwrap();
    set.set_gtk_enable_animations(false);
    s.page("light").await;
    let tiles: Vec<gtk::ToggleButton> =
        all::<gtk::ToggleButton>(&win).into_iter().filter(|b| b.has_css_class("cw-effect")).collect();
    tiles[1].set_active(true);
    wait(200).await;
    s.ui.mouse.animate();
    r.is(!s.ui.mouse.is_animating(), "with animations off the drawing keeps still");
    set.set_gtk_enable_animations(true);
    s.ui.mouse.animate();
    r.is(s.ui.mouse.is_animating(), "with animations on it breathes");

    // closing right after a change must not lose it
    s.page("pointer").await;
    all::<gtk::Scale>(&win).remove(0).set_value(-0.75);
    win.close();
    r.is(s.stored()["*"]["speed"] == -0.75, "a change made just before closing is kept");
}

/// The switch and the sliders worked with a real pointer, wheel and keys.
async fn by_hand(app: &adw::Application, r: &Report, out: &Path) {
    let s = Scene::open(app, Kind::Haste).await;
    let win = s.ui.window.clone();
    s.page("clicks").await;
    println!("window: {}x{}, {:?}", win.width(), win.height(), win.surface_transform());
    let deb = all::<gtk::Scale>(&win).remove(0);
    let (single, butterfly) = modes(&win);
    let ms = |s: &Scene| s.stored()["*"]["debounce_ms"].as_i64().unwrap_or(-1);
    let started =
        |s: &Scene| s.host.take().iter().any(|c| c.join(" ").contains("restart clickwell-rs-filter.service"));
    let page = deb.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();

    go(&butterfly, 0.5).await;
    hand("click 1").await;
    wait(600).await;
    let on = s.stored()["*"]["butterfly"] == true;
    r.is(on && !single.is_active() && ms(&s) == 0 && !deb.is_mapped(), "a click chooses butterfly");
    r.is(started(&s), "and starts the filter, which it needs");
    go(&single, 0.5).await;
    hand("click 1").await;
    let t = std::time::Instant::now();
    while !started(&s) && t.elapsed().as_secs() < 3 {
        wait(20).await;
    }
    let board = Board::new(&s.ctx); // what the service does
    let m = status::Mouse { held: true, debounce_ms: 12, clicks: 1, passed: 1, ..Default::default() };
    board.show(&Status { mice: vec![m], error: None });
    while !texts(&win).contains("On and watching your mouse. 1 click so far") && t.elapsed().as_secs() < 3 {
        wait(20).await;
    }
    let took = t.elapsed().as_millis();
    r.is(
        ms(&s) == 12 && took < 1500,
        &format!("another click goes back to single, and {took} ms later it is seen working"),
    );
    drop(board);

    // the click test without a filter: what arrives
    let pad = all::<gtk::Box>(&win).into_iter().find(|b| b.has_css_class("cw-pad")).unwrap();
    wait(300).await;
    go(&pad, 0.5).await;
    for _ in 0..2 {
        hand("mousedown 1").await;
        hand("mouseup 1").await;
    }
    wait(200).await;
    let t = texts(&win);
    r.is(t.contains(" ms, passed\nBefore that:"), "the click test shows how long the button was up");
    go(&deb, 0.09).await;

    s.host.take();
    let moves = [("dragged right", 0.09, 0.9), ("dragged to the end", 0.9, 0.0), ("dragged from the end", 0.02, 0.6)];
    for (what, from, to) in moves.into_iter().chain([("clicked on its track", 0.3, 0.3)]) {
        drag(&deb, from, to).await;
        wait(600).await;
        let (v, now, on) = (deb.value().round() as i64, ms(&s), started(&s));
        let ok = v == now && (now - (5.0 + to * 295.0) as i64).abs() < 16 && now >= 5 && on;
        r.is(ok, &format!("time {what}: slider {v}, saved {now}, service started {on}"));
    }
    r.is(single.is_active(), "the slider can't change the mode");
    s.shot(out, "by-hand").await;
    hand("key Right").await;
    hand("key Right").await;
    wait(600).await;
    r.is(deb.value().round() as i64 == ms(&s) && started(&s), &format!("time with the arrow keys: {}", ms(&s)));
    let before = (ms(&s), deb.value());
    go(&deb, 0.5).await;
    hand("click --repeat 3 5").await;
    wait(500).await;
    let scrolled = page.vadjustment().value() > 0.0;
    r.is((ms(&s), deb.value()) == before && scrolled, "the wheel scrolls the page and changes nothing");
    for (what, button) in [("left", 6), ("right", 7), ("up", 4)] {
        page.vadjustment().set_value(0.0);
        wait(100).await;
        go(&deb, 0.5).await;
        hand(&format!("click --repeat 5 {button}")).await;
        wait(400).await;
        r.is((ms(&s), deb.value()) == before, &format!("scrolling {what} over it changes nothing: {}", deb.value()));
    }
    page.vadjustment().set_value(0.0);
    wait(200).await;

    // nothing else moves it during a drag: looking for mice again, another device showing up
    go(&deb, 0.3).await;
    hand("mousedown 1").await;
    go(&deb, 0.7).await;
    s.ui.look();
    wait(400).await;
    if std::env::var_os("CLICKWELL_UI_HAND").is_some() {
        hand("plug").await;
        wait(300).await;
        hand("unplug").await;
    }
    s.ui.tell(clickwell_app::ui::News::Settings);
    wait(300).await;
    let middle = deb.value();
    go(&deb, 0.8).await;
    hand("mouseup 1").await;
    wait(600).await;
    let ok =
        (middle - 211.5).abs() < 16.0 && (deb.value() - 241.0).abs() < 16.0 && ms(&s) == deb.value().round() as i64;
    r.is(ok, &format!("a drag goes on through all that: {middle}, then {}", deb.value()));

    s.host.take();
    // a release that got lost must not keep the filter from starting
    s.ui.pressed.set(Some(std::time::Instant::now()));
    deb.set_value(33.0);
    go(&deb, 0.7).await;
    wait(700).await;
    r.is(ms(&s) == 33 && started(&s), "a lost button release holds nothing up");
    let no = Output { code: 1, err: "Unit is broken".into(), ..Default::default() };
    s.host.replies.lock().unwrap().insert("systemctl --user restart clickwell-rs-filter.service".into(), no);
    drag(&deb, 0.1, 0.75).await;
    wait(600).await;
    let shown = texts(&win).contains("Unit is broken");
    r.is(
        ms(&s) == deb.value().round() as i64 && shown,
        "the time is kept when the filter can't start, and the window says why",
    );

    s.page("light").await;
    s.log.take();
    let hue = all::<gtk::Scale>(&win).remove(0);
    go(&hue, 0.2).await;
    hand("mousedown 1").await;
    for i in 0..12 {
        go(&hue, 0.2 + 0.05 * f64::from(i)).await;
        wait(100).await;
    }
    let (held, said) = (s.log.take(), keep::pending(&s.ctx).is_some() || !texts(&win).contains("when you let go"));
    hand("mouseup 1").await;
    let t = std::time::Instant::now();
    while keep::pending(&s.ctx).is_none() && t.elapsed().as_secs() < 2 {
        wait(5).await;
    }
    println!("     let go, and {} ms later the process is told", t.elapsed().as_millis());
    wait(100).await;
    let after = s.log.take();
    r.is(held.is_empty() && !said, &format!("while a colour is dragged the mouse is left alone {held:?}"));
    r.is(after.is_empty() && keep::pending(&s.ctx).is_some(), &format!("let go, it is on its way {after:?}"));
    std::fs::write(s.ctx.runtime.join("clickwell-light-problem"), "odd").unwrap();
    wait(700).await;
    r.is(texts(&win).contains("Couldn't put the colour in the mouse: odd."), "a store that fails is reported");
    s.close().await;
}

/// Frames the window draws while something happens. Each costs the compositor one too.
struct Frames(gtk::gdk::FrameClock, Option<glib::SignalHandlerId>, Rc<Cell<u32>>);

impl Frames {
    fn count(win: &adw::ApplicationWindow) -> Frames {
        let (clock, n) = (win.frame_clock().unwrap(), Rc::new(Cell::new(0)));
        let c = n.clone();
        let id = clock.connect_paint(move |_| c.set(c.get() + 1));
        Frames(clock, Some(id), n)
    }
    /// How many since the last look.
    fn take(&self, what: &str) -> u32 {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        println!("mark {t:.3} {what}: {} frames", self.2.get());
        self.2.take()
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.0.disconnect(self.1.take().unwrap());
    }
}

/// What the window costs when the pointer is on it. The desktop's compositor pays for each frame.
async fn drawing(app: &adw::Application, r: &Report) {
    let s = Scene::open(app, Kind::Haste).await;
    let win = s.ui.window.clone();
    hand("mousemove 1190 890").await;
    wait(1500).await;
    let f = Frames::count(&win);
    let few = |what: &str, most: u32| {
        let n = f.take(what);
        r.is(n <= most, &format!("{what}: {n} frames, at most {most}"));
    };
    for (key, _) in PAGES {
        s.page(key).await;
        wait(900).await;
        few(&format!("opening {key}"), 4);
        wait(1500).await;
        few(&format!("nothing happens on {key}"), 0);
    }
    for key in ["light", "clicks"] {
        s.page(key).await;
        wait(900).await;
        f.take("-");
        for i in 0..60 {
            hand(&format!("mousemove {} {}", 60 + i % 2, 120 + 8 * i)).await;
        }
        few(&format!("the pointer moves over the drawing, {key}"), 0);
        for i in 0..60 {
            hand(&format!("mousemove {} {}", 640 + 3 * i, 100 + 9 * i)).await;
        }
        wait(400).await;
        few(&format!("60 moves over the page, {key}"), 14);
    }
    s.page("light").await;
    wait(900).await;
    f.take("-");
    let drops: Vec<gtk::Button> =
        all::<gtk::Button>(&win).into_iter().filter(|b| b.has_css_class("cw-drop")).collect();
    drops[5].emit_clicked();
    wait(400).await;
    few("one colour", 4);
    wait(1500).await;
    few("after it", 1);
    let hue = all::<gtk::Scale>(&win).remove(0);
    drag(&hue, 0.2, 0.8).await;
    f.take("a drag in 12 steps");
    wait(1500).await;
    few("after it", 3);
    // values far quicker than a screen shows them
    s.ui.follows.take();
    let t = std::time::Instant::now();
    for i in 0..300 {
        hue.set_value(f64::from(i));
        wait(3).await;
    }
    f.take("300 colours in a row");
    let most = t.elapsed().as_millis() as u32 / 50 + 2;
    let drawn = s.ui.follows.take();
    r.is(drawn <= most, &format!("300 colours in a row redraw the mouse {drawn} times, at most {most}"));
    wait(200).await;
    r.is(s.ui.mouse.look().rgb == s.ui.light_now().rgb, "and the last one is drawn");
    go(&s.ui.mouse, 0.5).await;
    wait(500).await;
    f.take("-");
    hand("click 1").await;
    wait(1500).await;
    few("a click on the drawing", 8);
    let tiles: Vec<gtk::ToggleButton> =
        all::<gtk::ToggleButton>(&win).into_iter().filter(|b| b.has_css_class("cw-effect")).collect();
    tiles[1].set_active(true);
    wait(2000).await;
    r.is(f.take("breathing") > 20, "a chosen effect is played");
    wait(8000).await;
    f.take("-");
    wait(1500).await;
    few("ten seconds later", 0);
    gtk::Settings::default().unwrap().set_gtk_enable_animations(false);
    wait(200).await;
    f.take("-");
    hand("click 1").await;
    wait(500).await;
    few("a click with animations off", 1);
    gtk::Settings::default().unwrap().set_gtk_enable_animations(true);
    drop(f);
    s.close().await;
}

/// A colour that never got into the mouse, because the laptop was switched off just then.
async fn left_over(app: &adw::Application, r: &Report) {
    let s = Scene::open(app, Kind::Haste).await;
    keep::queue(&s.ctx, (0, 0, 255)).unwrap();
    s.host.take();
    s.ui.look();
    wait(600).await;
    let sent = |s: &Scene| s.host.take().iter().filter(|c| c.last().is_some_and(|l| l == "--store-light")).count();
    let (n, t) = (sent(&s), texts(&s.ui.window));
    r.is(n == 0 && t.contains("isn't saved in the mouse yet"), "opening the window says so, and changes nothing");
    button(&s.ui.window, "Save it now").emit_clicked();
    wait(200).await;
    r.is(sent(&s) == 1, "a button does");
    s.close().await;
}

async fn gaming(app: &adw::Application, r: &Report, out: &Path) {
    let s = Scene::open(app, Kind::Gaming).await;
    let win = s.ui.window.clone();
    s.shot(out, "gaming-light").await;
    let tiles: Vec<gtk::ToggleButton> =
        all::<gtk::ToggleButton>(&win).into_iter().filter(|b| b.has_css_class("cw-effect")).collect();
    r.is(tiles.len() == 3 && tiles[2].is_active(), "the mouse's own effects are listed, the stored one chosen");
    tiles[1].set_active(true);
    wait(1000).await;
    r.is(s.log.take() == ["save #24d3e6 100% on Colour cycle"], "a hardware effect is stored in the mouse");
    r.is(texts(&win).contains("72 %"), "the battery is shown");
    s.page("pointer").await;
    button(&win, "1600").emit_clicked();
    wait(700).await;
    r.is(s.log.take() == ["dpi 1600"], "a DPI preset is set");
    all::<gtk::DropDown>(&win)[0].set_selected(1);
    wait(200).await;
    r.is(s.log.take() == ["rate 250"], "the report rate is set");
    s.shot(out, "gaming-pointer").await;
    s.ui.pick_mouse("office-mouse");
    wait(400).await;
    r.is(
        s.ui.hw.borrow().as_ref().is_some_and(|h| h.info.name == "Office Mouse"),
        "picking a mouse picks its hardware too",
    );
    all::<gtk::Scale>(&win)[0].set_value(0.5);
    wait(500).await;
    let st = s.stored();
    r.is(st["office-mouse"]["speed"] == 0.5 && st["*"]["speed"] == -0.2, "a mouse can have its own speed");
    s.page("light").await;
    r.is(texts(&win).contains("no light to control"), "a mouse without light says so");
    s.close().await;
}

async fn glorious(app: &adw::Application, r: &Report, out: &Path) {
    let s = Scene::open(app, Kind::Glorious).await;
    let win = s.ui.window.clone();
    let says = |t: &str| texts(&win).contains(t);
    r.is(says("Light not known yet") && says("can't read this mouse's light"), "an unknown light is not made up");
    r.is(!says("DPI levels not saved"), "no bar on the page that opens");
    r.is(!says("Follow the power profile"), "nothing is offered that changes this mouse by itself");
    s.shot(out, "glorious-light-unknown").await;
    s.page("pointer").await;
    r.is(says("DPI levels") && says("maker's defaults, not what is in your mouse"), "defaults are called defaults");
    r.is(!says("In the mouse"), "and there is no second DPI control");
    s.ui.look();
    wait(600).await;
    r.is(s.log.take().is_empty(), "opening, looking around and looking for mice again send nothing");
    s.size(980, 860).await;
    s.shot(out, "glorious-dpi-defaults").await;
    // his window: tiled, 758x448; and the smallest one
    let in_reach = |text: &str| {
        let b = button(&win, text);
        let at = b.compute_bounds(&win).unwrap();
        let (x, y) = (f64::from(at.x() + at.width() / 2.0), f64::from(at.y() + at.height() / 2.0));
        let hit = win.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|w| w == b || w.is_ancestor(&b));
        hit && at.x() >= 0.0
            && at.x() + at.width() <= win.width() as f32
            && at.y() + at.height() <= win.height() as f32
    };
    let title_at = || {
        let t = all::<gtk::Label>(&win).into_iter().find(|l| l.label() == "DPI levels").unwrap();
        t.compute_bounds(&win).unwrap().y() as i32
    };
    s.size(758, 448).await;
    r.is(says("DPI levels not saved to the mouse yet."), "before the first save it says so");
    r.is(in_reach("Save to mouse") && button(&win, "Save to mouse").is_sensitive(), "758x448: Save in reach at once");
    r.is(!says("Undo changes"), "and nothing to undo yet");
    r.is((0..330).contains(&title_at()), &format!("758x448: the levels come first ({})", title_at()));
    s.shot(out, "glorious-small-unsaved-new").await;
    s.page("light").await;
    r.is(!says("Save to mouse"), "untouched levels don't follow to other pages");
    r.is(says("Lights dark? Unplug the mouse and plug it back in."), "the hint about dark lights");
    s.shot(out, "glorious-small-light").await;
    s.page("pointer").await;

    let spins = || all::<gtk::SpinButton>(&win);
    let marks = || {
        let on = all::<gtk::CheckButton>(&win);
        on.into_iter().filter(|c| c.label().is_some_and(|l| l.starts_with("Level"))).collect::<Vec<_>>()
    };
    let gone = |i: usize| {
        let is =
            |b: &gtk::Button| b.icon_name().is_some_and(|n| n == "user-trash-symbolic") && b.has_css_class("flat");
        all::<gtk::Button>(&win).into_iter().filter(is).nth(i).unwrap()
    };
    let values = || spins().iter().map(|s| s.value() as u32).collect::<Vec<_>>();
    r.is(values() == [400, 800, 1600, 3200] && marks()[2].is_active(), "four levels, 1600 marked");
    spins()[1].set_text("950");
    r.is(says("not saved to the mouse yet") && says("Undo changes"), "typing shows as unsaved");
    for (w, h) in [(758, 448), (480, 420), (340, 420)] {
        s.size(w, h).await;
        r.is(in_reach("Save to mouse") && in_reach("Undo changes"), &format!("{w}x{h}: Save and Undo in reach"));
        s.shot(out, &format!("glorious-bar-{w}x{h}")).await;
        s.down().await;
        r.is(in_reach("Save to mouse") && in_reach("Undo changes"), &format!("{w}x{h}: also scrolled down"));
        s.shot(out, &format!("glorious-bar-{w}x{h}-down")).await;
        s.page("buttons").await;
        r.is(in_reach("Save to mouse") && in_reach("Undo changes"), &format!("{w}x{h}: also on another page"));
        s.page("pointer").await;
    }
    r.is(s.log.take().is_empty(), "and still nothing is sent");
    s.size(980, 860).await;
    spins()[1].update();
    spins()[2].spin(gtk::SpinType::StepForward, 50.0);
    button(&win, "Add a level").emit_clicked();
    wait(150).await;
    r.is(values() == [400, 950, 1650, 3200, 6400], "levels are typed, stepped and added");
    button(&win, "Add a level").emit_clicked();
    wait(150).await;
    r.is(!button(&win, "Add a level").is_sensitive() && spins().len() == 6, "six is the most");
    gone(5).emit_clicked();
    wait(150).await;
    marks()[1].set_active(true);
    all::<gtk::DropDown>(&win).last().unwrap().set_selected(2);
    wait(1500).await;
    r.is(s.log.take().is_empty() && says("not saved to the mouse yet"), "nothing is sent before Save");
    s.ui.look();
    wait(600).await;
    r.is(values() == [400, 950, 1650, 3200, 6400], "looking for mice again keeps the edits");
    s.down().await;
    s.shot(out, "glorious-dpi-unsaved").await;

    spins()[0].set_text("99999");
    r.is(says("A DPI is a number from 100 to 26000."), "a number the mouse doesn't have is said");
    r.is(!button(&win, "Save to mouse").is_sensitive(), "and can't be saved");
    spins()[0].update();
    r.is(
        values()[0] == 400 && button(&win, "Save to mouse").is_sensitive(),
        "leaving the field brings the old one back",
    );
    spins()[0].set_text("");
    spins()[0].update();
    r.is(values()[0] == 400, "also when it was emptied");

    std::fs::write(s.ctx.home.join("unplugged"), "").unwrap();
    button(&win, "Save to mouse").emit_clicked();
    wait(500).await;
    r.is(s.log.take() == ["refused"], "without a mouse a save is tried once");
    r.is(says("the mouse isn't connected. Your changes are still here."), "the error is said");
    r.is(values() == [400, 950, 1650, 3200, 6400], "and the edits stay");
    s.shot(out, "glorious-dpi-error").await;
    std::fs::remove_file(s.ctx.home.join("unplugged")).unwrap();
    button(&win, "Save to mouse").emit_clicked();
    button(&win, "Save to mouse").emit_clicked();
    r.is(says("Sending…"), "a save is shown while it runs");
    wait(500).await;
    r.is(
        s.log.take() == ["levels 400 950 1650 3200 6400 on 2 at 500, profile 1"],
        "one save is one write of everything",
    );
    r.is(
        says("Sent to mouse.") && says("This is what Clickwell last sent."),
        "and says no more than that it was sent",
    );
    r.is(!says("Undo changes"), "nothing is left to undo");
    s.page("light").await;
    r.is(!says("Save to mouse"), "after saving the bar stays on its page");
    s.page("pointer").await;
    r.is(says("No unsaved changes."), "and tells how things are");
    button(&win, "Save to mouse").emit_clicked();
    wait(500).await;
    r.is(s.log.take().len() == 1, "the same list can be saved again");
    s.shot(out, "glorious-dpi").await;

    gone(1).emit_clicked();
    wait(150).await;
    r.is(values() == [400, 1650, 3200, 6400] && marks()[1].is_active(), "removing the marked level marks the next");
    r.is(says("Unsaved DPI changes."), "later edits are called unsaved");
    button(&win, "Undo changes").emit_clicked();
    wait(150).await;
    r.is(values() == [400, 950, 1650, 3200, 6400] && marks()[1].is_active(), "undo goes back to what was sent");
    for _ in 0..4 {
        gone(0).emit_clicked();
        wait(100).await;
    }
    r.is(values() == [6400] && !gone(0).is_sensitive(), "the last level stays");
    button(&win, "Undo changes").emit_clicked();
    wait(150).await;
    r.is(s.log.take().is_empty(), "none of that is sent");
    r.is(unnamed(&win).is_empty(), &format!("every control has a name {:?}", unnamed(&win)));
    s.size(340, 640).await;
    let fits = win.content().map_or(0, |c| c.measure(gtk::Orientation::Horizontal, -1).0);
    r.is(fits <= win.width(), &format!("it fits a narrow window ({fits} of {})", win.width()));
    s.down().await;
    s.shot(out, "glorious-dpi-narrow").await;
    s.size(980, 720).await;
    s.page("light").await;
    let drops: Vec<gtk::Button> =
        all::<gtk::Button>(&win).into_iter().filter(|b| b.has_css_class("cw-drop")).collect();
    drops[5].emit_clicked();
    r.is(s.ui.mouse.look().rgb == (0x24, 0xd3, 0xe6), "a colour shows in the drawing at once");
    wait(600).await;
    r.is(s.log.take() == ["light 4 (36, 211, 230) 100"], "and is sent right away, once");
    r.is(says("Sent to mouse."), "which is said");
    drag(&all::<gtk::Scale>(&win)[0], 0.1, 0.8).await;
    wait(600).await;
    r.is(s.log.take().len() == 1, "a slider dragged along sends only where it is let go");
    s.shot(out, "glorious-light").await;
    std::fs::write(s.ctx.home.join("unplugged"), "").unwrap();
    drops[0].emit_clicked();
    wait(600).await;
    r.is(s.log.take() == ["refused"] && says("The mouse didn't get this."), "a colour that failed isn't called sent");
    std::fs::remove_file(s.ctx.home.join("unplugged")).unwrap();
    button(&win, "Send it again").emit_clicked();
    wait(400).await;
    r.is(s.log.take() == ["light 4 (255, 122, 60) 100"] && says("Sent to mouse."), "and can be sent again");
    let kept = glorious::sent_tuning(&s.ctx).unwrap();
    r.is(kept.levels.len() == 5 && kept.active == 1, "the levels sent are on file, untouched by the light");
    let store = |c: Vec<Vec<String>>| c.iter().any(|c| c.last().is_some_and(|l| l == "--store-light"));
    r.is(!store(s.host.take()) && keep::pending(&s.ctx).is_none(), "the HyperX's way of storing isn't used");
    s.close().await;
}

async fn states(app: &adw::Application, r: &Report, out: &Path) {
    let want = [
        (Kind::NoMouse, "No mouse found", "state-no-mouse"),
        (Kind::NoLight, "No lighting support for this mouse", "state-no-light"),
        (Kind::ReadOnly, "No permission to change the light", "state-no-permission"),
    ];
    for (k, text, file) in want {
        let s = Scene::open(app, k).await;
        r.is(texts(&s.ui.window).contains(text), &format!("{k:?}: {text}"));
        s.page("pointer").await;
        r.is(!texts(&s.ui.window).contains("Save to mouse"), &format!("{k:?}: no bar for DPI levels"));
        s.page("light").await;
        s.shot(out, file).await;
        s.close().await;
    }
    let s = Scene::open(app, Kind::NoDesktop).await;
    s.page("pointer").await;
    r.is(texts(&s.ui.window).contains("This desktop isn't supported here"), "an unsupported desktop is explained");
    s.shot(out, "state-no-desktop").await;
    s.close().await;
}

fn main() {
    let Some(out) = std::env::var_os("CLICKWELL_UI_TEST").map(PathBuf::from) else {
        println!("skipped: run tests/ui/run.sh");
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    // GTK would go on running after a panic in one of its callbacks
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        usual(p);
        std::process::exit(101);
    }));
    let app = adw::Application::builder()
        .application_id("io.github.dork40.ClickwellTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let failed = Rc::new(Cell::new(u32::MAX));
    let f = failed.clone();
    app.connect_activate(move |app| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
        let (app, hold, out, f) = (app.clone(), app.hold(), out.clone(), f.clone());
        glib::spawn_future_local(async move {
            let r = Report(Cell::new(0));
            if std::env::var_os("CLICKWELL_UI_HAND").is_some() {
                by_hand(&app, &r, &out).await;
                println!("{} failed", r.0.get());
                std::process::exit(i32::from(r.0.get() != 0));
            }
            drawing(&app, &r).await;
            if std::env::var_os("CLICKWELL_UI_DRAWING").is_some() {
                std::process::exit(0);
            }
            by_hand(&app, &r, &out).await;
            haste(&app, &r, &out).await;
            left_over(&app, &r).await;
            gaming(&app, &r, &out).await;
            glorious(&app, &r, &out).await;
            states(&app, &r, &out).await;
            f.set(r.0.get());
            drop(hold);
            app.quit();
        });
    });
    app.run_with_args(&[] as &[&str]);
    println!("{} failed", failed.get());
    std::process::exit(i32::from(failed.get() != 0));
}
