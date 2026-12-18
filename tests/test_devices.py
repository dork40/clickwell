"""Device layer tests: OpenRGB SDK encoding, ratbag D-Bus mapping, provider merging. No hardware."""
import socket
import struct
import threading

from clickwell import devices
from clickwell.devices import openrgb as o
from clickwell.devices import ratbag as rb
from clickwell.devices.base import Device


# ------------------------------------------------------------ OpenRGB
def mode(name, value=0, flags=0, color_mode=o.COLOR_NONE, colors=()):
    m = dict.fromkeys(o.MODE_FIELDS, 0)
    m.update(name=name, value=value, flags=flags, color_mode=color_mode, colors=list(colors),
             brightness_max=100)
    return m


def controller_blob(name="Razer Viper", ctype=o.TYPE_MOUSE, modes=(), leds=("Logo", "Wheel"), zone_matrix=False):
    s = o.pack_string
    body = struct.pack("<i", ctype)
    for f in (name, "Razer", "desc", "1.0", "SN", "HID: /dev/hidraw9"):
        body += s(f)
    body += struct.pack("<Hi", len(modes), 0) + b"".join(o.pack_mode(m) for m in modes)
    body += struct.pack("<H", 1) + s("Zone") + struct.pack("<iIII", 0, 1, 1, len(leds))
    if zone_matrix:
        mat = struct.pack("<II", 1, 2) + struct.pack("<II", 0, 1)
        body += struct.pack("<H", len(mat)) + mat
    else:
        body += struct.pack("<H", 0)
    body += struct.pack("<H", len(leds)) + b"".join(s(n) + struct.pack("<I", 0) for n in leds)
    body += struct.pack("<H", len(leds)) + b"".join(o.color((1, 2, 3)) for _ in leds)
    return struct.pack("<I", len(body) + 4) + body


def test_header_roundtrip():
    p = o.packet(7, o.UPDATELEDS, b"abc")
    assert p[:4] == b"ORGB" and len(p) == 19
    assert o.parse_header(p[:16]) == (7, o.UPDATELEDS, 3)


def test_color_is_rgb_pad():
    assert o.color((0x1a, 0x5f, 0xb4)) == b"\x1a\x5f\xb4\x00"


def test_mode_roundtrip():
    m = mode("Static", 3, o.FLAG_MODE_COLOR | o.FLAG_HAS_BRIGHTNESS, o.COLOR_MODE_SPECIFIC, [(9, 8, 7)])
    assert o.parse_mode(o.Reader(o.pack_mode(m))) == m


def test_controller_decode():
    modes = [mode("Direct", 0, o.FLAG_PER_LED, o.COLOR_PER_LED), mode("Off", 1)]
    for matrix in (False, True):
        c = o.parse_controller(controller_blob(modes=modes, zone_matrix=matrix))
        assert c["name"] == "Razer Viper" and c["type"] == o.TYPE_MOUSE
        assert [m["name"] for m in c["modes"]] == ["Direct", "Off"]
        assert c["leds"] == ["Logo", "Wheel"] and c["colors"] == [(1, 2, 3)] * 2


def test_leds_and_mode_packets():
    p = o.leds_packet([(255, 0, 0), (0, 255, 0)])
    assert struct.unpack_from("<IH", p) == (len(p), 2) and p[6:10] == b"\xff\0\0\0"
    m = mode("Static")
    p = o.mode_packet(2, m)
    assert struct.unpack_from("<Ii", p) == (len(p), 2)
    assert o.parse_mode(o.Reader(p[8:])) == m


class FakeServer:
    """Speaks just enough of the SDK on localhost to drive Client end to end."""

    def __init__(self, blobs, version=4):
        self.blobs, self.version, self.got = blobs, version, []
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(1)
        self.port = self.sock.getsockname()[1]
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        conn, _ = self.sock.accept()
        while True:
            h = conn.recv(16, socket.MSG_WAITALL)
            if len(h) < 16:
                return
            dev, pid, size = o.parse_header(h)
            data = conn.recv(size, socket.MSG_WAITALL) if size else b""
            self.got.append((dev, pid, data))
            if pid == o.REQUEST_PROTOCOL_VERSION:
                conn.sendall(o.packet(0, pid, struct.pack("<I", self.version)))
            elif pid == o.REQUEST_CONTROLLER_COUNT:
                conn.sendall(o.packet(0, 100, b""))         # an unsolicited notification first
                conn.sendall(o.packet(0, pid, struct.pack("<I", len(self.blobs))))
            elif pid == o.REQUEST_CONTROLLER_DATA:
                conn.sendall(o.packet(dev, pid, self.blobs[dev]))


