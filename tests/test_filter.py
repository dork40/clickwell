"""Software remapping, the input filter and lighting effects."""
import os
import threading
import time

import pytest
from evdev import ecodes as e

from clickwell import effects, filter as flt, remap, wallpaper
from clickwell.backends import ALL


# ------------------------------------------------------------------ remap logic
def test_combo_and_keys():
    assert remap.parse_combo("ctrl+shift+t") == [e.KEY_LEFTCTRL, e.KEY_LEFTSHIFT, e.KEY_T]
    assert remap.parse_combo("super + F5") == [e.KEY_LEFTMETA, e.KEY_F5]
    assert remap.parse_combo("BTN_MIDDLE") == [e.BTN_MIDDLE]
    with pytest.raises(ValueError):
        remap.parse_combo("ctrl+nosuchkey")


def test_macro_parse():
    steps = remap.parse_macro("Hi!{wait 150}{ctrl+v}{{")
    assert steps[0] == ("keys", [e.KEY_LEFTSHIFT, e.KEY_H])
    assert steps[1] == ("keys", [e.KEY_I])
    assert steps[2] == ("keys", [e.KEY_LEFTSHIFT, e.KEY_1])
    assert steps[3] == ("wait", 0.15)
    assert steps[4] == ("keys", [e.KEY_LEFTCTRL, e.KEY_V])
    assert steps[5] == ("keys", [e.KEY_LEFTSHIFT, e.KEY_LEFTBRACE])
    ev = remap.macro_events([("keys", [e.KEY_LEFTSHIFT, e.KEY_H])])
    assert ev[:4] == [(e.KEY_LEFTSHIFT, 1), (e.KEY_H, 1), (e.KEY_H, 0), (e.KEY_LEFTSHIFT, 0)]


def test_remapper_actions():
    r = remap.Remapper({"BTN_SIDE": {"type": "key", "keys": "ctrl+c"},
                        "BTN_EXTRA": {"type": "button", "code": "BTN_MIDDLE"},
                        "BTN_MIDDLE": {"type": "disabled"},
                        "BTN_FORWARD": {"type": "command", "cmd": "true"},
                        "BTN_BACK": {"type": "macro", "text": "ab"},
                        "BTN_TASK": {"type": "key", "keys": "bogus+key"}})       # broken: left alone
    assert r.handle(e.BTN_SIDE, 1) == [("emit", e.KEY_LEFTCTRL, 1), ("emit", e.KEY_C, 1)]
    assert r.handle(e.BTN_SIDE, 0) == [("emit", e.KEY_C, 0), ("emit", e.KEY_LEFTCTRL, 0)]
    assert r.handle(e.BTN_EXTRA, 1) == [("emit", e.BTN_MIDDLE, 1)]
    assert r.handle(e.BTN_MIDDLE, 1) == [] and r.handle(e.BTN_MIDDLE, 0) == []
    assert r.handle(e.BTN_FORWARD, 1) == [("command", "true")] and r.handle(e.BTN_FORWARD, 0) == []
    assert r.handle(e.BTN_BACK, 1)[0][0] == "macro"
    assert r.handle(e.BTN_TASK, 1) == [("emit", e.BTN_TASK, 1)]
    assert r.handle(e.BTN_LEFT, 1) == [("emit", e.BTN_LEFT, 1)]


def test_needed_keys_and_validate():
    rm = {"BTN_SIDE": {"type": "key", "keys": "ctrl+c"}, "BTN_EXTRA": {"type": "macro", "text": "A"}}
    assert remap.needed_keys(rm) == {e.KEY_LEFTCTRL, e.KEY_C, e.KEY_LEFTSHIFT, e.KEY_A}
    with pytest.raises(ValueError):
        remap.validate({"type": "command", "cmd": " "})
    with pytest.raises(ValueError):
        remap.validate({"type": "button", "code": "KEY_A"})


def test_filter_config_matching():
    state = {ALL: {"debounce_ms": 10, "remap": {"BTN_SIDE": {"type": "disabled"}}},
             "cwtest-mouse": {"remap": {"BTN_EXTRA": {"type": "key", "keys": "a"}}}}
    ms, rm = flt.config_for(state, "CWTest Mouse", "usb-cwtest/input0")
    assert ms == 10 and set(rm) == {"BTN_SIDE", "BTN_EXTRA"}
    ms, rm = flt.config_for(state, "Touchpad", "i8042/serio1")           # built-in: 'All mice' skipped
    assert (ms, rm) == (0, {})
    assert flt.wanted(state) and not flt.wanted({ALL: {"speed": 0.2}})
    assert flt.service_needed({}, {"soft_effect": "rainbow", "effect": "solid"})
    assert not flt.service_needed({}, {"soft_effect": "rainbow", "effect": "off"})


