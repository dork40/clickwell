//! Named sets of settings that switch with the app in focus, Gaming mode, background mode.

use crate::ui::{Later, News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::ctx::Ctx;
use clickwell_core::profiles::{Applier, GAMING, Profiles};
use clickwell_core::pyjson::{int, num, round, text};
use clickwell_core::units::{self, Running, Service};
use clickwell_core::{backends, windows};
use gtk::glib;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

struct Page {
    ui: Rc<Ui>,
    data: RefCell<Profiles>,
    list: gtk::Box,
    gaming: gtk::Switch,
    wait: Later,
}

impl Page {
    fn save(&self) {
        self.wait.cancel();
        if let Err(e) = self.data.borrow().save(self.ui.ctx()) {
            self.ui.toast(&format!("Couldn't save the profiles: {e}"));
        }
        self.ui.describe();
    }

    fn save_later(self: &Rc<Self>) {
        let me = self.clone();
        self.wait.after(300, move || me.save());
    }

    fn subtitle(&self, name: &str) -> String {
        let d = self.data.borrow();
        let c = d.classes(name);
        let apps = if c.is_empty() { "No apps".into() } else { c.join(", ") };
        if d.status(name) { format!("{apps} · on now") } else { apps }
    }

    fn rebuild(self: &Rc<Self>, open: Option<&str>) {
        clear(&self.list);
        let names: Vec<String> = self.data.borrow().list().keys().cloned().collect();
        if names.is_empty() {
            self.list.append(&dim("No profiles yet. Add one, or turn on Gaming mode."));
            return;
        }
        let l = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        for n in names {
            let r = self.row(&n);
            r.set_expanded(open == Some(&n));
            l.append(&r);
        }
        self.list.append(&l);
    }

    fn number(
        self: &Rc<Self>,
        of: &str,
        key: &'static str,
        title: &str,
        range: (f64, f64, f64),
        now: f64,
    ) -> gtk::Box {
        let scroll = key == "scroll";
        let show = move |v: f64| if scroll { format!("{v:.2}×") } else { format!("{v:+.2}") };
        let s = Slider::new(title, "", range, show);
        s.set(now);
        let (me, of) = (self.clone(), of.to_owned());
        s.changed(move |v| {
            me.data.borrow_mut().settings_mut(&of).insert(key.into(), round(v, 2).into());
            me.save_later();
        });
        inset(&s.row)
    }

    fn row(self: &Rc<Self>, of: &str) -> adw::ExpanderRow {
        let exp = adw::ExpanderRow::builder()
            .title(glib::markup_escape_text(of))
            .subtitle(glib::markup_escape_text(&self.subtitle(of)))
            .build();
        let now = self.data.borrow().settings(of);

        let rename = adw::EntryRow::builder().title("Name").text(of).show_apply_button(true).build();
        let (me, old) = (self.clone(), of.to_owned());
        rename.connect_apply(move |e| {
            let new = e.text().trim().to_owned();
            if new == old {
                return;
            }
            if me.data.borrow_mut().rename(&old, &new) {
                me.save();
                let me = me.clone();
                glib::idle_add_local_once(move || me.rebuild(Some(&new))); // not from inside the row
            } else {
                me.ui.toast(if new.is_empty() { "A profile needs a name" } else { "That name is taken" });
            }
        });
        exp.add_row(&rename);

        exp.add_row(&self.number(of, "speed", "Pointer speed", (-1.0, 1.0, 0.05), num(now.get("speed"), 0.0)));
        exp.add_row(&self.number(of, "scroll", "Scroll speed", (0.1, 3.0, 0.05), num(now.get("scroll"), 1.0)));
        let accel = adw::SwitchRow::builder().title("Acceleration").active(text(now.get("accel")) != "flat").build();
        let (me, name) = (self.clone(), of.to_owned());
        accel.connect_active_notify(move |s| {
            let v = if s.is_active() { "adaptive" } else { "flat" };
            me.data.borrow_mut().settings_mut(&name).insert("accel".into(), v.into());
            me.save_later();
        });
        exp.add_row(&accel);

        let dpi = adw::SpinRow::with_range(0.0, 26000.0, 50.0);
        dpi.set_title("DPI");
        dpi.set_subtitle("Only for mice found through libratbag. 0 leaves it alone.");
        dpi.set_value(int(now.get("dpi")) as f64);
        no_wheel(&dpi);
        let (me, name) = (self.clone(), of.to_owned());
        dpi.connect_value_notify(move |s| {
            let mut d = me.data.borrow_mut();
            let set = d.settings_mut(&name);
            match s.value() as i64 {
                0 => drop(set.shift_remove("dpi")),
                v => drop(set.insert("dpi".into(), v.into())),
            }
            drop(d);
            me.save_later();
        });
        exp.add_row(&dpi);

        let apps = adw::EntryRow::builder()
            .title("Apps, by window class, with commas")
            .text(self.data.borrow().classes(of).join(", "))
            .show_apply_button(true)
            .build();
        let (me, name, e) = (self.clone(), of.to_owned(), exp.downgrade());
        let put = Rc::new(move |classes: &str| {
            me.data.borrow_mut().set_classes(&name, classes.split(','));
            me.save();
            if let Some(e) = e.upgrade() {
                e.set_subtitle(&glib::markup_escape_text(&me.subtitle(&name)));
            }
        });
        let p = put.clone();
        apps.connect_apply(move |e| p(&e.text()));
        apps.add_suffix(&self.window_picker(&apps, put));
        exp.add_row(&apps);

        let delete = gtk::Button::builder()
            .label("Delete profile")
            .css_classes(["destructive-action"])
            .halign(gtk::Align::Start)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .build();
        let (me, name) = (self.clone(), of.to_owned());
        delete.connect_clicked(move |_| {
            me.data.borrow_mut().delete(&name);
            me.save();
            me.gaming.set_active(me.data.borrow().status(GAMING));
            let me = me.clone();
            glib::idle_add_local_once(move || me.rebuild(None));
        });
        exp.add_row(&delete);
        exp
    }

    /// Choose from the open windows.
    fn window_picker(self: &Rc<Self>, entry: &adw::EntryRow, put: Rc<dyn Fn(&str)>) -> gtk::MenuButton {
        let b = gtk::MenuButton::builder()
            .icon_name("view-list-symbolic")
            .tooltip_text("Pick an open window")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .sensitive(windows::kind(self.ui.ctx()).is_some())
            .build();
        name(&b, "Pick an open window");
        let (me, entry) = (self.clone(), entry.downgrade());
        b.set_create_popup_func(move |b| {
            let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
            let pop = gtk::Popover::new();
            let open = windows::running(me.ui.ctx());
            if open.is_empty() {
                list.append(&label("No open windows found", &["cw-dim"]));
            }
            for (class, title) in open {
                let r = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&class))
                    .subtitle(glib::markup_escape_text(&title.chars().take(60).collect::<String>()))
                    .activatable(true)
                    .build();
                let (entry, put, pop) = (entry.clone(), put.clone(), pop.downgrade());
                r.connect_activated(move |_| {
                    if let Some(e) = entry.upgrade() {
                        let all =
                            if e.text().trim().is_empty() { class.clone() } else { format!("{}, {class}", e.text()) };
                        put(&all);
                        e.set_text(&all);
                    }
                    if let Some(p) = pop.upgrade() {
                        p.popdown();
                    }
                });
                list.append(&r);
            }
            let sw = gtk::ScrolledWindow::builder()
                .child(&list)
                .propagate_natural_height(true)
                .max_content_height(360)
                .width_request(280)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            pop.set_child(Some(&sw));
            b.set_popover(Some(&pop));
        });
        b
    }
}