def test_client_lists_and_sets_colour():
    modes = [mode("Direct", 0, o.FLAG_PER_LED, o.COLOR_PER_LED), mode("Off", 1)]
    srv = FakeServer([controller_blob("Keyboard", 5), controller_blob(modes=modes)])
    c = o.Client(port=srv.port)
    assert c.protocol == 3                               # never above what we implement
    ctls = c.controllers()
    assert [x["name"] for x in ctls] == ["Keyboard", "Razer Viper"]
    mouse = o.OpenRGBMouse(c, 1, ctls[1])
    assert mouse.caps == {"lighting"} and mouse.default_effect() == "Direct"
    mouse.set_light((200, 100, 0), 50)
    c.count()                                            # round trip so the server has read everything
    sent = {pid: (dev, data) for dev, pid, data in srv.got}
    assert sent[o.UPDATEMODE][0] == 1
    assert sent[o.UPDATELEDS][1][6:] == o.color((100, 50, 0)) * 2
    mouse.set_light((1, 2, 3), on=False)
    c.count()
    idx = struct.unpack_from("<i", [d for _, p, d in srv.got if p == o.UPDATEMODE][-1], 4)[0]
    assert idx == 1                                       # the "Off" mode
    c.close()


def test_mode_specific_colour_and_hw_brightness():
    sent = []

    class C:
        def update_mode(self, i, idx, m, save=False):
            sent.append((idx, m, save))

        def update_leds(self, *a):
            raise AssertionError("not a per-LED mode")
    ctl = o.parse_controller(controller_blob(modes=[
        mode("Breathing", 0, o.FLAG_MODE_COLOR, o.COLOR_MODE_SPECIFIC, [(0, 0, 0)]),
        mode("Static", 1, o.FLAG_MODE_COLOR | o.FLAG_HAS_BRIGHTNESS | o.FLAG_MANUAL_SAVE,
             o.COLOR_MODE_SPECIFIC, [(0, 0, 0)])]))
    m = o.OpenRGBMouse(C(), 0, ctl)
    assert "effects" in m.caps and m.default_effect() == "Static"
    m.set_light((10, 20, 30), 40, save=True)
    idx, sent_mode, save = sent[-1]
    assert idx == 1 and sent_mode["colors"] == [(10, 20, 30)] and sent_mode["brightness"] == 40 and save
    m.set_light((10, 20, 30), 50, "Breathing")
    assert sent[-1][1]["colors"] == [(5, 10, 15)] and sent[-1][2] is False


# ------------------------------------------------------------ libratbag
class FakeBus:
    def __init__(self):
        D = "/d0"
        self.props = {
            ("/org/freedesktop/ratbag1", "Manager", "Devices"): [D],
            (D, "Device", "Name"): "Logitech G Pro", (D, "Device", "Model"): "usb:046d:c08b:0",
            (D, "Device", "Profiles"): ["/p0", "/p1"],
            ("/p0", "Profile", "IsActive"): False, ("/p1", "Profile", "IsActive"): True,
            ("/p1", "Profile", "Leds"): ["/l0"], ("/l0", "Led", "Modes"): [0, 1, 2, 3],
            ("/p1", "Profile", "Resolutions"): ["/r0", "/r1"],
            ("/r0", "Resolution", "IsActive"): False, ("/r1", "Resolution", "IsActive"): True,
            ("/r1", "Resolution", "Resolution"): (1600, 1600), ("/r1", "Resolution", "Resolutions"): [400, 800, 1600],
            ("/p1", "Profile", "ReportRates"): [125, 500, 1000], ("/p1", "Profile", "ReportRate"): 1000,
            ("/p1", "Profile", "Buttons"): ["/b0", "/b1"],
            ("/b0", "Button", "Index"): 0, ("/b0", "Button", "Mapping"): (1, 1),
            ("/b1", "Button", "Index"): 1, ("/b1", "Button", "Mapping"): (3, 30),
        }
        self.sets, self.calls = [], []

    def get(self, path, iface, prop):
        return self.props.get((path, iface, prop))

    def set(self, path, iface, prop, v):
        self.sets.append((path, iface, prop, v))

    def call(self, path, iface, method):
        self.calls.append((path, method))


