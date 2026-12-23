//! HyperX Pulsefire Haste (USB 03f0:0f8f) lighting. Protocol: docs/hyperx-protocol.md.
//!
//! Every command is a 64-byte feature report sent as a control transfer to interface 3, which
//! has no hidraw node, so it goes through /dev/bus/usb. *Direct* frames show at once but fade
//! after a few seconds; the *save* sequence, replayed as NGENUITY sends it, stores the colour in
//! the mouse. One packet differs: the settings block goes back the way this mouse had it.

use crate::Rgb;
use crate::ctx::Ctx;
use crate::sys::{self, Setup};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const VENDOR: u32 = 0x03F0;
pub const PRODUCT: u32 = 0x0F8F;
const PACKET: usize = 64;
/// The part of the mouse that takes these commands. No kernel driver uses it.
const INTERFACE: u16 = 3;
const SET_REPORT: Setup = (0x21, 0x09, 0x0300, INTERFACE);
const GET_REPORT: Setup = (0xA1, 0x01, 0x0300, INTERFACE);

pub type Packet = [u8; PACKET];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Set(Packet),
    /// Read the mouse's answer; the save sequence needs these between writes.
    Get,
    /// Read the settings block the mouse has stored. Anything else ends the sequence here.
    ReadSettings,
    /// Write that same block back, with the light at full brightness.
    KeepSettings,
}

fn pad(head: &[u8]) -> Packet {
    let mut p = [0; PACKET];
    p[..head.len()].copy_from_slice(head);
    p
}

/// `head`, zeros, `tail`.
fn ends(head: &[u8], tail: &[u8]) -> Packet {
    let mut p = pad(head);
    p[PACKET - tail.len()..].copy_from_slice(tail);
    p
}

/// Apply 0-100 % brightness.
pub fn scale(rgb: Rgb, brightness: i64) -> Rgb {
    let b = brightness.clamp(0, 100) as f64;
    let f = |c: u8| (f64::from(c) * b / 100.0).round_ties_even() as u8;
    (f(rgb.0), f(rgb.1), f(rgb.2))
}

/// The three packets that show a colour right now.
pub fn frame(rgb: Rgb, brightness: i64, on: bool) -> [Packet; 3] {
    let (r, g, b) = if on { scale(rgb, brightness) } else { (0, 0, 0) };
    [pad(&[0x04, 0xF2, 0, 0, 0, 0, 0, 0, 2]), pad(&[0x81, r, g, b, 0, 0, 0, 0, 2]), pad(&[])]
}

const END: [u8; 2] = [0xAA, 0x55];

/// Where the settings block has the light's brightness, and the value NGENUITY has at 100 %.
/// Clickwell dims the colour itself.
const BRIGHTNESS: (usize, u8) = (12, 0xFC);
/// Probably which DPI levels are on, one bit each, and the levels, two bytes each.
const LEVELS_ON: usize = 17;
const LEVELS: usize = 20;

/// Is this really the stored settings block? Writing back something else (the echo of a command,
/// zeros, half an answer) could leave the mouse without DPI levels.
fn settings_block(p: &Packet) -> Result<(), &'static str> {
    let level = |i: usize| p[LEVELS + 2 * i] != 0 || p[LEVELS + 2 * i + 1] != 0;
    let on = p[LEVELS_ON];
    if p[PACKET - 2..] != END {
        Err("it has no end mark")
    } else if p[..BRIGHTNESS.0].iter().any(|b| *b != 0) {
        Err("it starts wrong")
    } else if on == 0 || on > 0x1F || (0..5).any(|i| on & (1 << i) != 0 && !level(i)) {
        Err("its speed levels make no sense")
    } else {
        Ok(())
    }
}

/// NGENUITY's "Save to Mouse". Only the colour differs between two captured saves. NGENUITY
/// writes a settings block of its own; here the mouse keeps the one it has.
pub fn save_sequence((r, g, b): Rgb) -> Vec<Op> {
    use Op::{Get, Set};
    let cmd = |c: u8, n: u8| Set(pad(&[0x04, c, 0, 0, 0, 0, 0, 0, n]));
    let commit = || Set(ends(&[0x04, 0x02], &END));
    let mut second = [0; 36];
    second[32..].copy_from_slice(&[0x80, r, g, b]);
    let mut one = [0; 13];
    one[12] = 1;

    let mut ops = vec![cmd(0x56, 1), Get, Op::ReadSettings, cmd(0x57, 1), Get];
    ops.extend([Op::KeepSettings, commit(), Get, cmd(0x55, 1), Get]);
    ops.extend([Set(ends(&one, &END)), commit(), Get, cmd(0x53, 0xB4), Get]);
    for _ in 0..60 {
        ops.extend([Set(pad(&[0x80, r, g, b])), Set(pad(&second)), Set(pad(&[]))]);
    }
    ops.extend([commit(), Get, cmd(0x23, 1), Get]);
    ops.extend([Set(ends(&[0x08], &[0x23, 0x00, 0x78, 0xAA, 0x55])), cmd(0x21, 1), Get, Set(pad(&[]))]);
    ops.extend([Set(ends(&[], &END)), commit(), Get, cmd(0x25, 7), Get]);
    ops
}

/// The same, with the colour shown right before and after it. Showing hides what is stored, so
/// neither the old colour nor a half-written one should be seen meanwhile.
pub fn seen_save(rgb: Rgb) -> Vec<Op> {
    let show = || frame(rgb, 100, true).map(Op::Set);
    show().into_iter().chain(save_sequence(rgb)).chain(show()).collect()
}

