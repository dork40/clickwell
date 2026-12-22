#!/usr/bin/python3
"""Record what the Python Clickwell does, as test data for the Rust version.

    /usr/bin/python3 tests/parity/gen_fixtures.py [path of a Python checkout]

Everything runs in a throwaway HOME with every external command replaced by a recorder:
no desktop setting, service or mouse is touched. All names and values here are made up.
Give it a checkout with power.py to refresh power.json (skipped when it isn't there).
"""
import io
import json
import os
import random
import sys
import tempfile
from contextlib import redirect_stdout
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else REPO
OUT = REPO / "crates" / "core" / "tests" / "fixtures"
TMP = Path(tempfile.mkdtemp(prefix="cw-fix-"))
for k in list(os.environ):
    if k.startswith(("HYPRLAND", "SWAY", "WAYLAND", "XDG_", "DBUS", "DISPLAY")):
        del os.environ[k]
os.environ.update(HOME=str(TMP), XDG_CONFIG_HOME=str(TMP / ".config"), XDG_RUNTIME_DIR=str(TMP),
                  CLICKWELL_NO_SERVICE="1")
sys.dont_write_bytecode = True
sys.path.insert(0, str(SRC))

from evdev import ecodes as e  # noqa: E402
from clickwell import (backends, battery, dblclick, debounce, effects, filter as flt, hyperx, polling,  # noqa: E402
                       profiles, remap, sens, transfer, wallpaper, windows)
from clickwell.devices import openrgb as orgb, ratbag as rb, same_mouse  # noqa: E402

rnd = random.Random(20261221)


def write(name, data):
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / f"{name}.json").write_text(json.dumps(data, indent=1) + "\n")
    print("wrote", name)


STATES = [
    {},
    {"*": {}},
    {"*": {"speed": -0.3, "accel": "flat"}, "cool-mouse": {"speed": 0.5, "natural": True, "debounce_ms": 20}},
    {"*": {"speed": 9, "accel": "adaptive", "natural": 1, "left_handed": True, "middle_emu": True, "scroll": 0},
     "Maus \u00fc \"x\"": {"speed": -7, "scroll": 99}},
    {"*": {"speed": 0.123456789, "scroll": 1.005}, "a b": {"speed": 1e-05, "accel": "flat", "scroll": 2.675,
                                                            "left_handed": True, "future_key": {"kept": [1, 2.0]}}},
]
NAMES = ["cool-mouse", "Maus \u00fc \"x\"", "a b", "other"]


# ------------------------------------------------------------------ settings files
def settings():
    cases = []
    for s in STATES + [{"*": {"speed": v}} for v in (0.0, 1.0, -0.05, 0.1 + 0.2, 1e-5, 1.5e-7, 1e16, 123456789.125, 3)]:
        backends.save_state(s)
        cases.append({"state": s, "file": backends.STATE.read_text(), "compact": json.dumps(s),
                      "merged": {n: backends.merged(s, n) for n in ["*"] + NAMES}})
    write("settings", cases)


