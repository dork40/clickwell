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


# --- HyperX lighting -------------------------------------------------------
from clickwell import hyperx  # noqa: E402


def test_hyperx_packets_match_capture():
    setup, color, end = hyperx.frame((0xff, 0x00, 0x00))
    assert all(len(p) == 64 for p in (setup, color, end))
    assert setup.hex().rstrip("0") == "04f2000000000000" + "02"
    assert color[:9].hex() == "81ff00000000000002" and not color[9:].strip(b"\0")
    assert end == bytes(64)


def test_hyperx_white_and_off_and_brightness():
    assert hyperx.frame((255, 255, 255))[1][:4].hex() == "81ffffff"
    assert hyperx.frame((255, 255, 255), effect="off")[1][:4].hex() == "81000000"
    assert hyperx.frame((255, 128, 0), brightness=50)[1][:4].hex() == "81804000"
    assert hyperx.scale((10, 20, 30), 0) == (0, 0, 0)


def test_hyperx_validation():
    import pytest
    with pytest.raises(ValueError):
        hyperx.color_packet(256, 0, 0)
    with pytest.raises(ValueError):
        hyperx.frame((0, 0, 0), effect="rainbow")
    assert hyperx.parse_hex("#00FF7f") == (0, 255, 127)


def test_hyperx_find_device(tmp_path):
    d = tmp_path / "3-1"
    d.mkdir()
    for k, v in {"idVendor": "03f0", "idProduct": "0f8f", "busnum": "3", "devnum": "2"}.items():
        (d / k).write_text(v + "\n")
    assert hyperx.find_device(str(tmp_path)) == "/dev/bus/usb/003/002"
    (d / "idProduct").write_text("1234\n")
    assert hyperx.find_device(str(tmp_path)) is None


def test_save_sequence_matches_ngenuity_capture():
    from clickwell import hyperx
    seq = hyperx.save_sequence((255, 255, 255))
    assert len(seq) == 208 and all(len(p) == 64 for k, p in seq if k == "set")
    sets = [p for k, p in seq if k == "set"]
    assert sets[0][:2] == bytes([0x04, 0x56]) and sets[-1][:2] == bytes([0x04, 0x25])
    assert sum(1 for p in sets if p[:4] == bytes([0x80, 255, 255, 255])) == 60
    assert any(p[:2] == bytes([0x04, 0x53]) and p[8] == 0xB4 for p in sets)
    red = hyperx.save_sequence((255, 0, 0))
    assert [k for k, _ in red] == [k for k, _ in seq]           # only the colour changes
    assert sum(1 for k, p in red if k == "set" and p[:4] == bytes([0x80, 255, 0, 0])) == 60


def test_all_mice_debounce_counts():
    from clickwell import debounce, backends
    import clickwell.debounce as d
    orig = backends.load_state
    backends.load_state = lambda: {backends.ALL: {"debounce_ms": 15}}
    try:
        assert d.targets() == {backends.ALL: (15, 0)}
    finally:
        backends.load_state = orig
