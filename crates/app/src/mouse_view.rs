//! The mouse on the left of the window: drawn from above, sitting in a well of its own light.
//! It shows the chosen colour, brightness and effect, ripples when clicked, and on the Buttons
//! page points out what each button does.

use adw::prelude::*;
use adw::subclass::prelude::*;
use clickwell_core::Rgb;
use clickwell_core::effects::{breathing, rainbow};
use gtk::{gdk, glib, graphene, gsk, pango};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// A click's ring: a few steps and gone. Every step costs the compositor a frame too, and people
/// click fast here.
const RIPPLE: Duration = Duration::from_millis(200);
const RIPPLE_STEP: Duration = Duration::from_millis(40);
/// An effect plays this long after it was chosen or came into view, then the drawing rests: with
/// the window open all day it would otherwise be redrawn all day.
const PLAYS: Duration = Duration::from_secs(8);
const EFFECT_STEP: Duration = Duration::from_millis(50);
/// Half the size of the drawing in its own units; the well fills it.
const EXTENT: f32 = 212.0;
const WELL: f32 = 200.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Motion {
    #[default]
    Still,
    Breathing,
    Rainbow,
}

impl Motion {
    /// Hardware effect names differ per maker; most mean one of these.
    pub fn of(effect: &str) -> Motion {
        let e = effect.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
        if has(&["breath", "pulse", "puls"]) {
            Motion::Breathing
        } else if has(&["rainbow", "cycle", "spectrum", "wave", "random", "glorious", "tail", "seamless"]) {
            Motion::Rainbow
        } else {
            Motion::Still
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub rgb: Rgb,
    /// 0-100; 0 is a mouse without light, or switched off.
    pub brightness: i64,
    pub motion: Motion,
    /// Only an outline: nothing is plugged in.
    pub missing: bool,
    pub wired: bool,
    /// (button, what it does), for the Buttons page.
    pub notes: Vec<(&'static str, String)>,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            rgb: (255, 255, 255),
            brightness: 0,
            motion: Motion::Still,
            missing: false,
            wired: true,
            notes: vec![],
        }
    }
}

/// Where each button is on the drawing, and which side its note goes: (code, x, y, right?, note y)
const PARTS: [(&str, f32, f32, bool, f32); 5] = [
    ("BTN_LEFT", -38.0, -100.0, false, -118.0),
    ("BTN_RIGHT", 38.0, -100.0, true, -118.0),
    ("BTN_MIDDLE", 5.0, -82.0, true, -62.0),
    ("BTN_EXTRA", -76.0, -34.0, false, -34.0),
    ("BTN_SIDE", -74.0, 8.0, false, 26.0),
];

type OnPart = Box<dyn Fn(&'static str)>;

#[derive(Default)]
pub struct Imp {
    look: RefCell<Look>,
    ripples: RefCell<Vec<Instant>>,
    ticking: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    started: Cell<Option<Instant>>,
    on_part: RefCell<Option<OnPart>>,
    shape: RefCell<Option<Shape>>,
}

/// Paths in the drawing's own units; built once.
struct Shape {
    body: gsk::Path,
    seams: gsk::Path,
    sides: gsk::Path,
    wheel: gsk::Path,
    wheel_lights: gsk::Path,
    ridges: gsk::Path,
    cable: gsk::Path,
    /// Holes of the shell, with how much light comes through each (0-1).
    holes: Vec<(gsk::Path, f32)>,
}

fn pt(x: f32, y: f32) -> graphene::Point {
    graphene::Point::new(x, y)
}

fn body(k: f32) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    let half = [
        [46.0, -152.0, 70.0, -142.0, 74.0, -98.0],
        [77.0, -56.0, 65.0, -22.0, 69.0, 24.0],
        [74.0, 74.0, 78.0, 108.0, 53.0, 133.0],
        [37.0, 148.0, 18.0, 151.0, 0.0, 151.0],
    ];
    b.move_to(0.0, -150.0 * k);
    for c in half {
        let c = c.map(|v| v * k);
        b.cubic_to(c[0], c[1], c[2], c[3], c[4], c[5]);
    }
    // the same way back up the left side
    for (i, c) in half.iter().enumerate().rev() {
        let to = if i == 0 { (0.0, -150.0) } else { (half[i - 1][4], half[i - 1][5]) };
        b.cubic_to(-c[2] * k, c[3] * k, -c[0] * k, c[1] * k, -to.0 * k, to.1 * k);
    }
    b.close();
    b.to_path()
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    b.add_rounded_rect(&gsk::RoundedRect::from_rect(graphene::Rect::new(x, y, w, h), r));
    b.to_path()
}

impl Shape {
    fn new() -> Shape {
        let seams = gsk::PathBuilder::new();
        seams.move_to(0.0, -148.0);
        seams.line_to(0.0, -10.0);
        seams.move_to(-69.0, -26.0);
        seams.cubic_to(-52.0, -6.0, -24.0, -4.0, 0.0, -10.0);
        seams.cubic_to(24.0, -4.0, 52.0, -6.0, 69.0, -26.0);

        let sides = gsk::PathBuilder::new();
        sides.add_path(&rounded(-81.0, -52.0, 22.0, 36.0, 6.0));
        sides.add_path(&rounded(-79.0, -11.0, 22.0, 38.0, 6.0));

        let lights = gsk::PathBuilder::new();
        lights.add_path(&rounded(-13.5, -112.0, 3.0, 56.0, 1.5));
        lights.add_path(&rounded(10.5, -112.0, 3.0, 56.0, 1.5));

        let ridges = gsk::PathBuilder::new();
        for i in 0..7 {
            ridges.move_to(-5.0, -105.0 + 7.0 * i as f32);
            ridges.line_to(5.0, -105.0 + 7.0 * i as f32);
        }

        let cable = gsk::PathBuilder::new();
        cable.move_to(0.0, -148.0);
        cable.cubic_to(0.0, -180.0, 14.0, -190.0, 10.0, -EXTENT - 60.0);
        cable.cubic_to(4.0, -EXTENT - 170.0, 22.0, -EXTENT - 300.0, 12.0, -EXTENT - 700.0);

        // the shell's honeycomb: holes that fit well inside the palm
        let (inside, r, mut holes) = (body(0.86), 8.2, vec![]);
        for row in 0..9 {
            for col in -4i32..=4 {
                let x = 19.0 * col as f32 + if row % 2 == 1 { 9.5 } else { 0.0 };
                let y = 14.0 + 16.4 * row as f32;
                let corner = |i: i32| {
                    let a = (60.0 * i as f32 + 30.0).to_radians();
                    (x + r * a.cos(), y + r * a.sin())
                };
                if !(0..6).all(|i| inside.in_fill(&pt(corner(i).0, corner(i).1), gsk::FillRule::Winding)) {
                    continue;
                }
                let b = gsk::PathBuilder::new();
                b.move_to(corner(0).0, corner(0).1);
                (1..6).for_each(|i| b.line_to(corner(i).0, corner(i).1));
                b.close();
                let far = (x * x + (y - 60.0) * (y - 60.0)).sqrt() / 95.0;
                holes.push((b.to_path(), (1.0 - far).clamp(0.12, 1.0)));
            }
        }
        Shape {
            body: body(1.0),
            seams: seams.to_path(),
            sides: sides.to_path(),
            wheel: rounded(-8.0, -112.0, 16.0, 56.0, 7.0),
            wheel_lights: lights.to_path(),
            ridges: ridges.to_path(),
            cable: cable.to_path(),
            holes,
        }
    }
}

fn rgba(hex: u32, a: f32) -> gdk::RGBA {
    let c = |s: u32| ((hex >> s) & 255) as f32 / 255.0;
    gdk::RGBA::new(c(16), c(8), c(0), a)
}

fn mix(a: &gdk::RGBA, b: &gdk::RGBA, k: f32) -> gdk::RGBA {
    let m = |x: f32, y: f32| x + (y - x) * k;
    gdk::RGBA::new(m(a.red(), b.red()), m(a.green(), b.green()), m(a.blue(), b.blue()), m(a.alpha(), b.alpha()))
}

/// Colour stop; radial gradients take a list of them.
fn stop(at: f32, c: gdk::RGBA) -> gsk::ColorStop {
    gsk::ColorStop::new(at, c)
}

#[glib::object_subclass]
impl ObjectSubclass for Imp {
    const NAME: &'static str = "ClickwellMouse";
    type Type = MouseView;
    type ParentType = gtk::Widget;

