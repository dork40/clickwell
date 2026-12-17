"""HyperX Pulsefire Haste (USB 03f0:0f8f) lighting.

Protocol decoded from USB captures of HyperX NGENUITY (see docs/hyperx-protocol.md):
every command is a 64-byte HID SET_REPORT(Feature, report ID 0) control transfer
to interface 3. Interface 3 has only an interrupt-OUT endpoint, so the kernel's
usbhid refuses to bind it and no hidraw node exists; we talk to it through usbfs
(/dev/bus/usb/BBB/DDD) with plain ioctls, no extra libraries.

Direct colour = three packets: SETUP (04 f2, byte 8 = 02), COLOR (81 R G B, byte 8 = 02), and
an all-zero packet, exactly as NGENUITY sends them. The colour stays until the
next command or until the mouse is replugged (then the colour saved on the mouse
comes back), so no keepalive is needed.
"""
import ctypes
import fcntl
import os
import struct

VENDOR, PRODUCT = 0x03F0, 0x0F8F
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

    def set(self, rgb, brightness=100, effect="solid"):
        self.send(frame(rgb, brightness, effect))


def available():
    p = find_device()
    return bool(p) and os.access(p, os.R_OK | os.W_OK)


def main(argv=None):
    import sys
    a = list(sys.argv[1:] if argv is None else argv)
    if not a:
        print("usage: python3 -m clickwell.hyperx RRGGBB [brightness%] | off")
        return 2
    m = Mouse()
    if a[0] == "off":
        m.set((0, 0, 0), effect="off")
    else:
        m.set(parse_hex(a[0]), int(a[1]) if len(a) > 1 else 100)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
