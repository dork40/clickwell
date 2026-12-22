//! Report-rate tester and sensitivity calculator.

use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::polling::{Reader, Stats, nominal};
use clickwell_core::sens::{self, GAMES};
use gtk::{cairo, glib};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn lock(s: &Mutex<Stats>) -> std::sync::MutexGuard<'_, Stats> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Rate of the last 300 reports, with a dashed line at the standard rate.
fn draw(cr: &cairo::Context, w: f64, h: f64, stats: &Mutex<Stats>, ink: &gtk::gdk::RGBA) -> Result<(), cairo::Error> {
    let iv = lock(stats).intervals();
    let hz: Vec<f64> = iv.iter().skip(iv.len().saturating_sub(300)).map(|x| 1.0 / x).collect();
    if hz.len() < 2 {
        return Ok(());
    }
    let mut sorted = hz.clone();
    sorted.sort_by(f64::total_cmp);
    let top = sorted[sorted.len() - 1].max(1.0) * 1.1;
    let (r, g, b) = (f64::from(ink.red()), f64::from(ink.green()), f64::from(ink.blue()));
    let y = h - f64::from(nominal(sorted[sorted.len() / 2])) / top * h;
    cr.set_source_rgba(r, g, b, 0.4);
    cr.set_dash(&[4.0, 4.0], 0.0);
    cr.move_to(0.0, y);
    cr.line_to(w, y);
    cr.stroke()?;
    cr.set_dash(&[], 0.0);
    cr.set_source_rgba(0.94, 0.65, 0.42, 1.0);
    cr.set_line_width(1.8);
    for (i, v) in hz.iter().enumerate() {
        cr.line_to(i as f64 * w / (hz.len() - 1) as f64, h - v / top * h);
    }
    cr.stroke()
}

fn rate(ui: &Rc<Ui>) -> gtk::Box {
    let start = gtk::Button::with_label("Start");
    let about =
        "Press Start, then move the mouse in quick circles. Clickwell only listens; the pointer keeps working.";
    let sec = section("Report rate", about, Some(start.upcast_ref()));
    let pick = gtk::DropDown::from_strings(&[]);
    no_wheel(&pick);
    sec.append(&row("Mouse", "", &pick));
    let big = label("—", &["cw-big"]);
    let more = dim("");
    let block = column(4);
    block.add_css_class("cw-block");
    block.append(&big);
    block.append(&more);
    let stats: Rc<RefCell<Arc<Mutex<Stats>>>> = Rc::default();
    let graph = gtk::DrawingArea::builder().content_height(110).margin_top(8).hexpand(true).build();
    name(&graph, "Graph of the report rate");
    let s = stats.clone();
    graph.set_draw_func(move |a, cr, w, h| {
        let _ = draw(cr, f64::from(w), f64::from(h), &s.borrow(), &a.color());
    });
    graph.set_visible(false);
    block.append(&graph);
    sec.append(&block);

    let reader: Rc<RefCell<Option<Reader>>> = Rc::default();
    let mice: Rc<RefCell<Vec<std::path::PathBuf>>> = Rc::default();
    let stop = {
        let (reader, start) = (reader.clone(), start.clone());
        Rc::new(move || {
            reader.take();
            start.set_label("Start");
        })
    };
    let (me, r, halt, m, p, st) = (ui.clone(), reader, stop.clone(), mice.clone(), pick.clone(), stats);
    start.connect_clicked(move |b| {
        if r.borrow().is_some() {
            return halt();
        }
        let Some(path) = m.borrow().get(p.selected() as usize).cloned() else { return };
        let new = Reader::start(path);
        st.replace(new.stats.clone());
        r.replace(Some(new));
        b.set_label("Stop");
        big.set_label("Move the mouse…");
        graph.set_visible(true);
        let (ui, r, halt, big, more, graph) =
            (me.clone(), r.clone(), halt.clone(), big.clone(), more.clone(), graph.clone());
        glib::timeout_add_local(Duration::from_millis(250), move || {
            let (error, sum) = match &*r.borrow() {
                None => return glib::ControlFlow::Break,
                Some(r) => (r.error.lock().ok().and_then(|e| e.clone()), lock(&r.stats).summary()),
            };
            if let Some(e) = error {
                ui.toast(&format!("Can't read the mouse: {e}"));
                halt();
                return glib::ControlFlow::Break;
            }
            if let Some(s) = sum {
                big.set_label(&format!("{} Hz", s.nominal));
                more.set_label(&format!(
                    "Measured {:.0} Hz, average {:.0}, from {:.0} to {:.0}. Timing varies by ±{:.3} ms. \
                     {} skipped and {} uneven of {} reports.",
                    s.median_hz, s.hz, s.min_hz, s.max_hz, s.jitter_ms, s.skipped, s.irregular, s.n
                ));
            }
            graph.queue_draw();
            glib::ControlFlow::Continue
        });
    });
    ui.on_news(move |ui, n| {
        if n != News::Page {
            return;
        }
        if ui.page.get() != "tools" {
            return stop(); // stop listening when the page is left
        }
        let found = (ui.world.readable_mice)();
        let names: Vec<_> = found.iter().map(|m| m.1.as_str()).collect();
        let none = ["No readable mouse (needs access to /dev/input)"];
        pick.set_model(Some(&gtk::StringList::new(if names.is_empty() { &none } else { &names })));
        pick.set_sensitive(!names.is_empty());
        start.set_sensitive(!names.is_empty());
        mice.replace(found.into_iter().map(|m| m.0).collect());
    });
    sec
}

