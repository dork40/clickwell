//! DPI levels and report rate of a mouse that takes them only all together and can't be read. Edits
//! stay here until "Save to mouse" sends the whole list once. That button is in a bar at the bottom of the
//! window, outside of what scrolls: on the Pointer page always, on the others while something is unsaved.

use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::devices::Tuning;
use clickwell_core::glorious::{DPI, MOST_LEVELS, RATES, defaults, parse_dpi};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, PartialEq)]
enum Way {
    Quiet,
    Sending,
    Sent,
    Failed(String),
}

struct Levels {
    ui: Rc<Ui>,
    section: gtk::Box,
    bar: gtk::Box,
    about: gtk::Label,
    rows: gtk::Box,
    add: gtk::Button,
    rate: gtk::DropDown,
    status: gtk::Label,
    undo: gtk::Button,
    save: gtk::Button,
    /// As shown.
    edit: RefCell<Tuning>,
    /// What was last sent; None: nothing was.
    sent: RefCell<Option<Tuning>>,
    way: RefCell<Way>,
    /// Levels whose field holds no DPI right now.
    odd: RefCell<Vec<usize>>,
    /// The widgets are being filled in.
    filling: Cell<bool>,
}

impl Levels {
    /// What "undo" goes back to.
    fn base(&self) -> Tuning {
        self.sent.borrow().clone().unwrap_or_else(defaults)
    }

    fn changed(&self) -> bool {
        *self.edit.borrow() != self.base()
    }

    fn change(self: &Rc<Self>, f: impl FnOnce(&mut Tuning)) {
        if self.filling.get() {
            return;
        }
        let before = self.edit.borrow().clone();
        f(&mut self.edit.borrow_mut());
        if before != *self.edit.borrow() && *self.way.borrow() != Way::Sending {
            self.way.replace(Way::Quiet);
        }
        self.tell();
    }

    /// The texts and buttons around the list.
    fn tell(&self) {
        let (way, changed, odd) = (self.way.borrow().clone(), self.changed(), !self.odd.borrow().is_empty());
        let (here, writable) =
            self.ui.hw.borrow().as_ref().map_or((false, false), |h| (h.info.caps.levels, h.info.writable));
        let new = self.sent.borrow().is_none();
        self.about.set_label(if !writable {
            "The udev rule that lets you control this mouse is missing. The health check in the menu can add it."
        } else if new {
            "These are the maker's defaults, not what is in your mouse: it can't be read. Saving replaces all its levels."
        } else {
            "This is what Clickwell last sent. The mouse can't be read."
        });
        let kept = if changed { " Your changes are still here." } else { "" };
        self.status.set_label(&match way {
            Way::Sending => "Sending…".into(),
            _ if odd => format!("A DPI is a number from {} to {}.", DPI.0, DPI.1),
            Way::Failed(ref e) => format!("Couldn't send it: {e}.{kept}"),
            _ if new => "DPI levels not saved to the mouse yet.".into(),
            _ if changed => "Unsaved DPI changes.".into(),
            Way::Sent => "Sent to mouse.".into(),
            Way::Quiet => "No unsaved changes.".into(),
        });
        self.section.set_sensitive(writable);
        let open = changed || odd || way != Way::Quiet || self.ui.page.get() == "pointer";
        self.bar.set_visible(here && writable && open);
        self.undo.set_visible(changed || odd);
        self.undo.set_sensitive(way != Way::Sending);
        self.save.set_sensitive(way != Way::Sending && !odd);
        self.add.set_sensitive(self.edit.borrow().levels.len() < MOST_LEVELS);
    }

    /// Show `edit`.
    fn fill(self: &Rc<Self>) {
        let before = self.filling.replace(true);
        clear(&self.rows);
        self.odd.borrow_mut().clear();
        let t = self.edit.borrow().clone();
        let mut first: Option<gtk::CheckButton> = None;
        for (i, l) in t.levels.iter().enumerate() {
            let n = i + 1;
            let r = line(6);
            r.add_css_class("cw-row");
            let on = gtk::CheckButton::builder().label(format!("Level {n}")).hexpand(true).build();
            match &first {
                Some(f) => on.set_group(Some(f)),
                None => first = Some(on.clone()),
            }
            on.set_active(i == t.active);
            on.set_tooltip_text(Some("On after saving"));
            let me = self.clone();
            on.connect_toggled(move |b| {
                if b.is_active() {
                    me.change(|t| t.active = i);
                }
            });

            let colour = drop_button(l.rgb, &format!("Colour of level {n}"));
            let me = self.clone();
            colour.connect_clicked(move |b| {
                let (me, b2) = (me.clone(), b.clone());
                let now = me.edit.borrow().levels.get(i).map_or((255, 255, 255), |l| l.rgb);
                choose_colour(b, now, &format!("Colour of level {n}"), move |c| {
                    paint(&b2, c);
                    me.change(|t| t.levels.iter_mut().skip(i).take(1).for_each(|l| l.rgb = c));
                });
            });

            let dpi = gtk::SpinButton::with_range(f64::from(DPI.0), f64::from(DPI.1), f64::from(DPI.2));
            dpi.set_snap_to_ticks(true);
            dpi.set_update_policy(gtk::SpinButtonUpdatePolicy::IfValid); // nonsense goes back to what it was
            dpi.set_width_chars(4);
            dpi.set_max_width_chars(5);
            dpi.add_css_class("cw-dpi");
            dpi.set_valign(gtk::Align::Center);
            dpi.set_value(f64::from(l.dpi));
            name(&dpi, &format!("DPI of level {n}"));
            no_wheel(&dpi);
            let me = self.clone();
            dpi.connect_changed(move |s| {
                if me.filling.get() {
                    return;
                }
                let typed = parse_dpi(&s.text());
                me.odd.borrow_mut().retain(|o| *o != i);
                if typed.is_none() {
                    me.odd.borrow_mut().push(i);
                }
                me.change(|t| {
                    if let Some(d) = typed {
                        t.levels[i].dpi = d;
                    }
                });
            });

            let gone = gtk::Button::builder().icon_name("user-trash-symbolic").valign(gtk::Align::Center).build();
            gone.add_css_class("flat");
            gone.set_tooltip_text(Some("Remove this level"));
            name(&gone, &format!("Remove level {n}"));
            gone.set_sensitive(t.levels.len() > 1);
            let me = self.clone();
            gone.connect_clicked(move |_| {
                me.change(|t| {
                    t.remove(i);
                });
                me.refill_later();
            });
            r.append(&on);
            r.append(&colour);
            r.append(&dpi);
            r.append(&gone);
            self.rows.append(&r);
        }
        self.rate.set_selected(RATES.iter().position(|r| *r == t.rate).unwrap_or(3) as u32);
        self.filling.set(before);
        self.tell();
    }

