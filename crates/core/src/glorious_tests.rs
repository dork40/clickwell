//! Glorious Model I 2 Wireless, without one: bytes against the reports the maker's own program builds,
//! and what happens around them. The way through the kernel is tested in tests/vm/filter_vm.py.

use crate::ctx::Ctx;
use crate::devices::{Device, Level, Light, Tuning, glorious::ModelI2, merge};
use crate::fakes::{self, FakeMouse, Log};
use crate::glorious::*;
use crate::hyperx::parse_hex;
use crate::{Rgb, battery, daemon, effects, health, transfer};
use serde_json::Value;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn world() -> (tempfile::TempDir, Ctx) {
    let d = tempfile::tempdir().unwrap();
    let c = fakes::ctx(d.path(), &[]).0;
    std::fs::create_dir_all(c.dir()).unwrap();
    (d, c)
}

/// Remembers the blocks; fails while `broken`.
#[derive(Clone, Default)]
struct Tape {
    got: Arc<Mutex<Vec<Vec<Block>>>>,
    broken: Arc<Mutex<Option<ErrorKind>>>,
}

impl Tape {
    fn take(&self) -> Vec<Vec<Block>> {
        std::mem::take(&mut self.got.lock().unwrap())
    }
}

impl Wire for Tape {
    fn send(&mut self, b: &[Block]) -> io::Result<()> {
        self.got.lock().unwrap().push(b.to_vec());
        self.broken.lock().unwrap().map_or(Ok(()), |k| Err(k.into()))
    }
}

fn mouse(ctx: &Ctx) -> (ModelI2, Tape) {
    let t = Tape::default();
    (ModelI2::new(ctx, Box::new(t.clone()), true), t)
}

// ------------------------------------------------------------------ bytes

#[test]
fn the_bytes_are_those_of_the_makers_program() {
    let file = |f: &str| -> Value {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/glorious").join(f);
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    };
    let (cases, expected) = (file("cases.json"), file("expected.json"));
    let (mut cable, mut receiver) = (0, 0);
    for c in cases.as_array().unwrap() {
        let link = if c["conn"] == "usb" { Link::Cable } else { Link::Receiver };
        let rgb = |v: &Value| -> Rgb { parse_hex(v.as_str().unwrap()).unwrap() };
        let n = |v: &Value| v.as_f64().unwrap() as i64;
        let block = match c["kind"].as_str().unwrap() {
            "profile" => Block::Profile(n(&c["profile"]) as u8 + 1),
            "performance" => {
                let p = &c["perf"];
                let level = |l: &Value| Level { dpi: n(&l["dpi"]) as u32, rgb: rgb(&l["color"]) };
                Block::Performance(Performance {
                    levels: p["stages"].as_array().unwrap().iter().map(level).collect(),
                    active: n(&p["active_stage"]) as usize,
                    rate: n(&p["polling_rate"]) as u32,
                    lift_off: n(&p["lift_off"]) as u8,
                    debounce: n(&p["debounce"]) as u8,
                    motion_sync: p["motion_sync"] == true,
                })
            }
            "lighting" => {
                let l = &c["light"];
                let id = ["off", "glorious", "seamless_breathing", "breathing", "single_color"];
                let id = id.into_iter().chain(["breathing_single_color", "tail", "rave", "wave"]);
                let wired = n(&l["brightness"]);
                let own = l["separate_wireless_brightness"] == true;
                Block::Lighting(Lighting {
                    effect: id.zip(0..).find(|e| l["effect"] == e.0).unwrap().1,
                    colours: l["colors"].as_array().unwrap().iter().map(rgb).collect(),
                    speed: n(&l["speed"]),
                    on_cable: wired,
                    wireless: if own { n(&l["wireless_brightness"]) } else { wired },
                })
            }
            _ => continue, // buttons and macros: not used here
        };
        let hex = |r: &Report| r.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let got: Vec<Value> = block.reports(link, n(&c["profile"]) as u8 + 1).iter().map(|r| hex(r).into()).collect();
        assert_eq!(Value::from(got), expected[c["name"].as_str().unwrap()], "{}", c["name"]);
        *if link == Link::Cable { &mut cable } else { &mut receiver } += 1;
    }
    assert_eq!((cable, receiver), (10, 10));
}

