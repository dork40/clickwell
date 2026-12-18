#!/usr/bin/env python3
"""Drive Clickwell's libratbag provider against the emulated HID++ mouse and check the emulator saw it.

    sudo python3 tests/emu/fake_mice.py logitech-g-pro --state /tmp/cw-emu-gpro.json &
    python3 tests/emu/ratbag_check.py /tmp/cw-emu-gpro.json "G Pro"
"""
import json
import sys
import time

from clickwell.devices import ratbag


def main(state_path, model="G Pro"):
    def st():
        time.sleep(0.5)
        with open(state_path) as f:
            return json.load(f)
    devs, hint = ratbag.probe()
    d = next((x for x in devs if "clickwell-emu" in x.name and model in x.name), None)
    if not d:
        sys.exit(f"emulated mouse not found via ratbagd ({hint or [x.name for x in devs]})")
    print("caps", sorted(d.caps), "dpi", d.get_dpi(), "rate", d.get_rate(), d.rate_choices(), "effects", d.effects)
    ok = True

    def check(label, cond, s):
        nonlocal ok
        ok &= cond
        print(("PASS" if cond else "FAIL"), label, s)
    d.set_dpi(1600)
    s = st()
    check("dpi 1600", s["dpi"] == 1600, s)
    d.set_rate(500)
    s = st()
    check("500 Hz", s["rate_ms"] == 2, s)
    d.set_light((255, 255, 255), 100, None, on=False, save=True)
    s = st()
    check("led off", s["led_mode"] == 0x01, s)
    d.set_light((255, 255, 255), 100, "Solid", on=True, save=True)
    s = st()
    check("led on", s["led_mode"] == 0x02, s)
    again = next(x for x in ratbag.probe()[0] if "clickwell-emu" in x.name and model in x.name)
    check("re-read via ratbagd", (again.get_dpi(), again.get_rate()) == (1600, 500), (again.get_dpi(), again.get_rate()))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:3]))
