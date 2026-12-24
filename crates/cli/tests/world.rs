//! The real program, end to end, in a world of its own: a private D-Bus, a temporary home, and
//! a PATH with nothing but stand-ins for the desktop's tools.

use futures_lite::StreamExt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let w = World { dir: tempfile::tempdir().unwrap() };
        std::fs::create_dir_all(w.p("bin")).unwrap();
        std::fs::create_dir_all(w.p("cfg/clickwell")).unwrap();
        std::fs::create_dir_all(w.p("cfg/hypr")).unwrap();
        std::fs::write(w.p("cfg/hypr/hyprland.lua"), "-- mine\n").unwrap();
        // writes down every call; reports one mouse
        let log = w.p("log");
        let hyprctl = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\n[ \"$1\" = devices ] && echo '{{\"mice\":[{{\"name\":\"fake-mouse\"}}]}}'\nexit 0\n",
            log.display()
        );
        for (name, text) in [("hyprctl", hyprctl.as_str()), ("systemctl", "#!/bin/sh\nexit 3\n")] {
            std::fs::write(w.p("bin").join(name), text).unwrap();
            std::fs::set_permissions(w.p("bin").join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        w
    }

    fn p(&self, s: &str) -> PathBuf {
        self.dir.path().join(s)
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_clickwell-rs"));
        c.args(args).env_clear().stdin(Stdio::null()).envs([
            ("HOME", self.p("")),
            ("XDG_CONFIG_HOME", self.p("cfg")),
            ("XDG_RUNTIME_DIR", self.p("")),
            ("PATH", self.p("bin")),
            ("CLICKWELL_NO_HARDWARE", "1".into()),
            ("CLICKWELL_ONLY_PHYS", "no-such-device".into()),
            ("CLICKWELL_POWER_SUPPLY", self.p("none")),
            ("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent".into()),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent".into()),
            ("HYPRLAND_INSTANCE_SIGNATURE", "test".into()),
        ]);
        c
    }

    fn run(&self, args: &[&str]) -> (i32, String) {
        let Output { status, stdout, .. } = self.cmd(args).output().unwrap();
        (status.code().unwrap_or(-1), String::from_utf8(stdout).unwrap())
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.p("cfg/clickwell").join(name), text).unwrap();
    }

    /// Wait until hyprctl was called with this text.
    fn hears(&self, what: &str) {
        let end = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(self.p("log")).unwrap_or_default().contains(what) {
            assert!(Instant::now() < end, "never heard {what:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(self.p("log"), "").unwrap();
    }
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn commands() {
    let w = World::new();
    assert_eq!(w.run(&["--version"]), (0, format!("{}\n", env!("CARGO_PKG_VERSION"))));
    assert_eq!(w.run(&["--status", "gaming"]), (0, "0\n".into()));
    assert_eq!(w.run(&["--toggle", "GAMING"]), (0, "1\n".into()));
    w.hears("accel_profile = \"flat\"");
    assert_eq!(w.run(&["--status"]), (0, "1\n".into()));
    assert_eq!(w.run(&["--toggle"]), (0, "0\n".into()));
    assert_eq!(w.run(&["--toggle", "nope"]).0, 2);
    assert_eq!(w.run(&["--battery"]), (0, "[]\n".into()));
    let none = "{\"text\": \"\", \"tooltip\": \"No wireless mouse battery found\", \"class\": \"none\"}\n";
    assert_eq!(w.run(&["--battery", "--waybar"]), (0, none.into()));
    assert_eq!(w.run(&["--power-state", "turbo"]), (0, String::new()));
    assert_eq!(std::fs::read_to_string(w.p("clickwell-power-state")).unwrap(), "turbo\n");
    assert_eq!(w.run(&["--power-state"]).0, 0);
    assert!(!w.p("clickwell-power-state").exists());
    assert_eq!(w.run(&["--power-state", "warp"]).0, 2);
    assert_eq!(w.run(&["--filter"]), (0, "clickwell-filter: nothing to do\n".into()));
    assert_eq!(w.run(&["--light", "ff8800"]).0, 1); // no such mouse here
    assert_eq!(w.run(&["--light", "orange"]).0, 2);
    assert!(w.run(&["--health"]).1.contains("[ok] Desktop detected: Hyprland"));
}

#[test]
fn the_click_mode_from_a_panel_button() {
    let w = World::new();
    // answers yes to everything, like a systemd that works
    std::fs::write(w.p("bin/systemctl"), "#!/bin/sh\nexit 0\n").unwrap();
    w.write("settings.json", "{\"*\": {\"speed\": 0.25, \"debounce_ms\": 0}}");
    let saved = |k: &str| {
        let t = std::fs::read_to_string(w.p("cfg/clickwell/settings.json")).unwrap();
        serde_json::from_str::<serde_json::Value>(&t).unwrap()["*"][k].clone()
    };
    let mode = |args: &[&str]| w.run(&[&["--click-mode"], args].concat());
    assert_eq!(mode(&[]), (0, "off\n".into()));
    assert_eq!(saved("debounce_ms"), 0); // asking changes nothing
    assert_eq!(mode(&["toggle"]), (0, "butterfly\n".into()));
    assert_eq!(mode(&["toggle"]), (0, "single\n".into()));
    assert_eq!(saved("debounce_ms"), 30);
    assert_eq!(mode(&["toggle"]), (0, "butterfly\n".into()));
    assert_eq!((saved("debounce_ms"), saved("butterfly"), saved("speed")), (0.into(), true.into(), 0.25.into()));
    assert_eq!(mode(&[]), (0, "butterfly\n".into()));
    assert!(w.p("cfg/systemd/user/clickwell-rs-filter.service").exists());
    assert_eq!(mode(&["butterfly"]), (0, "butterfly\n".into()));
    assert_eq!(mode(&["single"]), (0, "single\n".into()));
    assert_eq!(mode(&["off"]), (0, "off\n".into()));
    assert_eq!(mode(&["gaming"]).0, 2);
    assert_eq!(mode(&[]), (0, "off\n".into()));
}

#[test]
fn settings_travel_in_one_file() {
    let (a, b) = (World::new(), World::new());
    a.write("settings.json", "{\"*\": {\"speed\": 0.25}}");
    let file = a.p("x.clickwell.json");
    let f = file.to_str().unwrap();
    assert_eq!(a.run(&["--export", f]), (0, "exported: settings.json\n".into()));
    assert_eq!(a.run(&["--export"]).0, 2);
    let summary = "1 file(s), settings for 1 mouse entry: settings.json\n";
    let no = format!("{summary}not imported (pass --yes to skip the question)\n");
    assert_eq!(b.run(&["--import", f]), (1, no));
    assert_eq!(b.run(&["--import", f, "--yes"]), (0, format!("{summary}imported\n")));
    b.hears("sensitivity = 0.25");
    std::fs::write(&file, "{}").unwrap();
    assert_eq!(b.run(&["--import", f, "--yes"]).0, 1);
}

fn dbus() -> Option<(Running, String)> {
    let args = ["--session", "--nofork", "--nopidfile", "--print-address"];
    let c = Command::new("dbus-daemon").args(args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut c = match c {
        Ok(c) => Running(c),
        Err(e) => {
            assert!(std::env::var_os("CI").is_none(), "dbus-daemon: {e}");
            return None;
        }
    };
    let mut line = String::new();
    BufReader::new(c.0.stdout.take()?).read_line(&mut line).ok()?;
    Some((c, line.trim().into()))
}

/// A panel's tray: reports each icon that registers, then clicks it.
async fn panel(address: String, tx: mpsc::Sender<String>, click: Arc<Mutex<mpsc::Receiver<()>>>) -> zbus::Result<()> {
    const ITEM: &str = "org.kde.StatusNotifierItem";
    let b = zbus::connection::Builder::address(address.as_str()).name("org.kde.StatusNotifierWatcher");
    let conn = b.build().await?;
    let mut calls = zbus::MessageStream::from(&conn);
    tx.send("up".into()).unwrap();
    while let Some(Ok(m)) = calls.next().await {
        let h = m.header();
        match h.member().map(|m| m.to_string()).as_deref() {
            Some("RegisterStatusNotifierItem") => {
                let name: String = m.body().deserialize()?;
                conn.reply(&h, &()).await?;
                let (c, tx, click) = (conn.clone(), tx.clone(), click.clone());
                std::thread::spawn(move || {
                    zbus::block_on(async move {
                        let props = "org.freedesktop.DBus.Properties";
                        let path = "/StatusNotifierItem";
                        let get = async |k: &str| -> zbus::Result<zbus::OwnedVariant> {
                            let m = c.call_method(Some(name.as_str()), path, Some(props), "Get", &(ITEM, k)).await?;
                            m.body().deserialize()
                        };
                        let icon = get("IconName").await?;
                        tx.send(<&str>::try_from(&*icon).unwrap().to_owned()).unwrap();
                        let tip = get("ToolTip").await?;
                        tx.send(tip.value_signature().to_string()).unwrap();
                        click.lock().unwrap().recv().unwrap();
                        c.call_method(Some(name.as_str()), path, Some(ITEM), "ContextMenu", &(1i32, 1i32)).await?;
                        zbus::Result::Ok(())
                    })
                    .unwrap()
                });
            }
            Some(other) if h.interface().is_some_and(|i| i == ITEM) => tx.send(other.into()).unwrap(),
            _ => {}
        }
    }
    Ok(())
}

#[test]
fn background_service_switches_profiles_and_shows_a_tray_icon() {
    let Some((_bus, address)) = dbus() else { return };
    let ((tx, rx), (go, click)) = (mpsc::channel(), mpsc::channel());
    let a = address.clone();
    std::thread::spawn(move || zbus::block_on(panel(a, tx, Arc::new(Mutex::new(click)))));
    let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(next(), "up");

    let w = World::new();
    w.write("settings.json", "{\"*\": {\"speed\": 0.5}}");
    w.write(
        "profiles.json",
        "{\"profiles\": {\"Slow\": {\"classes\": [\"krita\"], \"settings\": {\"speed\": -0.5}}}}",
    );
    std::fs::create_dir_all(w.p("hypr/test")).unwrap();
    let events = UnixListener::bind(w.p("hypr/test/.socket2.sock")).unwrap();
    let mut c = w.cmd(&["--daemon"]);
    let mut child = Running(c.env("DBUS_SESSION_BUS_ADDRESS", address).stdout(Stdio::null()).spawn().unwrap());
    w.hears("sensitivity = 0.5");
    let mut hypr = events.accept().unwrap().0;
    hypr.write_all(b"workspace>>2\nactivewindow>>krita,Drawing, one\n").unwrap();
    w.hears("sensitivity = -0.5");

    // the tray's right click turned Gaming mode on, which beats the app's profile
    assert_eq!((next(), next()), ("input-mouse".into(), "(sa(iiay)ss)".into()));
    go.send(()).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while w.run(&["--status"]).1 != "1\n" {
        assert!(Instant::now() < end, "the tray click did nothing");
        std::thread::sleep(Duration::from_millis(50));
    }

    // a change made by hand is picked up by itself
    w.write("settings.json", "{\"*\": {\"speed\": 0.5, \"natural\": true}}");
    w.hears("natural_scroll = true");

    let pid = child.0.id().to_string();
    assert!(Command::new("/bin/kill").arg(pid).status().unwrap().success());
    assert!(child.0.wait().unwrap().success(), "a stop request is a clean exit");
    assert!(Path::new(&w.p("cfg/hypr/clickwell.lua")).exists());
}
