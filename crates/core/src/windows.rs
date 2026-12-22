//! Which app has focus and which are open. Hyprland and Sway only; other desktops don't say.

use crate::ctx::{Ctx, wrap};
use crate::pyjson::{parse_map, text};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Hyprland,
    Sway,
}

pub fn kind(ctx: &Ctx) -> Option<Kind> {
    if !ctx.var("HYPRLAND_INSTANCE_SIGNATURE").is_empty() {
        Some(Kind::Hyprland)
    } else if !ctx.var("SWAYSOCK").is_empty() {
        Some(Kind::Sway)
    } else {
        None
    }
}

pub fn unsupported_note(ctx: &Ctx) -> String {
    let desk = Some(ctx.var("XDG_CURRENT_DESKTOP")).filter(|d| !d.is_empty()).unwrap_or("this desktop");
    format!(
        "Switching by app needs Hyprland or Sway. On {desk} you can still use profiles \
         with the quick toggle ({} --toggle gaming).",
        crate::BIN
    )
}

/// "activewindow>>firefox,Some title" gives "firefox"; other events None.
pub fn parse_hypr_event(line: &str) -> Option<&str> {
    line.strip_prefix("activewindow>>").map(|r| r.split(',').next().unwrap_or(""))
}

fn sway_class(node: &Value) -> &str {
    let id = node["app_id"].as_str().filter(|s| !s.is_empty());
    id.or_else(|| node["window_properties"]["class"].as_str()).unwrap_or("")
}

pub fn parse_sway_event(line: &str) -> Option<String> {
    let ev: Value = serde_json::from_str(line).ok()?;
    match ev["change"].as_str()? {
        "focus" | "title" => Some(sway_class(&ev["container"]).to_owned()),
        "close" => Some(String::new()),
        _ => None,
    }
}

/// Every window as (class, title), and the focused one's class.
pub fn sway_tree(node: &Value) -> (Vec<(String, String)>, Option<String>) {
    let (mut out, mut focused, mut stack) = (vec![], None, vec![node]);
    while let Some(n) = stack.pop() {
        let window =
            matches!(n["type"].as_str(), Some("con" | "floating_con")) && n["pid"].as_i64().unwrap_or(0) != 0;
        let c = if window { sway_class(n) } else { "" };
        if !c.is_empty() {
            out.push((c.to_owned(), n["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(c).to_owned()));
            if n["focused"] == true {
                focused = Some(c.to_owned());
            }
        }
        for k in ["nodes", "floating_nodes"] {
            stack.extend(n[k].as_array().into_iter().flatten());
        }
    }
    (out, focused)
}

fn json(ctx: &Ctx, cmd: &[&str]) -> Value {
    serde_json::from_str(&ctx.run(cmd).unwrap_or_default()).unwrap_or_default()
}

pub fn focused(ctx: &Ctx) -> String {
    match kind(ctx) {
        Some(Kind::Hyprland) => {
            let out = ctx.run(&["hyprctl", "activewindow", "-j"]).unwrap_or_default();
            text(parse_map(&out).unwrap_or_default().get("class")).to_owned()
        }
        Some(Kind::Sway) => sway_tree(&json(ctx, &["swaymsg", "-t", "get_tree"])).1.unwrap_or_default(),
        None => String::new(),
    }
}

/// Open windows as (class, title), one per class, by name.
pub fn running(ctx: &Ctx) -> Vec<(String, String)> {
    let all = match kind(ctx) {
        Some(Kind::Hyprland) => {
            let v = json(ctx, &["hyprctl", "clients", "-j"]);
            let s = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_owned();
            v.as_array().into_iter().flatten().map(|c| (s(c, "class"), s(c, "title"))).collect()
        }
        Some(Kind::Sway) => sway_tree(&json(ctx, &["swaymsg", "-t", "get_tree"])).0,
        None => vec![],
    };
    let mut out: Vec<(String, String)> = vec![];
    for (c, t) in all {
        if !c.is_empty() && !out.iter().any(|o| o.0 == c) {
            out.push((c, t));
        }
    }
    out.sort_by_key(|o| o.0.to_lowercase());
    out
}

fn follow(ctx: &Ctx, kind: Kind, on_focus: &dyn Fn(String)) -> std::io::Result<()> {
    match kind {
        Kind::Hyprland => {
            let sig = ctx.var("HYPRLAND_INSTANCE_SIGNATURE");
            let s = UnixStream::connect(ctx.runtime.join("hypr").join(sig).join(".socket2.sock"))?;
            let mut r = BufReader::new(s);
            let mut line = vec![];
            while r.read_until(b'\n', &mut line)? > 0 {
                if let Some(c) = parse_hypr_event(String::from_utf8_lossy(&line).trim_end_matches('\n')) {
                    on_focus(c.to_owned());
                }
                line.clear();
            }
        }
        Kind::Sway => {
            let c = wrap(&["swaymsg", "-t", "subscribe", "-m", "[\"window\"]"], ctx.flatpak);
            let mut p = Command::new(&c[0]).args(&c[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
            for line in BufReader::new(p.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?).lines() {
                if let Some(c) = parse_sway_event(&line?) {
                    on_focus(c);
                }
            }
            p.wait()?;
        }
    }
    Ok(())
}

/// Report every focus change from a background thread. False if this desktop can't tell.
pub fn watch(ctx: &Ctx, on_focus: impl Fn(String) + Send + 'static) -> bool {
    let Some(kind) = kind(ctx) else { return false };
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        loop {
            let _ = follow(&ctx, kind, &on_focus);
            std::thread::sleep(Duration::from_secs(2)); // the compositor is restarting: try again
        }
    });
    true
}
