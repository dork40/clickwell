"""Clickwell window."""
import os
import subprocess
import sys
import threading

import gi
gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, GLib, Gtk  # noqa: E402

from . import backends, devices, hyperx, extra, ui_extras, VERSION  # noqa: E402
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
    """Start, restart or stop the input filter service (debounce, remaps, soft lighting)."""
    from . import filter as input_filter
    input_filter.apply_service(state)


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
        # ---- extras: menu (export/import/health), battery indicator, first-run health check
        from . import extras
        extras.install_menu(self, head)
        self.battery = extras.BatteryIndicator(self)
        head.pack_start(self.battery)
        extras.maybe_first_run(self)

        page = Adw.PreferencesPage()
        self.toasts.set_child(view)
        self.stack = Adw.ViewStack()                     # Settings / Test / Calculator tabs
        self.stack.add_titled_with_icon(page, "settings", "Settings", "preferences-system-symbolic")
        extra.add_tabs(self, self.stack)
        sw = Adw.ViewSwitcher(stack=self.stack, policy=Adw.ViewSwitcherPolicy.WIDE)
        head.set_title_widget(sw)
        bar = Adw.ViewSwitcherBar(stack=self.stack)
        view.add_bottom_bar(bar)
        view.set_content(self.stack)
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
        self.remaps = ui_extras.RemapGroup(self, page)      # software remapping, any mouse

        self.hardware_groups(page)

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
        extra.click_groups(self, page)               # double-click speed + click-lock
        g = Adw.PreferencesGroup(title="Click test")
        g.add(pad)
        page.add(g)

        foot = Gtk.Label(label=f"Clickwell {VERSION}", css_classes=["dim-label", "caption"], margin_top=6)
        # ---- per-app profiles (profile_ui.py)
        from .profile_ui import ProfilesUI
        self.profiles_ui = ProfilesUI(page, self.toasts, no_wheel)

        page.add(self._wrap(foot))
        self.load()

    # ---------------------------------------------------------- hardware (lighting, DPI, buttons)
    LIGHT_FILE = backends.CONF / "clickwell" / "lighting.json"      # native HyperX (kept for compatibility)
    HW_FILE = backends.CONF / "clickwell" / "hardware.json"         # every other device, keyed by id

    def hardware_groups(self, page):
        """Groups are created now (so they keep their place) and filled once detection finishes."""
        self.hw_lock = threading.Lock()
        self.hw_devs, self.hw_rows, self.hw = [], [], None
        self.hw_group = Adw.PreferencesGroup(title="Mouse hardware",
                                             description="Looking for mice with built-in settings…")
        self.light_group = Adw.PreferencesGroup(title="Lighting")
        self.perf_group = Adw.PreferencesGroup(title="Performance")
        self.remap_group = Adw.PreferencesGroup(title="Button mapping",
                                                description="Stored in the mouse itself.")
        for g in (self.hw_group, self.light_group, self.perf_group, self.remap_group):
            page.add(g)
        for g in (self.light_group, self.perf_group, self.remap_group):
            g.set_visible(False)

        def work():
            try:
                devs, hints = devices.detect()
            except Exception as e:  # noqa: BLE001  detection must never take the window down
                devs, hints = [], [f"Hardware detection failed: {e}"]
            GLib.idle_add(self.hardware_ready, devs, hints)
        threading.Thread(target=work, daemon=True).start()

    def hw_do(self, fn, what):
        """Run a device call off the UI thread, one at a time; toast on failure."""
        def work():
            with self.hw_lock:
                try:
                    fn()
                except Exception as e:  # noqa: BLE001
                    msg = getattr(e, "strerror", None) or str(e)
                    GLib.idle_add(lambda: self.toasts.add_toast(Adw.Toast(title=f"Couldn't {what}: {msg}")) and False)
        threading.Thread(target=work, daemon=True).start()

    def hardware_ready(self, devs, hints):
        self.hw_devs = devs
        g = self.hw_group
        if not devs:
            g.set_description("No mouse here has hardware settings Clickwell can change on Linux "
                              "(not supported by Clickwell, libratbag or OpenRGB). "
                              "Everything above still works for every mouse."
                              + ("\n" + "\n".join(hints) if hints else ""))
            return False
        g.set_description("Settings stored in the mouse itself." + ("\n" + "\n".join(hints) if hints else ""))
        self.hw_pick = Adw.ComboRow(title="Device", model=Gtk.StringList.new([d.name for d in devs]))
        self.hw_pick.set_sensitive(len(devs) > 1)
        self.hw_pick.connect("notify::selected", lambda r, _p: self.show_device(devs[r.get_selected()]))
        g.add(self.hw_pick)
        self.show_device(devs[0])
        return False

    def _clear_hw(self):
        for group, row in self.hw_rows:
            group.remove(row)
        self.hw_rows = []

    def _add(self, group, row):
        group.add(row)
        self.hw_rows.append((group, row))
        return row

    def show_device(self, dev):
        import json
        self.light_ready = False
        self._clear_hw()
        self.hw = dev
        self.hw_pick.set_subtitle(f"via {dev.provider}")
        caps = dev.caps
        # ---- lighting
        self.light_group.set_visible("lighting" in caps)
        if "lighting" in caps:
            try:
                if dev.id.startswith("native:"):
                    self.light = json.loads(self.LIGHT_FILE.read_text())
                else:
                    self.light = json.loads(self.HW_FILE.read_text()).get(dev.id, {})
            except (OSError, ValueError):
                self.light = {}
            self.light = {"color": "ffffff", "brightness": 100, "effect": "solid", **self.light}
            ok = getattr(dev, "writable", True)
            self.light_group.set_description(None if ok else "No permission to change the colour. Run "
                                             "./install.sh again, then unplug and replug the mouse.")
            row = Adw.ActionRow(title="Colour")
            rgba = Gdk.RGBA()
            rgba.parse("#" + self.light["color"])
            self.light_btn = Gtk.ColorDialogButton(dialog=Gtk.ColorDialog(with_alpha=False), rgba=rgba,
                                                   valign=Gtk.Align.CENTER)
            self.light_btn.connect("notify::rgba", lambda *_: self.on_light())
            row.add_suffix(self.light_btn)
            self._add(self.light_group, row)
            self.light_bright = self.slider(self.light_group, "Brightness", None, 5, 100, 5, None,
                                            lambda v: f"{v:.0f} %", ok)
            self.hw_rows.append((self.light_group, self.light_bright._row))
            self.light_bright.set_value(max(5, int(self.light["brightness"])))
            self.light_bright._val.set_label(f"{self.light_bright.get_value():.0f} %")
            self.light_fx = None
            if "effects" in caps:
                fx = list(dev.effects)
                self.light_fx = Adw.ComboRow(title="Effect", model=Gtk.StringList.new(fx))
                cur = self.light.get("mode") or dev.default_effect()
                self.light_fx.set_selected(fx.index(cur) if cur in fx else 0)
                self.light_fx.connect("notify::selected", lambda *_: self.on_light())
                self._add(self.light_group, self.light_fx)
            self.light_on = Adw.SwitchRow(title="Light on", active=self.light["effect"] != "off")
            self.light_on.connect("notify::active", lambda *_: self.on_light())
            self._add(self.light_group, self.light_on)
            for w in (row, self.light_on, self.light_fx):
                if w:
                    w.set_sensitive(ok)
            ui_extras.add_light_extras(self, dev)
            self.light_ready = True
        # ---- performance
        self.perf_group.set_visible(bool({"dpi", "rate"} & caps))
        if "dpi" in caps:
            choices = sorted(set(dev.dpi_choices()))
            cur = dev.get_dpi() or choices[0]
            presets = [d for d in (400, 800, 1200, 1600, 2400, 3200, 6400) if choices[0] <= d <= choices[-1]]
            row = Adw.ActionRow(title="DPI", subtitle="Sensor sensitivity")
            scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, len(choices) - 1, 1)
            scale.set_hexpand(True)
            scale.set_size_request(170, -1)
            scale.set_draw_value(False)
            for d in presets:
                scale.add_mark(min(range(len(choices)), key=lambda i: abs(choices[i] - d)), Gtk.PositionType.BOTTOM, None)
            val = Gtk.Label(css_classes=["cw-value"], xalign=1)
            scale.set_value(min(range(len(choices)), key=lambda i: abs(choices[i] - cur)))
            val.set_label(str(choices[int(scale.get_value())]))
            pend = {}

            def dpi_changed(s):
                d = choices[int(round(s.get_value()))]
                val.set_label(str(d))
                if pend.get("id"):
                    GLib.source_remove(pend["id"])

                def fire():
                    pend["id"] = None
                    self.hw_do(lambda: dev.set_dpi(d), "set the DPI")
                    return False
                pend["id"] = GLib.timeout_add(400, fire)
            scale.connect("value-changed", dpi_changed)
            no_wheel(scale)
            row.add_suffix(scale)
            row.add_suffix(val)
            self._add(self.perf_group, row)
        if "rate" in caps:
            rates = sorted(dev.rate_choices())
            row = Adw.ComboRow(title="Polling rate", subtitle="How often the mouse reports to the PC",
                               model=Gtk.StringList.new([f"{r} Hz" for r in rates]))
            cur = dev.get_rate()
            if cur in rates:
                row.set_selected(rates.index(cur))
            row.connect("notify::selected",
                        lambda r, _p: self.hw_do(lambda: dev.set_rate(rates[r.get_selected()]), "set the polling rate"))
            self._add(self.perf_group, row)
        # ---- buttons
        self.remap_group.set_visible("buttons" in caps)
        if "buttons" in caps:
            from .devices.ratbag import action_label
            acts = dev.button_actions()
            keys = [k for k, _ in acts]
            for idx, cur in dev.buttons():
                labels = [label for _, label in acts]
                ks = list(keys)
                if cur not in ks:                      # key/macro bindings made elsewhere: show, keep
                    ks.insert(0, cur)
                    labels.insert(0, action_label(cur))
                row = Adw.ComboRow(title=f"Button {idx + 1}", model=Gtk.StringList.new(labels))
                row.set_selected(ks.index(cur))
                row.connect("notify::selected", lambda r, _p, i=idx, ks=ks:
                            self.hw_do(lambda: dev.set_button(i, ks[r.get_selected()]), "remap the button"))
                self._add(self.remap_group, row)

    def on_light(self):
        """Coalesce rapid changes (slider drags) into one write every 80 ms at most."""
        if getattr(self, "light_ready", False) and not getattr(self, "light_pending", False):
            self.light_pending = True
            GLib.timeout_add(80, self.apply_light)

    def _light_args(self):
        return (hyperx.parse_hex(self.light["color"]), self.light["brightness"],
                self.light.get("mode"), self.light["effect"] != "off")

    def apply_light(self):
        self.light_pending = False
        import json
        dev = self.hw
        c = self.light_btn.get_rgba()
        keep = {k: v for k, v in self.light.items() if k.startswith("soft_")}
        self.light = {**keep, "color": "%02x%02x%02x" % tuple(round(x * 255) for x in (c.red, c.green, c.blue)),
                      "brightness": int(self.light_bright.get_value()),
                      "effect": "solid" if self.light_on.get_active() else "off"}
        if self.light_fx:
            self.light["mode"] = self.hw.effects[self.light_fx.get_selected()]
        try:
            if dev.id.startswith("native:"):
                backends.write_atomic(self.LIGHT_FILE, json.dumps(self.light))
            else:
                try:
                    allhw = json.loads(self.HW_FILE.read_text())
                except (OSError, ValueError):
                    allhw = {}
                allhw[dev.id] = self.light
                backends.write_atomic(self.HW_FILE, json.dumps(allhw))
        except OSError as e:
            self.toasts.add_toast(Adw.Toast(title=f"Couldn't save the colour: {e.strerror or e}"))
        args = self._light_args()
        if dev.provider != "libratbag":            # ratbag only applies on commit (below)
            self.hw_do(lambda: dev.set_light(*args), "set the colour")
        # Once you stop changing things for a moment, store it in the mouse itself.
        if getattr(self, "light_save_id", None):
            GLib.source_remove(self.light_save_id)
        # bound to this device and colour, so switching device in the next 700 ms can't misdirect it
        self.light_save_id = GLib.timeout_add(700, self.save_light, dev, args)
        return False

    def save_light(self, dev, args):
        self.light_save_id = None
        from . import effects
        if dev.id.startswith("native:") and effects.soft_wanted(self.light):
            def save():                    # never let a save interleave with the service's live frames
                subprocess.run(["systemctl", "--user", "stop", "clickwell-debounce.service"], capture_output=True)
                try:
                    dev.set_light(*args, save=True)
                finally:
                    self.filter_service()
            self.hw_do(save, "save the colour to the mouse")
            return False
        self.hw_do(lambda: dev.set_light(*args, save=True), "save the colour to the mouse")
        return False

    def filter_service(self):
        debounce_service(self.state)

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
        s["click_lock_ms"] = self.state.get(self.dev, {}).get("click_lock_ms", 0)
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
        extra.load_clicklock(self, s)
        self.syncing = False

    def set(self, key, value):
        self.state.setdefault(self.dev, {})[key] = value
        if self.pending:
            GLib.source_remove(self.pending)
        self.pending = GLib.timeout_add(220, self.commit, key in ("debounce_ms", "click_lock_ms"))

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
        self.remaps.reload()
        self.battery.show_for(self.dev)

    def on_reset(self, _b):
        had_deb = any(self.state.get(self.dev, {}).get(k) for k in ("debounce_ms", "click_lock_ms", "remap"))
        if self.dev == ALL:
            self.state[ALL] = dict(backends.DEFAULTS)
        else:
            self.state.pop(self.dev, None)
        self.load()
        self.remaps.reload()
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
        # bundled fallback icons: some themes (e.g. Papirus) lack these symbolic names
        Gtk.IconTheme.get_for_display(Gdk.Display.get_default()).add_search_path(
            os.path.join(os.path.dirname(os.path.abspath(__file__)), "icons"))
        prov = Gtk.CssProvider()
        prov.load_from_string(CSS)
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), prov,
                                                  Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        Adw.StyleManager.get_default().set_color_scheme(Adw.ColorScheme.PREFER_DARK)
        import atexit
        import signal
        atexit.register(devices.shutdown)
        for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):   # quit cleanly so OpenRGB gets stopped
            GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, lambda: self.quit() or False)

    def do_shutdown(self):
        devices.shutdown()          # stop the OpenRGB server if Clickwell started it
        Adw.Application.do_shutdown(self)

    def do_activate(self):
        (self.props.active_window or Window(self)).present()


