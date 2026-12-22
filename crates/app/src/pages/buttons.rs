//! What each button does: left-handed, software remaps for any mouse, and buttons stored in the
//! mouse itself.

use super::pointer::toggle;
use crate::ui::{News, Ui};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::devices::ratbag::{action_label, button_actions};
use clickwell_core::pyjson::{Map, text};
use clickwell_core::remap::{self, BUTTONS, TYPES};
use clickwell_core::{polling, settings};
use gtk::glib;
use serde_json::json;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn remaps(ui: &Ui) -> Map {
    remap::of(settings::entry(&ui.state.borrow(), &ui.dev.borrow()))
}

/// Save one button's action; None makes it normal again.
fn store(ui: &Rc<Ui>, button: &str, action: Option<Map>) {
    let mut all = remaps(ui);
    match action {
        Some(a) => drop(all.insert(button.into(), a.into())),
        None => drop(all.shift_remove(button)),
    }
    ui.set("remap", (!all.is_empty()).then(|| all.into()));
    ui.tell(News::Settings);
}

/// The dialog for one button.
pub fn edit(ui: &Rc<Ui>, button: &'static str) {
    let label_of = remap::button_label(button);
    let now = remaps(ui).get(button).and_then(|a| a.as_object().cloned());
    let d = adw::AlertDialog::new(Some(&format!("{label_of} button")), None);
    d.add_css_class("cw-window");
    let b = column(10);
    let names: Vec<_> = ["Normal"].into_iter().chain(TYPES.iter().map(|t| t.1)).collect();
    let kind = gtk::DropDown::from_strings(&names);
    name(&kind, "What the button does");
    let at = now.as_ref().and_then(|a| TYPES.iter().position(|t| t.0 == text(a.get("type"))));
    kind.set_selected(at.map_or(0, |i| i as u32 + 1));
    let target = gtk::DropDown::from_strings(&BUTTONS.map(|b| b.1));
    name(&target, "Which button");
    let to = now.as_ref().and_then(|a| BUTTONS.iter().position(|b| b.0 == text(a.get("code"))));
    target.set_selected(to.unwrap_or(2) as u32);
    let entry = gtk::Entry::new();
    let old = now.as_ref().and_then(|a| ["keys", "text", "cmd"].iter().find_map(|k| a.get(*k)?.as_str()));
    entry.set_text(old.unwrap_or(""));
    let hint = dim("");
    [kind.upcast_ref::<gtk::Widget>(), target.upcast_ref(), entry.upcast_ref(), hint.upcast_ref()]
        .into_iter()
        .for_each(|w| b.append(w));
    d.set_extra_child(Some(&b));

    let (t, e) = (target.clone(), entry.clone());
    let sync = move |k: &gtk::DropDown| {
        let kind = (k.selected() as usize).checked_sub(1).map(|i| TYPES[i].0);
        t.set_visible(kind == Some("button"));
        let (example, about) = match kind {
            Some("key") => ("ctrl+c", "A key or shortcut, like ctrl+c, super+tab, volup or F5. Held while you hold."),
            Some("macro") => (
                "Hello{enter}",
                "Typed when pressed. {enter} and {ctrl+v} press keys, {wait 200} waits 200 ms, {{ types a brace. \
                 US key layout.",
            ),
            Some("command") => ("notify-send hi", "A shell command, run in the background as you."),
            Some("button") => ("", "Acts as this button instead."),
            Some(_) => ("", "The button does nothing."),
            None => ("", "The button does what it always did."),
        };
        e.set_visible(!example.is_empty());
        e.set_placeholder_text(Some(example));
        name(&e, about);
        hint.set_label(about);
    };
    sync(&kind);
    kind.connect_selected_notify(sync);

    d.add_responses(&[("cancel", "Cancel"), ("ok", "Save")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    entry.set_activates_default(true);
    let me = ui.clone();
    d.connect_response(Some("ok"), move |_, _| {
        let Some(i) = (kind.selected() as usize).checked_sub(1) else {
            return store(&me, button, None);
        };
        let t = TYPES[i].0;
        let v = match t {
            "button" => json!({"type": t, "code": BUTTONS[target.selected() as usize].0}),
            "key" => json!({"type": t, "keys": entry.text().as_str()}),
            "macro" => json!({"type": t, "text": entry.text().as_str()}),
            "command" => json!({"type": t, "cmd": entry.text().as_str()}),
            _ => json!({"type": t}),
        };
        let a = v.as_object().cloned().unwrap_or_default();
        if button == "BTN_LEFT" && ["disabled", "macro", "command"].contains(&t) {
            return me.toast("The left button can only become another button or key");
        }
        match remap::compile(&a) {
            Ok(_) => store(&me, button, Some(a)),
            Err(e) => me.toast(&format!("Not saved: {e}")),
        }
    });
    d.present(Some(&ui.window));
}

/// "Press the button you want to change."
fn capture(ui: &Rc<Ui>) {
    let d = adw::AlertDialog::new(
        Some("Press the button"),
        Some("Press the mouse button you want to change, any but the left one."),
    );
    d.add_css_class("cw-window");
    d.add_response("cancel", "Cancel");
    d.set_close_response("cancel");
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    d.connect_response(None, move |_, _| s.store(true, Ordering::Relaxed));
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(polling::capture_button(Duration::from_secs(30), &stop));
    });
    let (me, dialog) = (ui.clone(), d.clone());
    glib::spawn_future_local(async move {
        let got = rx.recv().await.ok().flatten();
        dialog.force_close();
        if let Some(b) = got {
            edit(&me, b);
        }
    });
    d.present(Some(&ui.window));
}

