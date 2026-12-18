"""libratbag provider: talks to ratbagd over D-Bus (org.freedesktop.ratbag1).

Covers Logitech G-series (HID++), SteelSeries, Roccat, some Razer, Glorious /
Sinowealth and more: https://github.com/libratbag/libratbag/tree/master/data/devices
Changes are written into the mouse with Device.Commit().
"""
from .base import Device

BUS = "org.freedesktop.ratbag1"
ROOT = "/org/freedesktop/ratbag1"
IFACE = BUS + "."

LED_OFF, LED_ON, LED_CYCLE, LED_BREATHING = 0, 1, 2, 3
LED_NAMES = {LED_ON: "Solid", LED_CYCLE: "Colour cycle", LED_BREATHING: "Breathing"}
ACTION_NONE, ACTION_BUTTON, ACTION_SPECIAL, ACTION_KEY, ACTION_MACRO = 0, 1, 2, 3, 4
BUTTON_NAMES = {1: "Left click", 2: "Right click", 3: "Middle click", 4: "Back", 5: "Forward"}
SPECIALS = {  # ratbag_button_action_special values (libratbag.h)
    (1 << 30) + 1: "Wheel left", (1 << 30) + 2: "Wheel right", (1 << 30) + 3: "Wheel up",
    (1 << 30) + 4: "Wheel down", (1 << 30) + 6: "DPI up", (1 << 30) + 7: "DPI down",
    (1 << 30) + 8: "DPI cycle up", (1 << 30) + 11: "Profile cycle up", (1 << 30) + 15: "DPI shift",
}


class Bus:
    """Thin wrapper so tests can swap in a fake: get(path, iface, prop), set(...), call(...)."""

    def __init__(self):
        from gi.repository import Gio
        self.Gio = Gio
        self.conn = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        self.cache = {}

    def proxy(self, path, iface):
        key = (path, iface)
        if key not in self.cache:
            self.cache[key] = self.Gio.DBusProxy.new_sync(self.conn, 0, None, BUS, path, IFACE + iface, None)
        return self.cache[key]

    def get(self, path, iface, prop):
        v = self.proxy(path, iface).get_cached_property(prop)
        return v.unpack() if v is not None else None

    def set(self, path, iface, prop, variant):
        from gi.repository import GLib
        self.conn.call_sync(BUS, path, "org.freedesktop.DBus.Properties", "Set",
                            GLib.Variant("(ssv)", (IFACE + iface, prop, variant)), None, 0, 3000, None)
        self.cache.pop((path, iface), None)

    def call(self, path, iface, method):
        self.proxy(path, iface).call_sync(method, None, 0, 5000, None)


def V(sig, val):
    from gi.repository import GLib
    return GLib.Variant(sig, val)


