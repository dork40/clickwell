//! Colour, brightness, effect, wallpaper matching and power-profile colours.

use crate::mouse_view::Motion;
use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::Rgb;
use clickwell_core::effects::{hsv_to_rgb, rgb_to_hsv};
use clickwell_core::hyperx::{hex, parse_hex, scale as dimmed};
use clickwell_core::keep::{self, Progress};
use clickwell_core::units::{self, Running, Service};
use clickwell_core::{power, wallpaper};
use gtk::{gdk, glib};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const COLOURS: [(Rgb, &str); 12] = [
    ((0xff, 0x7a, 0x3c), "Ember"),
    ((0xff, 0xb4, 0x2e), "Amber"),
    ((0xff, 0xe1, 0x4d), "Lemon"),
    ((0x8b, 0xe0, 0x4a), "Moss"),
    ((0x2e, 0xe5, 0x9d), "Mint"),
    ((0x24, 0xd3, 0xe6), "Lagoon"),
    ((0x3c, 0x9d, 0xff), "Sky"),
    ((0x3d, 0x4f, 0xff), "Cobalt"),
    ((0x8f, 0x4b, 0xff), "Violet"),
    ((0xe0, 0x4b, 0xff), "Orchid"),
    ((0xff, 0x3d, 0x7f), "Rose"),
    ((0xff, 0xff, 0xff), "White"),
];

fn hsv((r, g, b): Rgb) -> (f64, f64, f64) {
    rgb_to_hsv(f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0)
}

fn from_hsv(h: f64, s: f64) -> Rgb {
    let (r, g, b) = hsv_to_rgb(h, s, 1.0);
    let c = |v: f64| (v * 255.0).round() as u8;
    (c(r), c(g), c(b))
}

fn colours() -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(6)
        .max_children_per_line(12)
        .column_spacing(4)
        .row_spacing(10)
        .homogeneous(true)
        .build()
}

/// FlowBox children take the keyboard focus themselves; the buttons inside should.
fn add(f: &gtk::FlowBox, w: &impl IsA<gtk::Widget>) {
    let c = gtk::FlowBoxChild::builder().focusable(false).child(w).build();
    f.append(&c);
}

