//! A small client for the OpenRGB SDK server (TCP 6742), protocol 3 (OpenRGB 0.6 and newer):
//! list controllers, pick a mode, set colours.
//! <https://gitlab.com/OpenRGB/OpenRGB/-/wikis/OpenRGB-SDK-Documentation>

use super::{Caps, Device, Info, Light};
use crate::ctx::Ctx;
use crate::hyperx::scale;
use crate::{Res, Rgb};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PORT: u16 = 6742;
const PROTOCOL: u32 = 3;
pub const CONTROLLER_COUNT: u32 = 0;
pub const CONTROLLER_DATA: u32 = 1;
pub const PROTOCOL_VERSION: u32 = 40;
const SET_CLIENT_NAME: u32 = 50;
const UPDATE_LEDS: u32 = 1050;
const UPDATE_MODE: u32 = 1101;
const SAVE_MODE: u32 = 1102;
const TYPE_MOUSE: i32 = 6;
const FLAG_HAS_BRIGHTNESS: u32 = 1 << 4;
const FLAG_MANUAL_SAVE: u32 = 1 << 8;
const COLOR_PER_LED: u32 = 1;
const COLOR_MODE_SPECIFIC: u32 = 2;

pub fn packet(dev: u32, id: u32, data: &[u8]) -> Vec<u8> {
    let mut p = b"ORGB".to_vec();
    for n in [dev, id, data.len() as u32] {
        p.extend(n.to_le_bytes());
    }
    p.extend(data);
    p
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mode {
    pub name: String,
    pub value: i32,
    /// flags, speed min/max, brightness min/max, colours min/max, speed, brightness, direction,
    /// colour mode: kept in wire order, since a mode is sent back whole.
    pub fields: [u32; 11],
    pub colors: Vec<Rgb>,
}

const FLAGS: usize = 0;
const BRIGHTNESS_MIN: usize = 3;
const BRIGHTNESS_MAX: usize = 4;
const BRIGHTNESS: usize = 8;
const COLOR_MODE: usize = 10;

#[derive(Debug, Clone, Default)]
pub struct Controller {
    pub kind: i32,
    pub name: String,
    pub serial: String,
    pub modes: Vec<Mode>,
    pub leds: usize,
}

/// Reads fields off a reply; None when it's shorter than it claims.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u16(&mut self) -> Option<usize> {
        Some(usize::from(u16::from_le_bytes(self.take(2)?.try_into().ok()?)))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        self.u32().map(u32::cast_signed)
    }
    fn string(&mut self) -> Option<String> {
        let n = self.u16()?;
        let raw = self.take(n)?.split(|b| *b == 0).next().unwrap_or_default();
        Some(String::from_utf8_lossy(raw).into_owned())
    }
    fn colors(&mut self) -> Option<Vec<Rgb>> {
        let n = self.u16()?;
        Some(self.take(4 * n)?.chunks(4).map(|c| (c[0], c[1], c[2])).collect())
    }
    fn mode(&mut self) -> Option<Mode> {
        let (name, value, mut fields) = (self.string()?, self.i32()?, [0; 11]);
        for f in &mut fields {
            *f = self.u32()?;
        }
        Some(Mode { name, value, fields, colors: self.colors()? })
    }
}

pub fn parse_controller(data: &[u8]) -> Option<Controller> {
    let mut r = Reader(data);
    r.u32()?; // total size
    let kind = r.i32()?;
    let name = r.string()?;
    for _ in 0..3 {
        r.string()?; // vendor, description, version
    }
    let serial = r.string()?;
    r.string()?; // location: changes on replug, so it isn't part of the id
    let n = r.u16()?;
    r.i32()?; // active mode
    let modes = (0..n).map(|_| r.mode()).collect::<Option<_>>()?;
    for _ in 0..r.u16()? {
        r.string()?;
        r.take(16)?; // type, LED min, max, count
        let matrix = r.u16()?;
        r.take(matrix)?;
    }
    let leds = r.u16()?;
    for _ in 0..leds {
        r.string()?;
        r.u32()?;
    }
    Some(Controller { kind, name, serial, modes, leds })
}

fn pack_colors(out: &mut Vec<u8>, colors: &[Rgb]) {
    out.extend((colors.len() as u16).to_le_bytes());
    for (r, g, b) in colors {
        out.extend([*r, *g, *b, 0]);
    }
}

/// Prefix with the total size, as mode and LED packets want.
fn sized(body: Vec<u8>) -> Vec<u8> {
    let mut out = (body.len() as u32 + 4).to_le_bytes().to_vec();
    out.extend(body);
    out
}

