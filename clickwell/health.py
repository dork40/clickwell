"""First-run / health check: find missing pieces and offer fixes (always via pkexec, never silent sudo)."""
import getpass
import grp
import importlib.util
import os
import shlex
import shutil
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

from . import backends

DATA = Path(__file__).resolve().parent.parent / "data"
RULE = "70-clickwell-hyperx.rules"
RULE_DIRS = ("/etc/udev/rules.d", "/usr/lib/udev/rules.d", "/lib/udev/rules.d")
SEEN = "health-seen"


@dataclass
class Check:
    id: str
    title: str
    ok: bool
    detail: str
    fix: list = field(default_factory=list)   # argv run through pkexec; [] = nothing to run
    optional: bool = False

    def command(self):
        return " ".join(shlex.quote(a) for a in self.fix)


def _pkg(names):
    """Install command for the first package manager found: {pacman: pkg, dnf: pkg, apt-get: pkg, zypper: pkg}."""
    for pm, args in (("pacman", ["-S", "--needed", "--noconfirm"]), ("dnf", ["install", "-y"]),
                     ("apt-get", ["install", "-y"]), ("zypper", ["install", "-y"])):
        if pm in names and shutil.which(pm):
            return [shutil.which(pm), *args, *names[pm].split()]
    return []


def _sh(script):
    return ["/bin/sh", "-c", script]


def has_module(mod):
    if mod == "adw":
        try:
            import gi
            gi.require_version("Adw", "1")
            from gi.repository import Adw  # noqa: F401
            return True
        except (ImportError, ValueError):
            return False
    return importlib.util.find_spec(mod) is not None


def find_rule(name, dirs=RULE_DIRS):
    return next((Path(d) / name for d in dirs if (Path(d) / name).exists()), None)


def in_group(name):
    try:
        g = grp.getgrnam(name)
    except KeyError:
        return False
    return g.gr_gid in os.getgroups() or getpass.getuser() in g.gr_mem


def service_active(name):
    try:
        return subprocess.run(["systemctl", "is-active", "--quiet", name], timeout=3).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def checks():
    user = getpass.getuser()
    out = []
    ok = has_module("adw")
    out.append(Check("adw", "GTK 4 + libadwaita for Python", ok, "Needed for this window." if not ok else "Installed",
                     [] if ok else _pkg({"pacman": "python-gobject gtk4 libadwaita", "dnf": "python3-gobject gtk4 libadwaita",
                                         "apt-get": "python3-gi gir1.2-gtk-4.0 gir1.2-adw-1",
                                         "zypper": "python3-gobject typelib-1_0-Adw-1"})))
    ok = has_module("evdev")
    out.append(Check("evdev", "python-evdev", ok, "Installed" if ok else "Needed for click debounce.",
                     [] if ok else _pkg({"pacman": "python-evdev", "dnf": "python3-evdev",
                                         "apt-get": "python3-evdev", "zypper": "python3-evdev"})))
    ok = find_rule(RULE) is not None
    out.append(Check("udev", "HyperX udev rule", ok,
                     "Installed" if ok else "Lets Clickwell set lighting/DPI on HyperX mice without root.",
                     [] if ok else _sh(f"install -m644 {shlex.quote(str(DATA / RULE))} /etc/udev/rules.d/{RULE} && "
                                       "udevadm control --reload && udevadm trigger"), optional=True))
    ok = os.access("/dev/uinput", os.R_OK | os.W_OK) and in_group("input")
    out.append(Check("uinput", "Input access for click debounce", ok,
                     "OK" if ok else "Debounce needs /dev/uinput and the 'input' group (log out and back in after fixing).",
                     [] if ok else _sh(f"modprobe uinput; echo uinput > /etc/modules-load.d/clickwell.conf; "
                                       "echo 'KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\"' > "
                                       "/etc/udev/rules.d/71-clickwell-uinput.rules; udevadm control --reload; "
                                       f"udevadm trigger /dev/uinput; usermod -aG input {shlex.quote(user)}")))
    have = bool(shutil.which("ratbagd") or Path("/usr/bin/ratbagd").exists() or Path("/usr/lib/ratbagd").exists())
    run = have and service_active("ratbagd")
    out.append(Check("ratbagd", "libratbag (ratbagd)", run,
                     "Running" if run else "Installed but not running." if have
                     else "DPI, polling rate and buttons for Logitech, SteelSeries, Roccat…",
                     (["/usr/bin/systemctl", "enable", "--now", "ratbagd.service"] if have else
                      _pkg({"pacman": "libratbag", "dnf": "libratbag-ratbagd", "apt-get": "ratbagd",
                            "zypper": "libratbag-tools"})) if not run else [], optional=True))
    have = bool(shutil.which("openrgb"))
    rules = find_rule("60-openrgb.rules") is not None
    out.append(Check("openrgb", "OpenRGB + its udev rules", have and rules,
                     "Installed" if have and rules else "Rules (60-openrgb.rules) missing." if have
                     else "Lighting for hundreds more mice.",
                     [] if have and rules else
                     _pkg({"pacman": "openrgb", "dnf": "openrgb", "apt-get": "openrgb", "zypper": "OpenRGB"}),
                     optional=True))
    b = backends.detect()
    out.append(Check("backend", "Desktop detected", b.name != "none",
                     b.name if b.name != "none" else "Clickwell works on Hyprland, Sway, GNOME, KDE Plasma and X11."))
    return out


def missing(cs=None):
    return [c for c in (cs if cs is not None else checks()) if not c.ok]


def first_run_needed(cs=None):
    """True once — the first launch — and only if something is missing."""
    marker = backends.CONF / "clickwell" / SEEN
    if marker.exists():
        return False
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.touch()
    return bool(missing(cs))


def fix(check, runner=subprocess.run):
    """Run the fix through pkexec (the user sees a password prompt). Returns (ok, message)."""
    if not check.fix:
        return False, "No automatic fix; " + check.detail
    if not shutil.which("pkexec"):
        return False, "pkexec is not installed. Run this yourself: sudo " + check.command()
    r = runner(["pkexec", *check.fix], capture_output=True, text=True)
    if r.returncode == 0:
        return True, f"{check.title}: fixed"
    return False, (r.stderr or "").strip()[-200:] or f"cancelled (run: sudo {check.command()})"


def main(argv):
    cs = checks()
    for c in cs:
        print(f"[{'ok' if c.ok else 'optional' if c.optional else 'MISSING'}] {c.title}: {c.detail}")
        if not c.ok and c.fix:
            print(f"      fix: sudo {c.command()}")
    return 0 if not [c for c in cs if not c.ok and not c.optional] else 1
