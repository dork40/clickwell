# HyperX Pulsefire Haste lighting protocol

Device: HyperX Pulsefire Haste, USB `03f0:0f8f` (wired, firmware bcdDevice 11.06).
Decoded from usbmon captures of HyperX NGENUITY (Legacy) driving the mouse in a
Windows VM with the device passed through. Only packets NGENUITY was seen sending
are used by Clickwell.

## Transport

* Four HID interfaces. Interface 3 is the lighting/config interface. It only has
  an interrupt-OUT endpoint (0x04), so Linux `usbhid` refuses to bind it
  ("couldn't find an input interrupt endpoint") and there is **no hidraw node** for it.
  That is why feature-report requests on the other hidraw nodes fail and why
  OpenRGB (which looks for interface 3) does not find the mouse.
* Every command is a **control transfer**: `bmRequestType=0x21` (class, interface, OUT),
  `bRequest=0x09` (SET_REPORT), `wValue=0x0300` (Feature, report ID 0),
  `wIndex=3`, `wLength=64`. The 64 data bytes have no report-ID prefix.
* Clickwell sends these with the usbfs `USBDEVFS_CONTROL` ioctl on
  `/dev/bus/usb/BBB/DDD`; the kernel claims interface 3 for the call automatically.
  The udev rule `data/70-clickwell-hyperx.rules` (`TAG+="uaccess"`) gives the
  logged-in user access.

## Direct colour (what Clickwell uses)

One lighting frame is three packets (zero-padded to 64 bytes):

| # | bytes 0..8 | meaning |
|---|------------|---------|
| 1 | `04 f2 00 00 00 00 00 00 02` | enter direct mode |
| 2 | `81 RR GG BB 00 00 00 00 02` | colour |
| 3 | `00 ...`                     | all zeros (sent by NGENUITY after each colour) |

Examples seen: red `81ff0000…02`, green `8132ff00…02`, blue `810068ff…02`,
white `81ffffff…02`, off `81000000…02`.

NGENUITY re-sends the frame about 15 times per second (it renders its effects
on the host). For a static colour one frame is enough; Clickwell sends a frame
only when you change something, so no background process talks to the mouse.
After a replug the mouse shows the effect stored in its memory again.

## Other traffic seen (not used by Clickwell)

* Settings write, e.g. on brightness change: `04 66 … 01`, `04 67 … 01`, then
  `03 00… [12]=brightness (0x77 at 50 %, 0xfc at 100 %) …` ending in `aa 55`,
  then `04 02 … aa 55`. Bytes 12..48 also carry DPI/other settings, so
  Clickwell applies brightness by scaling the RGB values instead.
* "Save to Mouse": `04 56`, `04 57`, a `00…aa55` settings block, `04 55`, `04 53 … b4`
  followed by a stream of `80 RR GG BB` effect frames, then `04 23`, `08 …`, `04 21`,
  `04 25 … 07`. Not needed for live colour.
* GET_REPORT (`0xa1`) on interface 3 is used by NGENUITY after some `04 xx` requests.
