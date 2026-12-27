//! What the window knows and does, shared by its pages. Slow work (commands, USB, D-Bus) runs on
//! two background threads, in order, so the window never waits for it.

use crate::mouse_view::{Motion, MouseView};
use adw::prelude::*;
use clickwell_core::backends::{self, Backend};
use clickwell_core::battery::{self, Battery};
use clickwell_core::clickmode::{self, Mode};
use clickwell_core::ctx::Ctx;
use clickwell_core::devices::{self, Device, Info, Light, same_mouse};
use clickwell_core::health::{self, Check};
use clickwell_core::pyjson::{Map, int, text, truthy};
use clickwell_core::settings::{self, ALL};
use clickwell_core::{effects, glorious, hyperx, keep, polling, units};
use gtk::glib;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Ask<T> = Arc<dyn Fn(&Ctx) -> T + Send + Sync>;
type Detect = dyn Fn(&Ctx, bool) -> Found + Send + Sync;
type Found = (Vec<Box<dyn Device>>, Vec<String>);

/// Everything outside the window. The real one, or a made-up one for tests and pictures.
#[derive(Clone)]
pub struct World {
    pub ctx: Ctx,
    pub backend: Arc<dyn Backend>,
    /// With true also through OpenRGB, whose server can take many seconds to start.
    pub detect: Arc<Detect>,
    pub batteries: Ask<Vec<Battery>>,
    pub checks: Ask<Vec<Check>>,
    pub readable_mice: Arc<dyn Fn() -> Vec<(PathBuf, String)> + Send + Sync>,
    /// Real input devices may be opened (read only) and watched.
    pub real: bool,
}

impl World {
    pub fn real() -> World {
        let ctx = Ctx::real();
        glorious::watch_battery(&ctx);
        World {
            backend: backends::detect(&ctx).into(),
            ctx,
            detect: Arc::new(devices::detect),
            batteries: Arc::new(battery::levels),
            checks: Arc::new(health::checks),
            readable_mice: Arc::new(polling::mice),
            real: true,
        }
    }
}

/// A mouse with settings of its own.
#[derive(Clone)]
pub struct Hardware {
    pub info: Info,
    pub dev: Arc<Mutex<Box<dyn Device>>>,
}

/// Runs jobs one after the other on its own thread.
pub struct Worker(Sender<Box<dyn FnOnce() + Send>>);

impl Worker {
    fn new() -> Worker {
        let (tx, rx) = channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || rx.into_iter().for_each(|job| job()));
        Worker(tx)
    }

    /// Wait until everything queued so far is done, but not forever.
    fn finish(&self) {
        let (tx, rx) = channel();
        let _ = self.0.send(Box::new(move || {
            let _ = tx.send(());
        }));
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }
}

type Waiting = Rc<RefCell<Option<(glib::SourceId, Box<dyn FnOnce()>)>>>;

/// A job that waits for the user to pause; asking again starts the wait anew.
#[derive(Default, Clone)]
pub struct Later(Waiting);

impl Later {
    pub fn after(&self, ms: u64, f: impl FnOnce() + 'static) {
        self.cancel();
        let slot = self.0.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if let Some((_, f)) = slot.take() {
                f();
            }
        });
        self.0.replace(Some((id, Box::new(f))));
    }

    pub fn waiting(&self) -> bool {
        self.0.borrow().is_some()
    }

    pub fn cancel(&self) {
        if let Some((id, _)) = self.0.take() {
            id.remove();
        }
    }

    /// Do it now if it is waiting.
    pub fn now(&self) {
        if let Some((id, f)) = self.0.take() {
            id.remove();
            f();
        }
    }
}

/// What changed, for the pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    /// Another mouse was picked, or its settings were replaced.
    Settings,
    /// Hardware was looked for, or another device was picked.
    Hardware,
    /// The light's colour, brightness, effect or switch.
    Light,
    /// Another page is showing.
    Page,
}

