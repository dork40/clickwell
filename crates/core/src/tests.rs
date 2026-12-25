//! Behaviour that isn't a comparison with recorded Python output.

use crate::backends::{Backend, Unsupported};
use crate::ctx::Ctx;
use crate::daemon::{self, Daemon};
use crate::debounce::Rules;
use crate::devices::ratbag::{Bus, RatbagMouse, Val};
use crate::devices::{Device, Info, Light, merge};
use crate::fakes::{self, FakeHost, FakeMouse, Log};
use crate::filter::{Event, Logic};
use crate::hyperx::{Op, Wire};
use crate::profiles::Profiles;
use crate::pyjson::{Map, dumps, dumps_pretty};
use crate::settings::ALL;
use crate::units::{Running, Service};
use crate::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn temp(vars: &[(&str, &str)]) -> (tempfile::TempDir, Ctx, Arc<FakeHost>) {
    let d = tempfile::tempdir().unwrap();
    let (c, h) = fakes::ctx(d.path(), vars);
    (d, c, h)
}
fn map(v: Value) -> Map {
    v.as_object().unwrap().clone()
}

// ------------------------------------------------------------------ click filter

const LEFT: u16 = 0x110;
const MIDDLE: u16 = 0x112;
const SIDE: u16 = 0x113;
const SYN: Event = (0, 0, 0);

fn logic(debounce_ms: i64, click_lock_ms: i64, remap: Value) -> Logic {
    Logic::new(&Rules { debounce_ms, click_lock_ms, remap: map(remap), ..Rules::default() })
}
fn feed(l: &mut Logic, e: Event, t: f64) -> Vec<Event> {
    let mut o = vec![];
    l.feed(e, t, &mut o);
    o
}
fn tick(l: &mut Logic, t: f64) -> Vec<Event> {
    let mut o = vec![];
    l.tick(t, &mut o);
    o
}

#[test]
fn movement_passes_untouched() {
    let mut l = logic(50, 0, json!({}));
    for e in [(2, 0, 5), (2, 8, -1), (4, 4, 0x90001), SYN] {
        assert_eq!(feed(&mut l, e, 0.0), [e]);
    }
    assert_eq!(l.deadline(), None);
}

/// Physical edges as (ms, value) in, what the desktop gets as (ms, value) out.
fn clicks(debounce: i64, edges: &[(i32, i32)]) -> (Vec<(i32, i32)>, Logic) {
    let mut l = logic(debounce, 0, json!({}));
    let (mut out, mut i) = (vec![], 0);
    for ms in 0..1000 {
        let t = f64::from(ms) / 1000.0;
        let mut got = tick(&mut l, t + 1e-6);
        while i < edges.len() && edges[i].0 == ms {
            got.extend(feed(&mut l, (1, LEFT, edges[i].1), t));
            i += 1;
        }
        out.extend(got.iter().filter(|e| e.0 == 1).map(|e| (ms, e.2)));
    }
    (out, l)
}

#[test]
fn a_normal_click_passes_at_once() {
    for ms in [0, 1, 25, 80] {
        assert_eq!(
            clicks(ms, &[(0, 1), (60, 0), (200, 1), (260, 0)]).0,
            [(0, 1), (60, 0), (200, 1), (260, 0)],
            "{ms}"
        );
    }
    // bounces at both ends don't change that
    let ends = [(0, 1), (2, 0), (3, 1), (80, 0), (82, 1), (83, 0), (200, 1), (260, 0)];
    let (out, l) = clicks(1, &ends);
    assert_eq!(out, [(0, 1), (80, 0), (200, 1), (260, 0)]);
    assert_eq!((l.clicks, l.passed, l.stopped(), l.hold()), (4, 2, 2, 0.0));
}

#[test]
fn a_button_that_opens_in_the_middle_of_a_click_learns_to_wait() {
    // the first gap can't be told from a release, but what follows isn't a new click; the next
    // gaps are known
    let worn = [(0, 1), (60, 0), (68, 1), (120, 0), (300, 1), (360, 0), (367, 1), (420, 0), (600, 1), (650, 0)];
    let (out, l) = clicks(1, &worn);
    assert_eq!(out, [(0, 1), (60, 0), (300, 1), (433, 0), (600, 1), (663, 0)]);
    assert!((l.hold() - 0.013).abs() < 1e-9 && (l.last_gap().unwrap() - 0.007).abs() < 1e-9);
    assert_eq!((l.clicks, l.passed, l.stopped()), (5, 3, 2));
    // another button of the same mouse doesn't wait
    let mut l = l;
    feed(&mut l, (1, SIDE, 1), 2.0);
    assert_eq!(feed(&mut l, (1, SIDE, 0), 2.1), [(1, SIDE, 0)]);
}

#[test]
fn a_release_never_waits_longer_than_15_ms() {
    let (_, mut l) = clicks(80, &[(0, 1), (100, 0), (114, 1), (300, 0)]);
    assert_eq!(l.hold(), 0.015);
    feed(&mut l, (1, LEFT, 1), 2.0);
    feed(&mut l, (1, LEFT, 0), 2.1);
    assert!((l.deadline().unwrap() - 2.115).abs() < 1e-9);
    tick(&mut l, 2.2);
    // a button that got better, or was cleaned, stops waiting
    for i in 0..310 {
        let t = 3.0 + f64::from(i);
        feed(&mut l, (1, LEFT, 1), t);
        feed(&mut l, (1, LEFT, 0), t + 0.1);
        tick(&mut l, t + 0.2);
    }
    assert_eq!(l.hold(), 0.0);
}

#[test]
fn the_chosen_time_only_judges_a_new_press() {
    let fast = [(0, 1), (40, 0), (73, 1), (107, 0), (140, 1), (180, 0)]; // 15 a second
    assert_eq!(clicks(30, &fast).0, fast);
    // at 80 ms all of these are one click, and so is one 50 ms later, however long it is
    let (out, l) = clicks(80, &fast);
    assert_eq!((out, l.stopped()), (vec![(0, 1), (40, 0)], 2));
    assert_eq!(clicks(80, &[(0, 1), (40, 0), (90, 1), (200, 0)]).0, [(0, 1), (40, 0)]);
    // unless the button stays down: then something is being dragged
    assert_eq!(clicks(80, &[(0, 1), (40, 0), (90, 1), (700, 0)]).0, [(0, 1), (40, 0), (340, 1), (700, 0)]);
}

/// The switch in the window. One click never counts as two, not even the first time a switch
/// opens in the middle of one, and two clicks on purpose always count.
#[test]
fn switched_on_one_click_is_one_click() {
    for gap in [2, 7, 14] {
        let worn = [(0, 1), (60, 0), (60 + gap, 1), (130, 0)];
        assert_eq!(clicks(12, &worn).0, [(0, 1), (60, 0)], "{gap}");
    }
    // the slider counts: 20 ms gets past 12, not past 30
    let long = [(0, 1), (60, 0), (80, 1), (150, 0)];
    assert_eq!(clicks(12, &long).0.len(), 4);
    assert_eq!(clicks(30, &long).0, [(0, 1), (60, 0)]);
    let double = [(0, 1), (50, 0), (90, 1), (140, 0)];
    assert_eq!(clicks(12, &double).0, double);
    // without the switch, for example only for remapped buttons: as the desktop does it
    assert_eq!(clicks(0, &[(0, 1), (60, 0), (67, 1), (130, 0)]).0.len(), 4);
}

/// Without this a filter that runs only for a remapped button would be worse than none: libinput's own
/// 25 ms don't apply to a virtual mouse.
#[test]
fn without_a_time_it_is_as_strict_as_the_desktop() {
    let edges = [(0, 1), (4, 0), (22, 1), (100, 0), (118, 1), (120, 0)];
    let (out, l) = clicks(0, &edges);
    assert_eq!((out, l.stopped()), (vec![(0, 1), (100, 0)], 2));
    // 18 ms apart and held: only late, not lost
    assert_eq!(clicks(0, &[(0, 1), (100, 0), (118, 1), (200, 0)]).0, [(0, 1), (100, 0), (125, 1), (200, 0)]);
    // with a time, that time decides, and at once
    assert_eq!(clicks(5, &[(0, 1), (100, 0), (118, 1), (200, 0)]).0, [(0, 1), (100, 0), (118, 1), (200, 0)]);
    assert_eq!(clicks(30, &edges).0, [(0, 1), (100, 0)]);
}

