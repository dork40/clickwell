"""Which app has focus, and which apps are open. Hyprland and Sway only (KDE/GNOME don't expose it safely)."""
import json
import os
import socket
import subprocess
import threading

from .backends import run


def kind(env=os.environ):
    if env.get("HYPRLAND_INSTANCE_SIGNATURE"):
        return "hyprland"
    if env.get("SWAYSOCK"):
        return "sway"
    return None


def supported(env=os.environ):
    return kind(env) is not None


def unsupported_note(env=os.environ):
    desk = env.get("XDG_CURRENT_DESKTOP", "") or "this desktop"
    return (f"Switching by app needs Hyprland or Sway. On {desk} you can still use profiles "
            "with the quick toggle (clickwell --toggle gaming).")


def parse_hypr_event(line):
    """'activewindow>>firefox,Some title' -> 'firefox'. Other events -> None. Empty class -> ''."""
    if not line.startswith("activewindow>>"):
        return None
    return line[len("activewindow>>"):].split(",", 1)[0]


def sway_class(node):
    if not node:
        return ""
    return node.get("app_id") or (node.get("window_properties") or {}).get("class") or ""


def parse_sway_event(line):
    try:
        ev = json.loads(line)
    except ValueError:
        return None
    if ev.get("change") not in ("focus", "title", "close"):
        return None
    if ev.get("change") == "close":
        return ""
    return sway_class(ev.get("container"))


def sway_tree_classes(tree):
    out, focused = [], None
    stack = [tree]
    while stack:
        n = stack.pop()
        c = sway_class(n) if n.get("type") in ("con", "floating_con") and n.get("pid") else ""
        if c:
            out.append((c, n.get("name") or c))
            if n.get("focused"):
                focused = c
        stack += n.get("nodes", []) + n.get("floating_nodes", [])
    return out, focused


def focused():
    k = kind()
    if k == "hyprland":
        try:
            return json.loads(run("hyprctl", "activewindow", "-j") or "{}").get("class", "")
        except ValueError:
            return ""
    if k == "sway":
        try:
            return sway_tree_classes(json.loads(run("swaymsg", "-t", "get_tree") or "{}"))[1] or ""
        except ValueError:
            return ""
    return ""


def running():
    """[(class, title)] of open windows, one per class."""
    k, wins = kind(), []
    try:
        if k == "hyprland":
            wins = [(c.get("class", ""), c.get("title", "")) for c in json.loads(run("hyprctl", "clients", "-j") or "[]")]
        elif k == "sway":
            wins = sway_tree_classes(json.loads(run("swaymsg", "-t", "get_tree") or "{}"))[0]
    except ValueError:
        pass
    seen, out = set(), []
    for c, t in wins:
        if c and c not in seen:
            seen.add(c)
            out.append((c, t))
    return sorted(out, key=lambda x: x[0].lower())


def hypr_socket(env=os.environ):
    rt = env.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    return os.path.join(rt, "hypr", env.get("HYPRLAND_INSTANCE_SIGNATURE", ""), ".socket2.sock")


def watch(callback, stop=None):
    """Call callback(window_class) on every focus change, from a background thread. Returns the thread."""
    stop = stop or threading.Event()

    def hypr():
        while not stop.is_set():
            try:
                s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                s.connect(hypr_socket())
                buf = b""
                while not stop.is_set():
                    chunk = s.recv(4096)
                    if not chunk:
                        break
                    buf += chunk
                    *lines, buf = buf.split(b"\n")
                    for ln in lines:
                        c = parse_hypr_event(ln.decode("utf-8", "replace"))
                        if c is not None:
                            callback(c)
            except OSError:
                pass
            stop.wait(2)            # compositor restarting: retry

    def sway():
        while not stop.is_set():
            try:
                p = subprocess.Popen(["swaymsg", "-t", "subscribe", "-m", '["window"]'],
                                     stdout=subprocess.PIPE, text=True)
                for ln in p.stdout:
                    c = parse_sway_event(ln)
                    if c is not None:
                        callback(c)
            except OSError:
                pass
            stop.wait(2)

    target = {"hyprland": hypr, "sway": sway}.get(kind())
    if not target:
        return None
    t = threading.Thread(target=target, daemon=True)
    t.start()
    return t
