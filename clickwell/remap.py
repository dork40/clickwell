"""Software button remapping, for any mouse.

Runs inside the input filter (see filter.py): the real mouse is grabbed and every event goes through
a virtual copy of it. A remapped button's press/release is replaced by its action:

    {"type": "button",   "code": "BTN_MIDDLE"}          another mouse button (held while you hold)
    {"type": "key",      "keys": "ctrl+shift+t"}        key or key combo (held while you hold)
    {"type": "macro",    "text": "hi{enter}{wait 200}{ctrl+v}"}   typed on press
    {"type": "command",  "cmd": "notify-send hi"}       shell command, detached, on press
    {"type": "disabled"}

Config lives per mouse in settings.json:  {"<mouse>": {"remap": {"BTN_SIDE": {...}, ...}}}
Text is typed with a US key layout (what the compositor does with it depends on your layout).
"""
import os
import re
import subprocess

from evdev import ecodes as e

# Buttons offered in the UI, in a friendly order.
BUTTONS = [("BTN_LEFT", "Left"), ("BTN_RIGHT", "Right"), ("BTN_MIDDLE", "Middle"),
           ("BTN_SIDE", "Side (back)"), ("BTN_EXTRA", "Extra (forward)"),
           ("BTN_FORWARD", "Forward"), ("BTN_BACK", "Back"), ("BTN_TASK", "Task")]
BUTTON_CODES = {getattr(e, n): n for n, _ in BUTTONS}
TYPES = [("button", "Another button"), ("key", "Key or shortcut"), ("macro", "Text / macro"),
         ("command", "Run a command"), ("disabled", "Disabled")]

ALIASES = {"ctrl": "LEFTCTRL", "control": "LEFTCTRL", "shift": "LEFTSHIFT", "alt": "LEFTALT",
           "altgr": "RIGHTALT", "super": "LEFTMETA", "meta": "LEFTMETA", "win": "LEFTMETA",
           "cmd": "LEFTMETA", "enter": "ENTER", "return": "ENTER", "esc": "ESC", "escape": "ESC",
           "del": "DELETE", "ins": "INSERT", "pgup": "PAGEUP", "pgdn": "PAGEDOWN", "pagedown": "PAGEDOWN",
           "pageup": "PAGEUP", "bksp": "BACKSPACE", "backspace": "BACKSPACE", "tab": "TAB",
           "space": "SPACE", "up": "UP", "down": "DOWN", "left": "LEFT", "right": "RIGHT",
           "volup": "VOLUMEUP", "voldown": "VOLUMEDOWN", "mute": "MUTE", "play": "PLAYPAUSE",
           "next": "NEXTSONG", "prev": "PREVIOUSSONG", "print": "SYSRQ", "prtsc": "SYSRQ",
           "-": "MINUS", "=": "EQUAL", "[": "LEFTBRACE", "]": "RIGHTBRACE", ";": "SEMICOLON",
           "'": "APOSTROPHE", "`": "GRAVE", "\\": "BACKSLASH", ",": "COMMA", ".": "DOT", "/": "SLASH"}

# US layout: character -> (key name, needs shift)
_PLAIN = {" ": "SPACE", "\n": "ENTER", "\t": "TAB", "-": "MINUS", "=": "EQUAL", "[": "LEFTBRACE",
          "]": "RIGHTBRACE", ";": "SEMICOLON", "'": "APOSTROPHE", "`": "GRAVE", "\\": "BACKSLASH",
          ",": "COMMA", ".": "DOT", "/": "SLASH"}
_SHIFTED = {"!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7", "*": "8", "(": "9",
            ")": "0", "_": "MINUS", "+": "EQUAL", "{": "LEFTBRACE", "}": "RIGHTBRACE", ":": "SEMICOLON",
            '"': "APOSTROPHE", "~": "GRAVE", "|": "BACKSLASH", "<": "COMMA", ">": "DOT", "?": "SLASH"}


def key_code(name):
    """'ctrl' / 'a' / 'F5' / 'KEY_A' / 'BTN_SIDE' -> evdev code. ValueError if unknown."""
    n = name.strip()
    if not n:
        raise ValueError("empty key name")
    up = n.upper()
    if up.startswith(("KEY_", "BTN_")) and hasattr(e, up):
        return getattr(e, up)
    up = ALIASES.get(n.lower(), up)
    if hasattr(e, "KEY_" + up):
        return getattr(e, "KEY_" + up)
    raise ValueError(f"unknown key {name!r}")


def parse_combo(text):
    """'ctrl+shift+t' -> [codes]; '+' itself can be written as 'plus'."""
    parts = [p for p in text.replace(" ", "").split("+") if p]
    if not parts:
        raise ValueError("no keys given")
    return [key_code("EQUAL" if p.lower() == "plus" else p) for p in parts]


