//! Speed limits. A download can stand under several at once: one for everything, one for its queue, one of its own.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Limiter {
    /// Bytes per second, 0 = no limit.
    rate: AtomicU64,
    /// Moment up to which the allowance is already used.
    used_until: Mutex<Instant>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { rate: AtomicU64::new(0), used_until: Mutex::new(Instant::now()) }
    }
}

impl Limiter {
    pub fn set(&self, bytes_per_second: u64) {
        let mut until = self.used_until.lock().unwrap();
        let old = self.rate.swap(bytes_per_second, Ordering::Relaxed);
        if old != bytes_per_second {
            // What was taken in advance stays taken, only at the new speed. Otherwise each change would be a gift.
            let now = Instant::now();
            let ahead = until.saturating_duration_since(now).as_secs_f64() * old as f64;
            *until = if bytes_per_second > 0 { now + Duration::from_secs_f64((ahead / bytes_per_second as f64).min(30.0)) } else { now };
        }
    }

    pub fn get(&self) -> u64 {
        self.rate.load(Ordering::Relaxed)
    }

    /// Books these bytes. Returns how long to wait before taking more.
    fn book(&self, bytes: usize) -> Duration {
        let rate = self.get();
        if rate == 0 {
            return Duration::ZERO;
        }
        let mut until = self.used_until.lock().unwrap();
        let now = Instant::now();
        *until = (*until).max(now) + Duration::from_secs_f64(bytes as f64 / rate as f64);
        until.saturating_duration_since(now)
    }
}

/// The limits one download stands under. They can be exchanged while it runs, for example when it moves to another queue.
#[derive(Default)]
pub struct Limits(Mutex<Vec<Arc<Limiter>>>);

impl std::fmt::Debug for Limits {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_list().entries(self.0.lock().unwrap().iter().map(|l| l.get())).finish()
    }
}

impl Limits {
    pub fn set(&self, limits: Vec<Arc<Limiter>>) {
        *self.0.lock().unwrap() = limits;
    }

    /// Books the bytes everywhere. The strictest limit decides how long to wait.
    pub fn book(&self, bytes: usize) -> Duration {
        self.0.lock().unwrap().iter().map(|l| l.book(bytes)).max().unwrap_or_default()
    }

    pub async fn pass(&self, bytes: usize) {
        let wait = self.book(bytes);
        // Short waits add up to the same thing and keep the program responsive.
        if wait > Duration::from_millis(20) {
            tokio::time::sleep(wait.min(Duration::from_secs(30))).await;
        }
    }
}
