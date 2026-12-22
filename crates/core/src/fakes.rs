//! Stand-ins for the desktop and the mice, for tests and for screenshots.

use crate::ctx::{Ctx, Host, Output};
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
