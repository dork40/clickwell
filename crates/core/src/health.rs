//! Health check: which pieces are missing, with a fix for each. Fixes run through pkexec, so the
//! user sees the password prompt; nothing becomes root silently.

use crate::backends;
use crate::ctx::Ctx;
use crate::glorious;
use crate::settings::write_atomic;
use std::time::Duration;

const RULE: &str = "70-clickwell-hyperx.rules";
const RULE_TEXT: &str = include_str!("../../../data/70-clickwell-hyperx.rules");
const GLORIOUS: &str = "70-clickwell-glorious.rules";
const GLORIOUS_TEXT: &str = include_str!("../../../data/70-clickwell-glorious.rules");

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub ok: bool,
    pub detail: String,
    /// Run through pkexec; empty when there is nothing to run.
    pub fix: Vec<String>,
    pub optional: bool,
}

/// `shlex.quote`
fn quote(s: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !s.is_empty() && s.chars().all(safe) { s.into() } else { format!("'{}'", s.replace('\'', "'\"'\"'")) }
}

impl Check {
    pub fn command(&self) -> String {
        self.fix.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
    }
}

/// Install command for the package manager this system has.
fn install(ctx: &Ctx, pacman: &str, dnf: &str, apt: &str, zypper: &str) -> Vec<String> {
    let managers: [(&str, &[&str], &str); 4] = [
        ("pacman", &["-S", "--needed", "--noconfirm"], pacman),
        ("dnf", &["install", "-y"], dnf),
        ("apt-get", &["install", "-y"], apt),
        ("zypper", &["install", "-y"], zypper),
    ];
    let found = managers.iter().find_map(|(pm, args, pkg)| Some((ctx.host.which(pm)?, args, pkg)));
    let Some((pm, args, pkg)) = found else { return vec![] };
    let mut cmd = vec![pm.to_string_lossy().into_owned()];
    cmd.extend(args.iter().chain([pkg]).map(|s| s.to_string()));
    cmd
}

fn shell(script: String) -> Vec<String> {
    vec!["/bin/sh".into(), "-c".into(), script]
}

fn rule_installed(ctx: &Ctx, name: &str) -> bool {
    ["etc/udev/rules.d", "usr/lib/udev/rules.d", "lib/udev/rules.d"].iter().any(|d| {
        ctx.root.join(d).join(name).exists() || (ctx.flatpak && ctx.root.join("run/host").join(d).join(name).exists())
    })
}

fn user(ctx: &Ctx) -> String {
    [ctx.var("USER"), ctx.var("LOGNAME")].into_iter().find(|u| !u.is_empty()).unwrap_or("").into()
}

/// In a group now, or at the next login.
fn in_group(ctx: &Ctx, group: &str) -> bool {
    let file = std::fs::read_to_string(ctx.root.join("etc/group")).unwrap_or_default();
    let Some(line) = file.lines().find(|l| l.split(':').next() == Some(group)) else { return false };
    let f: Vec<_> = line.split(':').collect();
    let gid = f.get(2).and_then(|g| g.parse::<u32>().ok());
    let mine = rustix::process::getgroups().unwrap_or_default();
    let user = user(ctx);
    mine.iter().any(|g| Some(g.as_raw()) == gid) || f.get(3).is_some_and(|m| m.split(',').any(|u| u == user))
}

