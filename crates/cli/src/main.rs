//! `clickwell-rs`: command line, click filter and background service. It doesn't load GTK, so
//! panel polls and the services stay small; without a command it opens the window.

use clickwell_core::ctx::Ctx;
use clickwell_core::hyperx::parse_hex;
use clickwell_core::pyjson::dumps;
use clickwell_core::*;
use serde_json::Value;
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

const HELP: &str = "\
Usage: clickwell-rs [COMMAND]

Without a command, opens the window.

  --toggle [NAME]        flip a profile (default: gaming), print 1 or 0
  --status [NAME]        print 1 if that profile is switched on, else 0
  --power-state NAME     show the colour of quiet, balanced, performance, game or turbo; auto to stop
  --light RRGGBB [%]     colour of a HyperX Pulsefire Haste, stored in it within about
                         two seconds; the pointer stops once, for about a second.
                         Without one: of a Glorious Model I 2 Wireless, at once
  --light off            light off, the same way
  --click-mode MODE      what a press counts as, for all mice; prints the mode it is in then.
                         single: one press is one click. butterfly: every press counts.
                         toggle: the other one. off: leave it to the desktop. Without MODE: just print
  --battery [--waybar]   battery levels as JSON
  --health               check that everything Clickwell needs is there
  --export FILE          save every setting to one file
  --import FILE [--yes]  merge settings from a file
  --apply                apply the saved settings again
  --daemon               background mode: per-app profiles, tray icon
  --filter               click filter: debounce, click-lock, button remaps
  --store-light          store a colour that isn't in the mouse yet (runs by itself)
  --renew-filter         restart the click filter after an update (runs by itself)
  --version, --help";

fn fail(code: i32, e: impl std::fmt::Display) -> i32 {
    eprintln!("clickwell: {e}");
    code
}

