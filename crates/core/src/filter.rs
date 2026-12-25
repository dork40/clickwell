//! The click filter: debounce, click-lock and button remaps for any mouse, plus the software
//! lighting effect. It takes a mouse over (evdev grab) and passes every event through a virtual
//! copy of it.
//!
//! The events themselves go through a thread of their own, see input.rs. Everything here may take
//! its time: settings files, looking for mice, the lighting, commands, the log, the numbers for the
//! window.

use crate::clickmode::{self, Mode};
use crate::ctx::Ctx;
use crate::debounce::{BUTTONS, Click, ClickLock, Debounce, Recent, Rules, norm};
use crate::devices::native;
use crate::effects::{self, Player};
use crate::hyperx;
use crate::input::{self, Input, Lane, News, Numbers, Order};
use crate::keep;
use crate::pyjson::{Map, int};
use crate::remap::{self, MacroEvent, Out, Remapper};
use crate::rest::Hand;
use crate::settings::{self, ALL};
use crate::status::{self, Board, Status};
use crate::sys;
use evdev::{EventType, KeyCode};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::inotify;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::SystemTime;

/// The virtual copy's physical path. The Python version uses the same, so neither filters the
/// other's output.
pub const PHYS: &str = "clickwell-debounce";

// ------------------------------------------------------------------ what to do with which mouse

/// This mouse's own settings. Desktops shorten names, so a prefix is enough.
fn own<'a>(state: &'a Map, name: &str) -> Option<&'a Map> {
    let n = norm(name);
    let hit = |k: &&String| k.as_str() != ALL && !n.is_empty() && norm(k).starts_with(&n);
    settings::entry(state, state.keys().find(hit)?)
}

/// "All mice" means external (USB) mice; a built-in touchpad is left alone.
pub fn rules_for(state: &Map, name: &str, phys: &str) -> Rules {
    let own = own(state, name);
    let all = phys.starts_with("usb").then(|| settings::entry(state, ALL)).flatten();
    let ms = |k: &str| [own, all].iter().map(|e| int(e.and_then(|e| e.get(k)))).find(|v| *v != 0).unwrap_or(0);
    let mut remap = remap::of(all);
    settings::update(&mut remap, &remap::of(own));
    let every = all.is_some() && clickmode::mode(state) == Mode::Butterfly;
    let debounce_ms = if every { 0 } else { ms("debounce_ms") };
    Rules { debounce_ms, every, click_lock_ms: ms("click_lock_ms"), remap }
}

/// Does any mouse need the filter?
pub fn wanted(state: &Map) -> bool {
    clickmode::mode(state) == Mode::Butterfly
        || state.values().filter_map(|v| v.as_object()).any(|s| {
            int(s.get("debounce_ms")) > 0 || int(s.get("click_lock_ms")) > 0 || !remap::of(Some(s)).is_empty()
        })
}

pub fn needed(state: &Map, light: &Map) -> bool {
    wanted(state) || effects::soft_wanted(light)
}

// ------------------------------------------------------------------ the logic, without devices

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
const BTN_LEFT: u16 = 0x110;

/// (type, code, value)
pub type Event = (u16, u16, i32);
pub const SYN: Event = (EV_SYN, 0, 0);

/// One mouse: debounce, then click-lock, then remap. Times are seconds on any steady clock. Movement and
/// clicks allocate nothing (tests/no_allocation.rs); only macros and commands do.
pub struct Logic {
    debounce: Debounce,
    click_lock: ClickLock,
    pub remap: Remapper,
    /// Buttons held on the real mouse, in the order of `BUTTONS`.
    held: [bool; 8],
    /// Everything the virtual mouse is holding down, sorted.
    down: Vec<u16>,
    /// Only used inside `expire` and `update`.
    late: Vec<(u16, i32)>,
    /// Keys still to be typed, with the time each is due.
    typing: VecDeque<(f64, u16, i32)>,
    /// Commands to start.
    pub commands: VecDeque<String>,
    /// Presses the switch made, and those passed on.
    pub clicks: u64,
    pub passed: u64,
}

