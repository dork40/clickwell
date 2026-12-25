//! How long the click filter keeps an event: from the kernel's time stamp on what the mouse sent until
//! the copy has it. Measured on everything that passes, because the rare slow one is what can be felt.

/// Steps of 1 µs up to here, then 16 to each doubling.
const FINE: u32 = 64;
const STEPS: u32 = 16;
/// Up to about a second.
const BUCKETS: usize = (FINE + 14 * STEPS) as usize;
/// The numbers cover the last one to two times as many reports: a minute or two of movement.
const ENOUGH: u32 = 60_000;

fn bucket(us: u32) -> usize {
    if us < FINE {
        return us as usize;
    }
    let double = us.ilog2() - FINE.ilog2();
    ((FINE + double * STEPS + (us >> (double + 2)) - STEPS) as usize).min(BUCKETS - 1)
}

/// The longest time that counts in this bucket.
fn longest(bucket: usize) -> u32 {
    let b = bucket as u32;
    if b < FINE {
        return b;
    }
    let (double, step) = ((b - FINE) / STEPS, (b - FINE) % STEPS);
    ((STEPS + step + 1) << (double + 2)) - 1
}

#[derive(Clone, Copy)]
struct Block {
    reports: u32,
    worst: u32,
    counts: [u32; BUCKETS],
}

const EMPTY: Block = Block { reports: 0, worst: 0, counts: [0; BUCKETS] };

#[derive(Clone, Copy)]
pub struct Delay {
    now: Block,
    before: Block,
}

impl Default for Delay {
    fn default() -> Self {
        Delay { now: EMPTY, before: EMPTY }
    }
}

/// In µs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Added {
    pub median: u32,
    /// 99 of 100 reports took no longer.
    pub p99: u32,
    /// 999 of 1000.
    pub p999: u32,
    pub worst: u32,
    pub reports: u32,
}

impl Delay {
    pub fn add(&mut self, seconds: f64) {
        let us = (seconds.max(0.0) * 1e6).round() as u32;
        if self.now.reports == ENOUGH {
            self.before = self.now;
            self.now = EMPTY;
        }
        self.now.reports += 1;
        self.now.worst = self.now.worst.max(us);
        self.now.counts[bucket(us)] += 1;
    }

    pub fn added(&self) -> Option<Added> {
        let (a, b) = (&self.now, &self.before);
        let (reports, worst) = (a.reports + b.reports, a.worst.max(b.worst));
        let at = |share: f64| {
            let (wanted, mut seen) = ((f64::from(reports) * share).ceil() as u32, 0);
            let hit = a.counts.iter().zip(&b.counts).position(|(x, y)| {
                seen += x + y;
                seen >= wanted
            });
            longest(hit.unwrap_or(0)).min(worst)
        };
        (reports > 0).then(|| Added { median: at(0.5), p99: at(0.99), p999: at(0.999), worst, reports })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_time_has_a_bucket_that_is_close() {
        let mut last = 0;
        for us in 0..300_000 {
            let b = bucket(us);
            assert!(b == last || b == last + 1, "{us}");
            last = b;
            assert!(longest(b) >= us && f64::from(longest(b) - us) <= f64::from(us) * 0.0625, "{us} {}", longest(b));
        }
        assert_eq!(bucket(u32::MAX), BUCKETS - 1);
    }

    #[test]
    fn the_rare_slow_report_is_not_hidden_by_the_median() {
        let mut d = Delay::default();
        assert_eq!(d.added(), None);
        for i in 0..10_000 {
            d.add(match i % 1000 {
                0 | 1 => 0.003,
                2..12 => 0.000_050,
                _ => 0.000_020,
            });
        }
        d.add(0.007);
        let a = d.added().unwrap();
        assert_eq!((a.median, a.p99, a.worst, a.reports), (20, 50, 7000, 10_001));
        assert!((3000..3200).contains(&a.p999), "{a:?}");
        // a clock that is a little behind is no reason to panic
        d.add(-1.0);
        // and what was long ago is forgotten
        for _ in 0..2 * ENOUGH {
            d.add(0.000_010);
        }
        assert_eq!(d.added().unwrap().worst, 10);
    }
}