fn transfer_cli(ctx: &Ctx, import: bool, file: Option<&str>, yes: bool) -> i32 {
    let flag = if import { "--import" } else { "--export" };
    let Some(file) = file.map(Path::new) else {
        eprintln!("usage: clickwell {flag} FILE");
        return 2;
    };
    if !import {
        return match transfer::export_file(ctx, file) {
            Ok(names) => {
                println!("exported: {}", names.join(", "));
                0
            }
            Err(e) => fail(1, e),
        };
    }
    let files = match transfer::load_file(file) {
        Ok(f) => f,
        Err(e) => return fail(1, e),
    };
    println!("{}", transfer::summary(&files));
    let ask = || {
        print!("Import and merge? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut l = String::new();
        std::io::stdin().lock().read_line(&mut l).is_ok() && l.trim().eq_ignore_ascii_case("y")
    };
    if !yes && !(std::io::stdin().is_terminal() && ask()) {
        println!("not imported (pass --yes to skip the question)");
        return 1;
    }
    match transfer::import_files(ctx, &files).and_then(|()| transfer::apply_now(ctx)) {
        Ok(()) => {
            println!("imported");
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

fn light(ctx: &Ctx, colour: Option<&str>, percent: Option<&str>) -> i32 {
    let rgb = match colour {
        Some("off") => Some((0, 0, 0)),
        c => c.and_then(parse_hex),
    };
    let (Some(rgb), Ok(brightness)) = (rgb, percent.unwrap_or("100").trim_end_matches('%').parse::<i64>()) else {
        eprintln!("usage: clickwell --light RRGGBB [brightness%] | off   (sets and saves to the mouse)");
        return 2;
    };
    let mut found = devices::native::probe(ctx).pop().or_else(|| devices::glorious::probe(ctx).pop());
    let info = match &found {
        None => return fail(1, "no HyperX Pulsefire Haste or Glorious Model I 2 connected"),
        Some(d) if !d.info().writable => return fail(1, "no permission (the udev rule is missing)"),
        Some(d) => d.info().clone(),
    };
    // what a choice in the window does: the file, the window and the mouse always agree
    let old = effects::stored(ctx, &info);
    let mut l = effects::as_light(&old);
    l.on = rgb != (0, 0, 0) && brightness > 0;
    if l.on {
        (l.rgb, l.brightness) = (rgb, brightness.clamp(5, 100));
    }
    if let Some(d) = found.as_mut().filter(|_| info.write_only) {
        return d.set_light(&l, true).map_or_else(|e| fail(1, e), |()| 0);
    }
    let map = effects::with_light(&old, &l);
    match effects::store(ctx, &info, &map).and_then(|()| keep::choose(ctx, effects::static_rgb(&map))) {
        Ok(()) => 0,
        Err(e) => fail(1, e),
    }
}

fn click_mode(ctx: &Ctx, to: Option<&str>) -> i32 {
    use clickmode::Mode;
    let to = match to {
        None => {
            println!("{}", clickmode::mode(&settings::load(ctx)).name());
            return 0;
        }
        Some("toggle") => None,
        Some(name) => match [Mode::Single, Mode::Butterfly, Mode::Off].into_iter().find(|m| m.name() == name) {
            None => {
                eprintln!("usage: clickwell --click-mode [single | butterfly | toggle | off]");
                return 2;
            }
            m => m,
        },
    };
    match clickmode::switch(ctx, to) {
        Ok(m) => {
            println!("{}", m.name());
            0
        }
        Err(e) => fail(1, e),
    }
}

fn open_window(args: &[String]) -> i32 {
    use std::os::unix::process::CommandExt;
    let exe = units::cli_path().with_file_name(format!("{BIN}-window"));
    let e = std::process::Command::new(&exe).args(args).exec();
    fail(1, format!("can't open the window ({}: {e})", exe.display()))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ctx = Ctx::real();
    let has = |f: &str| args.iter().any(|a| a == f);
    let after = |f: &str, n: usize| {
        let i = args.iter().position(|a| a == f)?;
        args.get(i + n).map(String::as_str)
    };
    let profile = |f: &str| daemon::profile_name(&ctx, after(f, 1).unwrap_or("gaming"));
    let code = if has("--daemon") {
        daemon::run(&ctx)
    } else if has("--toggle") {
        match daemon::toggle(&ctx, &profile("--toggle")) {
            Ok(on) => {
                println!("{}", u8::from(on));
                0
            }
            Err(e) => fail(2, e),
        }
    } else if has("--status") {
        println!("{}", u8::from(profiles::Profiles::load(&ctx).status(&profile("--status"))));
        0
    } else if has("--power-state") {
        match power::push(&ctx, after("--power-state", 1).unwrap_or("auto")) {
            Ok(()) => 0,
            Err(e) => {
                println!("{e}");
                2
            }
        }
    } else if has("--click-mode") {
        click_mode(&ctx, after("--click-mode", 1))
    } else if has("--version") {
        println!("{VERSION}");
        0
    } else if has("--help") || has("-h") {
        println!("{HELP}");
        0
    } else if has("--filter") || has("--debounce") {
        filter::run(&ctx).map_or_else(|e| fail(1, e), |()| 0)
    } else if has("--battery") {
        let b = battery::levels(&ctx);
        let all = || Value::Array(b.iter().map(battery::Battery::json).collect());
        println!("{}", dumps(&if has("--waybar") { battery::waybar(&b) } else { all() }));
        0
    } else if has("--health") {
        let (text, code) = health::report(&health::checks(&ctx));
        print!("{text}");
        code
    } else if has("--export") || has("--import") {
        let import = !has("--export");
        let flag = if import { "--import" } else { "--export" };
        transfer_cli(&ctx, import, after(flag, 1), has("--yes"))
    } else if has("--store-light") {
        keep::run(&ctx)
    } else if has("--renew-filter") {
        units::renew_filter(&ctx)
    } else if has("--light") {
        light(&ctx, after("--light", 1), after("--light", 2))
    } else if has("--apply") {
        backends::detect(&ctx).apply(&ctx, &settings::load(&ctx)).map_or_else(|e| fail(1, e), |()| 0)
    } else {
        open_window(&args)
    };
    std::process::exit(code);
}