/// Any switch, any time: a press goes through in the moment it is made or, when it is too soon after the
/// last one, not at all (after 250 ms it is a drag). A release waits at most 15 ms, and only on a switch
/// that was seen opening in the middle of a click, or when the whole click was under 25 ms.
#[test]
fn single_clicks_never_make_a_press_wait() {
    let mut seed = 3u64;
    let mut dice = |lo: i32, hi: i32| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        lo + ((seed >> 33) % (hi - lo) as u64) as i32
    };
    for round in 0..600 {
        let time = [5, 12, 30, 80, 300][round % 5];
        let (mut edges, mut t) = (vec![], 0);
        while t < 600 {
            edges.push((t, 1));
            t += dice(1, 120);
            edges.push((t, 0));
            t += dice(1, 90);
        }
        let (out, _) = clicks(time, &edges);
        for &(at, v) in &out {
            let real = |ms: i32| edges.contains(&(ms, v));
            if v == 1 {
                assert!(real(at) || real(at - 250), "{time} ms: a press at {at} {edges:?}");
            } else {
                let short = edges.contains(&(at - 25, 1)) || out.contains(&(at - 25, 1));
                assert!((at - 15..=at).any(real) || short, "{time} ms: a release at {at} {edges:?}");
            }
        }
    }
    // a healthy switch: the release goes through in its own moment as well
    let healthy: Vec<_> = (0..9).flat_map(|i| [(i * 100, 1), (i * 100 + 26, 0)]).collect();
    assert_eq!(clicks(30, &healthy).0, healthy);
}

/// In butterfly mode nothing is ever held back, whatever was learned about the switch before.
#[test]
fn a_worn_switch_holds_nothing_in_butterfly() {
    let one = Rules { debounce_ms: 30, ..Rules::default() };
    let (_, mut l) = clicks(30, &[(0, 1), (100, 0), (110, 1), (300, 0)]);
    assert_eq!(l.hold(), 0.015);
    l.update(&one, &butterfly(), 1.5, &mut vec![]);
    assert_eq!(l.hold(), 0.0);
    feed(&mut l, (1, LEFT, 1), 2.0);
    assert_eq!(feed(&mut l, (1, LEFT, 0), 2.1), [(1, LEFT, 0)]);
    // it is the same switch when single clicks come back
    l.update(&butterfly(), &one, 2.5, &mut vec![]);
    assert_eq!(l.hold(), 0.015);
}

fn butterfly() -> Rules {
    Rules { every: true, ..Rules::default() }
}

/// Two fingers on one button: 15 to 25 presses a second, the button up for only 5 to 30 ms.
#[test]
fn butterfly_passes_every_press_at_once() {
    for rate in [15, 20, 25] {
        for up in [1, 5, 10, 20, 30] {
            let mut l = Logic::new(&butterfly());
            for i in 0..200 {
                let t = f64::from(i) / f64::from(rate);
                assert_eq!(feed(&mut l, (1, LEFT, 1), t), [(1, LEFT, 1)]);
                assert_eq!(l.deadline(), None);
                let t = t + 1.0 / f64::from(rate) - f64::from(up) / 1000.0;
                assert_eq!(feed(&mut l, (1, LEFT, 0), t), [(1, LEFT, 0)]);
            }
            assert_eq!((l.clicks, l.passed, l.stopped(), l.deadline()), (200, 200, 0, None), "{rate} {up}");
        }
    }
    // a time of 0 is not the same: that does what the desktop does by itself
    let (out, l) = clicks(0, &[(0, 1), (40, 0), (50, 1), (60, 0), (100, 1), (140, 0)]);
    assert_eq!((out.len(), l.stopped()), (4, 1));
}

#[test]
fn click_modes_switch_with_a_button_held() {
    let one = Rules { debounce_ms: 30, ..Rules::default() };
    // held through both switches: neither lost nor pressed again
    let (mut l, mut out) = (Logic::new(&one), vec![]);
    feed(&mut l, (1, LEFT, 1), 1.0);
    l.update(&one, &butterfly(), 1.1, &mut out);
    l.update(&butterfly(), &one, 1.2, &mut out);
    assert_eq!(out, []);
    assert_eq!(feed(&mut l, (1, LEFT, 0), 1.3), [(1, LEFT, 0)]);
    // what was held back at that moment is settled the way the button is now
    feed(&mut l, (1, LEFT, 1), 2.0);
    assert_eq!(feed(&mut l, (1, LEFT, 0), 2.01), []);
    l.update(&one, &butterfly(), 2.02, &mut out);
    assert_eq!(out, [(1, LEFT, 0), SYN]);
    out.clear();
    l.update(&butterfly(), &one, 2.03, &mut out);
    assert_eq!(feed(&mut l, (1, LEFT, 1), 2.032), []); // one press again: this is still the click before
    l.update(&one, &butterfly(), 2.04, &mut out);
    assert_eq!(out, [(1, LEFT, 1), SYN]);
    assert_eq!(feed(&mut l, (1, LEFT, 0), 2.05), [(1, LEFT, 0)]);
    assert_eq!((l.clicks, l.passed, l.deadline()), (3, 3, None));
}

/// Whatever is pressed and switched when: no button stays down, and nothing is made up.
#[test]
fn switching_modes_at_random_leaves_nothing_stuck() {
    let one = Rules { debounce_ms: 30, ..Rules::default() };
    let mut seed = 7u64;
    let mut dice = |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    for _ in 0..300 {
        let (mut l, mut now, mut t, mut held) = (Logic::new(&one), one.clone(), 1.0, false);
        let (mut out, mut down, mut presses) = (vec![], false, 0);
        for _ in 0..60 {
            t += dice(60) as f64 / 1000.0;
            l.tick(t, &mut out);
            if dice(4) == 0 {
                let new = if now == one { butterfly() } else { one.clone() };
                l.update(&now, &new, t, &mut out);
                now = new;
            } else {
                held = !held;
                presses += u64::from(held);
                l.feed((1, LEFT, held.into()), t, &mut out);
            }
        }
        if held {
            l.feed((1, LEFT, 0), t + 0.01, &mut out);
        }
        l.tick(t + 1.0, &mut out);
        let mut passed = 0;
        for e in out.iter().filter(|e| e.0 == 1) {
            assert_ne!(down, e.2 == 1, "the same edge twice");
            down = e.2 == 1;
            passed += u64::from(down);
        }
        assert!(!down && passed <= presses && l.passed == passed && l.deadline().is_none());
    }
}

/// The click test in the window: what became of each press, and how long the button was up before it.
#[test]
fn each_press_is_remembered_with_its_gap() {
    let seen = |l: &Logic| {
        l.recent()
            .iter()
            .flatten()
            .map(|c| (c.gap.map(|g| (g * 1000.0).round() as i64), c.passed))
            .collect::<Vec<_>>()
    };
    let edges = [(0, 1), (60, 0), (67, 1), (130, 0), (330, 1), (390, 0), (510, 1), (560, 0), (600, 1), (950, 0)];
    let (_, l) = clicks(80, &edges);
    // the last one came too soon, but was held: something is being dragged
    assert_eq!(seen(&l), [(None, true), (Some(7), false), (Some(200), true), (Some(120), true), (Some(40), true)]);
    let (_, l) = clicks(300, &edges[..8]);
    assert_eq!(seen(&l), [(None, true), (Some(7), false), (Some(200), false), (Some(120), false)]);
    let mut l = Logic::new(&butterfly());
    for i in 0..40 {
        feed(&mut l, (1, LEFT, 1), f64::from(i) * 0.05);
        feed(&mut l, (1, LEFT, 0), f64::from(i) * 0.05 + 0.04);
    }
    assert!(seen(&l).len() <= 12 && seen(&l).iter().all(|c| *c == (Some(10), true)));
}

