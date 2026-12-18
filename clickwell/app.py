"""Clickwell window."""
import os
import subprocess
import sys

import gi
gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, GLib, Gtk  # noqa: E402

from . import backends, hyperx, VERSION  # noqa: E402
from .backends import ALL  # noqa: E402

APP_ID = "io.github.dork40.Clickwell"

CSS = """
.cw-value { font-feature-settings: "tnum"; opacity: .7; min-width: 3.5em; }
.cw-pad { border-radius: 10px; background: alpha(currentColor, .06); min-height: 96px; }
.cw-pad:hover { background: alpha(currentColor, .09); }
.cw-gap { font-size: 1.6em; font-weight: 600; font-feature-settings: "tnum"; }
.cw-stat { font-feature-settings: "tnum"; font-weight: 600; }
"""


def pretty(name):
    """hp--inc-hyperx-pulsefire-haste -> Hp Inc Hyperx Pulsefire Haste (good enough, and stable)."""
    words = [w for w in name.replace("_", "-").split("-") if w]
    return " ".join(w if any(c.isdigit() for c in w) else w.capitalize() for w in words) or name


def debounce_service(state):
    """Start, restart or stop the user service that runs the click filter."""
    unit = backends.CONF / "systemd" / "user" / "clickwell-debounce.service"
    pkg_parent = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    backends.write_atomic(unit, f"""[Unit]
Description=Clickwell click debounce
PartOf=graphical-session.target

[Service]
Environment=PYTHONPATH={pkg_parent}
ExecStart=/usr/bin/python3 -u -m clickwell --debounce
Restart=on-failure
RestartSec=2

[Install]
WantedBy=graphical-session.target
""")
    on = any(int(s.get("debounce_ms", 0) or 0) > 0 for s in state.values())
    sc = ["systemctl", "--user"]
    subprocess.run(sc + ["daemon-reload"], capture_output=True)
    if on:
        subprocess.run(sc + ["enable", "clickwell-debounce.service"], capture_output=True)
        subprocess.run(sc + ["restart", "clickwell-debounce.service"], capture_output=True)
    else:
        subprocess.run(sc + ["disable", "--now", "clickwell-debounce.service"], capture_output=True)


def no_wheel(widget):
    """Mouse wheel over a slider scrolls the page instead of changing the value."""
    ctl = Gtk.EventControllerScroll(flags=Gtk.EventControllerScrollFlags.VERTICAL)
    ctl.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)

    def on_scroll(c, dx, dy):
        sw = widget.get_ancestor(Gtk.ScrolledWindow)
        if sw:
            adj = sw.get_vadjustment()
            unit = c.get_unit() if hasattr(c, "get_unit") else None
            step = dy if unit == Gdk.ScrollUnit.SURFACE else dy * 50
            adj.set_value(adj.get_value() + step)
        return True             # swallow it so the slider never sees the wheel
    ctl.connect("scroll", on_scroll)
    widget.add_controller(ctl)


