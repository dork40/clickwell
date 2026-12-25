//! An event on its way through the filter allocates no memory: the allocator can be slow, or wait for
//! another thread, just when the pointer moves.
#![allow(unsafe_code)]

use clickwell_core::debounce::Rules;
use clickwell_core::delay::Delay;
use clickwell_core::filter::{Event, Logic};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;
thread_local!(static MADE: Cell<usize> = const { Cell::new(0) });

// SAFETY: everything is passed on to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        MADE.with(|m| m.set(m.get() + 1));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

#[test]
fn movement_and_clicks_allocate_nothing() {
    let remap = serde_json::json!({"BTN_SIDE": {"type": "key", "keys": "ctrl+shift+t"}});
    let remap = remap.as_object().unwrap();
    for (every, debounce_ms) in [(true, 0), (false, 30), (false, 0)] {
        let mut l = Logic::new(&Rules { every, debounce_ms, click_lock_ms: 400, remap: remap.clone() });
        let (mut delay, mut out): (Delay, Vec<Event>) = (Delay::default(), Vec::with_capacity(64));
        let (before, mut sent) = (MADE.get(), 0);
        for i in 0..100_000 {
            let t = f64::from(i) / 1000.0;
            let edge = |code, phase| (1, code, i32::from((i + phase) % 90 < 45));
            // with bounces, so that edges are held back and dropped as well
            let e = match i % 9 {
                0 => edge(0x110, 0),
                1 => edge(0x111, 7),
                2 => edge(0x113, 20),
                3 if i % 5 == 0 => (1, 0x110, 0),
                4 if i % 5 == 0 => (1, 0x110, 1),
                _ => (2, 0, 3),
            };
            l.feed(e, t, &mut out);
            l.tick(t, &mut out);
            delay.add(0.000_02);
            sent += out.len();
            out.clear();
        }
        assert!(sent > 60_000 && l.stopped() > 0 || every, "{sent}");
        assert_eq!(MADE.get() - before, 0, "every: {every}, {debounce_ms} ms");
    }
}
