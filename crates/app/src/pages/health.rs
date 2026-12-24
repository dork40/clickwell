//! What is missing on this system, each with a button that fixes it after a password prompt.

use crate::ui::Ui;
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::health::{self, Check};
use std::rc::Rc;

fn fill(ui: &Rc<Ui>, body: &gtk::Box, checks: Vec<Check>) {
    clear(body);
    for c in checks {
        let state = if c.ok {
            "OK"
        } else if c.optional {
            "Optional"
        } else {
            "Missing"
        };
        let end = line(12);
        end.append(&label(state, &[if c.ok || c.optional { "cw-dim" } else { "cw-warn" }]));
        let title = c.title;
        let detail = c.detail.clone();
        let mut hint = detail;
        if !c.fix.is_empty() {
            let fix = gtk::Button::with_label("Fix");
            fix.set_tooltip_text(Some(&format!("Runs, after asking for your password:\n{}", c.command())));
            if ui.ctx().host.which("pkexec").is_none() {
                hint = format!("{hint}\npkexec is missing, so run it yourself: sudo {}", c.command());
                fix.set_sensitive(false);
            }
            let (me, b) = (ui.clone(), body.clone());
            fix.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                btn.set_label("Working…");
                let (c, all, b) = (c.clone(), me.world.checks.clone(), b.clone());
                me.in_background(
                    move |ctx| (health::fix(ctx, &c), all(ctx)),
                    move |ui, (r, checks)| {
                        ui.toast(&r.unwrap_or_else(|e| e));
                        fill(ui, &b, checks);
                        ui.look();
                    },
                );
            });
            end.append(&fix);
            let r = row(title, &hint, &end);
            name(&fix, &format!("Fix {title}"));
            body.append(&r);
        } else {
            body.append(&row(title, &hint, &end));
        }
    }
}

fn show(ui: &Rc<Ui>, checks: Option<Vec<Check>>) {
    let body = column(0);
    body.append(&dim("Checking…"));
    let intro = dim("Everything here is optional unless it says Missing. Fixes ask for your password first.");
    intro.set_margin_bottom(12);
    let p = page(&[intro.upcast_ref(), body.upcast_ref()]);
    let view = adw::ToolbarView::builder().content(&p).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let d = adw::Dialog::builder().title("Health check").content_width(560).content_height(560).child(&view).build();
    d.add_css_class("cw-window");
    d.present(Some(&ui.window));
    match checks {
        Some(c) => fill(ui, &body, c),
        None => {
            let all = ui.world.checks.clone();
            ui.in_background(move |ctx| all(ctx), move |ui, c| fill(ui, &body, c));
        }
    }
}

pub fn open(ui: &Rc<Ui>) {
    show(ui, None);
}

/// Once, on the first start, if something is missing.
pub fn first_run(ui: &Rc<Ui>) {
    if ui.ctx().dir().join("health-seen").exists() {
        return;
    }
    let all = ui.world.checks.clone();
    ui.in_background(
        move |ctx| {
            let c = all(ctx);
            health::first_run(ctx, &c).then_some(c)
        },
        |ui, c| {
            if c.is_some() {
                show(ui, c);
            }
        },
    );
}