# ------------------------------------------------------------------ desktop backends
def desktop():
    calls = []
    replies = {}

    def run(*cmd, check=False):
        calls.append(list(cmd))
        return replies.get(" ".join(cmd), "")
    backends.run = run
    backends.shutil.which = lambda n: "/usr/bin/" + n
    out = {"text": [], "apply": []}
    H = backends.Hyprland.__new__(backends.Hyprland)
    for s in STATES:
        m = {n: backends.merged(s, n) for n in ["*"] + NAMES}
        out["text"].append({"state": s, "names": NAMES, "lua": H.lua_text(s, NAMES), "conf": H.conf_text(s, NAMES),
                            "sway": backends.Sway.lines(s, NAMES),
                            "gnome": {n: backends.Gnome.commands(x) for n, x in m.items()},
                            "kde": {n: backends.Kde.props(x) for n, x in m.items()},
                            "x11": {n: backends.X11.props(x) for n, x in m.items()}})
    hypr = json.dumps({"mice": [{"name": n} for n in ["cool-mouse", "cool-mouse-keyboard", "elan-touchpad",
                                                       "x-consumer-control", "other"]]})
    sway = json.dumps([{"identifier": "1:2:Cool", "type": "pointer"}, {"identifier": "3:4:Touchpad", "type": "pointer"},
                       {"identifier": "5:6:Kb", "type": "keyboard"}])
    K = "org.kde.KWin"
    g = "org.freedesktop.DBus.Properties.Get org.kde.KWin.InputDevice "
    setups = {
        "hyprland-lua": (backends.Hyprland, "cool-mouse", {"hyprctl devices -j": hypr}, ["hypr/hyprland.lua"]),
        "hyprland-conf": (backends.Hyprland, "cool-mouse", {"hyprctl devices -j": hypr}, ["hypr/hyprland.conf"]),
        "sway": (backends.Sway, "1:2:Cool", {"swaymsg -t get_inputs -r": sway}, ["sway/config"]),
        "gnome": (backends.Gnome, "x", {}, []),
        "kde": (backends.Kde, "Cool Mouse", {
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice": "/org/kde/KWin/InputDevice/event5\n/org/kde/KWin/InputDevice/event12\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event5 {g}pointer": "true\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event5 {g}touchpad": "false\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event5 {g}name": "Cool Mouse\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event5 {g}vendor": "1008\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event5 {g}product": "3983\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event12 {g}pointer": "true\n",
            f"/usr/bin/qdbus6 {K} /org/kde/KWin/InputDevice/event12 {g}touchpad": "true\n"}, []),
        "x11": (backends.X11, "Cool Mouse", {
            "xinput list --name-only": "Cool Mouse\nVirtual core pointer\nTouchpad\n",
            "xinput list-props Cool Mouse": "libinput Accel Speed (300): 0",
            "xinput list-props Touchpad": "libinput Accel Speed (300): 0\nlibinput Tapping Enabled (3): 1"}, []),
    }
    for name, (cls, dev, rep, mains) in setups.items():
        conf = backends.CONF
        import shutil as sh
        for d in ("hypr", "sway", "autostart"):
            sh.rmtree(conf / d, ignore_errors=True)
        for f in mains:
            (conf / f).parent.mkdir(parents=True, exist_ok=True)
            (conf / f).write_text("-- mine")
        replies.clear()
        replies.update(rep)
        calls.clear()
        b = cls()
        s = {"*": {"speed": -0.3, "accel": "flat"}, dev: {"speed": 0.5, "natural": True}}
        mice = b.mice()
        cur = b.current()
        n = len(calls)
        err = b.apply(s, dev)
        files = {str(p.relative_to(conf)): p.read_text() for d in ("hypr", "sway", "autostart")
                 for p in sorted((conf / d).glob("*"))}
        out["apply"].append({"backend": name, "state": s, "replies": rep, "mains": mains, "mice": mice, "current": cur,
                             "calls": calls[n:], "files": files, "err": err})
    write("desktop", out)


# ------------------------------------------------------------------ HyperX packets
def hyperx_packets():
    cols = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255), (0, 0, 0), (0x81, 0x34, 0x07)] + \
        [tuple(rnd.randrange(256) for _ in range(3)) for _ in range(12)]
    frames = [{"rgb": c, "brightness": b, "effect": eff, "packets": [p.hex() for p in hyperx.frame(c, b, eff)]}
              for c in cols for b in (5, 33, 50, 77, 100) for eff in ("solid", "off")]
    saves = [{"rgb": c, "ops": [(p.hex() if k == "set" else None) for k, p in hyperx.save_sequence(c)]} for c in cols[::5]]
    scale = [[c, b, hyperx.scale((c, c, c), b)[0]] for b in range(0, 101, 3) for c in range(0, 256, 5)]
    write("hyperx", {"frames": frames, "saves": saves, "scale": scale, "ioctl": hyperx.USBDEVFS_CONTROL,
                     "set": [0x21, 0x09, 0x0300, 3], "get": [0xA1, 0x01, 0x0300, 3]})


