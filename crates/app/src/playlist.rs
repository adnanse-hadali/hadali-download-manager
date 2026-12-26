//! The YouTube playlist window.
use crate::reading::{LIST_PATIENCE, NO_ANSWER, Reading, read_next, says};
use crate::{Entry, PlaylistWindow, choose_folder, codec, no_browser, size, time, update, with};
use hdm_core::choices::{Choice, choices, nearest};
use hdm_core::protocol::{ToBrowser, Video};
use hdm_core::{Core, Settings, When};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub const HEIGHTS: [u32; 9] = [0, 2160, 1440, 1080, 720, 480, 360, 240, 144];

struct Line {
    reading: Reading,
    checked: bool,
    /// The user's choice for this one video.
    height: Option<u32>,
    choices: Vec<Choice>,
    /// The names of the choices. Replaced only when they change, so that an open menu stays open.
    names: ModelRc<SharedString>,
}

pub struct Playlist {
    pub window: PlaylistWindow,
    entries: Rc<VecModel<Entry>>,
    lines: Vec<Line>,
    last_start: Instant,
    /// The playlist was asked for, or a piece of it came.
    asked: Instant,
    base: PathBuf,
    /// The list itself could not be read. When it is asked for again, and how often that has failed.
    again: Option<Instant>,
    misses: usize,
    /// Numbers of the queues in the menu, behind "new queue".
    queues: Vec<i64>,
}

impl Playlist {
    pub fn new(core: &Core) -> Result<Self, slint::PlatformError> {
        let window = PlaylistWindow::new()?;
        let entries = Rc::new(VecModel::default());
        window.set_entries(ModelRc::from(entries.clone()));
        let settings = core.settings();
        window.set_at_once(2);
        window.set_folder(crate::path_text(&settings.folder));
        window.on_fetch(|| {
            with(|ui| {
                if let Some(p) = &mut ui.playlist {
                    p.misses = 0;
                    p.fetch(&ui.core)
                }
            })
        });
        window.on_check(|i| with(move |ui| ui.playlist.iter_mut().for_each(|p| p.turn(i as usize))));
        window.on_check_all(|on| with(move |ui| ui.playlist.iter_mut().for_each(|p| p.check_all(on))));
        window.on_choose(|i, n| with(move |ui| ui.playlist.iter_mut().for_each(|p| p.choose(i as usize, n as usize))));
        window.on_choose_all(|| with(|ui| ui.playlist.iter_mut().for_each(Playlist::choose_all)));
        window.on_start(|run| with(move |ui| ui.start_playlist(run)));
        let hide = || with(|ui| ui.playlist.iter().for_each(|p| drop(p.window.hide())));
        window.on_hide_it(hide);
        window.window().on_close_requested(|| CloseRequestResponse::HideWindow);
        window.on_browse(|| {
            with(|ui| {
                let Some(p) = &ui.playlist else { return };
                choose_folder(p.window.get_folder(), |ui, folder| {
                    if let Some(p) = &ui.playlist {
                        p.window.set_folder(folder);
                    }
                });
            })
        });
        Ok(Self { window, entries, lines: Vec::new(), last_start: Instant::now(), asked: Instant::now(), base: settings.folder, again: None, misses: 0, queues: vec![] })
    }

    pub fn show(&mut self, core: &Core, url: &str) {
        let queues = core.queues();
        self.queues = queues.iter().map(|q| q.id).collect();
        let names = std::iter::once("New queue for this playlist".into()).chain(queues.iter().map(|q| q.name.as_str().into()));
        self.window.set_queues(ModelRc::new(VecModel::from(names.collect::<Vec<SharedString>>())));
        present!(self.window);
        if !url.is_empty() {
            self.window.set_url(url.into());
            self.misses = 0;
            self.fetch(core);
        }
    }

    fn say(&self, text: impl Into<SharedString>, bad: bool) {
        self.window.set_message(text.into());
        self.window.set_bad(bad);
    }