/// Our sliders inside a list get the list's margins and no line of their own.
fn inset(w: &gtk::Box) -> gtk::Box {
    w.remove_css_class("cw-row");
    w.set_margin_start(12);
    w.set_margin_end(12);
    w.set_margin_top(8);
    w.set_margin_bottom(4);
    w.clone()
}

pub fn build(ui: &Rc<Ui>) -> gtk::Widget {
    let list = column(0);
    let gaming = gtk::Switch::new();
    let p = Rc::new(Page {
        ui: ui.clone(),
        data: Profiles::load(ui.ctx()).into(),
        list: list.clone(),
        gaming: gaming.clone(),
        wait: Later::default(),
    });
    let can = windows::kind(ui.ctx()).is_some();
    let about = if can {
        "Settings that switch by themselves when an app has focus.".into()
    } else {
        windows::unsupported_note(ui.ctx())
    };

    let quick = section("Quick modes", "", None);
    let hint =
        format!("No acceleration, for steady aim. A panel button can run {} --toggle gaming.", clickwell_core::BIN);
    quick.append(&row("Gaming mode", &hint, &gaming));
    let back = gtk::Switch::new();
    let line_about = "Keeps switching profiles with this window closed, with a tray icon if your panel has a tray.";
    quick.append(&row("Run in the background", line_about, &back));
    let old = dim("The installed Clickwell is already doing this.");
    old.set_visible(false);
    quick.append(&old);

    let me = p.clone();
    gaming.connect_active_notify(move |s| {
        if me.ui.filling.get() {
            return;
        }
        me.wait.now();
        let mut d = Profiles::load(me.ui.ctx());
        if d.status(GAMING) == s.is_active() {
            return;
        }
        d.toggle(GAMING);
        me.data.replace(d);
        me.save();
        me.rebuild(None);
        // the background service sees the change by itself; otherwise apply it here
        let backend = me.ui.world.backend.clone();
        let apply = move |ctx: &Ctx| {
            if units::running(ctx, Service::Daemon) != Running::No {
                return Ok(());
            }
            let d = Profiles::load(ctx);
            Applier::new(Box::new(Shared(backend))).apply(ctx, d.choose(""), true, || None)
        };
        me.ui.in_background(apply, |ui, r| {
            if let Err(e) = r {
                ui.toast(&e);
            }
        });
    });
    let me = ui.clone();
    back.connect_active_notify(move |s| {
        if me.filling.get() {
            return;
        }
        let on = s.is_active();
        let (s, say) = (s.clone(), if on { "Running in the background" } else { "Background mode is off" });
        me.in_background(
            move |ctx| units::set(ctx, Service::Daemon, on),
            move |ui, r| match r {
                Ok(()) => ui.toast(say),
                Err(e) => {
                    ui.toast(&e);
                    ui.filling.set(true);
                    s.set_active(!on);
                    ui.filling.set(false);
                }
            },
        );
    });

    let new = gtk::Button::with_label("New profile");
    let profiles = section("Per app", &about, Some(new.upcast_ref()));
    profiles.append(&list);
    let me = p.clone();
    new.connect_clicked(move |_| {
        let fresh = json!({"speed": 0.0, "accel": "adaptive", "scroll": 1.0});
        let names = ["New profile".to_owned()].into_iter().chain((2..).map(|i| format!("New profile {i}")));
        for n in names {
            if me.data.borrow_mut().add(&n, fresh.clone()) {
                me.save();
                return me.rebuild(Some(&n));
            }
        }
    });
    p.rebuild(None);

    ui.on_news(move |ui, n| {
        if n != News::Page || ui.page.get() != "profiles" {
            return;
        }
        // a script or the tray may have changed them
        if !p.wait.waiting() {
            let d = Profiles::load(ui.ctx());
            if *p.data.borrow() != d {
                p.data.replace(d);
                p.rebuild(None);
            }
        }
        gaming.set_active(p.data.borrow().status(GAMING));
        let (back, old) = (back.clone(), old.clone());
        ui.in_background(
            |ctx| units::running(ctx, Service::Daemon),
            move |ui, r| {
                ui.filling.set(true);
                back.set_active(r == Running::Ours);
                ui.filling.set(false);
                old.set_visible(r == Running::Old);
            },
        );
    });
    page(&[quick.upcast_ref(), profiles.upcast_ref()]).upcast()
}

/// The window's desktop, lent to an [`Applier`].
struct Shared(std::sync::Arc<dyn backends::Backend>);

impl backends::Backend for Shared {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn mice(&self, ctx: &Ctx) -> Vec<String> {
        self.0.mice(ctx)
    }
    fn apply(&self, ctx: &Ctx, state: &clickwell_core::pyjson::Map) -> Result<(), String> {
        self.0.apply(ctx, state)
    }
}
