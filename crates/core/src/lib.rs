//! Everything the app does, without any window.
mod balance;
pub mod choices;
mod lanes;
pub mod link;
pub mod links;
mod meter;
mod patience;
mod place;
pub mod protocol;
mod queues;
pub mod site;
mod store;
mod video;

use engine::{Control, Engine, Job, Limiter, Limits, State as Run};
use interprocess::local_socket::tokio::prelude::*;
#[doc(hidden)]
pub use patience::HURRY;
pub use place::category;
use protocol::{Codec, FromBrowser, ToBrowser, Video, read_frame, write_frame};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::Store;
pub use store::{Buttons, Colours, Column, Item, MAIN_QUEUE, Phase, Queue, Settings, Source};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::time::sleep;

#[derive(Clone, Debug)]
pub enum Event {
    /// The list or the queues changed.
    Changed,
    /// A caught download wants a name, a folder and a decision.
    AskFile(i64),
    /// The user pressed the button on a video.
    AskVideo(Video),
    /// The user pressed the button on a video of another website.
    AskSite(Arc<site::Found>),
    /// The user pressed the button on a playlist with this address.
    AskPlaylist(String),
    VideoRead(Video),
    /// The answer to `look_into`.
    LinkRead {
        url: String,
        answer: Result<links::Behind, String>,
    },
    Playlist {
        list: String,
        title: String,
        videos: Vec<Video>,
        error: Option<String>,
        last: bool,
    },
    Started {
        id: i64,
        by_queue: bool,
    },
    Finished(i64),
    Failed(i64),
    /// A browser connected (true) or the last one left.
    Browser(bool),
    Show,
}

/// What the user decided about a new download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Now,
    /// At once, but without windows of its own: it was started from a list that shows its progress.
    Quietly,
    /// Wait in this queue.
    Queue(i64),
}

/// A part of a download, in shares of the whole (0..1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Piece {
    pub from: f32,
    pub pos: f32,
    pub to: f32,
    pub busy: bool,
}

/// What is going on right now, for the windows.
#[derive(Clone, Debug, Default)]
pub struct Live {
    /// Bytes per second, as a calm average.
    pub speed: f64,
    /// Seconds
    pub left: Option<f64>,
    /// Nothing comes at the moment, and it tries again by itself.
    pub waiting: bool,
    pub connections: usize,
    pub pieces: Vec<Piece>,
    pub can_resume: bool,
    pub note: String,
}

struct Running {
    control: Option<Arc<Control>>,
    video: Option<mpsc::Sender<video::Input>>,
    live: Live,
    meter: meter::Meter,
    /// The speed of this very moment, for the minimum speed of queues.
    flow: f64,
    last: (Instant, u64),
    limits: Arc<Limits>,
    /// The user's limit for this download, and the one that serves the minimum speed of queues.
    own: Arc<Limiter>,
    squeeze: Arc<Limiter>,
}

impl State {
    /// A download does not run any more. `measure` counts whole seconds, so the rest of its time is added here.
    fn leave(&mut self, id: i64) {
        if let (Some(run), Some(item)) = (self.running.remove(&id), self.items.get_mut(&id)) {
            item.spent += run.last.0.elapsed().as_millis().max(1) as u64;
        }
    }
}

impl Running {
    fn stop(&self) {
        if let Some(control) = &self.control {
            control.stop();
        }
        if let Some(video) = &self.video {
            let _ = video.try_send(video::Input::Stop);
        }
    }
}

struct Browser {
    send: mpsc::UnboundedSender<ToBrowser>,
    name: String,
    youtube: bool,
}

struct State {
    store: Store,
    settings: Settings,
    items: BTreeMap<i64, Item>,
    queues: BTreeMap<i64, Queue>,
    queue_limits: HashMap<i64, Arc<Limiter>>,
    running: HashMap<i64, Running>,
    browsers: BTreeMap<u64, Browser>,
    /// The browser the user used last.
    current: u64,
    /// Stopped videos whose data is kept until the app closes.
    kept: HashMap<i64, media::Recording>,
    rest: patience::Rest,
    /// The program is ending: stopped downloads stay "running" in the list, so that they go on at the next start.
    closing: bool,
}

pub struct Core {
    dir: PathBuf,
    pub ffmpeg: PathBuf,
    engine: Engine,
    /// The limit for everything together.
    total: Arc<Limiter>,
    state: Mutex<State>,
    events: Box<dyn Fn(Event) + Send + Sync>,
    handle: Handle,
    saving: AtomicBool,
}

/// Where list, settings and channel live.
pub fn data_dir() -> PathBuf {
    std::env::var_os("HDM_DIR").map(PathBuf::from).or_else(|| dirs::data_local_dir().map(|d| d.join("hdm"))).unwrap_or_else(|| "hdm-data".into())
}

