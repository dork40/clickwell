//! Built-in driver for the Glorious Model I 2 Wireless. One mouse, whether on its cable or its receiver.

use super::{Caps, Device, Info, Light, Tuning};
use crate::Res;
use crate::ctx::Ctx;
use crate::glorious::{self, Wire};

pub struct ModelI2 {
    info: Info,
    ctx: Ctx,
    wire: Box<dyn Wire>,
}

impl ModelI2 {
    pub fn new(ctx: &Ctx, wire: Box<dyn Wire>, writable: bool) -> Self {
        let info = Info {
            provider: "Clickwell (built-in)",
            name: glorious::NAME.into(),
            id: "glorious-i2".into(),
            caps: Caps { lighting: true, effects: true, levels: true, ..Caps::default() },
            effects: glorious::EFFECTS.map(|e| e.0.to_owned()).to_vec(),
            default_effect: glorious::EFFECTS[0].0.into(),
            writable,
            write_only: true,
        };
        ModelI2 { info, ctx: ctx.clone(), wire }
    }
}

impl Device for ModelI2 {
    fn info(&self) -> &Info {
        &self.info
    }

    /// Always kept by the mouse; there is no way to only show a colour.
    fn set_light(&mut self, l: &Light, _save: bool) -> Res<()> {
        glorious::send_light(&self.ctx, self.wire.as_mut(), l)
    }

    fn tuning(&mut self) -> Option<Tuning> {
        glorious::sent_tuning(&self.ctx)
    }

    fn set_tuning(&mut self, t: &Tuning) -> Res<()> {
        glorious::send_tuning(&self.ctx, self.wire.as_mut(), t)
    }
}

pub fn probe(ctx: &Ctx) -> Vec<Box<dyn Device>> {
    let Some((path, _)) = glorious::node(ctx) else { return vec![] };
    let wire = Box::new(glorious::Hidraw { root: ctx.root.clone() });
    vec![Box::new(ModelI2::new(ctx, wire, glorious::writable(&path)))]
}
