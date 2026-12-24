//! The click filter: debounce, click-lock and button remaps for any mouse, plus the software
//! lighting effect. It takes a mouse over (evdev grab) and passes every event through a virtual
//! copy of it.
//!
//! The mouse always comes back: the kernel drops the grab and removes the copy (releasing its
//! buttons) when this process ends in any way, and an alarm ends it if it ever hangs.
//! A mouse is only taken over while none of its buttons is down, so no press loses its release.

use crate::clickmode::{self, Mode};
use crate::ctx::Ctx;
use crate::debounce::{BUTTONS, Click, ClickLock, Debounce, Rules, norm};
use crate::devices::native;
use crate::effects::{self, Player};
use crate::hyperx;
use crate::keep;
use crate::pyjson::{Map, int};
use crate::remap::{self, MacroEvent, Out, Remapper};
use crate::rest::Hand;
use crate::settings::{self, ALL};
use crate::status::{self, Board, Status};
use crate::sys::{self, Looks, VirtualMouse};
use evdev::raw_stream::RawDevice;
use evdev::{AbsInfo, EventType, KeyCode};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::ffi::CStr;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

/// The virtual copy's physical path. The Python version uses the same, so neither filters the
/// other's output.
pub const PHYS: &str = "clickwell-debounce";
const PHYS_C: &CStr = c"clickwell-debounce";
/// The desktop needs a moment to see the copy before the real mouse goes quiet.
const SETTLE: f64 = 0.2;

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

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const BTN_LEFT: u16 = 0x110;

/// (type, code, value)
pub type Event = (u16, u16, i32);
const SYN: Event = (EV_SYN, 0, 0);

/// One mouse: debounce, then click-lock, then remap. Times are seconds on any steady clock.
pub struct Logic {
    debounce: Debounce,
    click_lock: ClickLock,
    remap: Remapper,
    /// Buttons held on the real mouse.
    held: BTreeSet<u16>,
    /// Everything the virtual mouse is holding down.
    down: BTreeSet<u16>,
    /// Keys still to be typed, with the time each is due.
    typing: VecDeque<(f64, u16, i32)>,
    /// Commands to start.
    pub commands: Vec<String>,
    /// Presses the switch made, and those passed on.
    pub clicks: u64,
    pub passed: u64,
}

impl Logic {
    pub fn new(r: &Rules) -> Self {
        let mut debounce = Debounce::default();
        debounce.set(r.debounce_ms, r.every, 0.0);
        Logic {
            debounce,
            click_lock: ClickLock::new(r.click_lock_ms.max(0)),
            remap: Remapper::new(&r.remap),
            held: BTreeSet::new(),
            down: BTreeSet::new(),
            typing: VecDeque::new(),
            commands: vec![],
            clicks: 0,
            passed: 0,
        }
    }

