"""Desktop backends. Each one lists mice, reads/applies settings live and makes them stick.

Settings are a plain dict:
    speed        float -1..1   (0 = no change)
    accel        "flat" | "adaptive"
    natural      bool          natural (reversed) scrolling
    left_handed  bool          swap left/right buttons
    middle_emu   bool          left+right together = middle click
    scroll       float 0.1..3  scroll speed multiplier (1 = normal)
"""
import json
import os
import re
import shutil
import subprocess
from pathlib import Path

DEFAULTS = {"speed": 0.0, "accel": "adaptive", "natural": False,
            "left_handed": False, "middle_emu": False, "scroll": 1.0}

ALL = "*"   # "every mouse" pseudo-device

HOME = Path.home()
CONF = Path(os.environ.get("XDG_CONFIG_HOME", HOME / ".config"))
STATE = CONF / "clickwell" / "settings.json"
# Desktop config files (hypr, sway, autostart, kdeglobals, gtk) live in the host's ~/.config, which
# differs from XDG_CONFIG_HOME inside a Flatpak sandbox.
def host_conf():
    return HOME / ".config" if os.path.exists("/.flatpak-info") else CONF


def run(*cmd, check=False):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if check and p.returncode:
        return None
    return p.stdout


def load_state():
    try:
        return json.loads(STATE.read_text())
    except (OSError, ValueError):
        return {}


def save_state(data):
    STATE.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2))
    tmp.replace(STATE)


def merged(state, dev):
    s = dict(DEFAULTS)
    s.update(state.get(ALL, {}))
    if dev != ALL:
        s.update(state.get(dev, {}))
    return s


def clamp(v, lo, hi):
    return max(lo, min(hi, float(v)))


def lua_bool(b):
    return "true" if b else "false"


def hl_fields(s, device=True):
    """Hyprland field -> value pairs for one settings dict (global input has no middle emulation)."""
    f = [("sensitivity", round(clamp(s["speed"], -1, 1), 3)),
         ("accel_profile", s["accel"]),
         ("natural_scroll", bool(s["natural"])),
         ("left_handed", bool(s["left_handed"])),
         ("middle_button_emulation", bool(s["middle_emu"])),
         ("scroll_factor", round(clamp(s["scroll"], 0.1, 3), 2))]
    return f if device else [x for x in f if x[0] != "middle_button_emulation"]


def lua_value(v):
    if isinstance(v, bool):
        return lua_bool(v)
    if isinstance(v, str):
        return json.dumps(v)
    return repr(v)


def write_atomic(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".clickwell-tmp")
    tmp.write_text(text)
    tmp.replace(path)


def hook_line(main, line, marker="clickwell"):
    """Append `line` to the user's main config once, keeping a backup of the original."""
    try:
        text = main.read_text()
    except OSError:
        return False
    if marker in text:
        return True
    bak = main.with_name(main.name + ".bak-clickwell")
    if not bak.exists():
        shutil.copy2(main, bak)
    with open(main, "a") as f:
        f.write(("\n" if not text.endswith("\n") else "") + line + "\n")
    return True


class Backend:
    name = "none"
    per_device = True
    has = {"speed", "accel", "natural", "left_handed", "middle_emu", "scroll"}
    note = ""

    def mice(self):
        return []

    def current(self):
        """What the desktop uses right now (seeds the app on first run, so opening it changes nothing)."""
        return dict(DEFAULTS)

    def apply(self, state, dev):
        """Apply live AND persist. Returns an error string or None."""
        return None


