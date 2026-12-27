//! The window: the mouse and what it is doing on the left, the pages on the right. In a narrow
//! window the mouse moves to the top.

use crate::pages::{self, health};
use crate::ui::{News, Ui, World};
use crate::widgets::*;
use adw::prelude::*;
use clickwell_core::settings::ALL;
use clickwell_core::{battery, transfer};
use gtk::{gdk, gio, glib};
use std::rc::Rc;
use std::time::Duration;

pub const PAGES: [(&str, &str); 6] = [
    ("light", "Light"),
    ("pointer", "Pointer"),
    ("buttons", "Buttons"),
    ("clicks", "Clicks"),
    ("profiles", "Profiles"),
    ("tools", "Tools"),
];

fn style(display: &gdk::Display) {
    // battery icons that some icon themes lack
    if gio::resources_register_include!("icons.gresource").is_ok() {
        gtk::IconTheme::for_display(display).add_resource_path("/clickwell/icons");
    }
    // above the user's own theme file, which would otherwise repaint half of the window
    let top = gtk::STYLE_PROVIDER_PRIORITY_USER + 1;
    let css = gtk::CssProvider::new();
    let m = adw::StyleManager::for_display(display);
    let fill = {
        let css = css.clone();
        move |m: &adw::StyleManager| {
            let p = if m.is_dark() { include_str!("palette-dark.css") } else { include_str!("palette-light.css") };
            css.load_from_string(&format!("{p}\n{}", include_str!("style.css")));
        }
    };
    fill(&m);
    m.connect_dark_notify(fill);
    gtk::style_context_add_provider_for_display(display, &css, top);
}

/// "logitech-g502-hero" as a person would write it.
pub fn pretty(name: &str) -> String {
    if name == ALL {
        return "All mice".into();
    }
    if name.contains(' ') || name.chars().any(char::is_uppercase) {
        return name.into();
    }
    let word = |w: &str| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
    };
    name.split(['-', '_']).filter(|w| !w.is_empty()).map(word).collect::<Vec<_>>().join(" ")
}

/// Which mouse the settings are for, and which device the light and DPI belong to.
fn picker(ui: &Rc<Ui>) -> gtk::Widget {
    let title = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).build();
    let b = gtk::MenuButton::builder().child(&title).always_show_arrow(true).css_classes(["cw-name", "flat"]).build();
    b.set_halign(gtk::Align::Center);
    let pop = gtk::Popover::new();
    let list = column(2);
    pop.set_child(Some(&list));
    b.set_popover(Some(&pop));
    let btn = b.clone();
    ui.on_news(move |ui, n| {
        if !matches!(n, News::Settings | News::Hardware) {
            return;
        }
        clear(&list);
        let now = ui.dev.borrow().clone();
        let hw = ui.hw.borrow().as_ref().map(|h| h.info.clone());
        let t = match &hw {
            Some(h) if now == ALL => h.name.clone(),
            _ => pretty(&now),
        };
        title.set_label(&t);
        btn.set_tooltip_text(Some("Choose a mouse"));
        name(&btn, &format!("{t}. Choose a mouse"));
        let item = |text: &str, on: bool| {
            let l = line(10);
            let mark = gtk::Image::from_icon_name("object-select-symbolic");
            mark.set_opacity(if on { 1.0 } else { 0.0 });
            l.append(&mark);
            l.append(&gtk::Label::new(Some(text)));
            let b = gtk::Button::builder().child(&l).css_classes(["flat"]).build();
            name(&b, &if on { format!("{text}, chosen") } else { text.to_owned() });
            b
        };
        list.append(&dim("Settings for"));
        for m in [ALL.to_owned()].into_iter().chain(ui.mice.borrow().iter().cloned()) {
            let i = item(&pretty(&m), m == now);
            let (ui, pop) = (ui.clone(), pop.downgrade());
            i.connect_clicked(move |_| {
                if let Some(p) = pop.upgrade() {
                    p.popdown();
                }
                let (ui, m) = (ui.clone(), m.clone());
                glib::idle_add_local_once(move || ui.pick_mouse(&m)); // rebuilds this list
            });
            list.append(&i);
        }
        if ui.hardware.borrow().len() > 1 {
            let l = dim("Light and DPI of");
            l.set_margin_top(8);
            list.append(&l);
            for h in ui.hardware.borrow().iter() {
                let i = item(&h.info.name, Some(&h.info.id) == hw.as_ref().map(|x| &x.id));
                let (ui, h, pop) = (ui.clone(), h.clone(), pop.downgrade());
                i.connect_clicked(move |_| {
                    if let Some(p) = pop.upgrade() {
                        p.popdown();
                    }
                    let (ui, h) = (ui.clone(), h.clone());
                    glib::idle_add_local_once(move || ui.pick_hardware(Some(h)));
                });
                list.append(&i);
            }
        }
    });
    b.upcast()
}

