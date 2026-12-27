//! The only unsafe code in Clickwell: a USB control transfer, a HID feature report, making a virtual mouse, `alarm(2)`, the
//! clock of an input device, realtime priority.
#![allow(unsafe_code)]

use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;

/// `struct usbdevfs_ctrltransfer` from linux/usbdevice_fs.h.
#[repr(C)]
struct CtrlTransfer {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout_ms: u32,
    data: *mut libc::c_void,
}

/// `USBDEVFS_CONTROL`, i.e. `_IOWR('U', 0, struct usbdevfs_ctrltransfer)`.
pub const USBDEVFS_CONTROL: u64 = (3 << 30) | ((size_of::<CtrlTransfer>() as u64) << 16) | ((b'U' as u64) << 8);

/// (bmRequestType, bRequest, wValue, wIndex) of a control transfer.
pub type Setup = (u8, u8, u16, u16);

/// One control transfer on an open /dev/bus/usb node. `buf` is sent, or filled on a read.
/// Returns the number of bytes moved.
pub fn usb_control(dev: &File, setup: Setup, buf: &mut [u8]) -> io::Result<usize> {
    let length = u16::try_from(buf.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut ct = CtrlTransfer {
        request_type: setup.0,
        request: setup.1,
        value: setup.2,
        index: setup.3,
        length,
        timeout_ms: 1000,
        data: buf.as_mut_ptr().cast(),
    };
    // SAFETY: `ct` matches the kernel's layout and outlives the call, `data` points at `length`
    // writable bytes borrowed for the whole call, and the fd is open for as long as `dev` lives.
    let n = unsafe { libc::ioctl(dev.as_raw_fd(), USBDEVFS_CONTROL as libc::Ioctl, &raw mut ct) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

const fn usbdevfs_int(nr: u64) -> u64 {
    (2 << 30) | ((size_of::<libc::c_uint>() as u64) << 16) | ((b'U' as u64) << 8) | nr
}
/// `USBDEVFS_CLAIMINTERFACE` and `USBDEVFS_RELEASEINTERFACE`.
pub const USBDEVFS_CLAIM: [u64; 2] = [usbdevfs_int(15), usbdevfs_int(16)];

/// One interface of a USB device, ours alone until dropped. It never detaches a driver: an
/// interface that has one gives `ResourceBusy`, as does one claimed by another program.
pub struct Claim<'a>(&'a File, libc::c_uint);

impl Claim<'_> {
    pub fn take(dev: &File, interface: u32) -> io::Result<Claim<'_>> {
        let c = Claim(dev, interface);
        match c.ioctl(USBDEVFS_CLAIM[0]) {
            Err(e) => {
                std::mem::forget(c); // not ours, so there is nothing to give back
                Err(e)
            }
            Ok(()) => Ok(c),
        }
    }

    fn ioctl(&self, request: u64) -> io::Result<()> {
        // SAFETY: both requests read one unsigned int, which lives in `self` for the whole call.
        let r = unsafe { libc::ioctl(self.0.as_raw_fd(), request as libc::Ioctl, &raw const self.1) };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let _ = self.ioctl(USBDEVFS_CLAIM[1]);
    }
}