# ------------------------------------------------------------------ debounce / click-lock / remap
def input_logic():
    runs = []
    for ms in (0, 5, 20, 55):
        lk, t, steps = debounce.Lockout(ms), 0.0, []
        for _ in range(300):
            t = round(t + rnd.choice([0.0005, 0.001, 0.004, 0.012, 0.03, 0.09]), 4)
            if rnd.random() < 0.3:
                steps.append(["expire", t, [list(x) for x in lk.expire(t)]])
            else:
                c, v = rnd.choice([0x110, 0x110, 0x111, 0x113]), rnd.randrange(2)
                steps.append(["feed", t, c, v, lk.feed(c, v, t)])
        runs.append({"ms": ms, "steps": steps})
    locks = []
    for ms in (0, 300, 1000):
        cl, t, v, steps = debounce.ClickLock(ms), 0.0, 0, []
        for _ in range(120):
            t, v = round(t + rnd.choice([0.05, 0.2, 0.4, 1.1]), 3), 1 - v
            steps.append([v, t, cl.feed(v, t), cl.locked, cl.releasing])
        locks.append({"ms": ms, "steps": steps})

    def attempt(fn, *a):
        try:
            return {"ok": fn(*a)}
        except ValueError as ex:
            return {"err": str(ex)}
    combos = ["ctrl+shift+t", "super + F5", "BTN_MIDDLE", "ctrl+nosuchkey", "", "+", "ctrl+plus", "volup", "KEY_A", "a",
              "Win+Print", "alt+/", "é", "btn_side", "key_bogus", "F24", "0", "pgdn"]
    macros = ["Hi!{wait 150}{ctrl+v}{{", "a{enter}b", "{wait 2s}x", "{delay 5 ms}", "{SLEEP3}", "{bogus}", "tab\there",
              "é", "}}{{", "{}", "~`|\\\"'<>?", "{ wait 7 }", "{", "Aa Zz 09"]
    acts = [{"type": "button", "code": "BTN_MIDDLE"}, {"type": "button", "code": "KEY_A"}, {"type": "button"},
            {"type": "key", "keys": "ctrl+c"}, {"type": "key", "keys": "zz+c"}, {"type": "macro", "text": "Hi{enter}"},
            {"type": "macro", "text": "é"}, {"type": "command", "cmd": "true"}, {"type": "command", "cmd": "  "},
            {"type": "disabled"}, {"type": "what"}, {}]
    rm = {"BTN_SIDE": acts[3], "BTN_EXTRA": acts[0], "BTN_MIDDLE": acts[9], "BTN_FORWARD": acts[7],
          "BTN_BACK": acts[5], "BTN_TASK": acts[4]}
    r = remap.Remapper(rm)
    state = {"*": {"debounce_ms": 10, "click_lock_ms": 700, "remap": {"BTN_SIDE": {"type": "disabled"}}},
             "cwtest-mouse": {"debounce_ms": 0, "remap": {"BTN_EXTRA": {"type": "key", "keys": "a"}}},
             "other-one": {"debounce_ms": 33, "click_lock_ms": 900}}
    devs = [("CWTest Mouse", "usb-x/input0"), ("CWTest Mouse", "bt/1"), ("Touchpad", "i8042/serio1"),
            ("Other One", "usb-y"), ("Other", "bt"), ("HP, Inc HyperX Pulsefire Haste", "usb-z")]
    names = ["HP, Inc HyperX Pulsefire Haste", "Logitech G502 / X", "  Ünïcode Mäuse 3000! ", "a_b"]
    write("input", {
        "lockout": runs, "clicklock": locks,
        "combos": [[c, attempt(remap.parse_combo, c)] for c in combos],
        "macros": [[m, attempt(lambda m: [[a, b, ] for a, b in remap.macro_events(remap.parse_macro(m))], m)] for m in macros],
        "validate": [[a, attempt(remap.validate, a)] for a in acts], "describe": [[a, remap.describe(a)] for a in acts],
        "remap": rm, "needed": sorted(remap.needed_keys(rm)),
        "handle": [[c, v, r.handle(c, v)] for c in range(0x110, 0x118) for v in (1, 2, 0)],
        "state": state, "config": [[n, p, *flt.config_for(state, n, p), flt.click_lock_for(state, n, p)] for n, p in devs],
        "wanted": [[s, flt.wanted(s)] for s in STATES + [state, {"m": {"remap": {}}}, {"m": {"click_lock_ms": 5}}]],
        "norm": [[n, debounce.norm(n)] for n in names]})