/// Charge of the shown mouse, asked for once a minute while the window can be seen.
fn charge(ui: &Rc<Ui>) -> gtk::Box {
    let l = line(6);
    l.set_halign(gtk::Align::Center);
    l.set_visible(false);
    let (icon, text) = (gtk::Image::new(), gtk::Label::builder().css_classes(["cw-small"]).build());
    l.append(&icon);
    l.append(&text);
    let look = {
        let l = l.clone();
        move |ui: &Rc<Ui>| {
            let (get, l, icon, text) = (ui.world.batteries.clone(), l.clone(), icon.clone(), text.clone());
            ui.in_background(
                move |ctx| get(ctx),
                move |ui, all| {
                    let hw = ui.hw.borrow().as_ref().map(|h| h.info.name.clone()).unwrap_or_default();
                    let own = battery::matching(&all, &hw);
                    let b = own.or_else(|| if hw.is_empty() { all.iter().find(|b| b.kind == "mouse") } else { None });
                    l.set_visible(b.is_some());
                    let Some(b) = b else { return };
                    icon.set_icon_name(Some(&b.icon()));
                    let state = if b.level == "charging" { ", charging" } else { "" };
                    text.set_label(&format!("{} %{state}", b.percent));
                    let low = ["low", "critical"].contains(&b.level);
                    l.set_css_classes(if low { &["cw-warn"] } else { &["cw-dim"] });
                },
            );
        }
    };
    let ask = look.clone();
    ui.on_news(move |ui, n| {
        if n == News::Hardware {
            ask(ui);
        }
    });
    let me = Rc::downgrade(ui);
    glib::timeout_add_seconds_local(60, move || {
        let Some(ui) = me.upgrade() else { return glib::ControlFlow::Break };
        if ui.window.is_mapped() && !ui.window.is_suspended() {
            look(&ui);
        }
        glib::ControlFlow::Continue
    });
    l
}

fn tabs(ui: &Rc<Ui>, stack: &gtk::Stack) -> gtk::Widget {
    let bar = line(0);
    bar.add_css_class("cw-tabs");
    bar.set_halign(gtk::Align::Center);
    bar.set_accessible_role(gtk::AccessibleRole::TabList);
    let mut first: Option<gtk::ToggleButton> = None;
    let mut all = vec![];
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&bar)
        .build();
    for (key, title) in PAGES {
        let t = gtk::ToggleButton::builder().label(title).accessible_role(gtk::AccessibleRole::Tab).build();
        match &first {
            Some(f) => t.set_group(Some(f)),
            None => first = Some(t.clone()),
        }
        let (me, stack, sw) = (ui.clone(), stack.clone(), scroller.downgrade());
        t.connect_toggled(move |t| {
            if !t.is_active() {
                return;
            }
            stack.set_visible_child_name(key);
            me.show_page(key);
            // keep the chosen word in view when the window is narrow
            if let (Some(sw), Some(b)) = (sw.upgrade(), t.parent().and_then(|p| t.compute_bounds(&p))) {
                let adj = sw.hadjustment();
                adj.set_value(f64::from(b.x() + b.width() / 2.0) - adj.page_size() / 2.0);
            }
        });
        bar.append(&t);
        all.push(t);
    }
    let sc = gtk::ShortcutController::new();
    sc.set_scope(gtk::ShortcutScope::Global);
    for (i, t) in all.iter().enumerate() {
        let t = t.clone();
        let go = gtk::CallbackAction::new(move |_, _| {
            t.set_active(true);
            glib::Propagation::Stop
        });
        sc.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(&format!("<Alt>{}", i + 1)), Some(go)));
    }
    ui.window.add_controller(sc);
    let start = all[0].clone();
    start.set_active(true);
    scroller.upcast()
}

fn files() -> gio::ListStore {
    let f = gtk::FileFilter::new();
    f.set_name(Some("Clickwell settings"));
    f.add_pattern("*.json");
    let l = gio::ListStore::new::<gtk::FileFilter>();
    l.append(&f);
    l
}

fn export(ui: &Rc<Ui>) {
    let d = gtk::FileDialog::builder().title("Export settings").initial_name("mouse.clickwell.json").build();
    let me = ui.clone();
    d.save(Some(&ui.window), gio::Cancellable::NONE, move |r| {
        if let Some(p) = r.ok().and_then(|f| f.path()) {
            match transfer::export_file(me.ctx(), &p) {
                Ok(_) => me.toast("Settings exported"),
                Err(e) => me.toast(&format!("Couldn't export: {e}")),
            }
        }
    });
}

