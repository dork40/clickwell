#!/usr/bin/python3
"""Does Clickwell slow the mouse down? Measured with your own mouse, in four short steps.

    /usr/bin/python3 tests/live/mouse_lag.py

It only listens: it never takes the mouse and sends it nothing. Of each report it keeps the time and
how far it moved in total, not where to, and it doesn't look at buttons. Nothing is written to disk.

The number of reports alone hides the worst kind of lag: after a direct lighting frame a Pulsefire Haste
went on sending 900 reports a second for two seconds, but each with 1 to 2 counts instead of 8 to 20.
So this looks at the counts in each report too.
For developers; not installed.
"""
import argparse
import glob
import os
import select
import struct
import time
from pathlib import Path

EVENT = struct.Struct("llHHi")
CONF = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "clickwell"
UNSAVED = CONF / "light-unsaved"
COMPOSITORS = ("Hyprland", "sway", "kwin_wayland", "gnome-shell", "Xorg")
TICK = os.sysconf("SC_CLK_TCK")


def nodes():
    """Every mouse; while the click filter has one, only the filter's copy speaks."""
    out = []
    for p in glob.glob("/sys/class/input/event*"):
        try:
            rel = int(Path(p, "device/capabilities/rel").read_text().split()[-1], 16)
            left = int(Path(p, "device/capabilities/key").read_text().split()[-5], 16) >> 16 & 1
        except (OSError, IndexError, ValueError):
            continue
        if rel & 3 == 3 and left:
            out.append("/dev/input/" + os.path.basename(p))
    return out


def cpu():
    """Seconds used so far by the compositor and by Clickwell's window."""
    used = {"desktop": 0.0, "window": 0.0}
    for p in glob.glob("/proc/[0-9]*/stat"):
        try:
            head, rest = Path(p).read_text().rsplit(")", 1)
        except OSError:
            continue
        name, f = head.split("(", 1)[1], rest.split()
        who = "desktop" if name in COMPOSITORS else "window" if name.startswith("clickwell-rs-wi") else None
        if who:
            used[who] += (int(f[11]) + int(f[12])) / TICK
    return used


class Mouse:
    def __init__(self, paths):
        self.fds = []
        for p in paths:
            try:
                self.fds.append(os.open(p, os.O_RDONLY | os.O_NONBLOCK))
            except OSError as e:
                print(f"can't read {p}: {e.strerror}")
        if not self.fds:
            raise SystemExit("No mouse to listen to.")
        self.far = dict.fromkeys(self.fds, 0)

    def read(self, wait):
        """[(time, counts)] of the reports that moved."""
        out = []
        for fd in select.select(self.fds, [], [], wait)[0]:
            try:
                data = os.read(fd, EVENT.size * 256)
            except OSError:
                data = b""
            if not data:                     # unplugged, or the filter was started again
                self.fds.remove(fd)
                continue
            for s, us, kind, code, value in EVENT.iter_unpack(data):
                if kind == 2 and code < 2:
                    self.far[fd] += abs(value)
                elif kind == 0 and code == 0 and self.far[fd]:
                    out.append((s + us / 1e6, self.far[fd]))
                    self.far[fd] = 0
        return out


def record(paths, seconds):
    """Starts with the first movement."""
    m = Mouse(paths)
    m.read(0)
    while m.fds and not m.read(0.2):
        pass
    got, before, start = [], cpu(), time.monotonic()
    while m.fds and (left := start + seconds - time.monotonic()) > 0:
        got += m.read(min(left, 0.05))
    took, after = time.monotonic() - start, cpu()
    for fd in m.fds:
        os.close(fd)
    return got, {k: 100 * (after[k] - before[k]) / took for k in after}