def keys_table():
    ks = sorted((n, getattr(e, n)) for n in dir(e) if n.startswith(("KEY_", "BTN_")) and isinstance(getattr(e, n), int))
    t = "//! Linux key and button codes by name. Generated by tests/parity/gen_fixtures.py; sorted by name.\n\n" \
        "pub const KEYS: &[(&str, u16)] = &[\n" + "".join(f'    ("{n}", {v}),\n' for n, v in ks) + "];\n"
    (REPO / "crates/core/src/keys_table.rs").write_text(t)


# ------------------------------------------------------------------ light, wallpaper
def light():
    ls = [{}, {"color": "ff8800", "brightness": 60, "soft_effect": "breathing", "soft_period": 3},
          {"color": "#102030", "soft_effect": "rainbow", "brightness": 40}, {"effect": "off", "soft_effect": "rainbow"},
          {"soft_effect": "breathing", "soft_period": 0}, {"soft_effect": "breathing", "soft_period": 0.2, "extra": 1}]
    f = TMP / "l.json"
    out = []
    for d in ls:
        f.write_text(json.dumps(d))
        li = effects.load_light(f)
        out.append({"in": d, "loaded": json.dumps(li), "wanted": effects.soft_wanted(li), "static": effects.static_rgb(li),
                    "frames": [[t, effects.frame_at(li, t)] for t in (0, 0.4, 1.3, 2, 3.7, 6.1, 11.9)]})
    px = []
    for n, nc in ((0, 3), (40, 3), (60, 4), (200, 3)):
        for spread in (6, 255):
            base = [rnd.randrange(256 - spread + 1) for _ in range(3)]
            raw = bytes(b for _ in range(n) for b in [x + rnd.randrange(spread) for x in base] + [255] * (nc - 3))
            px.append({"nc": nc, "hex": raw.hex(), "rgb": wallpaper.dominant(raw, nc)})
    write("light", {"lights": out, "dominant": px})


