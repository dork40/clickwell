import math

import pytest

from clickwell import dblclick, polling, sens
from clickwell.debounce import ClickLock, wanted


def test_cm360_cs2():
    # 800 DPI, CS2 sens 1 -> 51.95 cm
    assert sens.cm360("cs2", 1, 800) == pytest.approx(51.95, abs=0.01)
    assert sens.in360("cs2", 1, 800) == pytest.approx(20.45, abs=0.01)


def test_convert_ratios():
    assert sens.convert("valorant", 0.3, "cs2") == pytest.approx(0.9545, abs=1e-3)
    assert sens.convert("cs2", 1, "ow2") == pytest.approx(3.333, abs=1e-3)
    assert sens.convert("fortnite", 10, "valorant") == pytest.approx(0.7936, abs=1e-3)


def test_keep_cm_when_dpi_changes():
    v = sens.convert("cs2", 2, "cs2", 800, 1600)
    assert v == pytest.approx(1.0)
    assert sens.cm360("cs2", v, 1600) == pytest.approx(sens.cm360("cs2", 2, 800))


def test_minecraft_roundtrip_and_custom():
    d = sens.deg_per_count("minecraft", 100)
    assert d == pytest.approx(1.2 * 0.5 ** 3)
    assert sens.sens_for_deg("minecraft", d) == pytest.approx(100)
    assert sens.cm360("custom", 1, 800, 0.022) == pytest.approx(sens.cm360("cs2", 1, 800))
    assert sens.sens_for_cm("valorant", sens.cm360("valorant", 0.4, 800), 800) == pytest.approx(0.4)
    assert math.isinf(sens.cm360("cs2", 0, 800))


def test_polling_stats_1000hz_with_gap():
    st = polling.Stats()
    t = 0.0
    for i in range(500):
        t += 0.001 if i != 250 else 0.003      # one gap = 2 skipped reports
        st.add(t)
    t += 1.0                                    # pause (mouse stopped) must not count
    st.add(t)
    s = st.summary()
    assert s["nominal"] == 1000
    assert s["skipped"] == 2
    assert s["irregular"] == 1
    assert s["max_hz"] == pytest.approx(1000)
    assert s["min_hz"] == pytest.approx(333.3, abs=0.5)
    assert polling.Stats().summary() is None


def test_clicklock():
    cl = ClickLock(500)
    assert cl.feed(1, 0.0) == 1 and cl.feed(0, 0.1) == 0       # short click: normal
    assert cl.feed(1, 1.0) == 1 and cl.feed(0, 1.6) is None    # long hold: locks
    assert cl.locked
    assert cl.feed(1, 3.0) is None and cl.feed(0, 3.1) == 0    # next click releases
    assert not cl.locked
    off = ClickLock(0)
    assert off.feed(1, 0) == 1 and off.feed(0, 5) == 0


def test_wanted():
    assert not wanted({"all": {"debounce_ms": 0}})
    assert wanted({"all": {"click_lock_ms": 800}})


def test_dblclick_files(tmp_path, monkeypatch):
    monkeypatch.setattr(dblclick.backends, "CONF", tmp_path)
    (tmp_path / "gtk-3.0").mkdir()
    (tmp_path / "gtk-3.0" / "settings.ini").write_text("[Settings]\ngtk-theme-name=Adwaita\n")
    assert dblclick.get("Hyprland") == 400
    assert dblclick.set("Hyprland", 350) is None
    g3 = (tmp_path / "gtk-3.0" / "settings.ini").read_text()
    assert "gtk-theme-name=Adwaita" in g3 and "gtk-double-click-time=350" in g3
    assert "gtk-double-click-time=350" in (tmp_path / "gtk-4.0" / "settings.ini").read_text()
    assert "DoubleClickInterval=350" in (tmp_path / "kdeglobals").read_text()
    assert dblclick.get("Hyprland") == 350
    assert dblclick.get("KDE Plasma") == 350
    assert "no global" in dblclick.note("Hyprland")
