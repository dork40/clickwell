#!/usr/bin/python3
"""Click filter tests with real kernel input devices, inside a throwaway virtual machine.

    /usr/bin/python3 tests/vm/filter_vm.py [--python DIR]

A uinput mouse made on a normal system is a real mouse to its desktop. So this boots the
installed kernel in qemu with a tiny in-memory system (Python, python-evdev, the two filters)
and does everything there; the host never sees a device. Needs qemu, /dev/kvm and a readable
/boot/vmlinuz-*. Prints one line per check and the measured numbers, for the Rust filter and
for the Python one.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent / "../.."


# ------------------------------------------------------------------ outside: build and boot
def host():
    os.chdir(REPO)
    src = Path(sys.argv[sys.argv.index("--python") + 1]) if "--python" in sys.argv else REPO
    subprocess.run(["cargo", "build", "-j3", "--release", "-p", "clickwell-cli", "--features", "clickwell-core/fakes",
                    "--target-dir", str(REPO / "target/vm")], cwd=REPO, check=True)
    rel = os.uname().release
    mods = Path("/usr/lib/modules") / rel
    kernel = next(p for p in (mods / "vmlinuz", *Path("/boot").glob("vmlinuz-*")) if os.access(p, os.R_OK))
    with tempfile.TemporaryDirectory(prefix="cw-vm-") as t:
        root = Path(t) / "root"

        def add(path):
            """A file and the libraries it needs, at the same place."""
            path = Path(path)
            dst = root / str(path).lstrip("/")
            if dst.exists():
                return
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, dst)
            out = subprocess.run(["ldd", path], capture_output=True, text=True).stdout
            for w in out.split():
                if w.startswith("/"):
                    add(w)
        for d in ("usr/bin", "usr/lib", "proc", "sys", "dev", "tmp", "root"):
            (root / d).mkdir(parents=True)
        for link in ("bin", "sbin", "lib", "lib64"):
            (root / link).symlink_to("usr/bin" if "bin" in link else "usr/lib")
        for tool in ("python3", "sh", "env", "mount", "modprobe", "touch"):
            add(os.path.realpath(shutil.which(tool, path="/usr/bin")))
            real = os.path.realpath(f"/usr/bin/{tool}")
            if real != f"/usr/bin/{tool}":
                (root / "usr/bin" / tool).symlink_to(real)
        py = Path(subprocess.run(["/usr/bin/python3", "-c", "import os; print(os.__file__)"], capture_output=True,
                                 text=True).stdout.strip()).parent
        skip = shutil.ignore_patterns("test", "tests", "idlelib", "tkinter", "site-packages", "__pycache__", "ensurepip")
        shutil.copytree(py, root / str(py).lstrip("/"), ignore=skip, dirs_exist_ok=True)
        ev = Path(subprocess.run(["/usr/bin/python3", "-c", "import evdev; print(evdev.__file__)"], capture_output=True,
                                 text=True).stdout.strip()).parent
        shutil.copytree(ev, root / str(ev).lstrip("/"))
        for so in list((root / str(py).lstrip("/")).rglob("*.so")):
            for w in subprocess.run(["ldd", so], capture_output=True, text=True).stdout.split():
                if w.startswith("/usr/lib/lib"):
                    add(w)
        ko = next(mods.rglob("uinput.ko*"))
        out = root / "uinput.ko"
        out.write_bytes(subprocess.run(["zstd", "-dc", ko], capture_output=True, check=True).stdout
                        if ko.suffix == ".zst" else ko.read_bytes())
        add(REPO / "target/vm/release/clickwell-rs")
        shutil.copy2(REPO / "target/vm/release/clickwell-rs", root / "clickwell-rs")
        shutil.copytree(src / "clickwell", root / "py/clickwell", ignore=shutil.ignore_patterns("__pycache__", "icons"))
        shutil.copy2(__file__, root / "vm.py")
        init = root / "init"
        init.write_text("#!/usr/bin/sh\nexport PATH=/usr/bin HOME=/root\nmount -t proc p /proc\nmount -t sysfs s /sys\n"
                        "mount -t devtmpfs d /dev 2>/dev/null\nexec /usr/bin/python3 -B /vm.py --guest\n")
        init.chmod(0o755)
        image = Path(t) / "initramfs"
        files = subprocess.run(["find", ".", "-print0"], cwd=root, capture_output=True).stdout
        with open(image, "wb") as f:
            subprocess.run(["cpio", "--null", "-o", "-H", "newc", "--quiet", "--owner=+0:+0"], cwd=root, input=files, stdout=f, check=True)
        p = subprocess.run(["timeout", "480", "qemu-system-x86_64", "-enable-kvm", "-cpu", "host", "-smp", "4", "-m", "2G",
                            "-nodefaults", "-no-reboot", "-display", "none", "-serial", "stdio", "-net", "none",
                            "-kernel", str(kernel), "-initrd", str(image),
                            "-append", "console=ttyS0 quiet panic=-1 rdinit=/init"],
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
    lines = [ln.strip() for ln in p.stdout.splitlines()]
    shown = [ln[3:] for ln in lines if ln.startswith("@@ ")]
    print("\n".join(shown) or p.stdout[-3000:] + p.stderr)
    done = bool(shown) and shown[-1].startswith("done")
    return 0 if done and not any(ln.startswith("FAIL rust") for ln in shown) else 1


# ------------------------------------------------------------------ inside
def say(*a):
    print("\n@@", *a, flush=True)


class Guest:
    def __init__(self, which):
        self.which = which
        self.proc = None
        self.fake = None

    # -------------------------------------------------------- helpers
    def mouse(self, phys="usb-test/input0", name="Test Mouse"):
        import evdev
        from evdev import ecodes as e
        caps = {e.EV_KEY: list(range(0x110, 0x118)), e.EV_REL: [e.REL_X, e.REL_Y, e.REL_WHEEL, e.REL_WHEEL_HI_RES],
                e.EV_MSC: [e.MSC_SCAN]}
        return evdev.UInput(caps, name=name, phys=phys, vendor=0x1234, product=0x77)

    def haste(self):
        """All five input devices of a HyperX Pulsefire Haste, as /proc/bus/input/devices lists them:
        three share one name, and only the first is the mouse."""
        import evdev
        from evdev import AbsInfo, ecodes as e
        n, usb = "HP, Inc HyperX Pulsefire Haste", "usb-0000:77:00.4-1/input"
        scan = {e.EV_MSC: [e.MSC_SCAN]}
        any_abs = AbsInfo(0, 0, 255, 0, 0, 0)
        parts = [
            (n, "0", {e.EV_KEY: list(range(0x110, 0x115)), e.EV_REL: [0, 1, 8, 11], **scan}),
            (n + " System Control", "1", {e.EV_KEY: [e.KEY_POWER, e.KEY_SLEEP, e.KEY_WAKEUP], **scan}),
            (n + " Consumer Control", "1", {e.EV_KEY: [e.KEY_MUTE, e.KEY_VOLUMEUP], e.EV_REL: [6, 12],
                                            e.EV_ABS: [(e.ABS_VOLUME, any_abs)], **scan}),
            (n, "1", {e.EV_ABS: [(e.ABS_MISC, any_abs)]}),
            (n, "2", {e.EV_KEY: list(range(1, 120)), **scan})]
        return [evdev.UInput(c, name=name, phys=usb + i, vendor=0x03F0, product=0x0F8F) for name, i, c in parts]

    @staticmethod
    def write(name, value):
        """The way both versions of the window write: a new file renamed over the old one."""
        conf = Path("/root/.config/clickwell")
        conf.mkdir(parents=True, exist_ok=True)
        (conf / (name + ".tmp")).write_text(json.dumps(value))
        (conf / (name + ".tmp")).rename(conf / name)

    def start(self, settings, env=None):
        self.write("settings.json", settings)
        cmd = ["/clickwell-rs", "--filter"] if self.which == "rust" else \
            ["/usr/bin/python3", "-B", "-u", "-c", "from clickwell import filter; filter.main()"]   # without GTK
        self.proc = subprocess.Popen(cmd, env={**os.environ, "PYTHONPATH": "/py", **(env or {})}, cwd="/",
                                     stdout=open("/tmp/log", "w"), stderr=subprocess.STDOUT)

    def node(self, phys, name="Test Mouse", timeout=5.0):
        import evdev
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            for p in evdev.list_devices():
                try:
                    d = evdev.InputDevice(p)
                except OSError:
                    continue
                if d.phys == phys and d.name == name:
                    return d
                d.close()
            time.sleep(0.02)
        return None

    def copy(self, **kw):
        d = self.node("clickwell-debounce", **kw)
        if d:
            time.sleep(0.5)      # both are holding the mouse by now
        return d

    def stop(self, sig=15):
        if self.proc and self.proc.poll() is None:
            self.proc.send_signal(sig)
            self.proc.wait(10)
        self.proc = None

    @staticmethod
    def events(d, seconds=0.15):
        import select
        out, end = [], time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0:
            if select.select([d.fd], [], [], left)[0]:
                try:
                    out += [(ev.type, ev.code, ev.value) for ev in d.read() if ev.type != 0]
                except OSError:
                    out.append("gone")
                    break
        return out

    @staticmethod
    def send(ui, *evs, gap=0.0):
        for ev in evs:
            ui.write(*ev)
            ui.syn()
            if gap:
                time.sleep(gap)

    def usable(self, name="usb-test/input0"):
        """The real mouse works directly again: a second reader gets its events."""
        d = self.node(name)
        self.send(self.fake, (1, 0x110, 1), (1, 0x110, 0))
        got = self.events(d)
        d.close()
        return got == [(1, 0x110, 1), (1, 0x110, 0)]

    # -------------------------------------------------------- checks
    def t_everything_passes_through(self):
        self.start({"*": {"debounce_ms": 10}})
        d = self.copy()
        want = [(2, 0, 5), (2, 1, -7), (2, 8, 1), (2, 11, 120), (4, 4, 0x90001), (1, 0x111, 1)]
        self.send(self.fake, *want)
        return self.events(d) == want and d.info.vendor == 0x1234

    def t_bounces_are_removed(self):
        self.start({"*": {"debounce_ms": 30}})
        d = self.copy()
        L = 0x110
        self.send(self.fake, (1, L, 1), (1, L, 0), (1, L, 1), gap=0.003)
        time.sleep(0.05)
        self.send(self.fake, (1, L, 0), (1, L, 1), (1, L, 0), gap=0.003)
        return self.events(d) == [(1, L, 1), (1, L, 0)]

    def edges(self, d, *steps):
        """Write (value, ms until the next) with exact timing. What came in and what a desktop gets
        out, as [(seconds, value)], by the kernel's clock."""
        import fcntl
        import struct
        fcntl.ioctl(d.fd, 0x400445A0, struct.pack("i", time.CLOCK_MONOTONIC))
        self.events(d, 0.01)
        sent, got, t = [], [], time.monotonic()

        def read():                          # often: the kernel keeps only a few events
            try:
                got.extend((ev.timestamp(), ev.value) for ev in d.read() if ev.type == 1)
            except BlockingIOError:
                pass
        for value, ms in steps:
            while time.monotonic() < t:
                read()
                time.sleep(max(0.0, min(t - time.monotonic() - 0.0002, 0.002)))
            sent.append((time.monotonic(), value))
            self.send(self.fake, (1, 0x110, value))
            t += ms / 1000
        time.sleep(0.1)
        read()
        return sent, got

    def feel(self, d, name, clicks):
        """Delays in ms of the press and of the release (the last edge) of each click, given as
        lists of steps. (doubles, lost, longest press delay, median and longest release delay)"""
        sent, got = self.edges(d, *[s for c in clicks for s in c])
        presses, releases, doubles, lost, n = [], [], 0, 0, 0
        for c in clicks:
            start, end = sent[n][0], sent[n + len(c) - 1][0]
            n += len(c)
            until = sent[n][0] if n < len(sent) else end + 9
            mine = [g for g in got if start <= g[0] < until]
            down = [t for t, v in mine if v == 1]
            up = [t for t, v in mine if v == 0]
            doubles += max(0, len(down) - 1)
            lost += not down
            presses += [(t - start) * 1000 for t in down[:1]]
            releases += [max(0.0, t - end) * 1000 for t in up[-1:]]
        presses.sort()
        releases.sort()

        def q(v):
            return f"{v[len(v) // 2]:.2f}/{v[int(len(v) * 0.99)]:.2f}"
        say(f"num  {self.which} {name}: {len(clicks)} clicks, press delay {q(presses)} ms, release {q(releases)} ms "
            f"(median/99%), {doubles} double, {lost} lost")
        return doubles, lost, presses[int(len(presses) * 0.99)], releases[len(releases) // 2], releases[-1]

    def t_clicks_are_instant(self):
        """A healthy switch, at every setting: nothing waits."""
        self.start({"*": {"debounce_ms": 1}})
        d = self.copy()
        for ms in (1, 12, 25):
            self.write("settings.json", {"*": {"debounce_ms": ms}})
            time.sleep(0.3)
            calm = self.feel(d, f"healthy switch, {ms} ms", [[(1, 70), (0, 90)]] * 60)
            fast = self.feel(d, f"15 clicks a second, {ms} ms", [[(1, 32), (0, 34.6)]] * 60)
            double = self.feel(d, f"double-clicks, {ms} ms", [[(1, 60), (0, 70)], [(1, 60), (0, 300)]] * 15)
            for r in (calm, fast, double):
                if r[:2] != (0, 0) or r[2] > 3 or r[4] > 3:
                    return False
        return True

    def t_a_worn_switch_gives_one_click(self):
        """The contact also opens for 7 to 8 ms long after the press: what makes one click count as
        two. Not even the first of them is doubled, and no click is lost."""
        self.start({"*": {"debounce_ms": 12}})
        d = self.copy()
        worn = [[(1, 60), (0, 7.5), (1, 50), (0, 110)], [(1, 70), (0, 100)], [(1, 1), (0, 7), (1, 60), (0, 7), (1, 1), (0, 100)]]
        first = self.feel(d, "worn switch, its first gap", worn[:1])
        rest = self.feel(d, "worn switch, 7-8 ms gaps", worn * 25)
        fast = self.feel(d, "worn switch, 15 a second", [[(1, 28), (0, 7), (1, 2), (0, 29.6)], [(1, 32), (0, 34.6)]] * 30)
        return first[:2] == (0, 0) and rest[:2] == (0, 0) and fast[:2] == (0, 0) and max(rest[2], fast[2]) < 3 \
            and max(rest[4], fast[4]) < 18

    def t_the_slider_decides_which_gaps_are_one_click(self):
        """Gaps of 20 ms with the button down again afterwards: two clicks at 12 ms, one at 30."""
        self.start({"*": {"debounce_ms": 12}})
        d = self.copy()
        long = [[(1, 60), (0, 20), (1, 60), (0, 150)]] * 10
        low = self.feel(d, "20 ms gaps, 12 ms", long)
        self.write("settings.json", {"*": {"debounce_ms": 30}})
        time.sleep(0.3)
        high = self.feel(d, "20 ms gaps, 30 ms", long)
        double = self.feel(d, "double-clicks on purpose, 30 ms", [[(1, 60), (0, 70)], [(1, 60), (0, 300)]] * 10)
        return low[0] == 10 and high[:2] == (0, 0) and double[:2] == (0, 0)

    def t_a_drag_survives_a_worn_switch(self):
        self.start({"*": {"debounce_ms": 1}})
        d = self.copy()
        L = 0x110
        self.edges(d, (1, 60), (0, 7.5), (1, 60), (0, 100))      # learns
        moved, got = 0, []
        for v in (1, 0, 1, 0, 1, 0):
            self.send(self.fake, (1, L, v))
            end = time.monotonic() + (0.007 if v == 0 else 0.080)
            while time.monotonic() < end:
                self.send(self.fake, (2, 0, 1))
                moved += 1
                got += self.events(d, 0.0005)
        got += self.events(d)
        keys = [e for e in got if e[0] == 1]
        return keys == [(1, L, 1), (1, L, 0)] and sum(e[2] for e in got if e[0] == 2) == moved

    def t_never_weaker_than_the_desktop(self):
        """libinput removes 25 ms bounces from real mice but not from virtual ones, so the filter has to."""
        self.start({"*": {"debounce_ms": 5}})
        d = self.copy()
        L = 0x110
        for v, gap in ((1, 4), (0, 18), (1, 90), (0, 18), (1, 4), (0, 0)):
            self.send(self.fake, (1, L, v))
            time.sleep(gap / 1000)
        return self.events(d) == [(1, L, 1), (1, L, 0)]

    def t_real_clicks_all_pass(self):
        self.start({"*": {"debounce_ms": 12}})
        d = self.copy()
        for _ in range(20):
            self.send(self.fake, (1, 0x110, 1))
            time.sleep(0.04)
            self.send(self.fake, (1, 0x110, 0))
            time.sleep(0.04)
        return self.events(d) == [(1, 0x110, 1), (1, 0x110, 0)] * 20

    def t_only_the_mouse_part_of_a_haste_is_taken(self):
        import evdev
        parts = self.haste()
        try:
            self.start({"*": {"debounce_ms": 12}})
            d = self.copy(name="HP, Inc HyperX Pulsefire Haste")
            copies = [p for p in evdev.list_devices() if evdev.InputDevice(p).phys == "clickwell-debounce"]
            names = [evdev.InputDevice(p).name for p in copies]
            mouse, keys = evdev.InputDevice(parts[0].device.path), evdev.InputDevice(parts[4].device.path)
            self.send(parts[0], (2, 0, 3))
            self.send(parts[4], (1, 30, 1), (1, 30, 0))
            return names.count("HP, Inc HyperX Pulsefire Haste") == 1 and len(names) == 2 \
                and self.events(d) == [(2, 0, 3)] and self.events(mouse) == [] \
                and self.events(keys) == [(1, 30, 1), (1, 30, 0)]
        finally:
            for p in parts:
                p.close()

    def t_new_times_apply_without_taking_the_mouse_again(self):
        if self.which != "rust":
            return None                      # is restarted for every change
        self.start({"*": {"debounce_ms": 5}})
        d = self.copy()
        two = [(1, 0x110, 1), (1, 0x110, 0)] * 2
        click = [(two[0], 40), (two[1], 40), (two[0], 20), (two[1], 0)]

        def clicks():
            for ev, gap in click:
                self.send(self.fake, ev)
                time.sleep(gap / 1000)
            return self.events(d, 0.3)
        first = clicks()
        for ms in range(6, 81):              # a slider being dragged
            self.write("settings.json", {"*": {"debounce_ms": ms}})
        time.sleep(0.3)
        second = clicks()
        st = json.loads(Path("/tmp/clickwell-filter").read_text())
        m = st["mice"][0]
        say("     status:", json.dumps(st))
        self.write("settings.json", {"*": {"debounce_ms": 0}})
        time.sleep(0.3)
        third = clicks()
        return first == two and second == two[:2] and third == two and self.proc.poll() is None \
            and (m["debounce_ms"], m["clicks"], m["passed"], m["stopped"], m["held"]) == (80, 4, 3, 1, True)

    def t_a_new_remap_applies_while_running(self):
        if self.which != "rust":
            return None
        self.start({"*": {"debounce_ms": 5}})
        self.copy()
        self.write("settings.json", {"*": {"remap": {"BTN_SIDE": {"type": "key", "keys": "a"}}}})
        time.sleep(1.2)                      # needs a copy that can type
        d = self.copy()
        self.send(self.fake, (1, 0x113, 1), (1, 0x113, 0), gap=0.03)
        return self.events(d) == [(1, 30, 1), (1, 30, 0)]

    def t_no_permission_is_said(self):
        if self.which != "rust":
            return None
        os.rename("/dev/uinput", "/dev/uinput-gone")
        try:
            self.start({"*": {"debounce_ms": 5}})
            time.sleep(0.8)
            return "uinput" in json.loads(Path("/tmp/clickwell-filter").read_text())["error"]
        finally:
            os.rename("/dev/uinput-gone", "/dev/uinput")

    def t_a_colour_is_stored_only_while_the_mouse_rests(self):
        """The storing itself takes the mouse 0.6 to 1.4 s, in which it doesn't move the pointer."""
        if self.which != "rust":
            return None
        parts, tape = self.haste(), Path("/tmp/wire")
        tape.write_text("")
        self.write("lighting.json", {"color": "ff0000", "brightness": 100, "effect": "solid"})
        Path("/root/.config/clickwell/light-unsaved").write_text("ff0000")
        new = Path("/tmp/new-colour")
        new.write_text("00ff00")
        try:
            self.proc = subprocess.Popen(["/clickwell-rs", "--store-light"], env={**os.environ, "CLICKWELL_TEST_WIRE": str(tape)},
                                         stdout=open("/tmp/log", "w"), stderr=subprocess.STDOUT)
            end = time.monotonic() + 7
            while time.monotonic() < end:    # moving all the time, with a new colour in between
                self.send(parts[0], (2, 0, 1))
                time.sleep(0.02)
                if time.monotonic() > end - 4 and new.exists():
                    new.rename("/root/.config/clickwell/light-unsaved")     # whole, as the window does it
            moving = tape.read_text().split()
            self.send(parts[0], (1, 0x110, 1))
            time.sleep(4.5)                  # a button held, nothing moves
            held = tape.read_text().split()
            self.send(parts[0], (1, 0x110, 0))
            t = time.monotonic()
            self.proc.wait(40)
            took = time.monotonic() - t
            all_ = tape.read_text().split()
            say("     tape:", len(moving), "while moving:", " ".join(all_), f"stored {took:.1f} s after the last touch")
            return not held and not moving and all_ == ["show:00ff00", "store:00ff00", "show:00ff00"] and 18 < took < 24 \
                and not Path("/root/.config/clickwell/light-unsaved").exists()
        finally:
            for p in parts:
                p.close()

    def t_a_picked_colour_shows_at_once_and_stays(self):
        """`--light`, which does what a click on a colour in the window does."""
        if self.which != "rust":
            return None
        parts, tape = self.haste(), Path("/tmp/wire")
        tape.write_text("")
        light, state = Path("/root/.config/clickwell/lighting.json"), Path("/tmp/clickwell-light-state")
        state.unlink(missing_ok=True)
        self.write("lighting.json", {"color": "ffffff", "brightness": 100, "effect": "solid"})
        env = {**os.environ, "CLICKWELL_TEST_WIRE": str(tape)}

        def pick(colour, *percent, moving=True):
            """ms until it was sent, while the mouse moves or rests"""
            n, t = len(tape.read_text().split()), time.monotonic()
            p = subprocess.Popen(["/clickwell-rs", "--light", colour, *percent], env=env)
            while len(tape.read_text().split()) == n and time.monotonic() - t < 3:
                if moving:
                    self.send(parts[0], (2, 0, 1))
                time.sleep(0.002)
            took = (time.monotonic() - t) * 1000
            p.wait()
            return took

        def move(seconds):
            end = time.monotonic() + seconds
            while time.monotonic() < end:
                self.send(parts[0], (2, 0, 1))
                time.sleep(0.01)

        def stored(limit=30):
            t = time.monotonic()
            while '"stored"' not in state.read_text() and time.monotonic() - t < limit:
                time.sleep(0.01)
            return time.monotonic() - t
        try:
            first = pick("ff0000")
            move(4)
            second = pick("0000ff", "50")
            move(1)
            some = tape.read_text().split()
            rest = stored()
            both = tape.read_text().split()
            agrees = json.loads(light.read_text())
            time.sleep(5.5)
            third = pick("00ff00", moving=False)
            alone = stored()
            all_ = tape.read_text().split()
            say(f"     shown after {first:.0f}, {second:.0f} and {third:.0f} ms, stored {rest:.2f} s after the last move "
                f"and {alone:.2f} s after a single pick:", *all_)
            blue, green = ["show:000080", "store:000080", "show:000080"], ["show:00ff00", "store:00ff00", "show:00ff00"]
            def once(tape):     # while it waits, a colour is shown again in every longer pause
                return [x for i, x in enumerate(tape) if i == 0 or x != tape[i - 1]]
            return max(first, second, third) < 150 and some == ["show:ff0000", "show:000080"] \
                and once(both) == some[:1] + blue and once(all_) == some[:1] + blue + green \
                and 18 < rest < 24 and 18 < alone < 24 \
                and agrees == {"color": "0000ff", "brightness": 50, "effect": "solid"} \
                and not Path("/root/.config/clickwell/light-unsaved").exists()
        finally:
            for p in parts:
                p.close()

    def t_off_and_on_are_stored_at_once(self):
        """An "off" that isn't stored comes back on after some seconds. Here even a mouse that never rests
        gets it stored after two seconds, and a resting one right away."""
        if self.which != "rust":
            return None
        parts, tape = self.haste(), Path("/tmp/wire")
        light, state = Path("/root/.config/clickwell/lighting.json"), Path("/tmp/clickwell-light-state")
        env = {**os.environ, "CLICKWELL_TEST_WIRE": str(tape)}
        self.write("lighting.json", {"color": "ff8000", "brightness": 50, "effect": "solid"})

        def switch(*to, moving):
            tape.write_text("")
            state.unlink(missing_ok=True)
            t = time.monotonic()
            p = subprocess.Popen(["/clickwell-rs", "--light", *to], env=env)
            while time.monotonic() - t < 8 and not (state.exists() and '"stored"' in state.read_text()):
                if moving:
                    self.send(parts[0], (2, 0, 1))
                time.sleep(0.005)
            took = time.monotonic() - t
            p.wait()
            time.sleep(0.3)
            return took, tape.read_text().split(), json.loads(light.read_text())["effect"]
        try:
            res = [switch(*to, moving=m) for m in (True, False) for to in (["off"], ["ff8000", "50"])]
            say("     stored after", ", ".join(f"{r[0]:.2f}" for r in res), "s (moving off, on; resting off, on)")
            want = [([f"show:{c}", f"store:{c}", f"show:{c}"], e) for c, e in (("000000", "off"), ("804000", "solid"))] * 2
            seen = [([x for i, x in enumerate(r[1]) if i == 0 or x != r[1][i - 1]], r[2]) for r in res]
            say("     tape:", *(x for r in res for x in r[1]))
            return seen == want and all(1.8 < r[0] < 2.6 for r in res[:2]) and all(0.2 < r[0] < 0.8 for r in res[2:]) \
                and json.loads(light.read_text())["color"] == "ff8000" \
                and not Path("/root/.config/clickwell/light-unsaved").exists()
        finally:
            for p in parts:
                p.close()

    def t_an_effect_pauses_while_the_mouse_is_used(self):
        if self.which != "rust":
            return None
        parts, tape = self.haste(), Path("/tmp/wire")
        tape.write_text("")
        self.write("lighting.json", {"color": "ff0000", "brightness": 100, "effect": "solid", "soft_effect": "rainbow"})
        try:
            self.start({"*": {"debounce_ms": 5}}, {"CLICKWELL_TEST_WIRE": str(tape)})
            self.copy(name="HP, Inc HyperX Pulsefire Haste")

            def frames(seconds, moving):
                before, end = len(tape.read_text().split()), time.monotonic() + seconds
                while time.monotonic() < end:
                    if moving:
                        self.send(parts[0], (2, 0, 1))
                    time.sleep(0.01)
                return len(tape.read_text().split()) - before
            frames(0.3, True)                # one may just have been on its way
            moving = frames(2, True)
            rest = frames(3, False)
            again = (frames(0.3, True), frames(2, True))
            say("     frames:", moving, "in 2 s of moving,", rest, "in 3 s of rest, then", *again)
            return moving == 0 and 10 <= rest <= 20 and again[0] <= 3 and again[1] == 0
        finally:
            for p in parts:
                p.close()

    def t_an_update_replaces_the_running_filter_at_a_quiet_moment(self):
        if self.which != "rust":
            return None
        own, asked, sysctl = Path("/tmp/bin/clickwell-rs"), Path("/tmp/asked"), Path("/usr/bin/systemctl")
        own.parent.mkdir(exist_ok=True)
        asked.unlink(missing_ok=True)
        sysctl.write_text('#!/bin/sh\necho "$@" >>/tmp/asked\n')
        sysctl.chmod(0o755)
        shutil.copy2("/clickwell-rs", own)
        env = {**os.environ, "XDG_RUNTIME_DIR": "/tmp"}
        try:
            self.write("settings.json", {"*": {"debounce_ms": 5}})
            self.proc = subprocess.Popen([own, "--filter"], env=env, stdout=open("/tmp/log", "w"), stderr=subprocess.STDOUT)
            self.copy()
            if subprocess.run([own, "--renew-filter"], env=env, timeout=5).returncode or asked.exists():
                return False                 # up to date: nothing to do
            own.unlink()
            shutil.copy2("/clickwell-rs", own)
            self.send(self.fake, (1, 0x110, 1))
            new = subprocess.Popen([own, "--renew-filter"], env=env, stdout=subprocess.DEVNULL)
            time.sleep(2.5)
            held = asked.exists()
            self.send(self.fake, (1, 0x110, 0))
            end = time.monotonic() + 2.5
            while time.monotonic() < end:
                self.send(self.fake, (2, 0, 1))
                time.sleep(0.02)
            moving = asked.exists()
            new.wait(4)
            text = asked.read_text().split()
            say("     asked while held:", held, "while moving:", moving, "then:", *text)
            return not held and not moving and text == ["--user", "try-restart", "clickwell-rs-filter.service"]
        finally:
            sysctl.unlink()

    def t_buttons_are_remapped(self):
        self.start({"test-mouse": {"remap": {"BTN_SIDE": {"type": "key", "keys": "ctrl+c"},
                                             "BTN_EXTRA": {"type": "macro", "text": "Hi"},
                                             "BTN_TASK": {"type": "command", "cmd": "touch /tmp/ran-$HOME"},
                                             "BTN_BACK": {"type": "disabled"}}}})
        d = self.copy()
        os.makedirs("/tmp/ran-/", exist_ok=True)
        self.send(self.fake, (1, 0x113, 1), (1, 0x113, 0), (1, 0x116, 1), (1, 0x116, 0), (1, 0x114, 1), (1, 0x114, 0),
                  (1, 0x117, 1), (1, 0x117, 0), gap=0.03)
        want = [(1, 29, 1), (1, 46, 1), (1, 46, 0), (1, 29, 0),
                (1, 42, 1), (1, 35, 1), (1, 35, 0), (1, 42, 0), (1, 23, 1), (1, 23, 0)]
        ok = self.events(d, 0.4) == want
        return ok and os.path.exists("/tmp/ran-/root")

    def t_kill_gives_the_mouse_back(self):
        self.start({"*": {"debounce_ms": 10}})
        d = self.copy()
        self.send(self.fake, (1, 0x111, 1))
        held = self.events(d) == [(1, 0x111, 1)]
        self.stop(9)
        gone = self.events(d)[-1:] == ["gone"]
        self.send(self.fake, (1, 0x111, 0))
        return held and gone and self.usable()

    def t_stop_releases_held_buttons(self):
        self.start({"*": {"debounce_ms": 10}})
        d = self.copy()
        self.send(self.fake, (1, 0x111, 1))
        self.events(d)
        self.proc.send_signal(15)
        got = self.events(d, 1.0)
        self.proc.wait(5)
        self.send(self.fake, (1, 0x111, 0))
        return got == [(1, 0x111, 0), "gone"] and self.usable()

    def t_stop_releases_click_lock(self):
        self.start({"*": {"click_lock_ms": 300}})
        d = self.copy()
        self.send(self.fake, (1, 0x110, 1))
        time.sleep(0.4)
        self.send(self.fake, (1, 0x110, 0))
        locked = self.events(d) == [(1, 0x110, 1)]
        self.proc.send_signal(15)
        got = self.events(d, 1.0)
        return locked and got == [(1, 0x110, 0), "gone"]

    def t_hang_gives_the_mouse_back(self):
        if self.which != "rust":
            return None                      # has no protection to test
        self.start({"*": {"debounce_ms": 10}}, {"CLICKWELL_TEST_HANG": "1"})
        self.copy()
        self.send(self.fake, (1, 0x117, 1), (1, 0x117, 0))      # the test build hangs on this one
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            return False
        return self.usable()

    def t_started_with_a_button_held(self):
        """The desktop saw the press, so it must see the release too."""
        raw = self.node("usb-test/input0")
        self.send(self.fake, (1, 0x110, 1))
        self.start({"*": {"debounce_ms": 10}})
        time.sleep(1.5)
        self.send(self.fake, (1, 0x110, 0))
        seen = self.events(raw, 0.5)
        return seen == [(1, 0x110, 1), (1, 0x110, 0)]

    def t_unplug_and_replug(self):
        self.start({"*": {"debounce_ms": 10}})
        d = self.copy()
        self.fake.close()
        gone = self.events(d, 1.0)[-1:] == ["gone"]
        self.fake = self.mouse()
        d = self.copy(timeout=8)
        self.send(self.fake, (2, 0, 9))
        return gone and d is not None and self.events(d) == [(2, 0, 9)]

    def t_second_mouse_joins(self):
        self.start({"*": {"debounce_ms": 10}})
        self.copy()
        two = self.mouse("usb-test/input9", "Other Mouse")
        try:
            return self.copy(name="Other Mouse", timeout=5) is not None
        finally:
            two.close()

    def t_touchpad_is_left_alone(self):
        pad = self.mouse("i8042/serio1", "Touchpad")
        self.start({"*": {"debounce_ms": 10}})
        self.copy()
        try:
            return self.node("clickwell-debounce", name="Touchpad", timeout=0.5) is None
        finally:
            pad.close()

    def t_nothing_is_lost_at_8000_hz(self):
        self.start({"*": {"debounce_ms": 10}})
        d = self.copy()
        # the reader is a process of its own, or this one's busy loop would hold it up
        r, w = os.pipe()
        if os.fork() == 0:
            os.write(w, str(sum(e[2] for e in self.events(d, 3.0) if e[0] == 2)).encode())
            os._exit(0)
        t = time.monotonic()
        for _ in range(12000):
            self.send(self.fake, (2, 0, 1))
            t += 1 / 8000
            while time.monotonic() < t:
                pass
        got = int(os.read(r, 99))
        os.wait()
        if got != 12000:
            say("     arrived:", got, "of 12000")
        return got == 12000

    # -------------------------------------------------------- numbers
    def delay(self, filtered):
        """Median and 99th percentile, in microseconds, from writing an event to its kernel
        timestamp on the node the desktop would read."""
        import fcntl
        import struct
        if filtered:
            self.start({"*": {"debounce_ms": 1}})
        d = self.copy() if filtered else self.node("usb-test/input0")
        fcntl.ioctl(d.fd, 0x400445A0, struct.pack("i", time.CLOCK_MONOTONIC))
        out = []
        for i in range(3000):
            t0 = time.monotonic()
            self.send(self.fake, (2, 0, 1) if i % 2 else (1, 0x117, 1 - i // 2 % 2))
            time.sleep(0.002)
            try:
                out += [(ev.timestamp() - t0) * 1e6 for ev in d.read() if ev.type != 0][:1]
            except BlockingIOError:
                pass
        out.sort()
        return out[len(out) // 2], out[int(len(out) * 0.99)]

    def cost(self):
        """(proportional memory MB, CPU % idle, wakeups/s idle, CPU % while moving at 1000 Hz)"""
        self.start({"*": {"debounce_ms": 10}})
        self.copy()
        pid = self.proc.pid

        def cpu():
            f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
            return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")

        def switches():
            return sum(int(ln.split()[1]) for ln in open(f"/proc/{pid}/status") if "ctxt_switches" in ln)
        c, s, t = cpu(), switches(), time.monotonic()
        time.sleep(10)
        dt = time.monotonic() - t
        idle, wake = (cpu() - c) / dt * 100, (switches() - s) / dt
        pss = next(int(ln.split()[1]) for ln in open(f"/proc/{pid}/smaps_rollup") if ln.startswith("Pss:")) / 1024
        c, t = cpu(), time.monotonic()
        while time.monotonic() - t < 5:
            self.send(self.fake, (2, 0, 1))
            time.sleep(0.0009)
        return pss, idle, wake, (cpu() - c) / 5 * 100

    def run(self):
        for name in [n for n in dir(self) if n.startswith("t_")]:
            self.fake = self.mouse()
            for old in Path("/root/.config/clickwell").glob("light*"):
                old.unlink()
            time.sleep(0.2)
            try:
                ok = getattr(self, name)()
            except Exception as ex:  # noqa: BLE001
                ok = False
                name += f" ({type(ex).__name__}: {ex})"
            say("skip" if ok is None else "ok  " if ok else "FAIL", self.which, name[2:].replace("_", " "))
            if ok is False:
                say("     log:", open("/tmp/log").read()[-300:].replace("\n", " | "))
            self.stop(9)
            self.fake.close()
            time.sleep(0.1)
        self.fake = self.mouse()
        time.sleep(0.2)
        base = self.delay(False)
        d = self.delay(True)
        self.stop()
        say(f"num  {self.which} added delay: median {d[0] - base[0]:.0f} us, 99% {d[1] - base[1]:.0f} us "
            f"(without filter {base[0]:.0f} / {base[1]:.0f})")
        c = self.cost()
        self.stop()
        self.fake.close()
        say(f"num  {self.which} memory {c[0]:.1f} MB, idle CPU {c[1]:.2f} %, idle wakeups {c[2]:.1f}/s, "
            f"CPU moving at 1000 Hz {c[3]:.1f} %")


def guest():
    try:
        os.makedirs("/tmp", exist_ok=True)
        with open("/uinput.ko", "rb") as f:
            import ctypes
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.syscall(313, f.fileno(), b"", 0):     # finit_module
                say("FAIL rust can't load uinput", os.strerror(ctypes.get_errno()))
        for which in ("rust", "python"):
            Guest(which).run()
        say("done")
    except BaseException as ex:  # noqa: BLE001
        import traceback
        say("FAIL rust driver", repr(ex), traceback.format_exc().replace("\n", " | "))
    time.sleep(0.5)      # let the console finish
    open("/proc/sysrq-trigger", "w").write("b")
    time.sleep(5)


if __name__ == "__main__":
    guest() if "--guest" in sys.argv else sys.exit(host())