def char_keys(ch):
    """One character -> [codes] to press together (US layout)."""
    if ch.isalpha() and ch.isascii():
        k = [getattr(e, "KEY_" + ch.upper())]
        return [e.KEY_LEFTSHIFT] + k if ch.isupper() else k
    if ch.isdigit():
        return [getattr(e, "KEY_" + ch)]
    if ch in _PLAIN:
        return [getattr(e, "KEY_" + _PLAIN[ch])]
    if ch in _SHIFTED:
        return [e.KEY_LEFTSHIFT, getattr(e, "KEY_" + _SHIFTED[ch])]
    raise ValueError(f"can't type {ch!r}")


_TOKEN = re.compile(r"\{([^{}]*)\}")


def parse_macro(text):
    """'hi{enter}{wait 200}{ctrl+v}' -> [("keys", [codes]) | ("wait", seconds)].  '{{' types '{'."""
    steps, pos = [], 0
    text = text.replace("{{", "\0").replace("}}", "\1")
    for m in _TOKEN.finditer(text):
        steps += [("keys", char_keys(c.replace("\0", "{").replace("\1", "}"))) for c in text[pos:m.start()]]
        tok = m.group(1).strip()
        w = re.fullmatch(r"(?:wait|delay|sleep)\s*(\d+)\s*(ms|s)?", tok, re.I)
        if w:
            n = int(w.group(1))
            steps.append(("wait", n if (w.group(2) or "ms").lower() == "s" else n / 1000))
        else:
            steps.append(("keys", parse_combo(tok)))
        pos = m.end()
    steps += [("keys", char_keys(c.replace("\0", "{").replace("\1", "}"))) for c in text[pos:]]
    return steps


def macro_events(steps, key_delay=0.008):
    """Steps -> [(code, value) | ("sleep", s)] ready to write to uinput."""
    out = []
    for kind, v in steps:
        if kind == "wait":
            out.append(("sleep", v))
            continue
        out += [(c, 1) for c in v] + [(c, 0) for c in reversed(v)] + [("sleep", key_delay)]
    return out


def validate(action):
    """Raise ValueError if the action can't work; returns it normalised."""
    t = action.get("type")
    if t == "button":
        c = key_code(action.get("code", ""))
        if not (0x110 <= c <= 0x117):
            raise ValueError("not a mouse button")
    elif t == "key":
        parse_combo(action.get("keys", ""))
    elif t == "macro":
        parse_macro(action.get("text", ""))
    elif t == "command":
        if not action.get("cmd", "").strip():
            raise ValueError("empty command")
    elif t != "disabled":
        raise ValueError(f"unknown action {t!r}")
    return action


def needed_keys(remap):
    """Every EV_KEY code the virtual mouse must advertise to perform these actions."""
    out = set()
    for a in (remap or {}).values():
        try:
            t = a.get("type")
            if t == "button":
                out.add(key_code(a["code"]))
            elif t == "key":
                out.update(parse_combo(a["keys"]))
            elif t == "macro":
                for kind, v in parse_macro(a["text"]):
                    if kind == "keys":
                        out.update(v)
        except (ValueError, KeyError, AttributeError):
            continue
    return out


def describe(action):
    t = (action or {}).get("type")
    return {"button": lambda a: "→ " + dict(BUTTONS).get(a.get("code"), a.get("code", "?")),
            "key": lambda a: "→ " + a.get("keys", ""),
            "macro": lambda a: "types " + a.get("text", ""),
            "command": lambda a: "runs " + a.get("cmd", ""),
            "disabled": lambda a: "Disabled"}.get(t, lambda a: "Normal")(action or {})


class Remapper:
    """Pure remap logic: one physical button edge in, a list of operations out.

    ("emit", code, value)   write to the virtual mouse
    ("macro", events)       play macro_events() (off the event loop)
    ("command", cmd)        run detached
    """

    def __init__(self, remap):
        self.map = {}
        for name, a in (remap or {}).items():
            try:
                self.map[key_code(name)] = self._compile(validate(dict(a)))
            except (ValueError, AttributeError):
                continue          # a broken entry leaves that button working normally

    @staticmethod
    def _compile(a):
        t = a["type"]
        if t == "button":
            return ("hold", [key_code(a["code"])])
        if t == "key":
            return ("hold", parse_combo(a["keys"]))
        if t == "macro":
            return ("macro", macro_events(parse_macro(a["text"])))
        if t == "command":
            return ("command", a["cmd"])
        return ("disabled", None)

    def __contains__(self, code):
        return code in self.map

    def handle(self, code, value):
        if code not in self.map:
            return [("emit", code, value)]
        kind, arg = self.map[code]
        if kind == "hold":
            if value == 2:                 # autorepeat: not for mice
                return []
            seq = arg if value else list(reversed(arg))
            return [("emit", c, value) for c in seq]
        if kind == "macro" and value == 1:
            return [("macro", arg)]
        if kind == "command" and value == 1:
            return [("command", arg)]
        return []


def run_command(cmd):
    """Start a shell command fully detached from the filter (own session, no stdio)."""
    dn = subprocess.DEVNULL
    return subprocess.Popen(["/bin/sh", "-c", cmd], stdin=dn, stdout=dn, stderr=dn,
                            start_new_session=True, cwd=os.path.expanduser("~"), close_fds=True)
