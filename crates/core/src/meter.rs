//! Speed and time left as people want to read them. Data comes in gulps, above all from a browser: nothing for two seconds, then ten
//! megabytes at once. Shown as it is, that would be "0", then "30 MB/s" on a line that can carry 6.
use std::collections::VecDeque;
use std::time::Duration;

/// The speed is the average of so many seconds if data flows evenly. The longer the pauses between the gulps, the more seconds.
const SHORT: f64 = 5.0;
const PAUSES: f64 = 4.0;
const WIDE: f64 = 18.0;
/// … and the time left follows the average of these.
const LONG: f64 = 30.0;
/// Before that much time has passed there is nothing to say about the speed.
const FIRST: f64 = 0.9;
/// So long after the first data there is no time left yet: it would begin far too high.
const EARLY: f64 = 5.0;
/// A pause of this length still counts as a part of the next gulp. After that the speed goes down.
const PAUSE: f64 = 4.0;

#[derive(Default)]
pub struct Meter {
    /// Time and all bytes until then, one entry for each moment in which something arrived.
    marks: VecDeque<(f64, u64)>,
    now: f64,
    /// When the first data arrived.
    begun: Option<f64>,
    /// Seconds for the speed at the moment. Widens at once and narrows slowly.
    span: f64,
    left: Option<f64>,
}

impl Meter {
    /// `done`: all bytes so far. Called about twice a second.
    pub fn note(&mut self, passed: Duration, done: u64) {
        self.now += passed.as_secs_f64();
        match self.marks.back() {
            // The first look: what was there before did not come over the line just now.
            None => self.marks.push_back((self.now, done)),
            // Something was thrown away and is loaded again.
            Some(&(_, last)) if done < last => {
                self.marks.clear();
                self.marks.push_back((self.now, done));
            }
            Some(&(time, last)) if done > last => {
                self.begun.get_or_insert(self.now);
                self.span = self.span.max((PAUSES * (self.now - time)).min(WIDE));
                self.marks.push_back((self.now, done));
            }
            _ => {}
        }
        self.span = (self.span - passed.as_secs_f64() * 0.1).max(SHORT);
        // One mark before the longest span stays, to know what was there at its beginning.
        while self.marks.len() > 2 && self.marks[1].0 < self.now - LONG {
            self.marks.pop_front();
        }
    }

    /// All bytes at a moment. Between two gulps they are taken as arriving evenly.
    fn at(&self, time: f64) -> f64 {
        let (mut before, all) = (self.marks[0], &self.marks);
        for &mark in all {
            if mark.0 >= time {
                let share = if mark.0 > before.0 { ((time - before.0) / (mark.0 - before.0)).clamp(0.0, 1.0) } else { 1.0 };
                return before.1 as f64 + (mark.1 - before.1) as f64 * share;
            }
            before = mark;
        }
        before.1 as f64
    }

    fn average(&self, span: f64) -> f64 {
        let (Some(first), Some(last)) = (self.marks.front(), self.marks.back()) else { return 0.0 };
        // Up to the last gulp. A longer pause counts too, so the speed sinks when really nothing comes any more.
        let end = if self.now - last.0 > PAUSE { self.now - PAUSE } else { last.0 };
        let begin = (end - span).max(first.0);
        if end - first.0 < FIRST {
            // Too early for a good number: what there is, over at least this time.
            return (last.1 - first.1) as f64 / FIRST.max(self.now - first.0);
        }
        (self.at(end) - self.at(begin)) / (end - begin).max(FIRST)
    }

    /// Bytes per second.
    pub fn speed(&self) -> f64 {
        self.average(self.span.max(SHORT))
    }