/// How often a mouse that is lit through another program follows while a colour is being chosen.
const SHOW_MS: u64 = 125;
/// A HyperX gets nothing while a colour is being chosen. The choice is written down when the slider
/// was let go and nothing changed for this long (a held arrow key repeats faster).
const SETTLED_MS: u64 = 60;
/// The window follows a colour being dragged this often. On a 165 Hz screen it would otherwise draw
/// the whole mouse 165 times a second, and the compositor with it. (Each of these costs two or three
/// frames, because GTK repaints what changed in every buffer it uses.)
const DRAW_MS: u64 = 50;

type Listener = Rc<dyn Fn(&Rc<Ui>, News)>;
type Changed = fn(&Rc<Ui>);

pub struct Ui {
    pub world: World,
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub mouse: MouseView,
    pub caption: gtk::Label,
    /// settings.json as it is now.
    pub state: RefCell<Map>,
    /// The picked mouse, "*" for all.
    pub dev: RefCell<String>,
    /// Mice the desktop knows.
    pub mice: RefCell<Vec<String>>,
    pub hardware: RefCell<Vec<Hardware>>,
    pub hw: RefCell<Option<Hardware>>,
    pub hints: RefCell<Vec<String>>,
    /// False until hardware was looked for once.
    pub looked: Cell<bool>,
    pub light: RefCell<Map>,
    pub page: Cell<&'static str>,
    /// Set while widgets are being filled in, so that isn't taken for a change by the user.
    pub filling: Cell<bool>,
    listeners: RefCell<Vec<Listener>>,
    desk: Worker,
    usb: Worker,
    slow: Worker,
    commit: Later,
    show: Later,
    save: Later,
    filter: Later,
    /// The double-click time, from the Clicks page.
    pub double_click: Later,
    pub filter_changed: Cell<bool>,
    /// The click mode or its time was changed here and isn't saved yet.
    clicks_changed: Cell<bool>,
    /// Since when a mouse button is held down in the window: something may be being dragged.
    pub pressed: Cell<Option<Instant>>,
    /// The drawing and the pages have yet to follow the light.
    follow: Later,
    followed: Cell<Option<Instant>>,
    /// How often they did.
    pub follows: Cell<u32>,
    /// The colour to show next. A slow mouse skips the ones in between.
    next_light: Arc<Mutex<Option<Light>>>,
    /// Lights on their way to a mouse that can't be read.
    sending: Cell<u32>,
    /// Tell when settings files are written.
    monitors: RefCell<Vec<gtk::gio::FileMonitor>>,
}

impl Ui {
    pub fn new(app: &adw::Application, world: World) -> Rc<Ui> {
        let state = settings::load(&world.ctx);
        Rc::new(Ui {
            window: adw::ApplicationWindow::builder().application(app).title("Clickwell").build(),
            toasts: adw::ToastOverlay::new(),
            mouse: MouseView::default(),
            caption: gtk::Label::default(),
            state: state.into(),
            dev: RefCell::new(ALL.into()),
            mice: RefCell::default(),
            hardware: RefCell::default(),
            hw: RefCell::default(),
            hints: RefCell::default(),
            looked: Cell::default(),
            light: RefCell::default(),
            page: Cell::new("light"),
            filling: Cell::default(),
            listeners: RefCell::default(),
            desk: Worker::new(),
            usb: Worker::new(),
            slow: Worker::new(),
            commit: Later::default(),
            show: Later::default(),
            save: Later::default(),
            filter: Later::default(),
            double_click: Later::default(),
            filter_changed: Cell::default(),
            clicks_changed: Cell::default(),
            pressed: Cell::default(),
            follow: Later::default(),
            followed: Cell::default(),
            follows: Cell::default(),
            next_light: Arc::default(),
            sending: Cell::default(),
            monitors: RefCell::default(),
            world,
        })
    }

    pub fn ctx(&self) -> &Ctx {
        &self.world.ctx
    }

    pub fn toast(&self, t: &str) {
        let t = adw::Toast::builder().title(glib::markup_escape_text(t)).timeout(3).build();
        self.toasts.add_toast(t);
    }

