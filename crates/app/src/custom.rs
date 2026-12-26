//! The window for the user's own list of links.
use crate::drops::{Drag, Drops};
use crate::playlist::HEIGHTS;
use crate::reading::{LIST_PATIENCE, NO_ANSWER, Reading, read_next, says};
use crate::text::{Address, address};
use crate::{CustomWindow, Item, Link, Live, Phase, Ui, choose_folder, codec, kind, list, open_item, path_text, server, size, time, update, with};
use hdm_core::choices::{self, Choice, nearest};
use hdm_core::links::{Behind, Links, Looking, MOST, read, read_file, title_address};
use hdm_core::protocol::{Codec, ToBrowser, Video};
use hdm_core::{Core, Queue, When, clean_name};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

const NAME: &str = "Custom playlist";
const ENDINGS: [&str; 11] = ["txt", "csv", "tsv", "md", "markdown", "html", "htm", "m3u", "json", "xml", "log"];

struct Line {
    /// The number of a YouTube video or playlist, else the address. Nothing is in the list twice.
    key: String,
    url: String,
    /// What the user's list calls it, and whether that is meant for the file.
    name: String,
    named: bool,
    what: What,
    checked: bool,
    /// The user's choice for this one video.
    height: Option<u32>,
    choices: Vec<Choice>,
    /// The names of the choices. Replaced only when they change, so that an open menu stays open.
    names: ModelRc<SharedString>,
    /// Its number in the list of downloads.
    item: Option<i64>,
    /// YouTube has been asked for the title, which is faster than reading the video in the browser.
    naming: bool,
}

enum What {
    /// The server has not been asked yet: it was in the list of downloads already.
    Unknown,
    Asked,
    Known(Behind),
    Wrong(String),
    Video(Box<Reading>),
    /// A YouTube playlist, whose videos take its place. When it is asked for (again), and how often that has failed.
    Playlist(Option<Instant>, usize),
}

impl Line {
    fn new(key: String, url: String, what: What) -> Self {
        Self { key, url, name: String::new(), named: false, what, checked: true, height: None, choices: vec![], names: ModelRc::default(), item: None, naming: false }
    }

    /// Can be downloaded.
    fn usable(&self) -> bool {
        match &self.what {
            What::Known(Behind::File(_) | Behind::Video(_)) => true,
            What::Video(reading) => reading.video.error.is_none(),
            _ => false,
        }
    }

    fn being_checked(&self) -> bool {
        self.naming || matches!(self.what, What::Asked | What::Playlist(..))
    }

    fn trouble(&self) -> Option<&str> {
        match &self.what {
            What::Wrong(error) => Some(error),
            What::Video(reading) => reading.video.error.as_deref(),
            _ => None,
        }
    }

    fn title(&self) -> String {
        let own = match &self.what {
            What::Known(Behind::File(file)) => file.name.as_str(),
            What::Known(Behind::Video(found)) => &found.title,
            What::Known(Behind::Page(title)) => title,
            What::Video(reading) => &reading.video.title,
            _ => "",
        };
        match (self.named && !self.name.is_empty(), own.is_empty()) {
            (true, _) | (false, true) if !self.name.is_empty() => self.name.clone(),
            (_, false) => own.into(),
            _ => match &self.what {
                What::Video(reading) => format!("YouTube video {}", reading.video.id),
                What::Playlist(..) => "YouTube playlist".into(),
                _ => Some(engine::name::file_name(None, &self.url)).filter(|n| n != "download").unwrap_or_else(|| server(&self.url).into()),
            },
        }
    }