def fakeV(sig, val):
    return (sig, val)


def test_ratbag_capabilities_from_active_profile():
    bus = FakeBus()
    m = rb.RatbagMouse(bus, "/d0", fakeV)
    assert m.caps == {"lighting", "effects", "dpi", "rate", "buttons"}
    assert m.profile == "/p1" and m.effects == ["Solid", "Colour cycle", "Breathing"]
    assert m.get_dpi() == 1600 and m.dpi_choices() == [400, 800, 1600] and m.get_rate() == 1000
    assert m.buttons() == [(0, "button:1"), (1, "key:30")]


def test_ratbag_writes_and_commits():
    bus = FakeBus()
    m = rb.RatbagMouse(bus, "/d0", fakeV)
    m.set_dpi(800)
    assert bus.sets[-1] == ("/r1", "Resolution", "Resolution", ("v", ("(uu)", (800, 800))))
    m.set_rate(500)
    assert bus.sets[-1] == ("/p1", "Profile", "ReportRate", ("u", 500))
    m.set_button(1, "button:4")
    assert bus.sets[-1] == ("/b1", "Button", "Mapping", ("(uv)", (rb.ACTION_BUTTON, ("u", 4))))
    m.set_light((255, 0, 0), 100, "Breathing", save=True)
    assert ("/l0", "Led", "Mode", ("u", rb.LED_BREATHING)) in bus.sets
    assert ("/l0", "Led", "Color", ("(uuu)", (255, 0, 0))) in bus.sets
    m.set_light((255, 0, 0), on=False, save=True)
    assert bus.sets[-1] == ("/l0", "Led", "Mode", ("u", rb.LED_OFF))
    assert bus.calls == [("/d0", "Commit")] * 5


def test_ratbag_probe_without_daemon():
    class Dead:
        def get(self, *a):
            raise RuntimeError("org.freedesktop.DBus.Error.ServiceUnknown: no ratbagd")
    devs, hint = rb.probe(Dead())
    assert devs == [] and "libratbag" in hint
    devs, hint = rb.probe(FakeBus())
    assert len(devs) == 1 and hint is None


def test_action_labels():
    assert rb.action_label("button:4") == "Back" and rb.action_label("key:30") == "Keyboard key"
    assert rb.action_key(None) == "none" and rb.action_key((4, 0)) == "macro"


# ------------------------------------------------------------ merging
def dev(name, provider):
    d = Device()
    d.name, d.provider = name, provider
    return d


def test_same_mouse_dedupes_by_provider_order():
    assert devices.same_mouse("HyperX Pulsefire Haste", "HP, Inc HyperX Pulsefire Haste")
    assert not devices.same_mouse("Logitech G502", "Logitech G Pro Wireless")
    assert not devices.same_mouse("Glorious Model O / O- Wireless", "Glorious Model D / D- Wireless")
    assert len(devices.merge([dev("Logitech G403", "ratbag"), dev("Logitech G403", "ratbag")])) == 2
    out = devices.merge([dev("HyperX Pulsefire Haste", "native")],
                        [dev("Logitech G502 HERO", "ratbag")],
                        [dev("HyperX Pulsefire Haste", "openrgb"), dev("Logitech G502 Hero Gaming Mouse", "openrgb"),
                         dev("Razer Viper", "openrgb")])
    assert [(d.name, d.provider) for d in out] == [("HyperX Pulsefire Haste", "native"),
                                                    ("Logitech G502 HERO", "ratbag"), ("Razer Viper", "openrgb")]
