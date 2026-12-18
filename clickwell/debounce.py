"""Click debounce filter.

Some mice "chatter": one press reaches the computer as two clicks, or a held drag drops for a
moment. libinput's own debounce has a fixed timeout, so Clickwell can run this small filter on top:
it takes the mouse over (evdev grab), passes every event through a virtual copy of it (uinput),
and for buttons it accepts the first press/release straight away, then ignores further changes
of that button for N ms. When the lock-out ends, the real button state is sent if it differs,
so a button can never be left stuck.

Runs as the `clickwell-debounce` user service; reads debounce_ms per mouse from settings.json.
If it stops or crashes, the kernel releases the grab and the mouse works as normal again.
"""
import json
import select
import sys
import time

from . import backends

BUTTONS = range(0x110, 0x118)   # BTN_LEFT .. BTN_TASK


class Lockout:
    """Pure debounce logic (no devices), so it can be unit tested."""

    def __init__(self, ms):
        self.ms = ms / 1000.0
        self.sent = {}       # button -> last value sent
        self.real = {}       # button -> latest physical value
        self.until = {}      # button -> lock-out end time

    def feed(self, code, value, now):
        """Physical edge in. Returns the value to send now, or None to hold it back."""
        self.real[code] = value
        if now < self.until.get(code, 0):
            return None
        if self.sent.get(code, 0) == value:
            return None
        self.sent[code] = value
        self.until[code] = now + self.ms
        return value

    def expire(self, now):
        """Edges to send because a lock-out ended and the real state moved on."""
        out = []
        for code, end in list(self.until.items()):
            if now >= end:
                del self.until[code]
                if self.real.get(code, 0) != self.sent.get(code, 0):
                    self.sent[code] = self.real[code]
                    self.until[code] = now + self.ms
                    out.append((code, self.real[code]))
        return out

    def next_deadline(self):
        return min(self.until.values()) if self.until else None


def targets():
    """(device name, ms) for every mouse with debounce switched on."""
    state = backends.load_state()
    out = {}
    for name, s in state.items():
        ms = int(s.get("debounce_ms", 0) or 0)
        if ms > 0:
            out[name] = ms
    return out


def norm(n):
    return "".join(c if c.isalnum() else "-" for c in n.lower()).strip("-")


def main():
    want = targets()
    if not want:
        print("clickwell-debounce: nothing to do (no mouse has debounce on)")
        return 0
    while True:            # re-scan after an unplug; wait quietly while the mouse is away
        if not run_once(want):
            time.sleep(3)


def run_once(want):
    import evdev
    from evdev import ecodes as e
    live = []
    for path in evdev.list_devices():
        try:
            d = evdev.InputDevice(path)
        except OSError:
            continue
        if not d.phys or d.phys in ("clickwell-debounce", "py-evdev-uinput"):   # skip virtual devices, ours included
            continue
        caps = d.capabilities()
        if e.EV_REL not in caps or e.BTN_LEFT not in caps.get(e.EV_KEY, []):
            continue
        ms = next((v for k, v in want.items() if k != backends.ALL and (norm(k).startswith(norm(d.name))
                   or norm(d.name) == norm(k))), want.get(backends.ALL, 0))
        if backends.ALL in want and not d.phys.startswith("usb") and ms == want[backends.ALL]:
            continue             # "All mice" = external mice; leave the built-in touchpad alone
        if not ms:
            continue
        ui = evdev.UInput.from_device(d, name=d.name, phys="clickwell-debounce")   # same name, so per-mouse desktop settings still match
        d.grab()
        live.append((d, ui, Lockout(ms)))
        print(f"clickwell-debounce: {d.name} -> {ms} ms")
    if not live:
        return False

    by_fd = {d.fd: (d, ui, lk) for d, ui, lk in live}
    try:
        while True:
            now = time.monotonic()
            dl = [lk.next_deadline() for _, _, lk in live if lk.next_deadline()]
            timeout = max(0.0, min(dl) - now) if dl else None
            r, _, _ = select.select(list(by_fd), [], [], timeout)
            now = time.monotonic()
            for fd in r:
                d, ui, lk = by_fd[fd]
                try:
                    events = list(d.read())
                except OSError:          # unplugged
                    return True
                for ev in events:
                    if ev.type == e.EV_KEY and ev.code in BUTTONS and ev.value in (0, 1):
                        v = lk.feed(ev.code, ev.value, now)
                        if v is not None:
                            ui.write(e.EV_KEY, ev.code, v)
                    else:
                        ui.write(ev.type, ev.code, ev.value)
            for d, ui, lk in live:
                late = lk.expire(now)
                for code, v in late:
                    ui.write(e.EV_KEY, code, v)
                if late:
                    ui.syn()
    finally:
        for d, ui, _ in live:
            try:
                d.ungrab()
            except OSError:
                pass
            ui.close()


if __name__ == "__main__":
    sys.exit(main())