fn mode_packet(index: usize, m: &Mode) -> Vec<u8> {
    let mut b = (index as i32).to_le_bytes().to_vec();
    b.extend((m.name.len() as u16 + 1).to_le_bytes());
    b.extend(m.name.as_bytes());
    b.push(0);
    b.extend(m.value.to_le_bytes());
    for f in m.fields {
        b.extend(f.to_le_bytes());
    }
    pack_colors(&mut b, &m.colors);
    sized(b)
}

fn leds_packet(colors: &[Rgb]) -> Vec<u8> {
    let mut b = vec![];
    pack_colors(&mut b, colors);
    sized(b)
}

pub struct Client<S = TcpStream> {
    sock: S,
}

impl<S: Read + Write> Client<S> {
    pub fn new(sock: S) -> io::Result<Self> {
        let mut c = Client { sock };
        c.send(0, SET_CLIENT_NAME, b"Clickwell\0")?;
        c.send(0, PROTOCOL_VERSION, &PROTOCOL.to_le_bytes())?;
        if c.recv_u32(PROTOCOL_VERSION)? < PROTOCOL {
            return Err(io::Error::other("OpenRGB is too old (needs 0.6 or newer)"));
        }
        Ok(c)
    }

    fn send(&mut self, dev: u32, id: u32, data: &[u8]) -> io::Result<()> {
        self.sock.write_all(&packet(dev, id, data))
    }

    /// The next reply of this kind; notifications in between are skipped.
    fn recv(&mut self, want: u32) -> io::Result<Vec<u8>> {
        loop {
            let mut h = [0; 16];
            self.sock.read_exact(&mut h)?;
            let n = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
            if h[..4] != *b"ORGB" || n(12) > 1 << 24 {
                return Err(io::Error::other("not an OpenRGB server"));
            }
            let mut data = vec![0; n(12) as usize];
            self.sock.read_exact(&mut data)?;
            if n(8) == want {
                return Ok(data);
            }
        }
    }

    fn recv_u32(&mut self, want: u32) -> io::Result<u32> {
        Reader(&self.recv(want)?).u32().ok_or_else(|| io::Error::other("short OpenRGB reply"))
    }

    pub fn count(&mut self) -> io::Result<u32> {
        self.send(0, CONTROLLER_COUNT, &[])?;
        self.recv_u32(CONTROLLER_COUNT)
    }

    pub fn controller(&mut self, i: u32) -> io::Result<Controller> {
        self.send(i, CONTROLLER_DATA, &PROTOCOL.to_le_bytes())?;
        let d = self.recv(CONTROLLER_DATA)?;
        parse_controller(&d).ok_or_else(|| io::Error::other("unreadable OpenRGB device"))
    }
}

/// A mouse on an OpenRGB server; all of them share one connection.
pub struct OpenRgbMouse<S = TcpStream> {
    client: Arc<Mutex<Client<S>>>,
    index: u32,
    ctl: Controller,
    info: Info,
}

impl<S: Read + Write> OpenRgbMouse<S> {
    pub fn new(client: Arc<Mutex<Client<S>>>, index: u32, ctl: Controller) -> Self {
        let find = |w: &str| ctl.modes.iter().find(|m| m.name.eq_ignore_ascii_case(w)).map(|m| m.name.clone());
        let off = |m: &&Mode| !m.name.eq_ignore_ascii_case("off");
        let effects: Vec<String> = ctl.modes.iter().filter(off).map(|m| m.name.clone()).collect();
        let still = ["static", "direct", "custom", "solid"].iter().find_map(|w| find(w));
        let info = Info {
            provider: "OpenRGB",
            name: ctl.name.clone(),
            id: format!("openrgb:{}:{}", ctl.name, ctl.serial),
            caps: Caps { lighting: true, effects: effects.len() > 1, ..Caps::default() },
            default_effect: still.or_else(|| effects.first().cloned()).unwrap_or_default(),
            effects,
            writable: true,
            write_only: false,
        };
        OpenRgbMouse { client, index, ctl, info }
    }

    fn mode(&self, name: &str) -> Option<(usize, Mode)> {
        self.ctl
            .modes
            .iter()
            .enumerate()
            .find(|(_, m)| m.name.eq_ignore_ascii_case(name))
            .map(|(i, m)| (i, m.clone()))
    }

