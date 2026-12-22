//! Click test, debounce, double-click time and click-lock.

use crate::ui::{Later, News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::dblclick;
use clickwell_core::pyjson::int;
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

fn pad(ui: &Rc<Ui>) -> gtk::Box {
    let sec = section("Click test", "", None);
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

fn times(ui: &Rc<Ui>) -> gtk::Box {
    let sec = section("Fixing clicks", "", None);
    let show = |v: f64| if v < 1.0 { "Off".into() } else { format!("{v:.0} ms") };
    let about = "If one click counts as two, or drags let go by themselves, raise this until it stops.";
    let deb = Slider::new("Debounce", about, (0.0, 80.0, 1.0), show);
    let me = ui.clone();
    deb.changed(move |v| me.set("debounce_ms", Some((v.round() as i64).into())));
    sec.append(&deb.row);

    let desktop = ui.world.backend.name();
    let note = if desktop == "none" { String::new() } else { dblclick::note(desktop) };
    let dbl = Slider::new("Double-click time", &note, (100.0, 1500.0, 10.0), |v| format!("{v:.0} ms"));
    dbl.set(dblclick::get(ui.ctx(), desktop) as f64);
    dbl.row.set_visible(desktop != "none");
    let (me, wait) = (ui.clone(), Later::default());
    dbl.changed(move |v| {
        let ui = me.clone();
        wait.after(500, move || {
            let b = ui.world.backend.clone();
            let job = move |ctx: &clickwell_core::ctx::Ctx| dblclick::set(ctx, b.as_ref(), v.round() as i64);
            ui.in_background(job, |ui, r| {
                if let Err(e) = r {
                    ui.toast(&e);
                }
            });
        });
    });
    sec.append(&dbl.row);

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
    page(&[pad(ui).upcast_ref(), times(ui).upcast_ref()]).upcast()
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
}