fn colour_section(ui: &Rc<Ui>) -> gtk::Box {
    let on = gtk::Switch::new();
    name(&on, "Light on");
    let end = line(10);
    end.append(&label("Light on", &[]));
    end.append(&on);
    let b = section("Colour", "", Some(end.upcast_ref()));
    // the Glorious sometimes stays dark though it takes every colour
    let dark = dim("Lights dark? Unplug the mouse and plug it back in.");
    dark.set_margin_bottom(10);
    b.append(&dark);
    ui.on_news(move |ui, n| {
        if n == News::Hardware {
            dark.set_visible(ui.lit().is_some_and(|i| i.write_only && i.writable));
        }
    });

    let picks = colours();
    let drops: Vec<(Rgb, gtk::Button)> = COLOURS
        .iter()
        .map(|(c, n)| {
            let d = drop_button(*c, n);
            let (ui, c) = (ui.clone(), *c);
            d.connect_clicked(move |_| ui.change_light(|l| (l.rgb, l.on) = (c, true)));
            add(&picks, &d);
            (c, d)
        })
        .collect();
    b.append(&picks);

    let hue = Painted::new("Hue", 360.0, 1.0);
    hue.paint(&(0..=12).map(|i| from_hsv(f64::from(i) / 12.0, 1.0)).collect::<Vec<_>>());
    let tint = Painted::new("Strength of the colour, from white to full", 100.0, 1.0);
    let tracks = column(8);
    tracks.set_margin_top(18);
    tracks.append(&hue.widget);
    tracks.append(&tint.widget);
    b.append(&tracks);
    let (h, t, me) = (hue.scale.clone(), tint.scale.clone(), ui.clone());
    let slide = Rc::new(move |hue_moved: bool| {
        if me.filling.get() {
            return;
        }
        if hue_moved && t.value() < 3.0 {
            t.set_value(100.0); // from white, choosing a hue should give that colour
        }
        let c = from_hsv(h.value() / 360.0, t.value() / 100.0);
        me.change_light(|l| (l.rgb, l.on) = (c, true));
    });
    let s = slide.clone();
    hue.scale.connect_value_changed(move |_| s(true));
    tint.scale.connect_value_changed(move |_| slide(false));

    let entry = gtk::Entry::builder().css_classes(["cw-hex"]).max_width_chars(9).width_chars(9).max_length(7).build();
    name(&entry, "Colour code, like ff7a3c");
    let me = ui.clone();
    let typed = move |e: &gtk::Entry| {
        if me.filling.get() {
            return;
        }
        match parse_hex(&e.text()) {
            Some(c) if c != me.light_now().rgb => me.change_light(|l| (l.rgb, l.on) = (c, true)),
            Some(_) => {}
            None => {
                me.toast("A colour code has six digits, like ff7a3c");
                e.set_text(&hex(me.light_now().rgb));
            }
        }
    };
    let on_enter = typed.clone();
    entry.connect_activate(move |e| on_enter(e));
    let focus = gtk::EventControllerFocus::new();
    let (e, leave) = (entry.downgrade(), typed);
    focus.connect_leave(move |_| {
        if let Some(e) = e.upgrade() {
            leave(&e);
        }
    });
    entry.add_controller(focus);
    let more = gtk::Button::with_label("More colours…");
    let me = ui.clone();
    more.connect_clicked(move |b| {
        let ui = me.clone();
        choose_colour(b, me.light_now().rgb, "Mouse colour", move |c| ui.change_light(|l| (l.rgb, l.on) = (c, true)));
    });
    let exact = line(10);
    exact.set_margin_top(14);
    exact.append(&entry);
    exact.append(&more);
    b.append(&exact);

    b.append(&kept(ui));

    let me = ui.clone();
    on.connect_active_notify(move |s| me.change_light(|l| l.on = s.is_active()));
    // the hue to keep showing while the colour is white or grey
    let last_hue = Cell::new(0.0);
    ui.on_news(move |ui, n| {
        if n != News::Light {
            return;
        }
        let l = ui.light_now();
        on.set_active(l.on);
        for (c, d) in &drops {
            if *c == l.rgb { d.add_css_class("chosen") } else { d.remove_css_class("chosen") }
        }
        let (h, s, _) = hsv(l.rgb);
        if s > 0.02 {
            last_hue.set(h);
        }
        // a slider being dragged keeps its own position: rounding must not pull it back
        if from_hsv(hue.scale.value() / 360.0, tint.scale.value() / 100.0) != l.rgb {
            hue.scale.set_value(last_hue.get() * 360.0);
            tint.scale.set_value(s * 100.0);
        }
        tint.paint(&[(255, 255, 255), from_hsv(last_hue.get(), 1.0)]);
        if !entry.has_focus() || parse_hex(&entry.text()) != Some(l.rgb) {
            entry.set_text(&hex(l.rgb));
        }
    });
    b
}

const SOON: &str = "The mouse gets it in a moment. The pointer then stops once, for about a second.";

/// What to say about a colour on its way into the mouse, and whether that can still change by
/// itself. `held`: it is being dragged. `fresh`: chosen a moment ago.
fn way(p: &Progress, held: bool, fresh: bool) -> (String, bool) {
    let (t, on) = match p {
        _ if held => ("The mouse gets it when you let go.", true),
        Progress::Waiting | Progress::Left if fresh => (SOON, true),
        Progress::Waiting => ("The mouse gets it when you leave it alone for 20 seconds.", true),
        Progress::Soon => (SOON, true),
        Progress::Storing => ("Saving it in the mouse now. The pointer stops for about a second.", true),
        Progress::Stored => ("Saved in the mouse.", false),
        Progress::Left => ("This colour isn't saved in the mouse yet.", false),
        Progress::Failed(why) => return (format!("Couldn't put the colour in the mouse: {why}."), true),
        Progress::Unknown => ("", false),
    };
    (t.into(), on)
}