    /// New settings while running. Buttons being held keep working.
    pub fn update(&mut self, old: &Rules, new: &Rules, now: f64, out: &mut Vec<Event>) {
        let settled = self.debounce.set(new.debounce_ms, new.every, now);
        self.late(settled, now, out);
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
    pub fn recent(&self) -> impl Iterator<Item = &Click> {
        self.debounce.recent.iter()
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
        match value {
            0 => drop(self.held.remove(&code)),
            _ => self.clicks += u64::from(self.held.insert(code)),
        }
        let passed = if value == 0 || value == 1 { self.debounce.feed(code, value, now) } else { Some(value) };
        if let Some(v) = passed {
            self.debounced(code, v, now, out);
        }
    }

    fn expire(&mut self, now: f64, out: &mut Vec<Event>) {
        let late = self.debounce.expire(now);
        self.late(late, now, out);
    }

    fn late(&mut self, late: Vec<(u16, i32)>, now: f64, out: &mut Vec<Event>) {
        for &(code, v) in &late {
            self.debounced(code, v, now, out);
        }
        if !late.is_empty() {
            out.push(SYN);
        }
    }

    fn debounced(&mut self, code: u16, value: i32, now: f64, out: &mut Vec<Event>) {
        self.passed += u64::from(value == 1);
        let value = match code {
            BTN_LEFT => self.click_lock.feed(value, now),
            _ => Some(value),
        };
        for o in value.map(|v| self.remap.handle(code, v)).unwrap_or_default() {
            match o {
                Out::Emit(c, v) => self.emit(c, v, out),
                Out::Command(c) => self.commands.push(c),
                Out::Macro(events) => {
                    let mut at = self.typing.back().map_or(now, |k| k.0.max(now));
                    for e in events {
                        match e {
                            MacroEvent::Sleep(s) => at += s,
                            MacroEvent::Key(c, v) => self.typing.push_back((at, c, v)),
                        }
                    }
                }
            }
        }
    }

    fn emit(&mut self, code: u16, value: i32, out: &mut Vec<Event>) {
        match value {
            0 => self.down.remove(&code),
            _ => self.down.insert(code),
        };
        out.push((EV_KEY, code, value));
    }

    /// After lost events: pass on a button's real state only if the logic has it wrong.
    pub fn resync(&mut self, code: u16, value: i32, now: f64, out: &mut Vec<Event>) {
        if self.held.contains(&code) != (value != 0) {
            self.feed((EV_KEY, code, value), now, out);
        }
    }

    /// Things that are due without a new event.
    pub fn tick(&mut self, now: f64, out: &mut Vec<Event>) {
        self.expire(now, out);
        while let Some((_, c, v)) = self.typing.pop_front_if(|k| k.0 <= now) {
            self.emit(c, v, out);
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
        for code in std::mem::take(&mut self.down) {
            out.push((EV_KEY, code, 0));
        }
        if !out.is_empty() {
            out.push(SYN);
        }
    }
}

// ------------------------------------------------------------------ devices

struct Lane {
    path: PathBuf,
    name: String,
    phys: String,
    rules: Rules,
    /// Every key the copy can send.
    keys: BTreeSet<u16>,
    dev: RawDevice,
    copy: VirtualMouse,
    logic: Logic,
    /// None while the real mouse still works directly; the time it may be taken over.
    grab_at: Option<f64>,
    /// The kernel dropped events: skip to the next report, then compare buttons.
    dropped: bool,
}

/// A virtual mouse with the same name and abilities, so per-mouse desktop settings still match.
fn copy_of(dev: &RawDevice, keys: &BTreeSet<u16>) -> io::Result<VirtualMouse> {
    let id = dev.input_id();
    let absolute = match dev.supported_absolute_axes() {
        None => vec![],
        Some(_) => {
            let six = |i: AbsInfo| [i.value(), i.minimum(), i.maximum(), i.fuzz(), i.flat(), i.resolution()];
            dev.get_absinfo()?.map(|(a, i)| (a.0, six(i))).collect()
        }
    };
    VirtualMouse::new(&Looks {
        name: dev.name().unwrap_or("Mouse").as_bytes(),
        phys: PHYS_C,
        id: [id.bus_type().0, id.vendor(), id.product(), id.version()],
        keys: keys.iter().copied().collect(),
        relative: dev.supported_relative_axes().into_iter().flat_map(|a| a.iter()).map(|a| a.0).collect(),
        misc: dev.misc_properties().into_iter().flat_map(|m| m.iter()).map(|m| m.0).collect(),
        properties: dev.properties().iter().map(|p| p.0).collect(),
        absolute,
    })
}

fn buttons_down(dev: &RawDevice) -> bool {
    dev.get_key_state().is_ok_and(|s| s.iter().any(|k| BUTTONS.contains(&k.code())))
}

impl Lane {
    fn new(path: PathBuf, dev: RawDevice, rules: Rules, now: f64) -> io::Result<Lane> {
        let logic = Logic::new(&rules);
        let mut keys: BTreeSet<u16> = dev.supported_keys().into_iter().flat_map(|k| k.iter()).map(|k| k.0).collect();
        keys.extend(logic.remap.needed_keys());
        let copy = copy_of(&dev, &keys)?;
        let name = dev.name().unwrap_or("Mouse").to_owned();
        let phys = dev.physical_path().unwrap_or("").to_owned();
        let grab_at = Some(now + SETTLE);
        let lane = Lane { path, name, phys, rules, keys, dev, copy, logic, grab_at, dropped: false };
        lane.log();
        Ok(lane)
    }

    fn log(&self) {
        let (ms, n) = (self.rules.debounce_ms, self.logic.remap.len());
        let clicks = if self.rules.every { "every press passes".into() } else { format!("debounce {ms} ms") };
        println!("clickwell-filter: {} -> {clicks}, {n} remapped button(s)", self.name);
    }

    /// Use new settings without letting go of the mouse. False if they need another copy: a
    /// remap to a key that this one can't type.
    fn update(&mut self, rules: Rules, now: f64) -> io::Result<bool> {
        if rules == self.rules {
            return Ok(true);
        }
        if !Remapper::new(&rules.remap).needed_keys().is_subset(&self.keys) {
            return Ok(false);
        }
        let mut out = vec![];
        self.logic.update(&self.rules, &rules, now, &mut out);
        self.rules = rules;
        self.log();
        self.write(&mut out)?;
        Ok(true)
    }

    /// `began`: the time of day when the filter's own clock was 0.
    fn status(&self, began: f64) -> status::Mouse {
        let click = |c: &Click| status::Click {
            at: ((began + c.at) * 1000.0).round() / 1000.0,
            gap_ms: c.gap.map(|g| (g * 10_000.0).round() / 10.0),
            passed: c.passed,
        };
        status::Mouse {
            name: self.name.clone(),
            held: self.grab_at.is_none(),
            debounce_ms: self.rules.debounce_ms,
            clicks: self.logic.clicks,
            passed: self.logic.passed,
            stopped: self.logic.stopped(),
            last_gap_ms: self.logic.last_gap().map(|s| s * 1000.0),
            hold_ms: self.logic.hold() * 1000.0,
            every: self.rules.every,
            recent: self.logic.recent().map(click).collect(),
        }
    }

    /// Take the mouse over once nothing is held on it.
    fn try_grab(&mut self, now: f64) -> io::Result<()> {
        if self.grab_at.is_none_or(|t| now < t) {
            return Ok(());
        }
        self.grab_at = Some(now + 0.05);
        if buttons_down(&self.dev) {
            return Ok(());
        }
        self.dev.grab()?;
        if buttons_down(&self.dev) {
            return self.dev.ungrab(); // pressed in between: the desktop has it, so wait
        }
        self.grab_at = None;
        Ok(())
    }

    fn write(&mut self, out: &mut Vec<Event>) -> io::Result<()> {
        if out.iter().all(|e| *e == SYN) {
            out.clear(); // nothing but an empty report
            return Ok(());
        }
        if out.last() != Some(&SYN) {
            out.push(SYN);
        }
        let done = self.copy.send(out);
        out.clear();
        done
    }

    fn read(&mut self, now: f64) -> io::Result<()> {
        let events: Vec<Event> = self.dev.fetch_events()?.map(|e| (e.event_type().0, e.code(), e.value())).collect();
        if self.grab_at.is_some() {
            return Ok(()); // the desktop still gets these itself
        }
        #[cfg(feature = "fakes")] // the VM test checks that a hang can't take the mouse away
        while std::env::var_os("CLICKWELL_TEST_HANG").is_some() && events.contains(&(EV_KEY, 0x117, 1)) {}
        let mut out = Vec::with_capacity(events.len() + 1);
        for e in events {
            const SYN_DROPPED: u16 = 3;
            match e {
                (EV_SYN, SYN_DROPPED, _) => self.dropped = true,
                SYN if self.dropped => {
                    self.dropped = false;
                    let held = self.dev.get_key_state()?;
                    for code in BUTTONS {
                        let v = i32::from(held.contains(KeyCode::new(code)));
                        self.logic.resync(code, v, now, &mut out);
                    }
                    out.push(SYN);
                }
                _ if self.dropped => {}
                e => self.logic.feed(e, now, &mut out),
            }
        }
        self.write(&mut out)
    }

    fn tick(&mut self, now: f64) -> io::Result<()> {
        if self.grab_at.is_some() {
            return self.try_grab(now);
        }
        let mut out = vec![];
        self.logic.tick(now, &mut out);
        self.write(&mut out)
    }

    fn deadline(&self) -> Option<f64> {
        self.grab_at.or_else(|| self.logic.deadline())
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        let mut out = vec![];
        self.logic.release(&mut out);
        let _ = self.write(&mut out);
        let _ = self.dev.ungrab();
    }
}

struct Filter {
    ctx: Ctx,
    state: Map,
    lanes: Vec<Lane>,
    /// Said once in the log, not every retry.
    refused: HashSet<PathBuf>,
    /// Why a mouse that wants filtering has none, for the window.
    error: Option<String>,
    /// Tests name their own device here, so a run can never touch a real mouse.
    only_phys: Option<String>,
    began: f64,
}

impl Filter {
    /// Pick up mice that want filtering and aren't held yet. False if one has to be retried.
    fn scan(&mut self, now: f64) -> bool {
        let mut all = true;
        self.error = None;
        for (path, dev) in evdev::raw_stream::enumerate() {
            let phys = dev.physical_path().unwrap_or("").to_owned();
            let ours = [PHYS, "py-evdev-uinput", ""].contains(&phys.as_str());
            let skip = self.only_phys.as_ref().is_some_and(|p| !phys.starts_with(p.as_str()));
            let mouse = dev.supported_events().contains(EventType::RELATIVE)
                && dev.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_LEFT));
            if ours || skip || !mouse || self.lanes.iter().any(|l| l.path == path) {
                continue;
            }
            let rules = rules_for(&self.state, dev.name().unwrap_or(""), &phys);
            if !rules.any() {
                continue;
            }
            match Lane::new(path, dev, rules, now) {
                Ok(l) => self.lanes.push(l),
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
    fn reload(&mut self, now: f64) -> bool {
        let state = settings::load(&self.ctx);
        if state == self.state {
            return false;
        }
        self.state = state;
        let state = &self.state;
        // one that wants nothing any more stays with everything off: letting go would only
        // move it to another device in the middle of what the user is doing
        self.lanes.retain_mut(|l| l.update(rules_for(state, &l.name, &l.phys), now).unwrap_or(false));
        true
    }

    fn status(&self) -> Status {
        Status { mice: self.lanes.iter().map(|l| l.status(self.began)).collect(), error: self.error.clone() }
    }

    /// Run commands of remapped buttons, detached, with the desktop's variables.
    fn commands(&mut self) {
        for cmd in self.lanes.iter_mut().flat_map(|l| std::mem::take(&mut l.logic.commands)) {
            let home = self.ctx.home.to_string_lossy().into_owned();
            let env = session_env(&self.ctx);
            let mut argv = vec!["/usr/bin/env", "-C", &home];
            argv.extend(env.iter().map(String::as_str));
            argv.extend(["/bin/sh", "-c", &cmd]);
            if let Err(e) = self.ctx.host.spawn(&argv) {
                println!("clickwell-filter: command failed: {e}");
            }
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
    let start = Instant::now();
    let clock = || start.elapsed().as_secs_f64();
    let began = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let mut f =
        Filter { ctx: ctx.clone(), state, lanes: vec![], refused: HashSet::new(), error: None, only_phys, began };

    // new mice announce themselves here, so nothing has to wake up just to look
    let news = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    inotify::add_watch(&news, "/dev/input", W::CREATE | W::ATTRIB)?;
    let mut scan_at = Some(0.0);
    let (mut shown, mut show_at) = (None, None);
    loop {
        let due = f.lanes.iter().filter_map(Lane::deadline).chain(scan_at).chain(show_at).min_by(f64::total_cmp);
        let wait = due.map(|d| {
            let left = (d - clock()).max(0.0);
            Timespec { tv_sec: left as i64, tv_nsec: (left.fract() * 1e9) as _ }
        });
        let ready: Vec<bool> = {
            let mut fds = [&stop as &dyn AsFd, &news, &files]
                .map(|f| PollFd::from_borrowed_fd(f.as_fd(), PollFlags::IN))
                .to_vec();
            fds.extend(f.lanes.iter().map(|l| PollFd::new(&l.dev, PollFlags::IN)));
            match poll(&mut fds, wait.as_ref()) {
                Err(rustix::io::Errno::INTR) => continue,
                r => r?,
            };
            fds.iter().map(|p| !p.revents().is_empty()).collect()
        };
        if ready[0] {
            return Ok(());
        }
        sys::alarm(3);
        let now = clock();
        if ready[1] {
            drain(&news);
            scan_at = Some(now + 0.3); // let udev finish with it
        }
        let mut gone = vec![];
        for (i, lane) in f.lanes.iter_mut().enumerate() {
            let read = if ready[i + 3] { lane.read(now) } else { Ok(()) };
            match read.and_then(|()| lane.tick(now)) {
                Ok(()) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {}
                Err(e) => {
                    if e.raw_os_error() != Some(libc::ENODEV) {
                        f.error = Some(format!("can't take over {} ({e})", lane.name));
                        if f.refused.insert(lane.path.clone()) {
                            println!("clickwell-filter: can't take over {}: {e}", lane.name);
                        }
                    }
                    gone.push(i);
                }
            }
        }
        for i in gone.into_iter().rev() {
            f.lanes.remove(i);
            scan_at = Some(now + 3.0); // held by something else, or unplugged
        }
        f.commands();
        sys::alarm(0);
        if ready[2] {
            drain(&files);
            if f.reload(now) {
                scan_at = Some(now);
            }
            effect = soft_effect(ctx, effect);
        }
        if scan_at.is_some_and(|t| now >= t) {
            scan_at = (!f.scan(now)).then_some(now + 3.0);
        }
        // the window shows these numbers; ten updates a second are enough
        let status = f.status();
        if shown.as_ref() != Some(&status) && show_at.is_none_or(|t| now >= t) {
            board.show(&status);
            shown = Some(status);
            show_at = Some(now + 0.1);
        } else if show_at.is_some_and(|t| now >= t) {
            show_at = None;
        }
    }
}

fn drain(fd: &impl AsFd) {
    let mut buf = [0u8; 4096];
    while rustix::io::read(fd, &mut buf).is_ok_and(|n| n > 0) {}
}
