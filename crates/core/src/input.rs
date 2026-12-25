//! The way of an event: read from the mouse, judged, written to its copy. Nothing else happens on
//! this thread, because whatever it does the next movement has to wait for: no files, no log, no USB,
//! nothing that waits for another thread, and nothing is allocated for an event.
//!
//! It has realtime priority where that is allowed, so a game that keeps every core busy can't hold it
//! up. A realtime thread that never pauses could take a core for itself, so the kernel ends the process
//! when it runs for [`RUNAWAY`] without waiting for anything.
//!
//! The mouse always comes back: the kernel drops the grab and removes the copy (releasing its
//! buttons) when this process ends in any way, and an alarm ends it if it ever hangs.
//! A mouse is only taken over while none of its buttons is down, so no press loses its release.

use crate::debounce::{BUTTONS, Recent, Rules};
use crate::delay::Delay;
use crate::filter::{EV_KEY, EV_SYN, Event, Logic, PHYS, SYN};
use crate::sys::{self, Looks, VirtualMouse};
use evdev::raw_stream::RawDevice;
use evdev::{AbsInfo, KeyCode};
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::collections::BTreeSet;
use std::ffi::CString;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// Mice at the same time.
pub const MICE: usize = 15;
/// The desktop needs a moment to see the copy before the real mouse goes quiet.
const SETTLE: f64 = 0.2;
/// Low, but above everything ordinary. Desktops that ask for realtime themselves use 1.
const PRIORITY: i32 = 5;
/// In µs of computing without a pause; an event needs about 20. The longest rtkit allows.
const RUNAWAY: u64 = 200_000;
/// Seconds between two looks of the window at the numbers.
const SHOW: f64 = 0.1;

/// For `poll`, from seconds.
pub fn until(seconds: f64) -> Timespec {
    let left = seconds.max(0.0);
    Timespec { tv_sec: left as i64, tv_nsec: (left.fract() * 1e9) as _ }
}

// ------------------------------------------------------------------ one mouse

pub struct Lane {
    id: u32,
    rules: Rules,
    dev: RawDevice,
    copy: VirtualMouse,
    logic: Logic,
    /// None while the real mouse still works directly; the time it may be taken over.
    grab_at: Option<f64>,
    /// The kernel dropped events: skip to the next report, then compare buttons.
    dropped: bool,
    /// On its way to the copy. Between two reads at most a part of a report.
    out: Vec<Event>,
    /// When the reports in `out` came from the mouse.
    stamps: Vec<f64>,
    delay: Delay,
    /// Something the window shows is new; the same for `delay` alone.
    changed: bool,
    moved: bool,
}

/// What the window gets to know, copied out of a lane.
#[derive(Clone, Copy)]
pub struct Numbers {
    pub id: u32,
    pub held: bool,
    pub debounce_ms: i64,
    pub every: bool,
    pub clicks: u64,
    pub passed: u64,
    pub stopped: u64,
    pub last_gap: Option<f64>,
    pub hold: f64,
    pub recent: Recent,
    pub delay: Delay,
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
        phys: &CString::new(PHYS)?,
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
    /// Also returns every key its copy can send.
    pub fn new(id: u32, dev: RawDevice, rules: Rules) -> io::Result<(Box<Lane>, BTreeSet<u16>)> {
        let logic = Logic::new(&rules);
        let mut keys: BTreeSet<u16> = dev.supported_keys().into_iter().flat_map(|k| k.iter()).map(|k| k.0).collect();
        keys.extend(logic.remap.needed_keys());
        let copy = copy_of(&dev, &keys)?;
        sys::steady_stamps(&dev)?;
        let lane = Lane {
            id,
            rules,
            dev,
            copy,
            logic,
            grab_at: Some(sys::now() + SETTLE),
            dropped: false,
            out: Vec::with_capacity(256),
            stamps: Vec::with_capacity(64),
            delay: Delay::default(),
            changed: true,
            moved: false,
        };
        Ok((Box::new(lane), keys))
    }