/// Says whether the colour is on the mouse and in it, and why not.
fn kept(ui: &Rc<Ui>) -> gtk::Box {
    let b = line(12);
    b.set_margin_top(12);
    b.set_visible(false);
    let text = label("", &["cw-small"]);
    text.set_hexpand(true);
    let save = gtk::Button::builder().label("Save it now").valign(gtk::Align::Center).visible(false).build();
    b.append(&text);
    b.append(&save);
    let (looking, chosen) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(None)));
    let (me, c) = (ui.clone(), chosen.clone());
    save.connect_clicked(move |_| {
        if me.lit().is_some_and(|i| i.write_only) {
            return me.send_light_again();
        }
        c.set(Some(Instant::now()));
        me.keep_light();
        me.tell(News::Light);
    });
    let look = {
        let b = b.clone();
        move |ui: &Rc<Ui>, chosen: Option<Instant>| {
            if ui.lit().is_some_and(|i| i.write_only && i.writable) {
                let sent = ui.light_sent();
                save.set_label("Send it again");
                save.set_visible(sent == Some(false) && !ui.light_on_its_way());
                text.set_label(match sent {
                    _ if ui.light_on_its_way() => "Sending…",
                    None => {
                        "Clickwell can't read this mouse's light. The first change here replaces its colour, \
                         brightness and effect."
                    }
                    Some(true) => "Sent to mouse.",
                    Some(false) => "The mouse didn't get this.",
                });
                b.set_visible(true);
                return false;
            }
            save.set_label("Save it now");
            let native = ui.lit().is_some_and(|i| i.native() && i.writable);
            let fresh = chosen.is_some_and(|t| t.elapsed() < Duration::from_millis(1000));
            // a choice that isn't written down yet: what is known is about the colour before it
            let p = if ui.choosing() { Progress::Waiting } else { keep::progress(ui.ctx()) };
            let held = ui.choosing() && ui.pressed.get().is_some();
            let (t, on) = way(&p, held, fresh || ui.choosing());
            save.set_visible(!on && p == Progress::Left);
            b.set_visible(native && !t.is_empty());
            if text.label() != t {
                text.set_label(&t);
            }
            native && on
        }
    };
    let look = Rc::new(look);
    ui.on_news(move |ui, n| {
        match n {
            News::Light => chosen.set(ui.choosing().then(Instant::now).or(chosen.get())),
            News::Hardware => {}
            _ => return,
        }
        if !look(ui, chosen.get()) || looking.replace(true) {
            return;
        }
        let (me, look, looking, chosen) = (Rc::downgrade(ui), look.clone(), looking.clone(), chosen.clone());
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if me.upgrade().is_some_and(|ui| look(&ui, chosen.get())) {
                return glib::ControlFlow::Continue;
            }
            looking.set(false);
            glib::ControlFlow::Break
        });
    });
    b
}

fn brightness_section(ui: &Rc<Ui>) -> gtk::Box {
    let value = label("", &["cw-big"]);
    let b = section("Brightness", "", Some(value.upcast_ref()));
    let bar = Painted::new("Brightness", 100.0, 5.0);
    bar.scale.set_range(5.0, 100.0); // off has its own switch
    b.append(&bar.widget);
    let me = ui.clone();
    bar.scale.connect_value_changed(move |s| {
        let v = (s.value() / 5.0).round() as i64 * 5;
        if v != me.light_now().brightness {
            me.change_light(|l| l.brightness = v);
        }
    });
    ui.on_news(move |ui, n| {
        if n == News::Light {
            let l = ui.light_now();
            bar.scale.set_value(l.brightness as f64);
            bar.paint(&[dimmed(l.rgb, 5), l.rgb]);
            value.set_label(&format!("{} %", l.brightness));
        }
    });
    b
}

/// A tile with a strip that shows what the effect looks like.
fn effect_tile(title: &str) -> (gtk::ToggleButton, gtk::Picture) {
    let strip = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Fill)
        .height_request(38)
        .margin_top(10)
        .margin_start(10)
        .margin_end(10)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    let c = column(8);
    c.append(&strip);
    let l = gtk::Label::builder().label(title).ellipsize(gtk::pango::EllipsizeMode::End).build();
    c.append(&l);
    let b = gtk::ToggleButton::builder().css_classes(["cw-effect"]).child(&c).build();
    name(&b, title);
    (b, strip)
}