fn spin(
    title: &str,
    about: &str,
    (lo, hi, step): (f64, f64, f64),
    now: f64,
    digits: u32,
) -> (gtk::Box, gtk::SpinButton) {
    let s = gtk::SpinButton::with_range(lo, hi, step);
    s.set_digits(digits);
    s.set_value(now);
    no_wheel(&s);
    (row(title, about, &s), s)
}

fn calculator() -> gtk::Box {
    let sec = section("Sensitivity", "Turn the same distance in every game.", None);
    let names = GAMES.map(|g| g.label);
    let games = |now: u32| {
        let d = gtk::DropDown::from_strings(&names);
        d.set_selected(now);
        no_wheel(&d);
        d
    };
    let (from, to) = (games(0), games(1));
    let yaw = "Degrees per count at sensitivity 1.";
    let dpi = spin("Mouse DPI", "", (50.0, 32000.0, 50.0), 800.0, 0);
    let sens = spin("Sensitivity in the game", "Fortnite and Minecraft: the % shown.", (0.001, 1000.0, 0.01), 1.0, 3);
    let yaw_a = spin("Custom yaw", yaw, (0.0001, 10.0, 0.001), 0.022, 5);
    let new_dpi =
        spin("DPI there", "Change it to keep the same distance at another DPI.", (50.0, 32000.0, 50.0), 800.0, 0);
    let yaw_b = spin("Custom yaw of the other game", yaw, (0.0001, 10.0, 0.001), 0.022, 5);
    let distance = label("", &["cw-number"]);
    let result = label("", &["cw-big"]);
    result.set_selectable(true);
    let what = dim("");
    let block = column(2);
    block.add_css_class("cw-block");
    block.set_margin_top(12);
    block.append(&what);
    block.append(&result);
    block.append(&distance);
    let rows = [
        row("Your game", "", &from),
        dpi.0,
        sens.0,
        yaw_a.0.clone(),
        row("Convert to", "", &to),
        new_dpi.0,
        yaw_b.0.clone(),
    ];
    rows.iter().for_each(|r| sec.append(r));
    sec.append(&block);

    let (f, t, d, s, ya, nd, yb) = (
        from.clone(),
        to.clone(),
        dpi.1.clone(),
        sens.1.clone(),
        yaw_a.1.clone(),
        new_dpi.1.clone(),
        yaw_b.1.clone(),
    );
    let update = Rc::new(move || {
        let (a, b) = (&GAMES[f.selected() as usize], &GAMES[t.selected() as usize]);
        yaw_a.0.set_visible(a.custom());
        yaw_b.0.set_visible(b.custom());
        let cm = a.cm360(s.value(), d.value(), ya.value());
        let full = if cm.is_finite() {
            format!("{cm:.2} cm ({:.2} in) for a full turn", sens::inches(cm))
        } else {
            "—".into()
        };
        distance.set_label(&format!("{full}, eDPI {:.0}", d.value() * s.value()));
        let v = sens::convert((a, d.value(), ya.value()), s.value(), (b, nd.value(), yb.value()));
        what.set_label(&format!("Sensitivity in {}", b.label));
        result.set_label(&if v > 0.0 {
            format!("{}{}", sens::four_digits(v), if b.percent { " %" } else { "" })
        } else {
            "Out of range".into()
        });
    });
    update();
    for g in [&from, &to] {
        let u = update.clone();
        g.connect_selected_notify(move |_| u());
    }
    for s in [&dpi.1, &sens.1, &yaw_a.1, &new_dpi.1, &yaw_b.1] {
        let u = update.clone();
        s.connect_value_changed(move |_| u());
    }
    sec
}

pub fn build(ui: &Rc<Ui>) -> gtk::Widget {
    page(&[rate(ui).upcast_ref(), calculator().upcast_ref()]).upcast()
}
