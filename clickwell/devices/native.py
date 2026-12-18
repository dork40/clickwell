"""Native drivers shipped with Clickwell (currently: HyperX Pulsefire Haste wired)."""
from .. import hyperx
from .base import Device


class HyperXHaste(Device):
    provider = "Clickwell (native)"
    name = "HyperX Pulsefire Haste"
    id = "native:hyperx-haste"
    caps = frozenset({"lighting"})
    effects = ()

    def __init__(self):
        self.writable = hyperx.available()

    def set_light(self, rgb, brightness=100, effect=None, on=True, save=False):
        eff = "solid" if on else "off"
        m = hyperx.Mouse()
        (m.save if save else m.set)(rgb, brightness, eff)


def probe():
    return [HyperXHaste()] if hyperx.find_device() else []
