# What the click filter adds to a mouse

The filter is a program between the mouse and the desktop: it takes the mouse over, and everything passes
through a virtual copy. That can be made very short, not zero. It runs only while something needs it: single
clicks, butterfly, click-lock, a remapped button or a software light effect. With none of these there is no
filter process, the desktop reads the mouse itself, and nothing is added. (While only a light effect plays, the
process runs but doesn't have the mouse.)

## The way of an event

One thread does nothing but read, judge and write (`crates/core/src/input.rs`). Files, the log, looking for mice,
lighting, commands and the numbers for the window are on another one. Until 24 December 2026 all of it
shared one thread, so a movement could have to wait for the status file.

- It has realtime priority 5 (`SCHED_FIFO`), above all ordinary programs, so a game on every core can't hold it
  up. It takes that by its own right (`rtprio` limit), else asks rtkit, else tries nice -10, else goes on as it is.
- Realtime threads can freeze a computer when they loop. The kernel ends the process when the thread computes
  for 0.2 s without a pause (`RLIMIT_RTTIME`), and the mouse is back. `SCHED_RESET_ON_FORK` and lifting the
  limit keep programs started by a button ordinary.
- Movement passes one to one: no smoothing, merging or splitting of reports.
- Memory is not locked: the usual limit for that (8 MB) is too small for a program with threads. After a long
  break on a computer short of memory the first movement may have to wait for a page. Not measured.

## When a click waits

| | Press | Release |
|---|---|---|
| Butterfly | never | never |
| Single clicks | never: it passes at once, or it is too soon and belongs to the click before (held for 250 ms it counts, as a drag) | at once on a healthy switch. If this button was seen opening in the middle of a click: 1.5 times its longest such gap + 1 ms, at most 15 ms, until 300 clicks without one. In a click shorter than 25 ms: until 25 ms after the press |
| Only remaps or click-lock | sooner than 25 ms after a release: until then | as above |

The 25 ms are what libinput does to every mouse without a filter, so they aren't added. It leaves virtual mice
alone.

## Numbers

Measured on 24 December 2026 in a virtual machine (4 cores, Linux 7.3.9, `tests/vm/filter_vm.py --only tail`): 30 s at
1000 reports a second with clicks in between, a time of 12 ms set, from the mouse sending until the desktop could
read it. "Busy" is two endless programs for each core. In µs; 1000 µs are 1 ms, the time between two reports.

| | Median | 99 % | 99.9 % | Worst |
|---|---|---|---|---|
| **Movement, quiet**: no filter | 1 | 6 | 18 | 136 |
| filter until 24 December (bc68af8) | 21 | 109 | 170 | 228 |
| filter now | 20 | 85 | 145 | 383 |
| **Movement, busy**: no filter | 1 | 2 | 8 | 100 |
| filter until 24 December | 10 | 865 | 1012 | 1023 |
| filter now | 10 | 20 | 34 | 109 |
| **Clicks, quiet**: filter until 24 December | 21 | 109 | 171 | 172 |
| filter now | 20 | 84 | 160 | 210 |
| **Clicks, busy**: filter until 24 December | 9 | 901 | 1020 | 1031 |
| filter now | 9 | 19 | 44 | 47 |

What changed is the busy computer: up to a whole report late before, not any more. On a quiet one the difference
is chance. Every report arrived, in order and unchanged, also at 8000 a second.

The table is one run. In the other quiet runs of the new one 99 % was between 83 and 131, the worst up to 738. With a
report only every 2 ms the computer dozes off in between: median 28, 99 % about 300, against 11 and 45 without.

One of the quiet runs had a pause of 24 ms in which 2 reports were lost. The computer around the virtual machine
may have been the reason, but that was not recorded; it did not come again in the later runs. If a filter
is held up for more than about 20 ms, the kernel's queue for the mouse is full.

Waking a waiting thread is most of the delay, so that alone was measured on a real computer too (Ryzen laptop,
16 threads, no mouse involved, 10,000 times at 1000 a second), 99 % and 99.9 %: quiet 107 and 281 µs with ordinary
priority, 14 and 40 µs with realtime; busy 430 and 1008 µs against 8 and 13 µs. Keeping the processor from sleeping
deeply (`/dev/cpu_dma_latency`) made no difference that stood out, so the filter doesn't.

With a real mouse the new version has not been measured yet.

The filter measures itself all the time: from the kernel's time stamp on each report until the copy has it. The
Clicks page shows the median, its tooltip the slow ones, and `added_us` in `$XDG_RUNTIME_DIR/clickwell-filter`
has median, 99 %, 99.9 %, worst and the number of reports, for the last 60,000 to 120,000 reports.

## Could movement skip the program altogether?

Not done; what it would take:

1. **HID-BPF** (Linux 6.11 or newer for its present form). A small program in the kernel sees each report of the
   mouse before the input system does and can change the button bits. Movement would take its normal way
   with nothing added, and nothing would need to be grabbed. Cost: it has to be loaded by root (a
   system service or udev-hid-bpf), needs a report layout for each mouse model, needs a kernel timer to send a
   held release later, and can't type macros or start commands, so the present filter stays for those. The
   desktop would then see a real mouse again and libinput's own 25 ms would come on top, which breaks butterfly
   unless number 2 is used as well. Roughly a new component with its own tests, for a gain of the
   microseconds above.
2. **A libinput quirk**: `ModelBouncingKeys=1` for the mouse in `/etc/libinput/local-overrides.quirks` turns off
   libinput's debounce. In the test machine, two fingers on a USB mouse:
   with it 40 of 40 presses arrive at every speed, without it 1 or 2 of 40 when the button is up for 10 ms or less. For butterfly alone that would replace the filter
   completely. Cost: a system file written as root, read only when the desktop starts or the mouse is plugged
   in, so no switch that works at once, and libinput calls this interface not stable.
3. **A plugin inside the desktop** (libinput 1.30 has Lua plugins). Only works where the desktop loads them.