fn strip_colours(m: Motion, c: Rgb) -> Vec<Rgb> {
    match m {
        Motion::Still => vec![c, c],
        Motion::Breathing => [8, 40, 100, 40, 8, 40, 100, 40, 8].map(|b| dimmed(c, b)).to_vec(),
        Motion::Rainbow => (0..=6).map(|i| from_hsv(f64::from(i) / 6.0, 0.85)).collect(),
    }
}

fn effect_section(ui: &Rc<Ui>) -> gtk::Box {
    let b = section("Effect", "", None);
    let tiles = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(3)
        .max_children_per_line(3)
        .column_spacing(10)
        .row_spacing(10)
        .homogeneous(true)
        .build();
    b.append(&tiles);
    let about = dim("This mouse can only store one colour, so Clickwell's background service plays the effect. \
         It pauses while you use the mouse; the stored colour shows then. \
         A playing effect makes the mouse slow for up to 2 seconds when you pick it up.");
    about.set_margin_top(10);
    b.append(&about);
    let made: RefCell<Vec<(String, gtk::ToggleButton, gtk::Picture)>> = RefCell::default();
    let sec = b.clone();
    ui.on_news(move |ui, n| {
        let Some(info) = ui.lit() else { return };
        let soft = info.native();
        if n == News::Hardware {
            tiles.remove_all();
            let names = match (soft, info.caps.effects) {
                (true, _) => ["Still", "Breathing", "Rainbow"].map(String::from).to_vec(),
                (_, true) => info.effects.clone(),
                _ => vec![],
            };
            sec.set_visible(names.len() > 1);
            about.set_visible(soft);
            let mut first: Option<gtk::ToggleButton> = None;
            *made.borrow_mut() = names
                .into_iter()
                .map(|e| {
                    let (t, strip) = effect_tile(&e);
                    match &first {
                        Some(f) => t.set_group(Some(f)),
                        None => first = Some(t.clone()),
                    }
                    let (ui, name) = (ui.clone(), e.clone());
                    t.connect_toggled(move |t| {
                        if !t.is_active() || ui.filling.get() {
                            return;
                        }
                        if soft {
                            let key = name.to_lowercase();
                            ui.set_soft_effect(if key == "still" { "none" } else { &key });
                        } else {
                            ui.change_light(|l| l.effect = Some(name.clone()));
                        }
                    });
                    add(&tiles, &t);
                    (e, t, strip)
                })
                .collect();
        }
        if n == News::Light {
            let (now, _) = ui.effect_now();
            for (e, t, strip) in made.borrow().iter() {
                t.set_active(*e == now);
                strip.set_paintable(gradient(&strip_colours(Motion::of(e), ui.light_now().rgb), 90.0, 38.0).as_ref());
            }
        }
    });
    b
}

/// The wallpaper: a small picture (RGB rows) and its main colour.
struct Wall {
    pixels: Vec<u8>,
    size: (i32, i32),
    stride: usize,
    alpha: bool,
    colour: Rgb,
}

fn read_wall(path: &std::path::Path) -> Option<Wall> {
    use gdk_pixbuf::Pixbuf;
    let small = Pixbuf::from_file_at_scale(path, 64, 64, true).ok()?;
    let (n, stride) = (small.n_channels() as usize, small.rowstride() as usize);
    let bytes = small.read_pixel_bytes();
    let rows = (0..small.height() as usize).flat_map(|y| &bytes[y * stride..y * stride + small.width() as usize * n]);
    let colour = wallpaper::dominant(&rows.copied().collect::<Vec<_>>(), n);
    let p = Pixbuf::from_file_at_scale(path, 320, 200, true).ok()?;
    Some(Wall {
        pixels: p.read_pixel_bytes().to_vec(),
        size: (p.width(), p.height()),
        stride: p.rowstride() as usize,
        alpha: p.has_alpha(),
        colour,
    })
}

