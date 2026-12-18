"""Extra UI groups: software button remapping and lighting extras (wallpaper colour, HyperX
software effects). Kept out of app.py so the window code stays small."""
import json
import threading
import time

from gi.repository import Adw, Gdk, GLib, Gtk

from . import backends, effects, remap


# ------------------------------------------------------------------ button remapping
def capture_button(timeout=8.0, stop=None):
    """Wait for the next mouse button press on any mouse (reads evdev, never grabs).
    Returns the BTN_* name, or None. Left clicks are ignored (you click the UI with it).
    Reads the filter's virtual mouse too, since a filtered mouse is grabbed."""
    import select
    import evdev
    from evdev import ecodes as e
    devs = []
    for p in evdev.list_devices():
        try:
            d = evdev.InputDevice(p)
        except OSError:
            continue
        caps = d.capabilities()
        if e.EV_REL in caps and e.BTN_LEFT in caps.get(e.EV_KEY, []):
            devs.append(d)
        else:
            d.close()
    try:
        end = time.monotonic() + timeout
        while devs and time.monotonic() < end and not (stop and stop.is_set()):
            r, _, _ = select.select(devs, [], [], 0.2)
            for d in r:
                try:
                    for ev in d.read():
                        if ev.type == e.EV_KEY and ev.value == 1 and ev.code in remap.BUTTON_CODES \
                                and ev.code != e.BTN_LEFT:
                            return remap.BUTTON_CODES[ev.code]
                except OSError:
                    devs.remove(d)
        return None
    finally:
        for d in devs:
            d.close()


class RemapGroup:
    def __init__(self, win, page):
        self.win = win
        self.rows = []
        self.group = Adw.PreferencesGroup(
            title="Button remapping",
            description="Works with any mouse, done by Clickwell in software while its small background "
                        "service runs. Make a side button copy, paste, type text or run a command.")
        add = Gtk.Button(label="Add…", valign=Gtk.Align.CENTER, css_classes=["flat"])
        add.connect("clicked", lambda *_: self.capture())
        self.group.set_header_suffix(add)
        page.add(self.group)
        self.reload()

    def remaps(self):
        return self.win.state.get(self.win.dev, {}).get("remap") or {}

    def reload(self):
        for r in self.rows:
            self.group.remove(r)
        self.rows = []
        rm = self.remaps()
        if not rm:
            r = Adw.ActionRow(title="No buttons remapped", subtitle="Press “Add…”, then the mouse button.")
            r.add_css_class("dim-label")
            self.group.add(r)
            self.rows.append(r)
        names = dict(remap.BUTTONS)
        for btn, act in sorted(rm.items()):
            r = Adw.ActionRow(title=names.get(btn, btn), subtitle=GLib.markup_escape_text(remap.describe(act)))
            r.set_subtitle_lines(1)
            ed = Gtk.Button(icon_name="document-edit-symbolic", valign=Gtk.Align.CENTER, css_classes=["flat"],
                            tooltip_text="Change")
            ed.connect("clicked", lambda _b, b=btn: self.edit(b))
            rm_b = Gtk.Button(icon_name="user-trash-symbolic", valign=Gtk.Align.CENTER, css_classes=["flat"],
                              tooltip_text="Back to normal")
            rm_b.connect("clicked", lambda _b, b=btn: self.store(b, None))
            r.add_suffix(ed)
            r.add_suffix(rm_b)
            self.group.add(r)
            self.rows.append(r)

    def capture(self):
        dlg = Adw.AlertDialog(heading="Press the mouse button",
                              body="Press the button you want to change (any button but the left one), "
                                   "or pick it from the list.")
        names = [label for _, label in remap.BUTTONS]
        combo = Gtk.DropDown(model=Gtk.StringList.new(names), selected=3)
        dlg.set_extra_child(combo)
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("pick", "Use selected")
        dlg.set_response_appearance("pick", Adw.ResponseAppearance.SUGGESTED)
        stop = threading.Event()

        def got(name):
            if name and not stop.is_set():
                stop.set()
                dlg.force_close()
                self.edit(name)
            return False

        def work():
            try:
                name = capture_button(timeout=30, stop=stop)
            except Exception:  # noqa: BLE001  no evdev access: the list still works
                name = None
            GLib.idle_add(got, name)

        def resp(_d, r):
            if stop.is_set():
                return
            stop.set()
            if r == "pick":
                self.edit(remap.BUTTONS[combo.get_selected()][0])
        dlg.connect("response", resp)
        threading.Thread(target=work, daemon=True).start()
        dlg.present(self.win)

    def edit(self, btn):
        cur = dict(self.remaps().get(btn) or {"type": "key", "keys": ""})
        names = dict(remap.BUTTONS)
        dlg = Adw.AlertDialog(heading=f"{names.get(btn, btn)} button does…")
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        kinds = [k for k, _ in remap.TYPES]
        kind = Gtk.DropDown(model=Gtk.StringList.new([lab for _, lab in remap.TYPES]),
                            selected=kinds.index(cur.get("type")) if cur.get("type") in kinds else 1)
        btns = [b for b, _ in remap.BUTTONS]
        target = Gtk.DropDown(model=Gtk.StringList.new([lab for _, lab in remap.BUTTONS]),
                              selected=btns.index(cur["code"]) if cur.get("code") in btns else 2)
        entry = Gtk.Entry(text=cur.get("keys") or cur.get("text") or cur.get("cmd") or "")
        hint = Gtk.Label(wrap=True, xalign=0, css_classes=["dim-label", "caption"])
        for w in (kind, target, entry, hint):
            box.append(w)
        dlg.set_extra_child(box)
        hints = {"key": ("ctrl+c", "A key or shortcut, e.g. ctrl+c, super+tab, volup, F5. Held while you hold."),
                 "macro": ("Hello{enter}", "Typed when pressed. {enter}, {ctrl+v} for keys, {wait 200} pauses "
                                           "200 ms, {{ types a brace. US key layout."),
                 "command": ("notify-send hi", "Shell command run in the background as you."),
                 "button": ("", "Acts as this button instead."),
                 "disabled": ("", "The button does nothing.")}

        def sync(*_):
            k = kinds[kind.get_selected()]
            target.set_visible(k == "button")
            entry.set_visible(k in ("key", "macro", "command"))
            entry.set_placeholder_text(hints[k][0])
            hint.set_label(hints[k][1])
        kind.connect("notify::selected", sync)
        sync()
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("ok", "Save")
        dlg.set_response_appearance("ok", Adw.ResponseAppearance.SUGGESTED)

        def resp(_d, r):
            if r != "ok":
                return
            k = kinds[kind.get_selected()]
            act = {"type": k}
            if k == "button":
                act["code"] = btns[target.get_selected()]
            elif k in ("key", "macro", "command"):
                act[{"key": "keys", "macro": "text", "command": "cmd"}[k]] = entry.get_text()
            if btn == "BTN_LEFT" and k in ("disabled", "macro", "command"):
                self.win.toasts.add_toast(Adw.Toast(title="The left button can only become another button or key"))
                return
            try:
                remap.validate(act)
            except ValueError as ex:
                self.win.toasts.add_toast(Adw.Toast(title=f"Not saved: {ex}"))
                return
            self.store(btn, act)
        dlg.connect("response", resp)
        dlg.present(self.win)

    def store(self, btn, act):
        s = self.win.state.setdefault(self.win.dev, {})
        rm = dict(s.get("remap") or {})
        if act is None:
            rm.pop(btn, None)
        else:
            rm[btn] = act
        if rm:
            s["remap"] = rm
        else:
            s.pop("remap", None)
        backends.save_state(self.win.state)
        threading.Thread(target=self.win.filter_service, daemon=True).start()
        self.reload()