pub fn checks(ctx: &Ctx) -> Vec<Check> {
    let say = |ok: bool, yes: &str, no: &str| if ok { yes.into() } else { no.to_owned() };
    let mut out = vec![];

    let ok = rule_installed(ctx, RULE) || rule_installed(ctx, "71-clickwell-rs-hyperx.rules"); // the trial package's
    let script = format!(
        "printf '%s' {} > /etc/udev/rules.d/{RULE} && udevadm control --reload && udevadm trigger",
        quote(RULE_TEXT)
    );
    out.push(Check {
        id: "udev",
        title: "HyperX udev rule",
        ok,
        detail: say(ok, "Installed", "Lets Clickwell set the lighting of HyperX mice without root."),
        fix: if ok { vec![] } else { shell(script) },
        optional: true,
    });

    // only for those who have one: the list stays short
    if let Some((path, _)) = glorious::node(ctx) {
        let ruled = rule_installed(ctx, GLORIOUS) || rule_installed(ctx, "71-clickwell-rs-glorious.rules");
        let ok = glorious::writable(&path);
        let script = format!(
            "printf '%s' {} > /etc/udev/rules.d/{GLORIOUS} && udevadm control --reload && \
             udevadm trigger --subsystem-match=hidraw --action=change",
            quote(GLORIOUS_TEXT)
        );
        out.push(Check {
            id: "udev-glorious",
            title: "Glorious udev rule",
            ok,
            detail: match (ok, ruled) {
                (true, _) => "OK",
                (_, true) => "Installed. Unplug the mouse and plug it in again.",
                _ => "Lets Clickwell change the light and DPI of a Glorious Model I 2 without root.",
            }
            .into(),
            fix: if ok { vec![] } else { shell(script) },
            optional: true,
        });
    }

    let rw = rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK;
    let ok = rustix::fs::access(ctx.root.join("dev/uinput"), rw).is_ok() && in_group(ctx, "input");
    let script = format!(
        "modprobe uinput; echo uinput > /etc/modules-load.d/clickwell.conf; \
         echo 'KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\"' > /etc/udev/rules.d/71-clickwell-uinput.rules; \
         udevadm control --reload; udevadm trigger /dev/uinput; usermod -aG input {}",
        quote(&user(ctx))
    );
    out.push(Check {
        id: "uinput",
        title: "Input access for click debounce",
        ok,
        detail: say(ok, "OK", "Debounce needs /dev/uinput and the 'input' group (log out and back in after fixing)."),
        fix: if ok { vec![] } else { shell(script) },
        optional: false,
    });

    let have = ["ratbagd", "/usr/bin/ratbagd", "/usr/lib/ratbagd"].iter().any(|p| ctx.host.which(p).is_some());
    let active = ctx.host.exec(&["systemctl", "is-active", "--quiet", "ratbagd"], Duration::from_secs(3));
    let ok = have && active.is_some_and(|o| o.code == 0);
    out.push(Check {
        id: "ratbagd",
        title: "libratbag (ratbagd)",
        ok,
        detail: match (ok, have) {
            (true, _) => "Running",
            (_, true) => "Installed but not running.",
            _ => "DPI, polling rate and buttons for Logitech, SteelSeries, Roccat…",
        }
        .into(),
        fix: match (ok, have) {
            (true, _) => vec![],
            (_, true) => ["/usr/bin/systemctl", "enable", "--now", "ratbagd.service"].map(String::from).to_vec(),
            _ => install(ctx, "libratbag", "libratbag-ratbagd", "ratbagd", "libratbag-tools"),
        },
        optional: true,
    });

    let have = ctx.host.which("openrgb").is_some();
    let ok = have && rule_installed(ctx, "60-openrgb.rules");
    out.push(Check {
        id: "openrgb",
        title: "OpenRGB + its udev rules",
        ok,
        detail: match (ok, have) {
            (true, _) => "Installed",
            (_, true) => "Rules (60-openrgb.rules) missing.",
            _ => "Lighting for hundreds more mice.",
        }
        .into(),
        fix: if ok { vec![] } else { install(ctx, "openrgb", "openrgb", "openrgb", "OpenRGB") },
        optional: true,
    });

    let name = backends::detect(ctx).name();
    let ok = name != "none";
    out.push(Check {
        id: "backend",
        title: "Desktop detected",
        ok,
        detail: say(ok, name, "Clickwell works on Hyprland, Sway, GNOME, KDE Plasma and X11."),
        ..Check::default()
    });
    out
}

/// True once, on the first launch, and only if something is missing.
pub fn first_run(ctx: &Ctx, checks: &[Check]) -> bool {
    let seen = ctx.dir().join("health-seen");
    if seen.exists() {
        return false;
    }
    let _ = write_atomic(&seen, "");
    checks.iter().any(|c| !c.ok)
}

/// Ask for the password and run the fix. Ok and Err are both lines to show.
pub fn fix(ctx: &Ctx, c: &Check) -> Result<String, String> {
    if c.fix.is_empty() {
        return Err(format!("No automatic fix; {}", c.detail));
    }
    if ctx.host.which("pkexec").is_none() {
        return Err(format!("pkexec is not installed. Run this yourself: sudo {}", c.command()));
    }
    let cmd: Vec<_> = ["pkexec"].into_iter().chain(c.fix.iter().map(String::as_str)).collect();
    match ctx.host.exec(&cmd, Duration::from_secs(600)) {
        Some(o) if o.code == 0 => Ok(format!("{}: fixed", c.title)),
        Some(o) if !o.err.trim().is_empty() => {
            let e = o.err.trim();
            Err(e.chars().skip(e.chars().count().saturating_sub(200)).collect())
        }
        _ => Err(format!("cancelled (run: sudo {})", c.command())),
    }
}

/// `--health`: the text and the exit code.
pub fn report(checks: &[Check]) -> (String, i32) {
    let mut t = String::new();
    for c in checks {
        let mark = if c.ok {
            "ok"
        } else if c.optional {
            "optional"
        } else {
            "MISSING"
        };
        t += &format!("[{mark}] {}: {}\n", c.title, c.detail);
        if !c.ok && !c.fix.is_empty() {
            t += &format!("      fix: sudo {}\n", c.command());
        }
    }
    (t, i32::from(checks.iter().any(|c| !c.ok && !c.optional)))
}
