//! For tests/vm/filter_vm.py: what "Save to mouse" does, without a window.
//!   glorious_levels RATE ACTIVE DPI:RRGGBB...

use clickwell_core::ctx::Ctx;
use clickwell_core::devices::{Level, Tuning, glorious};
use clickwell_core::hyperx::parse_hex;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize| args[i].parse::<u32>().expect("a number");
    let level = |a: &String| {
        let (dpi, rgb) = a.split_once(':').expect("DPI:RRGGBB");
        Level { dpi: dpi.parse().expect("a DPI"), rgb: parse_hex(rgb).expect("a colour") }
    };
    let t = Tuning { levels: args[2..].iter().map(level).collect(), active: number(1) as usize, rate: number(0) };
    let mut found = glorious::probe(&Ctx::real());
    let said = match &mut found[..] {
        [] => Err("no mouse".into()),
        [one] => one.set_tuning(&t),
        many => Err(format!("{} mice", many.len())),
    };
    match said {
        Ok(()) => println!("sent"),
        Err(e) => {
            println!("{e}");
            std::process::exit(1);
        }
    }
}
