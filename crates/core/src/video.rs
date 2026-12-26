//! One video: invisible players in the browser load it and send along what they receive. We share out the parts, sort, check and join.
use crate::protocol::{Codec, ToBrowser};
use crate::{Core, Item, Source, lanes, place};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use engine::Limits;
use media::{Recording, Tags};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::block_in_place;
use tokio::time::timeout;

pub(crate) enum Input {
    Open(u32, u32, String),
    /// base64
    Data(u32, u32, String),
    Abort(u32, u32),
    Page(u32, Page),
    /// This browser closed its connection.
    Gone,
    Stop,
}

pub(crate) struct Page {
    /// Everything up to this second is loaded, counted from the player's position.
    pub at: f64,
    pub ad: bool,
    pub ended: bool,
    pub broken: Option<String>,
    pub error: Option<String>,
}

enum End {
    Complete,
    Stopped,
    Failed(String),
}

/// After so many attempts in a row without progress there is a longer pause.
const TRIES: u32 = 3;
/// A player that sends nothing for so long is opened again.
const STUCK: Duration = Duration::from_secs(25);
/// The pause before a page whose player gave up is opened again. It grows with each attempt.
const PAUSE: Duration = Duration::from_secs(4);
const TICK: Duration = Duration::from_millis(500);

struct Lane {
    number: u32,
    at: f64,
    /// Data arrived after it was sent to its current part.
    delivers: bool,
    sent: Instant,
    /// The last sign of progress.
    moved: Instant,
    ad: bool,
    broken: Option<(String, Instant)>,
}

struct Work<'a> {
    core: &'a Arc<Core>,
    item: &'a Item,
    video: &'a str,
    duration: f64,
    height: u32,
    codec: Codec,
    recording: Recording,
    lanes: Vec<Lane>,
    next_number: u32,
    /// Fewer than wished when YouTube does not let all of them play.
    most: usize,
    tries: u32,
    /// Where players were sent, and how often. A part that is still missing afterwards was left out by them.
    visits: Vec<(f64, u32)>,
    best_seconds: f64,
    /// A speed limit is reached until then.
    hold: Option<Instant>,
    /// YouTube sends nothing at the moment. The next attempt is at this time.
    rest: Option<Instant>,
    /// Pauses in a row without progress in between.
    misses: usize,
    /// YouTube sends another version than its list says, so the size is a guess.
    other: bool,
    limits: Arc<Limits>,
}

impl Core {
    pub(crate) fn start_video(self: &Arc<Self>, item: Item) {
        let (send, inbox) = mpsc::channel(256);
        let id = item.id;
        let limits = self.enter(&item, None, Some(send), "Opening the video…");
        let core = self.clone();
        self.handle.spawn(async move {
            let kept = core.state().kept.remove(&id);
            let (recording, end) = core.record(&item, kept, inbox, limits).await;
            core.youtube_ends(id, false);
            core.ask_browser(ToBrowser::CapStop { job: id, lane: None, reuse: !matches!(end, End::Failed(_)) });
            match end {
                End::Complete => {
                    core.note(id, "Joining picture and sound…");
                    let result = block_in_place(|| core.join_video(&item, recording.expect("a complete recording")));
                    core.state().leave(id);
                    match result {
                        Ok(path) => core.done(id, &path),
                        Err(e) => core.fail(id, Some(e)),
                    }
                }
                other => {
                    let again = {
                        let mut state = core.state();
                        state.leave(id);
                        if let Some(recording) = recording.filter(|_| state.items.contains_key(&id)) {
                            state.kept.insert(id, recording);
                        }
                        // Stopped and started again before the stop was through.
                        state.items.get(&id).filter(|i| i.phase == crate::Phase::Running && !state.closing).cloned()
                    };
                    if let End::Failed(why) = other {
                        core.fail(id, Some(why));
                    } else if let Some(item) = again {
                        core.start_video(item);
                    }
                }
            }
            core.emit(crate::Event::Changed);
            core.pump();
        });
    }

    pub(crate) fn note(&self, id: i64, note: &str) {
        if let Some(run) = self.state().running.get_mut(&id) {
            run.live.note = note.into();
        }
    }