#[test]
fn a_block_goes_out_in_order_with_a_pause_after_each_part() {
    let run = |link| {
        let (mut seen, waits) = (vec![], Mutex::new(vec![]));
        let light = Lighting { effect: 4, colours: vec![(1, 2, 3)], speed: 50, on_cable: 100, wireless: 100 };
        let t = defaults();
        let perf =
            Performance { levels: t.levels, active: 2, rate: 1000, lift_off: 1, debounce: 10, motion_sync: false };
        let all = [Block::Lighting(light), Block::Performance(perf), Block::Profile(1)];
        let write = |r: &Report| {
            seen.push([r[1], r[2], r[3]]);
            Ok(())
        };
        deliver(&all, link, write, |d: Duration| waits.lock().unwrap().push(d.as_millis())).unwrap();
        (seen, waits.into_inner().unwrap())
    };
    let (seen, waits) = run(Link::Receiver);
    let parts = [[2, 0xFB, 0], [2, 0xFB, 1], [2, 0xFB, 2], [4, 0xFB, 0], [4, 0xFB, 1], [4, 0xFB, 2], [4, 0xFB, 3]];
    assert_eq!((&seen[..7], seen[7]), (&parts[..], [1, 0xFB, 1]));
    assert_eq!(waits, [120, 120, 120, 150, 150, 150, 150, 550]);
    let (seen, waits) = run(Link::Cable);
    assert_eq!(seen, [[2, 0xFA, 1], [4, 0xFA, 1], [1, 0xFA, 1]]);
    assert_eq!(waits, [100, 150, 550]);
}

// ------------------------------------------------------------------ finding it

const REST: [u8; 4] = [0x05, 0x01, 0x09, 0x02];

/// A made-up entry in /sys/class/hidraw.
fn plug(root: &Path, n: u32, id: &str, settings: bool) {
    let d = root.join(format!("sys/class/hidraw/hidraw{n}/device"));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("uevent"), format!("DRIVER=hid-generic\nHID_ID={id}\nHID_NAME=x\n")).unwrap();
    let vendor = b"\x06\x00\xff\x09\x01\xa1\x01\x25\xff\x75\x08\x95\x3f\x85\x03\x09\x01\xb1\x02\xc0";
    let about = if settings { [&vendor[..], &REST].concat() } else { REST.to_vec() };
    std::fs::write(d.join("report_descriptor"), about).unwrap();
    std::fs::create_dir_all(root.join("dev")).unwrap();
    std::fs::write(root.join(format!("dev/hidraw{n}")), "").unwrap();
}

const ON_CABLE: &str = "0003:0000093A:0000821A";
const ON_RECEIVER: &str = "0003:0000093A:0000821D";

#[test]
fn it_is_found_by_what_it_is_and_listed_once() {
    let (_d, ctx) = world();
    let r = &ctx.root;
    assert!(node(&ctx).is_none() && crate::devices::glorious::probe(&ctx).is_empty());
    plug(r, 0, ON_CABLE, false); // its keyboard part
    plug(r, 1, "0018:0000093A:00002008", true); // a touchpad of the same chip maker
    plug(r, 2, "0003:0000093A:0000821B", true); // some other device of it
    assert!(node(&ctx).is_none());
    plug(r, 7, ON_RECEIVER, true);
    assert_eq!(node(&ctx), Some((r.join("dev/hidraw7"), Link::Receiver)));
    plug(r, 12, ON_CABLE, true);
    assert_eq!(node(&ctx), Some((r.join("dev/hidraw12"), Link::Cable)), "the cable goes first");
    let found = merge(vec![vec![], crate::devices::glorious::probe(&ctx)]);
    assert_eq!(found.len(), 1);
    let i = found[0].info();
    assert!(i.writable && i.write_only && !i.native() && i.caps.levels && !i.caps.dpi && !i.caps.rate);
    std::fs::remove_dir_all(r.join("sys/class/hidraw/hidraw12")).unwrap();
    assert_eq!(node(&ctx).unwrap().1, Link::Receiver);
}

