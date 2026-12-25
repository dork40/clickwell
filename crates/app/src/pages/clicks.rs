//! What a press counts as (single clicks or butterfly), click test, double-click time and click-lock.

use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::clickmode::{Mode, USUAL_MS};
use clickwell_core::dblclick::{self, InUse};
use clickwell_core::pyjson::int;
use clickwell_core::status::{self, Mouse, Status};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Counts clicks: how long the button was up before each, clicks in the last second, the best second.
#[derive(Default)]
pub struct Counter {
    recent: Vec<Instant>,
    /// When it was let go.
    up: Option<Instant>,
    pub best: usize,
    pub total: usize,
}

impl Counter {
    pub fn let_go(&mut self, now: Instant) {
        self.up = Some(now);
    }

    /// How long the button was up, if that is known.
    pub fn click(&mut self, now: Instant) -> Option<Duration> {
        self.total += 1;
        self.per_second(now);
        self.recent.push(now);
        self.best = self.best.max(self.recent.len());
        self.up.take().map(|t| now - t)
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

/// What the slider for single clicks offers.
const RANGE: (f64, f64, f64) = (5.0, 300.0, 1.0);
/// From here on the button is up for longer than between the two clicks of an ordinary double-click.
const BLOCKS_DOUBLES: f64 = 100.0;

/// One press in the click test.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    /// How long the button was up before it.
    gap_ms: Option<f64>,
    passed: bool,
}

impl Press {
    fn say(self) -> String {
        let what = if self.passed { "passed" } else { "blocked" };
        match self.gap_ms {
            Some(g) if g < 2000.0 => format!("{g:.0} ms, {what}"),
            _ => format!("First click {what}"),
        }
    }
}

/// The newest press large, the four before it small.
fn presses(all: &[Press]) -> (String, String) {
    let newest = all.last().map_or("Click here".into(), |p| p.say());
    let before: Vec<_> = all.iter().rev().skip(1).take(4).map(|p| p.say()).collect();
    (newest, if before.is_empty() { String::new() } else { format!("Before that: {}", before.join("  ·  ")) })
}

/// Whether the chosen mode works, in words.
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

/// `waiting`: the filter doesn't have the newest settings yet.
fn report(mode: Mode, waiting: bool, running: Option<&Status>, why_not: Option<&str>) -> Report {
    let wrong = |w: &str| Report { bad: true, ..say(&format!("Not working: {w}")) };
    if mode == Mode::Off {
        return say("Neither is on. Your desktop decides: it drops a press that comes within about 25 ms.");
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
    let mine: Vec<Mouse> = s
        .mice
        .iter()
        .filter(|m| if mode == Mode::Butterfly { m.every } else { !m.every && m.debounce_ms > 0 })
        .cloned()
        .collect();
    if mine.is_empty() {
        return match why_not {
            Some(_) if !waiting => wrong("no mouse it can read. The health check in the menu may fix it."),
            _ => say("Turning on…"),
        };
    }
    if mine.iter().any(|m| !m.held) {
        return say("Turning on… It starts once no mouse button is held.");
    }
    if mode == Mode::Butterfly {
        return say("On. Every press goes straight through.");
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

/// The quiet line below: (short, everything). None before there is enough to go by.
fn adds(s: Option<&Status>) -> Option<(String, String)> {
    // the one that is used most
    let a = s?.mice.iter().filter(|m| m.held).filter_map(|m| m.added).max_by_key(|a| a.reports)?;
    let ms = |us: u32| if us < 10 { "less than 0.01 ms".into() } else { format!("{:.2} ms", f64::from(us) / 1000.0) };
    let more = format!(
        "From the mouse to your desktop, measured while you use it. 99 of 100 reports took at most {}, the slowest {}.",
        ms(a.p99),
        ms(a.worst)
    );
    (a.reports >= 200).then(|| (format!("Adds {}", ms(a.median)), more))
}

type Watcher = Rc<dyn Fn()>;

/// What the running filter counts, looked at while this page can be seen.
#[derive(Clone, Default)]
struct Numbers {
    now: Rc<RefCell<Option<Status>>>,
    /// Clicks, passed and stopped when the test began.
    start: Rc<Cell<Option<(u64, u64, u64)>>>,
    /// Time of day of the last press before the test.
    since: Rc<Cell<f64>>,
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
            if self.missed.get().is_multiple_of(30) {
                // three seconds are enough to start; now ask what is wrong
                let slot = self.why_not.clone();
                ui.in_background(status::why_not, move |_, w| drop(slot.replace(Some(w))));
            }
        }
        self.tell();
    }

    /// Count from now on.
    fn begin(&self, ui: &Rc<Ui>) {
        self.start.set(None);
        self.look(ui);
    }

    /// The filter's presses since the test began, or None if it has no mouse.
    fn presses(&self) -> Option<Vec<Press>> {
        let now = self.now.borrow();
        let s = now.as_ref().filter(|s| s.mice.iter().any(|m| m.held))?;
        let mut all: Vec<_> = s.mice.iter().flat_map(|m| &m.recent).filter(|c| c.at > self.since.get()).collect();
        all.sort_by(|a, b| a.at.total_cmp(&b.at));
        Some(all.iter().map(|c| Press { gap_ms: c.gap_ms, passed: c.passed }).collect())
    }

    fn follow(&self, ui: &Rc<Ui>) {
        let (me, on) = (self.clone(), Rc::new(Cell::new(false)));
        ui.on_news(move |ui, n| {
            if n != News::Page || ui.page.get() != "clicks" || on.replace(true) {
                return;
            }
            me.begin(ui);
            let (me, on, ui) = (me.clone(), on.clone(), Rc::downgrade(ui));
            glib::timeout_add_local(Duration::from_millis(100), move || match ui.upgrade() {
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
        .css_classes(["cw-dim", "cw-small"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    let earlier = gtk::Label::builder()
        .css_classes(["cw-number", "cw-small"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .visible(false)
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
    b.append(&earlier);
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
    // without the filter: what arrives here. Nothing is blocked then, at least not by Clickwell
    let own: Rc<RefCell<Vec<Press>>> = Rc::default();
    let show = {
        let (n, own) = (numbers.clone(), own.clone());
        Rc::new(move || {
            let (newest, before) = presses(&n.presses().unwrap_or_else(|| own.borrow().clone()));
            gap.set_label(&newest);
            earlier.set_visible(!before.is_empty());
            earlier.set_label(&before);
        })
    };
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
    let (c, r, o, n, me) = (counter.clone(), refresh.clone(), own.clone(), numbers.clone(), ui.clone());
    again.connect_clicked(move |_| {
        c.take();
        o.take();
        r();
        n.begin(&me);
    });
    let (n, me, sh) = (numbers.clone(), ui.clone(), show.clone());
    numbers.watch(move || {
        let time = me.click_time().max(15); // shorter than any finger is never a new click
        hint.set_label(&match (me.click_mode(), n.presses().is_some()) {
            (Mode::Single, true) => format!("Or on the drawing. Less than {time} ms after letting go is blocked."),
            (Mode::Butterfly, true) => "Or on the drawing. Nothing is blocked.".into(),
            _ => "Or on the drawing. Shows how long the button was up.".into(),
        });
        let Some(now) = n.now.borrow().as_ref().map(sum) else {
            n.start.set(None);
            sh();
            return versus.set_visible(false);
        };
        if n.start.get().is_none() {
            let last =
                n.now.borrow().iter().flat_map(|s| &s.mice).flat_map(|m| &m.recent).map(|c| c.at).fold(0.0, f64::max);
            n.since.set(last);
        }
        sh();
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
    let c = counter.clone();
    let hit = Rc::new(move || {
        let gap_ms = c.borrow_mut().click(Instant::now()).map(|g| g.as_secs_f64() * 1000.0);
        let mut all = own.borrow_mut();
        all.push(Press { gap_ms, passed: true });
        if all.len() > 5 {
            all.remove(0);
        }
        drop(all);
        show();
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
    let c = counter.clone();
    click.connect_released(move |_, _, _, _| c.borrow_mut().let_go(Instant::now()));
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
    let c = counter.clone();
    key.connect_key_released(move |_, _, _, _| c.borrow_mut().let_go(Instant::now()));
    pad.add_controller(key);
    let click = gtk::GestureClick::builder().button(0).build();
    let me = ui.clone();
    click.connect_pressed(move |_, _, _, _| {
        if me.page.get() == "clicks" {
            hit();
        }
    });
    click.connect_released(move |_, _, _, _| counter.borrow_mut().let_go(Instant::now()));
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

fn mode_tile(title: &str, about: &str) -> gtk::ToggleButton {
    let c = column(3);
    c.append(&label(title, &[]));
    let about = dim(about);
    about.set_width_chars(12);
    c.append(&about);
    let b = gtk::ToggleButton::builder().css_classes(["cw-effect", "cw-mode"]).child(&c).hexpand(true).build();
    name(&b, title);
    b
}

/// The switch at the top: what one press counts as.
fn modes(ui: &Rc<Ui>, numbers: &Numbers) -> gtk::Box {
    let sec = section("What one press counts as", "For all mice. Only you change it: no game or profile does.", None);
    let single = mode_tile("Single clicks", "One press is one click, even if the button bounces.");
    let butterfly = mode_tile("Butterfly", "Every press is a click, as fast as two fingers can.");
    butterfly.set_group(Some(&single));
    let both = line(10);
    both.set_homogeneous(true);
    both.append(&single);
    both.append(&butterfly);
    sec.append(&both);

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
    card.set_margin_top(10);
    let adding = label("", &["cw-dim", "cw-small", "cw-number"]);
    adding.set_visible(false);
    card.append(&count);
    card.append(&state);
    card.append(&adding);
    sec.append(&card);

    let about = "Raise it if one press still gives two clicks.";
    let time = Slider::new("Presses this close together are one click", about, RANGE, |v| format!("{v:.0} ms"));
    time.set(USUAL_MS as f64);
    time.row.set_visible(false);
    time.row.remove_css_class("cw-row");
    time.row.set_margin_top(14);
    let much = label(
        "From about 100 ms on, double-clicking on purpose is blocked too, and so is quick clicking.",
        &["cw-warn", "cw-small"],
    );
    much.set_visible(false);
    time.row.append(&much);
    sec.append(&time.row);

    let (n, me) = (numbers.clone(), ui.clone());
    numbers.watch(move || {
        let r =
            report(me.click_mode(), me.filter_changed.get(), n.now.borrow().as_ref(), n.why_not.borrow().as_deref());
        count.set_visible(r.blocked.is_some());
        if let Some(b) = r.blocked {
            blocked.set_label(&b.to_string());
            what.set_label(if b == 1 { "extra click blocked" } else { "extra clicks blocked" });
        }
        if state.label() != r.text {
            state.set_label(&r.text);
        }
        let line = adds(n.now.borrow().as_ref()).filter(|_| !r.bad && me.click_mode() != Mode::Off);
        adding.set_visible(line.is_some());
        if let Some((short, more)) = line.filter(|l| adding.tooltip_text().as_deref() != Some(&l.1)) {
            adding.set_label(&short);
            adding.set_tooltip_text(Some(&more));
        }
        if r.bad != state.has_css_class("cw-warn") {
            state.set_css_classes(if r.bad { &["cw-warn", "cw-small"] } else { &["cw-small"] });
        }
    });
    for (tile, mode) in [(&single, Mode::Single), (&butterfly, Mode::Butterfly)] {
        let (ui, n) = (ui.clone(), numbers.clone());
        tile.connect_toggled(move |t| {
            if t.is_active() && !ui.filling.get() {
                ui.set_click_mode(mode);
                n.begin(&ui);
            }
        });
    }
    let me = ui.clone();
    time.changed(move |v| {
        much.set_visible(v >= BLOCKS_DOUBLES);
        me.set("debounce_ms", Some((v.round() as i64).into()));
    });
    let n = numbers.clone();
    ui.on_news(move |ui, news| {
        if news == News::Settings {
            let mode = ui.click_mode();
            single.set_active(mode == Mode::Single);
            butterfly.set_active(mode == Mode::Butterfly);
            time.row.set_visible(mode == Mode::Single);
            if ui.click_time() > 0 {
                time.set(ui.click_time() as f64);
            }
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
    let p = page(&[modes(ui, &numbers).upcast_ref(), pad(ui, &numbers).upcast_ref(), times(ui).upcast_ref()]);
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
        c.let_go(ms(30));
        assert_eq!(c.click(ms(40)), Some(Duration::from_millis(10)));
        c.let_go(ms(100));
        assert_eq!(c.click(ms(500)), Some(Duration::from_millis(400)));
        assert_eq!((c.per_second(ms(1030)), c.best, c.total), (2, 3, 3));
        assert_eq!(c.per_second(ms(3000)), 0);
        assert_eq!(c.click(ms(3000)), None);
    }

    #[test]
    fn the_click_test_says_the_gap_and_what_became_of_each_press() {
        assert_eq!(presses(&[]), ("Click here".into(), String::new()));
        let p = |gap_ms, passed| Press { gap_ms, passed };
        let all = [p(None, true), p(Some(7.4), false), p(Some(119.6), true), p(Some(5000.0), true)];
        assert_eq!(presses(&all[..1]), ("First click passed".into(), String::new()));
        assert_eq!(presses(&all[..2]), ("7 ms, blocked".into(), "Before that: First click passed".into()));
        let (new, before) = presses(&all);
        assert_eq!(new, "First click passed"); // after a long rest
        assert_eq!(before, "Before that: 120 ms, passed  ·  7 ms, blocked  ·  First click passed");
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
        let r = report(Mode::Single, false, Some(&good), None);
        assert_eq!((r.blocked, r.bad), (Some(2), false));
        assert_eq!(r.text, "On and watching your mouse. 40 clicks so far. The last came after only 4 ms.");
        let text = |s: &Status| report(Mode::Single, false, Some(s), None).text;
        assert!(text(&with(Mouse { hold_ms: 13.0, ..m.clone() })).ends_with("releases count 13 ms later."));
        assert!(text(&with(Mouse { stopped: 0, ..m.clone() })).ends_with("40 clicks so far, none of them double."));
        assert!(text(&with(Mouse { clicks: 0, stopped: 0, ..m.clone() })).contains("Click a few times"));
        // switched off is off, whatever the filter still says
        assert!(report(Mode::Off, false, Some(&good), Some("no")).text.starts_with("Neither is on."));
        assert_eq!(report(Mode::Off, false, Some(&good), None).blocked, None);
        // butterfly: only a filter that already lets everything through
        let every = with(Mouse { every: true, debounce_ms: 0, ..m.clone() });
        let r = report(Mode::Butterfly, false, Some(&every), None);
        assert_eq!((r.text.as_str(), r.blocked, r.bad), ("On. Every press goes straight through.", None, false));
        assert_eq!(report(Mode::Butterfly, false, Some(&good), None), say("Turning on…"));
        assert_eq!(text(&every), "Turning on…");
        // the filter runs for a remapped button and hasn't heard of the switch yet
        assert_eq!(text(&with(Mouse { debounce_ms: 0, ..m.clone() })), "Turning on…");
        assert!(text(&with(Mouse { held: false, ..m })).starts_with("Turning on…"));
        assert_eq!(report(Mode::Single, false, None, None), say("Turning on…"));
        assert_eq!(report(Mode::Single, true, None, Some("old")), say("Turning on…"));
        let r = report(Mode::Single, false, None, Some("no"));
        assert_eq!((r.text.as_str(), r.bad), ("Not working: no.", true));
        assert!(report(Mode::Single, false, Some(&Status { mice: vec![], error: Some("denied".into()) }), None).bad);
        assert!(report(Mode::Single, false, Some(&Status::default()), Some("x")).bad);
    }

    #[test]
    fn the_added_delay_is_said_once_it_is_known() {
        use clickwell_core::delay::Added;
        let with = |median, reports| {
            let added = Some(Added { median, p99: 61, p999: 90, worst: 1240, reports });
            Status { mice: vec![Mouse { held: true, added, ..Mouse::default() }], error: None }
        };
        assert_eq!(adds(None), None);
        assert_eq!(adds(Some(&Status::default())), None);
        assert_eq!(adds(Some(&with(38, 100))), None);
        let (short, more) = adds(Some(&with(38, 5000))).unwrap();
        assert_eq!(short, "Adds 0.04 ms");
        assert!(more.ends_with("99 of 100 reports took at most 0.06 ms, the slowest 1.24 ms."), "{more}");
        assert_eq!(adds(Some(&with(8, 5000))).unwrap().0, "Adds less than 0.01 ms");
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