fn wallpaper_section(ui: &Rc<Ui>) -> gtk::Box {
    let b = section("Match your wallpaper", "", None);
    let card = line(16);
    card.add_css_class("cw-block");
    let pic = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .width_request(112)
        .height_request(84)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["cw-wall"])
        .alternative_text("Your wallpaper")
        .build();
    let text = label("Looking for your wallpaper…", &[]);
    let side = column(10);
    side.set_hexpand(true);
    side.set_valign(gtk::Align::Center);
    side.append(&text);
    let act = line(10);
    let swatch = gtk::Box::builder().css_classes(["cw-drop"]).valign(gtk::Align::Center).build();
    let usebtn = gtk::Button::with_label("Use it");
    name(&usebtn, "Use the wallpaper's colour");
    act.append(&swatch);
    act.append(&usebtn);
    side.append(&act);
    card.append(&pic);
    card.append(&side);
    b.append(&card);

    let colour: Rc<Cell<Option<Rgb>>> = Rc::default();
    let (me, c) = (ui.clone(), colour.clone());
    usebtn.connect_clicked(move |_| {
        if let Some(c) = c.get() {
            me.change_light(|l| (l.rgb, l.on) = (c, true));
        }
    });
    let show = Rc::new(move |found: bool, w: Option<Wall>| {
        act.set_visible(w.is_some());
        pic.set_visible(w.is_some());
        let Some(w) = w else {
            text.set_label(if found {
                "Your wallpaper's image couldn't be read."
            } else {
                "No wallpaper found. Clickwell looks at swww, hyprpaper, GNOME, Cinnamon and Plasma."
            });
            return;
        };
        colour.set(Some(w.colour));
        paint(&swatch, w.colour);
        text.set_label(&format!("Its main colour is #{}", hex(w.colour)));
        let format = if w.alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
        let t = gdk::MemoryTexture::new(w.size.0, w.size.1, format, &glib::Bytes::from_owned(w.pixels), w.stride);
        pic.set_paintable(Some(&t));
    });
    // looked at each time the page opens: the wallpaper may have changed
    ui.on_news(move |ui, n| {
        let here = ui.page.get() == "light" && ui.lit().is_some();
        if here && matches!(n, News::Page | News::Hardware) {
            let show = show.clone();
            let look = |ctx: &clickwell_core::ctx::Ctx| wallpaper::path(ctx).map(|p| read_wall(&p));
            ui.in_background(look, move |_, r| show(r.is_some(), r.flatten()));
        }
    });
    b
}