#[test]
fn a_missing_permission_is_said_and_offers_the_rule() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::getuid().is_root() {
        return; // may do everything
    }
    let (_d, ctx) = world();
    assert!(!health::checks(&ctx).iter().any(|c| c.id == "udev-glorious"), "nobody else hears about it");
    plug(&ctx.root, 3, ON_CABLE, true);
    let file = ctx.root.join("dev/hidraw3");
    let mode = |m| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(m)).unwrap();
    let check = || health::checks(&ctx).into_iter().find(|c| c.id == "udev-glorious").unwrap();
    assert!(check().ok && check().fix.is_empty());
    mode(0);
    let mut dev = crate::devices::glorious::probe(&ctx).pop().unwrap();
    assert!(!dev.info().writable);
    let e = dev.set_tuning(&defaults()).unwrap_err();
    assert_eq!(e, "no permission (the udev rule is missing)");
    assert!(sent_tuning(&ctx).is_none());
    let c = check();
    assert!(!c.ok && c.fix[2].contains("70-clickwell-glorious.rules") && c.fix[2].contains("uaccess"));
    let rules = ctx.root.join("etc/udev/rules.d");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("70-clickwell-glorious.rules"), "").unwrap();
    assert!(check().detail.contains("plug it in again"));
}

// ------------------------------------------------------------------ sending

