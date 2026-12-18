"""Window extras kept out of app.py: battery indicator, settings export/import, health check page."""
import threading

from gi.repository import Adw, Gio, GLib, Gtk

from . import battery, health, transfer, VERSION


# ---------------------------------------------------------------- battery
class BatteryIndicator(Gtk.Box):
    """Header icon + percent for the selected wireless mouse; toasts once when a battery gets low."""
    POLL_S = 60

    def __init__(self, win):
        super().__init__(spacing=4, visible=False)
        self.win, self.bats, self.warned = win, [], set()
        self.img = Gtk.Image(icon_name="battery-missing-symbolic")
        self.lbl = Gtk.Label(css_classes=["caption", "numeric"])
        self.append(self.img)
        self.append(self.lbl)
        self.refresh()
        GLib.timeout_add_seconds(self.POLL_S, self.refresh)

    def refresh(self):
        def work():
            b = battery.levels()
            GLib.idle_add(self.update, b)
        threading.Thread(target=work, daemon=True).start()
        return True

    def update(self, bats):
        self.bats = bats
        self.show_for(getattr(self.win, "dev", None))
        for b in bats:
            if b["level"] in ("low", "critical") and b["id"] not in self.warned:
                self.warned.add(b["id"])
                self.win.toasts.add_toast(Adw.Toast(title=f"{b['name']} battery low: {b['percent']}%", timeout=8))
            elif b["level"] in ("normal", "charging"):
                self.warned.discard(b["id"])
        return False

    def show_for(self, name):
        mice = [b for b in self.bats if b["kind"] == "mouse"]
        b = battery.match(mice, name if name and name != "*" else "") or (mice[0] if len(mice) == 1 else None)
        hw = getattr(getattr(self.win, "hw", None), "name", None)
        b = b or battery.match(mice, hw)
        self.set_visible(b is not None)
        if b:
            self.img.set_from_icon_name(battery.icon(b))
            self.lbl.set_label(f"{b['percent']}%")
            self.set_tooltip_text("\n".join(f"{x['name']}: {x['percent']}% ({x['status']})" for x in self.bats))
            for c in ("error", "warning"):
                self.remove_css_class(c)
            if b["level"] in ("low", "critical"):
                self.add_css_class("error" if b["level"] == "critical" else "warning")


# ---------------------------------------------------------------- menu
def install_menu(win, head):
    menu = Gio.Menu()
    menu.append("Export settings…", "win.cw-export")
    menu.append("Import settings…", "win.cw-import")
    menu.append("Health check", "win.cw-health")
    for name, cb in (("cw-export", lambda *_: export_dialog(win)), ("cw-import", lambda *_: import_dialog(win)),
                     ("cw-health", lambda *_: show_health(win))):
        a = Gio.SimpleAction.new(name, None)
        a.connect("activate", cb)
        win.add_action(a)
    head.pack_end(Gtk.MenuButton(icon_name="open-menu-symbolic", menu_model=menu, tooltip_text="Menu"))


def _filter():
    f = Gtk.FileFilter(name="Clickwell settings")
    f.add_pattern("*.clickwell.json")
    f.add_pattern("*.json")
    store = Gio.ListStore.new(Gtk.FileFilter)
    store.append(f)
    return store


def _toast(win, text):
    win.toasts.add_toast(Adw.Toast(title=text))


def export_dialog(win):
    d = Gtk.FileDialog(title="Export Clickwell settings", initial_name="settings.clickwell.json", filters=_filter())

    def done(dlg, res):
        try:
            f = dlg.save_finish(res)
        except GLib.Error:
            return                                      # cancelled
        try:
            names = transfer.export_file(f.get_path(), VERSION)
            _toast(win, f"Exported {len(names)} file(s)")
        except OSError as e:
            _toast(win, f"Couldn't export: {e.strerror or e}")
    d.save(win, None, done)


def import_dialog(win):
    d = Gtk.FileDialog(title="Import Clickwell settings", filters=_filter())

    def done(dlg, res):
        try:
            f = dlg.open_finish(res)
        except GLib.Error:
            return
        try:
            files = transfer.load_file(f.get_path())
        except (OSError, ValueError) as e:
            _toast(win, f"Can't import: {getattr(e, 'strerror', None) or e}")
            return
        confirm_import(win, files)
    d.open(win, None, done)


def confirm_import(win, files):
    a = Adw.AlertDialog(heading="Import these settings?",
                        body=transfer.summary(files) + "\n\nMice in the file replace their current settings; "
                             "everything else is kept.")
    a.add_response("cancel", "Cancel")
    a.add_response("import", "Import")
    a.set_response_appearance("import", Adw.ResponseAppearance.SUGGESTED)

    def resp(_a, r):
        if r != "import":
            return
        try:
            transfer.import_files(files)
        except OSError as e:
            _toast(win, f"Couldn't import: {e.strerror or e}")
            return
        err = transfer.apply_now()
        from . import backends
        win.state = backends.load_state()
        if hasattr(win, "speed"):
            win.load()
        _toast(win, err or "Settings imported")
    a.connect("response", resp)
    a.present(win)


# ---------------------------------------------------------------- health check
def show_health(win, cs=None):
    dlg = Adw.Dialog(title="Health check", content_width=460, content_height=560)
    view = Adw.ToolbarView()
    view.add_top_bar(Adw.HeaderBar())
    page = Adw.PreferencesPage()
    view.set_content(page)
    dlg.set_child(view)
    group = [None]

    def fill(cs):
        if group[0]:
            page.remove(group[0])
        bad = health.missing(cs)
        g = Adw.PreferencesGroup(description="Everything Clickwell needs is in place." if not bad else
                                 "Fixes ask for your password (pkexec); nothing runs as root without asking.")
        for c in cs:
            row = Adw.ActionRow(title=c.title, subtitle=c.detail + (" (optional)" if c.optional and not c.ok else ""))
            row.add_prefix(Gtk.Image(icon_name="object-select-symbolic" if c.ok else
                                     "dialog-information-symbolic" if c.optional else "dialog-warning-symbolic"))
            if not c.ok and c.fix:
                row.set_tooltip_text("Runs: sudo " + c.command())
                b = Gtk.Button(label="Fix", valign=Gtk.Align.CENTER, css_classes=["suggested-action"])
                b.connect("clicked", run_fix, c)
                row.add_suffix(b)
            g.add(row)
        page.add(g)
        group[0] = g
        return False

    def run_fix(btn, c):
        btn.set_sensitive(False)

        def work():
            ok, msg = health.fix(c)
            new = health.checks()
            GLib.idle_add(lambda: (_toast(win, msg), fill(new)) and False)
        threading.Thread(target=work, daemon=True).start()

    fill(cs if cs is not None else health.checks())
    dlg.present(win)
    return dlg


def maybe_first_run(win):
    """Background check at startup; open the page only on first launch and only if something is missing."""
    def work():
        cs = health.checks()
        if health.first_run_needed(cs):
            GLib.idle_add(lambda: show_health(win, cs) and False)
    threading.Thread(target=work, daemon=True).start()
