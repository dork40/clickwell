"""Minimal pure-Python client for the OpenRGB SDK server (TCP, default port 6742).

Only what Clickwell needs: list controllers, pick a mode, set colours. Protocol
reference: https://gitlab.com/OpenRGB/OpenRGB/-/wikis/OpenRGB-SDK-Documentation
We speak protocol version 3 (OpenRGB 0.6+) — every newer server still accepts it.
"""
import os
import shutil
import socket
import struct
import subprocess
import time

from .base import Device

HOST, PORT = "127.0.0.1", 6742
PROTOCOL = 3
MAGIC = b"ORGB"

REQUEST_CONTROLLER_COUNT = 0
REQUEST_CONTROLLER_DATA = 1
REQUEST_PROTOCOL_VERSION = 40
SET_CLIENT_NAME = 50
UPDATELEDS = 1050
SETCUSTOMMODE = 1100
UPDATEMODE = 1101
SAVEMODE = 1102

TYPE_MOUSE = 6
FLAG_HAS_BRIGHTNESS = 1 << 4
FLAG_PER_LED = 1 << 5
FLAG_MODE_COLOR = 1 << 6
FLAG_MANUAL_SAVE = 1 << 8
COLOR_NONE, COLOR_PER_LED, COLOR_MODE_SPECIFIC, COLOR_RANDOM = range(4)


# ---------------------------------------------------------------- encoding
def header(dev, pid, size):
    return MAGIC + struct.pack("<III", dev, pid, size)


def packet(dev, pid, data=b""):
    return header(dev, pid, len(data)) + data


def parse_header(b):
    if len(b) != 16 or b[:4] != MAGIC:
        raise ValueError("not an OpenRGB packet")
    return struct.unpack("<III", b[4:])


def color(rgb):
    r, g, b = rgb
    return struct.pack("<BBBx", r, g, b)


def pack_string(s):
    raw = s.encode() + b"\0"
    return struct.pack("<H", len(raw)) + raw


class Reader:
    def __init__(self, data):
        self.d, self.i = data, 0

    def take(self, fmt):
        v = struct.unpack_from("<" + fmt, self.d, self.i)
        self.i += struct.calcsize("<" + fmt)
        return v if len(v) > 1 else v[0]

    def string(self):
        n = self.take("H")
        s = self.d[self.i:self.i + n].split(b"\0", 1)[0].decode(errors="replace")
        self.i += n
        return s

    def colors(self):
        n = self.take("H")
        out = [tuple(self.d[self.i + 4 * k:self.i + 4 * k + 3]) for k in range(n)]
        self.i += 4 * n
        return out


MODE_FIELDS = ("value", "flags", "speed_min", "speed_max", "brightness_min", "brightness_max",
               "colors_min", "colors_max", "speed", "brightness", "direction", "color_mode")


def parse_mode(r):
    m = {"name": r.string()}
    m.update(zip(MODE_FIELDS[:1], (r.take("i"),)))
    for f in MODE_FIELDS[1:]:
        m[f] = r.take("I")
    m["colors"] = r.colors()
    return m


def pack_mode(m):
    out = pack_string(m["name"]) + struct.pack("<i", m["value"])
    out += struct.pack("<11I", *(m[f] for f in MODE_FIELDS[1:]))
    out += struct.pack("<H", len(m["colors"])) + b"".join(color(c) for c in m["colors"])
    return out


def parse_controller(data):
    """Decode a REQUEST_CONTROLLER_DATA reply (protocol 3)."""
    r = Reader(data)
    r.take("I")                                     # total size
    c = {"type": r.take("i")}
    for f in ("name", "vendor", "description", "version", "serial", "location"):
        c[f] = r.string()
    n_modes = r.take("H")
    c["active_mode"] = r.take("i")
    c["modes"] = [parse_mode(r) for _ in range(n_modes)]
    zones = []
    for _ in range(r.take("H")):
        z = {"name": r.string(), "type": r.take("i")}
        z["leds_min"], z["leds_max"], z["leds_count"] = r.take("III")
        mlen = r.take("H")
        if mlen:
            r.i += mlen                             # matrix map: not needed
        zones.append(z)
    c["zones"] = zones
    c["leds"] = []
    for _ in range(r.take("H")):
        c["leds"].append(r.string())
        r.take("I")
    c["colors"] = r.colors()
    return c


def mode_packet(idx, m):
    body = struct.pack("<i", idx) + pack_mode(m)
    return struct.pack("<I", len(body) + 4) + body


def leds_packet(colors):
    body = struct.pack("<H", len(colors)) + b"".join(color(c) for c in colors)
    return struct.pack("<I", len(body) + 4) + body


