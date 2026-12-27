//! Glorious Model I 2 Wireless, on its cable (USB 093a:821a) or through its receiver (093a:821d).
//! Protocol, sources and what is proven: docs/glorious-protocol.md.
//!
//! The mouse takes settings but never tells them: asking for a report only blocks for 5 s, so nothing
//! here ever asks. What was sent is kept in glorious-i2.json, written after the mouse took it.
//! Nothing is sent unless somebody changes something. A write replaces a whole block: the light, or
//! all DPI levels together with report rate, lift-off and debounce.

use crate::Rgb;
use crate::ctx::Ctx;
use crate::devices::{Level, Light, Tuning};
use crate::effects;
use crate::hyperx::{hex, parse_hex};
use crate::pyjson::{Map, dumps_pretty, text};
use crate::settings::{read_map, write_atomic};
use crate::status::{Lock, runtime};
use crate::sys;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const NAME: &str = "Glorious Model I 2 Wireless";
const VENDOR: u32 = 0x093A;
const CABLE: u32 = 0x821A;
const RECEIVER: u32 = 0x821D;
/// How the part that takes settings describes itself: vendor page, feature report 3 of 63 bytes.
/// Anything that starts differently is never written to.
const DESCRIPTOR: [u8; 20] = [
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x25, 0xFF, 0x75, 0x08, 0x95, 0x3F, 0x85, 0x03, 0x09, 0x01, 0xB1, 0x02,
    0xC0,
];

pub type Report = [u8; 64];

/// The mouse has three sets of settings. Clickwell uses the first and has the mouse use it too.
const PROFILE: u8 = 1;
/// Seven fit through the receiver, but the last one doesn't fit the cable's single report.
pub const MOST_LEVELS: usize = 6;
pub const DPI: (u32, u32, u32) = (100, 26000, 50);
pub const RATES: [u32; 4] = [125, 250, 500, 1000];

/// The maker's effects that work with one colour or none, and their numbers.
pub const EFFECTS: [(&str, u8); 6] =
    [("Solid", 4), ("Breathing", 5), ("Seamless breathing", 2), ("Glorious", 1), ("Tail", 6), ("Wave", 8)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Cable,
    Receiver,
}

// ------------------------------------------------------------------ the reports

#[derive(Debug, Clone, PartialEq)]
pub struct Performance {
    pub levels: Vec<Level>,
    pub active: usize,
    pub rate: u32,
    /// mm
    pub lift_off: u8,
    /// ms
    pub debounce: u8,
    pub motion_sync: bool,
}

/// Speed and brightness from 0 to 100.
#[derive(Debug, Clone, PartialEq)]
pub struct Lighting {
    pub effect: u8,
    pub colours: Vec<Rgb>,
    pub speed: i64,
    pub on_cable: i64,
    pub wireless: i64,
}

/// What is always sent in one go.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Performance(Performance),
    Lighting(Lighting),
    /// Use this set of settings, 1 to 3.
    Profile(u8),
}

fn report(head: &[u8], at: usize, data: &[u8]) -> Report {
    let mut r = [0; 64];
    r[0] = 3;
    r[1..=head.len()].copy_from_slice(head);
    r[at..at + data.len()].copy_from_slice(data);
    r
}

/// 0-100 to the mouse's 0-20.
fn twentieth(v: i64) -> u8 {
    if v > 4 { (v.min(100) / 5) as u8 } else { u8::from(v > 0) }
}