/// Until version 0.2 the app was called Grab. Its list and settings are copied once; the old folder stays as it is.
fn take_over_old_list(dir: &Path) {
    let Some(old) = dir.parent().map(|p| p.join("grab")).filter(|_| dir.file_name().is_some_and(|n| n == "hdm")) else { return };
    if dir.join("hdm.db").exists() || !old.join("grab.db").exists() {
        return;
    }
    for ending in ["-wal", ""] {
        let _ = std::fs::copy(old.join(format!("grab.db{ending}")), dir.join(format!("hdm.db{ending}")));
    }
}

/// A name that is valid on Linux and Windows.
pub fn clean_name(name: &str) -> String {
    engine::name::clean(&readable(name))
}

/// Replaces the signs that file names cannot have by something that reads well: "Agent 327: Barbershop?" becomes
/// "Agent 327 - Barbershop".
fn readable(title: &str) -> String {
    let title = title.replace(": ", " - ").replace(['/', '\\', '|', ':'], "-").replace('"', "'").replace(['?', '*', '<', '>'], "");
    title.trim().trim_end_matches('.').to_string()
}

#[cfg(test)]
#[test]
fn titles_become_good_names() {
    for (title, name) in [
        ("Agent 327: Operation", "Agent 327 - Operation"),
        ("\"Gran Dillama\" - Short", "'Gran Dillama' - Short"),
        ("AC/DC | Live?", "AC-DC - Live"),
        ("First release.", "First release"),
    ] {
        assert_eq!(clean_name(title), name);
    }
}