    fn numbers(&self) -> Numbers {
        Numbers {
            id: self.id,
            held: self.grab_at.is_none(),
            debounce_ms: self.rules.debounce_ms,
            every: self.rules.every,
            clicks: self.logic.clicks,
            passed: self.logic.passed,
            stopped: self.logic.stopped(),
            last_gap: self.logic.last_gap(),
            hold: self.logic.hold(),
            recent: self.logic.recent(),
            delay: self.delay,
        }
    }

    /// Use new settings without letting go of the mouse.
    fn update(&mut self, rules: Rules, now: f64) -> io::Result<()> {
        self.logic.update(&self.rules, &rules, now, &mut self.out);
        self.rules = rules;
        self.changed = true;
        self.write()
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
        self.changed = true;
        Ok(())
    }

    /// Send every whole report. The kernel hands out long queues in pieces, and the start of a report
    /// has to wait for its end, or one movement would become two.
    fn write(&mut self) -> io::Result<()> {
        let Some(end) = self.out.iter().rposition(|e| *e == SYN) else { return Ok(()) };
        let done = self.copy.send(&self.out[..=end]);
        self.out.drain(..=end);
        done
    }

    fn read(&mut self, now: f64) -> io::Result<()> {
        let ours = self.grab_at.is_none();
        let Lane { dev, logic, out, stamps, dropped, changed, .. } = self;
        let (mut start, mut lost) = (0, false);
        for e in dev.fetch_events()? {
            const SYN_DROPPED: u16 = 3;
            let stamp = e.timestamp();
            let e = (e.event_type().0, e.code(), e.value());
            if !ours {
                continue; // the desktop still gets these itself
            }
            #[cfg(feature = "fakes")] // the VM test checks that a hang can't take the mouse away
            while e == (EV_KEY, 0x117, 1) && std::env::var_os("CLICKWELL_TEST_HANG").is_some() {}
            match e {
                (EV_SYN, SYN_DROPPED, _) => *dropped = true,
                SYN if *dropped => (*dropped, lost) = (false, true),
                _ if *dropped => {}
                SYN if out.len() == start => {} // nothing of this report is passed on
                SYN => {
                    out.push(SYN);
                    start = out.len();
                    stamps.extend(stamp.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs_f64()));
                }
                e => {
                    *changed |= e.0 == EV_KEY;
                    logic.feed(e, now, out);
                }
            }
        }
        if lost {
            let held = self.dev.get_key_state()?;
            for code in BUTTONS {
                self.logic.resync(code, held.contains(KeyCode::new(code)).into(), now, &mut self.out);
            }
            self.out.push(SYN);
        }
        self.write()?;
        if !self.stamps.is_empty() {
            let done = sys::now();
            self.stamps.drain(..).for_each(|t| self.delay.add(done - t));
            self.moved = true;
        }
        Ok(())
    }

    /// After every wait. False once the mouse isn't needed any more and can go back.
    fn step(&mut self, ready: bool, now: f64) -> io::Result<bool> {
        if ready {
            self.read(now)?;
        }
        if self.grab_at.is_some() {
            self.try_grab(now)?;
        } else if self.out.is_empty() {
            self.logic.tick(now, &mut self.out);
            self.changed |= !self.out.is_empty();
            self.write()?;
        }
        Ok(self.rules.any() || self.logic.busy() || (self.grab_at.is_none() && buttons_down(&self.dev)))
    }

    fn deadline(&self) -> Option<f64> {
        self.grab_at.or_else(|| self.logic.deadline())
    }

    fn let_go(&mut self) {
        self.logic.release(&mut self.out);
        let _ = self.write();
        let _ = self.dev.ungrab();
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.let_go();
    }
}

// ------------------------------------------------------------------ the thread, from outside

pub enum Order {
    Take(Box<Lane>),
    Rules(u32, Rules),
    LetGo(u32),
    Stop,
}

pub enum News {
    /// It is back with the desktop already; whoever gets this takes the copy away, which is slow.
    Gone(u32, Box<Lane>, Option<io::Error>),
    /// To be started.
    Command(String),
}