/// "ff8800" or "#ff8800".
pub fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(s, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

pub fn hex((r, g, b): Rgb) -> String {
    format!("{r:02x}{g:02x}{b:02x}")
}

/// The USB node of the first supported mouse; `root` is normally `/`.
pub fn find_device(root: &Path) -> Option<PathBuf> {
    let dir = root.join("sys/bus/usb/devices");
    let mut names: Vec<_> = std::fs::read_dir(dir).ok()?.filter_map(|e| Some(e.ok()?.path())).collect();
    names.sort();
    names.iter().find_map(|d| {
        let read = |f: &str, radix| u32::from_str_radix(std::fs::read_to_string(d.join(f)).ok()?.trim(), radix).ok();
        if (read("idVendor", 16)?, read("idProduct", 16)?) != (VENDOR, PRODUCT) {
            return None;
        }
        Some(format!("/dev/bus/usb/{:03}/{:03}", read("busnum", 10)?, read("devnum", 10)?).into())
    })
}

/// Run a sequence over one control transfer after the other. Stops at the first problem.
pub fn run(ops: &[Op], mut transfer: impl FnMut(Setup, &mut Packet) -> io::Result<usize>) -> io::Result<()> {
    let mut kept = None;
    for op in ops {
        let (setup, mut buf) = match op {
            Op::Set(p) => (SET_REPORT, *p),
            Op::KeepSettings => (SET_REPORT, kept.ok_or(io::ErrorKind::InvalidInput)?),
            Op::Get | Op::ReadSettings => (GET_REPORT, [0; PACKET]),
        };
        let n = transfer(setup, &mut buf)?;
        if *op != Op::Get && n != PACKET {
            return Err(io::Error::other(format!("short transfer {n}/{PACKET}")));
        }
        if *op == Op::ReadSettings {
            settings_block(&buf).map_err(|why| {
                let t = format!("the mouse's own settings can't be read ({why}), so nothing was written over them");
                io::Error::new(io::ErrorKind::InvalidData, t)
            })?;
            buf[BRIGHTNESS.0] = BRIGHTNESS.1;
            kept = Some(buf);
        }
    }
    Ok(())
}

/// Where packets go: the real mouse, or a recorder in tests.
pub trait Wire: Send {
    fn send(&mut self, ops: &[Op]) -> io::Result<()>;
}

/// The real mouse, looked up for each sequence: its node changes when it is plugged in again.
pub struct Usb {
    pub root: PathBuf,
}

/// The mouse of this machine.
pub fn open(ctx: &Ctx) -> Box<dyn Wire> {
    #[cfg(feature = "fakes")]
    if !ctx.var("CLICKWELL_TEST_WIRE").is_empty() {
        return Box::new(Tape(ctx.var("CLICKWELL_TEST_WIRE").into()));
    }
    Box::new(Usb { root: ctx.root.clone() })
}

/// Writes down what would be sent, for tests of the real program.
#[cfg(feature = "fakes")]
struct Tape(PathBuf);

#[cfg(feature = "fakes")]
impl Wire for Tape {
    fn send(&mut self, ops: &[Op]) -> io::Result<()> {
        use std::io::Write;
        let mut did: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                Op::Set(p) if p[0] == 0x81 => Some(format!("show:{}\n", hex((p[1], p[2], p[3])))),
                Op::Set(p) if p[0] == 0x80 => Some(format!("store:{}\n", hex((p[1], p[2], p[3])))),
                _ => None,
            })
            .collect();
        did.dedup(); // storing repeats its packet
        File::options().append(true).open(&self.0)?.write_all(did.concat().as_bytes())
    }
}

/// How long to wait while another program (or the other Clickwell) talks to the mouse.
const BUSY: Duration = Duration::from_secs(3);

impl Wire for Usb {
    fn send(&mut self, ops: &[Op]) -> io::Result<()> {
        let gone = || io::Error::new(io::ErrorKind::NotFound, "HyperX Pulsefire Haste not connected");
        let path = find_device(&self.root).ok_or_else(gone)?;
        let dev = File::options().read(true).write(true).open(path)?;
        // One sequence at a time, over all programs: a live frame must never land inside a save.
        // Only this interface is claimed; pointer and buttons stay with their driver.
        let end = Instant::now() + BUSY;
        let _claim = loop {
            match sys::Claim::take(&dev, u32::from(INTERFACE)) {
                Err(e) if e.kind() == io::ErrorKind::ResourceBusy && Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                c => break c?,
            }
        };
        let pause = ops.contains(&Op::Get); // the save routine needs a moment between packets
        run(ops, |setup, buf| {
            let n = sys::usb_control(&dev, setup, buf)?;
            if pause {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(n)
        })
    }
}

/// Show a colour now; `save` keeps it in the mouse instead.
pub fn show(wire: &mut dyn Wire, rgb: Rgb, brightness: i64, on: bool, save: bool) -> io::Result<()> {
    if save {
        wire.send(&save_sequence(if on { scale(rgb, brightness) } else { (0, 0, 0) }))
    } else {
        wire.send(&frame(rgb, brightness, on).map(Op::Set))
    }
}

#[cfg(test)]
pub(crate) const REQUESTS: (Setup, Setup) = (SET_REPORT, GET_REPORT);