#[test]
fn the_click_mode_is_one_switch_that_never_loses_the_time() {
    use clickmode::Mode::{Butterfly, Off, Single};
    use clickmode::{mode, set_mode};
    let time = |s: &Map| settings::entry(s, "*").map_or(0, |e| crate::pyjson::int(e.get("debounce_ms")));
    // off, the way older versions wrote it
    let mut s = map(json!({"*": {"speed": -0.7, "debounce_ms": 0}}));
    assert_eq!((mode(&s), filter::wanted(&s)), (Off, false));
    assert_eq!((clickmode::next(&s), filter::rules_for(&s, "M", "usb-1").every), (Butterfly, false));
    set_mode(&mut s, Single);
    assert_eq!((mode(&s), time(&s), clickmode::next(&s)), (Single, 30, Butterfly));
    settings::entry_mut(&mut s, "*").insert("debounce_ms".into(), 45.into());
    for _ in 0..3 {
        set_mode(&mut s, Butterfly);
        assert_eq!((mode(&s), time(&s), filter::wanted(&s)), (Butterfly, 0, true)); // 0: the Python filter blocks nothing then
        let r = filter::rules_for(&s, "M", "usb-1");
        assert_eq!((r.every, r.debounce_ms, r.any()), (true, 0, true));
        assert!(!filter::rules_for(&s, "Touchpad", "i8042/serio1").any());
        set_mode(&mut s, Butterfly); // twice changes nothing
        set_mode(&mut s, Single);
        assert_eq!((mode(&s), time(&s)), (Single, 45));
    }
    assert_eq!(s["*"]["speed"], -0.7);
    // a time that blocks next to nothing isn't worth bringing back
    settings::entry_mut(&mut s, "*").insert("debounce_ms".into(), 5.into());
    set_mode(&mut s, Butterfly);
    set_mode(&mut s, Single);
    assert_eq!(time(&s), 30);
    // a mouse with a time of its own follows the switch too, and keeps that time
    let mut s = map(json!({"*": {}, "m": {"debounce_ms": 60}}));
    assert_eq!(mode(&s), Single);
    set_mode(&mut s, Butterfly);
    assert_eq!(mode(&s), Butterfly);
    assert!(filter::rules_for(&s, "M", "usb-1").every && filter::rules_for(&s, "M", "usb-1").debounce_ms == 0);
    set_mode(&mut s, Single);
    assert_eq!((filter::rules_for(&s, "M", "usb-1").debounce_ms, time(&s)), (60, 0));
}

#[test]
fn a_profile_never_changes_the_click_mode() {
    let (_d, ctx, _) = temp(&[]);
    let mut state = map(json!({"*": {"speed": 0.1, "debounce_ms": 45}}));
    clickmode::set_mode(&mut state, clickmode::Mode::Butterfly);
    settings::save(&ctx, &state).unwrap();
    let p = json!({"profiles": {"G": {"classes": ["x"], "settings": {"debounce_ms": 80, "butterfly": false}}}, "manual": null});
    Profiles::from_map(map(p)).save(&ctx).unwrap();
    let mut d = Daemon::new(&ctx, Box::new(Unsupported), Box::new(|| None));
    d.on_focus("x".into());
    d.toggle_gaming();
    assert_eq!(settings::load(&ctx), state);
    let p = Profiles::load(&ctx);
    let on = crate::profiles::effective(&state, &p, Some("G"));
    assert_eq!(clickmode::mode(&on), clickmode::Mode::Butterfly);
}

#[test]
fn a_remapped_button_is_debounced_too() {
    let mut l = logic(20, 0, json!({"BTN_SIDE": {"type": "button", "code": "BTN_MIDDLE"}}));
    assert_eq!(feed(&mut l, (1, SIDE, 1), 0.0), [(1, MIDDLE, 1)]);
    assert_eq!(feed(&mut l, (1, SIDE, 0), 0.01), []);
    assert_eq!(l.deadline(), Some(0.025));
    assert_eq!(tick(&mut l, 0.025), [(1, MIDDLE, 0), SYN]);
}

#[test]
fn settings_change_while_a_button_is_held() {
    let side = |k: &str| json!({"BTN_SIDE": {"type": "key", "keys": k}});
    let rules = |d, c, r: Value| Rules { debounce_ms: d, click_lock_ms: c, remap: map(r), ..Rules::default() };
    let (a, b) = (rules(5, 300, side("a")), rules(60, 0, side("b")));
    let mut l = Logic::new(&a);
    feed(&mut l, (1, LEFT, 1), 0.0);
    feed(&mut l, (1, LEFT, 0), 0.5);
    assert_eq!(tick(&mut l, 0.6), []); // click-lock keeps it down
    feed(&mut l, (1, SIDE, 1), 1.0);
    let mut out = vec![];
    l.update(&a, &b, 1.05, &mut out);
    assert_eq!(out, [(1, 30, 0), (1, LEFT, 0), SYN]); // nothing stays behind
    feed(&mut l, (1, SIDE, 0), 1.1);
    tick(&mut l, 1.2);
    assert_eq!(feed(&mut l, (1, SIDE, 1), 1.5), [(1, 48, 1)]);
    // only another time: a held button isn't touched
    let (c, mut out) = (rules(9, 0, side("b")), vec![]);
    l.update(&b, &c, 1.55, &mut out);
    assert_eq!(out, []);
    assert_eq!(feed(&mut l, (1, SIDE, 0), 1.6), [(1, 48, 0)]);
}

#[test]
fn stopping_releases_everything_it_holds() {
    let mut l = logic(0, 300, json!({"BTN_SIDE": {"type": "key", "keys": "ctrl+c"}}));
    feed(&mut l, (1, SIDE, 1), 0.0);
    feed(&mut l, (1, LEFT, 1), 0.0);
    assert_eq!(feed(&mut l, (1, LEFT, 0), 1.0), []); // click-lock keeps it down
    assert_eq!(l.deadline(), None);
    let mut out = vec![];
    l.release(&mut out);
    assert_eq!(out, [(1, 29, 0), (1, 46, 0), (1, LEFT, 0), SYN]);
    out.clear();
    l.release(&mut out);
    assert_eq!(out, []);
}

#[test]
fn a_macro_is_typed_in_its_own_time_without_holding_up_the_mouse() {
    let mut l = logic(0, 0, json!({"BTN_SIDE": {"type": "macro", "text": "a{wait 100}b"}}));
    assert_eq!(feed(&mut l, (1, SIDE, 1), 1.0), []);
    assert_eq!(tick(&mut l, 1.0), [(1, 30, 1), SYN, (1, 30, 0), SYN]);
    assert_eq!(feed(&mut l, (2, 0, 3), 1.01), [(2, 0, 3)]);
    assert!((l.deadline().unwrap() - 1.108).abs() < 1e-9);
    assert_eq!(tick(&mut l, 1.05), []);
    assert_eq!(tick(&mut l, 1.2), [(1, 48, 1), SYN, (1, 48, 0), SYN]);
    assert_eq!(l.deadline(), None);
}

#[test]
fn lost_events_never_leave_a_button_down() {
    for debounce in [0, 20] {
        let mut l = logic(debounce, 0, json!({}));
        feed(&mut l, (1, LEFT, 1), 0.0);
        let mut out = vec![];
        l.resync(LEFT, 0, 1.0, &mut out); // the release was in the part the kernel dropped
        l.resync(SIDE, 0, 1.0, &mut out);
        l.tick(1.1, &mut out);
        assert_eq!(out.iter().filter(|e| **e != SYN).collect::<Vec<_>>(), [&(1, LEFT, 0)]);
    }
}

#[test]
fn commands_are_started_once_per_press() {
    let mut l = logic(0, 0, json!({"BTN_SIDE": {"type": "command", "cmd": "true"}}));
    feed(&mut l, (1, SIDE, 1), 0.0);
    feed(&mut l, (1, SIDE, 0), 0.1);
    assert_eq!(l.commands, ["true"]);
}

/// Random bounces, remaps and click-lock: whatever comes in, once the mouse is at rest and
/// click-lock is off, nothing stays pressed.
#[test]
fn no_sequence_leaves_a_button_stuck() {
    let mut seed = 7u32;
    let mut rnd = |n: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) % n
    };
    for round in 0..300 {
        let mut l = logic(i64::from(rnd(4)) * 15, 0, json!({"BTN_SIDE": {"type": "key", "keys": "ctrl+c"}}));
        let (mut t, mut real, mut seen) = (0.0, HashMap::new(), HashMap::new());
        let mut out = vec![];
        for _ in 0..40 {
            t += f64::from(rnd(30)) / 1000.0;
            let b = [LEFT, MIDDLE, SIDE][rnd(3) as usize];
            let v = 1 - real.get(&b).copied().unwrap_or(0);
            real.insert(b, v);
            l.tick(t, &mut out);
            l.feed((1, b, v), t, &mut out);
        }
        for (b, _) in real.iter().filter(|x| *x.1 == 1) {
            l.feed((1, *b, 0), t, &mut out);
        }
        for _ in 0..5 {
            t += 0.1;
            l.tick(t, &mut out);
        }
        for (ty, c, v) in out {
            if ty == 1 {
                seen.insert(c, v);
            }
        }
        assert!(seen.values().all(|v| *v == 0), "round {round}: {seen:?}");
    }
}