impl Block {
    /// The bytes, for one of the mouse's three profiles.
    pub fn reports(&self, link: Link, profile: u8) -> Vec<Report> {
        let to = if link == Link::Cable { 0xFA } else { 0xFB };
        let mut data = [0; 64];
        match self {
            Block::Profile(p) => vec![report(&[1, to, *p], 4, &[])],
            Block::Performance(p) => {
                let rate = RATES.iter().position(|r| *r == p.rate).map_or(4, |i| i as u8 + 1);
                let head = [p.active as u8, p.levels.len() as u8, p.lift_off, p.debounce, rate, p.motion_sync.into()];
                data[..6].copy_from_slice(&head);
                let (first, step) = if link == Link::Cable { (12, 8) } else { (6, 5) };
                for (l, at) in p.levels.iter().zip((first..).step_by(step)) {
                    let [lo, hi, ..] = ((l.dpi + DPI.2 / 2) / DPI.2).to_le_bytes();
                    data[at..at + 5].copy_from_slice(&[lo, hi, l.rgb.0, l.rgb.1, l.rgb.2]);
                }
                match link {
                    Link::Cable => vec![report(&[4, to, profile], 4, &data[..60])],
                    Link::Receiver => [0..11, 11..21, 21..31, 31..41]
                        .into_iter()
                        .zip(0..)
                        .map(|(part, i)| report(&[4, to, i, profile], 5, &data[part]))
                        .collect(),
                }
            }
            Block::Lighting(l) => {
                let speed = twentieth(l.speed).max(1);
                data[..5].copy_from_slice(&[
                    speed,
                    twentieth(l.on_cable),
                    l.colours.len() as u8,
                    speed,
                    twentieth(l.wireless),
                ]);
                let first = if link == Link::Cable { 11 } else { 5 };
                for (c, at) in l.colours.iter().zip((first..).step_by(3)) {
                    data[at..at + 3].copy_from_slice(&[c.0, c.1, c.2]);
                }
                if link == Link::Cable {
                    return vec![report(&[2, to, profile, l.effect], 5, &data[..29])];
                }
                let part = |i: u8, d: &[u8]| report(&[2, to, i, profile, l.effect], 6, d);
                vec![part(0, &data[..8]), part(1, &data[8..17]), part(2, &data[17..26])]
            }
        }
    }

    /// The wait after each report. The maker's program waits this long, except for the light through
    /// the receiver (50 ms there): others saw parts get lost below 120 ms.
    pub fn pause(&self, link: Link) -> Duration {
        Duration::from_millis(match (self, link) {
            (Block::Profile(_), _) => 550,
            (Block::Performance(_), _) => 150,
            (Block::Lighting(_), Link::Cable) => 100,
            (Block::Lighting(_), Link::Receiver) => 120,
        })
    }
}

// ------------------------------------------------------------------ finding and writing

/// The parts of the mouse that take settings, wherever they are plugged in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Nodes {
    pub cable: Option<PathBuf>,
    pub receiver: Option<PathBuf>,
}

impl Nodes {
    /// By what they are, never by number: that changes with every plug. `root` is normally `/`.
    pub fn find(root: &Path) -> Nodes {
        let mut out = Nodes::default();
        let all = std::fs::read_dir(root.join("sys/class/hidraw")).into_iter().flatten().flatten();
        for d in all {
            let about = std::fs::read_to_string(d.path().join("device/uevent")).unwrap_or_default();
            let id = about.lines().find_map(|l| l.strip_prefix("HID_ID=")).unwrap_or_default();
            let id: Vec<_> = id.split(':').map(|n| u32::from_str_radix(n, 16).unwrap_or(0)).collect();
            let slot = match id[..] {
                [3, VENDOR, CABLE] => &mut out.cable,
                [3, VENDOR, RECEIVER] => &mut out.receiver,
                _ => continue,
            };
            if std::fs::read(d.path().join("device/report_descriptor")).is_ok_and(|r| r.starts_with(&DESCRIPTOR)) {
                *slot = Some(root.join("dev").join(d.file_name()));
            }
        }
        out
    }

    /// With the cable in, the mouse ignores what comes through the receiver.
    pub fn best(self) -> Option<(PathBuf, Link)> {
        self.cable.map(|p| (p, Link::Cable)).or(self.receiver.map(|p| (p, Link::Receiver)))
    }
}

pub fn node(ctx: &Ctx) -> Option<(PathBuf, Link)> {
    ctx.var("CLICKWELL_NO_HARDWARE").is_empty().then(|| Nodes::find(&ctx.root).best()).flatten()
}

/// May this user write to it?
pub fn writable(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK).is_ok()
}

