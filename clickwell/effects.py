"""Software lighting effects.

* Mice whose provider has hardware modes (OpenRGB, libratbag) get breathing / colour cycle from the
  mouse itself; nothing here runs for them.
* The native HyperX Pulsefire Haste only stores a static colour. Breathing / rainbow for it are an
  opt-in software effect played by the background service: at most 10 frames a second, live
  "direct" frames only (hyperx.Mouse().set) — never the save sequence in a loop. When the effect
  stops, the saved static colour from lighting.json is sent again.

lighting.json (native HyperX):  {"color": "rrggbb", "brightness": 100, "effect": "solid"|"off",
                                 "soft_effect": "none"|"breathing"|"rainbow", "soft_period": 4}
"""
import colorsys
import json
import math
import threading
import time

from . import backends

SOFT_EFFECTS = [("none", "Off (static colour)"), ("breathing", "Breathing"), ("rainbow", "Rainbow cycle")]
MAX_FPS = 10
LIGHT_FILE = backends.CONF / "clickwell" / "lighting.json"


def load_light(path=None):
    try:
        d = json.loads((path or LIGHT_FILE).read_text())
    except (OSError, ValueError):
        d = {}
    return {"color": "ffffff", "brightness": 100, "effect": "solid", "soft_effect": "none", "soft_period": 4, **d}


def soft_wanted(light):
    return light.get("soft_effect", "none") in ("breathing", "rainbow") and light.get("effect") != "off"


def breathing(t, rgb, brightness=100, period=4.0):
    """Smooth sine 'breath' between 5 % and the set brightness."""
    k = 0.5 - 0.5 * math.cos(2 * math.pi * (t % period) / period)
    level = (0.05 + 0.95 * k) * max(0, min(100, brightness)) / 100
    return tuple(round(c * level) for c in rgb)


def rainbow(t, brightness=100, period=8.0):
    r, g, b = colorsys.hsv_to_rgb((t % period) / period, 1.0, max(0, min(100, brightness)) / 100)
    return (round(r * 255), round(g * 255), round(b * 255))


def frame_at(light, t):
    from .hyperx import parse_hex
    period = max(1.0, float(light.get("soft_period", 4) or 4))
    if light.get("soft_effect") == "rainbow":
        return rainbow(t, light["brightness"], period * 2)
    return breathing(t, parse_hex(light["color"]), light["brightness"], period)


def static_rgb(light):
    from .hyperx import parse_hex, scale
    return (0, 0, 0) if light.get("effect") == "off" else scale(parse_hex(light["color"]), light["brightness"])


class SoftEffect:
    """Plays a software effect on a device with .set(rgb) in a thread; stop() restores the static colour."""

    def __init__(self, light, open_mouse=None, fps=8):
        self.light = light
        self.fps = max(1, min(MAX_FPS, fps))
        self.open_mouse = open_mouse or self._hyperx
        self.stop_ev = threading.Event()
        self.thread = None
        self.frames = 0

    @staticmethod
    def _hyperx():
        from . import hyperx
        return hyperx.Mouse()

    def start(self):
        self.thread = threading.Thread(target=self._loop, name="clickwell-light", daemon=True)
        self.thread.start()
        return self

    def _loop(self):
        t0 = time.monotonic()
        mouse = None
        while not self.stop_ev.is_set():
            try:
                mouse = mouse or self.open_mouse()
                rgb = frame_at(self.light, time.monotonic() - t0)
                mouse.set(rgb, 100, "solid")
                self.frames += 1
            except (OSError, ValueError):       # unplugged / not permitted: try again later
                mouse = None
                self.stop_ev.wait(3)
                continue
            self.stop_ev.wait(1.0 / self.fps)

    def stop(self, restore=True):
        self.stop_ev.set()
        if self.thread:
            self.thread.join(timeout=3)
        if restore:
            try:
                self.open_mouse().set(static_rgb(self.light), 100, "solid")
            except (OSError, ValueError):
                pass