# ---------------------------------------------------------------- Hyprland
class Hyprland(Backend):
    name = "Hyprland"

    def __init__(self):
        self.lua = (host_conf() / "hypr" / "hyprland.lua").exists()

    def mice(self):
        out = run("hyprctl", "devices", "-j")
        try:
            names = [m["name"] for m in json.loads(out)["mice"]]
        except (TypeError, ValueError, KeyError):
            return []
        return [n for n in names if not re.search(r"consumer-control|system-control|keyboard|touchpad", n)]

    def current(self):
        s = dict(DEFAULTS)
        def opt(name):
            try:
                return json.loads(run("hyprctl", "getoption", name, "-j"))
            except (TypeError, ValueError):
                return {}
        o = opt("input:sensitivity"); s["speed"] = o.get("float", 0.0)
        o = opt("input:accel_profile"); s["accel"] = "flat" if o.get("str", "").strip() == "flat" else "adaptive"
        for key, name in (("natural", "input:natural_scroll"), ("left_handed", "input:left_handed")):
            o = opt(name); s[key] = bool(o.get("bool", o.get("int", 0)))
        o = opt("input:scroll_factor"); s["scroll"] = o.get("float", 1.0) or 1.0
        return s

    def lua_text(self, state, mice):
        lines = ["-- written by Clickwell (mouse settings). Edit in the app, not here."]
        g = merged(state, ALL)
        body = ", ".join(f"{k} = {lua_value(v)}" for k, v in hl_fields(g, False))
        lines.append(f"hl.config({{ input = {{ {body} }} }})")
        for dev in mice:
            if dev in state:
                body = ", ".join(f"{k} = {lua_value(v)}" for k, v in hl_fields(merged(state, dev)))
                lines.append(f"hl.device({{ name = {json.dumps(dev)}, {body} }})")
        return "\n".join(lines) + "\n"

    def conf_text(self, state, mice):
        lines = ["# written by Clickwell (mouse settings). Edit in the app, not here.", "input {"]
        lines += [f"    {k} = {lua_value(v)}" for k, v in hl_fields(merged(state, ALL), False)]
        lines.append("}")
        for dev in mice:
            if dev in state:
                lines += ["device {", f"    name = {dev}"]
                lines += [f"    {k} = {lua_value(v)}" for k, v in hl_fields(merged(state, dev))]
                lines.append("}")
        return "\n".join(lines) + "\n"

    def apply(self, state, dev):
        mice = self.mice()
        if self.lua:
            text = self.lua_text(state, mice)
            write_atomic(host_conf() / "hypr" / "clickwell.lua", text)
            hook_line(host_conf() / "hypr" / "hyprland.lua",
                      'pcall(dofile, os.getenv("HOME") .. "/.config/hypr/clickwell.lua") -- clickwell')
            for stmt in text.splitlines()[1:]:
                if (run("hyprctl", "eval", stmt) or "").strip() not in ("ok", ""):
                    return "Hyprland refused a setting"
        else:
            write_atomic(host_conf() / "hypr" / "clickwell.conf", self.conf_text(state, mice))
            hook_line(host_conf() / "hypr" / "hyprland.conf", "source = ~/.config/hypr/clickwell.conf # clickwell")
            run("hyprctl", "reload")
        return None


# ---------------------------------------------------------------- Sway
class Sway(Backend):
    name = "Sway"

    def mice(self):
        out = run("swaymsg", "-t", "get_inputs", "-r")
        try:
            return [i["identifier"] for i in json.loads(out) if i.get("type") == "pointer"
                    and "touchpad" not in i["identifier"].lower()]
        except (TypeError, ValueError):
            return []

    @staticmethod
    def lines(state, mice):
        def one(sel, s):
            yn = lambda b: "enabled" if b else "disabled"
            return [f"input {sel} pointer_accel {clamp(s['speed'], -1, 1):.3f}",
                    f"input {sel} accel_profile {s['accel']}",
                    f"input {sel} natural_scroll {yn(s['natural'])}",
                    f"input {sel} left_handed {yn(s['left_handed'])}",
                    f"input {sel} middle_emulation {yn(s['middle_emu'])}",
                    f"input {sel} scroll_factor {clamp(s['scroll'], 0.1, 3):.2f}"]
        out = one("type:pointer", merged(state, ALL))
        for dev in mice:
            if dev in state:
                out += one(json.dumps(dev), merged(state, dev))
        return out

    def apply(self, state, dev):
        lines = self.lines(state, self.mice())
        write_atomic(host_conf() / "sway" / "clickwell", "# written by Clickwell\n" + "\n".join(lines) + "\n")
        hook_line(host_conf() / "sway" / "config", "include ~/.config/sway/clickwell # clickwell")
        for l in lines:
            run("swaymsg", l)
        return None


# ---------------------------------------------------------------- GNOME
class Gnome(Backend):
    name = "GNOME"
    per_device = False
    has = {"speed", "accel", "natural", "left_handed", "middle_emu"}
    note = "GNOME applies one setting to every mouse."
    SCHEMA = "org.gnome.desktop.peripherals.mouse"

    @staticmethod
    def commands(s):
        g = Gnome.SCHEMA
        b = lambda v: "true" if v else "false"
        return [[g, "speed", f"{clamp(s['speed'], -1, 1):.3f}"],
                [g, "accel-profile", s["accel"]],
                [g, "natural-scroll", b(s["natural"])],
                [g, "left-handed", b(s["left_handed"])],
                ["org.gnome.desktop.peripherals.mouse", "middle-click-emulation", b(s["middle_emu"])]]

    def current(self):
        s = dict(DEFAULTS)
        get = lambda k: (run("gsettings", "get", self.SCHEMA, k) or "").strip()
        try:
            s["speed"] = float(get("speed") or 0)
        except ValueError:
            pass
        s["accel"] = "flat" if get("accel-profile") == "'flat'" else "adaptive"
        s["natural"] = get("natural-scroll") == "true"
        s["left_handed"] = get("left-handed") == "true"
        s["middle_emu"] = get("middle-click-emulation") == "true"
        return s

    def apply(self, state, dev):
        for c in self.commands(merged(state, ALL)):
            run("gsettings", "set", *c)
        return None


