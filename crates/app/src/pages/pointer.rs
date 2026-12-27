//! Pointer speed, acceleration and scrolling; DPI and report rate where the mouse has them.

use crate::pages::levels;
use crate::ui::{Later, News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::pyjson::{num, round, text, truthy};
use std::rc::Rc;

/// A switch for a true/false setting.
pub fn toggle(ui: &Rc<Ui>, key: &'static str, title: &str, about: &str) -> gtk::Box {
    let s = gtk::Switch::new();
    let me = ui.clone();
    s.connect_active_notify(move |s| me.set(key, Some(s.is_active().into())));
    let r = row(title, about, &s);
    ui.on_news(move |ui, n| {
        if n == News::Settings {
            s.set_active(truthy(ui.current().get(key)));
        }
    });
    r
}

fn desktop(ui: &Rc<Ui>) -> gtk::Box {
    let b = ui.world.backend.clone();
    let has = b.has();
    let sec = section("Pointer", b.note(), None);
    let speed = Slider::new("Speed", "", (-1.0, 1.0, 0.05), |v| format!("{v:+.2}"));
    speed.mark(0.0);
    let me = ui.clone();
    speed.changed(move |v| me.set("speed", Some(round(v, 3).into())));
    sec.append(&speed.row);
    let accel = gtk::Switch::new();
    let me = ui.clone();
    accel.connect_active_notify(move |s| {
        me.set("accel", Some(if s.is_active() { "adaptive" } else { "flat" }.into()));
    });
    sec.append(&row("Acceleration", "Fast movements go further. Off is better for games.", &accel));

    let scroll = Slider::new("Scroll speed", "", (0.1, 3.0, 0.1), |v| format!("{v:.1}×"));
    scroll.mark(1.0);
    let me = ui.clone();
    scroll.changed(move |v| me.set("scroll", Some(round(v, 3).into())));
    scroll.row.set_visible(has.scroll);
    sec.append(&scroll.row);
    sec.append(&toggle(ui, "natural", "Natural scrolling", "The page follows your finger, like on a phone."));
    ui.on_news(move |ui, n| {
        if n == News::Settings {
            let s = ui.current();
            speed.set(num(s.get("speed"), 0.0));
            scroll.set(num(s.get("scroll"), 1.0));
            accel.set_active(text(s.get("accel")) != "flat");
        }
    });
    sec
}

/// Settings stored in the mouse itself.
fn hardware(ui: &Rc<Ui>) -> gtk::Box {
    let sec = section("In the mouse", "Stored in the mouse, so they work on any computer.", None);
    let rows = column(0);
    sec.append(&rows);
    sec.set_visible(false);
    let me = sec.clone();
    // a new device gets new controls; its choices are asked for in the background
    ui.on_news(move |ui, n| {
        if n != News::Hardware {
            return;
        }
        clear(&rows);
        let caps = ui.hw.borrow().as_ref().map(|h| h.info.caps).unwrap_or_default();
        me.set_visible(caps.dpi || caps.rate);
        if !(caps.dpi || caps.rate) {
            return;
        }
        let rows = rows.clone();
        ui.ask_hardware(
            move |d| {
                let dpi = caps.dpi.then(|| (d.dpi_choices(), d.dpi()));
                (dpi, caps.rate.then(|| (d.rate_choices(), d.rate())))
            },
            move |ui, (dpi, rate)| {
                clear(&rows);
                if let Some((choices, now)) = dpi {
                    rows.append(&dpi_row(ui, choices, now));
                }
                if let Some((choices, now)) = rate {
                    rows.append(&rate_row(ui, choices, now));
                }
            },
        );
    });
    sec
}

fn dpi_row(ui: &Rc<Ui>, mut choices: Vec<u32>, now: Option<u32>) -> gtk::Box {
    choices.sort_unstable();
    choices.dedup();
    let nearest = {
        let c = choices.clone();
        move |d: u32| (0..c.len()).min_by_key(|i| c[*i].abs_diff(d)).unwrap_or(0) as f64
    };
    let all = Rc::new(choices);
    let c = all.clone();
    let at = move |v: f64| c.get(v.round() as usize).copied().unwrap_or(0);
    let show = at.clone();
    let last = (all.len().max(2) - 1) as f64;
    let s = Slider::new("DPI", "How far the pointer goes per centimetre.", (0.0, last, 1.0), move |v| {
        show(v).to_string()
    });
    s.set(nearest(now.unwrap_or_else(|| all.first().copied().unwrap_or(800))));
    let presets = line(6);
    presets.set_margin_top(6);
    for p in [400, 800, 1200, 1600, 3200] {
        if all.first().is_some_and(|f| *f <= p) && all.last().is_some_and(|l| *l >= p) {
            let b = gtk::Button::builder().label(p.to_string()).css_classes(["pill", "cw-small"]).build();
            name(&b, &format!("{p} DPI"));
            let (s, i) = (s.clone(), nearest(p));
            b.connect_clicked(move |_| s.set(i));
            presets.append(&b);
        }
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&presets)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hscrollbar_policy(gtk::PolicyType::External)
        .build();
    s.row.append(&scroller);
    let (ui, wait) = (ui.clone(), Later::default());
    s.changed(move |v| {
        let (ui, dpi) = (ui.clone(), at(v));
        wait.after(400, move || ui.with_hardware("set the DPI", move |_, d| d.set_dpi(dpi)));
    });
    s.row
}

fn rate_row(ui: &Rc<Ui>, mut rates: Vec<u32>, now: Option<u32>) -> gtk::Box {
    rates.sort_unstable();
    let names: Vec<_> = rates.iter().map(|r| format!("{r} Hz")).collect();
    let d = gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
    d.set_selected(rates.iter().position(|r| Some(*r) == now).unwrap_or(0) as u32);
    let ui = ui.clone();
    d.connect_selected_notify(move |d| {
        let hz = rates[d.selected() as usize];
        ui.with_hardware("set the report rate", move |_, m| m.set_rate(hz));
    });
    no_wheel(&d);
    row("Report rate", "How often the mouse tells the computer where it is.", &d)
}

/// The page, and a bar for the bottom of the window.
pub fn build(ui: &Rc<Ui>) -> (gtk::Widget, gtk::Box) {
    let supported = ui.world.backend.name() != "none";
    let missing = column(0);
    let d = desktop(ui);
    if !supported {
        missing.append(&note(
            "This desktop isn't supported here",
            "Speed, acceleration and scrolling need Hyprland, Sway, GNOME, KDE Plasma or an X11 desktop. \
             Light, buttons and clicks work everywhere.",
            None,
        ));
        d.set_visible(false);
    }
    let hw = hardware(ui);
    let (levels, bar) = levels::build(ui);
    let p = page(&[levels.upcast_ref(), missing.upcast_ref(), d.upcast_ref(), hw.upcast_ref()]);
    (p.upcast(), bar)
}
