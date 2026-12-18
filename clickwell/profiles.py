"""Per-app profiles: named sets of mouse settings that switch with the focused app.

profiles.json (next to settings.json):
    {"profiles": {"Gaming": {"classes": ["cs2", "steam_app_730"],
                             "settings": {"speed": 0.0, "accel": "flat", "scroll": 1.0, "dpi": 1600}}},
     "manual": "Gaming" | null,     # forced on by the quick toggle, beats app matching
     "base_dpi": 800}               # DPI to go back to when no profile with a DPI is active

A profile only overrides the keys it has; everything else comes from the normal settings.
"""
import json

from . import backends
from .backends import ALL

FILE = backends.CONF / "clickwell" / "profiles.json"
KEYS = ("speed", "accel", "scroll", "natural", "dpi", "light")
GAMING = "Gaming"
GAMING_DEFAULT = {"classes": [], "settings": {"speed": 0.0, "accel": "flat", "scroll": 1.0}}


def path():
    return backends.CONF / "clickwell" / "profiles.json"


def load():
    try:
        d = json.loads(path().read_text())
    except (OSError, ValueError):
        d = {}
    d.setdefault("profiles", {})
    d.setdefault("manual", None)
    return d


def save(data):
    backends.write_atomic(path(), json.dumps(data, indent=2))


def norm_class(c):
    return (c or "").strip().lower()


def match(data, cls):
    """Name of the first profile that lists this window class (case-insensitive), else None."""
    c = norm_class(cls)
    if not c:
        return None
    for name, p in data.get("profiles", {}).items():
        if c in (norm_class(x) for x in p.get("classes", [])):
            return name
    return None


def choose(data, cls):
    """Manual (quick toggle) profile wins, then the focused app's profile, then none."""
    m = data.get("manual")
    if m and m in data.get("profiles", {}):
        return m
    return match(data, cls)


def effective(state, data, name):
    """settings.json state with the profile's pointer settings laid over every entry."""
    out = {k: dict(v) for k, v in state.items()}
    if not name or name not in data.get("profiles", {}):
        return out
    over = {k: v for k, v in data["profiles"][name].get("settings", {}).items()
            if k in backends.DEFAULTS}
    out.setdefault(ALL, {})
    for k in out:
        out[k].update(over)
    return out


def add(data, name, settings=None):
    name = name.strip()
    if not name or name in data["profiles"]:
        return False
    data["profiles"][name] = {"classes": [], "settings": dict(settings or {})}
    return True


def rename(data, old, new):
    new = new.strip()
    if not new or old not in data["profiles"] or (new in data["profiles"] and new != old):
        return False
    data["profiles"] = {(new if k == old else k): v for k, v in data["profiles"].items()}
    if data.get("manual") == old:
        data["manual"] = new
    return True


def delete(data, name):
    data["profiles"].pop(name, None)
    if data.get("manual") == name:
        data["manual"] = None


def set_classes(data, name, classes):
    seen, out = set(), []
    for c in classes:
        c = c.strip()
        if c and norm_class(c) not in seen:
            seen.add(norm_class(c))
            out.append(c)
    data["profiles"][name]["classes"] = out


def toggle(data, name=GAMING):
    """Flip a quick profile on/off (creating Gaming with sane defaults). Returns the new on/off."""
    if name not in data["profiles"]:
        if name != GAMING:
            raise KeyError(name)
        data["profiles"][name] = json.loads(json.dumps(GAMING_DEFAULT))
    data["manual"] = None if data.get("manual") == name else name
    return data["manual"] == name


def status(data, name=GAMING):
    return data.get("manual") == name


class Applier:
    """Applies a profile (or the plain settings) once, skipping repeats. Hardware DPI is optional."""

    def __init__(self, backend, hw=None):
        self.backend = backend
        self.hw = hw            # callable -> devices.Device or None (lazy, hardware detection is slow)
        self.applied = object()

    def apply(self, name, force=False):
        data = load()
        if name == self.applied and not force:
            return None
        self.applied = name
        state = backends.load_state()
        err = self.backend.apply(effective(state, data, name), ALL)
        prof = data["profiles"].get(name, {}).get("settings", {}) if name else {}
        try:
            self._hardware(data, prof)
        except Exception as e:        # hardware is best effort, never kill the daemon
            print(f"clickwell: hardware profile failed: {e}")
        return err

    def _hardware(self, data, prof):
        if not self.hw:
            return
        want = prof.get("dpi") or data.get("base_dpi")
        if not want and "light" not in prof:
            return
        dev = self.hw()
        if not dev:
            return
        if want and "dpi" in getattr(dev, "caps", ()):
            if prof.get("dpi") and not data.get("base_dpi"):
                cur = dev.get_dpi()
                if cur:
                    data["base_dpi"] = cur
                    save(data)
            dev.set_dpi(int(want))
        light = prof.get("light")
        if light and "lighting" in getattr(dev, "caps", ()):
            dev.set_light(tuple(light.get("rgb", (255, 255, 255))), light.get("brightness", 100))