    fn fetch(&mut self, core: &Core) {
        let url = self.window.get_url().trim().to_string();
        if !url.contains("list=") {
            return self.say("This is not the address of a playlist. It must contain “list=”.", true);
        }
        self.again = None;
        self.lines.clear();
        self.window.set_name("".into());
        self.window.set_busy(true);
        self.asked = Instant::now();
        self.say("Reading the playlist…", false);
        if !core.ask_browser(ToBrowser::ReadPlaylist { url }) {
            self.window.set_busy(false);
            self.say(no_browser(core), true);
        }
        self.fill();
    }

    pub fn arrived(&mut self, core: &Core, title: String, videos: Vec<Video>, error: Option<String>, last: bool) {
        if !title.is_empty() && self.window.get_name().is_empty() {
            self.window.set_name(title.as_str().into());
            let folder = hdm_core::clean_name(&title);
            self.window.set_folder(self.base.join(folder).to_string_lossy().as_ref().into());
        }
        for video in videos {
            let checked = video.error.is_none();
            self.lines.push(Line { reading: Reading::new(video), checked, height: None, choices: vec![], names: ModelRc::default() });
        }
        self.asked = Instant::now();
        if last {
            self.window.set_busy(false);
        }
        match error {
            Some(error) if self.lines.is_empty() && core.next_try(&error, self.misses).is_some() => {
                self.again = core.next_try(&error, self.misses);
                self.misses += 1;
            }
            Some(error) => self.say(says(&error), true),
            None => self.say(format!("{} videos. Qualities and sizes are being read…", self.lines.len()), false),
        }
        self.tick(core);
        self.fill();
    }

    /// Reads the next videos. False: nothing is being read now.
    pub fn tick(&mut self, core: &Core) -> bool {
        if let Some(at) = self.again {
            if at > Instant::now() {
                self.say(crate::start::wait_text(at), false);
            } else {
                self.fetch(core);
            }
        }
        if self.window.get_busy() && self.asked.elapsed() > LIST_PATIENCE {
            self.arrived(core, String::new(), vec![], Some(NO_ANSWER.into()), true);
        }
        let (open, changed) = read_next(core, &mut self.last_start, self.lines.iter_mut().map(|l| &mut l.reading));
        if changed {
            self.fill();
        }
        open > 0
    }

    pub fn video_read(&mut self, core: &Core, video: Video) {
        let Some(line) = self.lines.iter_mut().find(|l| l.reading.video.id == video.id) else { return };
        line.reading.answer(core, video);
        line.checked &= line.reading.video.error.is_none();
        if self.lines.iter().all(|l| l.reading.done()) {
            let bad = self.lines.iter().filter(|l| l.reading.video.error.is_some()).count();
            self.say(format!("{} videos{}", self.lines.len(), if bad > 0 { format!(", {bad} cannot be loaded") } else { String::new() }), false);
        }
        self.fill();
    }

    fn turn(&mut self, i: usize) {
        if let Some(line) = self.lines.get_mut(i).filter(|l| l.reading.video.error.is_none()) {
            line.checked = !line.checked;
        }
        self.fill();
    }

    fn check_all(&mut self, on: bool) {
        self.lines.iter_mut().filter(|l| l.reading.video.error.is_none()).for_each(|l| l.checked = on);
        self.fill();
    }

    fn choose(&mut self, i: usize, n: usize) {
        if let Some(line) = self.lines.get_mut(i) {
            line.height = line.choices.get(n).map(|c| c.height);
        }
        self.fill();
    }

    /// A choice for all replaces the single ones.
    fn choose_all(&mut self) {
        self.lines.iter_mut().for_each(|l| l.height = None);
        self.fill();
    }

