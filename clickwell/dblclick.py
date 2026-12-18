"""Double-click speed per desktop.

- GNOME:   gsettings org.gnome.desktop.peripherals.mouse double-click (ms)
- KDE:     kdeglobals [KDE] DoubleClickInterval (ms)
- Others (Hyprland, Sway, X11 WMs): there is no global setting; each toolkit reads its own file, so
  we write gtk-double-click-time to ~/.config/gtk-3.0 and gtk-4.0 settings.ini (GTK apps) and
  DoubleClickInterval to kdeglobals (Qt/KDE apps). Apps read these when they start.
"""
import configparser
import shutil
import subprocess

from . import backends

DEFAULT_MS = 400
GTK_FILES = ("gtk-3.0/settings.ini", "gtk-4.0/settings.ini")


def note(backend_name):
    if backend_name == "GNOME":
        return "Uses GNOME's own double-click setting."
    if backend_name == "KDE Plasma":
        return "Uses Plasma's double-click interval."
    return (f"{backend_name} has no global double-click setting. Clickwell writes it for GTK and Qt apps "
            "instead (gtk settings.ini and kdeglobals); reopen apps to pick it up.")


def _read_ini(path, section, key):
    cp = configparser.ConfigParser(interpolation=None)
    cp.optionxform = str
    try:
        cp.read(path)
        return int(cp.get(section, key))
    except (configparser.Error, ValueError, OSError):
        return None


def _write_ini(path, section, key, value):
    cp = configparser.ConfigParser(interpolation=None)
    cp.optionxform = str           # keep key case (DoubleClickInterval)
    try:
        cp.read(path)
    except configparser.Error:
        return f"Could not parse {path.name}"
    if not cp.has_section(section):
        cp.add_section(section)
    cp.set(section, key, str(value))
    path.parent.mkdir(parents=True, exist_ok=True)
    import io
    buf = io.StringIO()
    cp.write(buf, space_around_delimiters=False)
    backends.write_atomic(path, buf.getvalue())
    return None


def get(backend_name):
    if backend_name == "GNOME" and shutil.which("gsettings"):
        r = subprocess.run(["gsettings", "get", "org.gnome.desktop.peripherals.mouse", "double-click"],
                           capture_output=True, text=True)
        try:
            return int(r.stdout.split()[-1])
        except (ValueError, IndexError):
            pass
    if backend_name == "KDE Plasma":
        v = _read_ini(backends.host_conf() / "kdeglobals", "KDE", "DoubleClickInterval")
        if v:
            return v
    for f in GTK_FILES:
        v = _read_ini(backends.host_conf() / f, "Settings", "gtk-double-click-time")
        if v:
            return v
    return DEFAULT_MS


def set(backend_name, ms):
    """Apply; returns an error string or None."""
    ms = int(backends.clamp(int(ms), 100, 2000))
    err = None
    if backend_name == "GNOME":
        r = subprocess.run(["gsettings", "set", "org.gnome.desktop.peripherals.mouse", "double-click", str(ms)],
                           capture_output=True, text=True)
        if r.returncode:
            err = r.stderr.strip() or "gsettings failed"
        return err
    err = _write_ini(backends.host_conf() / "kdeglobals", "KDE", "DoubleClickInterval", ms)
    if backend_name == "KDE Plasma":
        if shutil.which("dbus-send"):     # tell running KDE apps the settings changed
            subprocess.run(["dbus-send", "--session", "--type=signal", "/KGlobalSettings",
                            "org.kde.KGlobalSettings.notifyChange", "int32:3", "int32:0"], capture_output=True)
        return err
    for f in GTK_FILES:
        err = _write_ini(backends.host_conf() / f, "Settings", "gtk-double-click-time", ms) or err
    return err
