//! Building blocks shared by the pages.

use adw::prelude::*;
use clickwell_core::Rgb;
use gtk::{gdk, glib, graphene, gsk};
use std::cell::RefCell;
use std::rc::Rc;

pub fn rgba((r, g, b): Rgb) -> gdk::RGBA {
    gdk::RGBA::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0)
}

pub fn rgb(c: &gdk::RGBA) -> Rgb {
    let f = |v: f32| (v * 255.0).round() as u8;
    (f(c.red()), f(c.green()), f(c.blue()))
}

/// A screen reader's name for a control that has no text of its own.
pub fn name(w: &impl IsA<gtk::Accessible>, label: &str) {
    w.update_property(&[gtk::accessible::Property::Label(label)]);
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).wrap(true).css_classes(classes.to_vec()).build()
}

pub fn dim(text: &str) -> gtk::Label {
    label(text, &["cw-dim", "cw-small"])
}

pub fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub fn line(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

/// A titled part of a page. Rows go into the returned box; `end` sits opposite the title.
pub fn section(title: &str, about: &str, end: Option<&gtk::Widget>) -> gtk::Box {
    let b = column(0);
    b.add_css_class("cw-section");
    let head = line(12);
    let t = column(3);
    t.set_hexpand(true);
    t.set_margin_bottom(12);
    let h = label(title, &["cw-title"]);
    h.set_accessible_role(gtk::AccessibleRole::Heading);
    t.append(&h);
    if !about.is_empty() {
        t.append(&dim(about));
    }
    head.append(&t);
    if let Some(e) = end {
        e.set_valign(gtk::Align::Start);
        head.append(e);
    }
    b.append(&head);
    b
}

/// Title and explanation on the left, a control on the right.
pub fn row(title: &str, about: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let r = line(16);
    r.add_css_class("cw-row");
    let t = column(2);
    t.set_hexpand(true);
    t.set_valign(gtk::Align::Center);
    let l = label(title, &[]);
    l.set_mnemonic_widget(Some(control));
    t.append(&l);
    if !about.is_empty() {
        t.append(&dim(about));
    }
    r.append(&t);
    control.set_valign(gtk::Align::Center);
    r.append(control);
    name(control.upcast_ref::<gtk::Widget>(), title);
    r
}

/// Turning the wheel over a control scrolls the page instead of changing the value. Both
/// directions are caught: a sideways one (two fingers, a tilting wheel, Shift) would otherwise go
/// on to the slider and move it.
pub fn no_wheel(w: &impl IsA<gtk::Widget>) {
    let c = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    c.set_propagation_phase(gtk::PropagationPhase::Capture);
    c.connect_scroll(|c, _, dy| {
        let page = c.widget().and_then(|w| w.ancestor(gtk::ScrolledWindow::static_type()));
        if let Some(page) = page.and_downcast::<gtk::ScrolledWindow>() {
            let adj = page.vadjustment();
            let step = if c.unit() == gdk::ScrollUnit::Surface { dy } else { dy * 50.0 };
            adj.set_value(adj.value() + step);
        }
        glib::Propagation::Stop
    });
    w.add_controller(c);
}

#[derive(Clone)]
pub struct Slider {
    pub row: gtk::Box,
    pub scale: gtk::Scale,
    value: gtk::Label,
    show: Rc<dyn Fn(f64) -> String>,
}

impl Slider {
    /// A full-width slider with its name on the left and its value on the right, above it.
    pub fn new(
        title: &str,
        about: &str,
        (lo, hi, step): (f64, f64, f64),
        show: impl Fn(f64) -> String + 'static,
    ) -> Self {
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, lo, hi, step);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        name(&scale, title);
        no_wheel(&scale);
        let value = label("", &["cw-number"]);
        value.set_wrap(false);
        let head = line(12);
        let t = column(2);
        t.set_hexpand(true);
        t.append(&label(title, &[]));
        if !about.is_empty() {
            t.append(&dim(about));
        }
        head.append(&t);
        value.set_valign(gtk::Align::Start);
        head.append(&value);
        let row = column(4);
        row.add_css_class("cw-row");
        row.append(&head);
        row.append(&scale);
        let s = Slider { row, scale, value, show: Rc::new(show) };
        let me = s.clone();
        s.scale.connect_value_changed(move |_| me.refresh());
        s.refresh();
        s
    }

    fn refresh(&self) {
        let t = (self.show)(self.scale.value());
        self.value.set_label(&t);
        self.scale.update_property(&[gtk::accessible::Property::ValueText(&t)]);
    }

    /// `f` runs for changes by the user and by `set`.
    pub fn changed(&self, f: impl Fn(f64) + 'static) {
        self.scale.connect_value_changed(move |s| f(s.value()));
    }

    pub fn set(&self, v: f64) {
        self.scale.set_value(v);
        self.refresh();
    }

    pub fn mark(&self, at: f64) {
        self.scale.add_mark(at, gtk::PositionType::Bottom, None);
    }
}

/// A slider on a painted track: hue, tint, brightness.
pub struct Painted {
    pub widget: gtk::Overlay,
    pub scale: gtk::Scale,
    track: gtk::Picture,
}

