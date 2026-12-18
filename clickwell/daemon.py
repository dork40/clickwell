"""Background mode: `clickwell --daemon` keeps per-app profiles working while the window is closed.

Runs as the `clickwell` user service. Shows a StatusNotifierItem tray icon (plain D-Bus through Gio, no extra
dependencies) when the panel has a tray: left click opens Clickwell, right/middle click toggles Gaming mode.
"""
import os
import subprocess
import sys

from pathlib import Path

from . import backends, hostcmd, profiles, windows

UNIT = "clickwell.service"


def unit_text(pkg_parent):
    return f"""[Unit]
Description=Clickwell background mode (per-app mouse profiles)
PartOf=graphical-session.target
After=graphical-session.target

[Service]
Environment=PYTHONPATH={pkg_parent}
ExecStart={hostcmd.self_command("--daemon")}
Restart=on-failure
RestartSec=3

[Install]
WantedBy=graphical-session.target
"""


def _sc(*args):
    try:
        return subprocess.run(["systemctl", "--user", *args], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return None


def service_active():
    p = _sc("is-active", UNIT)
    return bool(p) and p.stdout.strip() == "active"


def set_service(on):
    """Install/enable+start or disable+stop the background service."""
    unit = Path(hostcmd.host_unit_dir(backends.CONF)) / UNIT
    pkg_parent = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    backends.write_atomic(unit, unit_text(pkg_parent))
    _sc("daemon-reload")
    if on:
        _sc("enable", UNIT)
        _sc("restart", UNIT)
    else:
        _sc("disable", "--now", UNIT)


# ---------------------------------------------------------------- CLI
def cli_toggle(name):
    data = profiles.load()
    try:
        on = profiles.toggle(data, name)
    except KeyError:
        print(f"clickwell: no profile named {name!r}", file=sys.stderr)
        return 2
    profiles.save(data)
    if not service_active():          # the daemon picks the change up itself; otherwise apply now
        profiles.Applier(backends.detect()).apply(profiles.choose(data, windows.focused()), force=True)
    print(1 if on else 0)
    return 0


def cli_status(name):
    print(1 if profiles.status(profiles.load(), name) else 0)
    return 0


def profile_name(arg):
    """'gaming' -> 'Gaming' (matches an existing profile case-insensitively)."""
    for n in profiles.load()["profiles"]:
        if n.lower() == arg.lower():
            return n
    return profiles.GAMING if arg.lower() == "gaming" else arg


# ---------------------------------------------------------------- tray
SNI_XML = """<node><interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/><property name="Status" type="s" access="read"/>
<property name="IconName" type="s" access="read"/><property name="ItemIsMenu" type="b" access="read"/>
<property name="Menu" type="o" access="read"/>
<property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
<method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
<signal name="NewIcon"/><signal name="NewToolTip"/><signal name="NewTitle"/>
</interface></node>"""


class Tray:
    PATH = "/StatusNotifierItem"

    def __init__(self, daemon):
        from gi.repository import Gio, GLib
        self.Gio, self.GLib, self.d = Gio, GLib, daemon
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        info = Gio.DBusNodeInfo.new_for_xml(SNI_XML).interfaces[0]
        self.bus.register_object(self.PATH, info, self.on_call, self.on_get, None)
        self.name = f"org.kde.StatusNotifierItem-{os.getpid()}-1"
        Gio.bus_own_name_on_connection(self.bus, self.name, Gio.BusNameOwnerFlags.NONE, None, None)
        self.registered = False
        Gio.bus_watch_name_on_connection(self.bus, "org.kde.StatusNotifierWatcher",
                                         Gio.BusNameWatcherFlags.NONE, self.on_watcher, None)

    def on_watcher(self, *_a):
        try:
            self.bus.call_sync("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher",
                               "org.kde.StatusNotifierWatcher", "RegisterStatusNotifierItem",
                               self.GLib.Variant("(s)", (self.name,)), None,
                               self.Gio.DBusCallFlags.NONE, 3000, None)
            self.registered = True
        except Exception as e:
            print(f"clickwell: tray not available ({e})")

    def tip(self):
        a = self.d.active
        return f"Profile: {a}" if a else "Normal settings"

    def on_get(self, _c, _s, _p, _i, prop):
        V = self.GLib.Variant
        gaming = profiles.status(profiles.load())
        vals = {"Category": V("s", "Hardware"), "Id": V("s", "clickwell"), "Title": V("s", "Clickwell"),
                "Status": V("s", "Active"), "ItemIsMenu": V("b", False), "Menu": V("o", "/NO_DBUSMENU"),
                "IconName": V("s", "input-gaming" if gaming else "input-mouse"),
                "ToolTip": V("(sa(iiay)ss)", ("input-mouse", [], "Clickwell",
                                               self.tip() + "\nRight click: Gaming mode"))}
        return vals.get(prop)

    def on_call(self, _c, _s, _p, _i, method, _params, inv):
        if method == "Activate":
            subprocess.Popen([sys.executable, "-m", "clickwell"], env=os.environ,
                             start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        elif method in ("SecondaryActivate", "ContextMenu"):
            data = profiles.load()
            profiles.toggle(data)
            profiles.save(data)
            self.d.reconsider(force=True)
        inv.return_value(None)

    def changed(self):
        for sig in ("NewIcon", "NewToolTip"):
            self.bus.emit_signal(None, self.PATH, "org.kde.StatusNotifierItem", sig, None)


# ---------------------------------------------------------------- daemon
class Daemon:
    def __init__(self, backend=None, hw=None):
        self.applier = profiles.Applier(backend or backends.detect(), hw)
        self.cls = windows.focused()
        self.active = None
        self.tray = None
        self.mtimes = self._mtimes()

    @staticmethod
    def _mtimes():
        out = []
        for p in (profiles.path(), backends.STATE):
            try:
                out.append(p.stat().st_mtime_ns)
            except OSError:
                out.append(0)
        return out

    def on_focus(self, cls):
        self.cls = cls
        self.reconsider()

    def reconsider(self, force=False):
        name = profiles.choose(profiles.load(), self.cls)
        if name != self.active or force:
            self.active = name
            err = self.applier.apply(name, force=force)
            print(f"clickwell: {self.cls or '-'} -> {name or 'normal'}" + (f" ({err})" if err else ""))
            if self.tray:
                self.tray.changed()
        return False

    def poll(self):
        m = self._mtimes()
        if m != self.mtimes:            # edited in the window or by --toggle
            self.mtimes = m
            self.reconsider(force=True)
        return True


def hardware():
    """Lazy first hardware device with DPI (or lighting) support. OpenRGB is skipped (needs a server)."""
    cache = {}

    def get():
        if "d" not in cache:
            from . import devices
            try:
                devs, _ = devices.detect(openrgb_enabled=False)
            except Exception:
                devs = []
            cache["d"] = next((d for d in devs if d.caps & {"dpi", "lighting"}), None)
        return cache["d"]
    return get


def main():
    from gi.repository import GLib
    d = Daemon(hw=hardware())
    loop = GLib.MainLoop()
    if os.environ.get("CLICKWELL_NO_TRAY") != "1":
        try:
            d.tray = Tray(d)
        except Exception as e:
            print(f"clickwell: no tray icon ({e})")
    d.reconsider(force=True)
    if windows.watch(lambda c: GLib.idle_add(d.on_focus, c)) is None:
        print("clickwell: " + windows.unsupported_note())
    GLib.timeout_add(1000, d.poll)
    for sig in (15, 2, 1):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, lambda: loop.quit() or False)
    loop.run()
    return 0


def cli(argv):
    if "--daemon" in argv:
        return main()
    for flag in ("--toggle", "--status"):
        if flag in argv:
            i = argv.index(flag)
            name = profile_name(argv[i + 1] if i + 1 < len(argv) else "gaming")
            return cli_toggle(name) if flag == "--toggle" else cli_status(name)
    return 2