    fn fill(&mut self) {
        let form = codec(self.window.get_form());
        let common = HEIGHTS[self.window.get_quality().clamp(0, 8) as usize];
        let sound_only = self.window.get_form() == 2;
        let (mut total, mut picked, mut unknown, mut rows) = (0, 0, 0, Vec::new());
        for (i, line) in self.lines.iter_mut().enumerate() {
            let choices = choices(&line.reading.video, form);
            if choices.iter().map(|c| &c.label).ne(line.choices.iter().map(|c| &c.label)) {
                line.names = ModelRc::new(VecModel::from(choices.iter().map(|c| c.label.as_str().into()).collect::<Vec<SharedString>>()));
            }
            line.choices = choices;
            let n = nearest(&line.choices, line.height.unwrap_or(common));
            let bytes = if sound_only { hdm_core::choices::sound(&line.reading.video, form).map(|f| f.bytes) } else { line.choices.get(n).map(|c| c.bytes) };
            if line.checked {
                picked += 1;
                total += bytes.unwrap_or(0);
                unknown += bytes.is_none() as i32;
            }
            let sound = hdm_core::choices::sound_text(&line.reading.video, form);
            let info = match line.choices.get(n) {
                _ if sound_only => sound,
                Some(c) => format!("{} · {sound}", c.detail),
                None if line.reading.done() => line.reading.video.channel.clone(),
                None => "Reading…".into(),
            };
            rows.push(Entry {
                number: (i + 1).to_string().into(),
                checked: line.checked,
                title: line.reading.video.title.as_str().into(),
                length: time(line.reading.video.duration).into(),
                info: info.into(),
                size: match line.choices.get(n) {
                    Some(c) if !sound_only => crate::text::choice(c),
                    _ => bytes.map(size).unwrap_or_default(),
                }
                .into(),
                qualities: line.names.clone(),
                quality: n as i32,
                error: line.reading.video.error.as_deref().unwrap_or("").into(),
            });
        }
        update(&self.entries, rows);
        self.window.set_picked(picked);
        self.window.set_total(match (picked, unknown) {
            (0, _) => "".into(),
            (_, 0) => format!("{} in total", size(total)).into(),
            _ => crate::text::so_far(total, unknown).into(),
        });
    }

    /// Puts the checked videos into a queue and starts it if wanted.
    pub fn start(&mut self, core: &Arc<Core>, run: bool) -> Result<(), String> {
        let form = codec(self.window.get_form());
        let common = HEIGHTS[self.window.get_quality().clamp(0, 8) as usize];
        let folder = PathBuf::from(self.window.get_folder().as_str());
        let queue = match self.window.get_queue() {
            0 => {
                let at_once = self.window.get_at_once().clamp(1, 4) as usize;
                let settings = core.settings();
                if at_once > settings.videos_at_once {
                    core.set_settings(Settings { videos_at_once: at_once, ..settings });
                }
                core.add_queue(&self.window.get_name(), at_once)
            }
            n => self.queues.get(n as usize - 1).copied().unwrap_or(hdm_core::MAIN_QUEUE),
        };
        let digits = self.lines.len().to_string().len().max(2);
        for (i, line) in self.lines.iter_mut().enumerate().filter(|(_, l)| l.checked) {
            let height = line.choices.get(nearest(&line.choices, line.height.unwrap_or(common))).map_or(common, |c| c.height);
            let prefix = if self.window.get_numbers() { format!("{:0digits$} - ", i + 1) } else { String::new() };
            let name = format!("{prefix}{}", if line.reading.video.title.is_empty() { &line.reading.video.id } else { &line.reading.video.title });
            core.add_video(&line.reading.video, height, form, Some(&name), Some(folder.clone()), When::Queue(queue))?;
            line.checked = false;
        }
        self.fill();
        if run {
            core.start_queue(queue);
        }
        let _ = self.window.hide();
        Ok(())
    }

    pub fn failed(&self, error: String) {
        self.say(error, true);
    }
}

impl crate::Ui {
    fn start_playlist(&mut self, run: bool) {
        let Some(playlist) = &mut self.playlist else { return };
        match playlist.start(&self.core, run) {
            Ok(()) => self.show(),
            Err(e) => playlist.failed(e),
        }
    }
}