# ---------------------------------------------------------------- KDE Plasma (Wayland)
class Kde(Backend):
    name = "KDE Plasma"
    has = {"speed", "accel", "natural", "left_handed", "middle_emu", "scroll"}
    BUS = "org.kde.KWin"

    def _qdbus(self):
        return shutil.which("qdbus6") or shutil.which("qdbus")

    def _devices(self):
        q = self._qdbus()
        if not q:
            return {}
        out = run(q, self.BUS, "/org/kde/KWin/InputDevice") or ""
        found = {}
        for path in re.findall(r"/org/kde/KWin/InputDevice/event\d+", out):
            get = lambda p: (run(q, self.BUS, path, "org.freedesktop.DBus.Properties.Get",
                                 "org.kde.KWin.InputDevice", p) or "").strip()
            if get("pointer") == "true" and get("touchpad") != "true":
                found[get("name")] = (path, get("vendor"), get("product"))
        return found

    def mice(self):
        return list(self._devices())

    @staticmethod
    def props(s):
        return {"pointerAcceleration": f"{clamp(s['speed'], -1, 1):.3f}",
                "pointerAccelerationProfileFlat": "true" if s["accel"] == "flat" else "false",
                "pointerAccelerationProfileAdaptive": "false" if s["accel"] == "flat" else "true",
                "naturalScroll": "true" if s["natural"] else "false",
                "leftHanded": "true" if s["left_handed"] else "false",
                "middleEmulation": "true" if s["middle_emu"] else "false",
                "scrollFactor": f"{clamp(s['scroll'], 0.1, 3):.2f}"}

    def apply(self, state, dev):
        q = self._qdbus()
        cfg = {"PointerAcceleration": "pointerAcceleration",
               "PointerAccelerationProfile": None, "NaturalScroll": "naturalScroll",
               "LeftHanded": "leftHanded", "MiddleButtonEmulation": "middleEmulation",
               "ScrollFactor": "scrollFactor"}
        for name, (path, vendor, product) in self._devices().items():
            p = self.props(merged(state, name))
            for prop, val in p.items():
                run(q, self.BUS, path, "org.freedesktop.DBus.Properties.Set",
                    "org.kde.KWin.InputDevice", prop, val)
            group = ["--group", "Libinput", "--group", str(int(vendor)), "--group", str(int(product)),
                     "--group", name]
            for key, prop in cfg.items():
                val = ("1" if p["pointerAccelerationProfileFlat"] == "true" else "2") if prop is None else p[prop]
                run("kwriteconfig6", "--file", "kcminputrc", *group, "--key", key, val)
        return None


# ---------------------------------------------------------------- X11 (any desktop)
class X11(Backend):
    name = "X11"
    has = {"speed", "accel", "natural", "left_handed", "middle_emu", "scroll"}
    note = "Settings are re-applied each login by Clickwell's autostart entry."

    def mice(self):
        out = run("xinput", "list", "--name-only") or ""
        names = [l.strip() for l in out.splitlines() if l.strip()]
        keep = []
        for n in names:
            props = run("xinput", "list-props", n) or ""
            if "libinput Accel Speed" in props and "Tapping Enabled" not in props:
                keep.append(n)
        return keep

    @staticmethod
    def props(s):
        flat = s["accel"] == "flat"
        return [("libinput Accel Speed", [f"{clamp(s['speed'], -1, 1):.3f}"]),
                ("libinput Accel Profile Enabled", ["0", "1", "0"] if flat else ["1", "0", "0"]),
                ("libinput Natural Scrolling Enabled", ["1" if s["natural"] else "0"]),
                ("libinput Left Handed Enabled", ["1" if s["left_handed"] else "0"]),
                ("libinput Middle Emulation Enabled", ["1" if s["middle_emu"] else "0"]),
                ("libinput Scrolling Pixel Distance", [str(int(round(15 / clamp(s["scroll"], 0.1, 3))))])]

    def apply(self, state, dev):
        for name in self.mice():
            for prop, vals in self.props(merged(state, name)):
                run("xinput", "set-prop", name, prop, *vals)
        write_autostart()
        return None


def write_autostart():
    write_atomic(host_conf() / "autostart" / "clickwell-apply.desktop",
                 "[Desktop Entry]\nType=Application\nName=Clickwell (apply mouse settings)\n"
                 "Exec=clickwell --apply\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n")


def detect(env=os.environ):
    desk = env.get("XDG_CURRENT_DESKTOP", "").lower()
    if env.get("HYPRLAND_INSTANCE_SIGNATURE"):
        return Hyprland()
    if env.get("SWAYSOCK"):
        return Sway()
    if env.get("XDG_SESSION_TYPE") == "x11" and shutil.which("xinput"):
        return X11()
    if "kde" in desk:
        return Kde()
    if any(d in desk for d in ("gnome", "unity", "pantheon", "budgie")):
        return Gnome()
    return Backend()