/// Where blocks go: the real mouse, or a recorder in tests.
pub trait Wire: Send {
    fn send(&mut self, blocks: &[Block]) -> io::Result<()>;
}

/// The real mouse, looked up each time: cable and receiver come and go.
pub struct Hidraw {
    pub root: PathBuf,
}

/// Every report in order, with its pause after it. Stops at the first problem.
pub fn deliver(
    blocks: &[Block],
    link: Link,
    mut write: impl FnMut(&Report) -> io::Result<()>,
    mut wait: impl FnMut(Duration),
) -> io::Result<()> {
    for b in blocks {
        for r in b.reports(link, PROFILE) {
            write(&r)?;
            wait(b.pause(link));
        }
    }
    Ok(())
}

impl Wire for Hidraw {
    fn send(&mut self, blocks: &[Block]) -> io::Result<()> {
        let best = Nodes::find(&self.root).best();
        let (path, link) = best.clone().ok_or(ErrorKind::NotFound)?;
        let dev = File::options().read(true).write(true).open(path)?;
        deliver(blocks, link, |r| sys::hid_set_feature(&dev, r), std::thread::sleep)?;
        // plugged in or out meanwhile: the mouse may have ignored the rest
        if Nodes::find(&self.root).best() == best { Ok(()) } else { Err(ErrorKind::ConnectionReset.into()) }
    }
}

/// A sentence part for "Couldn't ...: ".
pub fn why(e: &io::Error) -> String {
    match (e.kind(), e.raw_os_error()) {
        (ErrorKind::PermissionDenied, _) => "no permission (the udev rule is missing)".into(),
        (ErrorKind::NotFound, _) => "the mouse isn't connected".into(),
        (ErrorKind::ConnectionReset, _) | (_, Some(libc::ENODEV | libc::EIO | libc::ENXIO | libc::ESHUTDOWN)) => {
            "the mouse was plugged in or out meanwhile and may have only a part of it".into()
        }
        (ErrorKind::TimedOut, _) | (_, Some(libc::EPIPE | libc::EPROTO)) => "the mouse didn't take it".into(),
        _ => e.to_string(),
    }
}

// ------------------------------------------------------------------ DPI levels

/// What the maker's guide says a new mouse has, colours included.
pub fn defaults() -> Tuning {
    let level = |(dpi, rgb)| Level { dpi, rgb };
    let list = [
        (400, (0xFF, 0xA4, 0x0D)),
        (800, (0x26, 0xB4, 0xFF)),
        (1600, (0xFF, 0x26, 0x26)),
        (3200, (0x18, 0xB3, 0x0A)),
    ];
    Tuning { levels: list.map(level).to_vec(), active: 2, rate: 1000 }
}

/// The maker's defaults for what Clickwell has no control for.
const LIFT_OFF: u8 = 1;
const DEBOUNCE: u8 = 10;
/// For levels that are added.
const MORE: [Rgb; 6] = [
    (0xBA, 0x01, 0xFF),
    (0x00, 0xFF, 0xFF),
    (0xFF, 0xA4, 0x0D),
    (0x26, 0xB4, 0xFF),
    (0xFF, 0x26, 0x26),
    (0x18, 0xB3, 0x0A),
];

/// A typed number as a DPI the mouse has (steps of 50), or None.
pub fn parse_dpi(s: &str) -> Option<u32> {
    let n: u32 = s.trim().parse().ok()?;
    (DPI.0..=DPI.1).contains(&n).then(|| (n + DPI.2 / 2) / DPI.2 * DPI.2)
}

/// Editing the list. False: not possible, nothing changed.
impl Tuning {
    pub fn add(&mut self) -> bool {
        let ok = self.levels.len() < MOST_LEVELS;
        if ok {
            let last = self.levels.last().map_or(400, |l| l.dpi);
            let free = MORE.into_iter().find(|c| self.levels.iter().all(|l| l.rgb != *c));
            self.levels.push(Level { dpi: (last * 2).clamp(DPI.0, DPI.1), rgb: free.unwrap_or(MORE[0]) });
        }
        ok
    }