    pub fn on_news(&self, f: impl Fn(&Rc<Ui>, News) + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    pub fn tell(self: &Rc<Self>, n: News) {
        let all = self.listeners.borrow().clone();
        let before = self.filling.replace(true);
        all.iter().for_each(|f| f(self, n));
        self.filling.set(before);
    }

    fn run<T: Send + 'static>(
        self: &Rc<Self>,
        on: &Worker,
        job: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&Rc<Ui>, T) + 'static,
    ) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = on.0.send(Box::new(move || drop(tx.send_blocking(job()))));
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let (Ok(v), Some(me)) = (rx.recv().await, me.upgrade()) {
                done(&me, v);
            }
        });
    }

    /// Desktop commands and services.
    pub fn in_background<T: Send + 'static>(
        self: &Rc<Self>,
        job: impl FnOnce(&Ctx) -> T + Send + 'static,
        done: impl FnOnce(&Rc<Ui>, T) + 'static,
    ) {
        let ctx = self.ctx().clone();
        self.run(&self.desk, move || job(&ctx), done);
    }

    /// Talk to the picked hardware; failures become a message.
    pub fn with_hardware(
        self: &Rc<Self>,
        what: &'static str,
        job: impl FnOnce(&Ctx, &mut dyn Device) -> Result<(), String> + Send + 'static,
    ) {
        let Some(hw) = self.hw.borrow().clone() else { return };
        self.with_device(hw, what, job);
    }

    fn with_device(
        self: &Rc<Self>,
        hw: Hardware,
        what: &'static str,
        job: impl FnOnce(&Ctx, &mut dyn Device) -> Result<(), String> + Send + 'static,
    ) {
        self.with_device_then(hw, what, job, |_| ());
    }

    fn with_device_then(
        self: &Rc<Self>,
        hw: Hardware,
        what: &'static str,
        job: impl FnOnce(&Ctx, &mut dyn Device) -> Result<(), String> + Send + 'static,
        done: impl FnOnce(&Rc<Ui>) + 'static,
    ) {
        let ctx = self.ctx().clone();
        let run = move || job(&ctx, hw.dev.lock().unwrap_or_else(|e| e.into_inner()).as_mut());
        self.run(&self.usb, run, move |ui, r| {
            if let Err(e) = r {
                ui.toast(&format!("Couldn't {what}: {e}"));
            }
            done(ui);
        });
    }

    /// Ask the picked hardware something.
    pub fn ask_hardware<T: Send + 'static>(
        self: &Rc<Self>,
        job: impl FnOnce(&mut dyn Device) -> T + Send + 'static,
        done: impl FnOnce(&Rc<Ui>, T) + 'static,
    ) {
        let Some(hw) = self.hw.borrow().clone() else { return };
        let run = move || job(hw.dev.lock().unwrap_or_else(|e| e.into_inner()).as_mut());
        self.run(&self.usb, run, done);
    }

    // -------------------------------------------------------------- settings

    /// The picked mouse's settings, with everything it inherits. Click-lock is its own: what "all
    /// mice" adds is not shown as if it were set here.
    pub fn current(&self) -> Map {
        let (state, dev) = (self.state.borrow(), self.dev.borrow());
        let mut s = settings::merged(&state, &dev);
        let own = settings::entry(&state, &dev).and_then(|e| e.get("click_lock_ms")).cloned();
        s.insert("click_lock_ms".into(), own.unwrap_or_else(|| 0.into()));
        s
    }

    /// What a press counts as; the same for all mice.
    pub fn click_mode(&self) -> Mode {
        clickmode::mode(&self.state.borrow())
    }

    /// The time single clicks use for the picked mouse, or 0.
    pub fn click_time(&self) -> i64 {
        let (state, dev) = (self.state.borrow(), self.dev.borrow());
        let time = |d: &str| int(settings::entry(&state, d).and_then(|e| e.get("debounce_ms")));
        [time(&dev), time(ALL)].into_iter().find(|t| *t > 0).unwrap_or(0)
    }

    /// Turned by hand here; `--click-mode` does the same from outside. In effect at once.
    pub fn set_click_mode(self: &Rc<Self>, to: Mode) {
        if self.filling.get() || self.click_mode() == to {
            return;
        }
        clickmode::set_mode(&mut self.state.borrow_mut(), to);
        self.filter_changed.set(true);
        self.clicks_changed.set(true);
        self.commit.cancel();
        self.commit_now();
        self.tell(News::Settings);
        self.describe();
    }

    /// Change one setting of the picked mouse; None removes it. Applied after a short pause.
    pub fn set(self: &Rc<Self>, key: &str, value: Option<Value>) {
        if self.filling.get() {
            return;
        }
        let dev = self.dev.borrow().clone();
        let mut state = self.state.borrow_mut();
        let e = settings::entry_mut(&mut state, &dev);
        match value {
            Some(v) => drop(e.insert(key.into(), v)),
            None => drop(e.shift_remove(key)),
        }
        drop(state);
        if ["debounce_ms", "click_lock_ms", "remap"].contains(&key) {
            self.filter_changed.set(true);
        }
        if key == "debounce_ms" {
            self.clicks_changed.set(true);
        }
        self.commit_later();
        self.describe();
    }

    fn commit_later(self: &Rc<Self>) {
        let me = self.clone();
        self.commit.after(220, move || me.commit_now());
    }

    /// The click mode may have been switched outside a moment ago, while something else was changed here.
    fn take_click_mode(self: &Rc<Self>) {
        let new = settings::load(self.ctx());
        let Some(all) = settings::entry(&new, ALL) else { return };
        let mut state = self.state.borrow_mut();
        let mine = settings::entry_mut(&mut state, ALL);
        let mut changed = false;
        for k in clickmode::KEYS.into_iter().filter(|k| mine.get(*k) != all.get(*k)).collect::<Vec<_>>() {
            changed = true;
            match all.get(k) {
                Some(v) => drop(mine.insert(k.into(), v.clone())),
                None => drop(mine.shift_remove(k)),
            }
        }
        drop(state);
        if changed {
            self.tell(News::Settings);
            self.describe();
        }
    }

    fn commit_now(self: &Rc<Self>) {
        if !self.clicks_changed.take() {
            self.take_click_mode();
        }
        let state = self.state.borrow().clone();
        if let Err(e) = settings::save(self.ctx(), &state) {
            self.toast(&format!("Couldn't save the settings: {e}"));
        }
        let backend = self.world.backend.clone();
        self.in_background(move |ctx| backend.apply(ctx, &state), Self::say);
        if self.filter_changed.get() {
            let me = self.clone();
            self.settled(&self.filter, 30, Box::new(move || me.apply_filter()));
        }
    }

    fn say(self: &Rc<Self>, r: Result<(), String>) {
        if let Err(e) = r {
            self.toast(&e);
        }
    }

    /// Like [`Later::after`], but not while a mouse button is down: starting or stopping the
    /// filter changes the mouse's device, which would end the drag.
    pub fn settled(self: &Rc<Self>, on: &Later, ms: u64, f: Box<dyn FnOnce()>) {
        let (me, again) = (self.clone(), on.clone());
        on.after(ms, move || {
            // a release can get lost, for example to a dialog; the next movement tells, and without
            // one it isn't waited for forever
            if me.pressed.get().is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
                me.settled(&again, 30, f);
            } else {
                f();
            }
        });
    }

    /// Start or stop the click filter as the settings want it.
    fn apply_filter(self: &Rc<Self>) {
        if self.filter_changed.take() {
            let state = self.state.borrow().clone();
            self.in_background(move |ctx| units::apply_filter(ctx, &state), Self::say);
        }
    }

    /// Put the picked mouse back to defaults ("all mice") or to what it inherits.
    pub fn reset(self: &Rc<Self>) {
        let dev = self.dev.borrow().clone();
        if dev == ALL {
            self.state.borrow_mut().insert(dev, settings::defaults().into());
        } else {
            self.state.borrow_mut().shift_remove(&dev);
        }
        self.filter_changed.set(true);
        self.clicks_changed.set(true);
        self.tell(News::Settings);
        self.commit_now();
        self.describe();
    }

    /// Settings were replaced from outside (import).
    pub fn reload(self: &Rc<Self>) {
        self.state.replace(settings::load(self.ctx()));
        self.tell(News::Settings);
        self.pick_hardware(self.hw.borrow().clone());
    }

    pub fn pick_mouse(self: &Rc<Self>, dev: &str) {
        self.commit.now();
        self.dev.replace(dev.into());
        self.tell(News::Settings);
        let all = self.hardware.borrow();
        let hit = all.iter().find(|h| dev != ALL && same_mouse(&h.info.name, &dev.replace('-', " "))).cloned();
        drop(all);
        if hit.is_some() {
            self.pick_hardware(hit);
        }
        self.describe();
    }

    // -------------------------------------------------------------- looking for mice

    /// Ask the desktop and the hardware providers what's there.
    pub fn look(self: &Rc<Self>) {
        let backend = self.world.backend.clone();
        let first = !self.state.borrow().contains_key(ALL);
        let job = move |ctx: &Ctx| (backend.mice(ctx), first.then(|| backend.current(ctx)));
        self.in_background(job, |ui, (mice, now)| {
            if let Some(now) = now {
                // first run: start from what the desktop uses, so opening changes nothing
                ui.state.borrow_mut().insert(ALL.into(), now.into());
                let _ = settings::save(ui.ctx(), &ui.state.borrow());
            }
            let gone = *ui.dev.borrow() != ALL && !mice.contains(&ui.dev.borrow());
            ui.mice.replace(mice);
            if gone {
                ui.dev.replace(ALL.into());
            }
            ui.tell(News::Settings);
            ui.describe();
        });
        self.in_background(units::renew_filter_soon, |_, ()| ());
        // the mouse that answers at once is shown at once; OpenRGB may add more later
        self.detect(&self.usb, false);
        self.detect(&self.slow, true);
    }

    fn detect(self: &Rc<Self>, on: &Worker, all: bool) {
        let (ctx, detect) = (self.ctx().clone(), self.world.detect.clone());
        let ask = move || {
            let (devs, hints) = detect(&ctx, all);
            let own = |d: Box<dyn Device>| Hardware { info: d.info().clone(), dev: Arc::new(Mutex::new(d)) };
            (devs.into_iter().map(own).collect::<Vec<_>>(), hints)
        };
        self.run(on, ask, move |ui, (devs, hints)| {
            if !all && devs.is_empty() {
                return; // nothing to show yet
            }
            let ids = |l: &[Hardware]| l.iter().map(|h| h.info.clone()).collect::<Vec<_>>();
            let same = ui.looked.get() && ids(&devs) == ids(&ui.hardware.borrow());
            ui.hints.replace(hints);
            ui.looked.set(true);
            if same && all {
                return; // the controls in use stay as they are
            }
            let old = ui.hw.borrow().as_ref().map(|h| h.info.id.clone());
            let again = devs.iter().find(|h| Some(&h.info.id) == old.as_ref()).or(devs.first()).cloned();
            ui.hardware.replace(devs);
            ui.pick_hardware(again);
        });
    }

    pub fn pick_hardware(self: &Rc<Self>, hw: Option<Hardware>) {
        self.show.now();
        self.save.now();
        let light = hw.as_ref().map(|h| effects::stored(self.ctx(), &h.info)).unwrap_or_default();
        self.light.replace(light);
        self.hw.replace(hw);
        self.tell(News::Hardware);
        self.tell(News::Light);
        self.describe();
    }

    /// Anything to work with at all?
    pub fn no_mouse(&self) -> bool {
        self.looked.get()
            && self.hardware.borrow().is_empty()
            && self.mice.borrow().is_empty()
            && (self.world.readable_mice)().is_empty()
    }

    // -------------------------------------------------------------- light

    /// A new colour hasn't been written down yet: it is still being chosen.
    pub fn choosing(&self) -> bool {
        self.show.waiting()
    }

    /// The picked device, if its light can be changed.
    pub fn lit(&self) -> Option<Info> {
        self.hw.borrow().as_ref().map(|h| h.info.clone()).filter(|i| i.caps.lighting)
    }

    pub fn light_now(&self) -> Light {
        effects::as_light(&self.light.borrow())
    }

    /// The pages and the drawing show the new light: now, or soon if they just did.
    fn follow_light(self: &Rc<Self>) {
        let step = Duration::from_millis(DRAW_MS);
        let now = |ui: &Rc<Ui>| {
            ui.followed.set(Some(Instant::now()));
            ui.follows.set(ui.follows.get() + 1);
            ui.tell(News::Light);
            ui.describe();
        };
        if self.follow.waiting() {
            return;
        }
        match self.followed.get().and_then(|t| step.checked_sub(t.elapsed())) {
            None => now(self),
            Some(left) => {
                let me = self.clone();
                self.follow.after(left.as_millis() as u64 + 1, move || now(&me));
            }
        }
    }

    /// Change the light: the window shows it at once, the mouse stores it once the user pauses.
    /// For a HyperX, which can't move the pointer while it stores, `keep` picks the moment.
    pub fn change_light(self: &Rc<Self>, f: impl FnOnce(&mut Light)) {
        let (false, Some(hw)) = (self.filling.get(), self.hw.borrow().clone()) else { return };
        let mut l = self.light_now();
        if hw.info.caps.effects && l.effect.is_none() {
            l.effect = Some(hw.info.default_effect.clone());
        }
        f(&mut l);
        let map = effects::with_light(&self.light.borrow(), &l);
        self.light.replace(map);
        if hw.info.native() || hw.info.write_only {
            // one write when the choice is made, none while a slider is dragged
            let me = self.clone();
            self.settled(&self.show, SETTLED_MS, Box::new(move || me.show_light(hw)));
            return self.follow_light();
        }
        self.follow_light();
        if !self.show.waiting() {
            let (me, hw) = (self.clone(), hw.clone());
            self.show.after(SHOW_MS, move || me.show_light(hw));
        }
        let me = self.clone();
        self.save.after(700, move || {
            me.show.now();
            me.with_device(hw, "save the colour to the mouse", move |_, d| d.set_light(&l, true));
        });
    }

    fn show_light(self: &Rc<Self>, hw: Hardware) {
        let (map, l) = (self.light.borrow().clone(), self.light_now());
        if hw.info.write_only {
            // written down by the driver, and only if the mouse took it
            let next = self.next_light.clone();
            *next.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
            self.sending.set(self.sending.get() + 1);
            let job = move |_: &Ctx, d: &mut dyn Device| {
                let l = next.lock().unwrap_or_else(|e| e.into_inner()).take();
                l.map_or(Ok(()), |l| d.set_light(&l, true))
            };
            return self.with_device_then(hw, "change the light", job, |ui| {
                ui.sending.set(ui.sending.get() - 1);
                ui.tell(News::Light);
                ui.describe();
            });
        }
        if let Err(e) = effects::store(self.ctx(), &hw.info, &map) {
            self.toast(&format!("Couldn't save the colour: {e}"));
        }
        if hw.info.provider == "libratbag" {
            return; // it only changes the mouse when it saves
        }
        if hw.info.native() {
            return self.keep_light();
        }
        let next = self.next_light.clone();
        *next.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
        self.with_device(hw, "set the colour", move |_, d| {
            let l = next.lock().unwrap_or_else(|e| e.into_inner()).take();
            l.map_or(Ok(()), |l| d.set_light(&l, false))
        });
    }

    /// For a mouse that can't be read: was the light shown here sent to it? None if none ever was.
    pub fn light_sent(&self) -> Option<bool> {
        let last = glorious::sent_light(self.ctx())?;
        Some(effects::as_light(&last) == self.light_now())
    }

    pub fn light_on_its_way(&self) -> bool {
        self.choosing() || self.sending.get() > 0
    }

    /// Send the shown light once more.
    pub fn send_light_again(self: &Rc<Self>) {
        if let Some(hw) = self.hw.borrow().clone().filter(|h| h.info.write_only) {
            self.show_light(hw);
            self.tell(News::Light);
        }
    }

    /// Have the HyperX store what lighting.json says, within about two seconds.
    pub fn keep_light(&self) {
        let rgb = effects::static_rgb(&effects::load_light(self.ctx()));
        if let Err(e) = keep::choose(self.ctx(), rgb) {
            self.toast(&format!("Couldn't note the colour: {e}"));
        }
    }

    /// lighting.json was changed by another program, like `--light` or the Python app: show that.
    fn light_file_changed(self: &Rc<Self>) {
        let Some(info) = self.lit().filter(|i| i.native() || i.write_only) else { return };
        if self.light_on_its_way() {
            return; // a colour is being chosen here, which is newer
        }
        let new = effects::stored(self.ctx(), &info);
        if effects::with_defaults(&new) != effects::with_defaults(&self.light.borrow()) {
            self.light.replace(new);
            self.follow_light();
        }
    }

    /// settings.json was changed by another program, like `--click-mode` from a panel button.
    fn settings_file_changed(self: &Rc<Self>) {
        if self.commit.waiting() {
            return; // changed here a moment ago; `commit_now` puts both together
        }
        let new = settings::load(self.ctx());
        if !new.is_empty() && new != *self.state.borrow() {
            self.state.replace(new);
            self.tell(News::Settings);
            self.describe();
        }
    }

    pub fn watch_files(self: &Rc<Self>) {
        let files: [(PathBuf, Changed); 3] = [
            (self.ctx().dir().join(glorious::FILE), Ui::light_file_changed),
            (effects::light_file(self.ctx()), Ui::light_file_changed),
            (settings::path(self.ctx()), Ui::settings_file_changed),
        ];
        for (path, changed) in files {
            let file = gtk::gio::File::for_path(path);
            let m = file.monitor_file(gtk::gio::FileMonitorFlags::WATCH_MOVES, gtk::gio::Cancellable::NONE);
            if let Ok(m) = m {
                let (me, soon) = (Rc::downgrade(self), Later::default());
                m.connect_changed(move |_, _, _, _| {
                    let me = me.clone();
                    soon.after(30, move || {
                        if let Some(ui) = me.upgrade() {
                            changed(&ui);
                        }
                    });
                });
                self.monitors.borrow_mut().push(m);
            }
        }
    }

    /// "none", "breathing" or "rainbow", played by the background service.
    pub fn set_soft_effect(self: &Rc<Self>, effect: &str) {
        if self.filling.get() {
            return;
        }
        self.show.now();
        self.change_lighting_file(|m| drop(m.insert("soft_effect".into(), effect.into())));
        self.tell(News::Light);
        self.describe();
        let state = self.state.borrow().clone();
        self.in_background(move |ctx| units::apply_filter(ctx, &state), Self::say);
    }

    /// Change lighting.json itself (software effect, power profile).
    pub fn change_lighting_file(&self, f: impl FnOnce(&mut Map)) {
        let mut m = effects::load_light(self.ctx());
        f(&mut m);
        let text = clickwell_core::pyjson::dumps(&m.clone().into());
        if let Err(e) = settings::write_atomic(&effects::light_file(self.ctx()), &text) {
            self.toast(&format!("Couldn't save: {e}"));
        }
        if self.hw.borrow().as_ref().is_some_and(|h| h.info.native()) {
            self.light.replace(m);
        }
    }

    /// What the light does: (name, motion).
    pub fn effect_now(&self) -> (String, Motion) {
        let light = self.light.borrow();
        match self.lit() {
            Some(i) if i.caps.effects => {
                let now = Some(text(light.get("mode"))).filter(|m| i.effects.iter().any(|e| e == m));
                let e = now.unwrap_or(&i.default_effect).to_owned();
                let m = Motion::of(&e);
                (e, m)
            }
            Some(i) if i.native() => match text(light.get("soft_effect")) {
                "breathing" => ("Breathing".into(), Motion::Breathing),
                "rainbow" => ("Rainbow".into(), Motion::Rainbow),
                _ => ("Still".into(), Motion::Still),
            },
            _ => ("Still".into(), Motion::Still),
        }
    }

    // -------------------------------------------------------------- the drawing

    /// Bring the drawing and the line below it up to date.
    pub fn describe(&self) {
        let (l, lit) = (self.light_now(), self.lit());
        let (effect, motion) = self.effect_now();
        let missing = self.no_mouse();
        let known =
            !lit.as_ref().is_some_and(|i| i.write_only) || self.light_sent().is_some() || self.light_on_its_way();
        let s = self.current();
        let remap = clickwell_core::remap::of(settings::entry(&self.state.borrow(), &self.dev.borrow()));
        let native = self.hw.borrow().as_ref().is_none_or(|h| h.info.native());
        let notes = self.page.get() == "buttons";
        self.mouse.change(|m| {
            m.rgb = l.rgb;
            m.brightness = if lit.is_some() && l.on && known { l.brightness } else { 0 };
            m.motion = motion;
            m.missing = missing;
            m.wired = native;
            m.notes = clickwell_core::remap::BUTTONS
                .iter()
                .filter_map(|(code, _)| Some((*code, remap.get(*code)?.as_object()?)))
                .filter(|_| notes)
                .map(|(code, a)| (code, clickwell_core::remap::describe(a)))
                .collect();
        });
        let colour = format!("#{} at {} %", hyperx::hex(l.rgb), l.brightness);
        let light = match &lit {
            None if !self.looked.get() => "Looking for your mouse…".into(),
            None => "No light to control".into(),
            Some(_) if !known => "Light not known yet".into(),
            Some(_) if !l.on => "Light off".into(),
            Some(_) if motion == Motion::Still => colour,
            Some(_) if motion == Motion::Rainbow => format!("{effect} at {} %", l.brightness),
            Some(_) => format!("{effect}, {colour}"),
        };
        self.mouse.update_property(&[gtk::accessible::Property::Label(&format!("Mouse. {light}"))]);
        let text = match self.page.get() {
            _ if missing => "No mouse found. Plug one in and it shows up here.".into(),
            "light" => light,
            "pointer" => {
                let a = if text(s.get("accel")) == "flat" { "no acceleration" } else { "with acceleration" };
                let n = if truthy(s.get("natural")) { ", natural scrolling" } else { "" };
                format!("Speed {:+.2}, {a}{n}", clickwell_core::pyjson::num(s.get("speed"), 0.0))
            }
            "buttons" => "Click a button on the drawing to change it".into(),
            "clicks" => match self.click_mode() {
                Mode::Single => "Single clicks: one press is one click".into(),
                Mode::Butterfly => "Butterfly: every press counts".into(),
                Mode::Off => "Click the mouse to test it".into(),
            },
            "profiles" => {
                let p = clickwell_core::profiles::Profiles::load(self.ctx());
                p.manual().map_or("Normal settings".into(), |m| format!("{m} is on"))
            }
            _ => String::new(),
        };
        self.caption.set_label(&text);
    }

    pub fn show_page(self: &Rc<Self>, page: &'static str) {
        self.page.set(page);
        self.tell(News::Page);
        self.describe();
    }

    /// Before the window goes: finish what was still waiting.
    pub fn finish(&self) {
        self.pressed.set(None);
        self.commit.now();
        self.filter.now();
        self.double_click.now();
        self.save.now();
        self.show.now();
        self.usb.finish();
        self.desk.finish();
    }
}