def transfer_cli(flag, argv):
    from . import transfer
    i = argv.index(flag)
    if i + 1 >= len(argv):
        print(f"usage: clickwell {flag} FILE", file=sys.stderr)
        return 2
    path = argv[i + 1]
    try:
        if flag == "--export":
            print("exported:", ", ".join(transfer.export_file(path, VERSION)))
            return 0
        files = transfer.load_file(path)
    except (OSError, ValueError) as e:
        print(f"clickwell: {getattr(e, 'strerror', None) or e}", file=sys.stderr)
        return 1
    print(transfer.summary(files))
    if "--yes" not in argv and (not sys.stdin.isatty() or input("Import and merge? [y/N] ").lower() != "y"):
        print("not imported (pass --yes to skip the question)")
        return 1
    transfer.import_files(files)
    err = transfer.apply_now()
    print(err or "imported")
    return 1 if err else 0


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if "--version" in argv:
        print(VERSION)
        return 0
    if "--debounce" in argv or "--filter" in argv:
        from . import filter as input_filter
        return input_filter.main()
    if set(argv) & {"--daemon", "--toggle", "--status"}:   # background mode / quick profile toggle
        from . import daemon
        return daemon.cli(argv)
    if "--battery" in argv:
        from . import battery
        return battery.main(argv)
    if "--health" in argv:
        from . import health
        return health.main(argv)
    for flag in ("--export", "--import"):
        if flag in argv:
            return transfer_cli(flag, argv)
    if "--apply" in argv:                       # re-apply saved settings (X11 login)
        b = backends.detect()
        return 1 if b.apply(backends.load_state(), ALL) else 0
    return App().run([sys.argv[0]])