    async fn record(self: &Arc<Self>, item: &Item, kept: Option<Recording>, mut inbox: mpsc::Receiver<Input>, limits: Arc<Limits>) -> (Option<Recording>, End) {
        let Source::Video { id: video, duration, height, codec, .. } = &item.source else { return (None, End::Failed("not a video".into())) };
        let recording = match kept {
            Some(r) => r,
            None => match Recording::new(&item.temp, *duration, *height) {
                Ok(r) => r,
                Err(e) => return (None, End::Failed(format!("Cannot write to {}: {e}", item.temp.display()))),
            },
        };
        let best_seconds = recording.progress().seconds;
        let mut work = Work {
            core: self,
            item,
            video,
            duration: *duration,
            height: *height,
            codec: *codec,
            recording,
            lanes: Vec::new(),
            next_number: 0,
            most: usize::MAX,
            tries: 0,
            visits: Vec::new(),
            best_seconds,
            hold: None,
            rest: None,
            misses: 0,
            other: false,
            limits,
        };
        let mut tick = Instant::now() - TICK;
        loop {
            if tick.elapsed() >= TICK {
                tick = Instant::now();
                if let Some(end) = work.tick().and_then(|end| work.patient(end)) {
                    return (Some(work.recording), end);
                }
            }
            match timeout(TICK, inbox.recv()).await {
                Ok(None) | Ok(Some(Input::Stop)) => return (Some(work.recording), End::Stopped),
                Ok(Some(input)) => match work.take(input).map(|end| end.and_then(|end| work.patient(end))) {
                    Ok(None) => {}
                    Ok(Some(end)) => return (Some(work.recording), end),
                    Err(e) => return (None, End::Failed(e.to_string())),
                },
                Err(_) => {}
            }
        }
    }

    fn join_video(&self, item: &Item, recording: Recording) -> Result<std::path::PathBuf, String> {
        let Source::Video { id, channel, codec, .. } = &item.source else { return Err("not a video".into()) };
        let current = self.item(item.id).map_or_else(|| item.clone(), |(i, _)| i); // name or folder may have changed
        let (picture, sound) = recording.finish().map_err(|e| e.to_string())?;
        let ending = current.name.rsplit_once('.').map_or("mkv", |(_, e)| e);
        let joined = item.temp.join(format!("joined.{ending}"));
        let title = current.name.rsplit_once('.').map_or(current.name.as_str(), |(n, _)| n);
        let link = format!("https://www.youtube.com/watch?v={id}");
        let picture = (*codec != Codec::Sound).then_some(&picture);
        media::join(&self.ffmpeg, picture, &sound, &Tags { title, artist: channel, link: &link }, &joined).map_err(|e| e.to_string())?;
        place::move_to(&joined, &current.folder, &current.name).map_err(|e| format!("Cannot write to {}: {e}", current.folder.display()))
    }
}

