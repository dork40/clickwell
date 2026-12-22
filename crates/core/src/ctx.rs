//! Where files live and how other programs are run. Everything that touches the machine goes
//! through [`Ctx`], so tests use a temporary folder and a recorder instead of the real desktop.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: i32,
    pub out: String,
    pub err: String,
}

/// Runs desktop tools (hyprctl, gsettings, systemctl, ...).
pub trait Host: Send + Sync {
    /// Run to the end; None if it isn't installed or took longer than `timeout`.
    fn exec(&self, cmd: &[&str], timeout: Duration) -> Option<Output>;
    fn which(&self, name: &str) -> Option<PathBuf>;
    /// Start and leave running, detached.
    fn spawn(&self, cmd: &[&str]) -> std::io::Result<()>;

    fn run(&self, cmd: &[&str]) -> Option<String> {
        self.exec(cmd, Duration::from_secs(5)).map(|o| o.out)
    }
}

/// The real thing. Inside a Flatpak the tools live on the host, so every command goes through
/// `flatpak-spawn --host` (needs `--talk-name=org.freedesktop.Flatpak`).
pub struct RealHost {
    pub flatpak: bool,
}

/// The command to really run: unchanged outside Flatpak, and for our own files in /app.
pub fn wrap(cmd: &[&str], flatpak: bool) -> Vec<String> {
    let own = cmd.first().is_some_and(|c| *c == "flatpak-spawn" || c.starts_with("/app/"));
    let pre: &[&str] = if flatpak && !own { &["flatpak-spawn", "--host"] } else { &[] };
    pre.iter().chain(cmd).map(|s| s.to_string()).collect()
}

impl RealHost {
    fn command(&self, cmd: &[&str]) -> Command {
        let c = wrap(cmd, self.flatpak);
        let mut p = Command::new(&c[0]);
        p.args(&c[1..]).stdin(Stdio::null());
        p
    }
}

fn is_program(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

impl Host for RealHost {
    fn exec(&self, cmd: &[&str], timeout: Duration) -> Option<Output> {
        let mut child = self.command(cmd).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
        let (mut so, mut se) = (child.stdout.take()?, child.stderr.take()?);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let e = std::thread::spawn(move || {
                let mut b = Vec::new();
                let _ = se.read_to_end(&mut b);
                b
            });
            let mut o = Vec::new();
            let _ = so.read_to_end(&mut o);
            let _ = tx.send((o, e.join().unwrap_or_default()));
        });
        let Ok((o, e)) = rx.recv_timeout(timeout) else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        let code = child.wait().ok()?.code().unwrap_or(-1);
        let s = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        Some(Output { code, out: s(o), err: s(e) })
    }

    fn which(&self, name: &str) -> Option<PathBuf> {
        if self.flatpak {
            let o = self.exec(&["sh", "-c", "command -v \"$1\"", "sh", name], Duration::from_secs(5))?;
            let p = o.out.trim();
            return (!p.is_empty()).then(|| p.into());
        }
        if name.contains('/') {
            return is_program(Path::new(name)).then(|| name.into());
        }
        std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| is_program(p))
    }

    fn spawn(&self, cmd: &[&str]) -> std::io::Result<()> {
        use std::os::unix::process::CommandExt;
        let mut child = self.command(cmd).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

#[derive(Clone)]
pub struct Ctx {
    pub home: PathBuf,
    /// XDG_CONFIG_HOME: Clickwell's own settings are in `conf/clickwell`.
    pub conf: PathBuf,
    pub runtime: PathBuf,
    /// Normally `/`; tests point it at a folder with their own `sys` tree.
    pub root: PathBuf,
    pub flatpak: bool,
    pub vars: Arc<HashMap<String, String>>,
    pub host: Arc<dyn Host>,
}

impl Ctx {
    pub fn real() -> Self {
        let vars: HashMap<_, _> =
            std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
        let flatpak = Path::new("/.flatpak-info").exists();
        let home: PathBuf = vars.get("HOME").cloned().unwrap_or_else(|| "/".into()).into();
        let conf = vars.get("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map(PathBuf::from);
        let runtime = vars.get("XDG_RUNTIME_DIR").cloned().unwrap_or_else(|| "/tmp".into()).into();
        Ctx {
            conf: conf.unwrap_or_else(|| home.join(".config")),
            home,
            runtime,
            root: "/".into(),
            flatpak,
            vars: Arc::new(vars),
            host: Arc::new(RealHost { flatpak }),
        }
    }

    pub fn var(&self, k: &str) -> &str {
        self.vars.get(k).map_or("", String::as_str)
    }

    /// Clickwell's own folder.
    pub fn dir(&self) -> PathBuf {
        self.conf.join("clickwell")
    }

    /// Desktop files (hypr, sway, autostart, gtk) are in the host's ~/.config, which isn't
    /// XDG_CONFIG_HOME inside a Flatpak.
    pub fn host_conf(&self) -> PathBuf {
        if self.flatpak { self.home.join(".config") } else { self.conf.clone() }
    }

    pub fn run(&self, cmd: &[&str]) -> Option<String> {
        self.host.run(cmd)
    }
}
