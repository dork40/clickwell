//! Click test, debounce, double-click time and click-lock.

use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::dblclick::{self, InUse};
use clickwell_core::debounce::DESKTOP_MS;
use clickwell_core::pyjson::int;
use clickwell_core::status::{self, Mouse, Status};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Counts clicks: time between two, clicks in the last second, the best second.
#[derive(Default)]
pub struct Counter {
    recent: Vec<Instant>,
    last: Option<Instant>,
    pub best: usize,
    pub total: usize,
}

impl Counter {
    /// The gap to the click before, if that wasn't long ago.
    pub fn click(&mut self, now: Instant) -> Option<Duration> {
        self.total += 1;
        self.per_second(now);
        self.recent.push(now);
        self.best = self.best.max(self.recent.len());
        self.last.replace(now).map(|l| now - l).filter(|g| *g <= Duration::from_secs(2))
    }

    pub fn per_second(&mut self, now: Instant) -> usize {
        self.recent.retain(|t| now - *t <= Duration::from_secs(1));
        self.recent.len()
    }
}

fn plural(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// All mice of the filter together, since a page was opened.
fn sum(s: &Status) -> Mouse {
    let mut all = Mouse::default();
    for m in &s.mice {
        all.clicks += m.clicks;
        all.passed += m.passed;
        all.stopped += m.stopped;
        all.last_gap_ms = m.last_gap_ms.or(all.last_gap_ms);
        all.hold_ms = all.hold_ms.max(m.hold_ms);
    }
    all
}

/// The line under the debounce slider: is it working? True if something is wrong.
fn working(ms: i64, waiting: bool, running: Option<&Status>, why_not: Option<&str>) -> (String, bool) {
    if waiting {
        return ("Takes effect when you let go of the slider.".into(), false);
    }
    let Some(s) = running else {
        return match why_not {
            _ if ms == 0 => {
                (format!("Off. Desktops remove bounces shorter than about {DESKTOP_MS} ms by themselves."), false)
            }
            Some(w) => (format!("Not working: {w}."), true),
            None => ("Starting…".into(), false),
        };
    };
    if let Some(e) = &s.error {
        return (format!("Not working: {e}. The health check in the menu may fix it."), true);
    }
    if s.mice.is_empty() {
        return match why_not {
            Some(_) => ("Not working: no mouse it can read. The health check in the menu may fix it.".into(), true),
            None => ("Starting…".into(), false),
        };
    }
    if s.mice.iter().any(|m| !m.held) {
        return ("Starting… waiting until no button is held.".into(), false);
    }
    if ms == 0 {
        return ("Off. The click filter runs for other settings.".into(), false);
    }
    let all = sum(s);
    let n = plural(all.stopped, "bounce");
    let gap = all.last_gap_ms.map(|g| format!(", the last after {g:.0} ms")).unwrap_or_default();
    let fine = if all.stopped == 0 { " A healthy switch gives none." } else { "" };
    let wait = if all.hold_ms > 0.0 {
        format!(" This switch also opens in the middle of a click, so letting go counts {:.0} ms later.", all.hold_ms)
    } else {
        String::new()
    };
    (format!("Working. {n} stopped in {}{gap}.{fine}{wait}", plural(all.clicks, "click")), false)
}

type Watcher = Rc<dyn Fn()>;

/// What the running filter counts, looked at while this page can be seen.
#[derive(Clone, Default)]
struct Numbers {
    now: Rc<RefCell<Option<Status>>>,
    /// Clicks, passed and stopped when the test began.
    start: Rc<Cell<Option<(u64, u64, u64)>>>,
    why_not: Rc<RefCell<Option<String>>>,
    /// Looks since the filter was last fine.
    missed: Rc<Cell<u32>>,
    watchers: Rc<RefCell<Vec<Watcher>>>,
}

impl Numbers {
    fn watch(&self, f: impl Fn() + 'static) {
        self.watchers.borrow_mut().push(Rc::new(f));
    }

    fn tell(&self) {
        let all = self.watchers.borrow().clone();
        all.iter().for_each(|f| f());
    }

    fn look(&self, ui: &Rc<Ui>) {
        self.now.replace(status::read(ui.ctx()));
        let fine = self.now.borrow().as_ref().is_some_and(|s| !s.mice.is_empty());
        let wanted = clickwell_core::filter::wanted(&ui.state.borrow());
        if fine || !wanted || ui.filter_changed.get() {
            self.missed.set(0);
            self.why_not.replace(None);
        } else {
            self.missed.set(self.missed.get() + 1);
            if self.missed.get().is_multiple_of(12) {
                // three seconds are enough to start; now ask what is wrong
                let slot = self.why_not.clone();
                ui.in_background(status::why_not, move |_, w| drop(slot.replace(Some(w))));
            }
        }
        self.tell();
    }

    fn follow(&self, ui: &Rc<Ui>) {
        let (me, on) = (self.clone(), Rc::new(Cell::new(false)));
        ui.on_news(move |ui, n| {
            if n != News::Page || ui.page.get() != "clicks" || on.replace(true) {
                return;
            }
            me.start.set(None);
            me.look(ui);
            let (me, on, ui) = (me.clone(), on.clone(), Rc::downgrade(ui));
            glib::timeout_add_local(Duration::from_millis(250), move || match ui.upgrade() {
                Some(ui) if ui.page.get() == "clicks" && ui.window.is_visible() => {
                    if !ui.window.is_suspended() {
                        me.look(&ui);
                    }
                    glib::ControlFlow::Continue
                }
                _ => {
                    on.set(false);
                    glib::ControlFlow::Break
                }
            });
        });
    }
}

fn pad(ui: &Rc<Ui>, numbers: &Numbers) -> gtk::Box {
    let again = gtk::Button::builder().label("Start over").css_classes(["flat"]).build();
    let sec = section("Click test", "", Some(again.upcast_ref()));
    let gap = gtk::Label::builder().label("Click here").css_classes(["cw-big"]).build();
    let hint = gtk::Label::builder()
        .label("Or on the drawing. Shows the time between clicks.")
        .css_classes(["cw-dim", "cw-small"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    let stat = || gtk::Label::builder().css_classes(["cw-number"]).build();
    let (cps, best, total) = (stat(), stat(), stat());
    let stats = line(26);
    stats.set_halign(gtk::Align::Center);
    stats.set_margin_top(8);
    [&cps, &best, &total].into_iter().for_each(|l| stats.append(l));
    let b = column(4);
    b.set_valign(gtk::Align::Center);
    b.set_margin_top(16);
    b.set_margin_bottom(16);
    b.append(&gap);
    b.append(&hint);
    b.append(&stats);
    // the same clicks before and after the filter
    let versus = gtk::Label::builder()
        .css_classes(["cw-number", "cw-small"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .margin_top(6)
        .visible(false)
        .build();
    b.append(&versus);
    let pad = gtk::Box::builder()
        .css_classes(["cw-pad"])
        .focusable(true)
        .accessible_role(gtk::AccessibleRole::Button)
        .build();
    b.set_hexpand(true);
    pad.append(&b);
    name(&pad, "Click test");
    sec.append(&pad);

    let counter: Rc<RefCell<Counter>> = Rc::default();
    let running: Rc<Cell<bool>> = Rc::default();
    let refresh = {
        let (c, cps, best, total) = (counter.clone(), cps, best, total);
        Rc::new(move || {
            let mut c = c.borrow_mut();
            let now = c.per_second(Instant::now());
            cps.set_label(&format!("{now} a second"));
            best.set_label(&format!("best {}", c.best));
            total.set_label(&format!("{} click{}", c.total, if c.total == 1 { "" } else { "s" }));
            now
        })
    };
    refresh();
    let (c, r, g, n) = (counter.clone(), refresh.clone(), gap.clone(), numbers.clone());
    again.connect_clicked(move |_| {
        c.take();
        r();
        g.set_label("Click here");
        n.start.set(None);
        n.tell();
    });
    let n = numbers.clone();
    numbers.watch(move || {
        let Some(now) = n.now.borrow().as_ref().map(sum) else {
            n.start.set(None);
            return versus.set_visible(false);
        };
        let numbers = (now.clicks, now.passed, now.stopped);
        let mut from = n.start.get().unwrap_or(numbers);
        if from.0 > numbers.0 {
            from = (0, 0, 0); // the filter was started again
        }
        n.start.set(Some(from));
        let (raw, passed, stopped) = (numbers.0 - from.0, numbers.1 - from.1, numbers.2.saturating_sub(from.2));
        versus.set_visible(true);
        versus.set_label(&format!("From the switch {raw}   Passed on {passed}   Bounces stopped {stopped}"));
    });
    let hit = Rc::new(move || {
        match counter.borrow_mut().click(Instant::now()) {
            Some(g) => gap.set_label(&format!("{} ms", g.as_millis())),
            None => gap.set_label("Click again"),
        }
        refresh();
        if !running.replace(true) {
            // count down again after the last click, then stop waking up
            let (r, running) = (refresh.clone(), running.clone());
            glib::timeout_add_local(Duration::from_millis(200), move || {
                if r() > 0 {
                    return glib::ControlFlow::Continue;
                }
                running.set(false);
                glib::ControlFlow::Break
            });
        }
    });
    let click = gtk::GestureClick::builder().button(0).build();
    let (me, h) = (ui.clone(), hit.clone());
    click.connect_pressed(move |_, _, _, _| {
        me.mouse.ripple();
        h();
    });
    pad.add_controller(click);
    let key = gtk::EventControllerKey::new();
    let (me, h) = (ui.clone(), hit.clone());
    key.connect_key_pressed(move |_, k, _, _| {
        if matches!(k, gtk::gdk::Key::space | gtk::gdk::Key::Return) {
            me.mouse.ripple();
            h();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    pad.add_controller(key);
    let click = gtk::GestureClick::builder().button(0).build();
    let me = ui.clone();
    click.connect_pressed(move |_, _, _, _| {
        if me.page.get() == "clicks" {
            hit();
        }
    });
    ui.mouse.add_controller(click);
    sec
}

/// Two clicks here are judged with the chosen time.
fn double_pad(limit: Rc<dyn Fn() -> i64>) -> gtk::Box {
    let text = gtk::Label::builder().label("Double-click here").css_classes(["cw-title"]).build();
    let hint = gtk::Label::builder().css_classes(["cw-dim", "cw-small"]).wrap(true).build();
    hint.set_label("Tries the time above, before other apps have it.");
    let b = column(3);
    b.set_valign(gtk::Align::Center);
    b.set_hexpand(true);
    b.append(&text);
    b.append(&hint);
    let pad = gtk::Box::builder()
        .css_classes(["cw-pad", "small"])
        .focusable(true)
        .accessible_role(gtk::AccessibleRole::Button)
        .margin_top(8)
        .margin_bottom(8)
        .build();
    pad.append(&b);
    name(&pad, "Double-click test");
    let last: Rc<Cell<Option<u32>>> = Rc::default();
    let hit = Rc::new(move |time: u32| {
        let gap = last.take().map(|t| i64::from(time.wrapping_sub(t)));
        let (said, more) = judge(gap, limit());
        text.set_label(&said);
        hint.set_label(&more);
        // the second click of a pair doesn't start another
        if !gap.is_some_and(|g| g <= limit()) {
            last.set(Some(time));
        }
    });
    let click = gtk::GestureClick::new();
    let h = hit.clone();
    click.connect_pressed(move |g, _, _, _| h(g.current_event_time()));
    pad.add_controller(click);
    let key = gtk::EventControllerKey::new();
    key.connect_key_pressed(move |k, v, _, _| {
        if matches!(v, gtk::gdk::Key::space | gtk::gdk::Key::Return) {
            hit(k.current_event_time());
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    pad.add_controller(key);
    pad
}

fn judge(gap: Option<i64>, limit: i64) -> (String, String) {
    match gap {
        Some(g) if g <= limit => ("Double-click".into(), format!("{g} ms apart, within {limit} ms")),
        Some(g) if g < 3000 => ("Two single clicks".into(), format!("{g} ms apart, more than {limit} ms")),
        _ => ("One click".into(), format!("The second has to come within {limit} ms")),
    }
}

/// What to say about a double-click time. Empty when there is nothing to warn about.
fn hard(chosen: i64, used: &InUse) -> String {
    let short = |v: i64| v < dblclick::HARD;
    if short(chosen) {
        return format!("{chosen} ms is very short: most double-clicks will count as two clicks. 400 ms is usual.");
    }
    match [used.desktop, used.gtk_file, used.kde].into_iter().flatten().find(|v| short(*v)) {
        Some(v) => {
            format!("Some apps still have {v} ms, too short for most double-clicks. Move the slider to set them all.")
        }
        None => String::new(),
    }
}

fn double_click(ui: &Rc<Ui>) -> gtk::Box {
    let desktop = ui.world.backend.name();
    let sec = column(0);
    sec.set_visible(desktop != "none");
    let about = "How far apart two clicks may be and still count as a double-click.";
    let dbl = Slider::new("Double-click time", about, (100.0, 1500.0, 10.0), |v| format!("{v:.0} ms"));
    sec.append(&dbl.row);
    let warn = label("", &["cw-warn", "cw-small"]);
    warn.set_visible(false);
    dbl.row.append(&warn);
    let scale = dbl.scale.clone();
    dbl.row.append(&double_pad(Rc::new(move || scale.value().round() as i64)));
    let used = dim("");
    dbl.row.append(&used);
    dbl.row.append(&dim(dblclick::note(desktop)));

    let known: Rc<Cell<InUse>> = Rc::default();
    let check = {
        let (scale, known, warn) = (dbl.scale.clone(), known.clone(), warn);
        Rc::new(move || {
            let t = hard(scale.value().round() as i64, &known.get());
            warn.set_visible(!t.is_empty());
            warn.set_label(&t);
        })
    };
    // read back what apps really have, also after a change
    let show = {
        let (dbl, check) = (dbl.clone(), check.clone());
        Rc::new(move |ui: &Rc<Ui>, now: InUse, first: bool| {
            known.set(now);
            let t = now.describe(ui.world.backend.name());
            used.set_visible(!t.is_empty());
            used.set_label(&format!("In use now. {t}"));
            if first {
                let before = ui.filling.replace(true);
                dbl.set(now.main(ui.world.backend.name()) as f64);
                ui.filling.set(before);
            }
            check();
        })
    };
    let s = show.clone();
    ui.on_news(move |ui, n| {
        if n == News::Page && ui.page.get() == "clicks" && desktop != "none" && !ui.double_click.waiting() {
            let s = s.clone();
            ui.in_background(InUse::read, move |ui, now| s(ui, now, !ui.double_click.waiting()));
        }
    });
    let me = ui.clone();
    dbl.changed(move |v| {
        if me.filling.get() {
            return;
        }
        check();
        let (ui, show) = (me.clone(), show.clone());
        let set = move || {
            let b = ui.world.backend.clone();
            let job = move |ctx: &clickwell_core::ctx::Ctx| {
                (dblclick::set(ctx, b.as_ref(), v.round() as i64), InUse::read(ctx))
            };
            ui.in_background(job, move |ui, (r, now)| {
                if let Err(e) = r {
                    ui.toast(&e);
                }
                show(ui, now, false);
            });
        };
        me.settled(&me.double_click, 400, Box::new(set));
    });
    sec
}

fn times(ui: &Rc<Ui>, numbers: &Numbers) -> gtk::Box {
    let sec = section("Fixing clicks", "", None);
    let show = |v: f64| if v < 1.0 { "Off".into() } else { format!("{v:.0} ms") };
    let about = "A press sooner than this after a release isn't a new click. Raise it if one click counts as \
                 two. Clicks aren't slowed down, but above about 30 ms very fast ones get lost.";
    let deb = Slider::new("Debounce", about, (0.0, 80.0, 1.0), show);
    let me = ui.clone();
    deb.changed(move |v| me.set("debounce_ms", Some((v.round() as i64).into())));
    let state = label("", &["cw-dim", "cw-small"]);
    deb.row.append(&state);
    sec.append(&deb.row);
    let (n, me, scale) = (numbers.clone(), ui.clone(), deb.scale.clone());
    numbers.watch(move || {
        let waiting = me.filter_changed.get();
        let (t, bad) =
            working(scale.value().round() as i64, waiting, n.now.borrow().as_ref(), n.why_not.borrow().as_deref());
        if state.label() != t {
            state.set_label(&t);
        }
        state.set_css_classes(if bad { &["cw-warn", "cw-small"] } else { &["cw-dim", "cw-small"] });
    });
    let n = numbers.clone();
    deb.changed(move |_| n.tell());

    sec.append(&double_click(ui));

    let lock = gtk::Switch::new();
    let about = "Hold the left button for a moment and it stays held, for long drags. Click to let go.";
    sec.append(&row("Click-lock", about, &lock));
    let hold = Slider::new("Hold for", "", (300.0, 3000.0, 50.0), |v| format!("{v:.0} ms"));
    hold.set(1000.0);
    hold.row.set_visible(false);
    sec.append(&hold.row);
    let push = {
        let (ui, lock, hold) = (ui.clone(), lock.clone(), hold.clone());
        Rc::new(move || {
            hold.row.set_visible(lock.is_active());
            let ms = if lock.is_active() { hold.scale.value().round() as i64 } else { 0 };
            ui.set("click_lock_ms", Some(ms.into()));
        })
    };
    let p = push.clone();
    lock.connect_active_notify(move |_| p());
    hold.changed(move |_| push());
    ui.on_news(move |ui, n| {
        if n == News::Settings {
            let s = ui.current();
            deb.set(int(s.get("debounce_ms")) as f64);
            let ms = int(s.get("click_lock_ms"));
            if ms > 0 {
                hold.set(ms as f64);
            }
            lock.set_active(ms > 0);
            hold.row.set_visible(ms > 0);
        }
    });
    sec
}

pub fn build(ui: &Rc<Ui>) -> gtk::Widget {
    let numbers = Numbers::default();
    let p = page(&[pad(ui, &numbers).upcast_ref(), times(ui, &numbers).upcast_ref()]);
    numbers.follow(ui);
    p.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_are_counted() {
        let (mut c, t) = (Counter::default(), Instant::now());
        let ms = |n| t + Duration::from_millis(n);
        assert_eq!(c.click(ms(0)), None);
        assert_eq!(c.click(ms(40)), Some(Duration::from_millis(40)));
        assert_eq!(c.click(ms(500)), Some(Duration::from_millis(460)));
        assert_eq!((c.per_second(ms(1030)), c.best, c.total), (2, 3, 3));
        assert_eq!(c.per_second(ms(3000)), 0);
        assert_eq!(c.click(ms(3000)), None);
    }

    #[test]
    fn the_state_of_the_filter_is_said_plainly() {
        let m = Mouse { held: true, clicks: 40, passed: 38, stopped: 2, last_gap_ms: Some(4.2), ..Mouse::default() };
        let on = Status { mice: vec![m.clone()], error: None };
        let t = |ms, w, s: Option<&Status>, y| working(ms, w, s, y);
        assert_eq!(t(12, false, Some(&on), None).0, "Working. 2 bounces stopped in 40 clicks, the last after 4 ms.");
        let worn = Status { mice: vec![Mouse { hold_ms: 13.0, ..m.clone() }], error: None };
        assert!(t(12, false, Some(&worn), None).0.ends_with("letting go counts 13 ms later."));
        assert!(t(12, true, Some(&on), None).0.contains("let go"));
        assert!(t(0, false, None, None).0.starts_with("Off."));
        assert_eq!(t(12, false, None, None), ("Starting…".into(), false));
        assert_eq!(t(12, false, None, Some("no")), ("Not working: no.".into(), true));
        let wait = Status { mice: vec![Mouse { held: false, ..m }], error: None };
        assert!(t(12, false, Some(&wait), None).0.starts_with("Starting"));
        let bad = Status { mice: vec![], error: Some("denied".into()) };
        assert!(t(12, false, Some(&bad), None).1);
        assert!(t(12, false, Some(&Status::default()), Some("x")).1);
    }

    #[test]
    fn double_clicks_are_judged_by_the_chosen_time() {
        assert_eq!(judge(None, 400).0, "One click");
        assert_eq!(judge(Some(400), 400).0, "Double-click");
        assert_eq!(judge(Some(401), 400).0, "Two single clicks");
        assert_eq!(judge(Some(9000), 400).0, "One click");
        let used = InUse { desktop: Some(400), gtk_file: Some(100), kde: Some(100) };
        assert!(hard(150, &InUse::default()).contains("very short"));
        assert!(hard(400, &used).contains("100 ms"));
        assert_eq!(hard(400, &InUse { desktop: Some(400), ..InUse::default() }), "");
    }
}