    /// Fills in the qualities. Gives back which one is chosen, and the size.
    fn choose(&mut self, form: Codec, common: u32) -> (usize, Option<u64>) {
        let choices = match &self.what {
            What::Video(reading) => choices::choices(&reading.video, form),
            What::Known(Behind::Video(found)) => found.qualities.iter().map(|q| q.choice.clone()).collect(),
            _ => vec![],
        };
        if choices.iter().map(|c| &c.label).ne(self.choices.iter().map(|c| &c.label)) {
            self.names = ModelRc::new(VecModel::from(choices.iter().map(|c| c.label.as_str().into()).collect::<Vec<SharedString>>()));
        }
        self.choices = choices;
        let n = nearest(&self.choices, self.height.unwrap_or(common));
        let bytes = match &self.what {
            What::Known(Behind::File(file)) => file.size,
            What::Video(reading) if form == Codec::Sound => choices::sound(&reading.video, form).map(|f| f.bytes),
            What::Known(Behind::Video(_)) if form == Codec::Sound => None,
            _ => self.choices.get(n).map(|c| c.bytes).filter(|b| *b > 0),
        };
        (n, bytes)
    }
}

pub struct Custom {
    pub window: CustomWindow,
    rows: Rc<VecModel<Link>>,
    lines: Vec<Line>,
    looking: Vec<Looking>,
    drops: Drops,
    last_start: Instant,
    /// A playlist was asked for, or a piece of it came.
    asked: Instant,
    base: PathBuf,
    /// What was read last, for the line above the table.
    note: String,
    /// The name that the folder was made from.
    called: String,
    /// Numbers of the queues in the menu, behind "new queue".
    queues: Vec<i64>,
    changed: bool,
}

/// For the listener, which knows nothing of the windows.
fn dragged(drag: Drag) {
    with(move |ui| {
        let Some(custom) = &ui.custom else { return };
        match drag {
            Drag::Over => custom.window.set_over(true),
            Drag::Away => custom.window.set_over(false),
            Drag::Files(files) => {
                custom.window.set_over(false);
                open_lists(files);
            }
        }
    });
}