// ------------------------------------------------------------------ providers

type Props = Arc<Mutex<HashMap<(String, String, String), Val>>>;

#[derive(Clone, Default)]
struct FakeBus {
    props: Props,
    log: Arc<Mutex<Vec<String>>>,
}
impl Bus for FakeBus {
    fn get(&mut self, p: &str, i: &str, k: &str) -> Option<Val> {
        self.props.lock().unwrap().get(&(p.into(), i.into(), k.into())).cloned()
    }
    fn set(&mut self, p: &str, i: &str, k: &str, v: Val) -> Res<()> {
        self.log.lock().unwrap().push(format!("{p} {i}.{k} = {v:?}"));
        Ok(())
    }
    fn call(&mut self, p: &str, _: &str, m: &str) -> Res<()> {
        self.log.lock().unwrap().push(format!("{p} {m}()"));
        Ok(())
    }
}

fn ratbag() -> FakeBus {
    use Val::*;
    let b = FakeBus::default();
    let t = |s: &str| Text(s.into());
    let l = |v: &[&str]| List(v.iter().map(|s| Text(s.to_string())).collect());
    let n = |v: &[u32]| List(v.iter().map(|u| U(*u)).collect());
    let set = |p: &str, i: &str, k: &str, v: Val| {
        b.props.lock().unwrap().insert((p.into(), i.into(), k.into()), v);
    };
    set("/d", "Device", "Name", t("Logitech G Pro"));
    set("/d", "Device", "Model", t("usb:046d:c08b:0"));
    set("/d", "Device", "Profiles", l(&["/p0", "/p1"]));
    set("/p1", "Profile", "IsActive", Bool(true));
    set("/p1", "Profile", "Leds", l(&["/l"]));
    set("/l", "Led", "Modes", n(&[0, 1, 2, 3]));
    set("/p1", "Profile", "Resolutions", l(&["/r0", "/r1"]));
    set("/r1", "Resolution", "IsActive", Bool(true));
    set("/r1", "Resolution", "Resolution", Struct(vec![U(1600), U(1600)]));
    set("/r1", "Resolution", "Resolutions", n(&[400, 800, 1600]));
    set("/p1", "Profile", "ReportRates", n(&[125, 500, 1000]));
    set("/p1", "Profile", "ReportRate", U(1000));
    set("/p1", "Profile", "Buttons", l(&["/b0", "/b1"]));
    for (p, i, m) in [("/b0", 0, (1, 1)), ("/b1", 1, (3, 30))] {
        set(p, "Button", "Index", U(i));
        set(p, "Button", "Mapping", Struct(vec![U(m.0), U(m.1)]));
    }
    b
}

#[test]
fn ratbag_reads_the_active_profile() {
    let mut m = RatbagMouse::new(ratbag(), "/d");
    let (c, i) = (m.info().caps, m.info().clone());
    assert!(c.lighting && c.effects && c.dpi && c.rate && c.buttons);
    assert_eq!((i.name.as_str(), i.id.as_str()), ("Logitech G Pro", "ratbag:usb:046d:c08b:0"));
    assert_eq!(i.effects, ["Solid", "Colour cycle", "Breathing"]);
    assert_eq!((m.dpi(), m.dpi_choices(), m.rate()), (Some(1600), vec![400, 800, 1600], Some(1000)));
    assert_eq!(m.buttons(), [(0, "button:1".to_owned()), (1, "key:30".to_owned())]);
}

#[test]
fn ratbag_writes_then_commits() {
    let bus = ratbag();
    let mut m = RatbagMouse::new(bus.clone(), "/d");
    let mut said = |f: &mut dyn FnMut(&mut RatbagMouse<FakeBus>) -> Res<()>| {
        bus.log.lock().unwrap().clear();
        f(&mut m).unwrap();
        bus.log.lock().unwrap().join("; ")
    };
    assert_eq!(
        said(&mut |m| m.set_dpi(800)),
        "/r1 Resolution.Resolution = Variant(Struct([U(800), U(800)])); /d Commit()"
    );
    assert_eq!(said(&mut |m| m.set_rate(500)), "/p1 Profile.ReportRate = U(500); /d Commit()");
    assert_eq!(
        said(&mut |m| m.set_button(1, "button:4")),
        "/b1 Button.Mapping = Struct([U(1), Variant(U(4))]); /d Commit()"
    );
    let l = Light { rgb: (255, 0, 9), brightness: 50, effect: Some("Breathing".into()), on: true };
    let want =
        "/l Led.Mode = U(3); /l Led.Color = Struct([U(255), U(0), U(9)]); /l Led.Brightness = U(128); /d Commit()";
    assert_eq!(said(&mut |m| m.set_light(&l, true)), want);
    let off = Light { on: false, ..l };
    assert_eq!(said(&mut |m| m.set_light(&off, true)), "/l Led.Mode = U(0); /d Commit()");
    assert!(m.set_button(9, "none").is_err());
}

#[test]
fn a_mouse_from_two_providers_is_listed_once() {
    let dev = |name: &str, provider| -> Box<dyn Device> {
        Box::new(FakeMouse::new(Info { name: name.into(), provider, ..Info::default() }, Log::default()))
    };
    let out = merge(vec![
        vec![dev("HyperX Pulsefire Haste", "a")],
        vec![dev("Logitech G403", "b"), dev("Logitech G403", "b")],
        vec![
            dev("HP, Inc HyperX Pulsefire Haste", "c"),
            dev("Logitech G403 Gaming Mouse", "c"),
            dev("Razer Viper", "c"),
        ],
    ]);
    let p: Vec<_> = out.iter().map(|d| d.info().provider).collect();
    assert_eq!(p, ["a", "b", "b", "c"]);
}

struct Tape(Arc<Mutex<Vec<usize>>>);
impl Wire for Tape {
    fn send(&mut self, ops: &[Op]) -> std::io::Result<()> {
        self.0.lock().unwrap().push(ops.len());
        Ok(())
    }
}

#[test]
fn hyperx_shows_with_three_packets_and_saves_with_the_long_sequence() {
    let tape = Arc::new(Mutex::new(vec![]));
    let mut m = devices::native::HyperXHaste::new(Box::new(Tape(tape.clone())), true);
    m.set_light(&Light::default(), false).unwrap();
    m.set_light(&Light::default(), true).unwrap();
    assert_eq!(*tape.lock().unwrap(), [3, 208]);
    assert!(m.info().native() && m.set_dpi(800).is_err());
}

#[test]
fn a_software_effect_plays_about_8_frames_a_second_and_ends_without_another() {
    let light =
        effects::with_defaults(&map(json!({"color": "00ff00", "brightness": 50, "soft_effect": "breathing"})));
    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    let p = effects::Player::start(
        light,
        Box::new(|| true),
        Box::new(move |c| {
            s.lock().unwrap().push(c);
            Ok(())
        }),
    );
    std::thread::sleep(std::time::Duration::from_millis(1050));
    let n = seen.lock().unwrap().len();
    drop(p);
    assert!((5..=10).contains(&n), "{n}");
    assert_eq!(seen.lock().unwrap().len(), n); // the mouse goes back to its stored colour by itself
}

#[test]
fn a_software_effect_sends_nothing_while_the_mouse_is_used() {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
    let (used, sent) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicU32::new(0)));
    let (u, s) = (used.clone(), sent.clone());
    let light = effects::with_defaults(&map(json!({"soft_effect": "rainbow"})));
    let show = Box::new(move |_| {
        s.fetch_add(1, SeqCst);
        Ok(())
    });
    let p = effects::Player::start(light, Box::new(move || !u.load(SeqCst)), show);
    let wait = || std::thread::sleep(std::time::Duration::from_millis(400));
    wait();
    assert_eq!(sent.load(SeqCst), 0);
    used.store(false, SeqCst);
    wait();
    assert!(sent.load(SeqCst) > 0);
    used.store(true, SeqCst);
    wait();
    let before = sent.load(SeqCst);
    drop(p); // not even the last frame
    assert_eq!(sent.load(SeqCst), before);
}