impl Work<'_> {
    fn take(&mut self, input: Input) -> Result<Option<End>, media::Problem> {
        let key = |lane: u32, stream: u32| (lane as u64) << 32 | stream as u64;
        match input {
            Input::Open(lane, stream, mime) => self.recording.open(key(lane, stream), &mime),
            Input::Data(lane, stream, text) => {
                let Ok(data) = STANDARD.decode(text) else { return Ok(None) };
                let wait = self.limits.book(data.len());
                if wait > Duration::from_millis(600) {
                    if self.hold.is_none() {
                        self.tell(ToBrowser::CapPace { job: self.item.id, hold: true });
                    }
                    self.hold = Some(Instant::now() + wait);
                }
                block_in_place(|| self.recording.feed(key(lane, stream), &data))?;
                if let Some(lane) = self.lane(lane) {
                    let first = !lane.delivers;
                    (lane.moved, lane.delivers) = (Instant::now(), true);
                    if first {
                        self.core.youtube_ends(self.item.id, true);
                    }
                }
            }
            Input::Abort(lane, stream) => self.recording.abort(key(lane, stream)),
            Input::Page(number, page) => {
                let others = self.lanes.iter().any(|l| l.number != number && l.delivers);
                let Some(lane) = self.lanes.iter_mut().find(|l| l.number == number) else { return Ok(None) };
                if let Some(error) = page.error {
                    if !others {
                        return Ok(Some(End::Failed(error)));
                    }
                    // YouTube lets fewer players in than we wished for. The others do its part.
                    self.lanes.retain(|l| l.number != number);
                    self.most = self.lanes.len();
                    self.tell(ToBrowser::CapStop { job: self.item.id, lane: Some(number), reuse: false });
                    return Ok(None);
                }
                // Right after a jump the page still reports its old position.
                if lane.sent.elapsed() > Duration::from_secs(3) || (lane.delivers && (page.at - lane.at).abs() < 60.0) {
                    lane.at = page.at;
                }
                if page.ended {
                    lane.at = lane.at.max(self.duration);
                }
                lane.ad = page.ad;
                if page.ad {
                    lane.moved = Instant::now();
                }
                match page.broken {
                    Some(why) => _ = lane.broken.get_or_insert((why, Instant::now())),
                    None => lane.broken = None,
                }
                if self.recording.progress().complete {
                    return Ok(Some(End::Complete));
                }
            }
            Input::Gone => {
                // Not fatal: what we have stays, and the rest is loaded when a browser is back.
                if !self.core.youtube_connected() {
                    self.lanes.clear();
                    self.hold = None;
                }
            }
            Input::Stop => return Ok(Some(End::Stopped)),
        }
        Ok(None)
    }

    /// A failure that may pass becomes a pause. Then nothing is shown as failed, and it goes on by itself.
    fn patient(&mut self, end: End) -> Option<End> {
        let End::Failed(why) = &end else { return Some(end) };
        let Some(until) = self.core.next_try(why, self.misses) else { return Some(end) };
        self.misses += 1;
        self.tell(ToBrowser::CapStop { job: self.item.id, lane: None, reuse: false });
        self.lanes.clear();
        self.visits.clear();
        (self.tries, self.hold, self.rest) = (0, None, Some(until));
        let progress = self.recording.progress();
        self.show(&progress);
        self.core.pump(); // meanwhile something else may use the place
        None
    }

    fn tell(&self, message: ToBrowser) -> bool {
        self.core.ask_browser(message)
    }

    fn lane(&mut self, number: u32) -> Option<&mut Lane> {
        self.lanes.iter_mut().find(|l| l.number == number)
    }

    /// How often a player was sent to about this place.
    fn visits(&self, at: f64) -> u32 {
        self.visits.iter().find(|(place, _)| (place - at).abs() < 2.0).map_or(0, |(_, times)| *times)
    }

    fn visit(&mut self, at: f64) {
        match self.visits.iter_mut().find(|(place, _)| (place - at).abs() < 2.0) {
            Some((_, times)) => *times += 1,
            None => self.visits.push((at, 1)),
        }
    }

    fn open(&mut self, at: f64) -> bool {
        let number = self.next_number;
        // Some places can only be played through, so a second attempt begins earlier.
        let begin = (at - 5.0 * self.visits(at).min(2) as f64).max(0.0);
        let asked = self.tell(ToBrowser::Capture { job: self.item.id, lane: number, video: self.video.into(), height: self.height, codec: self.codec, at: begin });
        if asked {
            self.visit(at);
            self.next_number += 1;
            let now = Instant::now();
            self.lanes.push(Lane { number, at, delivers: false, sent: now, moved: now, ad: false, broken: None });
        }
        asked
    }

    /// Twice a second: shows the progress, sends free players to new parts and replaces those that are stuck.
    fn tick(&mut self) -> Option<End> {
        let progress = self.recording.progress();
        if progress.complete {
            return Some(End::Complete);
        }
        if progress.seconds > self.best_seconds + 20.0 {
            (self.best_seconds, self.tries, self.misses) = (progress.seconds, 0, 0);
        }
        if self.lanes.is_empty() {
            self.rest = self.core.wait_for_youtube(self.item.id).or(self.rest.filter(|t| *t > Instant::now()));
        }
        self.show(&progress);
        if self.rest.is_some() {
            return None;
        }
        if let Some(until) = self.hold {
            if Instant::now() < until {
                self.lanes.iter_mut().for_each(|l| l.moved = Instant::now());
                return None;
            }
            self.hold = None;
            self.tell(ToBrowser::CapPace { job: self.item.id, hold: false });
        }

        // Stuck ones first.
        let stuck = |l: &Lane, tries: u32| l.broken.as_ref().is_some_and(|(_, since)| since.elapsed() > PAUSE * (tries + 1)) || l.moved.elapsed() > STUCK;
        if let Some(i) = self.lanes.iter().position(|l| stuck(l, self.tries)) {
            let lane = self.lanes.remove(i);
            self.tell(ToBrowser::CapStop { job: self.item.id, lane: Some(lane.number), reuse: false });
            self.tries += 1;
            if self.tries > TRIES {
                return Some(End::Failed(lane.broken.map_or("The video page stopped sending data.".into(), |(why, _)| format!("YouTube stopped the video: {why}"))));
            }
        }

        let holes = self.recording.holes();
        let ats: Vec<f64> = self.lanes.iter().map(|l| l.at).collect();
        let free = lanes::free(&holes, &ats);
        // One that was just sent somewhere gets a moment to arrive there.
        let ready = |l: &Lane| l.delivers && l.sent.elapsed() > Duration::from_secs(2) || l.sent.elapsed() > Duration::from_secs(8);
        if let Some(i) = free.iter().copied().find(|i| ready(&self.lanes[*i])) {
            let others: Vec<f64> = self.lanes.iter().enumerate().filter(|(n, _)| *n != i).map(|(_, l)| l.at).collect();
            let number = self.lanes[i].number;
            match lanes::next(&holes, &others) {
                Some(at) => {
                    let before = self.visits(at);
                    if before > 0 {
                        // A player was here and sent something, but not this part, for example because it changed to another
                        // quality by itself. A fresh page has forgotten that.
                        self.lanes.remove(i);
                        self.tell(ToBrowser::CapStop { job: self.item.id, lane: Some(number), reuse: false });
                        if before > TRIES {
                            return Some(End::Failed("YouTube's player leaves out a part of this video. Another quality may work.".into()));
                        }
                        self.open(at);
                        return None;
                    }
                    self.visit(at);
                    self.tell(ToBrowser::CapSeek { job: self.item.id, lane: number, at });
                    let now = Instant::now();
                    let lane = &mut self.lanes[i];
                    (lane.at, lane.delivers, lane.sent, lane.moved) = (at, false, now, now);
                }
                None => {
                    self.lanes.remove(i);
                    self.tell(ToBrowser::CapStop { job: self.item.id, lane: Some(number), reuse: true });
                }
            }
            return None;
        }

        let wished = self.most.min(self.core.players_for_one());
        if self.lanes.is_empty() {
            let at = holes.first().map_or(0.0, |h| h.0);
            if !self.open(at) {
                let other = !self.core.browser_names().is_empty();
                self.core.note(self.item.id, if other { "Waiting for a browser with HDM's own extension." } else { "Waiting for your browser. Please open it." });
            }
        } else if self.lanes.len() < wished
            && free.is_empty()
            && self.lanes.iter().all(|l| l.delivers)
            && let Some(at) = lanes::next(&holes, &ats)
        {
            self.open(at);
        }
        None
    }

    fn show(&mut self, progress: &media::Progress) {
        let mut state = self.core.state();
        let whole = self.duration.max(1.0);
        let share = (progress.seconds / whole).min(1.0);
        if let Some(run) = state.running.get_mut(&self.item.id) {
            let delivering = self.lanes.iter().filter(|l| l.delivers).count();
            run.live.connections = delivering;
            run.live.can_resume = true;
            run.live.waiting = self.rest.is_some();
            run.live.note = if let Some(until) = self.rest {
                match until.saturating_duration_since(Instant::now()).as_secs() {
                    0 => "YouTube is not sending right now. Another video tries it first.".into(),
                    s => format!("YouTube is not sending right now. Trying again in {}:{:02}", s / 60, s % 60),
                }
            } else if self.lanes.is_empty() {
                run.live.note.clone()
            } else if self.lanes.iter().all(|l| l.broken.is_some()) {
                "Connecting to YouTube again…".into()
            } else if self.lanes.iter().all(|l| l.ad) {
                "Waiting for an advert to end…".into()
            } else if delivering == 0 && progress.bytes == 0 {
                "Opening the video…".into()
            } else {
                String::new()
            };
            // From hole to hole: what is loaded, and where it goes on.
            let holes = self.recording.holes();
            let (mut from, mut pieces) = (0.0, Vec::new());
            for (a, b) in holes.into_iter().filter(|(a, b)| b - a > whole / 1000.0) {
                let busy = self.lanes.iter().any(|l| l.delivers && l.at > a - 12.0 && l.at < b);
                pieces.push(crate::Piece { from: (from / whole) as f32, pos: (a / whole) as f32, to: (b / whole) as f32, busy });
                from = b;
            }
            if whole - from > whole / 1000.0 {
                pieces.push(crate::Piece { from: (from / whole) as f32, pos: 1.0, to: 1.0, busy: false });
            }
            run.live.pieces = pieces;
        }
        if let Some(i) = state.items.get_mut(&self.item.id) {
            match self.item.size {
                // The picture is loaded too but not kept, so only the sound's share counts.
                Some(size) if self.codec == Codec::Sound => i.done = (size as f64 * share) as u64,
                // YouTube may send another version than expected, then the size is only a guess until the end.
                promised => {
                    let guess = (progress.bytes as f64 / share.max(0.001)) as u64;
                    // Once it is clear, it stays so. And a guess that is good enough stays too, or the numbers would tremble.
                    self.other |= share >= 0.1 && promised.is_some_and(|size| guess.abs_diff(size) >= size / 4);
                    let near = i.size.filter(|old| share < 0.98 && guess.abs_diff(*old) < old / 25);
                    i.size = promised.filter(|_| !self.other).or(near).or((progress.seconds > 5.0).then_some(guess));
                    i.done = i.size.map_or(progress.bytes, |size| progress.bytes.min(size));
                }
            }
        }
    }
}
