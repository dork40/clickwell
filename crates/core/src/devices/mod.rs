//! Mice with settings of their own. Providers, best first: built-in driver, libratbag, OpenRGB.
//! A mouse found by two of them is listed once, by the better one.

pub mod native;
pub mod openrgb;
pub mod ratbag;

use crate::ctx::Ctx;
use crate::{Res, Rgb};
use std::collections::BTreeSet;

/// What a device can do; the window shows only these controls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    pub lighting: bool,
    pub effects: bool,
    pub dpi: bool,
    pub rate: bool,
    pub buttons: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub provider: &'static str,
    pub name: String,
    /// Key in hardware.json; "native:..." uses lighting.json.
    pub id: String,
    pub caps: Caps,
    pub effects: Vec<String>,
    pub default_effect: String,
    /// False when the udev rule is missing.
    pub writable: bool,
}

impl Info {
    pub fn native(&self) -> bool {
        self.id.starts_with("native:")
    }
}

/// One lighting state.
#[derive(Debug, Clone, PartialEq)]
pub struct Light {
    pub rgb: Rgb,
    /// 5-100
    pub brightness: i64,
    pub effect: Option<String>,
    pub on: bool,
}

impl Default for Light {
    fn default() -> Self {
        Light { rgb: (255, 255, 255), brightness: 100, effect: None, on: true }
    }
}

fn no<T>() -> Res<T> {
    Err("this mouse can't do that".into())
}

/// Methods for a capability are only called when `info().caps` has it. Calls may block.
pub trait Device: Send {
    fn info(&self) -> &Info;
    /// Show it now; with `save`, keep it in the mouse.
    fn set_light(&mut self, _light: &Light, _save: bool) -> Res<()> {
        no()
    }
    fn dpi_choices(&mut self) -> Vec<u32> {
        vec![]
    }
    fn dpi(&mut self) -> Option<u32> {
        None
    }
    fn set_dpi(&mut self, _dpi: u32) -> Res<()> {
        no()
    }
    fn rate_choices(&mut self) -> Vec<u32> {
        vec![]
    }
    fn rate(&mut self) -> Option<u32> {
        None
    }
    fn set_rate(&mut self, _hz: u32) -> Res<()> {
        no()
    }
    /// (index, current action key)
    fn buttons(&mut self) -> Vec<(u32, String)> {
        vec![]
    }
    fn set_button(&mut self, _index: u32, _action: &str) -> Res<()> {
        no()
    }
}

/// Words that say nothing about which mouse it is.
const COMMON: [&str; 12] =
    ["mouse", "gaming", "wireless", "wired", "optical", "usb", "receiver", "edition", "inc", "the", "hp", "rgb"];

fn words(name: &str) -> BTreeSet<String> {
    let low = name.to_lowercase();
    let w = low.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty() && !COMMON.contains(w));
    w.map(str::to_owned).collect()
}

/// "HyperX Pulsefire Haste" and "HP, Inc HyperX Pulsefire Haste" are the same mouse.
pub fn same_mouse(a: &str, b: &str) -> bool {
    let (a, b) = (words(a), words(b));
    !a.is_empty() && !b.is_empty() && (a.is_subset(&b) || b.is_subset(&a))
}

/// Join the providers' lists. Two mice from one provider are never merged.
pub fn merge(groups: Vec<Vec<Box<dyn Device>>>) -> Vec<Box<dyn Device>> {
    let mut out: Vec<Box<dyn Device>> = vec![];
    for group in groups {
        let earlier: Vec<String> = out.iter().map(|d| d.info().name.clone()).collect();
        out.extend(group.into_iter().filter(|d| !earlier.iter().any(|e| same_mouse(&d.info().name, e))));
    }
    out
}

/// Every device found, plus hints on what could be installed for more.
pub fn detect(ctx: &Ctx, with_openrgb: bool) -> (Vec<Box<dyn Device>>, Vec<String>) {
    if !ctx.var("CLICKWELL_NO_HARDWARE").is_empty() {
        return (vec![], vec![]);
    }
    let native = native::probe(ctx);
    let (rb, hint) = ratbag::probe();
    let mut hints: Vec<String> = hint.into_iter().collect();
    let mut groups = vec![native, rb];
    if with_openrgb {
        let (rgb, hint) = openrgb::probe(ctx);
        groups.push(rgb);
        hints.extend(hint);
    }
    (merge(groups), hints)
}