class Window(Adw.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="Clickwell", default_width=460, default_height=720)
        self.backend = backends.detect()
        self.state = backends.load_state()
        if ALL not in self.state:                      # first run: start from what the desktop uses now
            self.state[ALL] = self.backend.current()
            backends.save_state(self.state)
        self.dev = ALL
        self.syncing = False
        self.pending = None
        self.last_click = 0
        self.clicks = []          # timestamps (ms) of clicks in the last second
        self.best_cps = 0
        self.n_clicks = 0
        GLib.timeout_add(200, self.tick_cps)

        self.toasts = Adw.ToastOverlay()
        view = Adw.ToolbarView()
        head = Adw.HeaderBar()
        head.set_title_widget(Adw.WindowTitle(title="Clickwell", subtitle=self.backend.name))
        reset = Gtk.Button(icon_name="edit-undo-symbolic", tooltip_text="Reset this mouse")
        reset.connect("clicked", self.on_reset)
        head.pack_end(reset)
        view.add_top_bar(head)

        page = Adw.PreferencesPage()
        self.toasts.set_child(view)
        view.set_content(page)
        self.set_content(self.toasts)

        if self.backend.name == "none":
            st = Adw.StatusPage(icon_name="input-mouse-symbolic", title="Desktop not supported",
                                description="Clickwell works on Hyprland, Sway, GNOME, KDE Plasma and X11 desktops.")
            view.set_content(st)
            return

        # mouse picker
        g = Adw.PreferencesGroup()
        if self.backend.note:
            g.set_description(self.backend.note)
        self.mice = self.backend.mice() if self.backend.per_device else []
        names = ["All mice"] + [pretty(m) for m in self.mice]
        self.pick = Adw.ComboRow(title="Mouse", model=Gtk.StringList.new(names))
        self.pick.set_sensitive(len(names) > 1)
        self.pick.connect("notify::selected", self.on_pick)
        g.add(self.pick)
        page.add(g)

        has = self.backend.has
        g = Adw.PreferencesGroup(title="Pointer")
        self.speed = self.slider(g, "Speed", "Slower ← → faster", -1, 1, 0.05, "speed",
                                 lambda v: f"{v:+.2f}", "speed" in has)
        self.accel = self.switch(g, "Acceleration", "Speeds up with fast movements. Off is better for games.",
                                 "accel", "accel" in has)
        page.add(g)

        g = Adw.PreferencesGroup(title="Scrolling")
        self.natural = self.switch(g, "Natural scrolling", "Content follows your finger, like a phone",
                                   "natural", "natural" in has)
        self.scroll = self.slider(g, "Scroll speed", None, 0.1, 3, 0.1, "scroll",
                                  lambda v: f"{v:.1f}×", "scroll" in has)
        page.add(g)

        g = Adw.PreferencesGroup(title="Buttons")
        self.left = self.switch(g, "Left-handed", "Swap the left and right buttons", "left_handed",
                                "left_handed" in has)
        self.middle = self.switch(g, "Middle-click emulation", "Press left and right together for a middle click",
                                  "middle_emu", "middle_emu" in has)
        page.add(g)

        self.lighting_group(page)

        g = Adw.PreferencesGroup(title="Click debounce",
                                 description="If one click sometimes counts as two, or drags let go by "
                                             "themselves, raise this until it stops. 0 = off.")
        self.deb_group = g
        self.debounce = self.slider(g, "Debounce time", None, 0, 80, 1, "debounce_ms",
                                    lambda v: "off" if v < 1 else f"{v:.0f} ms", True)
        pad = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, valign=Gtk.Align.CENTER, spacing=2,
                      margin_top=6, margin_bottom=6)
        pad.add_css_class("cw-pad")
        self.gap = Gtk.Label(label="—", css_classes=["cw-gap"], margin_top=18)
        self.gap_hint = Gtk.Label(label="Click here to test: time between clicks and clicks per second.",
                                  css_classes=["dim-label", "caption"], margin_bottom=18)
        stats = Gtk.Box(spacing=28, halign=Gtk.Align.CENTER, margin_bottom=16)
        self.cps = Gtk.Label(label="0 CPS", css_classes=["cw-stat"])
        self.best = Gtk.Label(label="best 0", css_classes=["cw-stat", "dim-label"])
        self.total = Gtk.Label(label="0 clicks", css_classes=["cw-stat", "dim-label"])
        for w in (self.cps, self.best, self.total):
            stats.append(w)
        pad.append(self.gap)
        pad.append(self.gap_hint)
        pad.append(stats)
        click = Gtk.GestureClick(button=0)
        click.connect("pressed", self.on_test_click)
        pad.add_controller(click)
        page.add(g)
        g = Adw.PreferencesGroup(title="Click test")
        g.add(pad)
        page.add(g)

        foot = Gtk.Label(label=f"Clickwell {VERSION}", css_classes=["dim-label", "caption"], margin_top=6)
        page.add(self._wrap(foot))
        self.load()

    # ---------------------------------------------------------- lighting
    LIGHT_FILE = backends.CONF / "clickwell" / "lighting.json"

    def lighting_group(self, page):
        """Colour controls for supported RGB mice (HyperX Pulsefire Haste). Hidden otherwise."""
        if not hyperx.find_device():
            return
        import json
        try:
            self.light = json.loads(self.LIGHT_FILE.read_text())
        except (OSError, ValueError):
            self.light = {"color": "ffffff", "brightness": 100, "effect": "solid"}
        ok = hyperx.available()
        g = Adw.PreferencesGroup(title="Lighting",
                                 description="HyperX Pulsefire Haste" if ok else
                                 "No permission to change the colour. Run ./install.sh again, "
                                 "then unplug and replug the mouse.")
        row = Adw.ActionRow(title="Colour")
        rgba = Gdk.RGBA()
        rgba.parse("#" + self.light["color"])
        self.light_btn = Gtk.ColorDialogButton(dialog=Gtk.ColorDialog(with_alpha=False), rgba=rgba,
                                               valign=Gtk.Align.CENTER)
        self.light_btn.connect("notify::rgba", lambda *_: self.on_light())
        row.add_suffix(self.light_btn)
        g.add(row)
        self.light_bright = self.slider(g, "Brightness", None, 5, 100, 5, None,
                                        lambda v: f"{v:.0f} %", ok)
        self.light_bright.set_value(max(5, self.light["brightness"]))
        self.light_on = Adw.SwitchRow(title="Light on", active=self.light["effect"] != "off")
        self.light_on.connect("notify::active", lambda *_: self.on_light())
        g.add(self.light_on)
        for w in (row, self.light_on):
            w.set_sensitive(ok)
        page.add(g)
        self.light_ready = True

    def on_light(self):
        """Coalesce rapid changes (slider drags) into one write every 80 ms at most."""
        if getattr(self, "light_ready", False) and not getattr(self, "light_pending", False):
            self.light_pending = True
            GLib.timeout_add(80, self.apply_light)

    def apply_light(self):
        self.light_pending = False
        import json
        c = self.light_btn.get_rgba()
        self.light = {"color": "%02x%02x%02x" % tuple(round(x * 255) for x in (c.red, c.green, c.blue)),
                      "brightness": int(self.light_bright.get_value()),
                      "effect": "solid" if self.light_on.get_active() else "off"}
        try:
            hyperx.Mouse().set(hyperx.parse_hex(self.light["color"]), self.light["brightness"],
                               self.light["effect"])
            backends.write_atomic(self.LIGHT_FILE, json.dumps(self.light))
        except OSError as e:
            self.toasts.add_toast(Adw.Toast(title=f"Couldn't set the colour: {e.strerror or e}"))
            return False
        # The live colour only lasts while something keeps re-sending it, so once you stop
        # changing things for a moment, store it in the mouse itself (takes ~1.5 s, off the UI thread).
        if getattr(self, "light_save_id", None):
            GLib.source_remove(self.light_save_id)
        self.light_save_id = GLib.timeout_add(700, self.save_light)
        return False

    def save_light(self):
        import threading
        self.light_save_id = None
        want = dict(self.light)

        def work():
            err = None
            try:
                hyperx.Mouse().save(hyperx.parse_hex(want["color"]), want["brightness"], want["effect"])
            except OSError as e:
                err = e.strerror or str(e)
            if err:
                GLib.idle_add(lambda: self.toasts.add_toast(
                    Adw.Toast(title=f"Couldn't save the colour to the mouse: {err}")) and False)
        threading.Thread(target=work, daemon=True).start()
        return False

    # ---------------------------------------------------------- widgets
    @staticmethod
    def _wrap(w):
        g = Adw.PreferencesGroup()
        g.add(w)
        return g

    def slider(self, group, title, sub, lo, hi, step, key, fmt, ok):
        row = Adw.ActionRow(title=title)
        if sub:
            row.set_subtitle(sub)
        scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, lo, hi, step)
        scale.set_hexpand(True)
        scale.set_size_request(170, -1)
        scale.set_draw_value(False)
        if lo < 0 < hi or key == "scroll":
            scale.add_mark(0 if key != "scroll" else 1, Gtk.PositionType.BOTTOM, None)
        val = Gtk.Label(css_classes=["cw-value"], xalign=1)

        def changed(s):
            v = s.get_value()
            val.set_label(fmt(v))
            if key is None:
                self.on_light()
            elif not self.syncing:
                self.set(key, round(v, 3) if key != "debounce_ms" else int(round(v)))
        scale.connect("value-changed", changed)
        no_wheel(scale)
        row.add_suffix(scale)
        row.add_suffix(val)
        row.set_sensitive(ok)
        group.add(row)
        scale._fmt, scale._val, scale._row = fmt, val, row
        return scale

    def switch(self, group, title, sub, key, ok):
        row = Adw.SwitchRow(title=title, subtitle=sub)
        row.set_sensitive(ok)

        def changed(r, _p):
            if key is None:
                self.on_light()
            elif not self.syncing:
                self.set(key, ("adaptive" if r.get_active() else "flat") if key == "accel" else r.get_active())
        row.connect("notify::active", changed)
        group.add(row)
        return row

    # ---------------------------------------------------------- state
    def current(self):
        s = backends.merged(self.state, self.dev)
        s.setdefault("debounce_ms", 0)
        s["debounce_ms"] = self.state.get(self.dev, {}).get("debounce_ms", 0)
        return s

    def load(self):
        self.syncing = True
        s = self.current()
        for scale, key in ((self.speed, "speed"), (self.scroll, "scroll"), (self.debounce, "debounce_ms")):
            scale.set_value(s[key])
            scale._val.set_label(scale._fmt(scale.get_value()))
        self.accel.set_active(s["accel"] != "flat")
        self.natural.set_active(s["natural"])
        self.left.set_active(s["left_handed"])
        self.middle.set_active(s["middle_emu"])
        self.syncing = False

    def set(self, key, value):
        self.state.setdefault(self.dev, {})[key] = value
        if self.pending:
            GLib.source_remove(self.pending)
        self.pending = GLib.timeout_add(220, self.commit, key == "debounce_ms")

    def commit(self, debounce):
        self.pending = None
        backends.save_state(self.state)
        err = self.backend.apply(self.state, self.dev)
        if debounce:
            debounce_service(self.state)
        if err:
            self.toasts.add_toast(Adw.Toast(title=err))
        return False

    def on_pick(self, row, _p):
        i = row.get_selected()
        self.dev = ALL if i == 0 else self.mice[i - 1]
        self.load()

    def on_reset(self, _b):
        had_deb = self.state.get(self.dev, {}).get("debounce_ms")
        if self.dev == ALL:
            self.state[ALL] = dict(backends.DEFAULTS)
        else:
            self.state.pop(self.dev, None)
        self.load()
        self.commit(bool(had_deb))
        self.toasts.add_toast(Adw.Toast(title="Reset", timeout=1))

    def tick_cps(self):
        if not hasattr(self, "cps"):
            return False
        now = GLib.get_monotonic_time() / 1000
        self.clicks = [t for t in self.clicks if now - t <= 1000]
        self.cps.set_label(f"{len(self.clicks)} CPS")
        return True

    def on_test_click(self, gesture, n, x, y):
        now = GLib.get_monotonic_time() / 1000
        self.n_clicks += 1
        self.clicks = [t for t in self.clicks if now - t <= 1000] + [now]
        self.best_cps = max(self.best_cps, len(self.clicks))
        self.cps.set_label(f"{len(self.clicks)} CPS")
        self.best.set_label(f"best {self.best_cps}")
        self.total.set_label(f"{self.n_clicks} click{'s' if self.n_clicks != 1 else ''}")
        gap = now - self.last_click
        self.last_click = now
        if gap > 2000:
            self.gap.set_label("click again")
            return
        self.gap.set_label(f"{gap:.0f} ms")
        self.gap_hint.set_label("Time between your last two clicks")


class App(Adw.Application):
    def __init__(self):
        super().__init__(application_id=APP_ID)

    def do_startup(self):
        Adw.Application.do_startup(self)
        from gi.repository import Gdk
        if Gdk.Display.get_default() is None:
            print("clickwell: run this inside your desktop session")
            self.quit()
            return
        prov = Gtk.CssProvider()
        prov.load_from_string(CSS)
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), prov,
                                                  Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        Adw.StyleManager.get_default().set_color_scheme(Adw.ColorScheme.PREFER_DARK)

    def do_activate(self):
        (self.props.active_window or Window(self)).present()


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if "--version" in argv:
        print(VERSION)
        return 0
    if "--debounce" in argv:
        from . import debounce
        return debounce.main()
    if "--apply" in argv:                       # re-apply saved settings (X11 login)
        b = backends.detect()
        return 1 if b.apply(backends.load_state(), ALL) else 0
    return App().run([sys.argv[0]])
