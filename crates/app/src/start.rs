//! What comes before a download: "now, later, or not at all", and the choice of a queue.
use crate::{Choice, Item, LaterWindow, Live, Settings, StartWindow, Ui, choose_folder, close, codec, kind, list, no_browser, path_text, server, size, time, with};
use hdm_core::protocol::{Codec, ToBrowser, Video};
use hdm_core::site::{Found, Quality, Track, site_name};
use hdm_core::{Core, Source, When, choices, video_name};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Start {
    window: StartWindow,
    /// Both None: a file, which is in the list already.
    video: Option<Video>,
    /// A video of another website.
    site: Option<Arc<Found>>,
    /// YouTube has not told the qualities. It is asked again by itself.
    again: Option<Again>,
}

struct Again {
    /// Then it is asked, or was asked and should have answered.
    at: Instant,
    asked: bool,
    misses: usize,
}

/// A page needs so long at most.
const ANSWER: Duration = Duration::from_secs(25);

pub fn wait_text(until: Instant) -> String {
    format!("YouTube is not answering right now. Trying again in {}", time(until.saturating_duration_since(Instant::now()).as_secs() as f64))
}

impl Start {
    /// The user has decided. Returns false (and says why) when it does not work.
    fn commit(&self, core: &Arc<Core>, key: i64, when: When) -> bool {
        let window = &self.window;
        let folder = PathBuf::from(window.get_folder().as_str());
        if let Some(site) = &self.site {
            let result = core.add_site(site, window.get_chosen().max(0) as usize, window.get_form() == 1, &window.get_name(), Some(folder), when);
            result.as_ref().err().iter().for_each(|e| window.set_error(e.as_str().into()));
            return result.is_ok();
        }
        let Some(video) = &self.video else {
            core.confirm(key, &window.get_name(), &folder, when);
            return true;
        };
        let codec = codec(window.get_form());
        let height = choices::choices(video, codec).get(window.get_chosen().max(0) as usize).map_or(0, |c| c.height);
        match core.add_video(video, height, codec, Some(&window.get_name()), Some(folder), when) {
            Ok(_) => true,
            Err(e) => {
                window.set_error(e.into());
                false
            }
        }
    }

    fn fill_site(&self, core: &Core) {
        let (window, Some(site)) = (&self.window, &self.site) else { return };
        let (only_sound, chosen) = (window.get_form() == 1, window.get_chosen().max(0) as usize);
        let web = site.qualities.get(chosen).is_some_and(|q| q.web);
        window.set_kind(if only_sound { 2 } else { 1 });
        let now = window.get_name();
        let name = site_name(if now.is_empty() { &site.title } else { &now }, web, only_sound);
        self.follow(core, &now, &name);
    }

    /// The new name goes in. The folder follows the kind of file, unless the user has chosen one.
    fn follow(&self, core: &Core, now: &str, name: &str) {
        let window = &self.window;
        if window.get_folder().is_empty() || window.get_folder() == path_text(&core.folder_of(now)) {
            window.set_folder(path_text(&core.folder_of(name)));
        }
        window.set_name(name.into());
    }

    fn fill_video(&self, core: &Core) {
        let (window, Some(video)) = (&self.window, &self.video) else { return };
        let codec = codec(window.get_form());
        let list = if window.get_ready() { choices::choices(video, codec) } else { vec![] };
        let rows: Vec<Choice> = list.iter().map(|c| Choice { label: c.label.as_str().into(), detail: c.detail.as_str().into(), size: crate::text::choice(c).into() }).collect();
        window.set_chosen(0);
        window.set_lines([Codec::Best, Codec::Mp4].map(|c| choices::choices(video, c).len()).into_iter().max().unwrap_or(0) as i32);
        window.set_choices(ModelRc::new(VecModel::from(rows)));
        window.set_sound(choices::sound_text(video, codec).into());
        window.set_size(choices::sound(video, codec).map(|f| size(f.bytes)).unwrap_or_default().into());
        window.set_kind(if codec == Codec::Sound { 2 } else { 1 });
        let now = window.get_name();
        let name = video_name(video, codec, (!now.is_empty()).then_some(now.as_str()));
        self.follow(core, &now, &name);
    }
}

impl Ui {
    /// A caught download, or an address that the user added.
    pub fn ask_file(&mut self, id: i64) {
        let (Some((item, _)), Ok(window)) = (self.core.item(id), StartWindow::new()) else { return };
        if let Source::File { url, .. } = &item.source {
            window.set_source(format!("From {}", server(url)).into());
        }
        window.set_heading("Download this file?".into());
        window.set_kind(kind(&item.name));
        window.set_name(item.name.as_str().into());
        window.set_folder(path_text(&item.folder));
        window.on_renamed(move || {
            with(move |ui| {
                if let Some(start) = ui.starts.get(&id) {
                    start.window.set_kind(kind(&start.window.get_name()));
                }
            })
        });
        self.open_start(id, Start { window, video: None, site: None, again: None });
    }