// ------------------------------------------------------------------ background service

/// Remembers the "every mouse" settings it was given.
struct Recorder(Arc<Mutex<Vec<Map>>>);
impl Backend for Recorder {
    fn name(&self) -> &'static str {
        "test"
    }
    fn mice(&self, _: &Ctx) -> Vec<String> {
        vec![]
    }
    fn apply(&self, _: &Ctx, state: &Map) -> Res<()> {
        self.0.lock().unwrap().push(settings::merged(state, ALL));
        Ok(())
    }
}

fn haste(log: &Log) -> Box<dyn Device> {
    Box::new(FakeMouse::haste(log.clone()))
}

#[test]
fn profiles_follow_the_focused_app() {
    let (_d, ctx, _) = temp(&[]);
    settings::save(&ctx, &map(json!({"*": {"speed": 0.5}}))).unwrap();
    let p = json!({"profiles": {"Slow": {"classes": ["krita"], "settings": {"speed": -0.5}}}, "manual": null});
    Profiles::from_map(map(p)).save(&ctx).unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let mut d = Daemon::new(&ctx, Box::new(Recorder(seen.clone())), Box::new(|| None));
    d.reconsider(true);
    for c in ["krita", "krita", "kitty"] {
        d.on_focus(c.into());
    }
    let speeds: Vec<_> = seen.lock().unwrap().iter().map(|m| m["speed"].as_f64().unwrap()).collect();
    assert_eq!(speeds, [0.5, -0.5, 0.5]);
    d.toggle_gaming();
    assert_eq!(d.active.as_deref(), Some("Gaming"));
    assert_eq!(seen.lock().unwrap().last().unwrap()["accel"], "flat");
    d.poll(); // our own write isn't news
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[test]
fn a_profile_dpi_goes_back_to_the_old_one() {
    let (_d, ctx, _) = temp(&[]);
    let p = json!({"profiles": {"G": {"classes": ["x"], "settings": {"dpi": 1600}}}, "manual": null});
    Profiles::from_map(map(p)).save(&ctx).unwrap();
    let log = Log::default();
    let l = log.clone();
    let find = Box::new(move || Some(Box::new(FakeMouse::gaming(l.clone())) as Box<dyn Device>));
    let mut d = Daemon::new(&ctx, Box::new(Unsupported), find);
    d.on_focus("x".into());
    assert_eq!(Profiles::load(&ctx).0["base_dpi"], 800);
    d.on_focus("y".into());
    assert_eq!(log.take(), ["dpi 1600", "dpi 800"]);
}

#[test]
fn the_colour_follows_the_power_profile() {
    let (_d, ctx, _) = temp(&[]);
    let file = ctx.root.join("sys/firmware/acpi/platform_profile");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "balanced\n").unwrap();
    let light = |on: bool| {
        let v = json!({"color": "ffffff", "power": {"enabled": on, "colors": {"quiet": "00ff00"}}});
        settings::write_atomic(&effects::light_file(&ctx), &dumps(&v)).unwrap();
    };
    light(false);
    let log = Log::default();
    let l = log.clone();
    let mut d = Daemon::new(&ctx, Box::new(Unsupported), Box::new(move || Some(haste(&l))));
    d.poll();
    assert_eq!(log.take(), Vec::<String>::new()); // off: the mouse isn't even looked for
    light(true);
    d.poll();
    let now = |d: &mut Daemon| {
        d.poll();
        keep::pending(&ctx).map(hyperx::hex).unwrap_or_default()
    };
    assert_eq!(now(&mut d), "3584e4");
    std::fs::write(&file, "low-power\n").unwrap();
    assert_eq!(now(&mut d), "00ff00");
    power::push(&ctx, "turbo").unwrap();
    assert_eq!(now(&mut d), "e01b24");
    power::push(&ctx, "auto").unwrap();
    assert_eq!(now(&mut d), "00ff00");
    assert_eq!(log.take(), Vec::<String>::new()); // all of it waits until the mouse rests
}

/// A HyperX forgets a shown colour after a few seconds.
#[test]
fn a_profiles_colour_stays_while_the_profile_is_on() {
    let (_d, ctx, _) = temp(&[]);
    let p =
        json!({"profiles": {"G": {"classes": ["x"], "settings": {"light": {"rgb": [255, 0, 0]}}}}, "manual": null});
    Profiles::from_map(map(p)).save(&ctx).unwrap();
    let log = Log::default();
    let l = log.clone();
    let mut d = Daemon::new(&ctx, Box::new(Unsupported), Box::new(move || Some(haste(&l))));
    d.resting = Box::new(|| false);
    d.on_focus("x".into());
    d.poll();
    assert_eq!(log.take(), Vec::<String>::new()); // the mouse is in use
    d.resting = Box::new(|| true);
    d.poll();
    d.poll();
    assert_eq!(log.take(), ["show #ff0000 100% on"; 2]);
    keep::queue(&ctx, (0, 0, 255)).unwrap();
    d.poll(); // a colour being chosen right now goes first
    d.on_focus("y".into());
    d.poll();
    assert_eq!(log.take(), Vec::<String>::new());
}

/// When `Plan` stores what, for these choices (time in ms, colour); `picked`: by hand. The time without a
/// touch is given over time, in seconds.
fn stores(choices: &[(i32, Rgb)], picked: bool, still: &dyn Fn(f64) -> Option<f64>) -> Vec<(i32, Rgb)> {
    let (mut p, mut out, mut want) = (keep::Plan::default(), vec![], None);
    for ms in (0..60_000).step_by(50) {
        want = choices.iter().find(|c| c.0 == ms).map(|c| c.1).or(want);
        let t = f64::from(ms) / 1000.0;
        if want.is_some_and(|w| p.store_now(t, w, picked, still(t))) {
            out.extend(want.take().map(|w| (ms, w))); // nothing is left to do until the next choice
        }
    }
    out
}

/// Storing stops the pointer for about a second, so it happens once, and soon enough to belong to the choice.
#[test]
fn a_picked_colour_is_stored_once_in_the_first_pause() {
    let (off, red, blue) = ((0, 0, 0), (255, 0, 0), (0, 0, 255));
    let one = |still: &dyn Fn(f64) -> Option<f64>| stores(&[(0, red)], true, still);
    // a hand that rests already, one that lets go after a second, one that never does, and no way to know
    assert_eq!(one(&|t| Some(t + 9.0)), [(700, red)]);
    assert_eq!(one(&|t| Some((t - 1.0 + 1e-9).max(0.0))), [(1250, red)]);
    assert_eq!(one(&|_| Some(0.0)), [(2000, red)]);
    assert_eq!(one(&|_| None), [(2000, red)]);
    // dragged or clicked through many colours for six seconds, moving or resting: only the last one, once
    let many: Vec<_> = (0..20).map(|i| (i * 300, (i as u8, 9, 9))).chain([(6000, blue)]).collect();
    assert_eq!(stores(&many, true, &|_| Some(0.0)), [(8000, blue)]);
    assert_eq!(stores(&many, true, &|t| Some(t + 9.0)), [(6700, blue)]);
    // off, and on again before that
    assert_eq!(stores(&[(0, off), (200, red)], true, &|t| Some(t + 9.0)), [(900, red)]);
    // two choices far apart are two
    assert_eq!(stores(&[(0, off), (5000, red)], true, &|_| Some(0.0)), [(2000, off), (7000, red)]);
}

/// The power profile's colour, or one left over from a crash: nobody expects the pointer to stop now.
#[test]
fn a_colour_nobody_picked_waits_until_the_mouse_is_left_alone() {
    let red = (255, 0, 0);
    let one = |still: &dyn Fn(f64) -> Option<f64>| stores(&[(0, red)], false, still);
    assert_eq!(one(&|t| Some((t - 3.0 + 1e-9).max(0.0))), [(23_000, red)]);
    assert_eq!(one(&|t| Some(t % 15.0)), []); // the pauses of somebody who is using the mouse
    assert_eq!(one(&|t| Some(t + 30.0)), [(700, red)]);
    assert_eq!(one(&|_| None), [(20_000, red)]);
}