    /// Not from inside a signal of a row that is about to go.
    fn refill_later(self: &Rc<Self>) {
        let me = self.clone();
        gtk::glib::idle_add_local_once(move || me.fill());
    }

    fn send(self: &Rc<Self>) {
        if *self.way.borrow() == Way::Sending || !self.odd.borrow().is_empty() {
            return;
        }
        self.way.replace(Way::Sending);
        self.tell();
        let (t, me) = (self.edit.borrow().clone(), self.clone());
        let new = t.clone();
        self.ui.ask_hardware(
            move |d| d.set_tuning(&t),
            move |_, r| {
                me.way.replace(match r {
                    Ok(()) => {
                        me.sent.replace(Some(new));
                        Way::Sent
                    }
                    Err(e) => Way::Failed(e),
                });
                me.tell();
            },
        );
    }
}

/// The section for the Pointer page and the bar for the bottom of the window.
pub fn build(ui: &Rc<Ui>) -> (gtk::Box, gtk::Box) {
    let section = section("DPI levels", "", None);
    section.set_visible(false);
    let about = dim("");
    about.set_margin_bottom(12);
    section.append(&about);
    let rows = column(0);
    section.append(&rows);
    let add = gtk::Button::builder().label("Add a level").halign(gtk::Align::Start).margin_top(4).build();
    section.append(&add);
    let hint = dim("The marked level is on after saving. The DPI buttons on the mouse can switch it later; \
                    Clickwell doesn't see that. Saving also sets lift-off to 1 mm and debounce to 10 ms.");
    hint.set_margin_top(10);
    hint.set_margin_bottom(12);
    section.append(&hint);
    let names = RATES.map(|r| format!("{r} Hz"));
    let rate = gtk::DropDown::from_strings(&names.each_ref().map(String::as_str));
    no_wheel(&rate);
    section.append(&row("Report rate", "How often the mouse tells the computer where it is.", &rate));

    let status = label("", &["cw-small"]);
    status.set_hexpand(true);
    status.set_accessible_role(gtk::AccessibleRole::Status);
    let undo = gtk::Button::with_label("Undo changes");
    let save = gtk::Button::builder().label("Save to mouse").css_classes(["suggested-action"]).build();
    let act = line(8);
    act.set_halign(gtk::Align::End);
    act.set_valign(gtk::Align::Center);
    act.append(&undo);
    act.append(&save);
    let bar = line(8);
    bar.add_css_class("cw-bar");
    bar.set_visible(false);
    bar.append(&status);
    bar.append(&act);

    let me = Rc::new(Levels {
        ui: ui.clone(),
        section: section.clone(),
        bar: bar.clone(),
        about,
        rows,
        add,
        rate,
        status,
        undo,
        save,
        edit: RefCell::new(defaults()),
        sent: RefCell::default(),
        way: RefCell::new(Way::Quiet),
        odd: RefCell::default(),
        filling: Cell::default(),
    });
    let m = me.clone();
    me.add.connect_clicked(move |_| {
        m.change(|t| {
            t.add();
        });
        m.refill_later();
    });
    let m = me.clone();
    me.rate.connect_selected_notify(move |d| {
        m.change(|t| t.rate = RATES.get(d.selected() as usize).copied().unwrap_or(1000));
    });
    let m = me.clone();
    me.undo.connect_clicked(move |_| {
        let base = m.base();
        m.change(|t| *t = base);
        m.way.replace(Way::Quiet);
        m.refill_later();
    });
    let m = me.clone();
    me.save.connect_clicked(move |_| m.send());

    ui.on_news(move |ui, n| {
        if n == News::Page {
            me.way.replace_with(|w| if *w == Way::Sent { Way::Quiet } else { w.clone() }); // has been read
            me.tell();
        }
        if n != News::Hardware {
            return;
        }
        me.tell();
        let here = ui.hw.borrow().as_ref().is_some_and(|h| h.info.caps.levels);
        me.section.set_visible(here);
        if here {
            let me = me.clone();
            ui.ask_hardware(
                |d| d.tuning(),
                move |_, sent| {
                    let edited = me.changed(); // looking for mice again doesn't throw edits away
                    me.sent.replace(sent);
                    if !edited {
                        me.edit.replace(me.base());
                    }
                    me.fill();
                },
            );
        }
    });
    (section, bar)
}
