# Glorious Model I 2 Wireless

What Clickwell sends to this mouse, where that knowledge comes from, and what only the real mouse can show.
Code: `crates/core/src/glorious.rs`. **Clickwell has not been tried on the real mouse yet**, only on a
virtual one.

## Sources

- [Krodity/glorious-i2](https://github.com/Krodity/glorious-i2) (MIT): the protocol. Its test vectors, reports
  built by the maker's own program, are in `crates/core/tests/fixtures/glorious` with their licence.
- [zeppybabe/gloriousctl-linux](https://github.com/zeppybabe/gloriousctl-linux) (EUPL) and
  [tvollstaedt/glorious-i2-battery](https://github.com/tvollstaedt/glorious-i2-battery) (GPL): read for facts, no
  code taken.
- The maker's [product guide](https://www.gloriousgaming.com/pages/guide-model-i-2-wireless): levels 400, 800,
  1600 and 3200 with 1600 on, 1000 Hz, lift-off 1 mm, debounce 10 ms, and the factory reset.

## Reports

USB `093a:821a` on the cable, `093a:821d` for the receiver, interface 1. Everything is feature report 3, 64
bytes with its number. `T` is `FA` on the cable and `FB` through the receiver, `P` the profile (1 to 3).

| What | Cable | Receiver |
|---|---|---|
| Use a profile | `03 01 T P` | the same |
| Light | `03 02 T P effect`, data from byte 5 | 3 reports `03 02 T part P effect`, data from 6 |
| Levels, rate, lift-off, debounce | `03 04 T P`, data from 4 | 4 reports `03 04 T part P`, data from 5 |

The data for levels: level that is on (from 0), number of levels, lift-off in mm, debounce in ms, rate (1 to 4 for
125, 250, 500, 1000 Hz), motion sync; then for each level DPI/50 in two bytes, low one first, and R, G, B. A level
starts every 5 bytes from 6 through the receiver, every 8 bytes from 12 on the cable. Clickwell offers six levels:
a seventh doesn't fit the cable's report. Lift-off (1 mm), debounce (10 ms) and motion sync (off) have no control
in Clickwell and are sent with every save.

Pauses after each report: 150 ms for levels, 100 ms (cable) or 120 ms (receiver) for light, 550 ms for the profile.

## It can't be read

Asking the mouse for a report only blocks for about 5 s, so Clickwell never does. It shows what it last sent, kept
in `glorious-i2.json`, and says so. Nothing is sent at a start, by profiles or by the power profile, only after
a change by hand: a colour at once, levels with *Save to mouse*. With the cable in, the mouse ignores what
comes through the receiver, so the cable goes first.

Clickwell writes profile 1 and has the mouse use it: with every save of levels, and with the first change. If
another profile was on, its buttons and light are no longer in use after that; they aren't erased.

The charge comes from the mouse by itself, only through the receiver: `06 FB percent x`.

To go back to how the mouse was new: hold left, right and the wheel for 5 seconds until it flashes green. That
erases everything in all its profiles (maker's guide).

## Where the sources disagree

- **DPI.** Krodity: DPI/50 in two bytes. zeppybabe: the DPI itself, one byte earlier, so that the colour of levels
  2 and 4 overlaps the next level's DPI. The overlap is what reading one byte too early looks like: in Krodity's
  layout nothing overlaps, it equals the maker's program byte for byte, and its author reports measuring the DPI on
  cable and receiver. Clickwell follows it.
- **Pauses.** Krodity sends light through the receiver every 50 ms, like the maker's program; zeppybabe saw parts get
  lost below 120 ms. Clickwell waits 120 ms, which suits both.
- **A sleeping mouse** loses parts (zeppybabe). Move it before saving through the receiver.

## Not proven

- That any of this works on the real mouse from Clickwell.
- That the levels are still there after the power was off. Krodity says everything is stored in the mouse, and the
  maker's guide speaks of profile information in it. No source has a separate command for storing, and none
  describes a test of it.
- Which profile was on before the first save. The mouse doesn't say.
