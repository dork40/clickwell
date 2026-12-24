//! The switch against accidental double clicks, click test, double-click time and click-lock.

use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::dblclick::{self, InUse};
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

/// How long the switch at the top starts with, and what its slider offers. Never 0: off is what
/// the switch is for.
const USUAL_MS: f64 = 12.0;
const RANGE: (f64, f64, f64) = (5.0, 80.0, 1.0);

/// Whether accidental double clicks are being stopped, in words.
#[derive(Debug, PartialEq, Default)]
struct Report {
    /// Extra clicks blocked, once it works.
    blocked: Option<u64>,
    text: String,
    /// Something is wrong.
    bad: bool,
}

fn say(text: &str) -> Report {
    Report { text: text.into(), ..Report::default() }
}

/// `on`: the switch. `waiting`: the filter doesn't have the newest settings yet.
fn report(on: bool, waiting: bool, running: Option<&Status>, why_not: Option<&str>) -> Report {
    let wrong = |w: &str| Report { bad: true, ..say(&format!("Not working: {w}")) };
    if !on {
        return say("Off. Turn it on if one press sometimes counts as two clicks.");
    }
    let Some(s) = running else {
        return match why_not {
            Some(w) if !waiting => wrong(&format!("{w}.")),
            _ => say("Turning on…"),
        };
    };
    if let Some(e) = &s.error {
        return wrong(&format!("{e}. The health check in the menu may fix it."));
    }
    let mine: Vec<Mouse> = s.mice.iter().filter(|m| m.debounce_ms > 0).cloned().collect();
    if mine.is_empty() {
        return match why_not {
            Some(_) if !waiting => wrong("no mouse it can read. The health check in the menu may fix it."),
            _ => say("Turning on…"),
        };
    }
    if mine.iter().any(|m| !m.held) {
        return say("Turning on… It starts once no mouse button is held.");
    }
    let all = sum(&Status { mice: mine, error: None });
    let count = match (all.clicks, all.stopped) {
        (0, _) => "Click a few times and watch it count.".into(),
        (n, 0) => format!("{} so far, none of them double.", plural(n, "click")),
        (n, _) => {
            let gap = all.last_gap_ms.map(|g| format!(" The last came after only {g:.0} ms.")).unwrap_or_default();
            format!("{} so far.{gap}", plural(n, "click"))
        }
    };
    let hold = if all.hold_ms > 0.0 {
        format!(
            " This button also lets go for a moment while you hold it, so releases count {:.0} ms later.",
            all.hold_ms
        )
    } else {
        String::new()
    };
    let text = format!("On and watching your mouse. {count}{hold}");
    Report { blocked: Some(all.stopped), text, bad: false }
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
        versus.set_label(&format!("From the mouse {raw}   Passed on {passed}   Blocked {stopped}"));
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

/// The switch at the top: one press is one click.
fn stopper(ui: &Rc<Ui>, numbers: &Numbers) -> gtk::Box {
    let on = gtk::Switch::new();
    name(&on, "Stop accidental double clicks");
    let about = "For a mouse that clicks twice when you press once. Double-clicking on purpose still works.";
    let sec = section("Stop accidental double clicks", about, Some(on.upcast_ref()));
    let blocked = label("", &["cw-big"]);
    let what = label("", &["cw-dim"]);
    what.set_wrap(false);
    what.set_valign(gtk::Align::Baseline);
    let count = line(10);
    blocked.set_valign(gtk::Align::Baseline);
    count.append(&blocked);
    count.append(&what);
    count.set_visible(false);
    let state = label("", &["cw-small"]);
    let card = column(2);
    card.add_css_class("cw-block");
    card.append(&count);
    card.append(&state);
    sec.append(&card);

    let about =
        "Raise it if extra clicks still get through. Too high, and fast double-clicks on purpose are blocked too.";
    let time = Slider::new("Presses this close together are one click", about, RANGE, |v| format!("{v:.0} ms"));
    time.set(USUAL_MS);
    time.row.set_visible(false);
    time.row.remove_css_class("cw-row");
    time.row.set_margin_top(14);
    sec.append(&time.row);

    let (n, me, sw) = (numbers.clone(), ui.clone(), on.clone());
    numbers.watch(move || {
        let mut r =
            report(sw.is_active(), me.filter_changed.get(), n.now.borrow().as_ref(), n.why_not.borrow().as_deref());
        if !sw.is_active() && me.stops_doubles() {
            r = say("On for this mouse too, because it is on for all mice.");
        }
        count.set_visible(r.blocked.is_some());
        if let Some(b) = r.blocked {
            blocked.set_label(&b.to_string());
            what.set_label(if b == 1 { "extra click blocked" } else { "extra clicks blocked" });
        }
        if state.label() != r.text {
            state.set_label(&r.text);
        }
        if r.bad != state.has_css_class("cw-warn") {
            state.set_css_classes(if r.bad { &["cw-warn", "cw-small"] } else { &["cw-small"] });
        }
    });
    let push = {
        let (ui, on, time, n) = (ui.clone(), on.clone(), time.clone(), numbers.clone());
        Rc::new(move || {
            time.row.set_visible(on.is_active());
            let ms = if on.is_active() { time.scale.value().round() as i64 } else { 0 };
            ui.set("debounce_ms", Some(ms.into()));
            n.tell();
        })
    };
    let p = push.clone();
    on.connect_active_notify(move |_| p());
    time.changed(move |_| push());
    let n = numbers.clone();
    ui.on_news(move |ui, news| {
        if news == News::Settings {
            let ms = int(ui.current().get("debounce_ms"));
            if ms > 0 {
                time.set(ms as f64);
            }
            on.set_active(ms > 0);
            time.row.set_visible(ms > 0);
            n.tell();
        }
    });
    sec
}

fn times(ui: &Rc<Ui>) -> gtk::Box {
    let sec = section("Double-click and drag", "", None);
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
    let p = page(&[stopper(ui, &numbers).upcast_ref(), pad(ui, &numbers).upcast_ref(), times(ui).upcast_ref()]);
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
        let m = Mouse {
            held: true,
            debounce_ms: 12,
            clicks: 40,
            passed: 38,
            stopped: 2,
            last_gap_ms: Some(4.2),
            ..Mouse::default()
        };
        let with = |m: Mouse| Status { mice: vec![m], error: None };
        let good = with(m.clone());
        let r = report(true, false, Some(&good), None);
        assert_eq!((r.blocked, r.bad), (Some(2), false));
        assert_eq!(r.text, "On and watching your mouse. 40 clicks so far. The last came after only 4 ms.");
        let text = |s: &Status| report(true, false, Some(s), None).text;
        assert!(text(&with(Mouse { hold_ms: 13.0, ..m.clone() })).ends_with("releases count 13 ms later."));
        assert!(text(&with(Mouse { stopped: 0, ..m.clone() })).ends_with("40 clicks so far, none of them double."));
        assert!(text(&with(Mouse { clicks: 0, stopped: 0, ..m.clone() })).contains("Click a few times"));
        // switched off is off, whatever the filter still says
        assert!(report(false, false, Some(&good), Some("no")).text.starts_with("Off."));
        assert_eq!(report(false, false, Some(&good), None).blocked, None);
        // the filter runs for a remapped button and hasn't heard of the switch yet
        assert_eq!(text(&with(Mouse { debounce_ms: 0, ..m.clone() })), "Turning on…");
        assert!(text(&with(Mouse { held: false, ..m })).starts_with("Turning on…"));
        assert_eq!(report(true, false, None, None), say("Turning on…"));
        assert_eq!(report(true, true, None, Some("old")), say("Turning on…"));
        let r = report(true, false, None, Some("no"));
        assert_eq!((r.text.as_str(), r.bad), ("Not working: no.", true));
        assert!(report(true, false, Some(&Status { mice: vec![], error: Some("denied".into()) }), None).bad);
        assert!(report(true, false, Some(&Status::default()), Some("x")).bad);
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
