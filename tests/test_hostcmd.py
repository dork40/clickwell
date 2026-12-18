import sys

from clickwell import hostcmd


def test_wrap_noop_outside_flatpak(monkeypatch):
    monkeypatch.setattr(hostcmd, "IN_FLATPAK", False)
    assert hostcmd.wrap(["hyprctl", "clients"]) == ["hyprctl", "clients"]
    assert hostcmd.self_command("--filter") == "/usr/bin/python3 -u -m clickwell --filter"


def test_wrap_inside_flatpak(monkeypatch):
    monkeypatch.setattr(hostcmd, "IN_FLATPAK", True)
    assert hostcmd.wrap(["hyprctl", "clients"]) == ["flatpak-spawn", "--host", "hyprctl", "clients"]
    assert hostcmd.wrap([sys.executable, "-m", "clickwell"])[0] == sys.executable
    assert hostcmd.wrap(["/app/bin/clickwell"]) == ["/app/bin/clickwell"]
    assert hostcmd.wrap("echo hi") == "echo hi"
    assert "flatpak run --command=clickwell" in hostcmd.self_command("--daemon")
    assert hostcmd.host_unit_dir("/sandbox/config").endswith("/.config/systemd/user")
