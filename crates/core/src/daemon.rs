//! Background mode: switches profiles with the focused app while the window is closed, follows
//! the power profile, and shows a tray icon where the panel has a tray.

use crate::ctx::Ctx;
use crate::devices::{self, Device};
use crate::effects::{self, Resting, light_file};
use crate::keep;
use crate::power::Follower;
use crate::profiles::{self, Applier, GAMING, Profiles};
use crate::rest::Hand;
use crate::tray::{self, Tray};
use crate::units::{self, Running, Service};
use crate::{backends, settings, windows};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant, SystemTime};

pub enum Msg {
    Focus(String),
    /// Tray: flip Gaming mode.
    ToggleGaming,
    Quit,
}

type Boxed = Box<dyn Device>;
/// Finds the mouse to use for DPI and lighting.
pub type FindDevice = Box<dyn FnMut() -> Option<Boxed> + Send>;

/// The first mouse with DPI or lighting. OpenRGB is left out: it would need its server running. So are
/// mice that keep all they are sent: those change only by hand.
pub fn find_device(ctx: &Ctx) -> FindDevice {
    let ctx = ctx.clone();
    Box::new(move || {
        let (devs, _) = devices::detect(&ctx, false);
        devs.into_iter().find(|d| !d.info().write_only && (d.info().caps.dpi || d.info().caps.lighting))
    })
}

pub struct Daemon {
    ctx: Ctx,
    applier: Applier,
    class: String,
    pub active: Option<String>,
    find: FindDevice,
    dev: Option<Boxed>,
    looked: Option<Instant>,
    follower: Follower,
    stamps: [Option<SystemTime>; 2],
    pub tray: Option<Tray>,
    /// Asked before anything is sent to a HyperX.
    pub resting: Resting,
}

/// The mouse, looked up on first use. When there is none, look again at most every 30 s.
fn device<'a>(
    dev: &'a mut Option<Boxed>,
    looked: &mut Option<Instant>,
    find: &mut FindDevice,
) -> Option<&'a mut (dyn Device + 'static)> {
    if dev.is_none() && looked.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
        *looked = Some(Instant::now());
        *dev = find();
    }
    dev.as_deref_mut()
}

fn stamps(ctx: &Ctx) -> [Option<SystemTime>; 2] {
    [profiles::path(ctx), settings::path(ctx)].map(|p| p.metadata().and_then(|m| m.modified()).ok())
}

impl Daemon {
    pub fn new(ctx: &Ctx, backend: Box<dyn backends::Backend>, find: FindDevice) -> Self {
        let mut hand = Hand::on_haste(ctx);
        Daemon {
            resting: Box::new(move || hand.resting()),
            class: windows::focused(ctx),
            applier: Applier::new(backend),
            active: None,
            find,
            dev: None,
            looked: None,
            follower: Follower::default(),
            stamps: stamps(ctx),
            tray: None,
            ctx: ctx.clone(),
        }
    }

    pub fn on_focus(&mut self, class: String) {
        self.class = class;
        self.reconsider(false);
    }

    /// Apply the profile that belongs to the focused app, if that changed.
    pub fn reconsider(&mut self, force: bool) {
        let p = Profiles::load(&self.ctx);
        let name = p.choose(&self.class).map(str::to_owned);
        if name == self.active && !force {
            return;
        }
        let (dev, looked, find) = (&mut self.dev, &mut self.looked, &mut self.find);
        let done = self.applier.apply(&self.ctx, name.as_deref(), force, move || device(dev, looked, find));
        let class = if self.class.is_empty() { "-" } else { &self.class };
        let err = done.err().map(|e| format!(" ({e})")).unwrap_or_default();
        println!("clickwell: {class} -> {}{err}", name.as_deref().unwrap_or("normal"));
        self.active = name;
        if let Some(t) = &self.tray {
            t.show(self.active.as_deref(), p.status(GAMING));
        }
    }

