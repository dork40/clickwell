//! Tray icon (StatusNotifierItem over D-Bus): left click opens Clickwell, right or middle click
//! flips Gaming mode.

use crate::daemon::Msg;
use crate::units::cli_path;
use futures_lite::StreamExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo, interface};

const PATH: &str = "/StatusNotifierItem";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

#[derive(Default)]
struct State {
    profile: Option<String>,
    gaming: bool,
}

struct Item {
    state: Arc<Mutex<State>>,
    tx: Sender<Msg>,
}

/// title icon, pixmaps, title, text
type ToolTip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

#[interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "Hardware"
    }
    #[zbus(property)]
    fn id(&self) -> &'static str {
        crate::BIN
    }
    #[zbus(property)]
    fn title(&self) -> &'static str {
        "Clickwell"
    }
    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn menu(&self) -> zbus::OwnedObjectPath {
        zbus::ObjectPath::from_static_str_unchecked("/NO_DBUSMENU").into()
    }
    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        if self.state.lock().is_ok_and(|s| s.gaming) { "input-gaming" } else { "input-mouse" }
    }
    #[zbus(property)]
    fn tool_tip(&self) -> ToolTip {
        let p = self.state.lock().ok().and_then(|s| s.profile.clone());
        let p = p.map_or("Normal settings".into(), |p| format!("Profile: {p}"));
        ("input-mouse".into(), vec![], "Clickwell".into(), format!("{p}\nRight click: Gaming mode"))
    }

    fn activate(&self, _x: i32, _y: i32) {
        let quiet = || Stdio::null();
        let c = Command::new(cli_path()).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn();
        if let Ok(mut c) = c {
            std::thread::spawn(move || c.wait());
        }
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.tx.send(Msg::ToggleGaming);
    }
    fn context_menu(&self, _x: i32, _y: i32) {
        let _ = self.tx.send(Msg::ToggleGaming);
    }
    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(e: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn new_tool_tip(e: &SignalEmitter<'_>) -> zbus::Result<()>;
}

pub struct Tray {
    state: Arc<Mutex<State>>,
    conn: Arc<Mutex<Option<Connection>>>,
}

impl Tray {
    pub fn show(&self, profile: Option<&str>, gaming: bool) {
        if let Ok(mut s) = self.state.lock() {
            *s = State { profile: profile.map(str::to_owned), gaming };
        }
        let conn = self.conn.lock().ok().and_then(|c| c.clone());
        if let Some(e) = conn.and_then(|c| SignalEmitter::new(&c, PATH).ok()) {
            let _ = zbus::block_on(async { Item::new_icon(&e).await.and(Item::new_tool_tip(&e).await) });
        }
    }
}

/// Offer the icon to the panel now and whenever a panel (re)starts.
async fn serve(item: Item, slot: &Mutex<Option<Connection>>) -> zbus::Result<()> {
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let b = zbus::connection::Builder::session().serve_at(PATH, item).name(name.as_str());
    let conn = b.build().await?;
    if let Ok(mut s) = slot.lock() {
        *s = Some(conn.clone());
    }
    let body = (name.as_str(),);
    let dbus = fdo::DBusProxy::new(&conn).await?;
    let mut changes = dbus.receive_name_owner_changed_with_args(&[(0, WATCHER)]).await?;
    let mut present = dbus.name_has_owner(WATCHER.try_into()?).await?;
    loop {
        if present {
            let call = conn.call_method(
                Some(WATCHER),
                "/StatusNotifierWatcher",
                Some(WATCHER),
                "RegisterStatusNotifierItem",
                &body,
            );
            if let Err(e) = call.await {
                println!("clickwell: tray not available ({e})");
            }
        }
        let Some(c) = changes.next().await else { return Ok(()) };
        present = c.args()?.new_owner().is_some();
    }
}

pub fn start(tx: Sender<Msg>) -> Tray {
    let t = Tray { state: Arc::default(), conn: Arc::default() };
    let (item, conn) = (Item { state: t.state.clone(), tx }, t.conn.clone());
    std::thread::spawn(move || {
        if let Err(e) = zbus::block_on(serve(item, &conn)) {
            println!("clickwell: no tray icon ({e})");
        }
    });
    t
}
