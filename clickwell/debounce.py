"""Click debounce filter.

Some mice "chatter": one press reaches the computer as two clicks, or a held drag drops for a
moment. libinput's own debounce has a fixed timeout, so Clickwell can run this small filter on top:
it takes the mouse over (evdev grab), passes every event through a virtual copy of it (uinput),
and for buttons it accepts the first press/release straight away, then ignores further changes
of that button for N ms. When the lock-out ends, the real button state is sent if it differs,
so a button can never be left stuck.

The input filter (filter.py, run as the `clickwell-debounce` user service) uses this logic;
it reads debounce_ms / click_lock_ms per mouse from settings.json.

Optional click-lock (off by default, click_lock_ms per mouse): hold the left button for N ms and it
stays down after you let go (for long drags without holding); the next click releases it.
If it stops or crashes, the kernel releases the grab and the mouse works as normal again.
"""
import sys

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


class ClickLock:
    """Pure click-lock logic for BTN_LEFT. feed() returns the value to send, or None to swallow it."""

    def __init__(self, ms):
        self.ms = ms / 1000.0
        self.down_at = None
        self.locked = False
        self.releasing = False     # the click that ends the lock: swallow its press, send its release

    def feed(self, value, now):
        if not self.ms:
            return value
        if value == 1:
            if self.locked:
                self.locked, self.releasing = False, True
                return None
            self.down_at = now
            return 1
        if self.releasing:
            self.releasing = False
            return 0
        if self.down_at is not None and now - self.down_at >= self.ms:
            self.locked, self.down_at = True, None
            return None
        self.down_at = None
        return 0


def wanted(state):
    """True if any mouse needs the filter service (debounce or click-lock on)."""
    return any(int(s.get("debounce_ms", 0) or 0) > 0 or int(s.get("click_lock_ms", 0) or 0) > 0
               for s in state.values())


def targets():
    """device name -> (debounce ms, click-lock ms) for every mouse with the filter switched on."""
    state = backends.load_state()
    out = {}
    for name, s in state.items():
        ms = int(s.get("debounce_ms", 0) or 0)
        cl = int(s.get("click_lock_ms", 0) or 0)
        if ms > 0 or cl > 0:
            out[name] = (ms, cl)
    return out


def norm(n):
    return "".join(c if c.isalnum() else "-" for c in n.lower()).strip("-")


def main():
    """Kept for the old --debounce entry point: the filter now does debounce and remaps."""
    from . import filter as input_filter
    return input_filter.main()


if __name__ == "__main__":
    sys.exit(main())
