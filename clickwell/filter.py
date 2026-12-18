"""Clickwell input filter: click debounce + software button remapping (+ the opt-in HyperX
software lighting effect), in one small user service that only runs when something needs it.

It takes a mouse over (evdev grab), passes every event through a virtual copy of it (uinput,
phys "clickwell-debounce"), debounces buttons and replaces remapped buttons by their actions.
If it stops or crashes, the kernel releases the grab and the mouse works as normal again.
"""
import os
import select
import signal
import subprocess
import sys
import threading
import time

from pathlib import Path

from . import backends, hostcmd, remap
from .debounce import BUTTONS, ClickLock, Lockout, norm

PHYS = "clickwell-debounce"          # kept: other code and running installs know this name
UNIT = "clickwell-debounce.service"


def _match(state, name):
    for k, s in state.items():
        if k != backends.ALL and (norm(k).startswith(norm(name)) or norm(name) == norm(k)):
            return s
    return {}


def config_for(state, name, phys):
    """(debounce ms, remap dict) for one evdev mouse. 'All mice' applies to external (usb) mice only."""
    own = _match(state, name)
    allm = state.get(backends.ALL, {}) if phys.startswith("usb") else {}
    ms = int(own.get("debounce_ms", 0) or 0) or int(allm.get("debounce_ms", 0) or 0)
    rm = dict(allm.get("remap") or {})
    rm.update(own.get("remap") or {})
    return ms, rm


def click_lock_for(state, name, phys):
    own = _match(state, name)
    allm = state.get(backends.ALL, {}) if phys.startswith("usb") else {}
    return int(own.get("click_lock_ms", 0) or 0) or int(allm.get("click_lock_ms", 0) or 0)


def wanted(state):
    """True if any mouse needs the filter at all."""
    return any(int(s.get("debounce_ms", 0) or 0) > 0 or int(s.get("click_lock_ms", 0) or 0) > 0
               or s.get("remap") for s in state.values()
               if isinstance(s, dict))


def service_needed(state, light=None):
    from . import effects
    return wanted(state) or effects.soft_wanted(light if light is not None else effects.load_light())


def apply_service(state, light=None):
    """Write the unit and start / restart / stop it as needed."""
    if os.environ.get("CLICKWELL_NO_SERVICE"):        # test runs must never touch the real service
        return
    unit = Path(hostcmd.host_unit_dir(backends.CONF)) / UNIT
    pkg_parent = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    backends.write_atomic(unit, f"""[Unit]
Description=Clickwell input filter (debounce, button remaps, lighting effects)
PartOf=graphical-session.target

[Service]
Environment=PYTHONPATH={pkg_parent}
ExecStart={hostcmd.self_command("--filter")}
Restart=on-failure
RestartSec=2

[Install]
WantedBy=graphical-session.target
""")
    sc = ["systemctl", "--user"]
    subprocess.run(sc + ["daemon-reload"], capture_output=True)
    if service_needed(state, light):
        subprocess.run(sc + ["enable", UNIT], capture_output=True)
        subprocess.run(sc + ["restart", UNIT], capture_output=True)
    else:
        subprocess.run(sc + ["disable", "--now", UNIT], capture_output=True)


def session_env():
    """Commands started from a user service may lack the desktop variables; fill in what we can."""
    env = dict(os.environ)
    run = env.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    try:
        names = os.listdir(run)
    except OSError:
        names = []
    if "WAYLAND_DISPLAY" not in env:
        w = sorted(n for n in names if n.startswith("wayland-") and not n.endswith(".lock"))
        if w:
            env["WAYLAND_DISPLAY"] = w[0]
    if "HYPRLAND_INSTANCE_SIGNATURE" not in env:
        try:
            sigs = sorted(os.scandir(os.path.join(run, "hypr")), key=lambda d: d.stat().st_mtime, reverse=True)
            if sigs:
                env["HYPRLAND_INSTANCE_SIGNATURE"] = sigs[0].name
        except OSError:
            pass
    env.setdefault("DISPLAY", ":0")
    return env


class Output:
    """The virtual mouse, shared by the event loop and macro threads."""

    def __init__(self, dev, extra_keys=()):
        import evdev
        from evdev import ecodes as e
        caps = {k: v for k, v in dev.capabilities(absinfo=True).items() if k not in (e.EV_SYN, e.EV_FF)}
        if extra_keys:
            caps[e.EV_KEY] = sorted(set(caps.get(e.EV_KEY, [])) | set(extra_keys))
        i = dev.info
        self.ui = evdev.UInput(caps, name=dev.name, vendor=i.vendor, product=i.product, version=i.version,
                               bustype=i.bustype, phys=PHYS)   # same name: per-mouse desktop settings still match
        self.lock = threading.Lock()

    def write(self, t, c, v):
        with self.lock:
            self.ui.write(t, c, v)

    def syn(self):
        with self.lock:
            self.ui.syn()

    def play(self, events):
        from evdev import ecodes as e

        def go():
            for ev in events:
                if ev[0] == "sleep":
                    time.sleep(ev[1])
                else:
                    with self.lock:
                        self.ui.write(e.EV_KEY, ev[0], ev[1])
                        self.ui.syn()
        threading.Thread(target=go, daemon=True).start()

    def close(self):
        self.ui.close()