    /// A number for a window whose download is not in the list yet.
    fn new_key(&self) -> i64 {
        self.starts.keys().next().copied().unwrap_or(0).min(0) - 1
    }

    /// A video of another website. With several qualities they can be chosen, otherwise it is the window for ordinary files.
    pub fn ask_site(&mut self, site: Arc<Found>) {
        let Ok(window) = StartWindow::new() else { return };
        let key = self.new_key();
        let several = site.qualities.len() > 1;
        window.set_video(several);
        window.set_heading(if several { site.title.as_str() } else { "Download this video?" }.into());
        window.set_source([server(&site.page).to_string(), time(site.duration)].iter().filter(|s| !s.is_empty() && *s != "0:00").cloned().collect::<Vec<_>>().join(" · ").into());
        window.set_forms(ModelRc::new(VecModel::from(["Video", "Sound only (M4A)"].map(SharedString::from).to_vec())));
        window.set_sound_form(1);
        let about = |bytes: u64| if bytes > 0 { format!("about {}", size(bytes)) } else { String::new() };
        // The size of an ordinary file is certain, that of a stream follows from its bitrate.
        let bytes = |q: &Quality| if matches!(q.picture, Track::File(_)) && q.choice.bytes > 0 { size(q.choice.bytes) } else { about(q.choice.bytes) };
        let rows = site.qualities.iter().map(|q| Choice { label: q.choice.label.as_str().into(), detail: q.choice.detail.as_str().into(), size: bytes(q).into() });
        window.set_choices(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
        window.set_lines(site.qualities.len() as i32);
        if let [only] = &site.qualities[..] {
            window.set_size(if only.choice.bytes > 0 { bytes(only) } else { "Known after the start".into() }.into());
        }
        window.on_changed_form(move || with(move |ui| ui.starts.get(&key).iter().for_each(|s| s.fill_site(&ui.core))));
        window.on_picked(move || with(move |ui| ui.starts.get(&key).iter().for_each(|s| s.fill_site(&ui.core))));
        let start = Start { window, video: None, site: Some(site), again: None };
        start.fill_site(&self.core);
        self.open_start(key, start);
    }

    pub fn ask_video(&mut self, video: Video) {
        let Ok(window) = StartWindow::new() else { return };
        window.set_video(true);
        window.set_forms(ModelRc::new(VecModel::from(["Best quality (MKV)", "MP4 for every device", "Sound only (M4A)"].map(SharedString::from).to_vec())));
        let key = self.new_key();
        window.on_changed_form(move || with(move |ui| ui.starts.get(&key).iter().for_each(|s| s.fill_video(&ui.core))));
        self.open_start(key, Start { window, video: None, site: None, again: None });
        self.answer(key, video);
    }

    /// Is a start window waiting for this answer?
    pub fn waits_for(&self, video: &str) -> Option<i64> {
        self.starts.iter().find(|(_, s)| s.again.is_some() && s.video.as_ref().is_some_and(|v| v.id == video)).map(|(key, _)| *key)
    }

    /// What YouTube says about the video goes into the window.
    pub fn answer(&mut self, key: i64, video: Video) {
        let Some(start) = self.starts.get_mut(&key) else { return };
        let window = &start.window;
        window.set_heading(if video.title.is_empty() { "This video".into() } else { video.title.as_str().into() });
        window.set_source([video.channel.clone(), time(video.duration)].iter().filter(|s| !s.is_empty() && *s != "0:00").cloned().collect::<Vec<_>>().join(" · ").into());
        let problem = match &video.error {
            _ if video.live => Some("Live streams cannot be saved while they are running.".to_string()),
            Some(error) => Some(format!("YouTube says: {error}")),
            None if video.formats.is_empty() => Some("YouTube has not named any qualities for this video.".into()),
            None => None,
        };
        window.set_ready(problem.is_none());
        let misses = start.again.take().map_or(0, |a| a.misses);
        let next = problem.as_ref().filter(|_| !video.live).and_then(|p| self.core.next_try(p, misses));
        start.again = next.map(|at| Again { at, asked: false, misses: misses + 1 });
        window.set_note(next.map(wait_text).unwrap_or_default().into());
        window.set_error(problem.filter(|_| next.is_none()).unwrap_or_default().into());
        start.video = Some(video);
        start.fill_video(&self.core);
    }

    /// Start windows that wait for YouTube.
    fn ask_again(&mut self) {
        let mut silent = vec![];
        for (key, start) in &mut self.starts {
            let (Some(again), Some(video)) = (&mut start.again, &start.video) else { continue };
            if again.at > Instant::now() {
                if !again.asked {
                    start.window.set_note(wait_text(again.at).into());
                }
            } else if again.asked {
                silent.push((*key, Video { error: Some("There was no answer.".into()), formats: vec![], ..video.clone() }));
            } else if self.core.ask_browser(ToBrowser::ReadVideo { id: video.id.clone() }) {
                (again.asked, again.at) = (true, Instant::now() + ANSWER);
                start.window.set_note("Asking YouTube again…".into());
            } else {
                start.window.set_note(no_browser(&self.core).into());
            }
        }
        silent.into_iter().for_each(|(key, video)| self.answer(key, video));
    }

    fn open_start(&mut self, key: i64, start: Start) {
        let window = &start.window;
        window.on_go(move || with(move |ui| ui.commit(key, When::Now)));
        window.on_later(move || with(move |ui| ui.ask_queue(key)));
        window.on_cancel(move || with(move |ui| ui.dismiss(key)));
        window.window().on_close_requested(move || {
            with(move |ui| ui.dismiss(key));
            CloseRequestResponse::KeepWindowShown // `dismiss` closes it
        });
        window.on_browse(move || {
            with(move |ui| {
                let Some(start) = ui.starts.get(&key) else { return };
                choose_folder(start.window.get_folder(), move |ui, folder| ui.starts.get(&key).iter().for_each(|s| s.window.set_folder(folder.clone())));
            })
        });
        present!(window);
        self.starts.insert(key, start);
        self.refresh();
    }

    fn commit(&mut self, key: i64, when: When) {
        if self.starts.get(&key).is_some_and(|s| s.commit(&self.core, key, when)) {
            if self.later.as_ref().is_some_and(|l| l.1 == key) {
                close(self.later.take().map(|l| l.0));
            }
            close(self.starts.remove(&key).map(|s| s.window));
        }
        self.refresh();
    }

    /// Cancelled or closed: nothing of it stays.
    fn dismiss(&mut self, key: i64) {
        if self.later.as_ref().is_some_and(|l| l.1 == key) {
            close(self.later.take().map(|l| l.0));
        }
        if let Some(start) = self.starts.remove(&key) {
            if key > 0 {
                self.core.remove(&[key], false);
            }
            close(Some(start.window));
        }
    }

    // ---- "Download later" ----

    fn ask_queue(&mut self, key: i64) {
        let settings = self.core.settings();
        if !settings.ask_queue {
            return self.commit(key, When::Queue(settings.later_queue));
        }
        let Ok(window) = LaterWindow::new() else { return };
        close(self.later.take().map(|l| l.0));
        window.on_cancel(|| with(|ui| drop(close(ui.later.take().map(|l| l.0)))));
        window.window().on_close_requested(|| {
            with(|ui| drop(close(ui.later.take().map(|l| l.0))));
            CloseRequestResponse::HideWindow
        });
        window.on_add(|| {
            with(|ui| {
                let Some((window, ..)) = &ui.later else { return };
                let id = ui.core.add_queue(&window.get_new_name(), 2);
                window.invoke_added();
                ui.fill_later(id);
            })
        });
        window.on_accept(|| {
            with(|ui| {
                let Some((window, key, ids)) = ui.later.take() else { return };
                let queue = ids.get(window.get_chosen().max(0) as usize).copied().unwrap_or(hdm_core::MAIN_QUEUE);
                let settings = ui.core.settings();
                ui.core.set_settings(Settings { later_queue: queue, ask_queue: !window.get_never_ask(), ..settings });
                ui.commit(key, When::Queue(queue));
                if window.get_run() {
                    ui.core.start_queue(queue);
                }
                close(Some(window));
            })
        });
        present!(window);
        self.later = Some((window, key, vec![]));
        self.fill_later(settings.later_queue);
    }

    fn fill_later(&mut self, chosen: i64) {
        let queues = self.core.queues();
        let Some((window, _, ids)) = &mut self.later else { return };
        *ids = queues.iter().map(|q| q.id).collect();
        window.set_queues(ModelRc::new(VecModel::from(queues.iter().map(|q| q.name.as_str().into()).collect::<Vec<SharedString>>())));
        window.set_chosen(ids.iter().position(|id| *id == chosen).unwrap_or(0) as i32);
    }

    pub fn refresh_starts(&mut self, items: &[(Item, Option<Live>)]) {
        self.ask_again();
        for (id, start) in self.starts.iter().filter(|(id, _)| **id > 0) {
            let (Some((item, live)), window) = (items.iter().find(|(i, _)| i.id == *id), &start.window) else { continue };
            window.set_size(item.size.map_or("Unknown".into(), size).into());
            window.set_progress(list::share(item) as f32);
            window.set_loading(live.is_some() && item.size.is_some());
            window.set_error(item.error.as_str().into());
            window.set_status(match live {
                _ if !item.error.is_empty() => "".into(),
                Some(live) if item.done > 0 => {
                    [format!("{} loaded", size(item.done)), list::speed_text(live.speed)].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ").into()
                }
                Some(live) => live.note.as_str().into(),
                None if item.size.is_some_and(|s| s == item.done) => "Completely loaded".into(),
                None => "".into(),
            });
        }
    }
}