class RatbagMouse(Device):
    provider = "libratbag"

    def __init__(self, bus, path, variant=V):
        self.bus, self.path, self.V = bus, path, variant
        self.name = bus.get(path, "Device", "Name") or "Mouse"
        self.id = "ratbag:" + (bus.get(path, "Device", "Model") or path)
        profiles = bus.get(path, "Device", "Profiles") or []
        self.profile = next((p for p in profiles if bus.get(p, "Profile", "IsActive")), profiles[0] if profiles else None)
        caps = set()
        if self.profile:
            if self._leds():
                caps.add("lighting")
                modes = bus.get(self._leds()[0], "Led", "Modes") or []
                self.effects = [LED_NAMES[m] for m in modes if m in LED_NAMES]
                if len(self.effects) > 1:
                    caps.add("effects")
            if self._resolution() and self.dpi_choices():
                caps.add("dpi")
            if len(self.rate_choices()) > 1:
                caps.add("rate")
            if any(k != "none" for _, k in self.buttons()):   # all 'none' = driver can't remap
                caps.add("buttons")
        self.caps = frozenset(caps)

    def g(self, path, iface, prop):
        return self.bus.get(path, iface, prop)

    def commit(self):
        self.bus.call(self.path, "Device", "Commit")

    # lighting
    def _leds(self):
        return self.g(self.profile, "Profile", "Leds") or []

    def set_light(self, rgb, brightness=100, effect=None, on=True, save=False):
        by_name = {v: k for k, v in LED_NAMES.items()}
        mode = by_name.get(effect or "", LED_ON) if on else LED_OFF
        for led in self._leds():
            self.bus.set(led, "Led", "Mode", self.V("u", mode))
            if on:
                self.bus.set(led, "Led", "Color", self.V("(uuu)", tuple(int(c) for c in rgb)))
                self.bus.set(led, "Led", "Brightness", self.V("u", round(255 * brightness / 100)))
        self.commit()

    # dpi
    def _resolution(self):
        res = self.g(self.profile, "Profile", "Resolutions") or []
        return next((r for r in res if self.g(r, "Resolution", "IsActive")), res[0] if res else None)

    def dpi_choices(self):
        return list(self.g(self._resolution(), "Resolution", "Resolutions") or [])

    def get_dpi(self):
        v = self.g(self._resolution(), "Resolution", "Resolution")
        return v[0] if isinstance(v, tuple) else v

    def set_dpi(self, dpi):
        r = self._resolution()
        cur = self.g(r, "Resolution", "Resolution")
        val = self.V("(uu)", (dpi, dpi)) if isinstance(cur, tuple) else self.V("u", dpi)
        self.bus.set(r, "Resolution", "Resolution", self.V("v", val))   # property type is 'v'

        self.commit()

    # polling rate
    def rate_choices(self):
        return list(self.g(self.profile, "Profile", "ReportRates") or [])

    def get_rate(self):
        return self.g(self.profile, "Profile", "ReportRate")

    def set_rate(self, hz):
        self.bus.set(self.profile, "Profile", "ReportRate", self.V("u", hz))
        self.commit()

    # buttons
    def buttons(self):
        out = []
        for b in self.g(self.profile, "Profile", "Buttons") or []:
            idx = self.g(b, "Button", "Index")
            out.append((idx, action_key(self.g(b, "Button", "Mapping"))))
        return out

    def button_actions(self):
        acts = [(f"button:{n}", label) for n, label in BUTTON_NAMES.items()]
        acts += [(f"special:{v}", label) for v, label in SPECIALS.items()]
        return acts + [("none", "Disabled")]

    def set_button(self, index, key):
        for b in self.g(self.profile, "Profile", "Buttons") or []:
            if self.g(b, "Button", "Index") == index:
                kind, _, val = key.partition(":")
                t = {"button": ACTION_BUTTON, "special": ACTION_SPECIAL}.get(kind, ACTION_NONE)
                inner = self.V("u", int(val or 0))
                self.bus.set(b, "Button", "Mapping", self.V("(uv)", (t, inner)))
                self.commit()
                return
        raise OSError(f"no button {index}")


def action_key(mapping):
    """(type, value) from ratbagd -> 'button:4' / 'special:N' / 'key:N' / 'macro' / 'none'."""
    if not mapping:
        return "none"
    t, v = mapping
    return {ACTION_BUTTON: f"button:{v}", ACTION_SPECIAL: f"special:{v}",
            ACTION_KEY: f"key:{v}", ACTION_MACRO: "macro"}.get(t, "none")


def action_label(key):
    kind, _, val = key.partition(":")
    if kind == "button":
        return BUTTON_NAMES.get(int(val), f"Button {val}")
    if kind == "special":
        return SPECIALS.get(int(val), "Special")
    return {"key": "Keyboard key", "macro": "Macro", "none": "Disabled"}.get(kind, key)


def probe(bus=None):
    """(devices, hint). Never raises: no ratbagd just means no ratbag mice."""
    try:
        bus = bus or Bus()
        paths = bus.get(ROOT, "Manager", "Devices")
    except Exception as e:  # noqa: BLE001 (GLib.Error, missing gi, …)
        return [], f"libratbag unavailable ({str(e).split(':')[-1].strip()})"
    if paths is None:
        return [], "Install libratbag (ratbagd) for DPI, polling rate and button settings."
    out = []
    for p in paths:
        try:
            out.append(RatbagMouse(bus, p))
        except Exception:  # noqa: BLE001  one odd device shouldn't hide the others
            pass
    return out, None


if __name__ == "__main__":   # python3 -m clickwell.devices.ratbag
    devs, hint = probe()
    print(hint or f"{len(devs)} device(s)")
    for d in devs:
        print(d.name, sorted(d.caps), d.dpi_choices()[:5], d.rate_choices())
