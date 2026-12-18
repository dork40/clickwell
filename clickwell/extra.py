"""Extra Clickwell UI: Test tab (polling-rate tester), Calculator tab (DPI / sensitivity),
and the double-click speed + click-lock groups on the Settings tab."""
import math

from gi.repository import Adw, GLib, Gtk

from . import dblclick, polling, sens


def _no_wheel(w):
    from .app import no_wheel
    no_wheel(w)


# ------------------------------------------------------------------ settings tab: clicks
def click_groups(win, page):
    g = Adw.PreferencesGroup(title="Double-click", description=dblclick.note(win.backend.name))
    adj = Gtk.Adjustment(lower=100, upper=1500, step_increment=10, page_increment=50,
                         value=dblclick.get(win.backend.name))
    row = Adw.SpinRow(title="Double-click time", subtitle="Longest gap between two clicks of a double-click (ms)",
                      adjustment=adj, digits=0)
    _no_wheel(row)
    win.dbl_pending = None

    def apply():
        win.dbl_pending = None
        err = dblclick.set(win.backend.name, adj.get_value())
        if err:
            win.toasts.add_toast(Adw.Toast(title=err))
        return False

    def changed(_a):
        if win.dbl_pending:
            GLib.source_remove(win.dbl_pending)
        win.dbl_pending = GLib.timeout_add(500, apply)
    adj.connect("value-changed", changed)
    g.add(row)
    win.dbl_row = row
    page.add(g)

    g = Adw.PreferencesGroup(
        title="Click-lock",
        description="Hold the left button for a moment and it stays held after you let go, for long drags; "
                    "click again to release. (libinput's drag lock only applies to touchpad tap-drag, so "
                    "this runs in Clickwell's click filter.) Off by default.")
    win.clicklock = Adw.SwitchRow(title="Click-lock")
    adj2 = Gtk.Adjustment(lower=300, upper=3000, step_increment=50, page_increment=250, value=1000)
    win.clicklock_ms = Adw.SpinRow(title="Hold time", subtitle="How long to hold before it locks (ms)",
                                   adjustment=adj2, digits=0)
    _no_wheel(win.clicklock_ms)

    def push(*_a):
        win.clicklock_ms.set_sensitive(win.clicklock.get_active())
        if not win.syncing:
            win.set("click_lock_ms", int(adj2.get_value()) if win.clicklock.get_active() else 0)
    win.clicklock.connect("notify::active", push)
    adj2.connect("value-changed", push)
    g.add(win.clicklock)
    g.add(win.clicklock_ms)
    page.add(g)


def load_clicklock(win, s):
    if not hasattr(win, "clicklock"):
        return
    ms = int(s.get("click_lock_ms", 0) or 0)
    win.clicklock.set_active(ms > 0)
    if ms:
        win.clicklock_ms.get_adjustment().set_value(ms)
    win.clicklock_ms.set_sensitive(ms > 0)


# ------------------------------------------------------------------ tabs
def add_tabs(win, stack):
    stack.add_titled_with_icon(PollingPage(win), "test", "Test", "input-mouse-symbolic")
    stack.add_titled_with_icon(CalcPage(), "calc", "Calculator", "accessories-calculator-symbolic")