pub struct Input {
    orders: Sender<Order>,
    news: Receiver<News>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

struct Shared {
    /// Written to when there are orders, and when there is news.
    wake: OwnedFd,
    bell: OwnedFd,
    /// The input thread never waits for this one.
    numbers: Mutex<Vec<Numbers>>,
    over: AtomicBool,
}

fn ring(fd: &OwnedFd) {
    let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
}

impl Input {
    pub fn start() -> io::Result<Input> {
        let fd = || eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK);
        let numbers = Mutex::new(Vec::with_capacity(MICE));
        let shared = Arc::new(Shared { wake: fd()?, bell: fd()?, numbers, over: AtomicBool::new(false) });
        let ((orders, inbox), (tell, news)) = (channel(), channel());
        let s = shared.clone();
        let work = move || {
            go_first();
            let lanes = Vec::with_capacity(MICE);
            Worker { lanes, inbox, tell, shared: s, changed: false, show_at: 0.0 }.run()
        };
        let thread = std::thread::Builder::new().name("input".into()).spawn(work)?;
        Ok(Input { orders, news, shared, thread: Some(thread) })
    }

    pub fn send(&self, o: Order) {
        let _ = self.orders.send(o); // if nobody is there, `over` says so
        ring(&self.shared.wake);
    }

    /// Readable when there is something new.
    pub fn bell(&self) -> &OwnedFd {
        &self.shared.bell
    }

    pub fn news(&self) -> Vec<News> {
        self.news.try_iter().collect()
    }