    fn class_init(klass: &mut Self::Class) {
        klass.set_css_name("clickwell-mouse");
        klass.set_accessible_role(gtk::AccessibleRole::Img);
    }
}

impl ObjectImpl for Imp {
    fn constructed(&self) {
        self.parent_constructed();
        let w = self.obj();
        w.set_overflow(gtk::Overflow::Hidden);
        let click = gtk::GestureClick::builder().button(0).build();
        let me = w.downgrade();
        click.connect_pressed(move |_, _, x, y| {
            let Some(me) = me.upgrade() else { return };
            me.ripple();
            if let (Some(f), Some(p)) = (&*me.imp().on_part.borrow(), me.part_at(x, y)) {
                f(p);
            }
        });
        w.add_controller(click);
    }

    fn dispose(&self) {
        if let Some(t) = self.timer.take() {
            t.remove();
        }
    }
}

impl WidgetImpl for Imp {
    fn map(&self) {
        self.parent_map();
        self.obj().animate();
    }

    fn unmap(&self) {
        self.parent_unmap();
        self.obj().animate();
    }

    fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
        match orientation {
            gtk::Orientation::Horizontal => (180, 340, -1, -1),
            _ if self.obj().vexpands() => (170, 360, -1, -1),
            _ => (84, 84, -1, -1), // above the page: only as tall as asked for
        }
    }