impl Logic {
    pub fn new(r: &Rules) -> Self {
        let mut debounce = Debounce::default();
        debounce.set(r.debounce_ms, r.every, 0.0, &mut vec![]);
        Logic {
            debounce,
            click_lock: ClickLock::new(r.click_lock_ms.max(0)),
            remap: Remapper::new(&r.remap),
            held: [false; 8],
            down: Vec::with_capacity(16),
            late: Vec::with_capacity(8),
            typing: VecDeque::new(),
            commands: VecDeque::new(),
            clicks: 0,
            passed: 0,
        }
    }

    /// New settings while running. Buttons being held keep working.
    pub fn update(&mut self, old: &Rules, new: &Rules, now: f64, out: &mut Vec<Event>) {
        self.debounce.set(new.debounce_ms, new.every, now, &mut self.late);
        self.pass_late(now, out);
        if old.remap != new.remap || (self.click_lock.locked && old.click_lock_ms != new.click_lock_ms) {
            self.release(out); // the release of what is down now would go to the wrong place
            self.remap = Remapper::new(&new.remap);
        }
        if old.click_lock_ms != new.click_lock_ms {
            self.click_lock = ClickLock::new(new.click_lock_ms.max(0));
        }
    }

    /// Presses that were bounces.
    pub fn stopped(&self) -> u64 {
        self.clicks - self.passed - self.debounce.presses_waiting()
    }

    pub fn last_gap(&self) -> Option<f64> {
        self.debounce.last_gap
    }

    /// The last presses, oldest first, and what became of them.
    pub fn recent(&self) -> Recent {
        self.debounce.recent
    }

    /// Is anything still down on the virtual mouse, or about to be typed?
    pub fn busy(&self) -> bool {
        !self.down.is_empty() || self.deadline().is_some()
    }

    /// How long releases wait, in seconds.
    pub fn hold(&self) -> f64 {
        self.debounce.hold()
    }

    /// One event from the real mouse.
    pub fn feed(&mut self, (t, code, value): Event, now: f64, out: &mut Vec<Event>) {
        if t != EV_KEY || !BUTTONS.contains(&code) {
            out.push((t, code, value));
            return;
        }
        self.expire(now, out); // what was due before this event comes before it
        let was = std::mem::replace(&mut self.held[usize::from(code - BUTTONS.start)], value != 0);
        self.clicks += u64::from(value != 0 && !was);
        let passed = if value == 0 || value == 1 { self.debounce.feed(code, value, now) } else { Some(value) };
        if let Some(v) = passed {
            self.debounced(code, v, now, out);
        }
    }

    fn expire(&mut self, now: f64, out: &mut Vec<Event>) {
        self.debounce.expire(now, &mut self.late);
        self.pass_late(now, out);
    }

    fn pass_late(&mut self, now: f64, out: &mut Vec<Event>) {
        if self.late.is_empty() {
            return;
        }
        for i in 0..self.late.len() {
            let (code, v) = self.late[i];
            self.debounced(code, v, now, out);
        }
        self.late.clear();
        out.push(SYN);
    }

    fn debounced(&mut self, code: u16, value: i32, now: f64, out: &mut Vec<Event>) {
        self.passed += u64::from(value == 1);
        let value = match code {
            BTN_LEFT => self.click_lock.feed(value, now),
            _ => Some(value),
        };
        let Some(value) = value else { return };
        let Logic { remap, down, typing, commands, .. } = self;
        remap.handle(code, value, |o| match o {
            Out::Emit(c, v) => emit(down, c, v, out),
            Out::Command(c) => commands.push_back(c.to_owned()),
            Out::Macro(events) => {
                let mut at = typing.back().map_or(now, |k| k.0.max(now));
                for e in events {
                    match *e {
                        MacroEvent::Sleep(s) => at += s,
                        MacroEvent::Key(c, v) => typing.push_back((at, c, v)),
                    }
                }
            }
        });
    }

    /// After lost events: pass on a button's real state only if the logic has it wrong.
    pub fn resync(&mut self, code: u16, value: i32, now: f64, out: &mut Vec<Event>) {
        if self.held[usize::from(code - BUTTONS.start)] != (value != 0) {
            self.feed((EV_KEY, code, value), now, out);
        }
    }