fn software(ui: &Rc<Ui>) -> gtk::Box {
    let press = gtk::Button::with_label("Press a button…");
    let me = ui.clone();
    press.connect_clicked(move |_| capture(&me));
    let about = "Works with any mouse while Clickwell's small background service runs.";
    let sec = section("What the buttons do", about, Some(press.upcast_ref()));
    for (i, (code, title)) in BUTTONS.into_iter().enumerate() {
        let does = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).xalign(1.0).hexpand(true).build();
        let l = line(14);
        l.append(&gtk::Label::new(Some(title)));
        l.append(&does);
        let b = gtk::Button::builder().css_classes(["cw-button-row"]).child(&l).build();
        let me = ui.clone();
        b.connect_clicked(move |_| edit(&me, code));
        sec.append(&b);
        ui.on_news(move |ui, n| {
            if n != News::Settings {
                return;
            }
            let all = remaps(ui);
            let a = all.get(code).and_then(|a| a.as_object());
            let t = a.map_or("Normal".into(), remap::describe);
            does.set_label(&t);
            does.set_css_classes(&[if a.is_some() { "cw-does" } else { "cw-dim" }]);
            name(&b, &format!("{title} button: {t}. Change"));
            // the last three are rare: shown once they do something
            b.set_visible(i < 5 || a.is_some());
        });
    }
    sec
}

fn stored(ui: &Rc<Ui>) -> gtk::Box {
    let sec = section("Stored in the mouse", "These work on any computer, without Clickwell running.", None);
    let rows = column(0);
    sec.append(&rows);
    sec.set_visible(false);
    let me = sec.clone();
    ui.on_news(move |ui, n| {
        if n != News::Hardware {
            return;
        }
        clear(&rows);
        let has = ui.hw.borrow().as_ref().is_some_and(|h| h.info.caps.buttons);
        me.set_visible(has);
        let rows = rows.clone();
        if has {
            ui.ask_hardware(
                |d| d.buttons(),
                move |ui, all| {
                    clear(&rows);
                    for (index, now) in all {
                        let mut acts = button_actions();
                        if !acts.iter().any(|a| a.0 == now) {
                            acts.insert(0, (now.clone(), action_label(&now))); // made elsewhere: keep it
                        }
                        let names: Vec<_> = acts.iter().map(|a| a.1.as_str()).collect();
                        let d = gtk::DropDown::from_strings(&names);
                        d.set_selected(acts.iter().position(|a| a.0 == now).unwrap_or(0) as u32);
                        let ui = ui.clone();
                        d.connect_selected_notify(move |d| {
                            let key = acts[d.selected() as usize].0.clone();
                            ui.with_hardware("change the button", move |_, m| m.set_button(index, &key));
                        });
                        rows.append(&row(&format!("Button {}", index + 1), "", &d));
                    }
                },
            );
        }
    });
    sec
}

pub fn build(ui: &Rc<Ui>) -> gtk::Widget {
    let hand = section("Hand", ui.world.backend.note(), None);
    hand.append(&toggle(ui, "left_handed", "Left-handed", "Swap the left and right buttons."));
    let both = "Press left and right together for a middle click.";
    hand.append(&toggle(ui, "middle_emu", "Middle click with two buttons", both));
    hand.set_visible(ui.world.backend.name() != "none");
    let (soft, hard) = (software(ui), stored(ui));
    let me = ui.clone();
    ui.mouse.on_part(move |p| {
        if me.page.get() == "buttons" {
            edit(&me, p);
        }
    });
    page(&[soft.upcast_ref(), hand.upcast_ref(), hard.upcast_ref()]).upcast()
}