class PollingPage(Adw.PreferencesPage):
    """Report-rate tester: reads raw evdev events (no grab) and shows Hz, jitter and a live graph."""

    def __init__(self, win):
        super().__init__()
        self.win, self.reader, self.stats = win, None, polling.Stats()
        g = Adw.PreferencesGroup(title="Polling rate",
                                 description="Pick your mouse, press Start, then move it quickly in circles. "
                                             "Reads the mouse's raw reports without taking it over.")
        self.devs = polling.mice()
        names = [n for _, n in self.devs] or ["No readable mouse (needs access to /dev/input)"]
        self.pick = Adw.ComboRow(title="Mouse", model=Gtk.StringList.new(names))
        self.pick.set_sensitive(bool(self.devs))
        g.add(self.pick)
        self.btn = Gtk.Button(label="Start", valign=Gtk.Align.CENTER, css_classes=["suggested-action"])
        self.btn.set_sensitive(bool(self.devs))
        self.btn.connect("clicked", self.toggle)
        rst = Gtk.Button(icon_name="edit-clear-symbolic", valign=Gtk.Align.CENTER, tooltip_text="Clear")
        rst.connect("clicked", lambda _b: (self.stats.reset(), self.area.queue_draw()))
        r = Adw.ActionRow(title="Measure")
        r.add_suffix(rst)
        r.add_suffix(self.btn)
        g.add(r)
        self.add(g)

        g = Adw.PreferencesGroup(title="Results")
        self.rows = {}
        for k, t in (("rate", "Report rate"), ("range", "Min / max"), ("jitter", "Interval jitter"),
                     ("skip", "Skipped / irregular reports")):
            row = Adw.ActionRow(title=t)
            lab = Gtk.Label(label="—", css_classes=["cw-stat"])
            row.add_suffix(lab)
            self.rows[k] = lab
            g.add(row)
        self.area = Gtk.DrawingArea(content_height=140, margin_top=6)
        self.area.set_draw_func(self.draw)
        g.add(self.area)
        self.add(g)
        self.connect("unmap", lambda *_: self.stop())

    def toggle(self, _b):
        if self.reader:
            self.stop()
            return
        self.stats.reset()
        self.reader = polling.Reader(self.devs[self.pick.get_selected()][0], self.stats).start()
        self.btn.set_label("Stop")
        self.btn.remove_css_class("suggested-action")
        self.btn.add_css_class("destructive-action")
        GLib.timeout_add(250, self.tick)

    def stop(self):
        if self.reader:
            self.reader.stop()
            self.reader = None
        self.btn.set_label("Start")
        self.btn.remove_css_class("destructive-action")
        self.btn.add_css_class("suggested-action")

    def tick(self):
        if not self.reader:
            return False
        if self.reader.error:
            self.win.toasts.add_toast(Adw.Toast(title=f"Can't read the mouse: {self.reader.error}"))
            self.stop()
            return False
        with self.reader.lock:
            s = self.stats.summary()
        if s:
            self.rows["rate"].set_label(f"{s['median_hz']:.0f} Hz (≈{s['nominal']} Hz, avg {s['hz']:.0f})")
            self.rows["range"].set_label(f"{s['min_hz']:.0f} / {s['max_hz']:.0f} Hz")
            self.rows["jitter"].set_label(f"±{s['jitter_ms']:.3f} ms")
            self.rows["skip"].set_label(f"{s['skipped']} / {s['irregular']} of {s['n']}")
        self.area.queue_draw()
        return True

    def draw(self, area, cr, w, h):
        cr.set_source_rgba(0.5, 0.5, 0.5, 0.08)
        cr.rectangle(0, 0, w, h)
        cr.fill()
        if self.reader:
            with self.reader.lock:
                iv = self.stats.intervals()[-300:]
        else:
            iv = self.stats.intervals()[-300:]
        if len(iv) < 2:
            return
        hz = [1.0 / x for x in iv]
        top = max(max(hz), 1) * 1.1
        nom = polling.nominal(sorted(hz)[len(hz) // 2])
        cr.set_source_rgba(0.5, 0.5, 0.5, 0.5)       # dashed line at the nominal rate
        cr.set_dash([4, 4])
        y = h - nom / top * h
        cr.move_to(0, y)
        cr.line_to(w, y)
        cr.stroke()
        cr.set_dash([])
        cr.set_source_rgba(0.38, 0.63, 0.98, 1)
        cr.set_line_width(1.5)
        for i, v in enumerate(hz):
            x = i * w / (len(hz) - 1)
            (cr.move_to if i == 0 else cr.line_to)(x, h - v / top * h)
        cr.stroke()


class CalcPage(Adw.PreferencesPage):
    """cm/360 calculator and game-to-game sensitivity converter."""

    def __init__(self):
        super().__init__()
        keys = list(sens.GAMES)
        self.keys = keys
        labels = [sens.GAMES[k][0] for k in keys]

        def spin(title, lo, hi, step, val, digits, sub=None):
            r = Adw.SpinRow(title=title, adjustment=Gtk.Adjustment(lower=lo, upper=hi, step_increment=step,
                                                                    page_increment=step * 10, value=val),
                            digits=digits)
            if sub:
                r.set_subtitle(sub)
            _no_wheel(r)
            r.connect("notify::value", lambda *_: self.update())
            return r

        def combo(title, sel):
            c = Adw.ComboRow(title=title, model=Gtk.StringList.new(labels), selected=sel)
            c.connect("notify::selected", lambda *_: self.update())
            return c

        g = Adw.PreferencesGroup(title="Your setup")
        self.src = combo("Game", 0)
        self.dpi = spin("Mouse DPI", 50, 32000, 50, 800, 0)
        self.sens = spin("In-game sensitivity", 0.001, 1000, 0.01, 1.0, 3,
                         "Fortnite and Minecraft: the % shown in game")
        self.yaw_src = spin("Custom yaw", 0.0001, 10, 0.001, 0.022, 5, "Degrees per count at sensitivity 1")
        for w in (self.src, self.dpi, self.sens, self.yaw_src):
            g.add(w)
        self.cm = Adw.ActionRow(title="cm / 360°")
        self.inch = Adw.ActionRow(title="inches / 360°")
        self.edpi = Adw.ActionRow(title="eDPI (DPI × sens)")
        self.out = {}
        for r in (self.cm, self.inch, self.edpi):
            lab = Gtk.Label(label="—", css_classes=["cw-stat"], selectable=True)
            r.add_suffix(lab)
            self.out[r] = lab
            g.add(r)
        self.add(g)

        g = Adw.PreferencesGroup(title="Convert", description="Same cm/360 in another game and/or at a new DPI.")
        self.dst = combo("To game", 1)
        self.dpi_to = spin("New DPI", 50, 32000, 50, 800, 0, "Change it to keep the same cm/360 at another DPI")
        self.yaw_dst = spin("Custom yaw (target)", 0.0001, 10, 0.001, 0.022, 5)
        self.res = Adw.ActionRow(title="Sensitivity")
        lab = Gtk.Label(label="—", css_classes=["cw-gap"], selectable=True)
        self.res.add_suffix(lab)
        self.out[self.res] = lab
        for w in (self.dst, self.dpi_to, self.yaw_dst, self.res):
            g.add(w)
        self.add(g)
        self.update()

    def update(self):
        if not hasattr(self, "res"):
            return
        src, dst = self.keys[self.src.get_selected()], self.keys[self.dst.get_selected()]
        self.yaw_src.set_visible(src == "custom")
        self.yaw_dst.set_visible(dst == "custom")
        s, dpi = self.sens.get_value(), self.dpi.get_value()
        ys, yd = self.yaw_src.get_value(), self.yaw_dst.get_value()
        cm = sens.cm360(src, s, dpi, ys)
        fmt = (lambda v: "—" if not math.isfinite(v) else f"{v:.2f}")
        self.out[self.cm].set_label(fmt(cm))
        self.out[self.inch].set_label(fmt(cm / sens.CM_PER_INCH))
        self.out[self.edpi].set_label(f"{dpi * s:.0f}")
        try:
            v = sens.convert(src, s, dst, dpi, self.dpi_to.get_value(), ys, yd)
            unit = "%" if dst in ("fortnite", "minecraft") else ""
            self.out[self.res].set_label(f"{v:.4g}{unit}" if v > 0 else "out of range")
        except (ValueError, ZeroDivisionError):
            self.out[self.res].set_label("—")