    /// Things that are due without a new event.
    pub fn tick(&mut self, now: f64, out: &mut Vec<Event>) {
        self.expire(now, out);
        while let Some((_, c, v)) = self.typing.pop_front_if(|k| k.0 <= now) {
            emit(&mut self.down, c, v, out);
            out.push(SYN);
        }
    }

    /// When `tick` has something to do next.
    pub fn deadline(&self) -> Option<f64> {
        let l = self.debounce.next_deadline();
        let t = self.typing.front().map(|k| k.0);
        [l, t].into_iter().flatten().min_by(f64::total_cmp)
    }

    /// Let go of everything.
    pub fn release(&mut self, out: &mut Vec<Event>) {
        self.typing.clear();
        for code in self.down.drain(..) {
            out.push((EV_KEY, code, 0));
        }
        if !out.is_empty() {
            out.push(SYN);
        }
    }
}

fn emit(down: &mut Vec<u16>, code: u16, value: i32, out: &mut Vec<Event>) {
    match (down.binary_search(&code), value) {
        (Ok(i), 0) => drop(down.remove(i)),
        (Err(i), 1..) => down.insert(i, code),
        _ => {}
    }
    out.push((EV_KEY, code, value));
}

// ------------------------------------------------------------------ the service

/// What is known here about a mouse that the input thread has.
struct Seat {
    id: u32,
    path: PathBuf,
    name: String,
    phys: String,
    rules: Rules,
    /// Every key its copy can send.
    keys: BTreeSet<u16>,
}

impl Seat {
    fn log(&self) {
        let (ms, n) = (self.rules.debounce_ms, Remapper::new(&self.rules.remap).len());
        let clicks = if self.rules.every { "every press passes".into() } else { format!("debounce {ms} ms") };
        println!("clickwell-filter: {} -> {clicks}, {n} remapped button(s)", self.name);
    }
}

struct Filter {
    ctx: Ctx,
    state: Map,
    input: Input,
    seats: Vec<Seat>,
    next: u32,
    /// Said once in the log, not every retry.
    refused: HashSet<PathBuf>,
    /// Why a mouse that wants filtering has none, for the window.
    error: Option<String>,
    /// Tests name their own device here, so a run can never touch a real mouse.
    only_phys: Option<String>,
    /// The time of day when the steady clock was 0.
    began: f64,
}

