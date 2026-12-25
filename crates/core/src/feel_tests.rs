//! How clicks feel and how many doubles are left: the filter next to what libinput does with a
//! mouse of its own, over simulated switches. `cargo test feel -- --nocapture` prints the numbers.

use crate::debounce::Debounce;

/// Physical edges in, edges for apps out; times in seconds.
trait Filter {
    fn feed(&mut self, press: bool, t: f64, out: &mut Vec<(f64, bool)>);
    fn due(&self) -> Option<f64>;
    fn expire(&mut self, t: f64, out: &mut Vec<(f64, bool)>);
}

impl Filter for Debounce {
    fn feed(&mut self, press: bool, t: f64, out: &mut Vec<(f64, bool)>) {
        out.extend(Debounce::feed(self, 0x110, press.into(), t).map(|v| (t, v == 1)));
    }
    fn due(&self) -> Option<f64> {
        self.next_deadline()
    }
    fn expire(&mut self, t: f64, out: &mut Vec<(f64, bool)>) {
        let mut late = vec![];
        Debounce::expire(self, t, &mut late);
        out.extend(late.iter().map(|e| (t, e.1 == 1)));
    }
}

/// evdev-debounce.c of libinput: 25 ms around each edge, and 12 ms before a release once a gap in
/// the middle of a click was seen.
#[derive(Default, Clone, Copy, PartialEq)]
enum State {
    #[default]
    Up,
    DownWaiting,
    Down,
    UpDelaying,
    UpDelayingSpurious,
    UpDetecting,
    DownDetecting,
    UpWaiting,
    DownDelaying,
}

#[derive(Default)]
struct Libinput {
    state: State,
    bounce: Option<f64>,
    short: Option<f64>,
    spurious: bool,
}

impl Filter for Libinput {
    fn feed(&mut self, press: bool, t: f64, out: &mut Vec<(f64, bool)>) {
        use State::*;
        self.state = match (self.state, press) {
            (Up, true) => {
                self.bounce = Some(t + 0.025);
                out.push((t, true));
                DownWaiting
            }
            (DownWaiting, false) => UpDelaying,
            (UpDelaying, true) => DownWaiting,
            (Down, false) => {
                (self.bounce, self.short) = (Some(t + 0.025), Some(t + 0.012));
                if self.spurious {
                    UpDelayingSpurious
                } else {
                    out.push((t, false));
                    UpDetecting
                }
            }
            (UpDelayingSpurious, true) => {
                (self.bounce, self.short) = (None, None);
                Down
            }
            (UpDetecting, true) => DownDetecting,
            (DownDetecting, false) => UpDetecting,
            (UpWaiting, true) => DownDelaying,
            (DownDelaying, false) => UpWaiting,
            (s, _) => s,
        };
    }
    fn due(&self) -> Option<f64> {
        [self.bounce, self.short].into_iter().flatten().min_by(f64::total_cmp)
    }
    fn expire(&mut self, t: f64, out: &mut Vec<(f64, bool)>) {
        use State::*;
        if self.short.is_some_and(|d| t >= d) {
            self.short = None;
            self.state = match self.state {
                UpDelayingSpurious => {
                    out.push((t, false));
                    UpWaiting
                }
                UpDetecting => UpWaiting,
                DownDetecting => {
                    (self.bounce, self.spurious) = (None, true);
                    out.push((t, true));
                    Down
                }
                s => s,
            };
        }
        if self.bounce.is_some_and(|d| t >= d) {
            self.bounce = None;
            self.state = match self.state {
                DownWaiting => Down,
                UpDelaying => {
                    out.push((t, false));
                    Up
                }
                UpWaiting => Up,
                DownDelaying => {
                    out.push((t, true));
                    Down
                }
                s => s,
            };
        }
    }
}

struct Dice(u64);
impl Dice {
    fn between(&mut self, lo: f64, hi: f64) -> f64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        lo + (hi - lo) * ((self.0 >> 33) as f64 / f64::from(1u32 << 31))
    }
    fn chance(&mut self, p: f64) -> bool {
        self.between(0.0, 1.0) < p
    }
}

/// A switch and the hand on it; milliseconds.
#[derive(Clone, Copy)]
struct Hand {
    held: (f64, f64),
    apart: (f64, f64),
    /// Chance of a gap in the middle of a click, and its length.
    middle: (f64, (f64, f64)),
    /// Chance of a bounce at each end, and its length.
    ends: (f64, (f64, f64)),
}

const CALM: Hand =
    Hand { held: (50.0, 130.0), apart: (120.0, 400.0), middle: (0.0, (7.0, 8.0)), ends: (0.0, (1.0, 3.0)) };
/// Gaps of 7 to 8 ms, as on the mouse this was made for; where in the click they are is assumed.
const WORN: Hand = Hand { middle: (0.3, (7.0, 8.0)), ends: (0.2, (7.0, 8.0)), ..CALM };
/// 15 clicks a second.
const FAST: Hand = Hand { held: (28.0, 36.0), apart: (31.0, 38.0), ..CALM };

/// One click: its contact's edges in ms from its start, the last one the real release.
fn click(d: &mut Dice, h: &Hand) -> Vec<f64> {
    let held = d.between(h.held.0, h.held.1);
    let len = |d: &mut Dice, r: (f64, f64)| d.between(r.0, r.1);
    let mut e = vec![0.0];
    if d.chance(h.ends.0) {
        let gap = len(d, h.ends.1);
        e.extend([1.0, 1.0 + gap]);
    }
    if d.chance(h.middle.0) {
        let (gap, at) = (len(d, h.middle.1), d.between(26.0, held - 12.0));
        if at + gap + 2.0 < held {
            e.extend([at, at + gap]);
        }
    }
    e.push(held);
    if d.chance(h.ends.0) {
        let gap = len(d, h.ends.1);
        e.extend([held + gap, held + gap + 1.0]);
    }
    e
}