    pub fn numbers(&self) -> Vec<Numbers> {
        self.shared.numbers.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The thread has ended by itself.
    pub fn over(&self) -> bool {
        self.shared.over.load(Ordering::Acquire)
    }

    /// Give all mice back.
    pub fn finish(&mut self) -> io::Result<()> {
        self.send(Order::Stop);
        match self.thread.take().map(JoinHandle::join) {
            Some(Err(_)) => Err(io::Error::other("the input thread panicked")),
            Some(Ok(r)) => r,
            None => Ok(()),
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

// ------------------------------------------------------------------ the thread, from inside

struct Worker {
    lanes: Vec<Box<Lane>>,
    inbox: Receiver<Order>,
    tell: Sender<News>,
    shared: Arc<Shared>,
    /// A mouse came or went.
    changed: bool,
    /// The window gets no numbers before this.
    show_at: f64,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.lanes.clear();
        self.shared.over.store(true, Ordering::Release);
        ring(&self.shared.bell);
    }
}

impl Worker {
    fn run(mut self) -> io::Result<()> {
        loop {
            let show = (self.changed || self.lanes.iter().any(|l| l.changed)).then_some(self.show_at);
            let due = self.lanes.iter().filter_map(|l| l.deadline()).chain(show).min_by(f64::total_cmp);
            let wait = due.map(|t| until(t - sys::now()));
            let mut ready = [false; MICE + 1];
            {
                let mut fds: [PollFd; MICE + 1] = std::array::from_fn(|i| match self.lanes.get(i) {
                    Some(l) => PollFd::new(&l.dev, PollFlags::IN),
                    None => PollFd::new(&self.shared.wake, PollFlags::IN),
                });
                match poll(&mut fds[..=self.lanes.len()], wait.as_ref()) {
                    Err(rustix::io::Errno::INTR) => continue,
                    r => r?,
                };
                for (r, f) in ready.iter_mut().zip(&fds[..=self.lanes.len()]) {
                    *r = !f.revents().is_empty();
                }
            }
            sys::alarm(3);
            let now = sys::now();
            let orders = ready[self.lanes.len()];
            for i in (0..self.lanes.len()).rev() {
                match self.lanes[i].step(ready[i], now) {
                    Ok(true) => {}
                    Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {}
                    Ok(false) => self.gone(i, None),
                    Err(e) => self.gone(i, Some(e)),
                }
            }
            if orders && !self.orders(now) {
                return Ok(());
            }
            self.commands();
            self.show(now);
            sys::alarm(0);
        }
    }

    fn gone(&mut self, i: usize, why: Option<io::Error>) {
        let mut l = self.lanes.remove(i);
        l.let_go();
        self.changed = true;
        self.news(News::Gone(l.id, l, why));
    }

    fn news(&self, n: News) {
        let _ = self.tell.send(n);
        ring(&self.shared.bell);
    }

    fn commands(&mut self) {
        for i in 0..self.lanes.len() {
            while let Some(c) = self.lanes[i].logic.commands.pop_front() {
                self.news(News::Command(c));
            }
        }
    }

    /// False when it is time to stop.
    fn orders(&mut self, now: f64) -> bool {
        let _ = rustix::io::read(&self.shared.wake, &mut [0u8; 8]);
        while let Ok(o) = self.inbox.try_recv() {
            match o {
                Order::Stop => return false,
                Order::Take(l) => self.lanes.push(l),
                Order::LetGo(id) => {
                    if let Some(i) = self.lanes.iter().position(|l| l.id == id) {
                        self.gone(i, None);
                    }
                }
                Order::Rules(id, rules) => {
                    if let Some(i) = self.lanes.iter().position(|l| l.id == id) {
                        let lane = &mut self.lanes[i];
                        // looked at right here: a mouse that lies still would wake nobody to give it back
                        match lane.update(rules, now).and_then(|()| lane.step(false, now)) {
                            Ok(true) => {}
                            Ok(false) => self.gone(i, None),
                            Err(e) => self.gone(i, Some(e)),
                        }
                    }
                }
            }
        }
        true
    }

    /// Clicks are shown within 0.1 s, the delay of mere movement about once a second.
    fn show(&mut self, now: f64) {
        let changed = self.changed || self.lanes.iter().any(|l| l.changed);
        let moved = self.lanes.iter().any(|l| l.moved);
        if !(changed && now >= self.show_at || moved && now >= self.show_at + 1.0 - SHOW) {
            return;
        }
        let mut n = match self.shared.numbers.try_lock() {
            Ok(n) => n,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                self.show_at = now + 0.005; // being read right now
                return;
            }
        };
        n.clear();
        n.extend(self.lanes.iter().map(|l| l.numbers()));
        drop(n);
        self.changed = false;
        for l in &mut self.lanes {
            (l.changed, l.moved) = (false, false);
        }
        self.show_at = now + SHOW;
        ring(&self.shared.bell);
    }
}

// ------------------------------------------------------------------ priority

fn limit(runaway: Option<u64>, hard: Option<u64>) -> io::Result<()> {
    Ok(setrlimit(Resource::Rttime, Rlimit { current: runaway, maximum: hard })?)
}

/// Run this without the limit on realtime computing, for programs that inherit it.
pub fn unlimited<T>(f: impl FnOnce() -> T) -> T {
    let own = getrlimit(Resource::Rttime);
    let _ = limit(own.maximum, own.maximum);
    let r = f();
    let _ = limit(own.current, own.maximum);
    r
}

/// Put the calling thread before everything ordinary: by our own right if we have it, else rtkit is
/// asked, else a better place among the ordinary. Without any of it everything still works.
fn go_first() {
    let hard = getrlimit(Resource::Rttime).maximum;
    let soft = Some(hard.unwrap_or(RUNAWAY).min(RUNAWAY));
    // never realtime without the limit
    if limit(soft, hard).is_ok() && sys::realtime(PRIORITY).is_ok() {
        println!("clickwell-filter: input thread: realtime");
        return;
    }
    let thread = rustix::thread::gettid();
    std::thread::spawn(move || {
        // rtkit wants the hard limit too, and that can't be raised again
        let tid = thread.as_raw_nonzero().get() as u64;
        let rtkit = limit(soft, soft).is_ok() && ask_rtkit(tid).is_ok();
        let how = if rtkit {
            "realtime, from rtkit"
        } else if rustix::process::setpriority_process(Some(thread), -10).is_ok() {
            "nice -10"
        } else {
            "ordinary priority"
        };
        println!("clickwell-filter: input thread: {how}");
    });
}

fn ask_rtkit(thread: u64) -> zbus::Result<()> {
    const RTKIT: &str = "org.freedesktop.RealtimeKit1";
    zbus::block_on(async {
        let b = zbus::connection::Builder::system().method_timeout(Duration::from_secs(2));
        let args = (u64::from(std::process::id()), thread, PRIORITY as u32);
        let path = "/org/freedesktop/RealtimeKit1";
        b.build().await?.call_method(Some(RTKIT), path, Some(RTKIT), "MakeThreadRealtimeWithPID", &args).await?;
        Ok(())
    })
}