class Lane:
    """One grabbed mouse: debounce, then remap."""

    def __init__(self, dev, ms, rm, cl=0):
        self.dev = dev
        self.lock = Lockout(ms) if ms > 0 else None
        self.clicklock = ClickLock(cl)
        self.remap = remap.Remapper(rm)
        self.out = Output(dev, remap.needed_keys(rm))

    def button(self, code, value, now):
        if self.lock is not None and value in (0, 1):
            v = self.lock.feed(code, value, now)
            if v is None:
                return
            value = v
        self.after_debounce(code, value)

    def after_debounce(self, code, value):
        from evdev import ecodes as e
        if code == e.BTN_LEFT:
            value = self.clicklock.feed(value, time.monotonic())
            if value is None:
                return
        self.do(self.remap.handle(code, value))

    def release_stuck(self):
        from evdev import ecodes as e
        if self.clicklock.locked or self.clicklock.releasing:   # never leave the left button down
            try:
                self.out.write(e.EV_KEY, e.BTN_LEFT, 0)
                self.out.syn()
            except OSError:
                pass

    def do(self, ops):
        from evdev import ecodes as e
        for op in ops:
            if op[0] == "emit":
                self.out.write(e.EV_KEY, op[1], op[2])
            elif op[0] == "macro":
                self.out.play(op[1])
            elif op[0] == "command":
                try:
                    subprocess.Popen(["/bin/sh", "-c", op[1]], stdin=subprocess.DEVNULL,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                     start_new_session=True, cwd=os.path.expanduser("~"), env=session_env())
                except OSError as ex:
                    print(f"clickwell-filter: command failed: {ex}")

    def expire(self, now):
        if self.lock is None:
            return
        from evdev import ecodes as e
        late = self.lock.expire(now)
        for code, v in late:
            self.after_debounce(code, v)
        if late:
            self.out.syn()

    def deadline(self):
        return self.lock.next_deadline() if self.lock else None


def open_lanes(state, skip_phys=(PHYS, "py-evdev-uinput"), only_phys=None):
    import evdev
    from evdev import ecodes as e
    lanes = []
    for path in evdev.list_devices():
        try:
            d = evdev.InputDevice(path)
        except OSError:
            continue
        if not d.phys or d.phys in skip_phys or (only_phys and not d.phys.startswith(only_phys)):
            d.close()
            continue
        caps = d.capabilities()
        if e.EV_REL not in caps or e.BTN_LEFT not in caps.get(e.EV_KEY, []):
            d.close()
            continue
        ms, rm = config_for(state, d.name, d.phys)
        cl = click_lock_for(state, d.name, d.phys)
        if not ms and not rm and not cl:
            d.close()
            continue
        lane = Lane(d, ms, rm, cl)
        try:
            d.grab()
        except OSError as ex:
            print(f"clickwell-filter: can't take over {d.name}: {ex}")
            lane.out.close()
            continue
        lanes.append(lane)
        print(f"clickwell-filter: {d.name} -> debounce {ms} ms, {len(lane.remap.map)} remapped button(s)")
    return lanes


def serve(lanes, stop=None):
    """Event loop until a device goes away (returns True) or stop is set (returns False)."""
    from evdev import ecodes as e
    by_fd = {ln.dev.fd: ln for ln in lanes}
    try:
        while not (stop and stop.is_set()):
            now = time.monotonic()
            dl = [x for x in (ln.deadline() for ln in lanes) if x]
            timeout = max(0.0, min(dl) - now) if dl else None
            if stop is not None:
                timeout = 0.2 if timeout is None else min(timeout, 0.2)
            r, _, _ = select.select(list(by_fd), [], [], timeout)
            now = time.monotonic()
            for fd in r:
                ln = by_fd[fd]
                try:
                    events = list(ln.dev.read())
                except OSError:          # unplugged
                    return True
                for ev in events:
                    if ev.type == e.EV_KEY and ev.code in BUTTONS:
                        ln.button(ev.code, ev.value, now)
                    else:
                        ln.out.write(ev.type, ev.code, ev.value)
            for ln in lanes:
                ln.expire(now)
        return False
    finally:
        for ln in lanes:
            ln.release_stuck()
            try:
                ln.dev.ungrab()
            except OSError:
                pass
            ln.out.close()
            ln.dev.close()


def main():
    from . import effects
    state = backends.load_state()
    light = effects.load_light()
    fx = None
    if effects.soft_wanted(light) and effects.LIGHT_FILE.exists():
        from . import hyperx
        if hyperx.find_device():
            fx = effects.SoftEffect(light).start()
            print(f"clickwell-filter: HyperX software effect '{light['soft_effect']}' (<= {effects.MAX_FPS} fps)")

    def term(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, term)
    signal.signal(signal.SIGHUP, term)
    try:
        if not wanted(state):
            if not fx:
                print("clickwell-filter: nothing to do")
                return 0
            while True:
                time.sleep(3600)
        while True:            # re-scan after an unplug; wait quietly while the mouse is away
            lanes = open_lanes(state)
            if not lanes or not serve(lanes):
                time.sleep(3)
    finally:
        if fx:
            fx.stop(restore=True)       # back to the saved static colour


if __name__ == "__main__":
    sys.exit(main())