    /// If the chosen level goes, the one that takes its place is chosen, or else the last.
    pub fn remove(&mut self, i: usize) -> bool {
        let ok = self.levels.len() > 1 && i < self.levels.len();
        if ok {
            self.levels.remove(i);
            if self.active > i {
                self.active -= 1;
            }
            self.active = self.active.min(self.levels.len() - 1);
        }
        ok
    }

    pub fn check(&self) -> Result<(), String> {
        let fits = |l: &Level| (DPI.0..=DPI.1).contains(&l.dpi) && l.dpi.is_multiple_of(DPI.2);
        if self.levels.is_empty() || self.levels.len() > MOST_LEVELS {
            Err(format!("the mouse holds 1 to {MOST_LEVELS} DPI levels"))
        } else if !self.levels.iter().all(fits) {
            Err(format!("a DPI level is {} to {}, in steps of {}", DPI.0, DPI.1, DPI.2))
        } else if self.active >= self.levels.len() {
            Err("the chosen level doesn't exist".into())
        } else if !RATES.contains(&self.rate) {
            Err("the mouse doesn't have that report rate".into())
        } else {
            Ok(())
        }
    }
}

// ------------------------------------------------------------------ what was sent

/// The record of what this mouse was sent. Not part of an export: elsewhere it would be untrue.
pub const FILE: &str = "glorious-i2.json";

fn sent(ctx: &Ctx) -> Map {
    read_map(&ctx.dir().join(FILE)).unwrap_or_default()
}

/// The light Clickwell last sent, None if it never did.
pub fn sent_light(ctx: &Ctx) -> Option<Map> {
    sent(ctx).get("light")?.as_object().cloned()
}

/// The levels Clickwell last sent, None if it never did or the record makes no sense.
pub fn sent_tuning(ctx: &Ctx) -> Option<Tuning> {
    let all = sent(ctx);
    let t = all.get("performance")?;
    let n = |v: &Value| u32::try_from(v.as_u64()?).ok();
    let level = |l: &Value| Some(Level { dpi: n(&l["dpi"])?, rgb: parse_hex(text(l.get("color")))? });
    let levels = t["levels"].as_array()?.iter().map(level).collect::<Option<Vec<_>>>()?;
    let t = Tuning { levels, active: n(&t["active"])? as usize, rate: n(&t["rate"])? };
    t.check().is_ok().then_some(t)
}

/// Send, then remember; one at a time over all programs, so the parts of two writes never mix.
fn send(ctx: &Ctx, wire: &mut dyn Wire, key: &str, block: Block, record: Value) -> Result<(), String> {
    let _one = Lock::wait(&runtime(ctx, "clickwell-glorious.lock"));
    let mut all = sent(ctx);
    let mut blocks = vec![block];
    // The mouse may be using another of its three profiles, if the maker's program set that. Saving levels
    // makes sure of the first one; a colour only the first time, because it takes half a second.
    if key == "performance" || all.is_empty() {
        blocks.push(Block::Profile(PROFILE));
    }
    wire.send(&blocks).map_err(|e| why(&e))?;
    all.insert(key.into(), record);
    let saved = write_atomic(&ctx.dir().join(FILE), &dumps_pretty(&all.into()));
    saved.map_err(|e| format!("the mouse has it, but Clickwell can't remember it: {e}"))
}

pub fn send_tuning(ctx: &Ctx, wire: &mut dyn Wire, t: &Tuning) -> Result<(), String> {
    t.check()?;
    let levels: Vec<_> = t.levels.iter().map(|l| json!({"dpi": l.dpi, "color": hex(l.rgb)})).collect();
    let record = json!({"levels": levels, "active": t.active, "rate": t.rate,
                        "lift_off": LIFT_OFF, "debounce": DEBOUNCE});
    let block = Block::Performance(Performance {
        levels: t.levels.clone(),
        active: t.active,
        rate: t.rate,
        lift_off: LIFT_OFF,
        debounce: DEBOUNCE,
        motion_sync: false,
    });
    send(ctx, wire, "performance", block, record)
}