    fn client(&self) -> MutexGuard<'_, Client<S>> {
        self.client.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<S: Read + Write + Send> Device for OpenRgbMouse<S> {
    fn info(&self) -> &Info {
        &self.info
    }

    fn set_light(&mut self, l: &Light, save: bool) -> Res<()> {
        let effect = l.effect.as_deref().filter(|e| !e.is_empty()).unwrap_or(&self.info.default_effect);
        let (mut rgb, mut found) = (l.rgb, self.mode(if l.on { effect } else { "off" }));
        if found.is_none() && !l.on {
            (rgb, found) = ((0, 0, 0), self.mode(&self.info.default_effect)); // no Off mode: go black
        }
        let (idx, mut m) = found.ok_or_else(|| format!("{} has no '{effect}' mode", self.info.name))?;
        let mut shown = scale(rgb, l.brightness);
        if m.fields[FLAGS] & FLAG_HAS_BRIGHTNESS != 0 {
            let (lo, hi) = (f64::from(m.fields[BRIGHTNESS_MIN]), f64::from(m.fields[BRIGHTNESS_MAX]));
            m.fields[BRIGHTNESS] = (lo + (hi - lo) * l.brightness as f64 / 100.0).round_ties_even() as u32;
            shown = rgb;
        }
        if m.fields[COLOR_MODE] == COLOR_MODE_SPECIFIC {
            m.colors.fill(shown);
        }
        let store = save && m.fields[FLAGS] & FLAG_MANUAL_SAVE != 0;
        let mut c = self.client();
        let id = if store { SAVE_MODE } else { UPDATE_MODE };
        c.send(self.index, id, &mode_packet(idx, &m)).map_err(|e| e.to_string())?;
        if m.fields[COLOR_MODE] == COLOR_PER_LED && self.ctl.leds > 0 {
            let leds = leds_packet(&vec![shown; self.ctl.leds]);
            c.send(self.index, UPDATE_LEDS, &leds).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// The server Clickwell started, if any; one that was already running is left alone.
static SERVER: Mutex<Option<Child>> = Mutex::new(None);

fn connect() -> io::Result<Client> {
    let sock = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], PORT)), Duration::from_secs(1))?;
    let t = Some(Duration::from_secs(3));
    sock.set_read_timeout(t)?;
    sock.set_write_timeout(t)?;
    sock.set_nodelay(true)?;
    Client::new(sock)
}

/// Connect, starting a windowless server if none is running.
fn ensure_server(ctx: &Ctx) -> Option<Client> {
    if let Ok(c) = connect() {
        return Some(c);
    }
    let cmd = crate::ctx::wrap(&["openrgb", "--server", "--noautoconnect"], ctx.flatpak);
    {
        let mut server = SERVER.lock().ok()?;
        if server.is_none() {
            let mut p = Command::new(&cmd[0]);
            let p = p.args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            *server = Some(p.spawn().ok()?);
        }
    } // not held while waiting, so quitting can stop the server meanwhile
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(500));
        let mut server = SERVER.lock().ok()?;
        if !matches!(server.as_mut().map(Child::try_wait), Some(Ok(None))) {
            *server = None; // it ended, or we are quitting
            return None;
        }
        drop(server);
        let Ok(mut c) = connect() else { continue };
        // it answers before it has found everything: wait until the number settles
        let (mut last, mut stable) = (u32::MAX, 0);
        while Instant::now() < end && stable < 3 {
            let n = c.count().ok()?;
            stable = if n == last { stable + 1 } else { 0 };
            last = n;
            std::thread::sleep(Duration::from_millis(500));
        }
        return Some(c);
    }
    None
}

/// Stop the server, only if we started it.
pub fn stop_server() {
    let child = SERVER.lock().ok().and_then(|mut s| s.take());
    if let Some(mut c) = child {
        let pid = rustix::process::Pid::from_child(&c);
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        for _ in 0..50 {
            if !matches!(c.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// OpenRGB's mice, or a hint why there are none.
pub fn probe(ctx: &Ctx) -> (Vec<Box<dyn Device>>, Option<String>) {
    if ctx.host.which("openrgb").is_none() && connect().is_err() {
        return (vec![], Some("Install OpenRGB to control the lighting of hundreds more mice.".into()));
    }
    let Some(mut c) = ensure_server(ctx) else {
        return (vec![], Some("OpenRGB is installed but its server didn't start.".into()));
    };
    let list = c.count().and_then(|n| (0..n).map(|i| c.controller(i)).collect::<io::Result<Vec<_>>>());
    let c = Arc::new(Mutex::new(c));
    match list {
        Err(e) => (vec![], Some(format!("OpenRGB: {e}"))),
        Ok(l) => {
            let mice = l.into_iter().enumerate().filter(|(_, ctl)| ctl.kind == TYPE_MOUSE);
            let boxed = |(i, ctl)| Box::new(OpenRgbMouse::new(c.clone(), i as u32, ctl)) as Box<dyn Device>;
            (mice.map(boxed).collect(), None)
        }
    }
}