def summary(got):
    """Pauses of the hand (over 0.1 s) are left out."""
    gaps = sorted(b[0] - a[0] for a, b in zip(got, got[1:]))
    gaps = [g * 1000 for g in gaps if 0 < g < 0.1]
    if len(gaps) < 50:
        return None
    moving = sum(gaps) / 1000
    return {"rate": len(gaps) / moving, "median": gaps[len(gaps) // 2], "p99": gaps[int(len(gaps) * 0.99)],
            "long": sum(g > 8 for g in gaps) / moving, "counts": sum(c for _, c in got) / moving}


def tenths(got):
    """[(start, reports, counts)] of each 0.1 s with movement."""
    out = {}
    for t, d in got:
        n, far = out.get(int(t * 10), (0, 0))
        out[int(t * 10)] = n + 1, far + d
    return [(k / 10, *v) for k, v in sorted(out.items())]


def crawl(bins, start, longest=4.0):
    """Did the mouse report tiny steps from `start` on, and suddenly much bigger ones after that?
    (seconds until then, counts per report before, and after), or None. `bins` as from tenths()."""
    moving = [(t, far / n) for t, n, far in bins if n >= 20 and t >= start]
    best = None
    for i, (t, _) in enumerate(moving):
        before = [c for at, c in moving[:i] if at >= t - 1]
        after = [c for at, c in moving[i:] if at < t + 0.5]
        if not 0.5 <= t - start <= longest or len(before) < 5 or len(after) < 4:
            continue
        slow, fast = (sorted(v)[len(v) // 2] for v in (before, after))
        # all of it was slow, not only the end: a hand slows down and speeds up more gradually
        calm = sum(c < 2 * slow for _, c in moving[:i]) >= 0.8 * i
        if calm and fast >= 2.5 * slow and (best is None or fast / slow > best[2] / best[1]):
            best = t - start, slow, fast
    return best


def stop(got):
    """The longest silence between two reports, in seconds: storing a colour makes one."""
    return max((b[0] - a[0] for a, b in zip(got, got[1:])), default=0.0)


def show(name, got, used, chosen=None):
    s = summary(got)
    if not s:
        return print(f"{name:34} too little movement")
    print(f"{name:34} {s['rate']:5.0f} reports/s  {s['counts'] / s['rate']:5.1f} counts each  "
          f"gap {s['median']:5.2f} ms, 99% {s['p99']:5.1f}  "
          f"over 8 ms: {s['long']:4.1f}/s  {s['counts']:7.0f} counts/s  longest stop {stop(got):4.1f} s  "
          f"desktop {used['desktop']:3.0f} %  window {used['window']:3.0f} %")
    if chosen and (c := crawl(tenths(got), chosen)):
        print(f"{'':34} SLOW for {c[0]:.1f} s after the colour: {c[1]:.1f} counts a report, then {c[2]:.1f}")


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--seconds", type=float, default=12, help="for each step")
    a.add_argument("--node", help=argparse.SUPPRESS)      # for testing this script
    a = a.parse_args()
    find = (lambda: [a.node]) if a.node else nodes
    results = []

    def step(name, text, ready=None):
        input(f"\n{len(results) + 1}/4  {text}\n     Press Enter first. ")
        if ready:
            ready()
        print(f"     Now move in steady circles for {a.seconds:.0f} seconds, always at about the same speed...")
        chosen = time.time() if ready else None
        results.append((name, *record(find(), a.seconds), chosen))
        print("     Done, you can stop.")

    def wait_for(there, text):
        print("     " + text)
        while UNSAVED.exists() != there:
            time.sleep(0.05)

    step("Clickwell closed", "Close the Clickwell window.")
    step("window open", "Open Clickwell on the Light page and move over its window.")
    step("right after a colour", "Get ready to pick a colour.",
         lambda: wait_for(True, "Pick a colour in Clickwell, then don't stop moving."))
    step("after it was stored", "Let go of the mouse until the next line shows up.",
         lambda: wait_for(False, "Waiting until the mouse has the colour..."))
    print()
    for r in results:
        show(*r)
    print("\nThe same speed of the hand gives the same counts/s: clearly fewer in one row means lost movement.\n"
          "Fewer reports/s in the last two rows: the mouse itself is slower after a colour.\n"
          "SLOW: the mouse went on reporting, but only tiny steps. Once can be your hand; about the same\n"
          "time again and again is the mouse. A stop of up to 1.4 s in row 3 is the colour being stored.\n"
          "More 'desktop' in row 2 than in row 1: the window costs the desktop that much.")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print()
