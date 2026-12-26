//! Keeps the promise of a queue's minimum speed: while such a queue gets too little, all other downloads are slowed down step by step.
use std::time::{Duration, Instant};

/// Others are never pushed below this many bytes per second.
const FLOOR: f64 = 40_000.0;
/// If slowing down the others does not help within this time, the server is the limit, not the line.
const HOPE: Duration = Duration::from_secs(12);
const REST: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Balance {
    /// Since when, and at which speed of the queues, we have been slowing others down.
    trying: Option<(Instant, f64)>,
    resting_since: Option<Instant>,
}

/// One queue with a wish.
pub struct Wish {
    pub speed: f64,
    pub min: f64,
}

impl Balance {
    /// `others`: measured speed and present limit (0 = none) of each other download. Returns their new limits. Called once a second.
    pub fn step(&mut self, wishes: &[Wish], others: &[(f64, u64)], now: Instant) -> Vec<u64> {
        let free = vec![0; others.len()];
        if wishes.is_empty() || others.is_empty() {
            *self = Self::default();
            return free;
        }
        if self.resting_since.is_some_and(|t| now - t < REST) {
            return free;
        }
        self.resting_since = None;
        let total: f64 = wishes.iter().map(|w| w.speed).sum();
        if wishes.iter().any(|w| w.speed < w.min * 0.95) {
            let (since, before) = *self.trying.get_or_insert((now, total));
            if now - since > HOPE {
                if total < before * 1.05 + 1.0 {
                    *self = Self { trying: None, resting_since: Some(now) };
                    return free;
                }
                self.trying = Some((now, total));
            }
            return others.iter().map(|&(speed, limit)| ((if limit > 0 { speed.min(limit as f64) } else { speed }) * 0.75).max(FLOOR) as u64).collect();
        }
        self.trying = None;
        // Enough: give back slowly, as long as there is a little more than needed.
        let room = wishes.iter().all(|w| w.speed > w.min * 1.08);
        others.iter().map(|&(_, limit)| if limit > 0 && room { (limit as f64 * 1.08) as u64 } else { limit }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of `line` bytes per second that everybody shares evenly, as far as limits allow.
    fn run(line: f64, min: f64, server: f64, others: usize, seconds: u64) -> (f64, Vec<f64>) {
        let (mut balance, start) = (Balance::default(), Instant::now());
        let (mut limits, mut speed, mut theirs) = (vec![0u64; others], 0.0, vec![0.0; others]);
        for second in 0..seconds {
            let even = line / (others + 1) as f64;
            theirs = limits.iter().map(|l| if *l > 0 { (*l as f64).min(even) } else { even }).collect();
            speed = (line - theirs.iter().sum::<f64>()).min(server);
            let seen: Vec<_> = theirs.iter().copied().zip(limits.iter().copied()).collect();
            limits = balance.step(&[Wish { speed, min }], &seen, start + Duration::from_secs(second));
        }
        (speed, theirs)
    }

    #[test]
    fn the_queue_gets_its_minimum() {
        let (speed, others) = run(6e6, 4e6, 1e9, 3, 40);
        assert!((3.8e6..4.9e6).contains(&speed), "{speed} {others:?}");
        assert!(others.iter().all(|s| *s > 300_000.0), "the others still get something: {others:?}");
    }

    #[test]
    fn a_slow_server_does_not_punish_the_others() {
        let (speed, others) = run(6e6, 4e6, 500_000.0, 2, 30);
        assert_eq!(speed, 500_000.0);
        assert!(others.iter().all(|s| *s > 1.9e6), "{others:?}");
    }
}