    fn snapshot(&self, s: &gtk::Snapshot) {
        let look = self.look.borrow();
        let mut shape = self.shape.borrow_mut();
        let shape = shape.get_or_insert_with(Shape::new);
        let (k, w, h) = self.obj().fit();
        s.save();
        s.translate(&pt(w / 2.0, h / 2.0));
        s.scale(k, k);

        let (light, level) = self.light(&look);
        let lit = |a: f32| {
            let mut c = light;
            c.set_alpha(a * level);
            c
        };
        let accent = rgba(0xF0A66B, 1.0);
        let fill = gsk::FillRule::Winding;

        // the well: dark water with a rim, the light spreading out in it
        let disc = gsk::PathBuilder::new();
        disc.add_circle(&pt(0.0, 0.0), WELL);
        let disc = disc.to_path();
        let all = graphene::Rect::new(-WELL, -WELL, 2.0 * WELL, 2.0 * WELL);
        s.push_fill(&disc, fill);
        let water = [stop(0.0, rgba(0x15323A, 1.0)), stop(1.0, rgba(0x091519, 1.0))];
        s.append_radial_gradient(&all, &pt(0.0, 0.0), WELL, WELL, 0.0, 1.0, &water);
        if !look.missing && level > 0.0 {
            let spread = [stop(0.3, lit(1.0)), stop(0.62, lit(0.5)), stop(0.85, lit(0.16)), stop(1.0, lit(0.0))];
            s.append_radial_gradient(&all, &pt(0.0, 8.0), WELL * 0.94, WELL * 1.02, 0.0, 1.0, &spread);
        }
        for (r, a) in [(126.0, 0.32), (151.0, 0.2), (176.0, 0.1)] {
            let ring = gsk::PathBuilder::new();
            ring.add_circle(&pt(0.0, 8.0), r);
            let still = rgba(0xCFE3E0, 0.05);
            s.append_stroke(&ring.to_path(), &gsk::Stroke::new(1.2), &mix(&still, &lit(1.0), a * 1.6));
        }
        for start in self.ripples.borrow().iter() {
            let t = start.elapsed().div_duration_f32(RIPPLE).min(1.0);
            let ring = gsk::PathBuilder::new();
            ring.add_circle(&pt(0.0, 8.0), 60.0 + (WELL - 60.0) * (1.0 - (1.0 - t).powi(2)));
            let mut c = if level > 0.15 { light } else { accent };
            c.set_alpha(0.75 * (1.0 - t).powi(2));
            s.append_stroke(&ring.to_path(), &gsk::Stroke::new(3.0 - 2.0 * t), &c);
        }
        s.pop();
        s.append_stroke(&disc, &gsk::Stroke::new(1.5), &rgba(0xF0A66B, if look.missing { 0.25 } else { 0.55 }));

        if look.missing {
            let dash = gsk::Stroke::builder(2.0).dash(&[7.0, 7.0]).build();
            s.append_stroke(&shape.body, &dash, &rgba(0xCFE3E0, 0.45));
            s.append_stroke(&shape.wheel, &dash, &rgba(0xCFE3E0, 0.3));
            s.restore();
            return;
        }

        if look.wired {
            s.append_stroke(&shape.cable, &gsk::Stroke::new(8.0), &rgba(0x060D10, 1.0));
            let braid = gsk::Stroke::builder(5.0).dash(&[3.0, 2.0]).build();
            s.append_stroke(&shape.cable, &braid, &rgba(0x2A3E45, 1.0));
        }
        s.append_fill(&shape.sides, fill, &rgba(0x0A1417, 1.0));
        s.append_stroke(&shape.sides, &gsk::Stroke::new(1.0), &rgba(0x4B656C, 0.9));

        // the shell, a little lighter towards the front left, where the room's light comes from
        s.push_fill(&shape.body, fill);
        let area = graphene::Rect::new(-90.0, -160.0, 180.0, 320.0);
        let shell = [stop(0.0, rgba(0x33474E, 1.0)), stop(0.45, rgba(0x1D2D33, 1.0)), stop(1.0, rgba(0x101B1F, 1.0))];
        s.append_linear_gradient(&area, &pt(-70.0, -150.0), &pt(50.0, 150.0), &shell);
        if level > 0.0 {
            let near = [stop(0.0, lit(0.5)), stop(0.45, lit(0.14)), stop(1.0, lit(0.0))];
            s.append_radial_gradient(&area, &pt(0.0, -84.0), 62.0, 74.0, 0.0, 1.0, &near);
        }
        let dark = rgba(0x050B0D, 1.0);
        for (hole, through) in &shape.holes {
            s.append_fill(hole, fill, &mix(&dark, &lit(1.0), through * level * 0.85));
        }
        s.pop();
        s.append_stroke(&shape.seams, &gsk::Stroke::new(2.4), &rgba(0x060D10, 1.0));
        s.append_stroke(&shape.body, &gsk::Stroke::new(1.6), &mix(&rgba(0x56717A, 0.9), &lit(1.0), 0.45 * level));

        s.append_fill(&rounded(-15.0, -118.0, 30.0, 68.0, 13.0), fill, &rgba(0x060D10, 1.0));
        s.append_fill(&shape.wheel_lights, fill, &mix(&rgba(0x1A2A30, 1.0), &lit(1.0), level.min(1.0)));
        s.append_fill(&shape.wheel, fill, &rgba(0x25363C, 1.0));
        s.append_stroke(&shape.ridges, &gsk::Stroke::new(2.0), &rgba(0x0B1518, 1.0));

        for (code, note) in look.notes.iter().filter(|_| k > 0.6) {
            self.note(s, code, note); // smaller than that nobody could read it; the page lists them
        }
        s.restore();
    }
}