# ---------------------------------------------------------------- client
class Client:
    def __init__(self, host=HOST, port=PORT, timeout=3, name="Clickwell"):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.send(0, SET_CLIENT_NAME, name.encode() + b"\0")
        self.send(0, REQUEST_PROTOCOL_VERSION, struct.pack("<I", PROTOCOL))
        _, pid, data = self.recv()
        self.protocol = min(PROTOCOL, struct.unpack("<I", data)[0]) if pid == REQUEST_PROTOCOL_VERSION else 0
        if self.protocol < 3:
            self.close()
            raise OSError("OpenRGB is too old (needs 0.6 or newer)")

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass

    def send(self, dev, pid, data=b""):
        self.sock.sendall(packet(dev, pid, data))

    def _exact(self, n):
        buf = b""
        while len(buf) < n:
            chunk = self.sock.recv(n - len(buf))
            if not chunk:
                raise OSError("OpenRGB closed the connection")
            buf += chunk
        return buf

    def recv(self, want=None):
        while True:
            dev, pid, size = parse_header(self._exact(16))
            data = self._exact(size)
            if want is None or pid == want:   # skip notifications (device list updated, …)
                return dev, pid, data

    def count(self):
        self.send(0, REQUEST_CONTROLLER_COUNT)
        return struct.unpack("<I", self.recv(REQUEST_CONTROLLER_COUNT)[2])[0]

    def controller(self, i):
        self.send(i, REQUEST_CONTROLLER_DATA, struct.pack("<I", self.protocol))
        return parse_controller(self.recv(REQUEST_CONTROLLER_DATA)[2])

    def controllers(self):
        return [self.controller(i) for i in range(self.count())]

    def update_mode(self, i, idx, m, save=False):
        self.send(i, SAVEMODE if save else UPDATEMODE, mode_packet(idx, m))

    def update_leds(self, i, colors):
        self.send(i, UPDATELEDS, leds_packet(colors))


# ---------------------------------------------------------------- server lifecycle
_server = None   # Popen we started, if any


def installed():
    return shutil.which("openrgb") is not None


def connect(timeout=3):
    try:
        return Client(timeout=timeout)
    except OSError:
        return None


def ensure_server(wait=20):
    """Return a connected Client, starting a headless OpenRGB server if none is running."""
    global _server
    c = connect()
    if c or not installed():
        return c
    if _server is None or _server.poll() is not None:
        _server = subprocess.Popen(["openrgb", "--server", "--noautoconnect"], stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                   start_new_session=True)
    end = time.monotonic() + wait
    while time.monotonic() < end and _server.poll() is None:
        time.sleep(0.5)
        c = connect()
        if c:
            # the server answers before detection finishes: wait until the count settles
            last, stable = -1, 0
            while time.monotonic() < end and stable < 3:
                n = c.count()
                stable = stable + 1 if n == last else 0
                last = n
                time.sleep(0.5)
            return c
    return None


def stop_server():
    """Stop the server only if Clickwell started it."""
    global _server
    if _server and _server.poll() is None:
        _server.terminate()
        try:
            _server.wait(5)
        except subprocess.TimeoutExpired:
            _server.kill()
    _server = None


# ---------------------------------------------------------------- provider
OFF_NAMES = ("off",)
STATIC_NAMES = ("static", "direct", "custom", "solid")


class OpenRGBMouse(Device):
    provider = "OpenRGB"

    def __init__(self, client, index, ctl):
        self.client, self.index, self.ctl = client, index, ctl
        self.name = ctl["name"]
        self.id = f"openrgb:{ctl['name']}:{ctl['serial']}"   # location (hidraw path) changes on replug
        self.caps = {"lighting"}
        modes = [m["name"] for m in ctl["modes"]]
        self.effects = [m for m in modes if m.lower() not in OFF_NAMES]
        if len(self.effects) > 1:
            self.caps.add("effects")

    def _mode(self, name):
        for i, m in enumerate(self.ctl["modes"]):
            if m["name"].lower() == name.lower():
                return i, dict(m)
        return None, None

    def default_effect(self):
        for want in STATIC_NAMES:
            i, _ = self._mode(want)
            if i is not None:
                return self.ctl["modes"][i]["name"]
        return self.effects[0] if self.effects else ""

    def set_light(self, rgb, brightness=100, effect=None, on=True, save=False):
        effect = effect or self.default_effect()
        idx, m = self._mode("off") if not on else self._mode(effect)
        if idx is None and not on:                  # no Off mode: black in a static mode
            idx, m = self._mode(self.default_effect())
            rgb, on = (0, 0, 0), True
        if idx is None:
            raise OSError(f"{self.name} has no '{effect}' mode")
        scaled = tuple(round(v * brightness / 100) for v in rgb)
        if m["flags"] & FLAG_HAS_BRIGHTNESS:
            lo, hi = m["brightness_min"], m["brightness_max"]
            m["brightness"] = round(lo + (hi - lo) * brightness / 100)
            scaled = rgb
        if m["color_mode"] == COLOR_MODE_SPECIFIC and m["colors"]:
            m["colors"] = [scaled] * len(m["colors"])
        self.client.update_mode(self.index, idx, m, save=save and bool(m["flags"] & FLAG_MANUAL_SAVE))
        if m["color_mode"] == COLOR_PER_LED and self.ctl["leds"]:
            self.client.update_leds(self.index, [scaled] * len(self.ctl["leds"]))


def probe(names_taken=()):
    """OpenRGB mice. Returns (devices, hint) — hint explains why there are none, if useful."""
    if not installed() and not connect(1):
        return [], "Install OpenRGB to control the lighting of hundreds more mice."
    c = ensure_server()
    if not c:
        return [], "OpenRGB is installed but its server didn't start."
    out = []
    for i, ctl in enumerate(c.controllers()):
        if ctl["type"] == TYPE_MOUSE:
            out.append(OpenRGBMouse(c, i, ctl))
    return out, None


if __name__ == "__main__":       # python3 -m clickwell.devices.openrgb  — read-only listing
    c = ensure_server()
    if not c:
        raise SystemExit("no OpenRGB server")
    for i, ctl in enumerate(c.controllers()):
        print(i, ctl["type"], ctl["name"], "|", ctl["vendor"], "| modes:",
              ", ".join(m["name"] for m in ctl["modes"]), "| leds:", len(ctl["leds"]))
    c.close()
    if os.environ.get("CW_KEEP") != "1":
        stop_server()
