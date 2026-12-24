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

## Direct colour (what Clickwell uses)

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
frame. A frame takes the mouse about 6 ms, and probably more than that: in a recording on 2026-12-22
the mouse sent about 500 reports/s in the first second after several colour changes, and about 860/s
some seconds later (not after every change, and whether movement was lost is unknown). So Clickwell
sends one frame when a colour is chosen, and otherwise only while the mouse makes a pause: at most every
2.5 s until the colour can be saved, so the mouse doesn't go back to the stored one before that.
A software effect (8 frames a second) and a profile's own colour (one a second) do need frames.
They are sent only while the mouse has been untouched for a second.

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

What the light does during a save has not been seen by anybody on purpose; the owner of a mouse saw "a
different shade" between two colours when a save ran without frames around it. A likely reason is the
effect being replaced frame by frame in step 4. Clickwell therefore sends one direct frame right before
step 1 and one right after step 6, in the same claim of the interface. (NGENUITY streams frames while a
colour is being chosen, so a save after a frame is nothing new to the mouse; whether it streams during the
save wasn't written down.) That this hides the change is an **assumption**.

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

Cost, measured on the real mouse: a transfer takes about 2 ms, 5 ms during a save. So a direct frame is
about 6 ms and a save 0.6 to 1.4 s, spread evenly over its 208 transfers: there is no single slow
step to leave out. The pointer was reported to stop during it, so save only while the mouse rests.
The exception is switching the light off or on: that is saved in the first pause of 0.25 s, or after 2 s.

## Other traffic seen (not used by Clickwell)

* Settings write, e.g. on brightness change: `04 66 … 01`, `04 67 … 01`, then
  `03 00… [12]=brightness (0x77 at 50 %, 0xfc at 100 %) …` ending in `aa 55`,
  then `04 02 … aa 55`. Bytes 12..48 also carry DPI/other settings, so
  Clickwell applies brightness by scaling the RGB values instead.
* GET_REPORT (`0xa1`) on interface 3 is used by NGENUITY after some `04 xx` requests.
