#!/usr/bin/python3
"""A pointer and keyboard for a private, invisible KWin (tests/ui/run.sh wayland).

Reads xdotool-like commands, one per line, and answers "ok" to each. Speaks just enough of the
Wayland protocol for KWin's fake-input extension, so it needs nothing but Python. Refuses to run
on anything but the display that run.sh made.
"""
import os
import socket
import struct
import sys
import time

BUTTONS = {"1": 0x110, "2": 0x112, "3": 0x111}
WHEEL = {"4": (0, -15), "5": (0, 15), "6": (1, -15), "7": (1, 15)}
KEYS = {"Left": 105, "Right": 106, "space": 57}


class Device:
    """One connection is one input device of its own, like a mouse being plugged in."""

    def __init__(self):
        path = os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"])
        assert "cw-" in path, "only for the test's own display"
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(path)
        self.send(1, 1, struct.pack("=I", 2))                       # get_registry
        self.send(1, 0, struct.pack("=I", 3))                       # sync
        found = None
        for obj, op, body in self.events():
            if obj == 2 and op == 0:
                name, n = struct.unpack_from("=II", body)
                if body[8:8 + n - 1] == b"org_kde_kwin_fake_input":
                    found = name
            if obj == 3:
                break
        assert found is not None, "this compositor has no fake input"
        self.send(2, 0, struct.pack("=I", found) + self.text("org_kde_kwin_fake_input") + struct.pack("=II", 4, 4))
        self.send(4, 0, self.text("clickwell") + self.text("test"))
        self.next = 5
        self.sync()

    @staticmethod
    def text(t):
        b = t.encode() + b"\0"
        return struct.pack("=I", len(b)) + b + b"\0" * (-len(b) % 4)

    def send(self, obj, op, body=b""):
        self.s.sendall(struct.pack("=II", obj, (8 + len(body)) << 16 | op) + body)

    def events(self):
        buf = b""
        while True:
            more = self.s.recv(65536)
            assert more, "the display went away"
            buf += more
            while len(buf) >= 8 and len(buf) >= (size := struct.unpack_from("=I", buf, 4)[0] >> 16):
                obj, word = struct.unpack_from("=II", buf)
                body, buf = buf[8:size], buf[size:]
                assert (obj, word & 0xFFFF) != (1, 0), f"protocol error {body!r}"
                yield obj, word & 0xFFFF, body

    def sync(self):
        me, self.next = self.next, self.next + 1
        self.send(1, 0, struct.pack("=I", me))
        for obj, _, _ in self.events():
            if obj == me:
                return

    def do(self, op, form, *args):
        self.send(4, op, struct.pack("=" + form, *args))
        self.sync()


def main():
    d, other = Device(), None
    for line in sys.stdin:
        w = line.split()
        if w[0] == "mousemove":
            d.do(9, "ii", int(w[1]) * 256, int(w[2]) * 256)
        elif w[0] in ("mousedown", "mouseup"):
            d.do(2, "II", BUTTONS[w[1]], int(w[0] == "mousedown"))
        elif w[0] == "click":
            for _ in range(int(w[2]) if w[1] == "--repeat" else 1):
                if w[-1] in WHEEL:
                    axis, by = WHEEL[w[-1]]
                    d.do(3, "Ii", axis, by * 256)
                else:
                    d.do(2, "II", BUTTONS[w[-1]], 1)
                    d.do(2, "II", BUTTONS[w[-1]], 0)
                time.sleep(0.02)
        elif w[0] == "key":
            d.do(10, "II", KEYS[w[1]], 1)
            d.do(10, "II", KEYS[w[1]], 0)
        elif w[0] == "plug":
            other = Device()
            other.do(1, "ii", 0, 0)
        elif w[0] == "unplug":
            other.s.close()
        else:
            raise SystemExit(f"unknown command {line!r}")
        print("ok", flush=True)


main()