# ------------------------------------------------------------------ providers
def providers():
    def mode(name, value=0, flags=0, color_mode=orgb.COLOR_NONE, colors=()):
        m = dict.fromkeys(orgb.MODE_FIELDS, 0)
        m.update(name=name, value=value, flags=flags, color_mode=color_mode, colors=list(colors), brightness_min=1,
                 brightness_max=9)
        return m

    def blob(name, modes, leds, matrix):
        import struct
        s = orgb.pack_string
        body = struct.pack("<i", 6) + b"".join(s(x) for x in (name, "V", "d", "1", "SN1", "HID"))
        body += struct.pack("<Hi", len(modes), 0) + b"".join(orgb.pack_mode(m) for m in modes)
        body += struct.pack("<H", 1) + s("Zone") + struct.pack("<iIII", 0, 1, 1, len(leds))
        mat = struct.pack("<IIII", 1, 2, 0, 1) if matrix else b""
        body += struct.pack("<H", len(mat)) + mat
        body += struct.pack("<H", len(leds)) + b"".join(s(n) + struct.pack("<I", 0) for n in leds)
        body += struct.pack("<H", len(leds)) + b"".join(orgb.color((1, 2, 3)) for _ in leds)
        return struct.pack("<I", len(body) + 4) + body
    sets = {
        "per-led": ([mode("Direct", 0, orgb.FLAG_PER_LED, orgb.COLOR_PER_LED), mode("Off", 1)], ["Logo", "Wheel"], True),
        "specific": ([mode("Breathing", 0, orgb.FLAG_MODE_COLOR, orgb.COLOR_MODE_SPECIFIC, [(0, 0, 0)] * 2),
                      mode("Static", 5, orgb.FLAG_MODE_COLOR | orgb.FLAG_HAS_BRIGHTNESS | orgb.FLAG_MANUAL_SAVE,
                           orgb.COLOR_MODE_SPECIFIC, [(0, 0, 0)])], ["Logo"], False),
        "none": ([], [], False),
    }
    out = []
    for name, (modes, leds, matrix) in sets.items():
        b = blob("Test Viper", modes, leds, matrix)
        sent = []

        class C(orgb.Client):
            def __init__(self):
                pass

            def send(self, dev, pid, data=b""):
                sent.append(orgb.packet(dev, pid, data).hex())
        m = orgb.OpenRGBMouse(C(), 1, orgb.parse_controller(b))
        ops = []
        for args in (((200, 100, 0), 50, None, True, False), ((10, 20, 30), 100, None, True, True),
                     ((10, 20, 30), 35, "breathing", True, True), ((9, 9, 9), 100, None, False, False)):
            sent.clear()
            try:
                m.set_light(*args)
                ops.append({"args": args, "sent": list(sent)})
            except OSError as ex:
                ops.append({"args": args, "err": str(ex)})
        out.append({"name": name, "blob": b.hex(), "id": m.id, "caps": sorted(m.caps), "effects": m.effects,
                    "default": m.default_effect(), "ops": ops})
    pairs = [("HyperX Pulsefire Haste", "HP, Inc HyperX Pulsefire Haste"), ("Logitech G502", "Logitech G Pro Wireless"),
             ("Glorious Model O / O- Wireless", "Glorious Model D / D- Wireless"), ("Gaming Mouse", "Gaming Mouse"),
             ("Logitech G502 HERO", "Logitech G502 Hero Gaming Mouse")]
    keys = ["button:4", "button:9", "special:1073741830", "special:5", "key:30", "macro", "none", "what:1"]
    write("providers", {"openrgb": out, "same": [[a, b, same_mouse(a, b)] for a, b in pairs],
                        "labels": [[k, rb.action_label(k)] for k in keys],
                        "actions": rb.RatbagMouse.button_actions(None)})


