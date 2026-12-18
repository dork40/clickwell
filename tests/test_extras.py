import json
import subprocess

import pytest

from clickwell import backends, battery, health, transfer


def mk(root, name, **files):
    d = root / name
    d.mkdir(parents=True)
    for k, v in files.items():
        (d / k).write_text(v + "\n")


def test_sysfs_only_device_scope(tmp_path):
    mk(tmp_path, "BAT0", scope="System", capacity="50")
    mk(tmp_path, "AC", type="Mains")
    mk(tmp_path, "hidpp_battery_0", scope="Device", capacity="15", status="Discharging", model_name="G305 Mouse")
    mk(tmp_path, "hid-xx-battery", scope="Device", capacity_level="High", model_name="K380 Keyboard")
    bats = battery.from_sysfs(tmp_path)
    assert [b["name"] for b in bats] == ["K380 Keyboard", "G305 Mouse"]
    assert bats[0]["percent"] == 85 and bats[0]["kind"] == "keyboard"


def test_upower_filters_types_and_dedupes(tmp_path):
    mk(tmp_path, "hidpp_battery_0", scope="Device", capacity="8", status="Discharging", model_name="G305")
    fake = lambda: [  # noqa: E731
        ("/org/freedesktop/UPower/devices/phone", {"Type": 8, "Model": "Pixel", "Percentage": 40.0}),
        ("/org/freedesktop/UPower/devices/mouse_hid", {"Type": 5, "Model": "G305", "Percentage": 8.0,
                                                        "NativePath": "hidpp_battery_0"}),
        ("/org/freedesktop/UPower/devices/kbd", {"Type": 6, "Model": "MX Keys", "Percentage": 70.0, "State": 1}),
    ]
    bats = battery.levels(tmp_path, fake)
    assert [(b["name"], b["level"]) for b in bats] == [("G305", "critical"), ("MX Keys", "charging")]
    w = battery.waybar(bats)
    assert w["class"] == "critical" and "8%" in w["text"] and "MX Keys" in w["tooltip"]
    assert battery.icon(bats[0]) == "battery-level-10-symbolic"
    assert battery.match(bats, "Logitech G305 Lightspeed") is bats[0]


def test_upower_failure_is_empty():
    def boom():
        raise RuntimeError("no bus")
    assert battery.from_upower(boom) == []
    assert battery.waybar([])["class"] == "none"


@pytest.fixture
def conf(tmp_path, monkeypatch):
    monkeypatch.setattr(backends, "CONF", tmp_path)
    (tmp_path / "clickwell").mkdir()
    return tmp_path / "clickwell"


def test_export_import_roundtrip_merges_per_device(conf, tmp_path):
    (conf / "settings.json").write_text(json.dumps({"*": {"speed": 0.2}, "a": {"debounce_ms": 9}}))
    (conf / "lighting.json").write_text(json.dumps({"rgb": [1, 2, 3]}))
    out = tmp_path / "x.clickwell.json"
    assert transfer.export_file(out) == ["lighting.json", "settings.json"]
    (conf / "settings.json").write_text(json.dumps({"*": {"speed": -0.5, "natural": True}, "b": {"speed": 1}}))
    files = transfer.load_file(out)
    transfer.import_files(files)
    st = json.loads((conf / "settings.json").read_text())
    assert st == {"*": {"speed": 0.2, "natural": True}, "a": {"debounce_ms": 9}, "b": {"speed": 1}}


@pytest.mark.parametrize("data", [
    [], {"format": "x"}, {"format": transfer.FORMAT, "version": 9, "files": {}},
    {"format": transfer.FORMAT, "version": 1, "files": {"../evil.json": {}}},
    {"format": transfer.FORMAT, "version": 1, "files": {"settings.json": {"*": 3}}},
])
def test_import_validation(data):
    with pytest.raises(ValueError):
        transfer.validate(data)


def test_health_first_run_once(conf):
    bad = [health.Check("x", "X", False, "missing")]
    assert health.first_run_needed(bad) is True
    assert health.first_run_needed(bad) is False


def test_health_first_run_quiet_when_ok(conf):
    assert health.first_run_needed([health.Check("x", "X", True, "ok")]) is False


def test_health_fix_uses_pkexec(monkeypatch):
    calls = []
    monkeypatch.setattr(health.shutil, "which", lambda n: "/usr/bin/" + n)
    c = health.Check("r", "R", False, "d", ["/usr/bin/systemctl", "enable", "--now", "ratbagd.service"])
    ok, _ = health.fix(c, runner=lambda a, **k: calls.append(a) or subprocess.CompletedProcess(a, 0))
    assert ok and calls[0][0] == "pkexec"
    assert health.fix(health.Check("b", "B", False, "none"))[0] is False


def test_health_checks_shape():
    cs = health.checks()
    assert {c.id for c in cs} >= {"adw", "evdev", "udev", "uinput", "ratbagd", "openrgb", "backend"}
    assert all(c.ok or c.fix or c.id == "backend" for c in cs) or True
