//! Stand-ins for the desktop and the mice, for tests and for screenshots.

use crate::Res;
use crate::ctx::{Ctx, Host, Output};
use crate::devices::{Caps, Device, Info, Light, ratbag};
use crate::hyperx::hex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Records every command and answers from a table; nothing is ever run.
#[derive(Default)]
pub struct FakeHost {
    pub calls: Mutex<Vec<Vec<String>>>,
    pub replies: Mutex<HashMap<String, Output>>,
    /// None: every program exists in /usr/bin.
    pub installed: Option<Vec<String>>,
}

impl FakeHost {
    pub fn reply(&self, cmd: &str, out: &str) {
        let o = Output { out: out.into(), ..Default::default() };
        self.replies.lock().unwrap().insert(cmd.into(), o);
    }
    pub fn take(&self) -> Vec<Vec<String>> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

impl Host for FakeHost {
    fn exec(&self, cmd: &[&str], _: Duration) -> Option<Output> {
        self.calls.lock().unwrap().push(cmd.iter().map(|s| s.to_string()).collect());
        Some(self.replies.lock().unwrap().get(&cmd.join(" ")).cloned().unwrap_or_default())
    }
    fn which(&self, name: &str) -> Option<PathBuf> {
        let have = self.installed.as_ref().is_none_or(|i| i.iter().any(|x| x == name));
        have.then(|| Path::new("/usr/bin").join(name))
    }
    fn spawn(&self, cmd: &[&str]) -> std::io::Result<()> {
        self.exec(cmd, Duration::ZERO);
        Ok(())
    }
}

/// A context that lives entirely inside `dir`.
pub fn ctx(dir: &Path, vars: &[(&str, &str)]) -> (Ctx, Arc<FakeHost>) {
    ctx_with(dir, vars, FakeHost::default())
}

pub fn ctx_with(dir: &Path, vars: &[(&str, &str)], host: FakeHost) -> (Ctx, Arc<FakeHost>) {
    let host = Arc::new(host);
    let vars = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let c = Ctx {
        home: dir.into(),
        conf: dir.join(".config"),
        runtime: dir.into(),
        root: dir.join("root"),
        flatpak: false,
        vars: Arc::new(vars),
        host: host.clone(),
    };
    (c, host)
}

/// What fake mice were told to do.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    pub fn add(&self, s: String) {
        self.0.lock().unwrap().push(s);
    }
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// A mouse that writes down what it is told.
pub struct FakeMouse {
    info: Info,
    log: Log,
    dpi: u32,
    rate: u32,
    buttons: Vec<(u32, String)>,
}

impl FakeMouse {
    pub fn new(info: Info, log: Log) -> Self {
        let buttons = ["button:1", "button:2", "button:3", "button:4", "button:5", "special:1073741832"];
        let buttons = (0..).zip(buttons.map(String::from)).collect();
        FakeMouse { info, log, dpi: 800, rate: 1000, buttons }
    }

    /// Stores one colour, nothing else.
    pub fn haste(log: Log) -> Self {
        let info = Info {
            provider: "Clickwell (native)",
            name: "HyperX Pulsefire Haste".into(),
            id: "native:hyperx-haste".into(),
            caps: Caps { lighting: true, ..Caps::default() },
            writable: true,
            ..Info::default()
        };
        Self::new(info, log)
    }

    /// Everything libratbag can do.
    pub fn gaming(log: Log) -> Self {
        let effects = ["Solid", "Colour cycle", "Breathing"].map(String::from).to_vec();
        let info = Info {
            provider: "libratbag",
            name: "Logitech G502 HERO".into(),
            id: "ratbag:usb:046d:c08b:0".into(),
            caps: Caps { lighting: true, effects: true, dpi: true, rate: true, buttons: true, levels: false },
            default_effect: "Solid".into(),
            effects,
            writable: true,
            write_only: false,
        };
        Self::new(info, log)
    }
}

impl Device for FakeMouse {
    fn info(&self) -> &Info {
        &self.info
    }
    fn set_light(&mut self, l: &Light, save: bool) -> Res<()> {
        let what = if save { "save" } else { "show" };
        let effect = l.effect.as_ref().map(|e| format!(" {e}")).unwrap_or_default();
        let on = if l.on { "on" } else { "off" };
        self.log.add(format!("{what} #{} {}% {on}{effect}", hex(l.rgb), l.brightness));
        Ok(())
    }
    fn dpi_choices(&mut self) -> Vec<u32> {
        (2..=320).map(|i| i * 50).collect()
    }
    fn dpi(&mut self) -> Option<u32> {
        Some(self.dpi)
    }
    fn set_dpi(&mut self, dpi: u32) -> Res<()> {
        self.dpi = dpi;
        self.log.add(format!("dpi {dpi}"));
        Ok(())
    }
    fn rate_choices(&mut self) -> Vec<u32> {
        vec![125, 250, 500, 1000]
    }
    fn rate(&mut self) -> Option<u32> {
        Some(self.rate)
    }
    fn set_rate(&mut self, hz: u32) -> Res<()> {
        self.rate = hz;
        self.log.add(format!("rate {hz}"));
        Ok(())
    }
    fn buttons(&mut self) -> Vec<(u32, String)> {
        self.buttons.clone()
    }
    fn set_button(&mut self, index: u32, action: &str) -> Res<()> {
        self.buttons[index as usize].1 = action.into();
        self.log.add(format!("button {index} {}", ratbag::action_label(action)));
        Ok(())
    }
}