# ------------------------------------------------------------------ profiles, windows, battery, maths, transfer
def rest():
    d = {"profiles": {"Shooter": {"classes": ["CS2"], "settings": {"speed": 0.0, "accel": "flat", "dpi": 1600}},
                      "Art": {"classes": ["krita", " Gimp "], "settings": {"scroll": 0.5}}, "Bare": {}}, "manual": None}
    eff = [[s, n, profiles.effective(s, d, n)] for s in STATES for n in (None, "Shooter", "Art", "Bare", "Gone")]
    profiles.save(d)
    saved = profiles.path().read_text()
    fresh = {"profiles": {}, "manual": None}
    profiles.toggle(fresh)
    lines = ["activewindow>>firefox,Mozilla, Firefox", "activewindow>>,", "workspace>>2", "activewindow>>x"]
    sway = [{"change": "focus", "container": {"app_id": None, "window_properties": {"class": "Steam"}}},
            {"change": "focus", "container": {"app_id": "foot"}}, {"change": "move"}, {"change": "close"},
            {"change": "title", "container": None}]
    bats = [{"name": "G305", "percent": p, "status": st, "kind": "mouse", "source": "kernel", "id": "x",
             "level": "critical" if p <= 10 else "low" if p <= 20 else "normal"}
            for p, st in ((3, "Discharging"), (5, "Charging"), (15, "Full"), (64, "Discharging"), (66, "Unknown"), (100, "Full"))]
    maths = []
    for g in sens.GAMES:
        for h in sens.GAMES:
            s = rnd.choice([0.3, 1, 2.5, 40, 100])
            maths.append([g, s, h, sens.cm360(g, s, 800), sens.convert(g, s, h, 800, 1600, 0.03, 0.05)])
    polls = []
    for hz in (125, 1000, 8000):
        st, t = polling.Stats(), 100.0
        ts = []
        for _ in range(200):
            t += rnd.choice([1, 1, 1, 1, 1.2, 3]) / hz if rnd.random() > 0.02 else 1.0
            st.add(t)
            ts.append(t)
        polls.append([ts, st.summary()])
    bad = [[], {"format": "x"}, {"format": transfer.FORMAT, "version": 9, "files": {}},
           {"format": transfer.FORMAT, "version": 1, "files": {"../evil.json": {}}},
           {"format": transfer.FORMAT, "version": 1, "files": {"a/b.json": {}}},
           {"format": transfer.FORMAT, "version": 1, "files": {"profiles/b.json": {}, "x.json": 3}},
           {"format": transfer.FORMAT, "version": 1, "files": {"settings.json": {"*": 3}}},
           {"format": transfer.FORMAT, "version": 1}, {"format": transfer.FORMAT, "version": "1"},
           {"format": transfer.FORMAT, "version": 1, "files": {"settings.json": {"*": {}}, "profiles/a.json": []}}]

    def val(x):
        try:
            return {"ok": transfer.summary(transfer.validate(x))}
        except ValueError as ex:
            return {"err": str(ex)}
    write("misc", {
        "profiles": d, "profiles_file": saved, "effective": eff,
        "choose": [[c, profiles.choose(d, c)] for c in ("cs2", "GIMP", "", "x")], "gaming": fresh,
        "hypr_lines": [[x, windows.parse_hypr_event(x)] for x in lines],
        "sway_lines": [[json.dumps(x), windows.parse_sway_event(json.dumps(x))] for x in sway],
        "note": windows.unsupported_note({"XDG_CURRENT_DESKTOP": "KDE"}),
        "battery": [[b, battery.icon(b), json.dumps(battery.waybar([b]))] for b in bats],
        "battery_none": json.dumps(battery.waybar([])),
        "sens": maths, "polling": polls, "transfer": [[x, val(x)] for x in bad],
        "dbl_notes": [[n, dblclick.note(n)] for n in ("GNOME", "KDE Plasma", "Hyprland")]})


def power():
    try:
        from clickwell import power as pw
    except ImportError:
        print("no power.py in this checkout: power.json left as it is")
        return
    prof = TMP / "pp"
    lf = pw.light_file()
    out = []
    for lt in ({}, {"power": {}}, {"power": {"enabled": True, "colors": {"quiet": "00ff00", "game": "#aabbcc"}}},
               {"power": {"enabled": 0, "colors": None}}):
        lf.parent.mkdir(parents=True, exist_ok=True)
        lf.write_text(json.dumps(lt))
        out.append([lt, pw.config()])
    raw = {}
    for r in ("low-power", "cool", "quiet", "balanced", "balanced-performance", "performance", "max-power", "custom"):
        prof.write_text(r + "\n")
        raw[r] = pw.profile(prof)
    cli = []
    for s in ("turbo", "auto", "nonsense", "game", "off", "quiet"):
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = pw.push(s)
        f = pw.override_file()
        cli.append([s, rc, buf.getvalue(), f.read_text() if f.exists() else None])
    write("power", {"config": out, "profiles": raw, "push": cli, "states": pw.STATES, "labels": pw.LABELS})


settings()
hyperx_packets()
input_logic()
keys_table()
light()
providers()
rest()
power()
desktop()          # last: it replaces the command runner
