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
  `/dev/bus/usb/BBB/DDD`; interface 3 is claimed
  for each sequence and released after it (no driver is detached; a second program gets
  EBUSY and waits, so a frame never lands inside a save).
  The udev rule `data/70-clickwell-hyperx.rules` (`TAG+="uaccess"`) gives the
  logged-in user access.

## Direct colour (only for moving effects and profile colours)

One lighting frame is three packets (zero-padded to 64 bytes):

| # | bytes 0..8 | meaning |
|---|------------|---------|
| 1 | `04 f2 00 00 00 00 00 00 02` | enter direct mode |
| 2 | `81 RR GG BB 00 00 00 00 02` | colour |
| 3 | `00 ...`                     | all zeros (sent by NGENUITY after each colour) |

Examples seen: red `81ff0000…02`, green `8132ff00…02`, blue `810068ff…02`,
white `81ffffff…02`, off `81000000…02`.

NGENUITY re-sends the frame about 15 times per second, and OpenRGB's driver for
this mouse notes it falls back to its stored effect a few seconds after the last
frame.

### A frame slows the pointer down for two seconds

**Measured** on a real mouse on 2026-12-23, by listening to its input device while its owner picked
colours (`tests/live/mouse_lag.py` has the method). One frame was sent for each colour, nothing was
stored. After each of the 4 frames the mouse went on sending reports at nearly its full rate (600 to
1000 a second), but with only 1.1 to 1.9 counts in each. 1.8 to 2.0 s after the choice that jumped to
5 to 11 counts within 0.1 s. The number of reports alone looks healthy, which is why earlier
measurements here missed it.

**Not known:** why (a lower sensitivity while the direct mode lasts would fit), whether several frames in
a row make it longer, and whether a save without any frame does the same afterwards. The recording has
no save in it.

**Confirmed by the owner** on the same mouse the same evening, with the version that sends no frames: picking
a colour no longer slows the pointer down; the colour "takes a little while, which is fine". That is what
he felt, not a recording, so small effects of a save on the counts per report remain unmeasured.

So Clickwell sends **no frame for a still colour**: not when it is picked, not again later, and not
around the save. Until 2026-12-23 it did all three. A software effect (8 frames a second) and a
profile's own colour (one a second) can't do without frames. They are sent only while the mouse has
been untouched for a second, and whoever picks it up within two seconds of the last one gets the
slow pointer. The window says so next to the effects.

## Save to mouse (what makes it stick)

Replayed packet for packet from NGENUITY, except the settings block in step 2 (below).
Two captured saves (blue, white) differ only in the colour bytes and the brightness byte
of the settings block.

1. `04 56 … [8]=01`, GET, GET (the second GET returns the stored settings block)
2. `04 57 … 01`, GET, settings block `00… [12]=fc … aa 55`, `04 02 … aa 55`, GET
3. `04 55 … 01`, GET, `00… [12]=01 … aa 55`, `04 02 … aa 55`, GET
4. `04 53 … [8]=b4`, GET, then 60 × (`80 RR GG BB`, 32 zero bytes + `80 RR GG BB`, zeros) = 0xb4 packets
5. `04 02 … aa 55`, GET (the reply carries a checksum of the uploaded effect:
   `0402 0001 98a2 01…` for white, `88b3 00…` for red)
6. `04 23 … 01`, GET, `08 … 00 23 00 78 aa 55`, `04 21 … 01`, GET, zeros,
   `00 … aa 55`, `04 02 … aa 55`, GET, `04 25 … 07`, GET

Every GET is `bmRequestType=0xa1`, `GET_REPORT`, `wValue=0x0300`, `wIndex=3`, 64 bytes.
The mouse echoes each `04 xx` command with status byte `[3]=01`.

Verified on the real mouse: Clickwell's save gets byte-identical replies to
NGENUITY's for the same colour, and the effect checksum changes with the colour.

What the light does during a save has not been watched on purpose. The owner of a mouse saw "a
different shade" between two colours when a save ran without frames around it (**reported**). A likely
reason is the effect being replaced frame by frame in step 4 (**assumed**). For a while one direct frame
was sent right before step 1 and one right after step 6 to hide that; he then saw the light turn bright,
dim and bright again (**reported**; that the frames caused it is **assumed**). Now the save is sent alone.

### The settings block (steps 1 and 2)

Step 2 replaces **all** of the mouse's settings, not only the light's. NGENUITY sends the
settings of its own profile there. The Python version, and the Rust one up to 2026-12-22,
sent that captured block to every mouse. Now the block that step 1 reads is written back,
with only the brightness byte set to `fc`. That is a deliberate difference from Python.

A mouse read on 2026-12-22, after such saves (zeros left out, offsets in the 64 bytes):

`[12]=fc [17]=0f [20]=04 [22]=08 [24]=11 [26]=23 [32]=ff [38]=ff [40]=ff [41]=ff [45]=ff [62]=aa [63]=55`

* `[12]` brightness: seen changing in captures.
* `[17]` as a mask of the DPI levels that are on, `[20] [22] [24] [26]` as the levels (400, 800,
  1600, 3200) and `[32..]` as their colours: a **guess** from the numbers, never tested.
* Which level is active is not visibly in the block. Whether a save changes it is unknown.

Before anything is written, the block must be 64 bytes, start with 12 zeros, end in `aa 55`, have
1 to 5 levels on and a value for each. Otherwise the sequence ends after step 1, which only reads:
nothing is stored and the colour stays noted as unsaved. Leaving step 2 out instead has
never been seen from NGENUITY, so it isn't done.

Cost, measured on the real mouse: a transfer takes about 2 ms, 5 ms during a save. So a save takes 0.6 to
1.4 s, spread evenly over its 208 transfers: there is no single slow step to leave out. The pointer
was **reported** to stop during it. So a colour is saved once and nothing is sent afterwards:

* picked by hand, or the light switched off or on: when the choice hasn't changed for 0.7 s, in the first
  pause of 0.25 s, and 2 s after the choice at the latest;
* not picked by hand (the power profile's colour, one left over from a crash): when nobody has touched the
  mouse for 20 s.

## Other traffic seen (not used by Clickwell)

* Settings write, e.g. on brightness change: `04 66 … 01`, `04 67 … 01`, then
  `03 00… [12]=brightness (0x77 at 50 %, 0xfc at 100 %) …` ending in `aa 55`,
  then `04 02 … aa 55`. Bytes 12..48 also carry DPI/other settings, so
  Clickwell applies brightness by scaling the RGB values instead.
* GET_REPORT (`0xa1`) on interface 3 is used by NGENUITY after some `04 xx` requests.