/// A HyperX as far as storing goes: a settings block of its own, which commands can replace.
struct FakeHaste {
    settings: hyperx::Packet,
    /// The block of settings that was sent but not yet committed.
    sent: Option<hyperx::Packet>,
    colour: Option<[u8; 3]>,
    mode: u8,
    reads: u8,
    writes: usize,
}

impl FakeHaste {
    fn new(settings: hyperx::Packet) -> Self {
        FakeHaste { settings, sent: None, colour: None, mode: 0, reads: 0, writes: 0 }
    }

    /// Levels 600, 1000 and 2400 on, 200 off: nothing like NGENUITY's.
    fn with_own_levels() -> Self {
        let mut s = [0; 64];
        (s[12], s[17]) = (0x77, 0b0111);
        (s[20], s[22], s[24], s[26]) = (0x06, 0x0A, 0x1A, 0x02);
        (s[33], s[47]) = (0x80, 0x31);
        (s[62], s[63]) = (0xAA, 0x55);
        Self::new(s)
    }

    fn transfer(&mut self, setup: sys::Setup, b: &mut hyperx::Packet) -> std::io::Result<usize> {
        if setup == hyperx::REQUESTS.1 {
            self.reads += 1;
            *b = if self.mode == 0x56 && self.reads == 2 { self.settings } else { [0; 64] };
            return Ok(64);
        }
        self.writes += 1;
        match (b[0], b[1]) {
            (4, 2) => {
                if let Some(s) = self.sent.take() {
                    self.settings = s;
                }
            }
            (4, c) => (self.mode, self.reads) = (c, 0),
            (0x80, _) if self.mode == 0x53 => self.colour = Some([b[1], b[2], b[3]]),
            _ if self.mode == 0x57 => self.sent = Some(*b),
            _ => {}
        }
        Ok(64)
    }
}

#[test]
fn storing_a_colour_leaves_the_mouses_own_settings_alone() {
    // the sequence of the Python version puts NGENUITY's levels in their place
    let f: Value = serde_json::from_str(include_str!("../tests/fixtures/hyperx.json")).unwrap();
    let old = f["saves"][0]["ops"].as_array().unwrap().iter().map(|o| match o.as_str() {
        None => Op::Get,
        Some(h) => Op::Set(std::array::from_fn(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())),
    });
    let mut m = FakeHaste::with_own_levels();
    let before = m.settings;
    hyperx::run(&old.collect::<Vec<_>>(), |s, b| m.transfer(s, b)).unwrap();
    assert_eq!((m.settings[17], m.settings[20], m.settings[22]), (0x0F, 4, 8));

    let mut m = FakeHaste::with_own_levels();
    hyperx::run(&hyperx::save_sequence((1, 2, 3)), |s, b| m.transfer(s, b)).unwrap();
    assert_eq!(m.colour, Some([1, 2, 3]));
    let mut want = before;
    want[12] = 0xFC;
    assert_eq!(m.settings, want);
}

#[test]
fn an_odd_settings_block_stops_the_store_before_anything_is_written() {
    let good = FakeHaste::with_own_levels().settings;
    let with = |f: &dyn Fn(&mut hyperx::Packet)| {
        let mut p = good;
        f(&mut p);
        p
    };
    let odd = [
        [0; 64],
        [0xFF; 64],
        with(&|p| p[63] = 0),
        with(&|p| (p[0], p[1], p[3], p[8]) = (4, 0x56, 1, 1)),
        with(&|p| p[17] = 0),
        with(&|p| p[17] = 0x80),
        with(&|p| p[22] = 0),
    ];
    for s in odd {
        let mut m = FakeHaste::new(s);
        let e = hyperx::run(&hyperx::save_sequence((1, 2, 3)), |s, b| m.transfer(s, b)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!((m.settings, m.colour, m.writes), (s, None, 1)); // only the question was sent
    }
    // an answer that is cut short
    let mut m = FakeHaste::with_own_levels();
    let short = |s, b: &mut hyperx::Packet| m.transfer(s, b).map(|n| if b[17] == 7 { 8 } else { n });
    assert!(hyperx::run(&hyperx::save_sequence((1, 2, 3)), short).is_err());
    assert_eq!((m.settings, m.colour), (good, None));
}

/// Refuses every store the way a mouse with an odd settings block does.
struct Refuses(u32);
impl Wire for Refuses {
    fn send(&mut self, _: &[Op]) -> std::io::Result<()> {
        self.0 += 1;
        Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "odd"))
    }
}

#[test]
fn a_refused_colour_stays_noted_and_says_why() {
    let (_d, ctx, _) = temp(&[]);
    keep::queue(&ctx, (1, 2, 3)).unwrap();
    let mut w = Refuses(0);
    assert!(!keep::store(&ctx, &mut w, (1, 2, 3)).unwrap_err().to_string().is_empty());
    assert_eq!((w.0, keep::pending(&ctx), keep::problem(&ctx)), (1, Some((1, 2, 3)), Some("odd".into())));
    keep::queue(&ctx, (4, 5, 6)).unwrap(); // a new choice is a new try
    assert_eq!(keep::problem(&ctx), None);
}

/// Remembers what was sent, and what the window would have said meanwhile.
struct Watched(Ctx, Vec<(Vec<Op>, keep::Progress)>);
impl Wire for Watched {
    fn send(&mut self, ops: &[Op]) -> std::io::Result<()> {
        self.1.push((ops.to_vec(), keep::progress(&self.0)));
        Ok(())
    }
}

#[test]
fn the_window_hears_how_far_a_colour_is() {
    use keep::Progress::*;
    let (_d, ctx, _) = temp(&[]);
    assert_eq!(keep::progress(&ctx), Unknown);
    let light = |t: &str| settings::write_atomic(&effects::light_file(&ctx), t).unwrap();
    light("{\"color\": \"010203\"}");
    keep::queue(&ctx, (1, 2, 3)).unwrap();
    assert_eq!(keep::progress(&ctx), Left); // nobody is at it: there is no such mouse
    let _busy = status::Lock::take(&status::runtime(&ctx, "clickwell-light.lock")).unwrap();
    assert_eq!(keep::progress(&ctx), Waiting);
    keep::choose(&ctx, (1, 2, 3)).unwrap();
    assert_eq!(keep::progress(&ctx), Soon);
    let mut w = Watched(ctx.clone(), vec![]);
    keep::store(&ctx, &mut w, (1, 2, 3)).unwrap();
    assert_eq!(w.1, [(hyperx::save_sequence((1, 2, 3)), Storing)]);
    assert_eq!(keep::progress(&ctx), Stored);
    // the same colour from the power profile later is nobody's pick any more
    keep::queue(&ctx, (1, 2, 3)).unwrap();
    assert_eq!(keep::progress(&ctx), Waiting);
    // another colour since, from another program
    keep::store(&ctx, &mut w, (1, 2, 3)).unwrap();
    light("{\"color\": \"040506\"}");
    assert_eq!(keep::progress(&ctx), Unknown);
    keep::choose(&ctx, (4, 5, 6)).unwrap();
    assert!(keep::store(&ctx, &mut Refuses(0), (4, 5, 6)).is_err());
    assert_eq!(keep::progress(&ctx), Failed("odd".into()));
}

/// A direct frame makes the pointer crawl for two seconds, so a still colour never gets one.
#[test]
fn a_still_colour_is_never_sent_as_a_frame() {
    let (_d, ctx, _) = temp(&[]);
    let mut w = Watched(ctx.clone(), vec![]);
    for (soft, rgb) in [("none", (1, 2, 3)), ("rainbow", (4, 5, 6)), ("none", (0, 0, 0))] {
        let l = json!({"color": hyperx::hex(rgb), "soft_effect": soft});
        settings::write_atomic(&effects::light_file(&ctx), &dumps(&l)).unwrap();
        keep::choose(&ctx, rgb).unwrap();
        keep::store(&ctx, &mut w, rgb).unwrap();
    }
    let direct = |o: &Op| matches!(o, Op::Set(p) if p[0] == 0x81 || p[..2] == [0x04, 0xF2]);
    assert_eq!(w.1.len(), 3);
    assert!(!w.1.iter().flat_map(|s| &s.0).any(direct));
}