impl Imp {
    /// The light's pure colour and how strong it is now, 0-1.
    fn light(&self, look: &Look) -> (gdk::RGBA, f32) {
        let t = self.started.get().map_or(0.0, |s| s.elapsed().as_secs_f64());
        let moving = self.timer.borrow().is_some();
        let full = f32::from(look.brightness.clamp(0, 100) as u8) / 100.0;
        let ((r, g, b), level) = match look.motion {
            Motion::Breathing if moving => {
                let l = breathing(t, (255, 255, 255), look.brightness, 4.0).0;
                (look.rgb, f32::from(l) / 255.0)
            }
            Motion::Rainbow => (rainbow(if moving { t } else { 0.6 }, 100, 8.0), full),
            _ => (look.rgb, full),
        };
        // a dark colour is a dim light, not a dark one
        let max = f32::from(r.max(g).max(b));
        let c = |v: u8| if max > 0.0 { f32::from(v) / max } else { 0.0 };
        // even at low brightness the glow should be easy to see
        let seen = if level <= 0.0 { 0.0 } else { 0.25 + 0.75 * level };
        (gdk::RGBA::new(c(r), c(g), c(b), 1.0), seen * (max / 255.0).sqrt())
    }

    /// "Side (back): → ctrl+c" beside the drawing, with a line to the button.
    fn note(&self, s: &gtk::Snapshot, code: &str, text: &str) {
        let Some(&(_, x, y, right, ny)) = PARTS.iter().find(|p| p.0 == code) else { return };
        let side = if right { 1.0 } else { -1.0 };
        let accent = rgba(0xF0A66B, 1.0);
        let line = gsk::PathBuilder::new();
        line.move_to(x, y);
        line.line_to(90.0 * side, ny);
        line.line_to(112.0 * side, ny);
        s.append_stroke(&line.to_path(), &gsk::Stroke::new(1.4), &accent);
        let dot = gsk::PathBuilder::new();
        dot.add_circle(&pt(x, y), 4.0);
        s.append_fill(&dot.to_path(), gsk::FillRule::Winding, &accent);

        let l = self.obj().create_pango_layout(Some(text));
        let mut f = pango::FontDescription::new();
        f.set_absolute_size(13.0 * f64::from(pango::SCALE));
        f.set_weight(pango::Weight::Semibold);
        l.set_font_description(Some(&f));
        l.set_width(94 * pango::SCALE);
        l.set_height(-2);
        l.set_wrap(pango::WrapMode::WordChar);
        l.set_ellipsize(pango::EllipsizeMode::End);
        l.set_alignment(if right { pango::Alignment::Left } else { pango::Alignment::Right });
        let h = l.pixel_size().1 as f32;
        let bx = if right { 114.0 } else { -114.0 - 94.0 };
        s.append_fill(
            &rounded(bx - 6.0, ny - h / 2.0 - 5.0, 106.0, h + 10.0, 7.0),
            gsk::FillRule::Winding,
            &rgba(0x0A1619, 0.92),
        );
        s.save();
        s.translate(&pt(bx, ny - h / 2.0));
        s.append_layout(&l, &rgba(0xECE6D8, 1.0));
        s.restore();
    }
}