#[test]
fn nothing_is_sent_before_somebody_changes_something() {
    let (_d, ctx) = world();
    // settings made for another mouse: a colour for the power profile and a DPI for a game
    std::fs::write(ctx.dir().join("lighting.json"), r#"{"color": "00ff00", "power": {"enabled": true}}"#).unwrap();
    plug(&ctx.root, 1, ON_CABLE, true);
    let (mut m, tape) = mouse(&ctx);
    assert!(m.tuning().is_none() && sent_light(&ctx).is_none());
    assert_eq!(effects::stored(&ctx, m.info())["color"], "ffffff", "not the other mouse's colour");
    assert!(m.dpi().is_none() && m.rate().is_none() && m.dpi_choices().is_empty());
    assert!(tape.take().is_empty());
    assert!(daemon::find_device(&ctx)().is_none(), "the background service leaves it alone");
    assert!(!ctx.dir().join(FILE).exists());
}

#[test]
fn a_save_is_one_write_of_everything_and_survives_a_restart() {
    let (_d, ctx) = world();
    let (mut m, tape) = mouse(&ctx);
    let mut t = defaults();
    t.levels[1] = Level { dpi: 950, rgb: (1, 2, 3) };
    (t.active, t.rate) = (1, 500);
    m.set_tuning(&t).unwrap();
    let got = tape.take();
    assert_eq!(got.len(), 1);
    let [Block::Performance(p), Block::Profile(1)] = &got[0][..] else { panic!("{got:?}") };
    assert_eq!((&p.levels, p.active, p.rate, p.lift_off, p.debounce), (&t.levels, 1, 500, 1, 10));
    let (mut later, tape) = mouse(&ctx);
    assert_eq!(later.tuning(), Some(t));
    assert!(tape.take().is_empty());
    let out = transfer::export_data(&ctx);
    assert!(out["files"].get(FILE).is_none(), "what this mouse holds isn't true for another");
}

#[test]
fn a_failed_write_is_said_and_not_remembered() {
    let (_d, ctx) = world();
    let (mut m, tape) = mouse(&ctx);
    m.set_tuning(&defaults()).unwrap();
    let mut other = defaults();
    other.add();
    for (kind, said) in [
        (ErrorKind::NotFound, "isn't connected"),
        (ErrorKind::ConnectionReset, "only a part"),
        (ErrorKind::TimedOut, "didn't take"),
    ] {
        *tape.broken.lock().unwrap() = Some(kind);
        assert!(m.set_tuning(&other).unwrap_err().contains(said));
        assert!(m.set_light(&Light::default(), true).is_err());
        assert_eq!((m.tuning(), sent_light(&ctx)), (Some(defaults()), None));
    }
}

#[test]
fn unplugged_in_the_middle_nothing_more_is_sent() {
    let block =
        Block::Lighting(Lighting { effect: 4, colours: vec![(9, 9, 9)], speed: 50, on_cable: 5, wireless: 5 });
    let mut n = 0;
    let write = |_: &Report| {
        n += 1;
        if n == 2 { Err(io::Error::from_raw_os_error(libc::ENODEV)) } else { Ok(()) }
    };
    let e = deliver(&[block, Block::Profile(1)], Link::Receiver, write, |_| ()).unwrap_err();
    assert!(why(&e).contains("only a part"));
    assert_eq!(n, 2);
}

#[test]
fn a_colour_is_one_write_and_leaves_the_levels_alone() {
    let (_d, ctx) = world();
    let (mut m, tape) = mouse(&ctx);
    let l = Light { rgb: (0x24, 0xD3, 0xE6), brightness: 60, effect: Some("Breathing".into()), on: true };
    m.set_light(&l, true).unwrap();
    let got = tape.take();
    let [Block::Lighting(b), Block::Profile(1)] = &got[0][..] else { panic!("{got:?}") };
    assert_eq!((b.effect, &b.colours[..], b.on_cable, b.wireless), (5, &[l.rgb][..], 60, 60));
    assert_eq!(effects::as_light(&effects::stored(&ctx, m.info())), l);
    assert!(m.tuning().is_none());
    m.set_light(&Light { on: false, ..l.clone() }, true).unwrap();
    let got = tape.take();
    let [Block::Lighting(b)] = &got[0][..] else { panic!("{got:?}") };
    assert!(b.effect == 0 && b.on_cable > 0, "off is an effect; no brightness would mean the mouse's own light");
    assert_eq!(effects::as_light(&sent_light(&ctx).unwrap()), Light { on: false, ..l });
}

// ------------------------------------------------------------------ editing levels

#[test]
fn levels_are_added_and_removed_within_limits() {
    let mut t = defaults();
    assert_eq!(t.levels.iter().map(|l| l.dpi).collect::<Vec<_>>(), [400, 800, 1600, 3200]);
    assert_eq!((t.levels[t.active].dpi, t.rate, t.check()), (1600, 1000, Ok(())));
    assert!(t.add() && t.add() && !t.add());
    assert_eq!((t.levels.len(), t.levels[4].dpi, t.levels[5].dpi), (MOST_LEVELS, 6400, 12800));
    let colours: std::collections::HashSet<_> = t.levels.iter().map(|l| l.rgb).collect();
    assert_eq!(colours.len(), 6, "each its own colour");
    t.levels[5].dpi = 26000;
    assert!(t.remove(0) && t.add() && t.levels[5].dpi == 26000 && t.check().is_ok());
    assert!(!t.remove(6));
    while t.levels.len() > 1 {
        assert!(t.remove(0));
    }
    assert!(!t.remove(0) && t.active == 0 && t.check().is_ok());
}

#[test]
fn when_the_chosen_level_goes_another_is_chosen() {
    let after = |active: usize, gone: usize| {
        let mut t = Tuning { active, ..defaults() };
        assert!(t.remove(gone));
        t.levels[t.active].dpi
    };
    assert_eq!(after(1, 1), 1600); // the one that takes its place
    assert_eq!(after(3, 3), 1600); // it was the last
    assert_eq!(after(2, 0), 1600); // the same as before
    assert_eq!(after(0, 2), 400);
}

#[test]
fn only_a_dpi_the_mouse_has_is_taken() {
    let d = |s| parse_dpi(s);
    assert_eq!(
        (d("1600"), d(" 1620 "), d("1625"), d("100"), d("26000")),
        (Some(1600), Some(1600), Some(1650), Some(100), Some(26000))
    );
    for bad in ["", "abc", "99", "26001", "-400", "1e3", "800.5", "99999999999999999999"] {
        assert_eq!(d(bad), None, "{bad}");
    }
    let (_d, ctx) = world();
    let (mut m, tape) = mouse(&ctx);
    let bad = |f: fn(&mut Tuning)| {
        let mut t = defaults();
        f(&mut t);
        t
    };
    let none = [
        bad(|t| t.levels.clear()),
        bad(|t| t.levels[0].dpi = 50),
        bad(|t| t.levels[0].dpi = 26050),
        bad(|t| t.levels[0].dpi = 830),
        bad(|t| t.active = 4),
        bad(|t| t.rate = 2000),
        bad(|t| t.levels.extend(defaults().levels)),
    ];
    for t in none {
        assert!(m.set_tuning(&t).is_err(), "{t:?}");
    }
    assert!(tape.take().is_empty());
}

#[test]
fn a_damaged_record_counts_as_not_known() {
    let (_d, ctx) = world();
    let level = r#"{"dpi": 800, "color": "ffffff"}"#;
    for (levels, active, known) in [
        (level, 0, true),
        (level, 1, false),
        ("", 0, false),
        (r#"{"dpi": 7, "color": "ffffff"}"#, 0, false),
        ("3", 0, false),
    ] {
        let t = format!(r#"{{"performance": {{"levels": [{levels}], "active": {active}, "rate": 1000}}}}"#);
        std::fs::write(ctx.dir().join(FILE), t).unwrap();
        assert_eq!(sent_tuning(&ctx).is_some(), known, "{levels} {active}");
    }
    std::fs::write(ctx.dir().join(FILE), "{oops").unwrap();
    assert!(sent_tuning(&ctx).is_none() && sent_light(&ctx).is_none());
}

// ------------------------------------------------------------------ battery, and other mice

#[test]
fn the_battery_is_known_only_through_the_receiver() {
    assert_eq!(battery_in(b"\x06\xfb\x3a\x01\0\0\0\0"), Some(58));
    for other in
        [&b"\x06\0\0\0\0\0\0\0"[..], b"\x06\xf6\x02\0", b"\x06\xfb\xff\0", b"\x01\xfb\x3a\0", b"\x06\xfb", b""]
    {
        assert_eq!(battery_in(other), None);
    }
    let (_d, ctx) = world();
    std::fs::write(ctx.runtime.join("clickwell-glorious-battery"), "58").unwrap();
    assert_eq!(battery(&ctx), None);
    plug(&ctx.root, 1, ON_RECEIVER, true);
    assert_eq!(battery(&ctx), Some(58));
    let all = battery::levels(&ctx);
    let own = battery::matching(&all, NAME).unwrap();
    assert_eq!((own.percent, own.kind, own.level), (58, "mouse", "normal"));
    plug(&ctx.root, 2, ON_CABLE, true);
    assert_eq!(battery(&ctx), None, "it charges now, and doesn't say how far it is");
}

#[test]
fn other_mice_have_none_of_this() {
    let log = Log::default();
    for mut d in [FakeMouse::haste(log.clone()), FakeMouse::gaming(log.clone())] {
        assert!(!d.info().caps.levels && !d.info().write_only);
        assert!(d.tuning().is_none() && d.set_tuning(&defaults()).is_err());
    }
    assert!(log.take().is_empty());
}
