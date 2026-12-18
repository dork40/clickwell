#!/usr/bin/env python3
"""Drive Clickwell's OpenRGB provider against an emulated mouse and check the emulator got the colour.

    sudo python3 tests/emu/fake_mice.py glorious-model-o-w --state /tmp/cw-emu-gmow.json &
    # give your user access to the fake hidraw node (OpenRGB's udev rules only match real USB devices)
    python3 tests/emu/openrgb_check.py /tmp/cw-emu-gmow.json "Glorious Model O"
"""
import json
import sys
import time

from clickwell.devices import openrgb


def main(state_path, model):
    devs, hint = openrgb.probe()
    try:
        d = next((x for x in devs if model in x.name), None)
        if not d:
            sys.exit(f"{model} not listed by OpenRGB ({hint or [x.name for x in devs]})")
        print("found", d.name, "caps", sorted(d.caps), "effects", d.effects, "default", d.default_effect())
        ok = True
        for rgb, eff in (((255, 128, 0), None), ((0, 200, 50), "Breathing")):
            d.set_light(rgb, 100, eff)
            time.sleep(1.0)
            with open(state_path) as f:
                s = json.load(f)
            good = s["color"] == "%02x%02x%02x" % rgb
            ok &= good
            print("PASS" if good else "FAIL", eff or d.default_effect(), rgb, s)
        return 0 if ok else 1
    finally:
        openrgb.stop_server()


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:3]))