impl Filter {
    /// Pick up mice that want filtering and aren't held yet. False if one has to be retried.
    fn scan(&mut self) -> bool {
        let mut all = true;
        self.error = None;
        for (path, dev) in evdev::raw_stream::enumerate() {
            let phys = dev.physical_path().unwrap_or("").to_owned();
            let ours = [PHYS, "py-evdev-uinput", ""].contains(&phys.as_str());
            let skip = self.only_phys.as_ref().is_some_and(|p| !phys.starts_with(p.as_str()));
            let mouse = dev.supported_events().contains(EventType::RELATIVE)
                && dev.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_LEFT));
            let full = self.seats.len() >= input::MICE;
            if ours || skip || !mouse || full || self.seats.iter().any(|l| l.path == path) {
                continue;
            }
            let name = dev.name().unwrap_or("Mouse").to_owned();
            let rules = rules_for(&self.state, dev.name().unwrap_or(""), &phys);
            if !rules.any() {
                continue;
            }
            self.next += 1;
            match Lane::new(self.next, dev, rules.clone()) {
                Ok((lane, keys)) => {
                    let seat = Seat { id: self.next, path, name, phys, rules, keys };
                    seat.log();
                    self.seats.push(seat);
                    self.input.send(Order::Take(lane));
                }
                Err(e) => {
                    println!("clickwell-filter: can't make a virtual mouse: {e}");
                    self.error = Some(format!("can't make a virtual mouse with /dev/uinput ({e})"));
                    all = false;
                }
            }
        }
        all
    }

    /// settings.json was written: mice already held just get their new times. True if there may
    /// be other mice to take over now.
    fn reload(&mut self) -> bool {
        let state = settings::load(&self.ctx);
        if state == self.state {
            return false;
        }
        self.state = state;
        let (state, input) = (&self.state, &self.input);
        self.seats.retain_mut(|s| {
            let rules = rules_for(state, &s.name, &s.phys);
            if rules == s.rules {
                return true;
            }
            if !Remapper::new(&rules.remap).needed_keys().is_subset(&s.keys) {
                input.send(Order::LetGo(s.id)); // a key this copy can't type: it needs another one
                return false;
            }
            s.rules = rules.clone();
            s.log();
            input.send(Order::Rules(s.id, rules));
            true
        });
        true
    }

    /// What the input thread has to tell. When to look for mice again, if it lost one.
    fn news(&mut self, now: f64) -> Option<f64> {
        let mut again = None;
        for n in self.input.news() {
            match n {
                News::Command(c) => self.command(&c),
                News::Gone(id, lane, why) => {
                    drop(lane); // takes the copy away
                    let Some(i) = self.seats.iter().position(|s| s.id == id) else { continue };
                    let s = self.seats.remove(i);
                    again = Some(if why.is_some() { now + 3.0 } else { now }); // held by something else, or unplugged
                    if let Some(e) = why.filter(|e| e.raw_os_error() != Some(libc::ENODEV)) {
                        self.error = Some(format!("can't take over {} ({e})", s.name));
                        if self.refused.insert(s.path) {
                            println!("clickwell-filter: can't take over {}: {e}", s.name);
                        }
                    }
                }
            }
        }
        again
    }

    fn status(&self) -> Status {
        let click = |c: &Click| status::Click {
            at: ((self.began + c.at) * 1000.0).round() / 1000.0,
            gap_ms: c.gap.map(|g| (g * 10_000.0).round() / 10.0),
            passed: c.passed,
        };
        let mouse = |n: Numbers| {
            let name = self.seats.iter().find(|s| s.id == n.id)?.name.clone();
            Some(status::Mouse {
                name,
                held: n.held,
                debounce_ms: n.debounce_ms,
                clicks: n.clicks,
                passed: n.passed,
                stopped: n.stopped,
                last_gap_ms: n.last_gap.map(|s| s * 1000.0),
                hold_ms: n.hold * 1000.0,
                every: n.every,
                recent: n.recent.iter().flatten().map(click).collect(),
                added: n.delay.added(),
            })
        };
        Status { mice: self.input.numbers().into_iter().filter_map(mouse).collect(), error: self.error.clone() }
    }

    /// Run the command of a remapped button, detached, with the desktop's variables.
    fn command(&self, cmd: &str) {
        let home = self.ctx.home.to_string_lossy().into_owned();
        let env = session_env(&self.ctx);
        let mut argv = vec!["/usr/bin/env", "-C", &home];
        argv.extend(env.iter().map(String::as_str));
        argv.extend(["/bin/sh", "-c", cmd]);
        if let Err(e) = input::unlimited(|| self.ctx.host.spawn(&argv)) {
            println!("clickwell-filter: command failed: {e}");
        }
    }
}

/// A user service may lack the desktop's variables; fill in what can be found.
fn session_env(ctx: &Ctx) -> Vec<String> {
    let mut out = vec![];
    let names = |d: PathBuf| {
        let rd = std::fs::read_dir(d).into_iter().flatten().flatten();
        rd.filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.file_name().into_string().ok()?)))
            .collect::<Vec<_>>()
    };
    if ctx.var("WAYLAND_DISPLAY").is_empty() {
        let w = names(ctx.runtime.clone()).into_iter().map(|n| n.1);
        let w = w.filter(|n| n.starts_with("wayland-") && !n.ends_with(".lock")).min();
        out.extend(w.map(|w| format!("WAYLAND_DISPLAY={w}")));
    }
    if ctx.var("HYPRLAND_INSTANCE_SIGNATURE").is_empty() {
        let newest = names(ctx.runtime.join("hypr")).into_iter().max();
        out.extend(newest.map(|n| format!("HYPRLAND_INSTANCE_SIGNATURE={}", n.1)));
    }
    if ctx.var("DISPLAY").is_empty() {
        out.push("DISPLAY=:0".into());
    }
    out
}

