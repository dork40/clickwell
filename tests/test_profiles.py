import json

import pytest

from clickwell import backends, daemon, profiles, windows
from clickwell.backends import ALL


@pytest.fixture
def conf(tmp_path, monkeypatch):
    monkeypatch.setattr(backends, "CONF", tmp_path)
    monkeypatch.setattr(backends, "STATE", tmp_path / "clickwell" / "settings.json")
    return tmp_path


def test_match_is_case_insensitive_and_manual_wins():
    d = {"profiles": {"Shooter": {"classes": ["CS2"]}, "Art": {"classes": ["krita"]}}, "manual": None}
    assert profiles.match(d, "cs2") == "Shooter"
    assert profiles.choose(d, "Krita") == "Art"
    assert profiles.choose(d, "firefox") is None
    assert profiles.choose(d, "") is None
    d["manual"] = "Art"
    assert profiles.choose(d, "cs2") == "Art"
    d["manual"] = "Gone"                       # stale manual name is ignored
    assert profiles.choose(d, "cs2") == "Shooter"


def test_effective_overlays_only_pointer_keys():
    state = {ALL: {"speed": 0.3, "natural": True}, "mouse-a": {"speed": -0.2, "left_handed": True}}
    d = {"profiles": {"G": {"settings": {"speed": 0.0, "accel": "flat", "dpi": 1600}}}}
    eff = profiles.effective(state, d, "G")
    assert eff[ALL]["speed"] == 0.0 and eff[ALL]["accel"] == "flat" and eff[ALL]["natural"] is True
    assert eff["mouse-a"]["speed"] == 0.0 and eff["mouse-a"]["left_handed"] is True
    assert "dpi" not in eff[ALL]
    assert state[ALL]["speed"] == 0.3          # original untouched
    assert profiles.effective(state, d, None) == state


def test_add_rename_delete_classes():
    d = {"profiles": {}, "manual": None}
    assert profiles.add(d, "A") and not profiles.add(d, "A") and not profiles.add(d, "  ")
    profiles.add(d, "B")
    d["manual"] = "A"
    assert profiles.rename(d, "A", "Z") and list(d["profiles"]) == ["Z", "B"] and d["manual"] == "Z"
    assert not profiles.rename(d, "Z", "B")
    profiles.set_classes(d, "Z", [" steam ", "Steam", "", "cs2"])
    assert d["profiles"]["Z"]["classes"] == ["steam", "cs2"]
    profiles.delete(d, "Z")
    assert "Z" not in d["profiles"] and d["manual"] is None


def test_toggle_gaming_creates_profile_and_cli(conf, capsys, monkeypatch):
    applied = []

    class FakeBackend(backends.Backend):
        def apply(self, state, dev):
            applied.append(json.loads(json.dumps(state)))

    monkeypatch.setattr(daemon, "service_active", lambda: False)
    monkeypatch.setattr(backends, "detect", lambda: FakeBackend())
    monkeypatch.setattr(windows, "focused", lambda: "")
    backends.save_state({ALL: {"speed": 0.5, "accel": "adaptive"}})
    assert daemon.cli(["--status", "gaming"]) == 0 and capsys.readouterr().out == "0\n"
    assert daemon.cli(["--toggle", "gaming"]) == 0 and capsys.readouterr().out == "1\n"
    assert applied[-1][ALL]["accel"] == "flat" and applied[-1][ALL]["speed"] == 0.0
    assert profiles.load()["profiles"]["Gaming"]["settings"]["accel"] == "flat"
    daemon.cli(["--status", "gaming"])
    assert capsys.readouterr().out == "1\n"
    daemon.cli(["--toggle", "gaming"])
    assert capsys.readouterr().out == "0\n"
    assert applied[-1][ALL]["speed"] == 0.5    # back to normal settings
    assert daemon.cli(["--toggle", "nope"]) == 2


def test_daemon_switches_on_focus(conf, monkeypatch):
    calls = []

    class FakeBackend(backends.Backend):
        def apply(self, state, dev):
            calls.append(state[ALL].get("speed"))

    monkeypatch.setattr(windows, "focused", lambda: "firefox")
    backends.save_state({ALL: {"speed": 0.5}})
    profiles.save({"profiles": {"Slow": {"classes": ["krita"], "settings": {"speed": -0.5}}}, "manual": None})
    d = daemon.Daemon(backend=FakeBackend())
    d.reconsider(force=True)
    d.on_focus("krita")
    d.on_focus("krita")                        # same profile: nothing reapplied
    d.on_focus("kitty")
    assert calls == [0.5, -0.5, 0.5]
    assert d.active is None


def test_hardware_dpi_profile_remembers_base(conf):
    class Dev:
        caps = {"dpi"}
        dpi = 800

        def get_dpi(self):
            return self.dpi

        def set_dpi(self, v):
            self.dpi = v

    dev = Dev()
    backends.save_state({})
    profiles.save({"profiles": {"G": {"classes": [], "settings": {"dpi": 1600}}}, "manual": None})
    a = profiles.Applier(backends.Backend(), hw=lambda: dev)
    a.apply("G")
    assert dev.dpi == 1600 and profiles.load()["base_dpi"] == 800
    a.apply(None)
    assert dev.dpi == 800


def test_window_event_parsing():
    assert windows.parse_hypr_event("activewindow>>firefox,Mozilla, Firefox") == "firefox"
    assert windows.parse_hypr_event("activewindow>>,") == ""
    assert windows.parse_hypr_event("workspace>>2") is None
    ev = {"change": "focus", "container": {"app_id": None, "window_properties": {"class": "Steam"}}}
    assert windows.parse_sway_event(json.dumps(ev)) == "Steam"
    assert windows.parse_sway_event(json.dumps({"change": "focus", "container": {"app_id": "foot"}})) == "foot"
    assert windows.parse_sway_event(json.dumps({"change": "move"})) is None
    tree = {"type": "root", "nodes": [{"type": "con", "pid": 1, "app_id": "foot", "name": "t", "focused": True},
                                      {"type": "workspace", "nodes": [], "floating_nodes": [
                                          {"type": "floating_con", "pid": 2, "app_id": "mpv", "name": "v"}]}]}
    wins, foc = windows.sway_tree_classes(tree)
    assert sorted(c for c, _ in wins) == ["foot", "mpv"] and foc == "foot"
    assert not windows.supported({}) and windows.supported({"SWAYSOCK": "/x"})


def test_unit_text():
    t = daemon.unit_text("/opt/x")
    assert "--daemon" in t and "PYTHONPATH=/opt/x" in t and "graphical-session.target" in t
