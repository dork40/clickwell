# Hardware devices

Clickwell's hardware settings (lighting, DPI, polling rate, button mapping) go through
`clickwell/devices/`. Each provider returns `Device` objects (`devices/base.py`) with a `caps` set;
the UI only shows the groups a device supports.

| Module | Talks to | Caps |
|---|---|---|
| `native.py` | HyperX Pulsefire Haste over USB control transfers (`hyperx.py`) | lighting |
| `ratbag.py` | `ratbagd` over D-Bus (`org.freedesktop.ratbag1`, Gio, no extra deps) | lighting, effects, dpi, rate, buttons |
| `openrgb.py` | OpenRGB SDK server, TCP 6742, pure-Python client (protocol 3) | lighting, effects |

`devices.detect()` asks them in that order. The same mouse found by two providers is shown once,
by the earlier one (names are compared as word sets, e.g. "HyperX Pulsefire Haste" vs
"HP, Inc HyperX Pulsefire Haste"). Two mice from the same provider are never merged.

Notes:

- libratbag applies changes on `Device.Commit()`, which writes to the mouse. Clickwell commits
  after each DPI/rate/button change and 0.7 s after the last lighting change.
- ratbagd's `Resolution` property has D-Bus type `v` (it holds `u` or `(uu)`), so it must be set
  as a variant inside the variant.
- Button remapping is only offered when ratbagd reports real mappings; some drivers list buttons
  they can't remap (all `none`).
- If no OpenRGB server is listening, Clickwell starts `openrgb --server --noautoconnect` and stops
  it on exit (also on SIGTERM/SIGINT). A server you started yourself is left alone.
- OpenRGB colours are scaled by brightness unless the mode has hardware brightness.

The Rust version has one more built-in driver, `crates/core/src/devices/glorious.rs` (Glorious Model I 2 Wireless:
lighting, effects, a list of DPI levels with the report rate). Its mouse is `write_only`: it can't be read and is
sent something only after a change by hand. See [glorious-protocol.md](glorious-protocol.md).

## Testing without the hardware

`tests/vm/filter_vm.py --only glorious` tests that driver in a virtual machine against a virtual mouse with the real
one's descriptors. The rest of this section is about the Python version.

Unit tests (`tests/test_devices.py`) cover OpenRGB packet encoding/decoding (including a fake
SDK server on localhost) and the ratbag D-Bus mapping (fake bus).

`tests/emu/fake_mice.py` creates emulated mice on `/dev/uhid` (root needed). They expose only
vendor-defined HID collections, so they create no input devices and can't move the pointer.

| Model | VID:PID | Emulates | Seen by |
|---|---|---|---|
| `logitech-g-pro` | 046d:c085 | HID++ 2.0: root, feature set, 0x2201 DPI, 0x8060 report rate, 0x1300 LED | ratbagd |
| `logitech-g403` | 046d:c083 | same | ratbagd |
| `logitech-g203` | 046d:c084 | same | ratbagd |
| `glorious-model-o-w` | 258a:2011 | Sinowealth feature reports (cable mode) | OpenRGB |
| `glorious-model-d-w` | 258a:2012 | same | OpenRGB |

```sh
sudo python3 tests/emu/fake_mice.py logitech-g-pro --state /tmp/cw-emu-gpro.json &
PYTHONPATH=. python3 tests/emu/ratbag_check.py /tmp/cw-emu-gpro.json "G Pro"

sudo python3 tests/emu/fake_mice.py glorious-model-o-w --state /tmp/cw-emu-gmow.json &
# OpenRGB's udev rules match real USB devices only: give yourself the fake hidraw node
for h in /sys/class/hidraw/*; do grep -q clickwell-emu $h/device/uevent && sudo chmod 666 /dev/${h##*/}; done
PYTHONPATH=. python3 tests/emu/openrgb_check.py /tmp/cw-emu-gmow.json "Glorious Model O"
```

Last run (libratbag 0.18, OpenRGB 1.1): all three Logitech models passed DPI, polling rate,
LED off/on and read-back through ratbagd; both Glorious models were listed by OpenRGB and got
the colour (Static and Breathing) sent through Clickwell's SDK client. The Clickwell window itself
was also driven against them (polling rate combo, colour button). These are emulations written
from the protocol sources, not the real mice.
