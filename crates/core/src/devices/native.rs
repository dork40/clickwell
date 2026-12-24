//! Drivers built into Clickwell: the wired HyperX Pulsefire Haste.

use super::{Caps, Device, Info, Light};
use crate::Res;
use crate::ctx::Ctx;
use crate::hyperx::{self, Wire};

pub struct HyperXHaste {
    info: Info,
    wire: Box<dyn Wire>,
}

impl HyperXHaste {
    pub fn new(wire: Box<dyn Wire>, writable: bool) -> Self {
        let info = Info {
            provider: "Clickwell (native)",
            name: "HyperX Pulsefire Haste".into(),
            id: "native:hyperx-haste".into(),
            caps: Caps { lighting: true, ..Caps::default() },
            writable,
            ..Info::default()
        };
        HyperXHaste { info, wire }
    }
}

impl Device for HyperXHaste {
    fn info(&self) -> &Info {
        &self.info
    }

    fn set_light(&mut self, l: &Light, save: bool) -> Res<()> {
        hyperx::show(self.wire.as_mut(), l.rgb, l.brightness, l.on, save).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => "no permission (the udev rule is missing)".into(),
            _ => e.to_string(),
        })
    }
}

fn node(ctx: &Ctx) -> Option<std::path::PathBuf> {
    #[cfg(feature = "fakes")]
    if !ctx.var("CLICKWELL_TEST_WIRE").is_empty() {
        return Some(ctx.var("CLICKWELL_TEST_WIRE").into());
    }
    // for trying things out without any chance of writing to a mouse
    ctx.var("CLICKWELL_NO_HARDWARE").is_empty().then(|| hyperx::find_device(&ctx.root)).flatten()
}

pub fn present(ctx: &Ctx) -> bool {
    node(ctx).is_some()
}

pub fn probe(ctx: &Ctx) -> Vec<Box<dyn Device>> {
    let Some(path) = node(ctx) else { return vec![] };
    let rw = rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK;
    let writable = rustix::fs::access(&path, rw).is_ok();
    vec![Box::new(HyperXHaste::new(hyperx::open(ctx), writable))]
}