/// The ffmpeg next to the app if there is one, else the system's.
fn find_ffmpeg() -> PathBuf {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(name))).filter(|p| p.exists()).unwrap_or_else(|| name.into())
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Core {
    /// Must be called inside a tokio runtime. Fails with `AddrInUse` if the app is already running.
    pub async fn start(dir: &Path, events: impl Fn(Event) + Send + Sync + 'static) -> Result<Arc<Self>, Box<dyn std::error::Error + Send + Sync>> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let listener = link::listen(dir).await?;
        take_over_old_list(dir);
        let store = Store::open(&dir.join("hdm.db"))?;
        let settings = store.settings();
        let mut items: BTreeMap<i64, Item> = store.all()?.into_iter().map(|i| (i.id, i)).collect();
        // Never confirmed by the user, so nothing of them stays.
        let unconfirmed: Vec<i64> = items.values().filter(|i| i.phase == Phase::Asking).map(|i| i.id).collect();
        for id in unconfirmed {
            let _ = store.remove(id);
            items.remove(&id).iter().for_each(|i| Self::clear_temp(i, &items));
        }
        let queues: BTreeMap<i64, Queue> = store.queues()?.into_iter().map(|q| (q.id, q)).collect();
        let queue_limits = queues.values().map(|q| (q.id, limiter(q.max_speed))).collect();
        let state = State {
            store,
            settings,
            items,
            queues,
            queue_limits,
            running: HashMap::new(),
            browsers: BTreeMap::new(),
            current: 0,
            kept: HashMap::new(),
            rest: patience::Rest::default(),
            closing: false,
        };
        let core = Arc::new(Self {
            dir: dir.into(),
            ffmpeg: find_ffmpeg(),
            engine: Engine::new()?,
            total: limiter(state.settings.speed_limit),
            state: Mutex::new(state),
            events: Box::new(events),
            handle: Handle::current(),
            saving: AtomicBool::new(false),
        });
        tokio::spawn(core.clone().accept(listener));
        tokio::spawn(core.clone().keep_time());
        core.catch_up_schedule();
        core.pump();
        Ok(core)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, event: Event) {
        (self.events)(event);
    }

    // ---- for the windows ----

    pub fn items(&self) -> Vec<(Item, Option<Live>)> {
        let state = self.state();
        state.items.values().map(|i| (i.clone(), state.running.get(&i.id).map(|r| r.live.clone()))).collect()
    }

    pub fn item(&self, id: i64) -> Option<(Item, Option<Live>)> {
        let state = self.state();
        Some((state.items.get(&id)?.clone(), state.running.get(&id).map(|r| r.live.clone())))
    }

    pub fn settings(&self) -> Settings {
        self.state().settings.clone()
    }

    pub fn set_settings(self: &Arc<Self>, settings: Settings) {
        self.total.set(settings.speed_limit);
        let mut state = self.state();
        let _ = state.store.set_settings(&settings);
        state.settings = settings;
        let message = Self::browser_settings(&state);
        state.browsers.values().for_each(|b| drop(b.send.send(message.clone())));
        drop(state);
        self.pump();
    }

    /// One of the connected browsers can work with YouTube.
    pub fn youtube_connected(&self) -> bool {
        self.state().browsers.values().any(|b| b.youtube)
    }

    /// Asks a browser to do something with YouTube. False if none is connected that can.
    pub fn ask_browser(&self, message: ToBrowser) -> bool {
        let state = self.state();
        let browser = state.browsers.get(&state.current).filter(|b| b.youtube).or_else(|| state.browsers.values().rfind(|b| b.youtube));
        browser.is_some_and(|b| b.send.send(message).is_ok())
    }

    /// Adds a file without asking.
    pub fn add_file(self: &Arc<Self>, url: &str, headers: Vec<(String, String)>, name: Option<String>, when: When) -> Result<i64, String> {
        if !is_web(url) {
            return Err("Only http and https addresses can be loaded.".into());
        }
        let name = engine::name::clean(&name.unwrap_or_else(|| engine::name::file_name(None, url)));
        let id = self.add(Source::File { url: url.into(), headers, resume: None }, name, None, None)?;
        self.decide(id, when);
        Ok(id)
    }

    /// For an address that the user typed in: looks what is there, then asks for name, folder and a decision.
    pub fn ask_file(self: &Arc<Self>, url: &str) -> Result<i64, String> {
        if !is_web(url) {
            return Err("Please enter an address that starts with http:// or https://".into());
        }
        let name = engine::name::file_name(None, url);
        let id = self.add(Source::File { url: url.into(), headers: vec![], resume: None }, name, None, None)?;
        let Some((item, _)) = self.item(id) else { return Err("The list is busy, please try again.".into()) };
        let control = self.start_file(item);
        let core = self.clone();
        self.handle.spawn(async move {
            // The server often knows a better name than the address.
            while control.status().state == Run::Connecting {
                sleep(Duration::from_millis(20)).await;
            }
            if let Some(name) = control.status().name {
                core.rename(id, name);
            }
            core.ask_or_go(id, &control, true);
        });
        Ok(id)
    }

    fn rename(&self, id: i64, name: String) {
        let folder = Self::folder_for(&self.state().settings, &name);
        self.change(id, |i| (i.name, i.folder) = (name, folder));
    }

    /// The download works. Opens the start window, or decides by itself when the user does not want to be asked.
    fn ask_or_go(self: &Arc<Self>, id: i64, control: &Control, always_ask: bool) {
        let settings = self.settings();
        if settings.ask || always_ask {
            if !settings.preload {
                control.stop();
            }
            self.emit(Event::AskFile(id));
        } else {
            self.decide(id, if settings.only_queue { When::Queue(MAIN_QUEUE) } else { When::Now });
        }
    }

    /// `prefix` is for playlists, for example "01 - ".
    pub fn add_video(self: &Arc<Self>, video: &Video, height: u32, codec: Codec, name: Option<&str>, folder: Option<PathBuf>, when: When) -> Result<i64, String> {
        let label = match (codec, height) {
            (Codec::Sound, _) => "Sound only".into(),
            (_, 0) => "Best quality".into(),
            _ => video.formats.iter().find(|f| f.height == height).map_or_else(|| format!("{height}p"), |f| f.label.clone()),
        };
        let size = if codec == Codec::Sound {
            choices::sound(video, codec).map(|f| f.bytes)
        } else {
            choices::choices(video, codec).iter().find(|c| height == 0 || c.height == height).and_then(choices::Choice::sure)
        };
        // The picture is not kept, so the smallest one will do.
        let height = if codec == Codec::Sound { 144 } else { height };
        let name = video_name(video, codec, name);
        let source = Source::Video { id: video.id.clone(), channel: video.channel.clone(), duration: video.duration, height, codec, label };
        let id = self.add(source, name, folder, size.filter(|s| *s > 0))?;
        self.decide(id, when);
        Ok(id)
    }

    fn add(self: &Arc<Self>, source: Source, name: String, folder: Option<PathBuf>, size: Option<u64>) -> Result<i64, String> {
        let mut state = self.state();
        let folder = folder.unwrap_or_else(|| Self::folder_for(&state.settings, &name));
        // On the same drive as the target, so the last step is a quick rename.
        let parts = state.settings.folder.join(".hdm-parts");
        std::fs::create_dir_all(&parts).map_err(|e| format!("Cannot write to {}: {e}", parts.display()))?;
        let mut item = Item {
            id: 0,
            source,
            name,
            folder,
            temp: PathBuf::new(),
            size,
            done: 0,
            phase: Phase::Asking,
            error: String::new(),
            added: now(),
            finished: 0,
            queue: 0,
            place: 0,
            limit: 0,
            spent: 0,
        };
        state.store.put(&mut item).map_err(|e| e.to_string())?;
        // Parts of older downloads can still lie there when the list was deleted or came back from a backup.
        let free = |name: &String| !parts.join(name).exists() && !parts.join(format!("{name}.part")).exists();
        let names = std::iter::once(item.id.to_string()).chain((2..).map(|n| format!("{}-{n}", item.id)));
        item.temp = parts.join(names.into_iter().find(free).unwrap_or_default());
        item.place = item.id;
        state.store.put(&mut item).map_err(|e| e.to_string())?;
        let id = item.id;
        state.items.insert(id, item);
        drop(state);
        self.emit(Event::Changed);
        Ok(id)
    }

    /// Where a file of this name goes.
    pub fn folder_of(&self, name: &str) -> PathBuf {
        Self::folder_for(&self.state().settings, name)
    }

    fn folder_for(settings: &Settings, name: &str) -> PathBuf {
        if settings.categories { settings.folder.join(place::category(name)) } else { settings.folder.clone() }
    }

    fn change(&self, id: i64, change: impl FnOnce(&mut Item)) {
        let mut state = self.state();
        let State { items, store, .. } = &mut *state;
        if let Some(item) = items.get_mut(&id) {
            change(item);
            let _ = store.put(item);
        }
    }

    /// The user answered the start window: this name, this folder, now or later.
    pub fn confirm(self: &Arc<Self>, id: i64, name: &str, folder: &Path, when: When) {
        self.change(id, |item| {
            item.name = engine::name::clean(name);
            item.folder = folder.into();
        });
        self.decide(id, when);
    }

    fn decide(self: &Arc<Self>, id: i64, when: When) {
        match when {
            When::Now => self.start_now(id, false),
            When::Quietly => self.start_now(id, true),
            When::Queue(queue) => {
                // The queue may have been removed while the window was open.
                let queue = if self.state().queues.contains_key(&queue) { queue } else { MAIN_QUEUE };
                // First into the queue, then "waiting": a waiting download outside of any queue starts at once.
                self.move_to_queue(&[id], queue);
                self.halt(id, Phase::Queued);
                self.pump();
            }
        }
    }

    /// Runs it at once, whatever its queue says.
    fn start_now(self: &Arc<Self>, id: i64, by_queue: bool) {
        let (item, before, loading) = {
            let mut state = self.state();
            let State { items, store, running, .. } = &mut *state;
            let Some(item) = items.get_mut(&id) else { return };
            let before = item.phase;
            item.phase = Phase::Running;
            let _ = store.put(item);
            (item.clone(), before, running.contains_key(&id))
        };
        if before == Phase::Asking && !item.error.is_empty() {
            return self.fail(id, None); // it ended badly while the start window was open
        }
        self.emit(Event::Started { id, by_queue });
        // Whoever changes the phase starts it, so nothing is loaded twice.
        // Loading already: if it is just stopping, its end notices the new phase and starts it again.
        if before != Phase::Running && !loading {
            self.launch(item);
        }
        self.emit(Event::Changed);
    }

    /// The phase must be Running already.
    fn launch(self: &Arc<Self>, item: Item) {
        if item.is_video() {
            self.start_video(item);
        } else if matches!(item.source, Source::Stream(_)) {
            self.start_stream(item);
        } else if item.temp.is_file() {
            self.finish_file(item.id); // loaded completely while the start window was open
        } else {
            self.start_file(item);
        }
    }

    /// Ends the transfer. What is loaded stays.
    fn halt(&self, id: i64, phase: Phase) {
        self.change(id, |item| {
            if matches!(item.phase, Phase::Queued | Phase::Running | Phase::Asking) {
                item.phase = phase;
            }
        });
        if let Some(running) = self.state().running.get(&id) {
            running.stop();
        }
        self.emit(Event::Changed);
    }

    pub fn stop(self: &Arc<Self>, ids: &[i64]) {
        // The waiting ones first, otherwise they would start in between.
        let mut ids = ids.to_vec();
        let running: Vec<i64> = self.state().running.keys().copied().collect();
        ids.sort_by_key(|id| running.contains(id));
        ids.iter().for_each(|id| self.halt(*id, Phase::Paused));
        self.pump();
    }

    /// Continues stopped or failed downloads. A single one starts at once; of many, some wait.
    pub fn resume(self: &Arc<Self>, ids: &[i64]) {
        for id in ids {
            self.change(*id, |item| {
                if matches!(item.phase, Phase::Paused | Phase::Failed) {
                    item.phase = Phase::Queued;
                    item.error.clear();
                }
            });
        }
        if let [id] = ids
            && self.item(*id).is_some_and(|(i, _)| i.phase == Phase::Queued)
        {
            self.start_now(*id, false);
        }
        self.emit(Event::Changed);
        self.pump();
    }

    /// Starts or continues one at once, without windows of its own.
    pub fn go_on(self: &Arc<Self>, id: i64) {
        self.change(id, |item| item.error.clear());
        self.start_now(id, true);
        self.pump();
    }

    /// Takes them off the list. Finished files stay on the disk unless `delete_file` is set.
    pub fn remove(self: &Arc<Self>, ids: &[i64], delete_file: bool) {
        ids.iter().for_each(|id| self.halt(*id, Phase::Paused));
        let (core, ids) = (self.clone(), ids.to_vec());
        self.handle.spawn(async move {
            for id in ids {
                while core.state().running.contains_key(&id) {
                    sleep(Duration::from_millis(30)).await;
                }
                let (item, kept) = {
                    let mut state = core.state();
                    let _ = state.store.remove(id);
                    (state.items.remove(&id), state.kept.remove(&id))
                };
                drop(kept);
                if let Some(item) = item {
                    Self::clear_temp(&item, &core.state().items);
                    if delete_file && item.phase == Phase::Done {
                        let _ = std::fs::remove_file(item.path());
                    }
                }
            }
            core.state().store.tidy();
            core.emit(Event::Changed);
            core.pump();
        });
    }

    /// Only ever touches our own numbered files.
    fn clear_temp(item: &Item, items: &BTreeMap<i64, Item>) {
        if item.temp.parent().and_then(|p| p.file_name()).is_none_or(|n| n != ".hdm-parts" && n != ".grab-parts") {
            return;
        }
        let mut part = item.temp.as_os_str().to_owned();
        part.push(".part");
        let _ = std::fs::remove_file(PathBuf::from(part));
        let _ = std::fs::remove_file(&item.temp);
        if item.temp.is_dir() {
            let _ = std::fs::remove_dir_all(&item.temp);
        }
        // The folder goes when it is empty and nobody needs it. A download that is still connecting has no file in it yet.
        let needed = items.values().any(|i| i.id != item.id && i.phase != Phase::Done && i.temp.parent() == item.temp.parent());
        if !needed {
            let _ = item.temp.parent().map(std::fs::remove_dir);
        }
    }

    /// Bytes per second for one download, 0 = no limit. Counts at once.
    pub fn set_limit(&self, id: i64, limit: u64) {
        self.change(id, |i| i.limit = limit);
        if let Some(run) = self.state().running.get(&id) {
            run.own.set(limit);
        }
    }

    // ---- running ----

    /// Notes a download as running and tells which speed limits it stands under.
    fn enter(&self, item: &Item, control: Option<Arc<Control>>, video: Option<mpsc::Sender<video::Input>>, note: &str) -> Arc<Limits> {
        let mut state = self.state();
        let (own, squeeze, limits) = (limiter(item.limit), limiter(0), Arc::new(Limits::default()));
        limits.set(self.limits_of(&state, item.queue, &own, &squeeze));
        let live = Live { can_resume: true, note: note.into(), ..Live::default() };
        let mut meter = meter::Meter::default();
        meter.note(Duration::ZERO, item.done);
        let run = Running { control, video, live, meter, flow: 0.0, last: (Instant::now(), item.done), limits: limits.clone(), own, squeeze };
        // Stopped or removed in the moment before.
        if !state.items.get(&item.id).is_some_and(|i| matches!(i.phase, Phase::Running | Phase::Asking)) {
            run.stop();
        }
        state.running.insert(item.id, run);
        limits
    }

    fn limits_of(&self, state: &State, queue: i64, own: &Arc<Limiter>, squeeze: &Arc<Limiter>) -> Vec<Arc<Limiter>> {
        [Some(&self.total), state.queue_limits.get(&queue), Some(own), Some(squeeze)].into_iter().flatten().cloned().collect()
    }

    fn start_file(self: &Arc<Self>, item: Item) -> Arc<Control> {
        let control = Control::new();
        let limits = self.enter(&item, Some(control.clone()), None, "Connecting…");
        let Source::File { url, headers, resume } = item.source else { return control };
        let mut job = Job::new(url, &item.temp);
        job.headers = headers;
        job.resume = resume;
        job.limits = limits;
        job.connections = self.settings().connections;
        let id = item.id;
        let (core, ours) = (self.clone(), control.clone());
        self.handle.spawn(async move {
            let parts = item.temp.parent().map(std::fs::create_dir_all);
            let result = match parts {
                Some(Err(e)) => Err(engine::Error::Disk(e.to_string())),
                _ => core.engine.run(job, ours.clone()).await,
            };
            let status = ours.status();
            let saved = ours.checkpoint();
            core.change(id, |item| {
                item.done = status.done;
                item.size = status.total.or(item.size);
                if let Source::File { resume, .. } = &mut item.source {
                    *resume = saved;
                }
            });
            let (phase, closing) = {
                let mut state = core.state();
                state.leave(id);
                (state.items.get(&id).map(|i| i.phase), state.closing)
            };
            match (result, phase) {
                (_, None) => {}
                (Ok(_), Some(Phase::Asking)) => core.emit(Event::Changed), // waits for the start window
                (Ok(_), _) => core.finish_file(id),
                // Stopped and started again before the stop was through.
                (Err(engine::Error::Stopped), Some(Phase::Running)) if !closing => {
                    if let Some((item, _)) = core.item(id) {
                        core.start_file(item);
                    }
                }
                (Err(engine::Error::Stopped), _) => core.emit(Event::Changed),
                (Err(e), Some(Phase::Asking)) => core.change(id, |i| i.error = e.to_string()),
                (Err(e), _) => core.fail(id, Some(e.to_string())),
            }
            if !closing {
                core.pump();
            }
        });
        control
    }

    fn finish_file(&self, id: i64) {
        let Some((item, _)) = self.item(id) else { return };
        match place::move_to(&item.temp, &item.folder, &item.name) {
            Ok(path) => self.done(id, &path),
            Err(e) => self.fail(id, Some(format!("Cannot write to {}: {e}", item.folder.display()))),
        }
    }

    fn done(&self, id: i64, path: &Path) {
        self.change(id, |item| {
            item.phase = Phase::Done;
            item.error.clear();
            item.finished = now();
            item.size = std::fs::metadata(path).ok().map(|m| m.len()).or(item.size);
            item.done = item.size.unwrap_or(item.done);
            item.name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // Cookies are not needed any more.
            match &mut item.source {
                Source::File { headers, resume, .. } => (*headers, *resume) = (vec![], None),
                Source::Stream(stream) => (stream.pass, stream.written) = (engine::Pass::default(), vec![]),
                Source::Video { .. } => {}
            }
        });
        self.state().store.tidy();
        if let Some((item, _)) = self.item(id) {
            Self::clear_temp(&item, &self.state().items);
        }
        self.emit(Event::Finished(id));
        self.emit(Event::Changed);
    }

    fn fail(&self, id: i64, error: Option<String>) {
        self.change(id, |item| {
            item.phase = Phase::Failed;
            if let Some(error) = error {
                item.error = error;
            }
        });
        self.emit(Event::Failed(id));
        self.emit(Event::Changed);
    }

    /// Measures speed, saves progress, minds the clock of the queues.
    async fn keep_time(self: Arc<Self>) {
        let mut round = 0u32;
        let mut balance = balance::Balance::default();
        loop {
            sleep(Duration::from_millis(500)).await;
            round = round.wrapping_add(1);
            let controls = self.measure();
            if round % 2 == 0 {
                self.serve_minimum(&mut balance);
                self.mind_schedule();
            }
            // Videos that wait for the end of a pause of YouTube.
            if round % 10 == 0 {
                self.pump();
            }
            // On its own, because a slow disk must not hold up the display.
            if round % 6 == 0 && !controls.is_empty() && !self.saving.swap(true, Relaxed) {
                let core = self.clone();
                tokio::task::spawn_blocking(move || {
                    for (id, control) in controls {
                        let written = control.written();
                        if !written.is_empty() {
                            core.change(id, |item| {
                                if let (Source::Stream(stream), true) = (&mut item.source, item.phase != Phase::Done) {
                                    stream.written = written;
                                }
                            });
                            continue;
                        }
                        let Some(saved) = control.checkpoint() else { continue };
                        core.change(id, |item| {
                            if let (Source::File { resume, .. }, true) = (&mut item.source, item.phase != Phase::Done) {
                                *resume = Some(saved);
                            }
                        });
                    }
                    core.saving.store(false, Relaxed);
                });
            }
        }
    }

    fn measure(&self) -> Vec<(i64, Arc<Control>)> {
        let mut controls = Vec::new();
        let mut state = self.state();
        let State { items, running, .. } = &mut *state;
        for (id, run) in running.iter_mut() {
            let Some(item) = items.get_mut(id) else { continue };
            if let Some(control) = &run.control {
                let status = control.status();
                if status.state == Run::Connecting {
                    continue;
                }
                if status.state != Run::Finished {
                    run.live.note.clear();
                }
                item.done = status.done;
                item.size = status.total.or(item.size);
                run.live.connections = status.connections;
                run.live.can_resume = status.splittable;
                let total = if status.units > 0 { status.units } else { status.total.unwrap_or(1).max(1) } as f64;
                let share = |n: u64| (n as f64 / total) as f32;
                run.live.pieces = status.pieces.iter().map(|(p, busy)| Piece { from: share(p.start), pos: share(p.pos), to: share(p.end), busy: *busy }).collect();
                controls.push((*id, control.clone()));
            }
            let passed = run.last.0.elapsed();
            item.spent += passed.as_millis() as u64;
            let now = item.done.saturating_sub(run.last.1) as f64 / passed.as_secs_f64().max(0.001);
            // A video arrives in gulps, so its speed is smoothed more.
            let keep = if run.video.is_some() { 0.85 } else { 0.7 };
            run.flow = if run.flow == 0.0 { now } else { run.flow * keep + now * (1.0 - keep) };
            run.last = (Instant::now(), item.done);
            run.meter.note(passed, item.done);
            run.live.speed = run.meter.speed();
            run.live.left = run.meter.left(passed, item.size.map(|size| size.saturating_sub(item.done)));
        }
        controls
    }

    /// Players for one video: fewer when several videos run.
    fn players_for_one(&self) -> usize {
        let state = self.state();
        let videos = state.running.values().filter(|r| r.video.is_some()).count().max(1);
        state.settings.players.min((6 / videos).max(1)).max(1)
    }

    // ---- browsers ----

    fn browser_settings(state: &State) -> ToBrowser {
        let s = &state.settings;
        ToBrowser::Settings {
            catch: s.catch,
            skip: s.skip.clone(),
            min_size: s.min_size,
            button_player: s.button_player,
            button_preview: s.button_preview,
            button_sites: s.button_sites,
        }
    }

    async fn accept(self: Arc<Self>, listener: interprocess::local_socket::tokio::Listener) {
        let mut number = 0;
        loop {
            match listener.accept().await {
                Ok(stream) => {
                    number += 1;
                    tokio::spawn(self.clone().talk(number, stream));
                }
                Err(_) => sleep(Duration::from_millis(500)).await,
            }
        }
    }

    async fn talk(self: Arc<Self>, number: u64, stream: interprocess::local_socket::tokio::Stream) {
        let (send, mut outbox) = mpsc::unbounded_channel::<ToBrowser>();
        let (mut from, mut to) = (&stream, &stream);
        let read = async {
            while let Ok(Some(frame)) = read_frame(&mut from).await {
                // Unknown messages are skipped, so an older app can work with a newer extension.
                if let Ok(message) = serde_json::from_slice::<FromBrowser>(&frame) {
                    self.receive(number, message, &send).await;
                }
            }
        };
        let write = async {
            while let Some(message) = outbox.recv().await {
                if write_frame(&mut to, &serde_json::to_vec(&message).unwrap_or_default()).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! { _ = read => {}, _ = write => {} }
        let (left, videos) = {
            let mut state = self.state();
            let was = state.browsers.remove(&number).is_some();
            let videos: Vec<_> = if was { state.running.values().filter_map(|r| r.video.clone()).collect() } else { vec![] };
            (was && state.browsers.is_empty(), videos)
        };
        for video in videos {
            let _ = video.send(video::Input::Gone).await;
        }
        if left {
            self.emit(Event::Browser(false));
        }
    }

    async fn receive(self: &Arc<Self>, number: u64, message: FromBrowser, send: &mpsc::UnboundedSender<ToBrowser>) {
        use video::{Input, Page};
        match message {
            FromBrowser::Show => self.emit(Event::Show),
            FromBrowser::Hello { browser, version, youtube } => {
                let own = env!("CARGO_PKG_VERSION");
                if version != own {
                    let _ = send.send(ToBrowser::Renew { version: own.into() });
                }
                let mut state = self.state();
                let _ = send.send(Self::browser_settings(&state));
                state.browsers.insert(number, Browser { send: send.clone(), name: browser, youtube });
                state.current = number;
                drop(state);
                self.emit(Event::Browser(true));
            }
            FromBrowser::File { req, url, name, mime, size, headers } => {
                self.state().current = number;
                let (core, send) = (self.clone(), send.clone());
                tokio::spawn(async move {
                    let take = core.take_over(url, name, mime, size, headers).await;
                    let _ = send.send(ToBrowser::Take { req, take });
                });
            }
            FromBrowser::Video { video } => {
                self.state().current = number;
                self.emit(Event::AskVideo(video));
            }
            FromBrowser::Site { req, page } => {
                self.state().current = number;
                let (core, send) = (self.clone(), send.clone());
                tokio::spawn(async move {
                    let error = core.look_at(page).await.err();
                    let _ = send.send(ToBrowser::Found { req, error });
                });
            }
            FromBrowser::List { url } => {
                self.state().current = number;
                self.emit(Event::AskPlaylist(url));
            }
            FromBrowser::VideoRead { video } => self.emit(Event::VideoRead(video)),
            FromBrowser::Playlist { list, title, videos, error, last } => self.emit(Event::Playlist { list, title, videos, error, last }),
            FromBrowser::CapOpen { job, lane, stream, mime } => self.to_video(job, Input::Open(lane, stream, mime)).await,
            FromBrowser::CapData { job, lane, stream, d } => self.to_video(job, Input::Data(lane, stream, d)).await,
            FromBrowser::CapAbort { job, lane, stream } => self.to_video(job, Input::Abort(lane, stream)).await,
            FromBrowser::CapState { job, lane, at, ad, ended, broken, error } => self.to_video(job, Input::Page(lane, Page { at, ad, ended, broken, error })).await,
        }
    }

    async fn to_video(&self, job: i64, input: video::Input) {
        let video = self.state().running.get(&job).and_then(|r| r.video.clone());
        if let Some(video) = video {
            // Waits when the disk is slower than the network.
            let _ = video.send(input).await;
        }
    }

    /// Loads the file ourselves first. Only when that really works is the browser told to give its download up, so nothing is
    /// lost with one-time links or pages that need more than cookies.
    async fn take_over(self: &Arc<Self>, url: String, name: String, mime: String, size: Option<u64>, headers: Vec<(String, String)>) -> bool {
        if !self.settings().catch || !is_web(&url) {
            return false;
        }
        let known = engine::name::clean(&if name.is_empty() { engine::name::file_name(None, &url) } else { name.clone() });
        let Ok(id) = self.add(Source::File { url, headers, resume: None }, known, None, None) else { return false };
        let Some((item, _)) = self.item(id) else { return false };
        let control = self.start_file(item);
        let start = Instant::now();
        let fine = loop {
            sleep(Duration::from_millis(20)).await;
            let status = control.status();
            match status.state {
                Run::Connecting if start.elapsed() < Duration::from_secs(8) => continue,
                Run::Loading | Run::Finished => {
                    let html = |m: &str| m.starts_with("text/html");
                    let page_instead = status.mime.as_deref().is_some_and(html) && !html(&mime);
                    let other_size = matches!((status.total, size), (Some(ours), Some(theirs)) if theirs > 0 && ours != theirs);
                    self.change(id, |i| i.size = status.total);
                    if name.is_empty()
                        && let Some(name) = status.name
                    {
                        self.rename(id, name);
                    }
                    break !page_instead && !other_size;
                }
                _ => break false,
            }
        };
        if !fine {
            self.remove(&[id], false);
            return false;
        }
        self.ask_or_go(id, &control, false);
        true
    }

    /// Stops everything and saves the progress. Call before the program ends.
    pub async fn shut_down(&self) {
        let controls: Vec<_> = {
            let mut state = self.state();
            state.closing = true;
            for (id, run) in &state.running {
                if run.video.is_some() {
                    state.browsers.values().for_each(|b| drop(b.send.send(ToBrowser::CapStop { job: *id, lane: None, reuse: false })));
                }
            }
            state.running.values().filter_map(|r| r.control.clone()).collect()
        };
        controls.iter().for_each(|c| c.stop());
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) && self.state().running.values().any(|r| r.control.is_some()) {
            sleep(Duration::from_millis(30)).await;
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(self.dir.join("link.sock"));
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn browser_names(&self) -> Vec<String> {
        self.state().browsers.values().map(|b| if b.youtube { b.name.clone() } else { format!("{} (no YouTube)", b.name) }).collect()
    }
}

fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn limiter(rate: u64) -> Arc<Limiter> {
    let limiter = Limiter::default();
    limiter.set(rate);
    Arc::new(limiter)
}

/// File name of a video: the user's or the title, always with the right ending.
pub fn video_name(video: &Video, codec: Codec, name: Option<&str>) -> String {
    let ending = match codec {
        Codec::Best => "mkv",
        Codec::Mp4 => "mp4",
        Codec::Sound => "m4a",
    };
    let title = name.unwrap_or(if video.title.is_empty() { &video.id } else { &video.title });
    let stem = [".mkv", ".mp4", ".m4a"].iter().find_map(|e| title.strip_suffix(e)).unwrap_or(title);
    let name = engine::name::clean(&format!("{}.{ending}", readable(stem)));
    if name.ends_with(ending) { name } else { format!("{}.{ending}", video.id) }
}
