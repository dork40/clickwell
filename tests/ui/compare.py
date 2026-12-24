#!/usr/bin/python3
"""Start time, memory and idle CPU of the Python and the Rust window, side by side.

    /usr/bin/python3 tests/ui/compare.py PYTHON_CHECKOUT [--shots DIR]

Both run on a private Xvnc display with their own home and D-Bus, find no hardware and an
unsupported desktop, so nothing on this computer is changed. With --shots it takes pictures
of the Python app instead, with a made-up mouse.
"""
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
PY = Path(sys.argv[1]).resolve()
SHOTS = Path(sys.argv[sys.argv.index("--shots") + 1]).resolve() if "--shots" in sys.argv else None

# no hardware, no services, no writes outside the temporary home
PATCH = """
import sys
sys.path.insert(0, %r)
from clickwell import app, backends, devices, daemon
app.Window.filter_service = lambda self: None
app.debounce_service = lambda state: None
daemon.set_service = lambda *a, **k: None
daemon.service_active = lambda *a, **k: False
"""
NONE = PATCH + "devices.detect = lambda *a, **k: ([], [])\nsys.exit(app.main([]))\n"
DEMO = PATCH + """
from pathlib import Path
from gi.repository import Gtk, GLib, Graphene, Gio
from clickwell import wallpaper, power
out = Path(%r)
class Desk(backends.X11):
    name = 'Hyprland'
    def mice(self): return ['hyperx-pulsefire-haste', 'office-mouse']
    def apply(self, *a, **k): return None
    def current(self): return dict(backends.DEFAULTS)
backends.detect = lambda *a, **k: Desk()
class Mouse:
    id, name, provider = 'native:hyperx-haste', 'HyperX Pulsefire Haste', 'Clickwell (native)'
    caps, writable, effects, default_effect = {'lighting'}, True, [], None
    def set_light(self, *a, **k): pass
devices.detect = lambda *a, **k: ([Mouse()], [])
def walk(w):
    yield w
    c = w.get_first_child()
    while c:
        yield from walk(c); c = c.get_next_sibling()
def shot(win, name):
    p, s = Gtk.WidgetPaintable.new(win), Gtk.Snapshot()
    w, h = win.get_width(), win.get_height()
    p.snapshot(s, w, h)
    r = Graphene.Rect().init(0, 0, w, h)
    win.get_native().get_renderer().render_texture(s.to_node(), r).save_to_png(str(out / (name + '.png')))
def steps(win):
    yield 1500
    stack = next(w for w in walk(win) if isinstance(w, (app.Adw.ViewStack, Gtk.Stack)) and w.get_mapped())
    pages = list(stack.get_pages())
    for i, page in enumerate(pages):
        stack.set_visible_child(page.get_child())
        yield 500
        scroll = [w for w in walk(page.get_child()) if isinstance(w, Gtk.ScrolledWindow) and w.get_mapped()]
        n = 0
        while True:
            shot(win, 'page%%d-%%d' %% (i + 1, n + 1))
            if not scroll: break
            a = scroll[0].get_vadjustment()
            if a.get_value() + a.get_page_size() >= a.get_upper() - 2 or n > 4: break
            a.set_value(a.get_value() + a.get_page_size() - 60); n += 1
            yield 400
a = app.App()
def go(*_):
    win = a.props.active_window
    win.set_default_size(980, 720)
    it = steps(win)
    def nxt():
        try: GLib.timeout_add(next(it), nxt)
        except StopIteration: a.quit()
        return False
    nxt()
a.connect_after('activate', go)
a.run([])
"""


def pss(pid):
    return next(int(ln.split()[1]) for ln in open(f"/proc/{pid}/smaps_rollup") if ln.startswith("Pss:")) / 1024


def cpu(pid):
    f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")


def main():
    n = next(i for i in range(130, 200) if not os.path.exists(f"/tmp/.X11-unix/X{i}"))
    with tempfile.TemporaryDirectory() as t:
        run = Path(t) / "run"
        run.mkdir(mode=0o700)
        env = {"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": t, "XDG_CONFIG_HOME": f"{t}/config",
               "XDG_CACHE_HOME": f"{t}/cache", "XDG_RUNTIME_DIR": str(run), "DISPLAY": f":{n}", "GDK_BACKEND": "x11",
               "GTK_A11Y": "none", "GSK_RENDERER": "cairo", "GSETTINGS_BACKEND": "memory", "ADW_DISABLE_PORTAL": "1",
               "CLICKWELL_NO_HARDWARE": "1", "CLICKWELL_NO_SERVICE": "1", "CLICKWELL_NO_TRAY": "1",
               "DBUS_SYSTEM_BUS_ADDRESS": "unix:path=/nonexistent", "PYTHONDONTWRITEBYTECODE": "1"}
        conf = Path(t) / "config/clickwell"
        conf.mkdir(parents=True)
        (conf / "health-seen").write_text("")
        x = subprocess.Popen(["Xvnc", f":{n}", "-geometry", "1200x900", "-depth", "24", "-SecurityTypes", "None",
                              "-localhost", "-rfbport", str(5900 + n)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        bus = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--nopidfile", "--print-address"], env=env,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
        while not os.path.exists(f"/tmp/.X11-unix/X{n}"):
            time.sleep(0.05)
        try:
            if SHOTS:
                SHOTS.mkdir(parents=True, exist_ok=True)
                (conf / "lighting.json").write_text('{"color": "ff7a3c", "brightness": 80, "effect": "solid"}')
                (conf / "settings.json").write_text(
                    '{"*": {"speed": -0.2, "accel": "flat", "natural": false, "scroll": 1.2, "debounce_ms": 12}}')
                r = subprocess.run(["/usr/bin/python3", "-c", DEMO % (str(PY), str(SHOTS))], env=env, timeout=90,
                                   capture_output=True, text=True)
                print(r.stderr[-1500:], sorted(p.name for p in SHOTS.iterdir()))
                return
            apps = {"python": ["/usr/bin/python3", "-c", NONE % str(PY)],
                    "rust": [str(REPO / "target/release/clickwell-rs-window")]}
            got = {k: [] for k in apps}
            for i in range(8):
                for k, cmd in apps.items():
                    t0 = time.monotonic()
                    p = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    find = ["xdotool", "search", "--onlyvisible", "--pid", str(p.pid)]
                    while subprocess.run(find, env=env, capture_output=True, timeout=30).returncode:
                        time.sleep(0.002)       # xdotool's own --sync looks only twice a second
                    dt = time.monotonic() - t0
                    if i == 7:
                        time.sleep(5)
                        m, c, s = pss(p.pid), cpu(p.pid), time.monotonic()
                        time.sleep(20)
                        idle = (cpu(p.pid) - c) / (time.monotonic() - s) * 100
                        st = sorted(got[k][1:])
                        print(f"{k}: window after {statistics.median(st) * 1000:.0f} ms (of 6: {st[0] * 1000:.0f}-"
                              f"{st[-1] * 1000:.0f}), {m:.0f} MB, idle CPU {idle:.2f} %")
                    got[k].append(dt)
                    p.terminate()
                    p.wait(10)
        finally:
            bus.terminate()
            bus.wait()
            x.terminate()
            x.wait()


main()
