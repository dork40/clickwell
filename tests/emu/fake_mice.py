#!/usr/bin/env python3
"""Emulated mice on /dev/uhid for testing Clickwell's libratbag and OpenRGB paths without the hardware.

    sudo python3 tests/emu/fake_mice.py logitech-g-pro     # HID++ 2.0 mouse for ratbagd
    sudo python3 tests/emu/fake_mice.py glorious-model-o-w # Sinowealth (cable) mouse for OpenRGB

Needs root (/dev/uhid). Prints one JSON line per command received and writes the current
emulated state to --state FILE so a test can check that a change really reached the "mouse".
Only vendor-defined collections are exposed (no pointer/keyboard collection), so the
fake devices never create input devices and can't move the pointer or disturb real mice.
Stop with Ctrl+C / SIGTERM; the device disappears when the process exits.
"""
import argparse
import json
import os
import signal
import struct
import sys

UHID_DESTROY, UHID_START, UHID_STOP, UHID_OPEN, UHID_CLOSE, UHID_OUTPUT = 1, 2, 3, 4, 5, 6
UHID_GET_REPORT, UHID_GET_REPORT_REPLY, UHID_CREATE2, UHID_INPUT2 = 9, 10, 11, 12
UHID_SET_REPORT, UHID_SET_REPORT_REPLY = 13, 14
EVENT_SIZE = 4 + 128 + 64 + 64 + 2 + 2 + 4 * 4 + 4096   # struct uhid_event (packed), CREATE2 is largest
BUS_USB = 0x03


class UHid:
    def __init__(self, name, vid, pid, rdesc):
        self.fd = os.open("/dev/uhid", os.O_RDWR)
        ev = struct.pack("<I128s64s64sHHIIII", UHID_CREATE2, name.encode(), b"clickwell-emu", b"",
                         len(rdesc), BUS_USB, vid, pid, 0x0100, 0) + bytes(rdesc)
        self.write(ev)

    def write(self, ev):
        os.write(self.fd, ev.ljust(EVENT_SIZE, b"\0"))

    def read(self):
        ev = os.read(self.fd, EVENT_SIZE)
        return struct.unpack_from("<I", ev)[0], ev[4:]

    def input(self, data):
        self.write(struct.pack("<IH", UHID_INPUT2, len(data)) + bytes(data))

    def get_reply(self, rid, data, err=0):
        self.write(struct.pack("<IIHH", UHID_GET_REPORT_REPLY, rid, err, len(data)) + bytes(data))

    def set_reply(self, rid, err=0):
        self.write(struct.pack("<IIH", UHID_SET_REPORT_REPLY, rid, err))

    def destroy(self):
        try:
            self.write(struct.pack("<I", UHID_DESTROY))
        finally:
            os.close(self.fd)


def vendor_collection(page, usage, report_id, count, feature=False, inout=True):
    d = [0x06, page & 0xff, page >> 8, 0x09, usage, 0xa1, 0x01]
    if report_id is not None:
        d += [0x85, report_id]
    d += [0x75, 0x08, 0x95, count, 0x15, 0x00, 0x26, 0xff, 0x00]
    if inout:
        d += [0x09, usage, 0x81, 0x00, 0x09, usage, 0x91, 0x00]
    if feature:
        d += [0x09, usage, 0xb1, 0x00]
    return d + [0xc0]


class Emu:
    name = vid = pid = None
    rdesc = []

    def __init__(self, state_file):
        self.state_file = state_file
        self.state = {}

    def log(self, **kw):
        print(json.dumps(kw), flush=True)

    def save(self):
        if self.state_file:
            tmp = self.state_file + ".tmp"
            with open(tmp, "w") as f:
                json.dump(self.state, f)
            os.chmod(tmp, 0o644)
            os.replace(tmp, self.state_file)

    def on_output(self, data):
        pass

    def on_set(self, rnum, data):
        return 0

    def on_get(self, rnum):
        return b""


