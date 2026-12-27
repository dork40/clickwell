#!/usr/bin/python3
"""Click filter tests with real kernel input devices, inside a throwaway virtual machine.

    /usr/bin/python3 tests/vm/filter_vm.py [--python DIR] [--only WORD,WORD] [--binary FILE]

A uinput mouse made on a normal system is a real mouse to its desktop. So this boots the
installed kernel in qemu with a tiny in-memory system (Python, python-evdev, the two filters)
and does everything there; the host never sees a device. Needs qemu, /dev/kvm and a readable
/boot/vmlinuz-*. Prints one line per check and the measured numbers, for the Rust filter and
for the Python one. With --only just the Rust checks with one of these words in their name; `--only tail`
measures the delay with and without load. --binary takes a filter that was built before, to compare.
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
    binary = REPO / "target/vm/release/clickwell-rs"
    if "--binary" in sys.argv:
        binary = Path(sys.argv[sys.argv.index("--binary") + 1])
    else:
        subprocess.run(["cargo", "build", "-j3", "--release", "-p", "clickwell-cli", "--features", "clickwell-core/fakes",
                        "--target-dir", str(REPO / "target/vm")], cwd=REPO, check=True)
    subprocess.run(["cargo", "build", "-j3", "--release", "-p", "clickwell-core", "--example", "glorious_levels",
                    "--features", "fakes", "--target-dir", str(REPO / "target/vm")], cwd=REPO, check=True)
    mods = Path("/usr/lib/modules") / os.uname().release
    if not mods.is_dir():        # the kernel was updated and this one still runs: test with the new one
        mods = max((p.parent for p in Path("/usr/lib/modules").glob("*/vmlinuz")), key=lambda p: p.stat().st_mtime)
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
        for name in ("uinput", "uhid"):
            ko = next(mods.rglob(name + ".ko*"))
            (root / (name + ".ko")).write_bytes(subprocess.run(["zstd", "-dc", ko], capture_output=True, check=True).stdout
                                                if ko.suffix == ".zst" else ko.read_bytes())
        add("/usr/lib/libinput.so.10")
        shutil.copytree("/usr/share/libinput", root / "usr/share/libinput")
        for w in subprocess.run(["ldd", binary], capture_output=True, text=True).stdout.split():
            if w.startswith("/"):
                add(w)
        shutil.copy2(binary, root / "clickwell-rs")
        shutil.copy2(REPO / "target/vm/release/examples/glorious_levels", root / "glorious_levels")
        shutil.copytree(src / "clickwell", root / "py/clickwell", ignore=shutil.ignore_patterns("__pycache__", "icons"))
        shutil.copy2(__file__, root / "vm.py")
        (root / "only").write_text(sys.argv[sys.argv.index("--only") + 1] if "--only" in sys.argv else "")
        init = root / "init"
        init.write_text("#!/usr/bin/sh\nexport PATH=/usr/bin HOME=/root\nmount -t proc p /proc\nmount -t sysfs s /sys\n"
                        "mount -t devtmpfs d /dev 2>/dev/null\nexec /usr/bin/python3 -B /vm.py --guest\n")
        init.chmod(0o755)
        image = Path(t) / "initramfs"
        files = subprocess.run(["find", ".", "-print0"], cwd=root, capture_output=True).stdout
        with open(image, "wb") as f:
            subprocess.run(["cpio", "--null", "-o", "-H", "newc", "--quiet", "--owner=+0:+0"], cwd=root, input=files, stdout=f, check=True)
        # No huge pages: putting them together stops a growing program (the test's own reader and sender, not
        # the filter) for up to 0.2 s when all cores are busy, and reports go missing on the way.
        p = subprocess.run(["timeout", "900", "qemu-system-x86_64", "-enable-kvm", "-cpu", "host", "-smp", "4", "-m", "2G",
                            "-nodefaults", "-no-reboot", "-display", "none", "-serial", "stdio", "-net", "none",
                            "-kernel", str(kernel), "-initrd", str(image),
                            "-append", "console=ttyS0 quiet panic=-1 transparent_hugepage=never rdinit=/init"],
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
    lines = [ln.strip() for ln in p.stdout.splitlines()]
    shown = [ln[3:] for ln in lines if ln.startswith("@@ ")]
    print("\n".join(shown) or p.stdout[-3000:] + p.stderr)
    done = bool(shown) and shown[-1].startswith("done")
    return 0 if done and not any(ln.startswith("FAIL rust") for ln in shown) else 1


# ------------------------------------------------------------------ inside
def say(*a):
    print("\n@@", *a, flush=True)


class UsbMouse:
    """A mouse made through /dev/uhid. Unlike a uinput one it isn't virtual to libinput, which debounces
    it like the real thing."""
    PHYS = "usb-test/hid"
    PARTS = bytes.fromhex("05010902a1010901a1000509190129051500250195057501810295017503810105010930093115812"
                          "57f750895028106c0c0")

    def __init__(self):
        import struct
        self.fd = os.open("/dev/uhid", os.O_RDWR)
        os.write(self.fd, struct.pack("<I128s64s64sHHIIII4096s", 11, b"Hid Mouse", self.PHYS.encode(), b"",
                                      len(self.PARTS), 3, 0x1234, 0x78, 0, 0, self.PARTS))

    def left(self, down):
        os.write(self.fd, bytes([12, 0, 0, 0, 3, 0, down, 0, 0]).ljust(4 + 2 + 4096, b"\0"))

    def close(self):
        os.close(self.fd)


class GloriousMouse:
    """A Glorious Model I 2 Wireless, on its cable or through its receiver: both parts, with the real mouse's
    own descriptors. Takes settings like the real one and writes down what comes and when; asking it for
    a report is counted, because the real one hangs on that."""
    NAME = "GLORIOUS Model I 2 Wireless"
    KEYS = bytes.fromhex("05010906a101050719e029e71500250175019508810295017508810195057501050819012905910295017503910195"
                         "067508150026ff00050719002aff008100c0")
    MAIN = bytes.fromhex("0600ff0901a10125ff7508953f85030901b102c005010902a10185010901a100050919012907150025019507750181"
                         "0295017501810105010930093116018026ff7f75109502810609381581257f7508950181060601ff09f175089505150026ff"
                         "008100c0c0050c0901a101850419002a9c021500269c02751095018100c005010980a10185051a81002a8300150025017501"
                         "9503810295058101c00600ff0a00ffa1018506150026ff000930750895078102c0")

    def __init__(self, link, answer=lambda n: 0):
        import struct
        import threading
        self.got, self.asked, self.answer = [], 0, answer
        product, self.phys = {"cable": (0x821A, "usb-glorious-1"), "receiver": (0x821D, "usb-glorious-2")}[link]
        self.fds = []
        for i, parts in enumerate((self.KEYS, self.MAIN)):
            fd = os.open("/dev/uhid", os.O_RDWR)
            os.write(fd, struct.pack("<I128s64s64sHHIIII4096s", 11, self.NAME.encode(), f"{self.phys}/input{i}".encode(), b"",
                                     len(parts), 3, 0x093A, product, 0, 0, parts))
            self.fds.append(fd)
        self.over = False
        self.threads = [threading.Thread(target=self.serve, args=(fd, i)) for i, fd in enumerate(self.fds)]
        for t in self.threads:
            t.start()
        time.sleep(0.4)

    def serve(self, fd, part):
        import select
        import struct
        while not self.over:
            if not select.select([fd], [], [], 0.05)[0]:
                continue
            e = os.read(fd, 4380)
            kind = struct.unpack_from("<I", e)[0]
            if kind == 13:                   # UHID_SET_REPORT: id, number, type, size, data
                ident, number, sort, size = struct.unpack_from("<IBBH", e, 4)
                self.got.append((time.monotonic(), part, number, sort, e[12:12 + size]))
                error = self.answer(len(self.got))
                os.write(fd, struct.pack("<IIH", 14, ident, error).ljust(4380, b"\0"))
            elif kind == 9:                  # UHID_GET_REPORT
                self.asked += 1
                os.write(fd, struct.pack("<IIHH", 10, struct.unpack_from("<I", e, 4)[0], 5, 0).ljust(4380, b"\0"))

    def send(self, report):
        import struct
        os.write(self.fds[1], struct.pack("<IH", 12, len(report)) + report.ljust(4096, b"\0"))

    def move(self, x, y=0, buttons=0):
        import struct
        self.send(struct.pack("<BBhhb5x", 1, buttons, x, y, 0))

    def take(self):
        """What came since the last time, as hex without the zeros at the end; anything odd is said."""
        got, self.got = self.got, []
        self.times = [t for t, *_ in got]
        odd = [g[1:4] + (len(g[4]),) for g in got if g[1:4] != (1, 3, 0) or len(g[4]) != 64]
        return [g[4].rstrip(b"\0").hex() for g in got] + [f"odd {o}" for o in odd]

    def node(self):
        """Its settings part under /dev, found by where it is plugged in."""
        for h in Path("/sys/class/hidraw").iterdir():
            if f"HID_PHYS={self.phys}/input1\n" in (h / "device/uevent").read_text():
                return Path("/dev") / h.name

    def close(self):
        if not self.over:
            self.over = True
            for t in self.threads:
                t.join()
            for fd in self.fds:
                os.close(fd)
            time.sleep(0.3)


def libinput_presses(node, ready, until):
    """What a desktop gets from this device: [(seconds, pressed)] of its buttons, read with the real
    libinput. `ready` is called when it listens; ends when `until` is readable."""
    import ctypes as c
    import select
    # libinput asks udev what a device is; without a udev running, this is its answer
    st = os.stat(node)
    Path("/run/udev/data").mkdir(parents=True, exist_ok=True)
    Path(f"/run/udev/data/c{os.major(st.st_rdev)}:{os.minor(st.st_rdev)}").write_text("I:1\nE:ID_INPUT=1\nE:ID_INPUT_MOUSE=1\n")
    lib = c.CDLL("libinput.so.10")
    opener = c.CFUNCTYPE(c.c_int, c.c_char_p, c.c_int, c.c_void_p)(lambda p, f, _: os.open(p, f))
    closer = c.CFUNCTYPE(None, c.c_int, c.c_void_p)(lambda fd, _: os.close(fd))

    class Interface(c.Structure):
        _fields_ = [("open", type(opener)), ("close", type(closer))]
    how = Interface(opener, closer)
    for name, res, args in (("path_create_context", c.c_void_p, [c.c_void_p, c.c_void_p]),
                            ("path_add_device", c.c_void_p, [c.c_void_p, c.c_char_p]),
                            ("get_fd", c.c_int, [c.c_void_p]), ("dispatch", c.c_int, [c.c_void_p]),
                            ("get_event", c.c_void_p, [c.c_void_p]), ("event_get_type", c.c_int, [c.c_void_p]),
                            ("event_get_pointer_event", c.c_void_p, [c.c_void_p]),
                            ("event_pointer_get_time_usec", c.c_uint64, [c.c_void_p]),
                            ("event_pointer_get_button_state", c.c_int, [c.c_void_p]), ("event_destroy", None, [c.c_void_p])):
        f = getattr(lib, "libinput_" + name)
        f.restype, f.argtypes = res, args
    li = lib.libinput_path_create_context(c.byref(how), None)
    assert lib.libinput_path_add_device(li, node.encode()), "libinput doesn't take " + node
    lib.libinput_dispatch(li)
    ready()
    out, over = [], False
    while not over:
        over = until in select.select([lib.libinput_get_fd(li), until], [], [])[0]
        lib.libinput_dispatch(li)
        while ev := lib.libinput_get_event(li):
            if lib.libinput_event_get_type(ev) == 402:       # LIBINPUT_EVENT_POINTER_BUTTON
                p = lib.libinput_event_get_pointer_event(ev)
                out.append((lib.libinput_event_pointer_get_time_usec(p) / 1e6, lib.libinput_event_pointer_get_button_state(p)))
            lib.libinput_event_destroy(ev)
    return out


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
        for ms in (1, 12, 25, 30):
            self.write("settings.json", {"*": {"debounce_ms": ms}})
            time.sleep(0.3)
            calm = self.feel(d, f"healthy switch, {ms} ms", [[(1, 70), (0, 90)]] * 60)
            fast = self.feel(d, f"15 clicks a second, {ms} ms", [[(1, 32), (0, 34.6)]] * 60)
            double = self.feel(d, f"double-clicks, {ms} ms", [[(1, 60), (0, 70)], [(1, 60), (0, 300)]] * 15)
            for r in (calm, fast, double):
                if r[:2] != (0, 0) or r[2] > 3 or r[4] > 3:
                    return False
        return True

    def two_fingers(self, mouse, node, fingers):
        """Presses sent on one button, given as (a second, ms the button is up in between), and how many of
        each kind reach a desktop."""
        (r, w), (stop, end), (ready, go) = os.pipe(), os.pipe(), os.pipe()
        if os.fork() == 0:
            try:
                got = libinput_presses(node, lambda: os.write(go, b"1"), stop)
            except BaseException as ex:  # noqa: BLE001
                got = repr(ex)
                os.write(go, b"1")
            os.write(w, json.dumps(got).encode())
            os._exit(0)
        os.close(w)
        os.read(ready, 1)
        time.sleep(0.3)
        spans, t = [], time.monotonic()

        def edge(down, ms):
            nonlocal t
            while (left := t - time.monotonic()) > 0:
                time.sleep(max(0.0, left - 0.0003))
            mouse.left(down)
            t += ms / 1000
        for rate, up in fingers:
            start = t
            for _ in range(self.PRESSES):
                edge(1, 1000 / rate - up)
                edge(0, up)
            t += 0.4
            spans.append((start - 0.05, t - 0.2))
        time.sleep(0.5)
        os.write(end, b"1")
        with os.fdopen(r) as f:
            got = json.loads(f.read())
        os.wait()
        for fd in (stop, end, ready, go):
            os.close(fd)
        if isinstance(got, str):
            raise RuntimeError(got)
        self.stuck = sum(1 if v else -1 for _, v in got) != 0
        return [sum(v == 1 and a <= at < b for at, v in got) for a, b in spans]

    PRESSES = 40

    def t_butterfly_clicks_all_arrive(self):
        """Two fingers taking turns on one button. Without the filter libinput takes presses that close
        together for one; in butterfly mode each has to arrive, and none that wasn't made."""
        if self.which != "rust":
            return None
        fingers = [(rate, up) for rate in (15, 20, 25) for up in (5, 10, 20, 30)]
        mouse, n = UsbMouse(), self.PRESSES
        try:
            real = self.node(mouse.PHYS, name="Hid Mouse").path
            res = {"off": self.two_fingers(mouse, real, fingers)}
            self.start({"*": {"debounce_ms": 30}})
            copy = self.copy(name="Hid Mouse").path
            res["single, 30 ms"] = self.two_fingers(mouse, copy, fingers)
            self.write("settings.json", {"*": {"debounce_ms": 0, "debounce_kept": 30, "butterfly": True}})
            time.sleep(0.3)
            res["butterfly"] = self.two_fingers(mouse, copy, fingers)
            stuck = self.stuck
            m = next(m for m in json.loads(Path("/tmp/clickwell-filter").read_text())["mice"] if m["name"] == "Hid Mouse")
            for mode, got in res.items():
                say(f"num  {mode}: of {n} presses arrived:",
                    ", ".join(f"{rate}/s {up} ms up {g}" for (rate, up), g in zip(fingers, got)))
            all_ = 2 * len(fingers) * n
            say("     the filter counted", m["clicks"], "passed", m["passed"], "stopped", m["stopped"])
            # the gaps of 10 ms show that this mouse is treated like a real one
            return res["butterfly"] == [n] * len(fingers) and not stuck and res["off"][1] < n and m["clicks"] == all_
        finally:
            mouse.close()

    def t_butterfly_is_instant(self):
        if self.which != "rust":
            return None
        self.start({"*": {"debounce_ms": 0, "butterfly": True}})
        d = self.copy()
        for rate, up in ((15, 5), (20, 10), (25, 5), (25, 30)):
            r = self.feel(d, f"butterfly, {rate} a second, {up} ms up", [[(1, 1000 / rate - up), (0, up)]] * 80)
            if r[:2] != (0, 0) or r[2] > 3 or r[4] > 8:
                return False
        return True

    def t_the_click_mode_changes_with_a_button_held_and_survives_a_restart(self):
        if self.which != "rust":
            return None
        L, env = 0x110, {**os.environ, "CLICKWELL_NO_SERVICE": "1"}
        self.start({"*": {"debounce_ms": 45}})
        d = self.copy()

        def mode(to):
            t = subprocess.run(["/clickwell-rs", "--click-mode", to], env=env, capture_output=True, text=True).stdout
            time.sleep(0.15)
            return t.strip()

        def two(up):
            """Presses that arrive of two, this far apart."""
            for v, ms in ((1, 50), (0, up), (1, 50), (0, 150)):
                self.send(self.fake, (1, L, v))
                time.sleep(ms / 1000)
            return self.events(d).count((1, L, 1))
        first = two(15)
        self.send(self.fake, (1, L, 1))
        said = [mode("toggle"), mode("toggle"), mode("toggle")]
        held = self.events(d)
        self.send(self.fake, (1, L, 0))
        after = self.events(d)
        second = two(15)
        self.stop()
        self.proc = subprocess.Popen(["/clickwell-rs", "--filter"], stdout=open("/tmp/log", "w"), stderr=subprocess.STDOUT)
        d = self.copy()
        third = two(15)
        back = mode("single")
        fourth = two(15)
        kept = json.loads(Path("/root/.config/clickwell/settings.json").read_text())["*"]
        say("     said", *said, "| arrived of 2:", first, second, "after a restart", third, "single again", fourth, "|", json.dumps(kept))
        return said == ["butterfly", "single", "butterfly"] and held == [(1, L, 1)] and after == [(1, L, 0)] \
            and (first, second, third, fourth) == (1, 2, 2, 1) and back == "single" and kept["debounce_ms"] == 45

    def t_the_longest_time_blocks_a_double_click_on_purpose(self):
        """And the click test in the window hears about each press."""
        if self.which != "rust":
            return None
        self.start({"*": {"debounce_ms": 80}})
        d, got = self.copy(), []
        for ms in (80, 300):
            self.write("settings.json", {"*": {"debounce_ms": ms}})
            time.sleep(0.6)
            self.edges(d, (1, 60), (0, 120), (1, 60), (0, 200))
            time.sleep(0.2)
            got.append(json.loads(Path("/tmp/clickwell-filter").read_text())["mice"][0]["recent"][-2:])
        say("     the window is told:", json.dumps(got))
        return [[c[2] for c in g] for g in got] == [[True, True], [True, False]] and all(118 < g[1][1] < 125 for g in got)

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

    def t_without_a_time_as_strict_as_the_desktop(self):
        """libinput removes 25 ms bounces from real mice but not from virtual ones, so the filter has to when
        it runs for something else."""
        self.start({"*": {"debounce_ms": 0, "remap": {"BTN_TASK": {"type": "disabled"}}}})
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
        self.write("settings.json", {"*": {"debounce_ms": 0}})      # nothing left to do: the mouse goes back
        gone = self.events(d, 1.0)[-1:] == ["gone"]
        back, runs = self.usable(), self.proc.poll() is None
        say(f"     first {first == two}, second {second == two[:2]}, copy gone {gone}, mouse back {back}, still runs {runs}")
        return first == two and second == two[:2] and gone and back and runs \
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

    def t_a_colour_nobody_picked_waits_for_a_long_rest(self):
        """Left over, or the power profile's. Storing takes the mouse 0.6 to 1.4 s, in which it doesn't
        move the pointer."""
        if self.which != "rust":
            return None
        parts, tape = self.haste(), Path("/tmp/wire")
        tape.write_text("")
        Path("/tmp/clickwell-light-now").unlink(missing_ok=True)
        self.write("lighting.json", {"color": "ff0000", "brightness": 100, "effect": "solid"})
        Path("/root/.config/clickwell/light-unsaved").write_text("ff0000")
        try:
            self.proc = subprocess.Popen(["/clickwell-rs", "--store-light"], env={**os.environ, "CLICKWELL_TEST_WIRE": str(tape)},
                                         stdout=open("/tmp/log", "w"), stderr=subprocess.STDOUT)
            end = time.monotonic() + 5
            while time.monotonic() < end:
                self.send(parts[0], (2, 0, 1))
                time.sleep(0.02)
            self.send(parts[0], (1, 0x110, 1))
            time.sleep(4.5)                  # a button held, nothing moves
            early = tape.read_text().split()
            self.send(parts[0], (1, 0x110, 0))
            t = time.monotonic()
            self.proc.wait(40)
            took = time.monotonic() - t
            all_ = tape.read_text().split()
            say("     tape:", *all_, f"stored {took:.1f} s after the last touch")
            return not early and all_ == ["store:ff0000"] and 18 < took < 24 \
                and not Path("/root/.config/clickwell/light-unsaved").exists()
        finally:
            for p in parts:
                p.close()

    def t_a_picked_colour_is_stored_once_and_nothing_else_is_sent(self):
        """`--light`, which does what a click on a colour or on the light's switch in the window does.
        Direct frames slow the pointer down for two seconds, so there must be none."""
        if self.which != "rust":
            return None
        parts, tape = self.haste(), Path("/tmp/wire")
        light = Path("/root/.config/clickwell/lighting.json")
        env = {**os.environ, "CLICKWELL_TEST_WIRE": str(tape)}
        self.write("lighting.json", {"color": "ffffff", "brightness": 100, "effect": "solid"})

        def pick(*choices, moving, gap=0.3):
            """Seconds from the last choice to the store, everything sent until four seconds later,
            and the effect in lighting.json."""
            tape.write_text("")

            def go_on(seconds, until=lambda: False):
                end = time.monotonic() + seconds
                while time.monotonic() < end and not until():
                    if moving:
                        self.send(parts[0], (2, 0, 1))
                    time.sleep(0.005)
            for i, c in enumerate(choices):
                if i:
                    go_on(gap)
                t = time.monotonic()
                subprocess.run(["/clickwell-rs", "--light", *c], env=env, check=True)
            go_on(8, lambda: tape.read_text())
            took = time.monotonic() - t
            go_on(4)
            return took, tape.read_text().split(), json.loads(light.read_text())
        try:
            red, blue, many = ["ff0000"], ["0000ff", "50"], [[f"{i:02x}0000"] for i in range(16, 26)]
            res = [pick(red, moving=True), pick(blue, moving=False), pick(*many, blue, moving=True),
                   pick(*many, red, moving=False), pick(["off"], moving=True), pick(red, moving=True),
                   pick(["off"], moving=False), pick(red, moving=False)]
            for r in res:
                say(f"     stored {r[0]:.2f} s after the last choice; sent:", *r[1])
            want = ["ff0000", "000080", "000080", "ff0000", "000000", "ff0000", "000000", "ff0000"]
            slow = [0, 2, 4, 5]
            return [r[1] for r in res] == [["store:" + c] for c in want] \
                and all((1.8 < r[0] < 2.6) if i in slow else (0.6 < r[0] < 1.4) for i, r in enumerate(res)) \
                and res[1][2] == {"color": "0000ff", "brightness": 50, "effect": "solid"} \
                and (res[4][2]["effect"], res[4][2]["color"], res[5][2]["effect"]) == ("off", "ff0000", "solid") \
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

    def t_a_runaway_loop_freezes_nothing_and_gives_the_mouse_back(self):
        """With realtime priority it takes its core completely, until the kernel ends it."""
        if self.which != "rust":
            return None                      # has no protection to test
        self.start({"*": {"debounce_ms": 10}}, {"CLICKWELL_TEST_HANG": "1"})
        self.copy()
        for t in os.listdir(f"/proc/{self.proc.pid}/task"):
            os.sched_setaffinity(int(t), {1})
        r, w = os.pipe()
        if (other := os.fork()) == 0:        # an ordinary program on the same core
            os.sched_setaffinity(0, {1})
            end, last, longest = time.monotonic() + 3, time.monotonic(), 0
            while last < end:
                now = time.monotonic()
                longest, last = max(longest, now - last), now
            os.write(w, str(longest).encode())
            os._exit(0)
        time.sleep(0.5)
        t = time.monotonic()
        self.send(self.fake, (1, 0x117, 1), (1, 0x117, 0))      # the test build hangs on this one
        try:
            code = self.proc.wait(5)
        except subprocess.TimeoutExpired:
            return False
        took, stood = time.monotonic() - t, float(os.read(r, 99))
        os.waitpid(other, 0)
        say(f"     ended by signal {-code} after {took:.2f} s; a program on the same core stood still for {stood:.2f} s")
        return code == -24 and took < 1 and 0.1 < stood < 0.5 and self.usable()

    def without_rights(self, env=None):
        """Started by a user who may use the devices but gets no priority."""
        import resource
        Path("/tmp/u/.config/clickwell").mkdir(parents=True, exist_ok=True)
        Path("/tmp/u/.config/clickwell/settings.json").write_text('{"*": {"debounce_ms": 10}}')
        os.makedirs("/tmp/u/run", exist_ok=True)
        for p in ("/tmp/u", "/tmp/u/run", "/tmp/u/.config", "/tmp/u/.config/clickwell"):
            os.chmod(p, 0o777)
        for p in ("/dev/uinput", *Path("/dev/input").glob("event*")):
            os.chmod(p, 0o666)

        def less():
            for what in (resource.RLIMIT_RTPRIO, resource.RLIMIT_NICE):
                resource.setrlimit(what, (0, 0))
            os.setgroups([])
            os.setgid(65534)
            os.setuid(65534)
        env = {**os.environ, "HOME": "/tmp/u", "XDG_RUNTIME_DIR": "/tmp/u/run", **(env or {})}
        self.proc = subprocess.Popen(["/clickwell-rs", "--filter"], env=env, cwd="/", preexec_fn=less,
                                     stdout=open("/tmp/log", "w"), stderr=subprocess.STDOUT)

    def t_without_the_right_to_priority_all_goes_on(self):
        if self.which != "rust":
            return None
        self.without_rights({"CLICKWELL_TEST_HANG": "1"})
        d = self.copy()
        click = [(1, 0x110, 1), (2, 0, 5), (1, 0x110, 0)]
        self.send(self.fake, *click, gap=0.04)
        works = self.events(d) == click and "ordinary priority" in open("/tmp/log").read()
        self.send(self.fake, (1, 0x117, 1), (1, 0x117, 0))
        try:
            code = self.proc.wait(5)
        except subprocess.TimeoutExpired:
            return False
        return works and code == -14 and self.usable()          # here it is the alarm that ends a hang

    def t_only_the_input_thread_goes_first(self):
        """The rest, and the programs that buttons start, stay ordinary and without its limit."""
        if self.which != "rust":
            return None
        what = "import os, resource; open(\"/tmp/child\", \"w\").write(repr((os.sched_getscheduler(0), " \
               "resource.getrlimit(resource.RLIMIT_RTTIME))))"
        cmd = f"/usr/bin/python3 -c '{what}'"
        self.start({"*": {"debounce_ms": 10, "remap": {"BTN_TASK": {"type": "command", "cmd": cmd}}}})
        self.copy()
        self.send(self.fake, (1, 0x117, 1), (1, 0x117, 0), gap=0.04)
        time.sleep(0.7)
        base = Path(f"/proc/{self.proc.pid}/task")
        have = {(base / t / "comm").read_text().strip(): os.sched_getscheduler(int(t)) & 0xFF for t in os.listdir(base)}
        child = Path("/tmp/child").read_text()
        say("     threads:", json.dumps(have), "a program started by a button:", child)
        return have.pop("input") == 1 and set(have.values()) == {0} and child == "(0, (-1, -1))"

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

    def stream(self, node, rate, seconds, clicks=False, fd=None):
        """Movement at this rate, each report different; with `clicks` every 15th is a button instead.
        What was sent and what a desktop gets, each as [(seconds, report)], by the kernel's clock."""
        import fcntl
        import gc
        import select
        import struct
        n = int(rate * seconds)
        reports = []
        for i in range(n):
            if clicks and i % 15 == 0:       # two buttons, each 30 ms down and 30 ms up
                k = i // 15 % 4
                reports.append(((1, 0x110 + k % 2, int(k < 2)),))
            else:
                reports.append(((2, 0, i % 500 + 1), (2, 1, -(i % 7) - 1)))
        event = struct.Struct("qqHHi")
        raw = [b"".join(event.pack(0, 0, *e) for e in (*rep, (0, 0, 0))) for rep in reports]
        r, w = os.pipe()
        if os.fork() == 0:
            # the reader and the sender go before the filter and any load: they only stand for the mouse and
            # the desktop, and their own delays aren't what is measured
            os.sched_setscheduler(0, os.SCHED_FIFO, os.sched_param(50))
            fcntl.ioctl(node.fd, 0x400445A0, struct.pack("i", time.CLOCK_MONOTONIC))
            got, part, missed, end = [], [], False, time.monotonic() + seconds + 1.5
            gc.disable()
            while (left := end - time.monotonic()) > 0:
                if not select.select([node.fd], [], [], left)[0]:
                    continue
                for s, us, t, c, v in event.iter_unpack(os.read(node.fd, 24 * 256)):
                    if t == 0 and c == 3:            # SYN_DROPPED: this reader was too slow, not the filter
                        missed = True
                    elif t == 0:
                        got.append((s + us / 1e6, part))
                        part = []
                    else:
                        part.append((t, c, v))
            with os.fdopen(w, "w") as f:
                json.dump([got, missed], f)
            os._exit(0)
        os.close(w)
        time.sleep(0.3)
        ui, sent = fd or self.fake.fd, []
        os.sched_setscheduler(0, os.SCHED_FIFO, os.sched_param(60))
        try:
            t = time.monotonic()
            for b in raw:
                while (left := t - time.monotonic()) > 0:
                    if rate <= 1000:
                        time.sleep(left)
                sent.append(time.monotonic())
                os.write(ui, b)
                t += 1 / rate
        finally:
            os.sched_setscheduler(0, os.SCHED_OTHER, os.sched_param(0))
        with os.fdopen(r) as f:
            got, self.missed = json.load(f)
        os.wait()
        got = [(t, tuple(map(tuple, rep))) for t, rep in got]
        if self.missed or len(got) != n:
            # where: the start of a run is the test's own (its reader isn't ready), the middle is not
            j = next((i for i, (a, b) in enumerate(zip(reports, got)) if a != b[1]), min(n, len(got)))
            after = max((b[0] - a[0] for a, b in zip(got, got[1:])), default=0)
            say(f"     {n - len(got)} of {n} reports missing, the first is number {j}, longest pause {after * 1000:.1f} ms,",
                "the reader missed some" if self.missed else "the reader missed none")
        return list(zip(sent, reports)), got

    def t_every_report_arrives_unchanged_at_1000_and_8000_hz(self):
        """One to one, in order, with every count: nothing lost, merged, split or smoothed."""
        self.start({"*": {"debounce_ms": 10}})
        d = self.copy()
        for rate, seconds in ((1000, 3), (8000, 1.5)):
            sent, got = self.stream(d, rate, seconds)
            same = [r for _, r in sent] == [r for _, r in got]
            say(f"     {rate} Hz: {len(sent)} reports sent, {len(got)} arrived, the same: {same}")
            if not same:
                return False
        return True

    # -------------------------------------------------------- Glorious Model I 2 Wireless
    # made with the reference builder of github.com/Krodity/glorious-i2 (MIT), zeros at the end left out
    WANT = {
        "cable": {
            "levels": ["0304fa010105010a03000000000000000800ffa40d00000013000102030000002100ff2626000000400018b30a0000000802ba01ff", "0301fa01"],
            "light": ["0302fa01040a0c010a0c000000000000ff7a3c", "0301fa01"],
        },
        "receiver": {
            "levels": ["0304fb00010105010a03000800ffa40d", "0304fb010113000102032100ff2626", "0304fb0201400018b30a0802ba01ff", "0304fb0301", "0301fb01"],
            "light": ["0302fb0001040a0c010a0cff7a3c", "0302fb010104", "0302fb020104", "0301fb01"],
        },
    }
    LEVELS = ["500", "1", "400:ffa40d", "950:010203", "1650:ff2626", "3200:18b30a", "26000:ba01ff"]
    SENT = Path("/root/.config/clickwell/glorious-i2.json")

    def tell(self, *cmd, **kw):
        """A program's last line and its exit code."""
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=30, **kw)
        return (p.stdout.strip().splitlines() or [""])[-1], p.returncode

    def glorious_light(self, **kw):
        return self.tell("/clickwell-rs", "--light", "ff7a3c", "60", **kw)

    def t_glorious_gets_the_right_bytes_on_cable_and_receiver(self):
        if self.which != "rust":
            return None
        ok = True
        for link, want in self.WANT.items():
            self.SENT.unlink(missing_ok=True)
            m = GloriousMouse(link)
            try:
                for what, run in (("light", self.glorious_light), ("levels", lambda: self.tell("/glorious_levels", *self.LEVELS))):
                    self.SENT.unlink(missing_ok=True)       # the first of its kind also picks the profile
                    said, got = run(), m.take()
                    gaps = [round((b - a) * 1000) for a, b in zip(m.times, m.times[1:])]
                    least = {"light": 100 if link == "cable" else 120, "levels": 150}[what]
                    fine = got == want[what] and said[1] == 0 and all(g >= least for g in gaps) and self.SENT.exists()
                    say(f"     {link} {what}: {len(got)} reports, ms between them {gaps}, as wanted: {fine}")
                    if not fine:
                        say("     got", *got, "said", *said)
                    ok &= fine
                ok &= m.asked == 0
                say(f"     asked for a report {m.asked} times")
            finally:
                m.close()
        return ok

    def t_glorious_hears_nothing_until_something_is_changed(self):
        if self.which != "rust":
            return None
        self.SENT.unlink(missing_ok=True)
        self.write("lighting.json", {"color": "00ff00", "brightness": 100, "effect": "solid", "soft_effect": "rainbow"})
        m, daemon = GloriousMouse("receiver"), None
        try:
            self.start({"*": {"debounce_ms": 10}})
            daemon = subprocess.Popen(["/clickwell-rs", "--daemon"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(3)
            before = json.loads(self.tell("/clickwell-rs", "--battery")[0] or "[]")
            m.send(bytes([6, 0xF6, 2]).ljust(8, b"\0"))      # other messages aren't a charge
            m.send(bytes([6, 0xFB, 58, 1]).ljust(8, b"\0"))
            time.sleep(0.5)
            after = json.loads(self.tell("/clickwell-rs", "--battery")[0] or "[]")
            for cmd in ("--health", "--status"):
                self.tell("/clickwell-rs", cmd)
            got = m.take()
            say("     sent:", got or "nothing", "| asked", m.asked, "| battery", json.dumps(before), "then", json.dumps(after))
            return got == [] and m.asked == 0 and before == [] and [b["percent"] for b in after] == [58]
        finally:
            if daemon:
                daemon.kill()
                daemon.wait()
            m.close()

    def t_glorious_with_cable_and_receiver_is_one_mouse(self):
        if self.which != "rust":
            return None
        near, far = GloriousMouse("receiver"), GloriousMouse("cable")
        try:
            said = self.tell("/glorious_levels", *self.LEVELS)       # says so if there are two
            both = (far.take(), near.take())
            far.close()
            self.SENT.unlink()
            after = self.tell("/glorious_levels", *self.LEVELS)
            say("     with both:", *said, "| after pulling the cable:", *after)
            return said == after == ("sent", 0) and both == (self.WANT["cable"]["levels"], []) \
                and near.take() == self.WANT["receiver"]["levels"]
        finally:
            near.close()
            far.close()

    def t_glorious_without_permission_or_unplugged_says_so(self):
        if self.which != "rust":
            return None
        m, res = GloriousMouse("receiver"), {}
        try:
            self.SENT.unlink(missing_ok=True)
            os.makedirs("/tmp/nobody", exist_ok=True)
            os.chmod("/tmp/nobody", 0o777)
            os.chmod(m.node(), 0o600)
            env = {**os.environ, "HOME": "/tmp/nobody"}
            res["no permission"] = self.tell("/glorious_levels", *self.LEVELS, user=65534, group=65534, extra_groups=[], env=env)
            none = m.take()
            os.chmod(m.node(), 0o666)        # what the udev rule does for whoever sits there
            res["with it"] = self.tell("/glorious_levels", *self.LEVELS, user=65534, group=65534, extra_groups=[], env=env)
            some = m.take() == self.WANT["receiver"]["levels"]
            m.answer = lambda n: 5 if n == 2 else 0
            res["second part refused"] = self.tell("/glorious_levels", *self.LEVELS)
            two = len(m.take())
            m.answer = lambda n: 0
            p = subprocess.Popen(["/glorious_levels", *self.LEVELS], stdout=subprocess.PIPE, text=True)
            while not m.got:
                time.sleep(0.005)
            m.close()                        # pulled out after the first part
            res["pulled out"] = (p.communicate(timeout=20)[0].strip(), p.returncode)
            cut = len(m.take())
            res["not there"] = self.tell("/glorious_levels", *self.LEVELS)
            say("     ", json.dumps(res), "| parts that came:", len(none), two, cut, "| remembered:", self.SENT.exists())
            half = "the mouse was plugged in or out meanwhile and may have only a part of it"
            return none == [] and some and (two, cut) == (2, 1) and not self.SENT.exists() \
                and res["no permission"] == ("no permission (the udev rule is missing)", 1) and res["with it"] == ("sent", 0) \
                and res["second part refused"] == res["pulled out"] == (half, 1) and res["not there"] == ("no mouse", 1)
        finally:
            m.close()

    def t_glorious_writes_do_not_disturb_the_filter(self):
        """1000 movements a second and clicks go through the filter while levels and colours are written."""
        if self.which != "rust":
            return None
        import threading
        m = GloriousMouse("cable")
        try:
            self.start({"*": {"debounce_ms": 10}})
            d = self.copy(name=m.NAME + " Mouse")     # the kernel names its parts
            pid, stop, out = self.proc.pid, threading.Event(), []

            def listen():
                while not stop.is_set():
                    out.extend(self.events(d, 0.05))
            t = threading.Thread(target=listen)
            t.start()
            writer = subprocess.Popen(["/usr/bin/sh", "-c", "for i in 1 2 3; do /glorious_levels " + " ".join(self.LEVELS)
                                       + "; /clickwell-rs --light ff7a3c 60; done"], stdout=subprocess.DEVNULL)
            n, held, clicks, at = 0, 0, 0, time.monotonic()
            while writer.poll() is None:
                if n % 100 == 0:
                    held ^= 1
                    clicks += held
                m.move(1, 0, held)
                n += 1
                at += 0.001
                time.sleep(max(0.0, at - time.monotonic()))
            m.move(0, 0, 0)
            time.sleep(0.3)
            stop.set()
            t.join()
            moved = sum(e[2] for e in out if e[:2] == (2, 0))
            down = out.count((1, 0x110, 1))
            got = len(m.take())
            say(f"     {got} reports written; moved {moved} of {n}, clicks {down} of {clicks}; same filter still runs:",
                self.proc.poll() is None and self.proc.pid == pid)
            return got == 9 and (moved, down) == (n, clicks) and self.proc.poll() is None and "gone" not in out
        finally:
            m.close()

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

    @staticmethod
    def stolen():
        """In 10 ms: how long a core of this machine wanted to run and the host had other work. A busy host
        makes delays here that aren't the filter's."""
        return int(open("/proc/stat").readline().split()[8])

    def t_tail(self):
        """The rare slow events, in µs from the mouse to the desktop, on a quiet machine and with twice as many
        busy programs as cores. Without the filter as well: that much isn't ours."""
        ok = True
        for filtered in (False, True):
            if filtered:
                self.start({"*": {"debounce_ms": 12}})
            d = self.copy() if filtered else self.node("usb-test/input0")
            for load in (False, True):
                busy = [subprocess.Popen(["/usr/bin/python3", "-c", "while 1: pass"])
                        for _ in range(2 * os.cpu_count() if load else 0)]
                time.sleep(1)
                try:
                    for _ in range(3):
                        steal = self.stolen()
                        sent, got = self.stream(d, 1000, 30, clicks=True)
                        steal = self.stolen() - steal
                        if not self.missed:
                            break
                        say("     the test's own reader was held up and missed reports; once more")
                finally:
                    for p in busy:
                        p.kill()
                        p.wait()
                same = [r for _, r in sent] == [r for _, r in got]
                ok &= same
                for what, kind in (("movement", 2), ("clicks", 1)):
                    v = sorted((g[0] - s[0]) * 1e6 for s, g in zip(sent, got) if s[1][0][0] == kind)
                    q = [v[len(v) // 2], v[int(len(v) * 0.99)], v[int(len(v) * 0.999)], v[-1]]
                    say(f"num  {'filter ' if filtered else 'without'} {'all cores busy' if load else 'quiet         '} "
                        f"{what:8}: median {q[0]:4.0f}, 99 % {q[1]:4.0f}, 99.9 % {q[2]:5.0f}, worst {q[3]:5.0f} us "
                        f"({len(v)} reports, arrived one to one: {same}, "
                        f"the host kept a core for itself {steal * 10} ms)")
        if self.which == "rust":
            time.sleep(1.2)
            m = json.loads(Path("/tmp/clickwell-filter").read_text())["mice"][0]
            say("     the filter's own numbers (median, 99 %, 99.9 %, worst, reports):", m.get("added_us"))
        return ok

    def cost(self):
        """(proportional memory MB, CPU % idle, wakeups/s idle, CPU % while moving at 1000 Hz)"""
        self.start({"*": {"debounce_ms": 10}})
        self.copy()
        pid = self.proc.pid

        def cpu():
            f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
            return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")

        def switches():
            return sum(int(ln.split()[1]) for t in os.listdir(f"/proc/{pid}/task")
                       for ln in open(f"/proc/{pid}/task/{t}/status") if "ctxt_switches" in ln)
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
        only = [w for w in Path("/only").read_text().split(",") if w]
        for name in [n for n in dir(self) if n.startswith("t_") and (not only or any(w in n for w in only))]:
            self.fake = self.mouse()
            for old in Path("/root/.config/clickwell").iterdir() if self.SENT.parent.exists() else ():
                if old.name.startswith(("light", "glorious")):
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
        if only:
            return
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
        import ctypes
        libc = ctypes.CDLL(None, use_errno=True)
        for name in ("uinput", "uhid"):
            with open(f"/{name}.ko", "rb") as f:
                if libc.syscall(313, f.fileno(), b"", 0):     # finit_module
                    say(f"FAIL rust can't load {name}", os.strerror(ctypes.get_errno()))
        for which in ("rust",) if Path("/only").read_text() else ("rust", "python"):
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