/// Large files take a moment, so they are read beside the windows.
fn open_lists(files: Vec<PathBuf>) {
    std::thread::spawn(move || {
        let (mut all, mut names, mut wrong) = (Links::default(), vec![], vec![]);
        for file in files {
            match read_file(&file) {
                Ok(links) => {
                    all.links.extend(links.links);
                    all.other += links.other;
                    all.cut |= links.cut;
                    names.push(file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                }
                Err(e) => wrong.push(e),
            }
        }
        crate::send(move |ui| {
            let core = ui.core.clone();
            let Some(custom) = &mut ui.custom else { return };
            if !names.is_empty() {
                custom.add(&core, all, &names);
            }
            if !wrong.is_empty() {
                let note = if names.is_empty() { String::new() } else { format!("{}. ", custom.note) };
                custom.say(&format!("{note}{}", wrong.join(" ")), true);
            }
        });
    });
}

impl Custom {
    pub fn new(core: &Core) -> Result<Self, slint::PlatformError> {
        let window = CustomWindow::new()?;
        let rows = Rc::new(VecModel::default());
        window.set_links(ModelRc::from(rows.clone()));
        fn on(job: impl FnOnce(&mut Custom, &Arc<Core>) + 'static) {
            with(move |ui| {
                let core = ui.core.clone();
                if let Some(custom) = &mut ui.custom {
                    job(custom, &core);
                    custom.fill(&core);
                }
            });
        }
        window.on_open_files(|| {
            std::thread::spawn(|| {
                let dialog = rfd::FileDialog::new().set_title("Choose files with links").add_filter("Lists of links", &ENDINGS).add_filter("All files", &["*"]);
                if let Some(files) = dialog.pick_files() {
                    open_lists(files);
                }
            });
        });
        window.on_open_box(|| {
            on(|c, _| {
                c.say("", false);
                c.window.set_adding(true);
                // Links that were copied before are most likely the ones the user means.
                c.window.invoke_paste_links();
                if read(&c.window.get_typed(), false).links.is_empty() {
                    c.window.set_typed("".into());
                }
            })
        });
        window.on_add_typed(|| on(Custom::add_typed));
        window.on_check(|i| {
            on(move |c, _| {
                if let Some(line) = c.lines.get_mut(i as usize) {
                    line.checked = !line.checked;
                }
            })
        });
        window.on_check_all(|all| on(move |c, _| c.lines.iter_mut().for_each(|l| l.checked = all && (l.usable() || l.being_checked()))));
        window.on_drop_line(|i| {
            on(move |c, _| {
                if (i as usize) < c.lines.len() {
                    c.lines.remove(i as usize);
                }
            })
        });
        window.on_choose(|i, n| {
            on(move |c, _| {
                if let Some(line) = c.lines.get_mut(i as usize) {
                    line.height = line.choices.get(n as usize).map(|c| c.height);
                }
            })
        });
        // A choice for all replaces the single ones.
        window.on_choose_all(|| on(|c, _| c.lines.iter_mut().for_each(|l| l.height = None)));
        window.on_check_again(|| {
            on(|c, core| {
                let failed: Vec<usize> = (0..c.lines.len()).filter(|i| c.lines[*i].item.is_none() && c.lines[*i].trouble().is_some()).collect();
                c.ask_again(core, &failed);
            })
        });
        window.on_clear(|| on(|c, _| c.empty()));
        window.on_renamed(|| on(|c, _| c.rename()));
        window.on_act(|i| with(move |ui| ui.act_on_link(i as usize)));
        window.on_start(|run| with(move |ui| ui.start_custom(run)));
        window.on_browse(|| {
            with(|ui| {
                let Some(custom) = &ui.custom else { return };
                choose_folder(custom.window.get_folder(), |ui, folder| ui.custom.iter().for_each(|c| c.window.set_folder(folder.clone())));
            })
        });
        // Cancelling throws the list away. Closing the window only hides it.
        window.on_cancel(|| {
            on(|c, _| {
                c.empty();
                let _ = c.window.hide();
            })
        });
        window.on_hide_it(|| on(|c, _| drop(c.window.hide())));
        window.window().on_close_requested(|| CloseRequestResponse::HideWindow);
        let drops = Drops::new(window.window(), dragged);
        let base = core.settings().folder;
        let mut custom = Self {
            window,
            rows,
            lines: vec![],
            looking: vec![],
            drops,
            last_start: Instant::now(),
            asked: Instant::now(),
            base,
            note: String::new(),
            called: String::new(),
            queues: vec![],
            changed: false,
        };
        custom.empty();
        Ok(custom)
    }

    pub fn show(&mut self, core: &Arc<Core>) {
        let queues = core.queues();
        self.queues = queues.iter().map(|q| q.id).collect();
        let names = std::iter::once("New queue for this list".into()).chain(queues.iter().map(|q| q.name.as_str().into()));
        self.window.set_queues(ModelRc::new(VecModel::from(names.collect::<Vec<SharedString>>())));
        if self.window.get_queue() as usize > self.queues.len() {
            self.window.set_queue(0);
        }
        present!(self.window);
        self.drops.watch(&self.window, dragged);
        self.fill(core);
    }

    fn say(&self, text: &str, bad: bool) {
        self.window.set_message(text.into());
        self.window.set_bad(bad);
    }

    fn empty(&mut self) {
        self.lines.clear();
        self.looking.clear();
        self.note.clear();
        self.called = NAME.into();
        self.window.set_name(NAME.into());
        self.window.set_folder(path_text(&self.base.join(NAME)));
        self.window.set_typed("".into());
        self.window.set_adding(false);
        self.say("", false);
        self.changed = true;
    }

    /// The folder follows the name, unless the user has chosen another one.
    fn rename(&mut self) {
        let name = self.window.get_name().to_string();
        let place = |name: &str| path_text(&self.base.join(clean_name(if name.trim().is_empty() { NAME } else { name })));
        if self.window.get_folder() == place(&self.called) {
            self.window.set_folder(place(&name));
        }
        self.called = name;
    }

    fn add_typed(&mut self, core: &Arc<Core>) {
        let links = read(&self.window.get_typed(), false);
        if links.links.is_empty() {
            return self.say("There are no links in this text. They must begin with http:// or https://", true);
        }
        self.window.set_typed("".into());
        self.window.set_adding(false);
        self.add(core, links, &[]);
    }

    /// `names`: of the files that the links come from. The first one gives the list its name.
    fn add(&mut self, core: &Arc<Core>, links: Links, names: &[String]) {
        if let Some(name) = names.first()
            && self.lines.is_empty()
            && self.called == NAME
        {
            self.window.set_name(name.into());
            self.rename();
        }
        let mut have: HashSet<String> = self.lines.iter().map(|l| l.key.clone()).collect();
        let (mut new, mut twice, mut ask) = (0, 0, vec![]);
        for link in links.links {
            if self.lines.len() >= MOST {
                break;
            }
            let (key, what) = match address(&link.url) {
                Address::Video(id) => (id.clone(), What::Video(Box::new(Reading::new(Video { id, ..Video::default() })))),
                Address::Playlist(url) => (list_number(&url), What::Playlist(Some(Instant::now()), 0)),
                Address::File(url) => (url, What::Asked),
            };
            if !have.insert(key.clone()) {
                twice += 1;
                continue;
            }
            let mut line = Line::new(key, link.url, what);
            (line.name, line.named, line.item) = (link.name, link.named, core.known(&line.key));
            match &line.what {
                What::Asked if line.item.is_some() => line.what = What::Unknown,
                What::Asked => ask.push(line.url.clone()),
                What::Video(_) if line.item.is_none() && !line.named => {
                    line.naming = true;
                    ask.push(title_address(&line.key));
                }
                _ => {}
            }
            self.lines.push(line);
            new += 1;
        }
        self.looking.push(core.look_into(ask));
        let mut note = if new == 1 { "1 link".to_string() } else { format!("{new} links") };
        match names {
            [] => {}
            [name] => note += &format!(" from “{name}”"),
            _ => note += &format!(" from {} files", names.len()),
        }
        if twice > 0 {
            note += &format!(", {twice} that {} here already left out", if twice == 1 { "was" } else { "were" });
        }
        if links.other > 0 {
            note += &format!(", {} that HDM cannot load (such as ftp) left out", links.other);
        }
        if links.cut || self.lines.len() >= MOST {
            note += &format!(". The list is full: {MOST} links at most");
        }
        self.note = note;
        self.say(&self.note, false);
        self.fill(core);
    }

    fn ask_again(&mut self, core: &Arc<Core>, places: &[usize]) {
        let mut ask = vec![];
        for i in places {
            let Some(line) = self.lines.get_mut(*i) else { continue };
            line.checked = true;
            match &mut line.what {
                What::Video(reading) => reading.again(),
                _ if matches!(address(&line.url), Address::Playlist(_)) => line.what = What::Playlist(Some(Instant::now()), 0),
                _ => {
                    line.what = What::Asked;
                    ask.push(line.url.clone());
                }
            }
        }
        self.looking.push(core.look_into(ask));
    }

    pub fn link_read(&mut self, core: &Core, url: &str, answer: Result<Behind, String>) {
        if let Some(line) = self.lines.iter_mut().find(|l| l.naming && title_address(&l.key) == url) {
            line.naming = false;
            if let (What::Video(reading), Ok(Behind::Page(title))) = (&mut line.what, answer)
                && reading.video.title.is_empty()
            {
                reading.video.title = title;
            }
            self.changed = true;
            return;
        }
        let Some(line) = self.lines.iter_mut().find(|l| matches!(l.what, What::Asked) && l.url == url) else { return };
        if let Ok(Behind::File(file)) = &answer {
            line.item = core.known(&file.url);
        }
        line.what = answer.map_or_else(What::Wrong, What::Known);
        line.checked &= line.usable();
        self.changed = true;
    }

    pub fn video_read(&mut self, core: &Core, video: &Video) {
        for line in &mut self.lines {
            if let What::Video(reading) = &mut line.what
                && reading.video.id == video.id
            {
                reading.answer(core, video.clone());
                line.checked &= line.usable();
                self.changed = true;
            }
        }
    }

    /// Does this list wait for the videos of that playlist?
    pub fn waits_for(&self, list: &str) -> bool {
        self.lines.iter().any(|l| l.key == list && matches!(l.what, What::Playlist(None, _)))
    }

    /// The videos take the place of their playlist.
    pub fn arrived(&mut self, core: &Core, list: &str, videos: Vec<Video>, error: Option<String>, last: bool) {
        let Some(mut place) = self.lines.iter().position(|l| l.key == list) else { return };
        self.asked = Instant::now();
        let have: HashSet<String> = self.lines.iter().map(|l| l.key.clone()).collect();
        for video in videos.into_iter().filter(|v| !have.contains(&v.id)) {
            let (key, url) = (video.id.clone(), format!("https://www.youtube.com/watch?v={}", video.id));
            let mut line = Line::new(key, url, What::Video(Box::new(Reading::new(video))));
            line.item = core.known(&line.key);
            line.checked = line.usable();
            self.lines.insert(place, line);
            place += 1;
        }
        let line = &mut self.lines[place];
        match (&line.what, error) {
            (What::Playlist(_, misses), Some(error)) => {
                let misses = *misses;
                line.what = match core.next_try(&error, misses) {
                    Some(at) => What::Playlist(Some(at), misses + 1),
                    None => What::Wrong(says(&error)),
                };
                line.checked &= line.being_checked();
            }
            _ if last => drop(self.lines.remove(place)),
            _ => {}
        }
        self.changed = true;
    }

    /// Asks YouTube for the next video or playlist, at the calm pace that both windows share.
    pub fn tick(&mut self, core: &Arc<Core>, youtube_is_busy: bool) {
        self.drops.watch(&self.window, dragged);
        if !self.window.window().is_visible() {
            return;
        }
        if !youtube_is_busy {
            let mut waits = self.lines.iter().find(|l| matches!(l.what, What::Playlist(None, _))).map(|l| l.key.clone());
            if let Some(list) = waits.take_if(|_| self.asked.elapsed() > LIST_PATIENCE) {
                self.arrived(core, &list, vec![], Some(NO_ANSWER.into()), true);
            }
            let due = |l: &&mut Line| matches!(l.what, What::Playlist(Some(at), _) if at <= Instant::now());
            if let Some(line) = self.lines.iter_mut().filter(|_| waits.is_none()).find(due)
                && core.ask_browser(ToBrowser::ReadPlaylist { url: line.url.clone() })
                && let What::Playlist(at, _) = &mut line.what
            {
                *at = None;
                self.asked = Instant::now();
            }
            // What is loading or loaded already needs no asking.
            let readings = self.lines.iter_mut().filter(|l| l.item.is_none()).filter_map(|l| if let What::Video(reading) = &mut l.what { Some(&mut **reading) } else { None });
            self.changed |= read_next(core, &mut self.last_start, readings).1;
        }
        if self.changed || self.lines.iter().any(|l| l.item.is_some()) {
            self.fill(core);
        }
    }

    fn fill(&mut self, core: &Arc<Core>) {
        self.changed = false;
        let items: HashMap<i64, (Item, Option<Live>)> =
            if self.lines.iter().any(|l| l.item.is_some()) { core.items().into_iter().map(|i| (i.0.id, i)).collect() } else { HashMap::new() };
        // Taken off the list of downloads, for example.
        let gone: Vec<usize> = (0..self.lines.len()).filter(|i| self.lines[*i].item.is_some_and(|id| !items.contains_key(&id))).collect();
        gone.iter().for_each(|i| self.lines[*i].item = None);
        let unknown: Vec<usize> = gone.into_iter().filter(|i| matches!(self.lines[*i].what, What::Unknown)).collect();
        if !unknown.is_empty() {
            self.ask_again(core, &unknown);
        }

        let (form, common) = (codec(self.window.get_form()), HEIGHTS[self.window.get_quality().clamp(0, 8) as usize]);
        let browser = core.youtube_connected();
        let (mut total, mut picked, mut open, mut checking, mut failed, mut videos, mut lonely) = (0, 0, 0, 0, 0, false, false);
        let mut rows = Vec::with_capacity(self.lines.len());
        for line in &mut self.lines {
            let (n, bytes) = line.choose(form, common);
            let item = line.item.and_then(|id| items.get(&id));
            videos |= item.is_none() && matches!(line.what, What::Video(_) | What::Known(Behind::Video(_)));
            lonely |= item.is_none() && !browser && matches!(line.what, What::Video(_) | What::Playlist(..));
            failed += (item.is_none() && line.trouble().is_some()) as i32;
            if item.is_none() && line.checked {
                checking += line.being_checked() as i32;
                if line.usable() {
                    picked += 1;
                    total += bytes.unwrap_or(0);
                    open += bytes.is_none() as i32;
                }
            }
            rows.push(row(line, item, n, bytes, form, browser));
        }
        update(&self.rows, rows);
        let window = &self.window;
        window.set_picked(picked);
        window.set_checking(checking);
        window.set_failed(failed);
        window.set_videos(videos);
        window.set_total(match (picked, open) {
            (0, _) => "".into(),
            (_, 0) => format!("{} in total", size(total)).into(),
            _ => crate::text::so_far(total, open).into(),
        });
        if !window.get_bad() {
            let wait = if lonely { ". YouTube links wait until a browser with HDM's own extension is open." } else { "" };
            self.say(&format!("{}{wait}", self.note), false);
        }
    }

    /// Puts one line into the list of downloads.
    fn load(&mut self, core: &Arc<Core>, i: usize, when: When) -> Result<(), String> {
        let (form, common) = (codec(self.window.get_form()), HEIGHTS[self.window.get_quality().clamp(0, 8) as usize]);
        let digits = self.lines.len().to_string().len().max(2);
        let prefix = if self.window.get_numbers() { format!("{:0digits$} - ", i + 1) } else { String::new() };
        let folder = PathBuf::from(self.window.get_folder().as_str());
        let Some(line) = self.lines.get_mut(i) else { return Ok(()) };
        let (n, _) = line.choose(form, common);
        let name = format!("{prefix}{}", line.title());
        let id = match &line.what {
            What::Known(Behind::File(file)) => core.add_link(file, &name, folder, when),
            What::Known(Behind::Video(found)) => core.add_site(found, n, form == Codec::Sound, &name, Some(folder), when),
            What::Video(reading) => core.add_video(&reading.video, line.choices.get(n).map_or(common, |c| c.height), form, Some(&name), Some(folder), when),
            _ => return Ok(()),
        }?;
        (line.item, line.checked) = (Some(id), false);
        Ok(())
    }

    /// Puts the chosen links into a queue and starts it if wanted.
    fn start(&mut self, core: &Arc<Core>, run: bool) -> Result<(), String> {
        let queue = match self.window.get_queue() {
            0 => {
                let id = core.add_queue(&self.window.get_name(), self.window.get_at_once().clamp(1, 16) as usize);
                if let Some(queue) = core.queue(id).filter(|q| q.id != hdm_core::MAIN_QUEUE && self.window.get_most() > 0) {
                    core.set_queue(Queue { max_speed: self.window.get_most() as u64 * 1000, ..queue });
                }
                id
            }
            n => self.queues.get(n as usize - 1).copied().unwrap_or(hdm_core::MAIN_QUEUE),
        };
        for i in 0..self.lines.len() {
            if self.lines[i].checked && self.lines[i].usable() && self.lines[i].item.is_none() {
                self.load(core, i, When::Queue(queue))?;
            }
        }
        if run {
            core.start_queue(queue);
        }
        // What was not chosen stays for the next time.
        self.lines.retain(|l| l.item.is_none());
        if self.lines.is_empty() {
            self.empty();
        }
        self.fill(core);
        let _ = self.window.hide();
        Ok(())
    }
}

/// The part behind "list=".
fn list_number(url: &str) -> String {
    let rest = url.split("list=").nth(1).unwrap_or(url);
    rest.split(['&', '#']).next().unwrap_or(rest).into()
}

/// Server and path. What follows may be private.
fn place(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    let path = url.split_once("://").and_then(|(_, r)| r.split_once('/')).map_or("", |(_, p)| p);
    if path.is_empty() { server(url).into() } else { format!("{}/{path}", server(url)) }
}

fn act(line: &Line, item: Option<&(Item, Option<Live>)>) -> i32 {
    match (item.map(|(i, _)| i.phase), &line.what) {
        (Some(Phase::Queued), _) => 1,
        (Some(Phase::Running), _) => 2,
        (Some(Phase::Paused | Phase::Failed), _) => 3,
        (Some(Phase::Done), _) => 4,
        (Some(Phase::Asking), _) => 0,
        (None, What::Known(Behind::Page(_))) => 6,
        (None, _) if line.usable() => 1,
        (None, _) if line.trouble().is_some() => 5,
        _ => 0,
    }
}

const END_NOTES: [&str; 2] = ["Joining picture and sound…", "Putting the video together…"];

fn row(line: &Line, item: Option<&(Item, Option<Live>)>, n: usize, bytes: Option<u64>, form: Codec, browser: bool) -> Link {
    let title = item.map_or_else(|| line.title(), |(i, _)| i.name.clone());
    let stream = matches!(line.what, What::Known(Behind::Video(_)));
    let (status, tone, progress) = match (item, &line.what) {
        (Some((item, live)), _) => match item.phase {
            Phase::Running if live.as_ref().is_some_and(|l| l.note.is_empty()) => {
                let text = [list::percent(item), live.as_ref().map(|l| list::speed_text(l.speed)).unwrap_or_default()];
                (text.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · "), 1, list::share(item) as f32)
            }
            // The note itself is too long for this column, it stands below the name.
            Phase::Running if live.as_ref().is_some_and(|l| END_NOTES.contains(&l.note.as_str())) => ("Almost done…".into(), 1, 1.0),
            Phase::Running => ("Waiting…".into(), 1, list::share(item) as f32),
            Phase::Queued => ("In the queue".into(), 0, -1.0),
            Phase::Paused => (format!("Stopped at {}", list::percent(item)).trim_end_matches(" at ").into(), 0, -1.0),
            Phase::Done => ("Finished".into(), 2, -1.0),
            Phase::Failed => ("Failed".into(), 3, -1.0),
            Phase::Asking => (list::status(item, None, None), 0, -1.0),
        },
        (None, What::Asked | What::Unknown) => ("Checking…".into(), 0, -1.0),
        (None, What::Playlist(..)) if browser => ("Reading its videos…".into(), 0, -1.0),
        (None, What::Playlist(..)) => ("Waits for the browser".into(), 0, -1.0),
        (None, What::Video(reading)) if reading.video.error.is_none() && reading.fresh() => (if browser { "Reading…" } else { "Waits for the browser" }.into(), 0, -1.0),
        (None, What::Video(reading)) if reading.waits() => ("Waits for YouTube".into(), 0, -1.0),
        (None, What::Known(Behind::Page(_))) => ("Not a file".into(), 0, -1.0),
        (None, _) if line.trouble().is_some() => ("Not available".into(), 3, -1.0),
        _ => ("Ready".into(), 0, -1.0),
    };
    let failed = item.filter(|(i, _)| i.phase == Phase::Failed).map(|(i, _)| i.error.as_str());
    let note = item.filter(|(i, _)| i.phase == Phase::Running).and_then(|(_, live)| live.as_ref()).map(|l| l.note.as_str()).filter(|n| !n.is_empty());
    let detail = match &line.what {
        _ if note.is_some() => note.unwrap_or_default().into(),
        _ if failed.is_some() => failed.unwrap_or_default().into(),
        _ if item.is_none() && line.trouble().is_some() => line.trouble().unwrap_or_default().into(),
        What::Video(reading) => {
            let picture = line.choices.get(n).filter(|_| form != Codec::Sound).map(|c| c.detail.clone()).unwrap_or_default();
            ["YouTube".into(), reading.video.channel.clone(), picture, choices::sound_text(&reading.video, form)]
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ")
        }
        What::Known(Behind::File(file)) => [file.detail.clone(), place(&line.url)].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · "),
        What::Known(Behind::Video(_)) => {
            let picture = line.choices.get(n).map(|c| c.detail.clone()).unwrap_or_default();
            [picture, place(&line.url)].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
        }
        What::Known(Behind::Page(_)) => format!("Open the page and press the button on its video · {}", place(&line.url)),
        _ => place(&line.url),
    };
    let ending = title.rsplit_once('.').map(|(_, e)| e.to_uppercase()).filter(|e| e.len() <= 5 && e.chars().all(char::is_alphanumeric));
    let what = match (&line.what, item) {
        (What::Video(_), _) => "YouTube".into(),
        (What::Playlist(..), _) => "Playlist".into(),
        (What::Known(Behind::Page(_)), None) => "Web page".into(),
        (What::Known(Behind::Video(_)), None) => "Video".into(),
        (What::Known(Behind::File(file)), None) => file.name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).filter(|e| e.len() <= 5).unwrap_or_else(|| "File".into()),
        (_, Some(_)) => ending.unwrap_or_else(|| "File".into()),
        _ => String::new(),
    };
    let length = match &line.what {
        What::Video(reading) => reading.video.duration,
        What::Known(Behind::Video(found)) => found.duration,
        What::Known(Behind::File(file)) => file.duration,
        _ => 0.0,
    };
    let kind = match &line.what {
        _ if item.is_some() => kind(&title),
        What::Video(_) | What::Playlist(..) | What::Known(Behind::Video(_)) => {
            if form == Codec::Sound {
                2
            } else {
                1
            }
        }
        What::Known(Behind::File(file)) => kind(&file.name),
        _ => 0,
    };
    let bytes = item.and_then(|(i, _)| i.size).or(bytes);
    Link {
        act: act(line, item),
        checked: line.checked && item.is_none(),
        usable: item.is_none() && (line.usable() || line.being_checked()),
        kind,
        name: title.into(),
        place: detail.into(),
        what: what.into(),
        length: if length > 0.0 { time(length) } else { String::new() }.into(),
        size: match (bytes, line.choices.get(n), item) {
            (Some(_), Some(choice), None) if !stream && form != Codec::Sound => crate::text::choice(choice),
            (Some(bytes), _, None) if stream => format!("≈ {}", size(bytes)),
            (Some(bytes), ..) => size(bytes),
            _ => String::new(),
        }
        .into(),
        qualities: if item.is_some() { ModelRc::default() } else { line.names.clone() },
        quality: n as i32,
        status: status.into(),
        tone,
        progress,
    }
}

impl Ui {
    pub fn open_custom(&mut self) {
        if self.custom.is_none() {
            self.custom = Custom::new(&self.core).ok();
        }
        if let Some(custom) = &mut self.custom {
            custom.show(&self.core);
        }
    }

    /// The button at the beginning of a line.
    fn act_on_link(&mut self, i: usize) {
        let core = self.core.clone();
        let Some(custom) = &mut self.custom else { return };
        let Some(line) = custom.lines.get(i) else { return };
        let item = line.item.and_then(|id| core.item(id));
        let result = match (act(line, item.as_ref()), line.item) {
            (1 | 3, Some(id)) => {
                core.go_on(id);
                Ok(())
            }
            (1, None) => custom.load(&core, i, When::Quietly),
            (2, Some(id)) => {
                core.stop(&[id]);
                Ok(())
            }
            (4, Some(id)) => open_item(&core, id, true).map_err(String::from),
            (5, None) => {
                custom.ask_again(&core, &[i]);
                Ok(())
            }
            (6, None) => open::that_detached(&line.url).map_err(|_| "No browser is set up to open this page.".to_string()),
            _ => Ok(()),
        };
        if let Err(e) = result {
            custom.say(&e, true);
        }
        custom.fill(&core);
    }

    fn start_custom(&mut self, run: bool) {
        let Some(custom) = &mut self.custom else { return };
        match custom.start(&self.core, run) {
            Ok(()) => self.show(),
            Err(e) => custom.say(&e, true),
        }
    }
}
