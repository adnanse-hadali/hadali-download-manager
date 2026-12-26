//! What happens when YouTube does not send a video: wait, then try again by itself. The pauses grow, and all videos share them,
//! so YouTube gets one careful question instead of a crowd of them. Nothing here tries to get around a refusal.
use crate::{Core, State};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Tests make the pauses shorter by this factor.
#[doc(hidden)]
pub static HURRY: AtomicU32 = AtomicU32::new(1);

const fn minutes(n: u64) -> Duration {
    Duration::from_secs(n * 60)
}
/// YouTube turned this computer away for a while ("not a bot"). The last pause is used from then on.
const REFUSED: [Duration; 6] = [minutes(2), minutes(5), minutes(10), minutes(20), minutes(40), minutes(60)];
/// Only one video has trouble. After the last pause the download ends with YouTube's reason.
const TROUBLE: [Duration; 6] = [Duration::from_secs(15), Duration::from_secs(45), minutes(2), minutes(5), minutes(10), minutes(20)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// All of YouTube refuses for the moment.
    Everything,
    /// Perhaps only a moment's trouble with this video.
    Moment,
    /// Waiting does not help: removed, private, wants the user's sign-in, …
    Final,
}

/// Sorts YouTube's words. What is unknown (another language, for example) counts as a moment's trouble.
fn refusal(reason: &str) -> Refusal {
    let reason = reason.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| reason.contains(w));
    if has(&["not a bot", "too many requests", "unusual traffic"]) {
        Refusal::Everything
    } else if has(&["try again later"]) {
        Refusal::Moment
    } else if has(&[
        "private",
        "members",
        "your age",
        "age-restricted",
        "inappropriate for some",
        "sign in",
        "log in",
        "removed",
        "terminated",
        "copyright",
        "your country",
        "no longer available",
        "requires payment",
        "live event",
        "premiere",
        "recording is not available",
    ]) {
        Refusal::Final
    } else {
        Refusal::Moment
    }
}

/// The pause that all YouTube downloads share.
#[derive(Default)]
pub struct Rest {
    until: Option<Instant>,
    step: usize,
    /// After the pause one download goes first. The others follow when it gets something.
    scout: Option<i64>,
}

impl Rest {
    fn begin(&mut self, now: Instant) -> Instant {
        // Several were refused at the same time: that is one refusal.
        if let Some(until) = self.until.filter(|t| *t > now) {
            return until;
        }
        let until = now + REFUSED[self.step.min(REFUSED.len() - 1)] / HURRY.load(Relaxed);
        *self = Self { until: Some(until), step: self.step + 1, scout: None };
        until
    }

    /// None: go ahead. Else until when to wait.
    fn wait(&mut self, id: i64, now: Instant) -> Option<Instant> {
        let until = self.until?;
        if until > now {
            return Some(until);
        }
        (*self.scout.get_or_insert(id) != id).then_some(until)
    }

    fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|t| t > now) || self.scout.is_some()
    }

    /// This download got something, or it has ended.
    fn end(&mut self, id: i64, fine: bool) {
        if self.scout != Some(id) {
            return;
        }
        if fine { *self = Self::default() } else { self.scout = None }
    }
}

impl State {
    pub(crate) fn youtube_rests(&self) -> bool {
        self.rest.active(Instant::now())
    }
}

impl Core {
    /// When to try again after this answer, or None if that is no use. `misses`: failures in a row before this one.
    pub fn next_try(&self, reason: &str, misses: usize) -> Option<Instant> {
        match refusal(reason) {
            Refusal::Final => None,
            Refusal::Everything => Some(self.state().rest.begin(Instant::now())),
            Refusal::Moment => pause(misses).map(|pause| Instant::now() + pause),
        }
    }

    pub(crate) fn wait_for_youtube(&self, id: i64) -> Option<Instant> {
        self.state().rest.wait(id, Instant::now())
    }

    pub(crate) fn youtube_ends(&self, id: i64, fine: bool) {
        self.state().rest.end(id, fine);
    }
}

/// The pause after so many failures in a row of one video. None: give up.
fn pause(misses: usize) -> Option<Duration> {
    TROUBLE.get(misses).map(|p| *p / HURRY.load(Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_are_told_apart() {
        for (reason, kind) in [
            ("Sign in to confirm you’re not a bot", Refusal::Everything),
            ("Sign in to confirm your age", Refusal::Final),
            ("Video unavailable", Refusal::Moment),
            ("This content isn’t available, try again later.", Refusal::Moment),
            ("Something went wrong. Refresh or try again later.", Refusal::Moment),
            ("This video is private", Refusal::Final),
            ("Join this channel to get access to members-only content", Refusal::Final),
            ("This video has been removed by the uploader", Refusal::Final),
            ("The uploader has not made this video available in your country", Refusal::Final),
            ("Ein Fehler ist aufgetreten", Refusal::Moment),
        ] {
            assert_eq!(refusal(reason), kind, "{reason}");
        }
    }

    #[test]
    fn all_wait_together_and_one_goes_first() {
        let (mut rest, start) = (Rest::default(), Instant::now());
        assert_eq!(rest.wait(1, start), None);
        let until = rest.begin(start);
        assert_eq!(until, start + minutes(2));
        assert_eq!(rest.begin(start + minutes(1)), until, "a second refusal in the same pause does not make it longer");
        assert_eq!((rest.wait(1, start), rest.wait(2, start)), (Some(until), Some(until)));
        let later = until + Duration::from_secs(1);
        assert_eq!(rest.wait(2, later), None);
        assert!(rest.wait(1, later).is_some() && rest.wait(2, later).is_none(), "only the first one asks");
        // Refused again: a longer pause.
        assert_eq!(rest.begin(later), later + minutes(5));
        let later = later + minutes(6);
        assert_eq!(rest.wait(1, later), None);
        rest.end(2, true);
        assert!(rest.active(later), "somebody else's data says nothing");
        rest.end(1, false); // stopped by the user before anything came
        assert_eq!(rest.wait(2, later), None);
        rest.end(2, true);
        assert!(!rest.active(later) && rest.wait(1, later).is_none());
        assert_eq!(rest.begin(later), later + minutes(2), "after a success it begins small again");
    }
}