/// The software effect, if one is wanted; a playing one just gets the new colours.
fn soft_effect(ctx: &Ctx, playing: Option<Player>) -> Option<Player> {
    let light = effects::load_light(ctx);
    if !effects::soft_wanted(&light) || !native::present(ctx) {
        return None;
    }
    if let Some(p) = playing {
        p.set(light);
        return Some(p);
    }
    let what = crate::pyjson::text(light.get("soft_effect")).to_owned();
    println!("clickwell-filter: HyperX software effect '{what}'");
    let mut wire = hyperx::open(ctx);
    let mut hand = Hand::on_haste(ctx);
    let show = Box::new(move |rgb| hyperx::show(wire.as_mut(), rgb, 100, true, false));
    Some(Player::start(light, Box::new(move || hand.resting()), show))
}

/// The service: runs until it is told to stop, and follows the settings files by itself.
pub fn run(ctx: &Ctx) -> io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let (stop, tell) = UnixStream::pair()?;
    for s in [SIGTERM, SIGINT, SIGHUP] {
        signal_hook::low_level::pipe::register(s, tell.try_clone()?)?;
    }
    // watched before they are read, so no change is missed
    use inotify::WatchFlags as W;
    let files = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    std::fs::create_dir_all(ctx.dir())?;
    inotify::add_watch(&files, ctx.dir(), W::CLOSE_WRITE | W::MOVED_TO | W::DELETE)?;
    let state = settings::load(ctx);
    let mut effect = soft_effect(ctx, None);
    if !wanted(&state) && effect.is_none() {
        println!("clickwell-filter: nothing to do");
        return Ok(());
    }
    keep::store_soon(ctx); // a colour from before a crash or a shutdown
    let board = Board::new(ctx);
    let only_phys = Some(ctx.var("CLICKWELL_ONLY_PHYS").to_owned()).filter(|p| !p.is_empty());
    let began =
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) - sys::now();
    let mut f = Filter {
        ctx: ctx.clone(),
        state,
        input: Input::start()?,
        seats: vec![],
        next: 0,
        refused: HashSet::new(),
        error: None,
        only_phys,
        began,
    };

    // new mice announce themselves here, so nothing has to wake up just to look
    let news = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    inotify::add_watch(&news, "/dev/input", W::CREATE | W::ATTRIB)?;
    let (mut scan_at, mut shown) = (Some(0.0), None);
    loop {
        let wait = scan_at.map(|t| input::until(t - sys::now()));
        let ready = {
            let mut fds = [&stop as &dyn AsFd, &news, &files, f.input.bell()]
                .map(|f| PollFd::from_borrowed_fd(f.as_fd(), PollFlags::IN));
            match poll(&mut fds, wait.as_ref()) {
                Err(rustix::io::Errno::INTR) => continue,
                r => r?,
            };
            fds.map(|p| !p.revents().is_empty())
        };
        if ready[0] {
            return f.input.finish();
        }
        let now = sys::now();
        if ready[1] {
            drain(&news);
            scan_at = Some(now + 0.3); // let udev finish with it
        }
        if ready[2] {
            drain(&files);
            if f.reload() {
                scan_at = Some(now);
            }
            effect = soft_effect(ctx, effect);
        }
        if ready[3] {
            drain(f.input.bell());
            if f.input.over() {
                f.input.finish()?;
                return Err(io::Error::other("the input thread ended"));
            }
            scan_at = f.news(now).or(scan_at);
        }
        if scan_at.is_some_and(|t| now >= t) {
            scan_at = (!f.scan()).then_some(now + 3.0);
        }
        let status = f.status();
        if shown.as_ref() != Some(&status) {
            board.show(&status);
            shown = Some(status);
        }
    }
}

fn drain(fd: impl AsFd) {
    let mut buf = [0u8; 4096];
    while rustix::io::read(&fd, &mut buf).is_ok_and(|n| n > 0) {}
}
