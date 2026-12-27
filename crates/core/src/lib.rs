//! Everything Clickwell does that isn't a window: settings files, desktops, mice, the click
//! filter and the background service. Same files and same results as the Python version
//! (see PARITY.md); the fixtures in `tests/fixtures` were recorded from it.

pub mod backends;
pub mod battery;
pub mod clickmode;
pub mod ctx;
pub mod daemon;
pub mod dblclick;
pub mod debounce;
pub mod delay;
pub mod devices;
pub mod effects;
#[cfg(any(test, feature = "fakes"))]
pub mod fakes;
#[cfg(test)]
mod feel_tests;
pub mod filter;
pub mod glorious;
#[cfg(test)]
mod glorious_tests;
pub mod health;
pub mod hyperx;
mod input;
pub mod keep;
mod keys_table;
#[cfg(test)]
mod parity_tests;
pub mod polling;
pub mod power;
pub mod profiles;
pub mod pyjson;
pub mod remap;
pub mod rest;
pub mod sens;
pub mod settings;
pub mod status;
mod sys;
#[cfg(test)]
mod tests;
pub mod transfer;
pub mod tray;
pub mod units;
pub mod wallpaper;
pub mod windows;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Program name. "clickwell-rs" while it is installed next to the Python app; packagers build
/// with `CLICKWELL_BIN=clickwell` once it replaces it.
pub const BIN: &str = match option_env!("CLICKWELL_BIN") {
    Some(b) => b,
    None => "clickwell-rs",
};
/// The colour of one light, 0-255 each.
pub type Rgb = (u8, u8, u8);
/// Errors are sentences for a toast or a terminal line.
pub type Res<T> = Result<T, String>;

/// True while this build lives next to the Python app instead of replacing it.
pub fn trial() -> bool {
    BIN != "clickwell"
}

pub fn app_id() -> &'static str {
    if trial() { "io.github.dork40.ClickwellRs" } else { "io.github.dork40.Clickwell" }
}
