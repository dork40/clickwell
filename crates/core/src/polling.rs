//! Report-rate tester and "press the button" capture. Reads raw events without ever grabbing a
//! mouse, so the desktop keeps getting them too.

use crate::filter::PHYS;
use crate::remap::button_name;
use evdev::raw_stream::RawDevice;
use evdev::{EventSummary, KeyCode, RelativeAxisCode, SynchronizationCode};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

const RATES: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const WINDOW: usize = 2000;
/// Longer pauses mean the mouse stopped, not that a report was skipped.
const BURST_GAP: f64 = 0.05;

/// The nearest standard USB rate.
pub fn nominal(hz: f64) -> u32 {
    let d = |r: &u32| (f64::from(*r) - hz).abs();
    RATES.into_iter().min_by(|a, b| d(a).total_cmp(&d(b))).filter(|_| hz > 0.0).unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// Average.
    pub hz: f64,
    pub median_hz: f64,
    pub nominal: u32,
    pub min_hz: f64,
    pub max_hz: f64,
    pub jitter_ms: f64,
    pub skipped: u32,
    pub irregular: usize,
    pub n: usize,
}

/// Maths over report times, in seconds.
#[derive(Default)]
pub struct Stats {
    times: VecDeque<f64>,
}

impl Stats {
    pub fn add(&mut self, t: f64) {
        if self.times.len() == WINDOW {
            self.times.pop_front();
        }
        self.times.push_back(t);
    }

    pub fn clear(&mut self) {
        self.times.clear();
    }

    pub fn intervals(&self) -> Vec<f64> {
        let d = self.times.iter().zip(self.times.iter().skip(1)).map(|(a, b)| b - a);
        d.filter(|d| *d > 0.0 && *d < BURST_GAP).collect()
    }

    /// None until there is enough movement to say anything.
    pub fn summary(&self) -> Option<Summary> {
        let iv = self.intervals();
        if iv.len() < 5 {
            return None;
        }
        let n = iv.len() as f64;
        let mean = iv.iter().sum::<f64>() / n;
        let mut sorted = iv.clone();
        sorted.sort_by(f64::total_cmp);
        let mid = sorted.len() / 2;
        // the median interval, so pauses in the movement don't lower the rate
        let med = if sorted.len() % 2 == 1 { sorted[mid] } else { (sorted[mid - 1] + sorted[mid]) / 2.0 };
        let nominal = nominal(1.0 / med);
        let expect = 1.0 / f64::from(nominal);
        let late = iv.iter().filter(|x| **x > expect * 1.5);
        Some(Summary {
            hz: 1.0 / mean,
            median_hz: 1.0 / med,
            nominal,
            min_hz: 1.0 / sorted[sorted.len() - 1],
            max_hz: 1.0 / sorted[0],
            jitter_ms: (iv.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt() * 1000.0,
            skipped: late.map(|x| ((x / expect).round_ties_even() as u32).saturating_sub(1)).sum(),
            irregular: iv.iter().filter(|x| (*x - expect).abs() > expect * 0.25).count(),
            n: iv.len(),
        })
    }
}

fn pointer(d: &RawDevice) -> bool {
    d.supported_relative_axes().is_some_and(|a| a.contains(RelativeAxisCode::REL_X))
}

/// Readable mice as (path, name). While the filter holds a mouse its own node is silent, so the
/// filter's copy comes first.
pub fn mice() -> Vec<(PathBuf, String)> {
    let mut out: Vec<_> = evdev::raw_stream::enumerate()
        .filter(|(_, d)| pointer(d))
        .map(|(p, d)| {
            let ours = d.physical_path() == Some(PHYS);
            let name = d.name().unwrap_or("Mouse").to_owned();
            (p, if ours { format!("{name} (Clickwell filter)") } else { name })
        })
        .collect();
    out.sort();
    out.sort_by_key(|(_, n)| !n.contains("Clickwell filter"));
    out
}

/// Wait up to 0.2 s for any of these; the ones with something to read.
fn ready(devs: &[RawDevice]) -> Vec<bool> {
    let mut fds: Vec<_> = devs.iter().map(|d| PollFd::new(d, PollFlags::IN)).collect();
    let _ = poll(&mut fds, Some(&Timespec { tv_sec: 0, tv_nsec: 200_000_000 }));
    fds.iter().map(|f| !f.revents().is_empty()).collect()
}

/// Measures one mouse in the background until dropped.
pub struct Reader {
    stop: Arc<AtomicBool>,
    pub stats: Arc<Mutex<Stats>>,
    pub error: Arc<Mutex<Option<String>>>,
}

impl Reader {
    pub fn start(path: PathBuf) -> Self {
        let r = Reader { stop: Arc::default(), stats: Arc::default(), error: Arc::default() };
        let (stop, stats, error) = (r.stop.clone(), r.stats.clone(), r.error.clone());
        std::thread::spawn(move || {
            if let Err(e) = measure(path, &stop, &stats) {
                *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
            }
        });
        r
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn measure(path: PathBuf, stop: &AtomicBool, stats: &Mutex<Stats>) -> std::io::Result<()> {
    let mut dev = [RawDevice::open(path)?];
    let mut moved = false;
    while !stop.load(Ordering::Relaxed) {
        if !ready(&dev)[0] {
            continue;
        }
        for ev in dev[0].fetch_events()? {
            match ev.destructure() {
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X | RelativeAxisCode::REL_Y, _) => moved = true,
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) if moved => {
                    moved = false;
                    let t = ev.timestamp().duration_since(UNIX_EPOCH).unwrap_or_default();
                    stats.lock().unwrap_or_else(|e| e.into_inner()).add(t.as_secs_f64());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// The next button pressed on any mouse, as "BTN_SIDE". Left is ignored: it works the window.
pub fn capture_button(timeout: Duration, stop: &AtomicBool) -> Option<&'static str> {
    let left = |d: &RawDevice| d.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_LEFT));
    let mut devs: Vec<_> = evdev::raw_stream::enumerate().map(|x| x.1).filter(|d| pointer(d) && left(d)).collect();
    let end = Instant::now() + timeout;
    while !devs.is_empty() && Instant::now() < end && !stop.load(Ordering::Relaxed) {
        for i in (0..devs.len()).rev().zip(ready(&devs).into_iter().rev()).filter(|x| x.1).map(|x| x.0) {
            let Ok(events) = devs[i].fetch_events().map(|e| e.collect::<Vec<_>>()) else {
                devs.remove(i); // unplugged
                continue;
            };
            for ev in events {
                if let EventSummary::Key(_, k, 1) = ev.destructure()
                    && k != KeyCode::BTN_LEFT
                    && let Some(name) = button_name(k.code())
                {
                    return Some(name);
                }
            }
        }
    }
    None
}