glib::wrapper! {
    pub struct MouseView(ObjectSubclass<Imp>) @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for MouseView {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl MouseView {
    pub fn change(&self, f: impl FnOnce(&mut Look)) {
        let before = self.imp().look.borrow().clone();
        f(&mut self.imp().look.borrow_mut());
        if *self.imp().look.borrow() != before {
            self.animate();
            self.queue_draw();
        }
    }

    pub fn look(&self) -> Look {
        self.imp().look.borrow().clone()
    }

    /// Called with the button that was clicked on the drawing.
    pub fn on_part(&self, f: impl Fn(&'static str) + 'static) {
        *self.imp().on_part.borrow_mut() = Some(Box::new(f));
    }

    /// A ring spreading through the well. None when animations are turned off.
    pub fn ripple(&self) {
        if !self.animations() || self.imp().ripples.borrow().len() > 3 {
            return;
        }
        self.imp().ripples.borrow_mut().push(Instant::now());
        if self.imp().ticking.replace(true) {
            return;
        }
        self.queue_draw();
        let me = self.downgrade();
        glib::timeout_add_local(RIPPLE_STEP, move || {
            let Some(w) = me.upgrade() else { return glib::ControlFlow::Break };
            w.imp().ripples.borrow_mut().retain(|r| r.elapsed() < RIPPLE);
            w.queue_draw();
            if w.imp().ripples.borrow().is_empty() {
                w.imp().ticking.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    pub fn is_animating(&self) -> bool {
        self.imp().timer.borrow().is_some()
    }

    fn animations(&self) -> bool {
        self.settings().is_gtk_enable_animations()
    }

    /// Play the effect for a while if there is one and it can be seen.
    pub fn animate(&self) {
        let look = self.imp().look.borrow();
        let run = look.motion != Motion::Still
            && look.brightness > 0
            && !look.missing
            && self.is_mapped()
            && self.animations();
        if run == self.imp().timer.borrow().is_some() {
            return;
        }
        if let Some(t) = self.imp().timer.take() {
            t.remove();
        }
        if run {
            self.imp().started.set(Some(Instant::now()));
            let me = self.downgrade();
            let id = glib::timeout_add_local(EFFECT_STEP, move || {
                let Some(m) = me.upgrade() else { return glib::ControlFlow::Break };
                m.queue_draw();
                if m.imp().started.get().is_none_or(|s| s.elapsed() < PLAYS) {
                    return glib::ControlFlow::Continue;
                }
                m.imp().timer.take(); // this one, which ends here
                glib::ControlFlow::Break
            });
            self.imp().timer.replace(Some(id));
        }
    }

    /// (scale, width, height)
    fn fit(&self) -> (f32, f32, f32) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        ((w / (2.0 * EXTENT)).min(h / (2.0 * EXTENT)).max(0.01), w, h)
    }

    /// The button at a point of the widget.
    pub fn part_at(&self, x: f64, y: f64) -> Option<&'static str> {
        let (k, w, h) = self.fit();
        let (x, y) = ((x as f32 - w / 2.0) / k, (y as f32 - h / 2.0) / k);
        let near = |c: &&(&'static str, f32, f32, bool, f32)| {
            let (l, t, r, b) = match c.0 {
                "BTN_MIDDLE" => (-15.0, -118.0, 15.0, -50.0),
                "BTN_LEFT" => (-74.0, -150.0, -15.0, -54.0),
                "BTN_RIGHT" => (15.0, -150.0, 74.0, -14.0),
                "BTN_EXTRA" => (-92.0, -54.0, -40.0, -14.0),
                _ => (-92.0, -13.0, -40.0, 30.0),
            };
            (l..r).contains(&x) && (t..b).contains(&y)
        };
        PARTS.iter().find(near).map(|p| p.0)
    }
}