    /// Seconds for the rest. Runs down like a clock and bends only slowly when the speed changes.
    pub fn left(&mut self, passed: Duration, rest: Option<u64>) -> Option<f64> {
        let age = self.begun.map_or(0.0, |t| self.now - t);
        // The long average still contains the time before the first data in the beginning.
        let speed = if age < LONG { self.speed() } else { self.average(LONG) };
        let Some(rest) = rest.filter(|r| *r > 0 && speed > 1000.0 && age >= EARLY) else {
            // For a short pause the old value stays.
            self.left = self.left.filter(|_| rest.is_some_and(|r| r > 0) && speed > 0.0);
            return self.left;
        };
        let aim = rest as f64 / speed;
        let seconds = passed.as_secs_f64();
        let next = match self.left {
            Some(old) => {
                let clock = (old - seconds).max(0.0);
                // Far off (another speed limit, for example) it goes there faster.
                let bend = if (aim - clock).abs() > clock * 0.5 + 5.0 { 0.25 } else { 0.06 };
                clock + (aim - clock) * (bend * seconds / 0.5).min(1.0)
            }
            None => aim,
        };
        self.left = Some(next);
        self.left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(500);

    /// 6 MB/s that arrive in gulps of up to 20 MB, as the browser hands them over.
    #[test]
    fn gulps_look_like_an_even_flow() {
        let (mut meter, mut done, mut carried) = (Meter::default(), 0u64, 0u64);
        meter.note(Duration::ZERO, 0);
        let (mut shown, mut lefts) = (vec![], vec![]);
        for step in 1..160u64 {
            carried += 3_000_000;
            // Pauses between half a second and three and a half.
            if [1, 2, 3, 9, 10, 15, 16, 22, 23, 24].contains(&(step % 25)) || step % 25 == 0 {
                done += carried;
                carried = 0;
            }
            meter.note(STEP, done);
            shown.push(meter.speed());
            lefts.push(meter.left(STEP, Some(600_000_000 - done)));
        }
        let late = &shown[8..];
        assert!(late.iter().all(|s| (4.5e6..7.5e6).contains(s)), "{late:?}");
        assert!(shown.iter().all(|s| *s < 7.5e6), "never faster than the line: {shown:?}");
        // The time left only goes down, and never by more than a few seconds at once.
        let lefts: Vec<f64> = lefts.into_iter().flatten().skip(8).collect();
        assert!(lefts.len() > 135 && lefts.windows(2).all(|w| w[1] < w[0] + 0.8 && w[0] - w[1] < 3.0), "{lefts:?}");
        assert!((lefts.last().unwrap() - 20.0).abs() < 5.0, "{:?}", lefts.last());
    }

    /// Megabytes after each second of a 4K video that Firefox loaded on a line for 6 MB/s.
    #[test]
    fn a_real_download_stays_near_the_line_speed() {
        let real = [
            0.0, 1.5, 1.5, 13.6, 13.6, 13.6, 13.6, 22.2, 22.2, 29.1, 29.1, 45.2, 45.2, 56.5, 56.6, 68.0, 68.0, 68.0, 68.1, 79.5, 101.1, 106.9, 110.3, 118.2, 118.2, 124.8, 126.8,
            126.8, 149.9, 150.1, 150.1, 150.1, 150.1, 150.1, 171.0, 171.0, 189.4, 192.9, 192.9, 192.9, 192.9, 192.9, 231.8, 232.0, 232.0, 241.1, 241.1, 255.3, 255.3, 255.3, 255.3,
            255.3, 255.3, 276.0, 296.2, 296.4,
        ];
        let mut meter = Meter::default();
        meter.note(Duration::ZERO, 0);
        let shown: Vec<f64> = real
            .iter()
            .map(|mb| {
                meter.note(Duration::from_secs(1), (mb * 1e6) as u64);
                meter.speed() / 1e6
            })
            .collect();
        assert!(shown.iter().all(|s| *s < 7.0), "{shown:.1?}");
        assert!(shown[8..].iter().all(|s| *s > 2.5), "{shown:.1?}");
        assert!(shown.windows(2).all(|w| (w[1] - w[0]).abs() < 2.8), "{shown:.1?}");
        println!("{shown:.1?}");
    }

    /// Six seconds until YouTube's page is there, a drop, then the real flow.
    #[test]
    fn the_time_left_does_not_begin_with_an_hour() {
        let (mut meter, mut lefts) = (Meter::default(), vec![]);
        meter.note(Duration::ZERO, 0);
        for step in 1..80u64 {
            let done = match step {
                0..12 => 0,
                12..15 => 60_000,
                _ => (step - 14) / 4 * 3_000_000,
            };
            meter.note(STEP, done);
            lefts.extend(meter.left(STEP, Some(150_000_000 - done)));
        }
        // 1.5 MB/s need 100 seconds.
        assert!(lefts.iter().all(|l| *l < 170.0), "{lefts:.0?}");
        assert!((lefts[30] - 80.0).abs() < 25.0, "{lefts:.0?}");
    }

    #[test]
    fn a_first_gulp_is_no_record() {
        let mut meter = Meter::default();
        meter.note(Duration::ZERO, 50_000_000); // from yesterday
        assert_eq!(meter.speed(), 0.0);
        meter.note(STEP, 53_000_000);
        assert!(meter.speed() < 3.4e6, "{}", meter.speed());
    }

    #[test]
    fn a_break_is_no_zero_at_once_but_becomes_one() {
        let mut meter = Meter::default();
        for i in 0..40 {
            meter.note(STEP, i * 2_500_000);
        }
        let done = 39 * 2_500_000;
        (0..7).for_each(|_| meter.note(STEP, done));
        assert!((4.9e6..5.1e6).contains(&meter.speed()), "{}", meter.speed());
        (0..6).for_each(|_| meter.note(STEP, done));
        assert!((1e6..4e6).contains(&meter.speed()), "sinks: {}", meter.speed());
        (0..12).for_each(|_| meter.note(STEP, done));
        assert_eq!(meter.speed(), 0.0);
        // It comes back without a jump.
        meter.note(STEP, done + 30_000_000);
        assert!(meter.speed() < 6e6, "{}", meter.speed());
    }

    #[test]
    fn a_new_limit_shows_soon() {
        let mut meter = Meter::default();
        let mut done = 0;
        for _ in 0..40 {
            done += 3_000_000;
            meter.note(STEP, done);
        }
        for _ in 0..14 {
            done += 250_000;
            meter.note(STEP, done);
        }
        assert!(meter.speed() < 0.6e6, "{}", meter.speed());
    }
}