fn import(ui: &Rc<Ui>) {
    let d = gtk::FileDialog::builder().title("Import settings").filters(&files()).build();
    let me = ui.clone();
    d.open(Some(&ui.window), gio::Cancellable::NONE, move |r| {
        let Some(p) = r.ok().and_then(|f| f.path()) else { return };
        match transfer::load_file(&p) {
            Ok(files) => ask_import(&me, files),
            Err(e) => me.toast(&format!("Couldn't import: {e}")),
        }
    });
}

pub fn ask_import(ui: &Rc<Ui>, files: clickwell_core::pyjson::Map) {
    let text = format!("{}.\n\nThe file's settings win; everything else stays as it is.", transfer::summary(&files));
    let d = adw::AlertDialog::new(Some("Import these settings?"), Some(&text));
    d.add_css_class("cw-window");
    d.add_responses(&[("cancel", "Cancel"), ("ok", "Import")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    let me = ui.clone();
    d.connect_response(Some("ok"), move |_, _| {
        if let Err(e) = transfer::import_files(me.ctx(), &files) {
            return me.toast(&format!("Couldn't import: {e}"));
        }
        me.reload();
        me.in_background(transfer::apply_now, |ui, r| {
            ui.toast(&r.err().unwrap_or_else(|| "Settings imported".into()))
        });
    });
    d.present(Some(&ui.window));
}

fn reset(ui: &Rc<Ui>) {
    let all = *ui.dev.borrow() == ALL;
    let what = if all { "All mice" } else { &pretty(&ui.dev.borrow()) };
    let text = if all {
        "Speed, scrolling, buttons and click settings for all mice go back to the defaults."
    } else {
        "This mouse forgets its own settings and uses those for all mice."
    };
    let d = adw::AlertDialog::new(Some(&format!("Reset “{what}”?")), Some(text));
    d.add_css_class("cw-window");
    d.add_responses(&[("cancel", "Cancel"), ("ok", "Reset")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    d.set_close_response("cancel");
    let me = ui.clone();
    d.connect_response(Some("ok"), move |_, _| me.reset());
    d.present(Some(&ui.window));
}

fn about(ui: &Rc<Ui>) {
    let d = adw::AboutDialog::builder()
        .application_name("Clickwell")
        .application_icon(clickwell_core::app_id())
        .developer_name("dork40")
        .version(clickwell_core::VERSION)
        .website("https://github.com/dork40/clickwell")
        .issue_url("https://github.com/dork40/clickwell/issues")
        .license_type(gtk::License::MitX11)
        .build();
    d.add_css_class("cw-window");
    d.present(Some(&ui.window));
}

fn menu(ui: &Rc<Ui>) -> gtk::MenuButton {
    type Do = fn(&Rc<Ui>);
    let acts: [(&str, &str, Do); 6] = [
        ("look", "Look for mice again", |ui| ui.look()),
        ("health", "Health check", |ui| health::open(ui)),
        ("export", "Export settings…", export),
        ("import", "Import settings…", import),
        ("reset", "Reset this mouse…", reset),
        ("about", "About Clickwell", about),
    ];
    let m = gio::Menu::new();
    for chunk in acts.chunks(2) {
        let part = gio::Menu::new();
        for (key, title, f) in chunk {
            let a = gio::SimpleAction::new(key, None);
            let (me, f) = (ui.clone(), *f);
            a.connect_activate(move |_, _| f(&me));
            ui.window.add_action(&a);
            part.append(Some(title), Some(&format!("win.{key}")));
        }
        m.append_section(None, &part);
    }
    let b = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&m)
        .primary(true)
        .tooltip_text("Menu")
        .build();
    name(&b, "Menu");
    b
}

/// Build the window; the caller presents it.
pub fn build(app: &adw::Application, world: World) -> Rc<Ui> {
    let ui = Ui::new(app, world);
    let w = ui.window.clone();
    style(&WidgetExt::display(&w));
    w.set_default_size(980, 720);
    w.set_size_request(340, 420);
    w.add_css_class("cw-window");
    w.add_css_class("wide");

    ui.caption.set_wrap(true);
    ui.caption.set_justify(gtk::Justification::Center);
    ui.caption.add_css_class("cw-dim");
    ui.mouse.set_vexpand(true);
    ui.mouse.set_hexpand(true);
    let stage = column(8);
    stage.add_css_class("cw-stage");
    stage.set_size_request(360, -1);
    stage.append(&picker(&ui));
    stage.append(&charge(&ui));
    stage.append(&ui.mouse);
    stage.append(&ui.caption);

    let me = ui.clone();
    let open_health: Rc<dyn Fn()> = Rc::new(move || health::open(&me));
    let stack = gtk::Stack::builder().vexpand(true).hexpand(true).hhomogeneous(false).build();
    let (pointer, bar) = pages::pointer::build(&ui);
    for (key, _) in PAGES {
        let p = match key {
            "light" => pages::light::build(&ui, open_health.clone()),
            "pointer" => pointer.clone(),
            "buttons" => pages::buttons::build(&ui),
            "clicks" => pages::clicks::build(&ui),
            "profiles" => pages::profiles::build(&ui),
            _ => pages::tools::build(&ui),
        };
        stack.add_named(&p, Some(key));
    }
    let right = column(0);
    right.append(&tabs(&ui, &stack));
    right.append(&stack);

    let split = line(0);
    split.append(&stage);
    split.append(&right);
    stage.set_hexpand(false);

    let head = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Clickwell", "")).build();
    head.pack_end(&menu(&ui));
    ui.toasts.set_child(Some(&split)); // messages stay above the bar
    let view = adw::ToolbarView::builder().content(&ui.toasts).build();
    view.add_top_bar(&head);
    view.add_bottom_bar(&bar);
    w.set_content(Some(&view));

    // narrow windows: the mouse on top; low ones: a small one without its caption; slim ones: the text
    // of the bar above its buttons
    let place = {
        let (win, split, mouse, caption) = (w.clone(), split.clone(), ui.mouse.clone(), ui.caption.clone());
        Rc::new(move |narrow: bool, low: bool, slim: bool| {
            bar.set_orientation(if slim { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            split.set_orientation(if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            stage.set_size_request(if narrow { -1 } else { 360 }, -1);
            stage.set_spacing(if narrow { 2 } else { 8 });
            mouse.set_vexpand(!narrow);
            mouse.set_size_request(-1, if low { 84 } else { 170 });
            caption.set_visible(!low);
            if narrow { win.remove_css_class("wide") } else { win.add_css_class("wide") }
        })
    };
    // the last one that fits counts
    for (when, low, slim) in [
        ("max-width: 760px", false, false),
        ("max-width: 760px and max-height: 560px", true, false),
        ("max-width: 480px", false, true),
        ("max-width: 480px and max-height: 560px", true, true),
    ] {
        let c = adw::BreakpointCondition::parse(when).expect("a valid condition");
        let b = adw::Breakpoint::new(c);
        let p = place.clone();
        b.connect_apply(move |_| p(true, low, slim));
        let p = place.clone();
        b.connect_unapply(move |_| p(false, false, false));
        w.add_breakpoint(b);
    }

    // sees every press and release, also those a slider keeps to itself
    let buttons = gtk::EventControllerLegacy::new();
    buttons.set_propagation_phase(gtk::PropagationPhase::Capture);
    let me = Rc::downgrade(&ui);
    buttons.connect_event(move |_, e| {
        use gdk::EventType::*;
        use gdk::ModifierType as M;
        let held = M::BUTTON1_MASK | M::BUTTON2_MASK | M::BUTTON3_MASK | M::BUTTON4_MASK | M::BUTTON5_MASK;
        if let Some(ui) = me.upgrade() {
            match e.event_type() {
                ButtonPress | TouchBegin => ui.pressed.set(Some(std::time::Instant::now())),
                ButtonRelease | TouchEnd | TouchCancel => ui.pressed.set(None),
                // moving with no button down: its release went somewhere else
                MotionNotify if !e.modifier_state().intersects(held) => ui.pressed.set(None),
                _ => {}
            }
        }
        glib::Propagation::Proceed
    });
    w.add_controller(buttons);

    app.set_accels_for_action("win.look", &["F5"]);
    app.set_accels_for_action("window.close", &["<Ctrl>w", "<Ctrl>q"]);
    let me = Rc::downgrade(&ui);
    w.connect_close_request(move |w| {
        w.set_visible(false); // gone at once; what was waiting still gets saved
        if let Some(ui) = me.upgrade() {
            ui.finish();
        }
        glib::Propagation::Proceed
    });

    ui.tell(News::Settings);
    ui.describe();
    ui.look();
    ui.watch_files();
    let me = ui.clone();
    glib::timeout_add_local_once(Duration::from_millis(600), move || health::first_run(&me));
    ui
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_read_well() {
        use super::pretty;
        assert_eq!(pretty("*"), "All mice");
        assert_eq!(pretty("logitech-g502-hero"), "Logitech G502 Hero");
        assert_eq!(pretty("HP, Inc HyperX"), "HP, Inc HyperX");
    }
}
