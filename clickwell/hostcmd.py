"""Run desktop tools on the host when Clickwell runs as a Flatpak.

Outside Flatpak this module does nothing. Inside the sandbox, tools such as hyprctl, swaymsg,
gsettings, systemctl, qdbus or openrgb live on the host, so every external command is prefixed
with ``flatpak-spawn --host`` (needs ``--talk-name=org.freedesktop.Flatpak``). Clickwell's own
Python (sys.executable) keeps running inside the sandbox.
"""
import functools
import os
import shutil
import subprocess
import sys

IN_FLATPAK = os.path.exists("/.flatpak-info")
APP_ID = os.environ.get("FLATPAK_ID", "io.github.dork40.Clickwell")
SPAWN = ["flatpak-spawn", "--host"]


def wrap(cmd):
    """Return cmd prefixed for the host when sandboxed (list commands only)."""
    if not IN_FLATPAK or isinstance(cmd, (str, bytes)) or not cmd:
        return cmd
    cmd = list(cmd)
    first = os.fspath(cmd[0])
    if first in (sys.executable, "flatpak-spawn") or first.startswith("/app/"):
        return cmd
    return SPAWN + cmd


def self_command(*args):
    """Command a host systemd unit uses to start Clickwell."""
    if IN_FLATPAK:
        return f"/usr/bin/flatpak run --command=clickwell {APP_ID} " + " ".join(args)
    return "/usr/bin/python3 -u -m clickwell " + " ".join(args)


def host_unit_dir(conf):
    """Where systemd --user unit files must go (the host's ~/.config, not the sandbox's)."""
    if IN_FLATPAK:
        return os.path.join(os.path.expanduser("~"), ".config", "systemd", "user")
    return os.path.join(str(conf), "systemd", "user")


@functools.lru_cache(maxsize=None)
def _host_which(name):
    try:
        p = _orig_run(SPAWN + ["sh", "-c", 'command -v "$1"', "sh", name],
                      capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return p.stdout.strip() or None


def install():
    """Patch subprocess/shutil once, only inside Flatpak."""
    if not IN_FLATPAK or getattr(subprocess, "_clickwell_host", False):
        return
    run, popen, which = subprocess.run, subprocess.Popen, shutil.which

    def host_run(cmd, *a, **kw):
        return run(wrap(cmd), *a, **kw)

    class HostPopen(popen):
        def __init__(self, cmd, *a, **kw):
            super().__init__(wrap(cmd), *a, **kw)

    def host_which(name, *a, **kw):
        if os.sep in name:
            return which(name, *a, **kw) or (name if _host_which(name) else None)
        return _host_which(name) or which(name, *a, **kw)

    subprocess.run, subprocess.Popen, shutil.which = host_run, HostPopen, host_which
    subprocess._clickwell_host = True


_orig_run = subprocess.run