#[test]
fn an_unsaved_colour_survives_and_a_later_choice_wins() {
    let (_d, ctx, host) = temp(&[]);
    keep::store_soon(&ctx);
    assert_eq!(keep::pending(&ctx), None);
    keep::queue(&ctx, (1, 2, 3)).unwrap();
    keep::store_soon(&ctx);
    assert_eq!(host.take(), Vec::<Vec<String>>::new()); // no such mouse here
    let usb = ctx.root.join("sys/bus/usb/devices/3-1");
    std::fs::create_dir_all(&usb).unwrap();
    for (k, v) in [("idVendor", "03f0"), ("idProduct", "0f8f"), ("busnum", "3"), ("devnum", "2")] {
        std::fs::write(usb.join(k), v).unwrap();
    }
    keep::store_soon(&ctx);
    assert_eq!(host.take()[0][1], "--store-light");
    // it is at work: no second one
    let _busy = status::Lock::take(&status::runtime(&ctx, "clickwell-light.lock")).unwrap();
    keep::store_soon(&ctx);
    assert_eq!(host.take(), Vec::<Vec<String>>::new());
    assert_eq!(keep::pending(&ctx), Some((1, 2, 3)));
    // the Python window chose something since
    std::thread::sleep(std::time::Duration::from_millis(20));
    settings::write_atomic(&effects::light_file(&ctx), "{\"color\": \"ff0000\", \"brightness\": 50}").unwrap();
    assert_eq!(keep::pending(&ctx), Some((128, 0, 0)));
}

#[test]
fn the_filters_numbers_reach_the_window() {
    let (_d, ctx, _) = temp(&[]);
    assert_eq!(status::read(&ctx), None);
    let m = status::Mouse {
        name: "M \"1\"".into(),
        held: true,
        debounce_ms: 12,
        clicks: 9,
        passed: 7,
        stopped: 2,
        last_gap_ms: Some(4.5),
        hold_ms: 13.0,
        every: true,
        recent: vec![
            status::Click { at: 1000.25, gap_ms: None, passed: true },
            status::Click { at: 1000.5, gap_ms: Some(7.5), passed: false },
        ],
        added: Some(delay::Added { median: 21, p99: 60, p999: 95, worst: 210, reports: 5000 }),
    };
    let s = status::Status { mice: vec![m], error: Some("no".into()) };
    let b = status::Board::new(&ctx);
    b.show(&s);
    assert_eq!(status::read(&ctx), Some(s));
    drop(b);
    assert_eq!(status::read(&ctx), None);
}

#[test]
fn toggle_applies_itself_only_without_the_service() {
    let (_d, ctx, host) = temp(&[("XDG_CURRENT_DESKTOP", "GNOME")]);
    assert_eq!(daemon::toggle(&ctx, &daemon::profile_name(&ctx, "gaming")), Ok(true));
    assert!(host.take().iter().any(|c| c.contains(&"accel-profile".into()) && c.contains(&"flat".into())));
    host.reply(&format!("systemctl --user is-active {}", Service::Daemon.unit()), "active\n");
    assert_eq!(daemon::toggle(&ctx, "Gaming"), Ok(false));
    assert!(!host.take().iter().any(|c| c[0] == "gsettings"));
    assert!(daemon::toggle(&ctx, "nope").is_err());
}

#[test]
fn services_start_stop_and_never_run_beside_the_old_ones() {
    let (_d, ctx, host) = temp(&[]);
    let unit = Service::Filter.unit();
    let file = ctx.conf.join("systemd/user").join(&unit);
    units::apply_filter(&ctx, &map(json!({"*": {"speed": 0.1}}))).unwrap();
    assert!(!file.exists()); // nothing to do: nothing is written
    host.take();
    units::apply_filter(&ctx, &map(json!({"*": {"debounce_ms": 12}}))).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(" --filter\n") && text.contains("WantedBy=graphical-session.target"));
    assert_eq!(text.contains("Conflicts=clickwell-debounce.service"), trial());
    let said: Vec<String> = host.take().iter().map(|c| c[2..].join(" ")).collect();
    assert_eq!(said, ["daemon-reload".to_owned(), format!("enable {unit}"), format!("restart {unit}")]);
    // one that runs reads the files itself; a restart would take the mouse away for a moment
    let board = status::Board::new(&ctx);
    units::apply_filter(&ctx, &map(json!({"*": {"debounce_ms": 80}}))).unwrap();
    assert_eq!(host.take(), Vec::<Vec<String>>::new());
    drop(board);
    units::apply_filter(&ctx, &Map::new()).unwrap();
    assert!(host.take().iter().any(|c| c[2..].join(" ") == format!("disable --now {unit}")));
    host.reply("systemctl --user is-active clickwell.service", "active\n");
    assert_eq!(units::running(&ctx, Service::Daemon), if trial() { Running::Old } else { Running::Ours });
    let (_d, ctx, host) = temp(&[("CLICKWELL_NO_SERVICE", "1")]);
    units::apply_filter(&ctx, &map(json!({"*": {"debounce_ms": 12}}))).unwrap();
    assert_eq!(host.take(), Vec::<Vec<String>>::new());
}

// ------------------------------------------------------------------ files

#[test]
fn import_merges_per_mouse() {
    let (d, ctx, _) = temp(&[]);
    let put = |v: Value| settings::save(&ctx, &map(v)).unwrap();
    put(json!({"*": {"speed": 0.2}, "a": {"debounce_ms": 9}}));
    settings::write_atomic(&effects::light_file(&ctx), "{\"color\": \"010203\"}").unwrap();
    let file = d.path().join("x.clickwell.json");
    assert_eq!(transfer::export_file(&ctx, &file).unwrap(), ["lighting.json", "settings.json"]);
    put(json!({"*": {"speed": -0.5, "natural": true}, "b": {"speed": 1}}));
    transfer::import_files(&ctx, &transfer::load_file(&file).unwrap()).unwrap();
    let want = json!({"*": {"speed": 0.2, "natural": true}, "b": {"speed": 1}, "a": {"debounce_ms": 9}});
    assert_eq!(Value::Object(settings::load(&ctx)), want);
}

/// The exact text the Python window writes for the same choices.
#[test]
fn light_is_stored_like_the_python_window_does() {
    let (_d, ctx, _) = temp(&[]);
    let haste = FakeMouse::haste(Log::default());
    let put = r#"{"color": "ffffff", "soft_effect": "rainbow", "brightness": 100, "effect": "solid", "power": {"enabled": true}}"#;
    settings::write_atomic(&effects::light_file(&ctx), put).unwrap();
    let old = effects::stored(&ctx, haste.info());
    let l = Light { rgb: (255, 122, 60), brightness: 40, effect: None, on: false };
    effects::store(&ctx, haste.info(), &effects::with_light(&old, &l)).unwrap();
    let want = r#"{"soft_effect": "rainbow", "power": {"enabled": true}, "color": "ff7a3c", "brightness": 40, "effect": "off"}"#;
    assert_eq!(std::fs::read_to_string(effects::light_file(&ctx)).unwrap(), want);
    assert_eq!(effects::as_light(&effects::stored(&ctx, haste.info())), l);

    let g502 = FakeMouse::gaming(Log::default());
    assert_eq!(effects::as_light(&effects::stored(&ctx, g502.info())), Light::default());
    let l = Light { effect: Some("Breathing".into()), ..Light::default() };
    effects::store(&ctx, g502.info(), &effects::with_light(&Map::new(), &l)).unwrap();
    let want = r#"{"ratbag:usb:046d:c08b:0": {"color": "ffffff", "brightness": 100, "effect": "solid", "mode": "Breathing"}}"#;
    assert_eq!(std::fs::read_to_string(ctx.dir().join("hardware.json")).unwrap(), want);
    assert_eq!(effects::as_light(&effects::stored(&ctx, g502.info())), l);
}