# ------------------------------------------------------------------ lighting extras
def add_light_extras(win, dev):
    """'Match wallpaper' for every lit mouse; opt-in software effects for the native HyperX."""
    row = Adw.ActionRow(title="Match wallpaper", subtitle="Use the main colour of your current wallpaper")
    b = Gtk.Button(label="Match", valign=Gtk.Align.CENTER)
    row.add_suffix(b)

    def done(rgb, path):
        b.set_sensitive(True)
        if not rgb:
            win.toasts.add_toast(Adw.Toast(title="Couldn't find your wallpaper" if not path
                                           else "Couldn't read your wallpaper image"))
            return False
        c = Gdk.RGBA()
        c.parse("#%02x%02x%02x" % rgb)
        win.light_btn.set_rgba(c)          # goes through the normal colour path (live + saved)
        return False

    def click(_b):
        from . import wallpaper
        b.set_sensitive(False)
        threading.Thread(target=lambda: GLib.idle_add(done, *wallpaper.wallpaper_colour()), daemon=True).start()
    b.connect("clicked", click)
    win._add(win.light_group, row)
    row.set_sensitive(getattr(dev, "writable", True))

    if not dev.id.startswith("native:"):
        return
    keys = [k for k, _ in effects.SOFT_EFFECTS]
    cur = effects.load_light(win.LIGHT_FILE).get("soft_effect", "none")
    fx = Adw.ComboRow(title="Software effect",
                      subtitle="Experimental. This mouse can only store one colour, so Clickwell's background "
                               "service animates it (8 frames a second). Turn it off if the pointer ever feels laggy.",
                      model=Gtk.StringList.new([lab for _, lab in effects.SOFT_EFFECTS]))
    fx.set_subtitle_lines(0)
    fx.set_selected(keys.index(cur) if cur in keys else 0)

    def changed(r, _p):
        light = effects.load_light(win.LIGHT_FILE)
        light["soft_effect"] = keys[r.get_selected()]
        win.light["soft_effect"] = light["soft_effect"]
        try:
            backends.write_atomic(win.LIGHT_FILE, json.dumps(light))
        except OSError as ex:
            win.toasts.add_toast(Adw.Toast(title=f"Couldn't save: {ex.strerror or ex}"))
            return
        threading.Thread(target=win.filter_service, daemon=True).start()
    fx.connect("notify::selected", changed)
    fx.set_sensitive(getattr(dev, "writable", True))
    win._add(win.light_group, fx)