fn power_section(ui: &Rc<Ui>) -> gtk::Box {
    let on = gtk::Switch::new();
    name(&on, "Follow the power profile");
    let about = "One colour for each power mode of this laptop, whatever key or tool switches it.";
    let b = section("Follow the power profile", about, Some(on.upcast_ref()));
    let row = colours();
    row.set_min_children_per_line(3);
    row.set_max_children_per_line(5);
    b.append(&row);
    let hint = dim("Game mode and Turbo are set by scripts: --power-state game, and auto to go back.");
    hint.set_margin_top(10);
    b.append(&hint);

    type Drops = Rc<Vec<(&'static str, gtk::Button, Cell<Rgb>)>>;
    let mut drops = vec![];
    for (key, title, colour) in power::STATES {
        let c = column(6);
        let d = drop_button((0, 0, 0), &format!("Colour for {title}"));
        c.append(&d);
        c.append(&gtk::Label::builder().label(title).css_classes(["cw-small"]).build());
        add(&row, &c);
        drops.push((key, d, Cell::new(parse_hex(colour).unwrap_or_default())));
    }
    let drops: Drops = Rc::new(drops);
    let (all, sw) = (drops.clone(), on.clone());
    let store = Rc::new(move |ui: &Rc<Ui>| {
        let colors: clickwell_core::pyjson::Map =
            all.iter().map(|(k, _, c)| ((*k).to_owned(), hex(c.get()).into())).collect();
        let v = json!({"enabled": sw.is_active(), "colors": colors});
        ui.change_lighting_file(|m| drop(m.insert("power".into(), v)));
    });
    for (i, (key, d, _)) in drops.iter().enumerate() {
        let (ui, drops, store) = (ui.clone(), drops.clone(), store.clone());
        let title = format!("Colour for {key}");
        d.connect_clicked(move |b| {
            let (ui, drops, store) = (ui.clone(), drops.clone(), store.clone());
            choose_colour(b, drops[i].2.get(), &title, move |c| {
                drops[i].2.set(c);
                paint(&drops[i].1, c);
                store(&ui);
            });
        });
    }
    let (me, save, r) = (ui.clone(), store, row.clone());
    on.connect_active_notify(move |s| {
        r.set_sensitive(s.is_active());
        if me.filling.get() {
            return;
        }
        save(&me);
        if s.is_active() {
            // the background service does the switching, so it has to run
            let start = |ctx: &clickwell_core::ctx::Ctx| {
                (units::running(ctx, Service::Daemon) == Running::No).then(|| units::set(ctx, Service::Daemon, true))
            };
            me.in_background(start, |ui, r| match r {
                Some(Ok(())) => ui.toast("Background mode is on, so the colour can follow the power profile"),
                Some(Err(e)) => ui.toast(&e),
                None => {}
            });
        }
    });
    let sec = b.clone();
    ui.on_news(move |ui, n| {
        if n == News::Hardware {
            let by_hand = ui.lit().is_some_and(|i| i.write_only);
            sec.set_visible(power::available(ui.ctx()) && !by_hand);
            let cfg = power::config(&clickwell_core::effects::load_light(ui.ctx()));
            for (key, d, c) in drops.iter() {
                c.set(cfg.color(key).and_then(parse_hex).unwrap_or_default());
                paint(d, c.get());
            }
            on.set_active(cfg.enabled);
            row.set_sensitive(cfg.enabled);
        }
    });
    b
}

pub fn build(ui: &Rc<Ui>, open_health: Rc<dyn Fn()>) -> gtk::Widget {
    let problem = column(0);
    problem.set_visible(false);
    let parts =
        [colour_section(ui), brightness_section(ui), effect_section(ui), wallpaper_section(ui), power_section(ui)];
    let body = column(0);
    parts.iter().for_each(|p| body.append(p));
    let p = page(&[problem.upcast_ref(), body.upcast_ref()]);
    ui.on_news(move |ui, n| {
        if n != News::Hardware {
            return;
        }
        clear(&problem);
        let lit = ui.lit();
        let writable = lit.as_ref().is_some_and(|i| i.writable);
        problem.set_visible(!writable);
        body.set_visible(lit.is_some());
        body.set_sensitive(writable);
        let hints = ui.hints.borrow().join("\n");
        let check: Option<Action> = Some(("Open the health check", open_health.clone()));
        let what = match (&lit, ui.hw.borrow().as_ref()) {
            (Some(_), _) if writable => return,
            (Some(_), _) => note(
                "No permission to change the light",
                "The udev rule that lets you control this mouse is missing. The health check can add it; \
                 unplug the mouse and plug it in again afterwards.",
                check,
            ),
            (None, Some(hw)) => note(
                "This mouse has no light to control",
                &format!("{} answers through {}, which offers no lighting for it.", hw.info.name, hw.info.provider),
                None,
            ),
            _ if ui.no_mouse() => {
                let me = ui.clone();
                note(
                    "No mouse found",
                    "Plug one in. The other pages keep working and apply to the next mouse.",
                    Some(("Look again", Rc::new(move || me.look()))),
                )
            }
            _ => {
                let t = "Clickwell, libratbag and OpenRGB don't know this mouse's lighting. \
                         The other pages work with every mouse.";
                note("No lighting support for this mouse", &format!("{t}\n{hints}"), check)
            }
        };
        problem.append(&what);
    });
    p.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_way_of_a_colour_is_said_as_it_is() {
        let say = |p: Progress| way(&p, false, false);
        for p in [Progress::Soon, Progress::Storing] {
            assert!(say(p.clone()).0.contains("stops") && say(p).1);
        }
        assert_eq!(say(Progress::Stored), ("Saved in the mouse.".into(), false));
        assert_eq!(say(Progress::Unknown), (String::new(), false));
        assert!(!say(Progress::Left).1 && way(&Progress::Left, false, true).1);
        assert!(say(Progress::Failed("odd".into())).0.contains("odd"));
        assert!(way(&Progress::Stored, true, true).0.contains("let go"));
    }
}