# ---------------------------------------------------------------- Logitech HID++ 2.0
class HIDPPMouse(Emu):
    """Answers the HID++ 2.0 features libratbag's hidpp20 driver reads without onboard profiles:
    root, feature set, adjustable DPI (0x2201), report rate (0x8060), LED software control (0x1300)."""
    name = "Logitech Gaming Mouse G Pro (clickwell-emu)"
    vid, pid = 0x046d, 0xc085
    rdesc = vendor_collection(0xff00, 0x01, 0x10, 6) + vendor_collection(0xff00, 0x02, 0x11, 19)
    FEATURES = [0x0000, 0x0001, 0x2201, 0x8060, 0x1300]
    DPIS = [100, 0xe000 + 50, 16000]     # range 100-16000 in steps of 50, like the real HERO sensor

    def __init__(self, state_file):
        super().__init__(state_file)
        self.state = {"dpi": 800, "rate_ms": 1, "led_mode": 0x02, "led_brightness": 100}
        self.save()

    def reply(self, req, params, long=False):
        out = bytearray(20 if long or req[0] == 0x11 else 7)
        out[0] = 0x11 if len(out) == 20 else 0x10
        out[1:4] = req[1:4]
        out[4:4 + len(params)] = bytes(params)
        self.dev.input(out)

    def error(self, req, code):
        self.dev.input(bytes([0x10, req[1], 0x8f, req[2], req[3], code, 0]))

    def on_output(self, data):
        if not data or data[0] not in (0x10, 0x11) or len(data) < 7:
            return
        feat_idx, fn, p = data[2], data[3] >> 4, data[4:]
        if feat_idx >= len(self.FEATURES):
            return self.error(data, 0x06)       # invalid feature index
        feat = self.FEATURES[feat_idx]
        self.log(hidpp=f"0x{feat:04x}", fn=fn, params=bytes(p[:9]).hex())
        if feat == 0x0000:
            if fn == 0:
                want = (p[0] << 8) | p[1]
                self.reply(data, [self.FEATURES.index(want) if want in self.FEATURES else 0, 0, 0])
            elif fn == 1:
                self.reply(data, [4, 2, p[2]])
        elif feat == 0x0001:
            if fn == 0:
                self.reply(data, [len(self.FEATURES) - 1])
            elif fn == 1:
                f = self.FEATURES[p[0]] if p[0] < len(self.FEATURES) else 0
                self.reply(data, [f >> 8, f & 0xff, 0])
        elif feat == 0x2201:
            if fn == 0:
                self.reply(data, [1])
            elif fn == 1:
                lst = b"".join(struct.pack(">H", d) for d in self.DPIS)
                self.reply(data, [0] + list(lst) + [0, 0], long=True)
            elif fn == 2:
                self.reply(data, [0] + list(struct.pack(">HH", self.state["dpi"], 800)))
            elif fn == 3:
                self.state["dpi"] = struct.unpack(">H", bytes(p[1:3]))[0]
                self.save()
                self.reply(data, [0] + list(p[1:3]))
        elif feat == 0x8060:
            if fn == 0:
                self.reply(data, [0x80 | 0x08 | 0x02 | 0x01])     # 125/250/500/1000 Hz
            elif fn == 1:
                self.reply(data, [self.state["rate_ms"]])
            elif fn == 2:
                self.state["rate_ms"] = p[0]
                self.save()
                self.reply(data, [p[0]])
        elif feat == 0x1300:
            if fn == 0:
                self.reply(data, [1])                              # one LED
            elif fn == 1:
                self.reply(data, [p[0], 1, 1, 0x00, 0x83, 0])      # caps: off|on|breathing
            elif fn in (2, 3):
                self.reply(data, [1])
            elif fn == 4:
                self.reply(data, [p[0]] + list(struct.pack(">HH", self.state["led_mode"],
                                                              self.state["led_brightness"])))
            elif fn == 5:
                self.state["led_mode"] = struct.unpack(">H", bytes(p[1:3]))[0]
                self.save()
                self.reply(data, list(p[:9]), long=True)
        else:
            self.error(data, 0x07)


# ---------------------------------------------------------------- Glorious Model O Wireless (cable)
class GMOWMouse(Emu):
    """Sinowealth 'Glorious Model O Wireless' plugged in by cable (258a:2011), as OpenRGB detects it:
    usage page 0xFFFF usage 0, 64-byte feature reports without a report ID."""
    name = "Glorious Model O Wireless (clickwell-emu)"
    vid, pid = 0x258a, 0x2011
    rdesc = vendor_collection(0xffff, 0x00, None, 64, feature=True, inout=False)

    def __init__(self, state_file):
        super().__init__(state_file)
        self.state = {"writes": 0, "last": None, "color": None}
        self.save()

    def on_set(self, rnum, data):
        d = bytes(data)
        self.state["writes"] += 1
        self.state["last"] = d[:16].hex()
        # colour packets put RGB at offsets 0x0C..0x0E of the 65-byte buffer (report id byte first)
        if len(d) > 0x0e and d[0x04] >= 0x05 and any(d[0x0c:0x0f]):
            self.state["color"] = d[0x0c:0x0f].hex()
        self.save()
        self.log(set_feature=rnum, data=d[:16].hex())
        return 0

    def on_get(self, rnum):
        self.log(get_feature=rnum)
        return bytes([0] * 7 + [1, 2, 3, 4]).ljust(65, b"\0")     # firmware 1.2.3.4


class G403(HIDPPMouse):
    name, pid = "Logitech G403 (clickwell-emu)", 0xc083


class G203(HIDPPMouse):
    name, pid = "Logitech G102/G203 (clickwell-emu)", 0xc084


class GMODW(GMOWMouse):
    name, pid = "Glorious Model D Wireless (clickwell-emu)", 0x2012


MODELS = {"logitech-g-pro": HIDPPMouse, "logitech-g403": G403, "logitech-g203": G203,
          "glorious-model-o-w": GMOWMouse, "glorious-model-d-w": GMODW}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("model", choices=sorted(MODELS))
    ap.add_argument("--state", help="write emulated state JSON here")
    a = ap.parse_args()
    emu = MODELS[a.model](a.state)
    emu.dev = dev = UHid(emu.name, emu.vid, emu.pid, emu.rdesc)
    stop = lambda *_: (_ for _ in ()).throw(KeyboardInterrupt)   # noqa: E731
    signal.signal(signal.SIGTERM, stop)
    emu.log(created=emu.name, vid=f"{emu.vid:04x}", pid=f"{emu.pid:04x}")
    try:
        while True:
            t, body = dev.read()
            if t == UHID_OUTPUT:
                size = struct.unpack_from("<H", body, 4096)[0]
                emu.on_output(body[:size])
            elif t == UHID_GET_REPORT:
                rid, rnum, _rtype = struct.unpack_from("<IBB", body)
                dev.get_reply(rid, emu.on_get(rnum))
            elif t == UHID_SET_REPORT:
                rid, rnum, _rtype, size = struct.unpack_from("<IBBH", body)
                data = body[8:8 + size]
                dev.set_reply(rid, emu.on_set(rnum, data))
            elif t in (UHID_START, UHID_OPEN, UHID_CLOSE, UHID_STOP):
                emu.log(event={2: "start", 3: "stop", 4: "open", 5: "close"}[t])
    except KeyboardInterrupt:
        pass
    finally:
        dev.destroy()
        emu.log(destroyed=emu.name)


if __name__ == "__main__":
    sys.exit(main())
