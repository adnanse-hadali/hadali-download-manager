//! Reading the qualities of many YouTube videos in the browser. Slow on purpose: a person's pace does not alarm YouTube.
use hdm_core::Core;
use hdm_core::protocol::{ToBrowser, Video};
use std::time::{Duration, Instant};

/// Pages read at the same time, and the pause between two starts.
const AT_ONCE: usize = 2;
const PAUSE: Duration = Duration::from_millis(400);
const PATIENCE: Duration = Duration::from_secs(25);
/// The same for one piece of a playlist.
pub const LIST_PATIENCE: Duration = Duration::from_secs(40);
pub const NO_ANSWER: &str = "YouTube did not answer in the browser.";

/// Who says what is wrong with a playlist.
pub fn says(error: &str) -> String {
    if error.starts_with("YouTube ") { error.into() } else { format!("YouTube says: {error}") }
}

#[derive(PartialEq)]
enum State {
    No,
    Since(Instant),
    /// YouTube did not answer. It is asked again at this time.
    Later(Instant),
    Done,
}

pub struct Reading {
    pub video: Video,
    state: State,
    misses: usize,
}

impl Reading {
    pub fn new(video: Video) -> Self {
        let state = if video.error.is_none() { State::No } else { State::Done };
        Self { video, state, misses: 0 }
    }

    pub fn done(&self) -> bool {
        self.state == State::Done
    }

    /// Nothing is known yet, but it is being found out.
    pub fn fresh(&self) -> bool {
        matches!(self.state, State::No | State::Since(_))
    }

    /// YouTube did not want to answer. It is asked again later.
    pub fn waits(&self) -> bool {
        matches!(self.state, State::Later(_))
    }

    pub fn answer(&mut self, core: &Core, video: Video) {
        self.state = State::Done;
        if let Some(at) = video.error.as_ref().and_then(|e| core.next_try(e, self.misses)) {
            // It may pass, so nothing is shown as wrong. The video can be downloaded meanwhile, only its size is unknown.
            (self.state, self.misses) = (State::Later(at), self.misses + 1);
        } else if video.error.is_some() {
            self.video.error = video.error;
        } else {
            let old = std::mem::replace(&mut self.video, video);
            if self.video.title.is_empty() {
                self.video.title = old.title;
            }
        }
    }

    pub fn again(&mut self) {
        (self.state, self.misses, self.video.error) = (State::No, 0, None);
    }
}

/// Asks for the next video and gives up on those without an answer. Tells how many are being read now, and whether one was given up.
pub fn read_next<'a>(core: &Core, last_start: &mut Instant, videos: impl Iterator<Item = &'a mut Reading>) -> (usize, bool) {
    let (mut open, mut next, mut changed) = (0, None, false);
    for reading in videos {
        match reading.state {
            // Can still be downloaded, only the size stays unknown.
            State::Since(at) if at.elapsed() > PATIENCE => (reading.state, changed) = (State::Done, true),
            State::Since(_) => open += 1,
            State::No if next.is_none() => next = Some(reading),
            State::Later(at) if next.is_none() && at <= Instant::now() => next = Some(reading),
            _ => {}
        }
    }
    if open < AT_ONCE
        && last_start.elapsed() > PAUSE
        && let Some(reading) = next
        && core.ask_browser(ToBrowser::ReadVideo { id: reading.video.id.clone() })
    {
        reading.state = State::Since(Instant::now());
        *last_start = Instant::now();
        open += 1;
    }
    (open, changed)
}