#[test]
fn double_click_time_keeps_the_rest_of_the_file() {
    let (_d, ctx, host) = temp(&[]);
    let gtk3 = ctx.conf.join("gtk-3.0/settings.ini");
    let old = "# my theme\n[Settings]\ngtk-theme-name=Adwaita\n\n[Other]\ngtk-double-click-time=1\n";
    settings::write_atomic(&gtk3, old).unwrap();
    assert_eq!(dblclick::get(&ctx, "Hyprland"), 400);
    dblclick::set(&ctx, &Recorder(Arc::default()), 350).unwrap();
    let new = std::fs::read_to_string(&gtk3).unwrap();
    assert_eq!(new, old.replace("Adwaita\n", "Adwaita\ngtk-double-click-time=350\n"));
    assert_eq!(std::fs::read_to_string(ctx.conf.join("kdeglobals")).unwrap(), "[KDE]\nDoubleClickInterval=350\n");
    assert_eq!((dblclick::get(&ctx, "Hyprland"), dblclick::get(&ctx, "KDE Plasma")), (350, 350));
    let set = |h: &FakeHost| h.take().iter().any(|c| c.join(" ").starts_with("gsettings set"));
    assert!(!set(&host)); // no such schema here
    // on Wayland GTK takes GNOME's setting on every desktop, whatever the files say
    let schema = "org.gnome.desktop.peripherals.mouse double-click";
    host.reply(&format!("gsettings get {schema}"), "420\n");
    host.reply(&format!("gsettings writable {schema}"), "true\n");
    for (d, ms) in [("GNOME", 420), ("Hyprland", 420), ("Sway", 420), ("KDE Plasma", 350), ("X11", 350)] {
        assert_eq!(dblclick::get(&ctx, d), ms, "{d}");
    }
    let used = dblclick::InUse::read(&ctx).describe("Hyprland");
    assert_eq!(used, "GTK apps and Firefox: 420 ms. GTK apps through XWayland: 350 ms. Qt and KDE apps: 350 ms.");
    dblclick::set(&ctx, &Recorder(Arc::default()), 300).unwrap();
    assert!(host.take().contains(&format!("gsettings set {schema} 300").split(' ').map(String::from).collect()));
}

#[test]
fn batteries_come_from_the_kernel_once() {
    let (_d, ctx, _) = temp(&[]);
    let dir = ctx.root.join("sys/class/power_supply");
    let put = |name: &str, files: &[(&str, &str)]| {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        files.iter().for_each(|(k, v)| std::fs::write(dir.join(name).join(k), format!("{v}\n")).unwrap());
    };
    put("BAT0", &[("scope", "System"), ("capacity", "50")]);
    put("AC", &[("type", "Mains")]);
    put(
        "hidpp_battery_0",
        &[("scope", "Device"), ("capacity", "8"), ("status", "Discharging"), ("model_name", "G305")],
    );
    put("hid-kb", &[("scope", "Device"), ("capacity_level", "High"), ("model_name", "K380 Keyboard")]);
    let mut all = battery::from_sysfs(&dir);
    assert_eq!(
        all.iter().map(battery::Battery::line).collect::<Vec<_>>(),
        ["K380 Keyboard: 85% (Unknown)", "G305: 8% (Discharging)"]
    );
    let up = |kind, model: &str, native: &str| battery::UpowerDevice {
        path: format!("/dev/{model}"),
        kind,
        present: true,
        model: model.into(),
        native_path: native.into(),
        percentage: 70.0,
        state: 1,
    };
    all.extend(battery::from_upower(vec![
        up(8, "Phone", ""),
        up(5, "G305", "hidpp_battery_0"),
        up(6, "MX Keys", ""),
    ]));
    let all = battery::unique(all);
    let levels: Vec<_> = all.iter().map(|b| (b.name.as_str(), b.kind, b.level)).collect();
    assert_eq!(
        levels,
        [("K380 Keyboard", "keyboard", "normal"), ("G305", "mouse", "critical"), ("MX Keys", "keyboard", "charging")]
    );
    assert_eq!(battery::matching(&all, "Logitech G305 Lightspeed").unwrap().name, "G305");
    assert_eq!(battery::waybar(&all)["class"], "critical");
}

#[test]
fn health_offers_fixes_through_pkexec_only() {
    let d = tempfile::tempdir().unwrap();
    let (ctx, _) = fakes::ctx_with(
        d.path(),
        &[("USER", "sam")],
        FakeHost { installed: Some(vec!["pacman".into(), "pkexec".into()]), ..Default::default() },
    );
    let cs = health::checks(&ctx);
    assert_eq!(cs.iter().map(|c| c.id).collect::<Vec<_>>(), ["udev", "uinput", "ratbagd", "openrgb", "backend"]);
    let ratbag = cs.iter().find(|c| c.id == "ratbagd").unwrap();
    assert_eq!(ratbag.command(), "/usr/bin/pacman -S --needed --noconfirm libratbag");
    assert!(cs[0].command().contains("03f0") && cs[1].command().contains("usermod -aG input sam"));
    let (text, code) = health::report(&cs);
    assert!(text.contains("[MISSING] Input access") && code == 1);
    assert!(health::first_run(&ctx, &cs) && !health::first_run(&ctx, &cs));

    let (ctx, host) = fakes::ctx(d.path(), &[]);
    assert_eq!(health::fix(&ctx, ratbag), Ok("libratbag (ratbagd): fixed".into()));
    assert!(host.take().iter().all(|c| c[0] == "pkexec"));
    assert!(health::fix(&ctx, &cs[4]).is_err());
}

/// The Python app reads and rewrites our files, and we its, without a byte changing.
#[test]
fn both_versions_share_their_files() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if !repo.join("clickwell/backends.py").exists() {
        return; // the Python version is gone: the recorded fixtures still cover the format
    }
    let (d, ctx, _) = temp(&[]);
    let state = map(json!({"*": {"speed": -0.35, "accel": "flat", "scroll": 1.0, "debounce_ms": 12},
        "müll-maus": {"remap": {"BTN_SIDE": {"type": "macro", "text": "Hi \"you\"{enter}é"}}, "from_the_future": [1, 2.5, null]}}));
    settings::save(&ctx, &state).unwrap();
    let mut p = Profiles::load(&ctx);
    p.add("Zeichnen", json!({"speed": -0.2, "dpi": 800}));
    p.set_classes("Zeichnen", ["krita", " Krita ", "gimp"]);
    p.toggle("Gaming");
    p.save(&ctx).unwrap();
    let light = map(json!({"color": "ff8800", "brightness": 60, "effect": "solid", "soft_effect": "rainbow"}));
    settings::write_atomic(&effects::light_file(&ctx), &dumps(&Value::Object(light.clone()))).unwrap();
    let files = ["settings.json", "profiles.json", "lighting.json"];
    let read = |c: &Ctx| files.map(|f| std::fs::read_to_string(c.dir().join(f)).unwrap());
    let ours = read(&ctx);
    let code = "
import json, sys
from clickwell import backends, profiles, effects, transfer
st = backends.load_state(); backends.save_state(st)
profiles.save(profiles.load())
l = json.loads(effects.LIGHT_FILE.read_text()); backends.write_atomic(effects.LIGHT_FILE, json.dumps(l))
transfer.export_file(sys.argv[1], 'x')
print(st['müll-maus']['remap']['BTN_SIDE']['text'], profiles.match(profiles.load(), 'KRITA'), l['color'])";
    let file = d.path().join("python.clickwell.json");
    let run = std::process::Command::new("/usr/bin/python3")
        .args(["-B", "-c", code])
        .arg(&file)
        .env_clear()
        .envs([("PYTHONPATH", repo.as_os_str()), ("HOME", d.path().as_os_str()), ("PYTHONUTF8", "1".as_ref())])
        .output();
    let out = match run {
        Ok(o) => o,
        Err(_) if std::env::var_os("CI").is_none() => return, // no Python here
        Err(e) => panic!("{e}"),
    };
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "Hi \"you\"{enter}é Zeichnen ff8800\n");
    assert_eq!(read(&ctx), ours);
    // its export is byte for byte ours, and imports into an empty folder unchanged
    let theirs = std::fs::read_to_string(&file).unwrap();
    assert_eq!(theirs, dumps_pretty(&transfer::export_data(&ctx)).replace(VERSION, "x"));
    let (_d2, fresh, _) = temp(&[]);
    transfer::import_files(&fresh, &transfer::load_file(&file).unwrap()).unwrap();
    assert_eq!(settings::load(&fresh), state);
}
