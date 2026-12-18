"""Profile editor groups for the main window (kept out of app.py on purpose)."""
from gi.repository import Adw, GLib, Gtk

from . import daemon, profiles, windows


class ProfilesUI:
    def __init__(self, page, toasts, no_wheel):
        self.page, self.toasts, self.no_wheel = page, toasts, no_wheel
        self.data = profiles.load()
        self.pending = None
        self.rows = []

        g = Adw.PreferencesGroup(title="Profiles",
                                 description=("Mouse settings that switch with the app in focus." if windows.supported()
                                              else windows.unsupported_note()))
        self.gaming = Adw.SwitchRow(title="Gaming mode", subtitle="Quick profile: flat acceleration. Also: clickwell --toggle gaming")
        self.gaming.set_active(profiles.status(self.data))
        self.gaming.connect("notify::active", self.on_gaming)
        g.add(self.gaming)
        self.bg = Adw.SwitchRow(title="Run in background",
                                subtitle="Keep switching profiles when this window is closed (tray icon if your panel has one)")
        self.bg.set_active(daemon.service_active())
        self.bg.connect("notify::active", self.on_bg)
        g.add(self.bg)
        add = Gtk.Button(icon_name="list-add-symbolic", tooltip_text="Add profile", valign=Gtk.Align.CENTER,
                         css_classes=["flat"])
        add.connect("clicked", self.on_add)
        g.set_header_suffix(add)
        self.group = g
        page.add(g)
        self.list = Adw.PreferencesGroup()
        page.add(self.list)
        self.rebuild()

    # ------------------------------------------------------------ persistence
    def save(self, now=False):
        if self.pending:
            GLib.source_remove(self.pending)
            self.pending = None
        if now:
            profiles.save(self.data)
            return False
        self.pending = GLib.timeout_add(300, self.save, True)

    def toast(self, t):
        self.toasts.add_toast(Adw.Toast(title=t, timeout=2))

    def on_gaming(self, row, _p):
        self.data = profiles.load()
        if profiles.status(self.data) != row.get_active():
            profiles.toggle(self.data)
            profiles.save(self.data)
            if not daemon.service_active():
                from . import backends
                profiles.Applier(backends.detect()).apply(profiles.choose(self.data, ""), force=True)
            self.rebuild()

    def on_bg(self, row, _p):
        daemon.set_service(row.get_active())
        self.toast("Running in background" if row.get_active() else "Background mode off")

    def on_add(self, _b):
        n, i = "New profile", 2
        while n in self.data["profiles"]:
            n, i = f"New profile {i}", i + 1
        profiles.add(self.data, n, {"speed": 0.0, "accel": "adaptive", "scroll": 1.0})
        self.save(True)
        self.rebuild(expand=n)

    # ------------------------------------------------------------ list
    def rebuild(self, expand=None):
        for r in self.rows:
            self.list.remove(r)
        self.rows = []
        if not self.data["profiles"]:
            r = Adw.ActionRow(title="No profiles yet", subtitle="Add one with +, or turn on Gaming mode")
            self.list.add(r)
            self.rows.append(r)
            return
        for name in self.data["profiles"]:
            r = self.profile_row(name)
            r.set_expanded(name == expand)
            self.list.add(r)
            self.rows.append(r)

    def subtitle(self, name):
        cls = self.data["profiles"][name].get("classes", [])
        bits = [", ".join(cls) if cls else "no apps"]
        if self.data.get("manual") == name:
            bits.append("on now")
        return " · ".join(bits)

    def profile_row(self, name):
        p = self.data["profiles"][name]
        s = p.setdefault("settings", {})
        exp = Adw.ExpanderRow(title=GLib.markup_escape_text(name), subtitle=self.subtitle(name))

        ren = Adw.EntryRow(title="Name", text=name, show_apply_button=True)

        def on_rename(e):
            new = e.get_text().strip()
            if new != name and profiles.rename(self.data, name, new):
                self.save(True)
                self.rebuild(expand=new)
            elif new != name:
                self.toast("That name is taken")
        ren.connect("apply", on_rename)
        exp.add_row(ren)

        def scale_row(title, lo, hi, step, key, default, fmt):
            row = Adw.ActionRow(title=title)
            sc = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, lo, hi, step)
            sc.set_hexpand(True)
            sc.set_size_request(170, -1)
            sc.set_draw_value(False)
            sc.set_value(s.get(key, default))
            val = Gtk.Label(label=fmt(sc.get_value()), css_classes=["cw-value"], xalign=1)

            def changed(w):
                v = round(w.get_value(), 2)
                val.set_label(fmt(v))
                s[key] = v
                self.save()
            sc.connect("value-changed", changed)
            self.no_wheel(sc)
            row.add_suffix(sc)
            row.add_suffix(val)
            exp.add_row(row)

        scale_row("Pointer speed", -1, 1, 0.05, "speed", 0.0, lambda v: f"{v:+.2f}")
        scale_row("Scroll speed", 0.1, 3, 0.05, "scroll", 1.0, lambda v: f"{v:.2f}×")

        acc = Adw.SwitchRow(title="Acceleration", active=s.get("accel", "adaptive") != "flat")

        def on_acc(r, _p):
            s["accel"] = "adaptive" if r.get_active() else "flat"
            self.save()
        acc.connect("notify::active", on_acc)
        exp.add_row(acc)

        dpi = Adw.SpinRow.new_with_range(0, 26000, 50)
        dpi.set_title("DPI")
        dpi.set_subtitle("Mice with hardware DPI only. 0 = leave as is")
        dpi.set_value(s.get("dpi", 0) or 0)

        def on_dpi(r, _p):
            v = int(r.get_value())
            if v:
                s["dpi"] = v
            else:
                s.pop("dpi", None)
            self.save()
        dpi.connect("notify::value", on_dpi)
        exp.add_row(dpi)

        apps = Adw.EntryRow(title="Apps (window classes, comma separated)", text=", ".join(p.get("classes", [])),
                            show_apply_button=True)

        def on_apps(e):
            profiles.set_classes(self.data, name, e.get_text().split(","))
            self.save(True)
            exp.set_subtitle(self.subtitle(name))
        apps.connect("apply", on_apps)
        pick = Gtk.MenuButton(icon_name="view-list-symbolic", tooltip_text="Pick an open window",
                              valign=Gtk.Align.CENTER, css_classes=["flat"])
        pick.set_sensitive(windows.supported())
        pick.set_create_popup_func(lambda b: b.set_popover(self.window_picker(name, apps, exp)))
        apps.add_suffix(pick)
        exp.add_row(apps)

        dele = Adw.ButtonRow(title="Delete profile", css_classes=["destructive-action"])

        def on_del(_r):
            profiles.delete(self.data, name)
            self.save(True)
            self.gaming.set_active(profiles.status(self.data))
            self.rebuild()
        dele.connect("activated", on_del)
        exp.add_row(dele)
        return exp

    def window_picker(self, name, entry, exp):
        pop = Gtk.Popover()
        box = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["boxed-list"])
        wins = windows.running()
        if not wins:
            box.append(Adw.ActionRow(title="No open windows found"))
        for cls, title in wins:
            r = Adw.ActionRow(title=GLib.markup_escape_text(cls), subtitle=GLib.markup_escape_text(title[:60]),
                              activatable=True)

            def chosen(_r, c=cls):
                cur = self.data["profiles"][name].get("classes", [])
                profiles.set_classes(self.data, name, cur + [c])
                self.save(True)
                entry.set_text(", ".join(self.data["profiles"][name]["classes"]))
                exp.set_subtitle(self.subtitle(name))
                pop.popdown()
            r.connect("activated", chosen)
            box.append(r)
        sw = Gtk.ScrolledWindow(child=box, propagate_natural_height=True, max_content_height=360,
                                hscrollbar_policy=Gtk.PolicyType.NEVER)
        sw.set_size_request(280, -1)
        pop.set_child(sw)
        return pop
