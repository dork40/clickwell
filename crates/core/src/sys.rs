//! The only unsafe code in Clickwell: one USB control-transfer ioctl and `alarm(2)`.
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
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

/// Have the kernel end this process with SIGALRM in `seconds` (0 cancels). The filter arms it
/// around each batch of events, so even a hang gives the real mouse back.
pub fn alarm(seconds: u32) {
    // SAFETY: alarm() takes no pointers and cannot fail.
    unsafe { libc::alarm(seconds) };
}