    /// About once a second: the power profile, and edits made by the window or --toggle.
    pub fn poll(&mut self) {
        keep::store_soon(&self.ctx); // left over from a window or a session that ended early
        if light_file(&self.ctx).exists() && self.follower.wanted(&self.ctx).is_some() {
            let dev = device(&mut self.dev, &mut self.looked, &mut self.find);
            self.follower.tick(&self.ctx, dev);
        }
        self.keep_profile_light();
        let s = stamps(&self.ctx);
        if s != self.stamps {
            self.stamps = s;
            self.reconsider(true);
        }
    }

    /// A HyperX forgets a shown colour after a few seconds; without this it goes back to the
    /// stored one while the profile is still on. After the profile that is just what's wanted.
    /// It also goes back while the mouse is used: each frame slows the pointer down for two seconds.
    fn keep_profile_light(&mut self) {
        let Some(l) = self.applier.light.clone() else { return };
        // one hand on the light at a time: an effect or a colour being chosen goes first
        if effects::soft_wanted(&effects::load_light(&self.ctx)) || keep::pending(&self.ctx).is_some() {
            return;
        }
        if let Some(d) = device(&mut self.dev, &mut self.looked, &mut self.find)
            && d.info().native()
            && (self.resting)()
            && let Err(e) = d.set_light(&l, false)
        {
            println!("clickwell: profile light failed: {e}");
            self.dev = None; // unplugged: look again later
        }
    }

    pub fn toggle_gaming(&mut self) {
        let mut p = Profiles::load(&self.ctx);
        p.toggle(GAMING);
        if let Err(e) = p.save(&self.ctx) {
            println!("clickwell: can't save profiles: {e}");
        }
        self.stamps = stamps(&self.ctx);
        self.reconsider(true);
    }
}

pub fn run(ctx: &Ctx) -> i32 {
    let (tx, rx) = channel();
    let quit = tx.clone();
    match signal_hook::iterator::Signals::new([15, 2, 1]) {
        Ok(mut s) => {
            std::thread::spawn(move || {
                s.forever().next();
                let _ = quit.send(Msg::Quit);
            });
        }
        Err(e) => eprintln!("clickwell: {e}"),
    }
    crate::glorious::watch_battery(ctx);
    let mut d = Daemon::new(ctx, backends::detect(ctx), find_device(ctx));
    if ctx.var("CLICKWELL_NO_TRAY") != "1" {
        d.tray = Some(tray::start(tx.clone()));
    }
    d.reconsider(true);
    if !windows::watch(ctx, move |c| drop(tx.send(Msg::Focus(c)))) {
        println!("clickwell: {}", windows::unsupported_note(ctx));
    }
    let second = Duration::from_secs(1);
    let mut next = Instant::now() + second;
    loop {
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Msg::Focus(c)) => d.on_focus(c),
            Ok(Msg::ToggleGaming) => d.toggle_gaming(),
            Ok(Msg::Quit) => return 0,
            Err(RecvTimeoutError::Timeout) => {
                d.poll();
                next = Instant::now() + second;
            }
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(second),
        }
    }
}

// ------------------------------------------------------------------ --toggle and --status

/// "gaming" finds "Gaming".
pub fn profile_name(ctx: &Ctx, arg: &str) -> String {
    let p = Profiles::load(ctx);
    let have = p.list().keys().find(|n| n.to_lowercase() == arg.to_lowercase()).cloned();
    have.unwrap_or_else(|| if arg.eq_ignore_ascii_case(GAMING) { GAMING } else { arg }.into())
}

/// Flip a profile; Ok(on). The background service notices by itself, otherwise apply it here.
pub fn toggle(ctx: &Ctx, name: &str) -> Result<bool, String> {
    let mut p = Profiles::load(ctx);
    let on = p.toggle(name).ok_or_else(|| format!("no profile named {}", crate::remap::py_repr(name)))?;
    p.save(ctx).map_err(|e| e.to_string())?;
    if units::running(ctx, Service::Daemon) == Running::No {
        let mut a = Applier::new(backends::detect(ctx));
        a.apply(ctx, p.choose(&windows::focused(ctx)), true, || None)?;
    }
    Ok(on)
}