impl Painted {
    pub fn new(title: &str, hi: f64, step: f64) -> Self {
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, hi, step);
        scale.set_draw_value(false);
        scale.add_css_class("cw-paint");
        name(&scale, title);
        no_wheel(&scale);
        let track = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Fill)
            .height_request(14)
            .valign(gtk::Align::Center)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let widget = gtk::Overlay::builder().child(&track).build();
        widget.add_overlay(&scale);
        widget.set_measure_overlay(&scale, true);
        Painted { widget, scale, track }
    }

    /// Colours from left to right, evenly spaced.
    pub fn paint(&self, colours: &[Rgb]) {
        self.track.set_paintable(gradient(colours, 600.0, 14.0).as_ref());
    }
}

/// A rounded strip of colours from left to right, evenly spaced.
pub fn gradient(colours: &[Rgb], w: f32, h: f32) -> Option<gdk::Paintable> {
    let s = gtk::Snapshot::new();
    let all = graphene::Rect::new(0.0, 0.0, w, h);
    let last = (colours.len() - 1).max(1) as f32;
    let stops: Vec<_> =
        colours.iter().enumerate().map(|(i, c)| gsk::ColorStop::new(i as f32 / last, rgba(*c))).collect();
    s.push_rounded_clip(&gsk::RoundedRect::from_rect(all, h.min(14.0) / 2.0));
    s.append_linear_gradient(&all, &graphene::Point::new(0.0, 0.0), &graphene::Point::new(w, 0.0), &stops);
    s.pop();
    s.to_paintable(Some(&graphene::Size::new(w, h)))
}

thread_local! {
    /// One style sheet for every coloured button, rewritten when a new colour turns up.
    static DROPS: RefCell<(Option<gtk::CssProvider>, Vec<Rgb>)> = const { RefCell::new((None, vec![])) };
}

/// Give a widget this background colour.
pub fn paint(w: &impl IsA<gtk::Widget>, c: Rgb) {
    let class = |(r, g, b): Rgb| format!("cw-c{r:02x}{g:02x}{b:02x}");
    for old in w.css_classes().iter().filter(|x| x.starts_with("cw-c") && x.len() == 10) {
        w.remove_css_class(old);
    }
    DROPS.with_borrow_mut(|(css, known)| {
        if !known.contains(&c) {
            if known.len() > 200 {
                known.drain(..100);
            }
            known.push(c);
            let provider = css.get_or_insert_with(|| {
                let p = gtk::CssProvider::new();
                let top = gtk::STYLE_PROVIDER_PRIORITY_USER + 1;
                gtk::style_context_add_provider_for_display(&w.display(), &p, top);
                p
            });
            let rule = |c: &Rgb| format!(".{} {{ background: #{}; }}\n", class(*c), clickwell_core::hyperx::hex(*c));
            provider.load_from_string(&known.iter().map(rule).collect::<String>());
        }
    });
    w.add_css_class(&class(c));
}

/// A drop-shaped colour button.
pub fn drop_button(c: Rgb, what: &str) -> gtk::Button {
    let b =
        gtk::Button::builder().css_classes(["cw-drop"]).valign(gtk::Align::Center).halign(gtk::Align::Center).build();
    b.set_tooltip_text(Some(what));
    name(&b, what);
    paint(&b, c);
    b
}

/// Ask for any colour with the system's dialog.
pub fn choose_colour(from: &impl IsA<gtk::Widget>, now: Rgb, title: &str, done: impl Fn(Rgb) + 'static) {
    let d = gtk::ColorDialog::builder().with_alpha(false).title(title).build();
    let win = from.root().and_downcast::<gtk::Window>();
    d.choose_rgba(win.as_ref(), Some(&rgba(now)), gtk::gio::Cancellable::NONE, move |r| {
        if let Ok(c) = r {
            done(rgb(&c));
        }
    });
}

/// The scrolling body of a page; content never gets wider than reads well.
pub fn page(sections: &[&gtk::Widget]) -> gtk::ScrolledWindow {
    let b = column(0);
    b.add_css_class("cw-page");
    sections.iter().for_each(|s| b.append(*s));
    let clamp = adw::Clamp::builder().maximum_size(640).child(&b).build();
    // a scrollbar that fades in and out would redraw the window whenever the pointer moves over it
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .overlay_scrolling(false)
        .vexpand(true)
        .child(&clamp)
        .build()
}

/// A button's text and what it does.
pub type Action<'a> = (&'a str, Rc<dyn Fn()>);

/// Something is missing: what, why, and what to do about it.
pub fn note(title: &str, text: &str, action: Option<Action>) -> gtk::Box {
    let b = column(6);
    b.add_css_class("cw-note");
    b.append(&label(title, &["cw-title"]));
    let t = dim(text);
    t.set_use_markup(false);
    b.append(&t);
    if let Some((what, f)) = action {
        let a = gtk::Button::builder().label(what).halign(gtk::Align::Start).margin_top(4).build();
        a.connect_clicked(move |_| f());
        b.append(&a);
    }
    b
}

pub fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}
