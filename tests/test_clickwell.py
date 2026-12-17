import json

from clickwell import backends
from clickwell.backends import ALL, Gnome, Hyprland, Kde, Sway, X11, merged
from clickwell.debounce import Lockout, norm


STATE = {ALL: {"speed": -0.3, "accel": "flat"},
         "cool-mouse": {"speed": 0.5, "natural": True, "debounce_ms": 20}}


def test_merged_layers_device_over_all():
    s = merged(STATE, "cool-mouse")
    assert s["speed"] == 0.5 and s["accel"] == "flat" and s["natural"] is True
    assert merged(STATE, ALL)["natural"] is False


def test_hyprland_lua():
    h = Hyprland.__new__(Hyprland)
    text = h.lua_text(STATE, ["cool-mouse", "other"])
    lines = text.splitlines()
    assert lines[1].startswith("hl.config({ input = { sensitivity = -0.3, accel_profile = \"flat\"")
    assert "middle_button_emulation" not in lines[1]          # not a global input option
    assert lines[2].startswith('hl.device({ name = "cool-mouse", sensitivity = 0.5')
    assert "natural_scroll = true" in lines[2]
    assert len(lines) == 3                                      # "other" has no own settings


def test_hyprland_conf():
    h = Hyprland.__new__(Hyprland)
    text = h.conf_text(STATE, ["cool-mouse"])
    assert "    sensitivity = -0.3" in text and "    name = cool-mouse" in text
    assert text.count("{") == text.count("}")


def test_sway_lines():
    l = Sway.lines(STATE, ["cool-mouse"])
    assert "input type:pointer accel_profile flat" in l
    assert 'input "cool-mouse" natural_scroll enabled' in l


def test_gnome_and_kde_and_x11():
    s = merged(STATE, "cool-mouse")
    assert ["org.gnome.desktop.peripherals.mouse", "accel-profile", "flat"] in Gnome.commands(s)
    p = Kde.props(s)
    assert p["pointerAccelerationProfileFlat"] == "true" and p["naturalScroll"] == "true"
    x = dict(X11.props(s))
    assert x["libinput Accel Profile Enabled"] == ["0", "1", "0"]


def test_values_clamped():
    s = dict(backends.DEFAULTS, speed=9, scroll=0)
    f = dict(backends.hl_fields(s))
    assert f["sensitivity"] == 1 and f["scroll_factor"] == 0.1


def test_hook_line_once_with_backup(tmp_path):
    main = tmp_path / "hyprland.lua"
    main.write_text("-- mine\n")
    for _ in range(3):
        backends.hook_line(main, "pcall(dofile, 'x') -- clickwell", "clickwell")
    assert main.read_text().count("clickwell") == 1
    assert (tmp_path / "hyprland.lua.bak-clickwell").read_text() == "-- mine\n"


def test_state_roundtrip(tmp_path, monkeypatch):
    monkeypatch.setattr(backends, "STATE", tmp_path / "s.json")
    backends.save_state(STATE)
    assert backends.load_state() == json.loads(json.dumps(STATE))


def test_detect():
    assert backends.detect({"HYPRLAND_INSTANCE_SIGNATURE": "x"}).name == "Hyprland"
    assert backends.detect({"SWAYSOCK": "x"}).name == "Sway"
    assert backends.detect({"XDG_CURRENT_DESKTOP": "KDE", "XDG_SESSION_TYPE": "wayland"}).name == "KDE Plasma"
    assert backends.detect({"XDG_CURRENT_DESKTOP": "ubuntu:GNOME", "XDG_SESSION_TYPE": "wayland"}).name == "GNOME"


# ------------------------------------------------------------------ debounce
def test_chatter_press_is_dropped():
    lk = Lockout(20)
    assert lk.feed(0x110, 1, 0.000) == 1
    assert lk.feed(0x110, 0, 0.005) is None      # bounce
    assert lk.feed(0x110, 1, 0.008) is None      # bounce
    assert lk.expire(0.021) == []                # real state = pressed = sent, nothing to do
    assert lk.feed(0x110, 0, 0.200) == 0         # real release


def test_release_inside_lockout_is_sent_late_never_stuck():
    lk = Lockout(30)
    lk.feed(0x110, 1, 0.0)
    assert lk.feed(0x110, 0, 0.010) is None      # very quick real click
    assert lk.expire(0.031) == [(0x110, 0)]      # released once the lock-out ends
    assert lk.sent[0x110] == 0


def test_buttons_independent():
    lk = Lockout(50)
    assert lk.feed(0x110, 1, 0.0) == 1
    assert lk.feed(0x111, 1, 0.001) == 1


def test_norm_matches_hyprland_names():
    assert norm("HP, Inc HyperX Pulsefire Haste") == "hp--inc-hyperx-pulsefire-haste"
