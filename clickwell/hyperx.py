"""HyperX Pulsefire Haste (USB 03f0:0f8f) lighting.

Protocol decoded from USB captures of HyperX NGENUITY (see docs/hyperx-protocol.md):
every command is a 64-byte HID SET_REPORT(Feature, report ID 0) control transfer
to interface 3. Interface 3 has only an interrupt-OUT endpoint, so the kernel's
usbhid refuses to bind it and no hidraw node exists; we talk to it through usbfs
(/dev/bus/usb/BBB/DDD) with plain ioctls, no extra libraries.

Two ways to set a colour, both exactly as NGENUITY does it:

* direct: SETUP (04 f2), COLOR (81 R G B), zero packet. Instant, but NGENUITY keeps
  re-sending it ~15x a second, and OpenRGB's driver for this mouse documents that the
  mouse drops back to its stored effect after a few seconds without it.
* save: NGENUITY's "Save to Mouse" sequence (replayed packet for packet; only the colour
  differs between two captured saves). Writes the colour into the mouse's memory, so it
  stays with no program running and survives a replug.

Clickwell sends a direct frame while you drag (instant feedback) and saves once you stop.
"""
import ctypes
import fcntl
import os
import struct
import threading
import time

VENDOR, PRODUCT = 0x03F0, 0x0F8F
_LOCK = threading.Lock()   # never interleave a live frame with a save
INTERFACE = 3
PACKET = 64

# bmRequestType=class|interface|out, SET_REPORT, wValue=(Feature<<8)|report 0
_SET_REPORT = (0x21, 0x09, 0x0300, INTERFACE)

EFFECTS = ("solid", "off")


def _pad(head):
    b = bytes(head)
    if len(b) > PACKET:
        raise ValueError("packet too long")
    return b + bytes(PACKET - len(b))


def _byte(v, name):
    v = int(v)
    if not 0 <= v <= 255:
        raise ValueError(f"{name} out of range: {v}")
    return v


def setup_packet():
    """Enter direct mode (sent before every colour frame)."""
    return _pad([0x04, 0xF2, 0, 0, 0, 0, 0, 0, 0x02])


def color_packet(r, g, b):
    return _pad([0x81, _byte(r, "r"), _byte(g, "g"), _byte(b, "b"), 0, 0, 0, 0, 0x02])


def end_packet():
    return _pad([])


def scale(rgb, brightness):
    """Apply 0-100 % brightness to an (r, g, b) tuple."""
    brightness = max(0, min(100, int(brightness)))
    return tuple(round(_byte(c, "colour") * brightness / 100) for c in rgb)


def frame(rgb, brightness=100, effect="solid"):
    """The packet sequence for one lighting state."""
    if effect not in EFFECTS:
        raise ValueError(f"unknown effect {effect!r}")
    rgb = (0, 0, 0) if effect == "off" else scale(rgb, brightness)
    return [setup_packet(), color_packet(*rgb), end_packet()]


# NGENUITY "Save to Mouse", from two captures (blue and white) that differ only in the colour.
# Tokens: G = GET_REPORT read, A/B = colour frames, Z = zero packet, S:<hex> = literal packet.
_SAVE = (
    "S:045600000000000001 G G S:045700000000000001 G "
    "S:000000000000000000000000fc000000000f0000040008001100230000000000ff0000000000ff00ffff000000ff"
    "00000000000000000000000000000000aa55 S:0402|aa55 G S:045500000000000001 G "
    "S:00000000000000000000000001|aa55 S:0402|aa55 G S:0453000000000000b4 G "
    + "A B Z " * 60 +
    "S:0402|aa55 G S:042300000000000001 G S:0800|230078aa55 S:042100000000000001 G Z "
    "S:00|aa55 S:0402|aa55 G S:042500000000000007 G"
)


def _literal(tok):
    """'head|tail' -> head + zeros + tail (64 bytes); plain hex -> zero padded."""
    if "|" in tok:
        head, tail = (bytes.fromhex(x) for x in tok.split("|"))
        return head + bytes(PACKET - len(head) - len(tail)) + tail
    return _pad(bytes.fromhex(tok))


def save_sequence(rgb):
    """[('set', packet) | ('get', None)] that stores a solid colour in the mouse."""
    r, g, b = (_byte(c, "colour") for c in rgb)
    a = _pad([0x80, r, g, b])
    bb = bytes(32) + _pad([0x80, r, g, b])[:32]
    out = []
    for tok in _SAVE.split():
        if tok == "G":
            out.append(("get", None))
        elif tok == "A":
            out.append(("set", a))
        elif tok == "B":
            out.append(("set", bb))
        elif tok == "Z":
            out.append(("set", end_packet()))
        else:
            out.append(("set", _literal(tok[2:])))
    return out


