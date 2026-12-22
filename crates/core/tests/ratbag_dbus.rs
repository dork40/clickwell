//! The libratbag provider over a real (private) D-Bus against a stand-in ratbagd that checks
//! the exact value types ratbagd demands.

use clickwell_core::devices::ratbag::{RatbagMouse, SystemBus};
use clickwell_core::devices::{Device, Light};
use futures_lite::StreamExt;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use zbus::{ObjectPath, OwnedVariant, Variant, message::Type};

struct Bus(Child, String);

impl Bus {
    fn start() -> Option<Bus> {
        let args = ["--session", "--nofork", "--nopidfile", "--print-address"];
        let child = Command::new("dbus-daemon").args(args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                assert!(std::env::var_os("CI").is_none(), "dbus-daemon: {e}");
                eprintln!("skipped: no dbus-daemon");
                return None;
            }
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Bus(child, line.trim().to_owned()))
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

type Props = HashMap<&'static str, Variant<'static>>;

fn paths(p: &[&'static str]) -> Variant<'static> {
    let v: Vec<ObjectPath> = p.iter().map(|p| ObjectPath::try_from(*p).unwrap()).collect();
    Variant::from(v)
}

/// GetAll answers, by object and interface.
fn properties(path: &str, iface: &str) -> Props {
    let nested = |v: Variant<'static>| Variant::Variant(Box::new(v));
    match (path, iface.rsplit('.').next().unwrap()) {
        ("/d", "Device") => HashMap::from([
            ("Name", "Test Mouse".into()),
            ("Model", "usb:1:2:0".into()),
            ("Profiles", paths(&["/p"])),
        ]),
        ("/p", "Profile") => HashMap::from([
            ("IsActive", true.into()),
            ("Leds", paths(&["/l"])),
            ("Resolutions", paths(&["/r"])),
            ("Buttons", paths(&["/b"])),
            ("ReportRates", vec![500u32, 1000].into()),
            ("ReportRate", 1000u32.into()),
        ]),
        ("/l", "Led") => HashMap::from([("Modes", vec![0u32, 1, 3].into())]),
        ("/r", "Resolution") => HashMap::from([
            ("IsActive", true.into()),
            ("Resolution", nested((800u32, 800u32).into())),
            ("Resolutions", vec![400u32, 800, 1600].into()),
        ]),
        ("/b", "Button") => HashMap::from([("Index", 0u32.into()), ("Mapping", (1u32, Variant::from(4u32)).into())]),
        _ => HashMap::new(),
    }
}

async fn ratbagd(address: String, log: Arc<Mutex<Vec<String>>>, up: mpsc::Sender<()>) -> zbus::Result<()> {
    let b = zbus::connection::Builder::address(address.as_str()).name("org.freedesktop.ratbag1");
    let conn = b.build().await?;
    let mut calls = zbus::MessageStream::from(&conn);
    up.send(()).unwrap();
    while let Some(m) = calls.next().await {
        let m = m?;
        let h = m.header();
        if h.message_type() != Type::MethodCall {
            continue;
        }
        let path = h.path().map(|p| p.to_string()).unwrap_or_default();
        match h.member().map(|m| m.as_str()) {
            Some("GetAll") => {
                let iface: String = m.body().deserialize()?;
                conn.reply(&h, &properties(&path, &iface)).await?;
            }
            Some("Set") => {
                let body = m.body();
                let (iface, prop, v): (String, String, OwnedVariant) = body.deserialize()?;
                let iface = iface.rsplit('.').next().unwrap().to_owned();
                log.lock().unwrap().push(format!("{path} {iface}.{prop} {}", v.value_signature()));
                conn.reply(&h, &()).await?;
            }
            other => {
                log.lock().unwrap().push(format!("{path} {}", other.unwrap_or("?")));
                conn.reply(&h, &()).await?;
            }
        }
    }
    Ok(())
}

#[test]
fn values_have_the_types_ratbagd_wants() {
    let Some(bus) = Bus::start() else { return };
    let (log, (up, ready)) = (Arc::new(Mutex::new(vec![])), mpsc::channel());
    let (l, a) = (log.clone(), bus.1.clone());
    std::thread::spawn(move || zbus::block_on(ratbagd(a, l, up)));
    ready.recv_timeout(std::time::Duration::from_secs(5)).unwrap();

    let mut m = RatbagMouse::new(SystemBus::connect(Some(&bus.1)).unwrap(), "/d");
    let c = m.info().caps;
    assert!(c.lighting && c.effects && c.dpi && c.rate && c.buttons, "{c:?}");
    assert_eq!((m.dpi(), m.rate()), (Some(800), Some(1000)));
    assert_eq!(m.buttons(), [(0, "button:4".to_owned())]);
    m.set_dpi(1600).unwrap();
    m.set_rate(500).unwrap();
    m.set_button(0, "special:1073741830").unwrap();
    m.set_light(&Light::default(), true).unwrap();
    let want = [
        "/r Resolution.Resolution v", // a variant holding (uu)
        "/d Commit",
        "/p Profile.ReportRate u",
        "/d Commit",
        "/b Button.Mapping (uv)",
        "/d Commit",
        "/l Led.Mode u",
        "/l Led.Color (uuu)",
        "/l Led.Brightness u",
        "/d Commit",
    ];
    assert_eq!(*log.lock().unwrap(), want);
}