pub fn send_light(ctx: &Ctx, wire: &mut dyn Wire, l: &Light) -> Result<(), String> {
    let solid = EFFECTS[0].1;
    let effect = EFFECTS.iter().find(|e| Some(e.0) == l.effect.as_deref()).map_or(solid, |e| e.1);
    let brightness = l.brightness.clamp(5, 100); // 0 would make the mouse go back to its own light
    let block = Block::Lighting(Lighting {
        effect: if l.on { effect } else { 0 },
        colours: vec![l.rgb],
        speed: 50,
        on_cable: brightness,
        wireless: brightness,
    });
    send(ctx, wire, "light", block, effects::with_light(&Map::new(), l).into())
}

// ------------------------------------------------------------------ battery

/// A battery message in an input report: `06 FB percent x`. The last byte only alternates.
pub fn battery_in(report: &[u8]) -> Option<u8> {
    match report {
        [6, 0xFB, p @ 0..=100, ..] => Some(*p),
        _ => None,
    }
}

fn battery_file(ctx: &Ctx) -> PathBuf {
    runtime(ctx, "clickwell-glorious-battery")
}

/// The charge the receiver last passed on, if that was within a day. On the cable the mouse doesn't tell.
pub fn battery(ctx: &Ctx) -> Option<u8> {
    let (_, Link::Receiver) = node(ctx)? else { return None };
    let f = battery_file(ctx);
    let age = f.metadata().ok()?.modified().ok()?.elapsed().unwrap_or_default();
    let p = std::fs::read_to_string(f).ok()?.trim().parse().ok()?;
    (age < Duration::from_secs(24 * 3600) && p <= 100).then_some(p)
}

/// Read until a battery message comes, for at most `time`. Only listens.
fn listen(path: &Path, time: Duration) -> io::Result<Option<u8>> {
    let nonblock = rustix::fs::OFlags::NONBLOCK.bits() as i32;
    let mut dev = File::options().read(true).custom_flags(nonblock).open(path)?;
    let end = Instant::now() + time;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let left = Timespec { tv_sec: left.as_secs() as i64, tv_nsec: i64::from(left.subsec_nanos()) };
        if poll(&mut [PollFd::new(&dev, PollFlags::IN)], Some(&left))? == 0 {
            break;
        }
        // Every movement arrives here too, 1000 times a second. The kernel keeps 64 reports, so
        // picking them up 33 times a second is enough and costs next to nothing.
        std::thread::sleep(Duration::from_millis(30));
        let mut b = [0; 64];
        loop {
            match dev.read(&mut b) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    if let Some(p) = battery_in(&b[..n]) {
                        return Ok(Some(p));
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(None)
}

/// Keep the battery level up to date in the background, for this and other Clickwells. The mouse sends
/// it every 20 to 40 s while it is used; after one it isn't listened to for five minutes.
pub fn watch_battery(ctx: &Ctx) {
    if !ctx.var("CLICKWELL_NO_HARDWARE").is_empty() {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let step = Duration::from_secs(10);
        let _one = loop {
            match Lock::take(&runtime(&ctx, "clickwell-glorious-battery.lock")) {
                Some(l) => break l,
                None => std::thread::sleep(step), // the window or the background service does it
            }
        };
        let mut next = Instant::now();
        loop {
            match node(&ctx) {
                Some((path, Link::Receiver)) if Instant::now() >= next => match listen(&path, step) {
                    Ok(Some(p)) => {
                        let _ = write_atomic(&battery_file(&ctx), &p.to_string()); // only for show
                        next = Instant::now() + 30 * step;
                    }
                    Ok(None) => {}
                    Err(_) => std::thread::sleep(step),
                },
                Some((_, Link::Cable)) => {
                    let _ = std::fs::remove_file(battery_file(&ctx)); // charging: the old level is wrong soon
                    next = Instant::now();
                    std::thread::sleep(step);
                }
                _ => std::thread::sleep(step),
            }
        }
    });
}