/// `HIDIOCSFEATURE`: send one feature report (its number is the first byte) through an open hidraw node.
/// There is deliberately no counterpart that reads one: the mouse this is for hangs on it.
pub fn hid_set_feature(dev: &File, report: &[u8; 64]) -> io::Result<()> {
    const REQUEST: u64 = (3 << 30) | (64 << 16) | ((b'H' as u64) << 8) | 6;
    let mut b = *report;
    // SAFETY: the request's size is the size of `b`, which is ours and outlives the call.
    let n = unsafe { libc::ioctl(dev.as_raw_fd(), REQUEST as libc::Ioctl, b.as_mut_ptr()) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Have the kernel end this process with SIGALRM in `seconds` (0 cancels). The filter arms it
/// around each batch of events, so even a hang gives the real mouse back.
pub fn alarm(seconds: u32) {
    // SAFETY: alarm() takes no pointers and cannot fail.
    unsafe { libc::alarm(seconds) };
}

/// Seconds on the clock that never jumps; it stands still while the computer sleeps.
pub fn now() -> f64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

/// `EVIOCSCLOCKID`, i.e. `_IOW('E', 0xa0, int)`: time stamps by the clock of [`now`].
pub fn steady_stamps(dev: &impl AsRawFd) -> io::Result<()> {
    let clock: libc::c_int = libc::CLOCK_MONOTONIC;
    // SAFETY: the request reads one int, which lives for the whole call.
    let r = unsafe { libc::ioctl(dev.as_raw_fd(), 0x4004_45A0 as libc::Ioctl, &raw const clock) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Realtime priority for the calling thread, but not for what it starts. Fails without the right to it.
pub fn realtime(priority: i32) -> io::Result<()> {
    // SAFETY: all zeros is a valid sched_param (musl has more fields than the priority).
    let mut p: libc::sched_param = unsafe { std::mem::zeroed() };
    p.sched_priority = priority;
    let policy = libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK;
    // SAFETY: the call reads `p`, which outlives it. Called directly, because musl's wrapper only fails.
    let r = unsafe { libc::syscall(libc::SYS_sched_setscheduler, 0, policy, &raw const p) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// What a virtual mouse looks like: bustype, vendor, product and version, then its abilities.
pub struct Looks<'a> {
    pub name: &'a [u8],
    pub phys: &'a CStr,
    pub id: [u16; 4],
    pub keys: Vec<u16>,
    pub relative: Vec<u16>,
    pub misc: Vec<u16>,
    pub properties: Vec<u16>,
    /// (axis, [value, min, max, fuzz, flat, resolution])
    pub absolute: Vec<(u16, [i32; 6])>,
}

/// A virtual input device. The kernel removes it, releasing its buttons, when this is dropped
/// or the process ends. (The evdev crate can make these too, but its `with_phys` always fails:
/// it encodes the size of the ioctl's argument wrongly.)
pub struct VirtualMouse(File, Vec<u8>);

const fn iow(nr: u64, size: usize) -> u64 {
    (1 << 30) | ((size as u64) << 16) | ((b'U' as u64) << 8) | nr
}

impl VirtualMouse {
    pub fn new(l: &Looks) -> io::Result<Self> {
        let m = VirtualMouse(File::options().write(true).open("/dev/uinput")?, Vec::with_capacity(4096));
        m.set(100, 1)?; // EV_KEY; EV_SYN is implied
        for (kind, codes, nr) in [(1, &l.keys, 101), (2, &l.relative, 102), (4, &l.misc, 104)] {
            if !codes.is_empty() {
                m.set(100, kind)?;
            }
            codes.iter().try_for_each(|c| m.set(nr, *c))?;
        }
        l.properties.iter().try_for_each(|p| m.set(110, *p))?;
        if !l.absolute.is_empty() {
            m.set(100, 3)?;
        }
        for (axis, info) in &l.absolute {
            m.set(103, *axis)?;
            let mut b = axis.to_ne_bytes().to_vec(); // struct uinput_abs_setup
            b.extend([0; 2]);
            b.extend(info.iter().flat_map(|v| v.to_ne_bytes()));
            m.ioctl(iow(4, b.len()), b.as_ptr() as usize)?;
        }
        m.ioctl(iow(108, size_of::<usize>()), l.phys.as_ptr() as usize)?;
        let mut b: Vec<u8> = l.id.iter().flat_map(|v| v.to_ne_bytes()).collect(); // struct uinput_setup
        b.extend(&l.name[..l.name.len().min(79)]);
        b.resize(8 + 80 + 4, 0);
        m.ioctl(iow(3, b.len()), b.as_ptr() as usize)?;
        m.ioctl(((b'U' as u64) << 8) | 1, 0)?;
        Ok(m)
    }

    fn set(&self, nr: u64, code: u16) -> io::Result<()> {
        self.ioctl(iow(nr, size_of::<libc::c_int>()), usize::from(code))
    }

    /// `arg` is a number, or the address of a live buffer of the size encoded in `request`
    /// (for the physical path, of a C string). Only called above.
    fn ioctl(&self, request: u64, arg: usize) -> io::Result<()> {
        // SAFETY: every pointer passed in comes from a buffer that outlives this call, and the
        // kernel only reads from it, up to the encoded size or the string's end.
        let r = unsafe { libc::ioctl(self.0.as_raw_fd(), request as libc::Ioctl, arg) };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Send events (type, code, value) in one go; the kernel fills in the time.
    pub fn send(&mut self, events: &[(u16, u16, i32)]) -> io::Result<()> {
        let b = &mut self.1; // kept, so that nothing has to be allocated for an event
        b.clear();
        for (t, c, v) in events {
            b.extend([0u8; size_of::<libc::timeval>()]); // struct input_event
            b.extend(t.to_ne_bytes());
            b.extend(c.to_ne_bytes());
            b.extend(v.to_ne_bytes());
        }
        self.0.write_all(b)
    }
}