#[derive(Debug)]
struct Feel {
    press: Vec<f64>,
    release: Vec<f64>,
    doubles: usize,
    lost: usize,
}

impl Feel {
    fn at(v: &[f64], q: f64) -> f64 {
        v[((v.len() - 1) as f64 * q) as usize]
    }
    fn say(&self, name: &str) {
        let p = |v: &[f64]| format!("{:.1}/{:.1}/{:.1}", Self::at(v, 0.5), Self::at(v, 0.99), Self::at(v, 1.0));
        let (a, b, n) = (p(&self.press), p(&self.release), self.press.len() + self.lost);
        println!("{name:34} press {a:15} release {b:15} doubles {:4} lost {:4} of {n}", self.doubles, self.lost);
    }
}

fn feel(f: &mut dyn Filter, h: &Hand, clicks: usize) -> Feel {
    let mut d = Dice(11);
    let (mut out, mut starts, mut ends, mut t) = (vec![], vec![], vec![], 1000.0);
    for _ in 0..clicks {
        let e = click(&mut d, h);
        starts.push(t);
        ends.push(t + e[e.len() - 1]);
        for (i, at) in e.iter().enumerate() {
            let now = (t + at) / 1000.0;
            while let Some(due) = f.due().filter(|x| *x <= now) {
                f.expire(due, &mut out);
            }
            f.feed(i % 2 == 0, now, &mut out);
        }
        t = ends[ends.len() - 1] + d.between(h.apart.0, h.apart.1);
    }
    while let Some(due) = f.due() {
        f.expire(due, &mut out);
    }
    let (mut r, mut rest) = (Feel { press: vec![], release: vec![], doubles: 0, lost: 0 }, &out[..]);
    for (i, s) in starts.iter().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(f64::MAX);
        let (mine, later) = rest.split_at(rest.partition_point(|e| e.0 * 1000.0 < next - 1e-6));
        let mine: Vec<_> = mine.iter().map(|e| (e.0 * 1000.0, e.1)).collect();
        rest = later;
        let presses = mine.iter().filter(|e| e.1).count();
        r.doubles += presses.saturating_sub(1);
        match mine.iter().find(|e| e.1) {
            Some(p) => r.press.push((p.0 - s).max(0.0)),
            None => r.lost += 1,
        }
        r.release.extend(mine.iter().rfind(|e| !e.1).map(|e| (e.0 - ends[i]).max(0.0)));
    }
    r.press.sort_by(f64::total_cmp);
    r.release.sort_by(f64::total_cmp);
    r
}

fn ours(ms: i64, h: &Hand) -> Feel {
    let mut d = Debounce::default();
    d.set(ms, false, 0.0, &mut vec![]);
    feel(&mut d, h, 4000)
}

#[test]
fn a_click_on_a_healthy_switch_is_instant() {
    let edges = Hand { ends: (0.5, (0.5, 3.0)), ..CALM }; // bounces at both ends are healthy
    for (name, h) in [("healthy, calm", CALM), ("healthy, 15 a second", FAST), ("healthy, bouncing ends", edges)] {
        for ms in [0, 1, 12, 25, 30] {
            let f = ours(ms, &h);
            f.say(&format!("{name}, {ms} ms"));
            assert_eq!((f.doubles, f.lost), (0, 0));
            assert!(Feel::at(&f.press, 1.0) < 1e-6 && Feel::at(&f.release, 1.0) < 1e-6, "{name} {ms}");
        }
        feel(&mut Libinput::default(), &h, 4000).say(&format!("{name}, no filter"));
    }
}

#[test]
fn a_worn_switch_costs_a_short_release_and_gives_no_doubles() {
    let fast = Hand { held: (40.0, 48.0), apart: (31.0, 38.0), ..WORN };
    for (name, h) in [("worn", WORN), ("worn, fast", fast)] {
        let desktop = feel(&mut Libinput::default(), &h, 4000);
        desktop.say(&format!("{name}, no filter"));
        for ms in [0, 1, 12, 30] {
            let f = ours(ms, &h);
            f.say(&format!("{name}, {ms} ms"));
            assert!(f.doubles <= if ms == 0 { desktop.doubles.max(2) } else { 0 } && f.lost == 0, "{f:?}");
            assert!(Feel::at(&f.release, 1.0) <= 15.001);
            assert!(Feel::at(&f.press, 0.99) < 1e-6);
        }
    }
}

/// A low setting is no weaker than having no filter, up to the 15 ms in which no finger presses again.
/// Beyond that the chosen time decides: libinput would let a press after 15 to 25 ms wait and drop it if it
/// was short, but a press may not wait here. The slider set above such gaps stops them.
#[test]
fn never_weaker_than_no_filter() {
    for longest in [2.0, 5.0, 8.0, 11.0, 14.0, 20.0] {
        let h = Hand { middle: (0.3, (1.0, longest)), ends: (0.3, (1.0, longest)), ..CALM };
        let desktop = feel(&mut Libinput::default(), &h, 4000);
        let f = ours(1, &h);
        desktop.say(&format!("gaps up to {longest}, no filter"));
        f.say(&format!("gaps up to {longest}, 1 ms"));
        assert!(longest > 15.0 || f.doubles <= desktop.doubles + 3, "{longest}: {} {}", f.doubles, desktop.doubles);
        // the slider set above the switch's gaps leaves nothing
        let f = ours(longest as i64 + 1, &h);
        f.say(&format!("gaps up to {longest}, {} ms", longest as i64 + 1));
        assert_eq!((f.doubles, f.lost), (0, 0), "{longest}");
    }
}