def parse_hex(s):
    s = s.strip().lstrip("#")
    if len(s) != 6:
        raise ValueError("colour must be RRGGBB")
    return tuple(int(s[i:i + 2], 16) for i in (0, 2, 4))


# --- usbfs transport -------------------------------------------------------

class _CtrlTransfer(ctypes.Structure):
    _fields_ = [("bRequestType", ctypes.c_uint8), ("bRequest", ctypes.c_uint8),
                ("wValue", ctypes.c_uint16), ("wIndex", ctypes.c_uint16),
                ("wLength", ctypes.c_uint16), ("timeout", ctypes.c_uint32),
                ("data", ctypes.c_void_p)]


def _iowr(nr, size):  # _IOWR('U', nr, size)
    return (3 << 30) | (size << 16) | (ord("U") << 8) | nr


USBDEVFS_CONTROL = _iowr(0, ctypes.sizeof(_CtrlTransfer))


def find_device(root="/sys/bus/usb/devices"):
    """Return /dev/bus/usb path of the first supported mouse, or None."""
    try:
        names = sorted(os.listdir(root))
    except OSError:
        return None
    for n in names:
        d = os.path.join(root, n)
        try:
            with open(os.path.join(d, "idVendor")) as f:
                vid = int(f.read(), 16)
            with open(os.path.join(d, "idProduct")) as f:
                pid = int(f.read(), 16)
            if (vid, pid) != (VENDOR, PRODUCT):
                continue
            with open(os.path.join(d, "busnum")) as f:
                bus = int(f.read())
            with open(os.path.join(d, "devnum")) as f:
                dev = int(f.read())
        except (OSError, ValueError):
            continue
        return f"/dev/bus/usb/{bus:03d}/{dev:03d}"
    return None


class Mouse:
    def __init__(self, path=None):
        self.path = path or find_device()
        if not self.path:
            raise FileNotFoundError("HyperX Pulsefire Haste not connected")

    def send(self, packets):
        with _LOCK:
            self._send(packets)

    def _send(self, packets):
        fd = os.open(self.path, os.O_RDWR)
        try:
            for p in packets:
                buf = ctypes.create_string_buffer(bytes(p), len(p))
                bm, req, val, idx = _SET_REPORT
                ct = _CtrlTransfer(bm, req, val, idx, len(p), 1000,
                                   ctypes.cast(buf, ctypes.c_void_p))
                n = fcntl.ioctl(fd, USBDEVFS_CONTROL, ct)
                if n != len(p):
                    raise OSError(f"short write {n}/{len(p)}")
        finally:
            os.close(fd)

    def run(self, ops):
        """Mixed SET_REPORT / GET_REPORT sequence (the save routine reads acks between writes)."""
        with _LOCK:
            self._run(ops)

    def _run(self, ops):
        fd = os.open(self.path, os.O_RDWR)
        try:
            for kind, p in ops:
                if kind == "set":
                    buf = ctypes.create_string_buffer(bytes(p), len(p))
                    ct = _CtrlTransfer(0x21, 0x09, 0x0300, INTERFACE, len(p), 1000,
                                       ctypes.cast(buf, ctypes.c_void_p))
                else:
                    buf = ctypes.create_string_buffer(PACKET)
                    ct = _CtrlTransfer(0xA1, 0x01, 0x0300, INTERFACE, PACKET, 1000,
                                       ctypes.cast(buf, ctypes.c_void_p))
                fcntl.ioctl(fd, USBDEVFS_CONTROL, ct)
                time.sleep(0.002)
        finally:
            os.close(fd)

    def set(self, rgb, brightness=100, effect="solid"):
        self.send(frame(rgb, brightness, effect))

    def save(self, rgb, brightness=100, effect="solid"):
        """Store the colour in the mouse (stays after the app closes and after a replug)."""
        rgb = (0, 0, 0) if effect == "off" else scale(rgb, brightness)
        self.run(save_sequence(rgb))


def available():
    p = find_device()
    return bool(p) and os.access(p, os.R_OK | os.W_OK)


def main(argv=None):
    import sys
    a = list(sys.argv[1:] if argv is None else argv)
    if not a:
        print("usage: python3 -m clickwell.hyperx RRGGBB [brightness%] | off   (sets and saves to the mouse)")
        return 2
    m = Mouse()
    rgb, br = ((0, 0, 0), 100) if a[0] == "off" else (parse_hex(a[0]), int(a[1]) if len(a) > 1 else 100)
    m.set(rgb, br)
    m.save(rgb, br)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
