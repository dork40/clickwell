"""Polling-rate / sensor tester.

Reads raw evdev events from a mouse *without grabbing it* (the desktop keeps getting them too) and
measures the real report rate from the kernel timestamps of each SYN_REPORT that carried motion.
"""
import statistics
import threading
import time
from collections import deque

COMMON_RATES = (125, 250, 500, 1000, 2000, 4000, 8000)


def nominal(hz):
    """Nearest standard USB polling rate."""
    return min(COMMON_RATES, key=lambda r: abs(r - hz)) if hz > 0 else 0


class Stats:
    """Pure maths over report timestamps (seconds). Unit tested."""

    def __init__(self, window=2000, burst_gap=0.05):
        self.times = deque(maxlen=window)
        self.burst_gap = burst_gap       # longer pauses = mouse stopped, not a skipped report
        self.total = 0

    def add(self, t):
        self.times.append(t)
        self.total += 1

    def reset(self):
        self.times.clear()
        self.total = 0

    def intervals(self):
        t = list(self.times)
        return [b - a for a, b in zip(t, t[1:]) if 0 < b - a < self.burst_gap]

    def summary(self):
        iv = self.intervals()
        if len(iv) < 5:
            return None
        mean = statistics.fmean(iv)
        hz = 1.0 / mean
        # Report rate from the fastest typical interval (median), robust against pauses in movement.
        med = statistics.median(iv)
        nom = nominal(1.0 / med)
        expect = 1.0 / nom
        skipped = sum(max(0, round(x / expect) - 1) for x in iv if x > expect * 1.5)
        irregular = sum(1 for x in iv if abs(x - expect) > expect * 0.25)
        return {
            "hz": hz, "median_hz": 1.0 / med, "nominal": nom,
            "min_hz": 1.0 / max(iv), "max_hz": 1.0 / min(iv),
            "jitter_ms": statistics.pstdev(iv) * 1000.0,
            "skipped": skipped, "irregular": irregular, "n": len(iv),
        }


def mice():
    """[(path, name)] of real pointer devices (skips our own virtual copy)."""
    try:
        import evdev
        from evdev import ecodes as e
    except ImportError:
        return []
    out = []
    for path in evdev.list_devices():
        try:
            d = evdev.InputDevice(path)
        except OSError:
            continue
        caps = d.capabilities()
        if e.EV_REL in caps and e.REL_X in caps[e.EV_REL]:
            out.append((path, d.name + (" (Clickwell filter)" if d.phys == "clickwell-debounce" else "")))
        d.close()
    # While the click filter holds a mouse (evdev grab) its raw node is silent, so list our copy first.
    return sorted(out, key=lambda x: "Clickwell filter" not in x[1])


class Reader:
    """Background thread: read (never grab) one evdev node, feed motion report times into Stats."""

    def __init__(self, path, stats):
        self.path, self.stats = path, stats
        self.stop_ev = threading.Event()
        self.error = None
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.lock = threading.Lock()

    def start(self):
        self.thread.start()
        return self

    def stop(self):
        self.stop_ev.set()
        self.thread.join(timeout=1)

    def run(self):
        import select
        try:
            import evdev
            from evdev import ecodes as e
            d = evdev.InputDevice(self.path)
        except (ImportError, OSError) as ex:
            self.error = str(ex)
            return
        moved = False
        try:
            while not self.stop_ev.is_set():
                r, _, _ = select.select([d.fd], [], [], 0.2)
                if not r:
                    continue
                for ev in d.read():
                    if ev.type == e.EV_REL and ev.code in (e.REL_X, e.REL_Y):
                        moved = True
                    elif ev.type == e.EV_SYN and ev.code == e.SYN_REPORT and moved:
                        moved = False
                        with self.lock:
                            self.stats.add(ev.timestamp())
        except OSError as ex:
            self.error = str(ex)
        finally:
            d.close()


def demo(seconds=3):        # pragma: no cover - manual check: python3 -m clickwell.polling
    devs = mice()
    print(devs)
    st = Stats()
    r = Reader(devs[0][0], st).start()
    time.sleep(seconds)
    r.stop()
    print(r.error or st.summary())


if __name__ == "__main__":
    demo()
