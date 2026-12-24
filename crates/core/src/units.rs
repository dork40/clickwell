//! The two systemd user services: the click filter and the background mode.

use crate::ctx::{Ctx, Output};
use crate::pyjson::Map;
use crate::rest::Hand;
use crate::settings::write_atomic;
use crate::{BIN, app_id, effects, filter, status};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The Python app's units. They keep working until this version replaces it; systemd never runs
/// one together with ours, because both would want the same mouse.
const OLD_FILTER: &str = "clickwell-debounce.service";
const OLD_DAEMON: &str = "clickwell.service";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    /// Debounce, click-lock, remaps, software lighting effects.
    Filter,
    /// Per-app profiles, tray icon, power-profile colours.
    Daemon,
}

impl Service {
    fn old(self) -> &'static str {
        if self == Service::Filter { OLD_FILTER } else { OLD_DAEMON }
    }

    pub fn unit(self) -> String {
        match self {
            _ if !crate::trial() => self.old().into(),
            Service::Filter => format!("{BIN}-filter.service"),
            Service::Daemon => format!("{BIN}.service"),
        }
    }
}

/// This program's command-line binary, next to whichever of the two is running.
pub fn cli_path() -> PathBuf {
    let own = std::env::current_exe().unwrap_or_else(|_| BIN.into());
    own.with_file_name(BIN)
}

pub fn unit_text(ctx: &Ctx, which: Service, exe: &Path) -> String {
    let (what, flag, wait) = match which {
        Service::Filter => ("input filter (debounce, button remaps, lighting effects)", "--filter", 2),
        Service::Daemon => ("background mode (per-app mouse profiles)", "--daemon", 3),
    };
    let start = if ctx.flatpak {
        format!("/usr/bin/flatpak run --command={BIN} {} {flag}", app_id())
    } else {
        format!("\"{}\" {flag}", exe.display())
    };
    let conflicts = if crate::trial() { format!("Conflicts={}\n", which.old()) } else { String::new() };
    // KillMode=process: programs started by a remapped button outlive a settings change
    format!(
        "[Unit]\nDescription=Clickwell {what}\nPartOf=graphical-session.target\n\
         After=graphical-session.target\n{conflicts}\n[Service]\nExecStart={start}\nRestart=on-failure\n\
         RestartSec={wait}\nKillMode=process\n\n[Install]\nWantedBy=graphical-session.target\n"
    )
}

fn unit_dir(ctx: &Ctx) -> PathBuf {
    ctx.host_conf().join("systemd/user")
}

fn systemctl(ctx: &Ctx, args: &[&str]) -> Option<Output> {
    let cmd: Vec<_> = ["systemctl", "--user"].iter().chain(args).copied().collect();
    ctx.host.exec(&cmd, Duration::from_secs(10))
}

/// Test runs must never reach the real services.
fn disabled(ctx: &Ctx) -> bool {
    !ctx.var("CLICKWELL_NO_SERVICE").is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Running {
    No,
    Ours,
    /// The Python app's service is doing the job.
    Old,
}

/// systemd's word for it: active, inactive, failed, ...
pub fn state(ctx: &Ctx, which: Service) -> String {
    if disabled(ctx) {
        return "inactive".into();
    }
    systemctl(ctx, &["is-active", &which.unit()]).map(|o| o.out.trim().to_owned()).unwrap_or_default()
}

pub fn running(ctx: &Ctx, which: Service) -> Running {
    let active = |u: &str| systemctl(ctx, &["is-active", u]).is_some_and(|o| o.out.trim() == "active");
    if disabled(ctx) {
        Running::No
    } else if active(&which.unit()) {
        Running::Ours
    } else if crate::trial() && active(which.old()) {
        Running::Old
    } else {
        Running::No
    }
}

/// Write the unit, then enable and restart it, or disable and stop it.
pub fn set(ctx: &Ctx, which: Service, on: bool) -> Result<(), String> {
    if disabled(ctx) {
        return Ok(());
    }
    let unit = which.unit();
    let file = unit_dir(ctx).join(&unit);
    if !on && !file.exists() {
        return Ok(());
    }
    write_atomic(&file, &unit_text(ctx, which, &cli_path())).map_err(|e| format!("Couldn't write {unit}: {e}"))?;
    systemctl(ctx, &["daemon-reload"]);
    let ok = |o: Option<Output>| match o {
        Some(o) if o.code == 0 => Ok(()),
        Some(o) if !o.err.trim().is_empty() => Err(o.err.trim().to_owned()),
        _ => Err("systemd didn't answer".into()),
    };
    if on {
        ok(systemctl(ctx, &["enable", &unit]))?;
        ok(systemctl(ctx, &["restart", &unit]))
    } else {
        ok(systemctl(ctx, &["disable", "--now", &unit]))
    }
}

/// Is the running filter an older program than the one installed now? Its file was replaced then.
fn filter_outdated(ctx: &Ctx) -> bool {
    let old = format!("{} (deleted)", cli_path().display());
    let all = std::fs::read_dir(ctx.root.join("proc")).into_iter().flatten().flatten();
    all.map(|e| e.path()).any(|p| {
        std::fs::read_link(p.join("exe")).is_ok_and(|x| x.as_os_str() == old.as_str())
            && std::fs::read(p.join("cmdline")).is_ok_and(|c| c.split(|b| *b == 0).nth(1) == Some(b"--filter"))
    })
}

/// After an update the old filter goes on running. Have it replaced at a quiet moment, by a
/// process of its own, so closing the window doesn't matter.
pub fn renew_filter_soon(ctx: &Ctx) {
    if !disabled(ctx) && !ctx.flatpak && filter_outdated(ctx) {
        let exe = cli_path();
        if let Err(e) = ctx.host.spawn(&[&exe.to_string_lossy(), "--renew-filter"]) {
            eprintln!("clickwell: can't restart the click filter: {e}");
        }
    }
}

/// `--renew-filter`: waits until nobody has touched a mouse for a second and no button is held,
/// then restarts an outdated filter. The exit code.
pub fn renew_filter(ctx: &Ctx) -> i32 {
    let Some(_one) = status::Lock::take(&status::runtime(ctx, "clickwell-renew.lock")) else { return 0 };
    let mut hand = Hand::on_any(ctx);
    while !disabled(ctx) && filter_outdated(ctx) {
        match hand.still() {
            None => {
                eprintln!("clickwell: can't see whether a mouse button is held, so the old click filter goes on");
                return 1;
            }
            Some(s) if s >= 1.0 => {
                println!("clickwell: restarting the click filter after an update");
                return i32::from(
                    systemctl(ctx, &["try-restart", &Service::Filter.unit()]).is_none_or(|o| o.code != 0),
                );
            }
            Some(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    0
}

/// Run the filter only while something needs it. One that already runs reads the settings by
/// itself: a restart would let go of the mouse and take it again.
pub fn apply_filter(ctx: &Ctx, state: &Map) -> Result<(), String> {
    let on = filter::needed(state, &effects::load_light(ctx));
    if on && !disabled(ctx) {
        let file = unit_dir(ctx).join(Service::Filter.unit());
        let same = std::fs::read_to_string(file).is_ok_and(|t| t == unit_text(ctx, Service::Filter, &cli_path()));
        if same && status::read(ctx).is_some() {
            return Ok(());
        }
    }
    set(ctx, Service::Filter, on)?;
    if !on && crate::trial() && !disabled(ctx) {
        // the Python app's filter may still run with the old settings: have it read them again
        systemctl(ctx, &["try-restart", OLD_FILTER]);
    }
    Ok(())
}