# ------------------------------------------------------------------ effects
def test_effect_frames():
    assert effects.breathing(0, (255, 0, 0)) == (13, 0, 0)               # 5 % floor
    assert effects.breathing(2, (255, 0, 0), period=4) == (255, 0, 0)
    assert effects.rainbow(0) == (255, 0, 0)
    assert effects.rainbow(0, brightness=50) == (128, 0, 0)


class FakeMouse:
    def __init__(self, log):
        self.log = log

    def set(self, rgb, brightness=100, effect="solid"):
        self.log.append((time.monotonic(), rgb))


def test_soft_effect_rate_and_restore():
    log = []
    light = {"color": "00ff00", "brightness": 50, "effect": "solid", "soft_effect": "breathing", "soft_period": 2}
    fx = effects.SoftEffect(light, open_mouse=lambda: FakeMouse(log), fps=50).start()   # clamped to 10
    time.sleep(1.05)
    fx.stop()
    frames = log[:-1]
    assert 5 <= len(frames) <= 12
    assert log[-1][1] == (0, 128, 0)                                     # saved static colour back


# ------------------------------------------------------------------ wallpaper
def test_wallpaper_parsers(tmp_path):
    img = tmp_path / "wall paper.png"
    img.write_bytes(b"x")
    assert wallpaper.from_swww_query(f"DP-1: 2560x1440, scale: 1, currently displaying: image: {img}\n") == str(img)
    assert wallpaper.from_swww_query("DP-1: currently displaying: color: 000000") is None
    assert wallpaper.from_hyprpaper(f"preload = {img}\nwallpaper = DP-1,{img}\n") == str(img)
    assert wallpaper.from_hyprpaper(f"DP-1 = {img}") == str(img)


def test_dominant_colour():
    px = bytes([200, 30, 30] * 70 + [128, 128, 128] * 30 + [20, 20, 200] * 10)
    r, g, b = wallpaper.dominant(px)
    assert r == 255 and g < 110 and b < 110
    assert wallpaper.dominant(bytes([90, 90, 90] * 10)) == (90, 90, 90)


def test_dominant_of_file(tmp_path):
    gi = pytest.importorskip("gi")
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    pb = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 32, 32)
    pb.fill(0x2040C0FF)
    p = tmp_path / "w.png"
    pb.savev(str(p), "png", [], [])
    r, g, b = wallpaper.dominant_of_file(str(p))
    assert b == 255 and r < g < b


# ------------------------------------------------------------------ real uinput round trip
def _uinput_ok():
    return os.access("/dev/uinput", os.W_OK)


@pytest.mark.skipif(not _uinput_ok(), reason="needs /dev/uinput")
def test_filter_remaps_fake_mouse():
    import evdev
    caps = {e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE, e.BTN_SIDE, e.BTN_EXTRA], e.EV_REL: [e.REL_X, e.REL_Y]}
    fake = evdev.UInput(caps, name="CWTest Remap Mouse", phys="usb-cwtest/input0")
    stop = threading.Event()
    th = None
    try:
        time.sleep(0.5)
        state = {"cwtest-remap-mouse": {"remap": {"BTN_SIDE": {"type": "key", "keys": "shift+f24"},
                                                  "BTN_EXTRA": {"type": "disabled"}}}}
        lanes = flt.open_lanes(state, only_phys="usb-cwtest")
        assert len(lanes) == 1
        th = threading.Thread(target=flt.serve, args=(lanes, stop), daemon=True)
        th.start()
        time.sleep(0.5)
        out = next(evdev.InputDevice(p) for p in evdev.list_devices()
                   if evdev.InputDevice(p).phys == flt.PHYS and evdev.InputDevice(p).name == "CWTest Remap Mouse")
        assert e.KEY_F24 in out.capabilities()[e.EV_KEY]                    # advertised for the remap
        for code in (e.BTN_SIDE, e.BTN_EXTRA):   # harmless keys only: the desktop sees them
            fake.write(e.EV_KEY, code, 1)
            fake.syn()
            fake.write(e.EV_KEY, code, 0)
            fake.syn()
        fake.write(e.EV_REL, e.REL_X, 5)
        fake.syn()
        got, end = [], time.time() + 2
        while time.time() < end and not any(x == (e.EV_REL, e.REL_X, 5) for x in got):
            ev = out.read_one()
            if ev is None:
                time.sleep(0.01)
            elif ev.type != e.EV_SYN:
                got.append((ev.type, ev.code, ev.value))
        out.close()
        keys = [(c, v) for t, c, v in got if t == e.EV_KEY]
        assert keys == [(e.KEY_LEFTSHIFT, 1), (e.KEY_F24, 1), (e.KEY_F24, 0), (e.KEY_LEFTSHIFT, 0)]
        assert (e.EV_REL, e.REL_X, 5) in got
    finally:
        stop.set()
        if th:
            th.join(2)
        fake.close()
