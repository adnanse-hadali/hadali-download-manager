//! A window for each running download, and one when it is finished.
use crate::{DoneWindow, Item, Live, Part, Phase, Piece, ProgressWindow, Settings, Ui, close, kind, list, path_text, server, size, time, update, with};
use hdm_core::Source;
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, Timer, VecModel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

pub struct Progress {
    pub window: ProgressWindow,
    /// Minimised: it is not in the taskbar any more but in the menu at the clock. Keeps the place on the screen.
    pub tray: Option<slint::PhysicalPosition>,
    place: Cell<slint::PhysicalPosition>,
    parts: Rc<VecModel<Part>>,
    pieces: Rc<VecModel<Piece>>,
}

fn source(item: &Item) -> String {
    match &item.source {
        Source::File { url, .. } => format!("From {}", server(url)),
        Source::Stream(stream) => [format!("From {}", server(&stream.page)), stream.label.clone()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · "),
        Source::Video { channel, label, .. } => ["YouTube", channel, label].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · "),
    }
}

impl Progress {
    fn fill(&self, item: &Item, live: Option<&Live>, queue: Option<&str>) {
        let window = &self.window;
        let speed = live.map_or(0.0, |l| l.speed);
        window.set_name(item.name.as_str().into());
        window.set_kind(kind(&item.name));
        window.set_source(source(item).into());
        window.set_percent(list::percent(item).into());
        window.set_progress(list::share(item) as f32);
        window.set_size(list::size_text(item, "Unknown").into());
        window.set_loaded(size(item.done).into());
        window.set_speed(list::speed_text(speed).into());
        window.set_left(list::left(item, live).map(time).unwrap_or_default().into());
        window.set_taken(list::taken(item).into());
        window.set_average(list::average(item).into());
        window.set_phase(item.phase as i32);
        // The reason for a pause gets a line of its own.
        let waiting = item.phase == Phase::Running && live.is_some_and(|l| l.waiting);
        window.set_note(live.filter(|_| waiting).map_or("", |l| l.note.as_str()).into());
        window.set_status(match item.phase {
            Phase::Failed => "Failed".into(),
            _ if waiting => "Waiting".into(),
            _ => list::status(item, live, queue).into(),
        });
        window.set_error(if item.phase == Phase::Failed { item.error.as_str().into() } else { "".into() });
        window.set_connections(live.map_or(String::new(), |l| if item.is_video() { format!("{} (in the browser)", l.connections) } else { l.connections.to_string() }).into());
        window.set_resumable(live.map_or("", |l| if l.can_resume { "Yes" } else { "No, only from the start" }).into());
        match live {
            Some(live) => {
                update(&self.parts, live.pieces.iter().map(|p| Part { start: p.from, pos: p.pos, end: p.to, busy: p.busy }).collect());
                let total = item.size.unwrap_or(0) as f64;
                let row = |(i, p): (usize, &hdm_core::Piece)| {
                    let (whole, done) = ((p.to - p.from) as f64, (p.pos - p.from) as f64);
                    let share = if whole > 0.0 { (done / whole).clamp(0.0, 1.0) } else { 1.0 };
                    let state = if p.busy {
                        "Receiving"
                    } else if share >= 0.9999 {
                        "Finished"
                    } else {
                        "Waiting"
                    };
                    Piece {
                        number: (i + 1).to_string().into(),
                        loaded: if total > 0.0 { format!("{} of {}", size((done * total) as u64), size((whole * total) as u64)) } else { size(item.done) }.into(),
                        state: state.into(),
                        share: share as f32,
                        busy: p.busy,
                    }
                };
                update(&self.pieces, live.pieces.iter().enumerate().map(row).collect());
            }
            None => {
                // Stopped or finished: only how much there is.
                update(&self.parts, vec![Part { start: 0.0, pos: list::share(item) as f32, end: 1.0, busy: false }]);
                update(&self.pieces, vec![]);
            }
        }
    }
}

impl Ui {
    pub fn started(&mut self, id: i64, by_queue: bool) {
        if by_queue {
            self.by_queue.insert(id);
        } else {
            self.by_queue.remove(&id);
        }
        let settings = self.core.settings();
        if settings.show_progress && (!by_queue || settings.show_in_queue) {
            // Small files are finished before a window could be read.
            Timer::single_shot(Duration::from_millis(350), move || {
                with(move |ui| {
                    let hidden = ui.progress.get(&id).is_some_and(|p| p.tray.is_some());
                    if !hidden && ui.core.item(id).is_some_and(|(i, _)| matches!(i.phase, Phase::Running | Phase::Failed)) {
                        ui.show_progress(id);
                    }
                })
            });
        }
        self.refresh();
    }

    pub fn finished(&mut self, id: i64) {
        close(self.progress.remove(&id).map(|p| p.window));
        let settings = self.core.settings();
        let by_queue = self.by_queue.remove(&id);
        if settings.show_done && (!by_queue || settings.show_in_queue) {
            self.show_done(id);
        }
        self.refresh();
    }

    pub fn show_progress(&mut self, id: i64) {
        if let Some(open) = self.progress.get_mut(&id) {
            let place = open.tray.take();
            present!(open.window);
            if let Some(place) = place {
                open.window.window().set_position(place);
            }
            return self.refresh();
        }
        let (Some((item, live)), Ok(window)) = (self.core.item(id), ProgressWindow::new()) else { return };
        let (parts, pieces) = (Rc::new(VecModel::default()), Rc::new(VecModel::default()));
        window.set_parts(ModelRc::from(parts.clone()));
        window.set_pieces(ModelRc::from(pieces.clone()));
        window.set_limited(item.limit > 0);
        if item.limit > 0 {
            window.set_limit((item.limit / 1000) as i32);
        }
        window.set_show_done(self.core.settings().show_done);
        window.set_tray_button(cfg!(not(windows)));
        window.set_tray(crate::tray::visible());
        let hide = move || with(move |ui| drop(close(ui.progress.remove(&id).map(|p| p.window))));
        window.on_hide_it(hide);
        // Closing the window lets the download go on. Only the buttons stop it.
        window.window().on_close_requested(move || {
            hide();
            CloseRequestResponse::HideWindow
        });
        window.on_to_tray(move || with(move |ui| ui.minimise(id)));
        window.on_cancel(move || {
            with(move |ui| ui.core.stop(&[id]));
            hide();
        });
        window.on_toggle(move || {
            with(move |ui| match ui.core.item(id) {
                Some((item, _)) if item.phase == Phase::Running => ui.core.stop(&[id]),
                Some(_) => ui.core.resume(&[id]),
                None => {}
            })
        });
        window.on_fit(move || {
            with(move |ui| {
                if let Some(p) = ui.progress.get(&id) {
                    let now = p.window.window().size().to_logical(p.window.window().scale_factor());
                    p.window.window().set_size(slint::LogicalSize::new(now.width, p.window.get_wish()));
                }
            })
        });
        window.on_changed_limit(move || {
            with(move |ui| {
                if let Some(p) = ui.progress.get(&id) {
                    ui.core.set_limit(id, if p.window.get_limited() { p.window.get_limit() as u64 * 1000 } else { 0 });
                }
            })
        });
        window.on_changed_done(move || {
            with(move |ui| {
                if let Some(p) = ui.progress.get(&id) {
                    ui.core.set_settings(Settings { show_done: p.window.get_show_done(), ..ui.core.settings() });
                }
            })
        });
        window.on_open(move || with(move |ui| ui.main.set_message(ui.open(id, false).err().unwrap_or("").into())));
        window.on_open_folder(move || with(move |ui| ui.main.set_message(ui.open(id, true).err().unwrap_or("").into())));
        let progress = Progress { window, tray: None, place: Cell::default(), parts, pieces };
        let queue = self.core.queue(item.queue).map(|q| q.name);
        progress.fill(&item, live.as_ref(), queue.as_deref());
        present!(progress.window);
        self.progress.insert(id, progress);
    }

    fn minimise(&mut self, id: i64) {
        if !crate::tray::visible() {
            return self.progress.get(&id).iter().for_each(|p| p.window.window().set_minimized(true));
        }
        if let Some(open) = self.progress.get_mut(&id).filter(|p| p.tray.is_none()) {
            open.tray = Some(open.place.get());
            let _ = open.window.hide();
            self.refresh();
        }
    }

    /// Windows that the user has minimised move to the clock.
    pub fn collect_minimised(&mut self) {
        if !crate::tray::visible() {
            return;
        }
        for open in self.progress.values_mut().filter(|p| p.tray.is_none()) {
            let window = open.window.window();
            if window.is_minimized() {
                open.tray = Some(open.place.get());
                let _ = open.window.hide();
            } else if window.is_visible() {
                open.place.set(window.position()); // a minimised window has no place of its own
            }
        }
    }

    pub fn refresh_progress(&mut self, items: &[(Item, Option<Live>)]) {
        let gone: Vec<i64> = self.progress.keys().copied().filter(|id| !items.iter().any(|(i, _)| i.id == *id)).collect();
        for id in gone {
            close(self.progress.remove(&id).map(|p| p.window));
        }
        for (id, progress) in &self.progress {
            if let Some((item, live)) = items.iter().find(|(i, _)| i.id == *id) {
                let queue = self.core.queue(item.queue).map(|q| q.name);
                progress.fill(item, live.as_ref(), queue.as_deref());
            }
        }
    }

    fn show_done(&mut self, id: i64) {
        let (Some((item, _)), Ok(window)) = (self.core.item(id), DoneWindow::new()) else { return };
        window.set_name(item.name.as_str().into());
        window.set_kind(kind(&item.name));
        let around = |before: &str, text: String, after: &str| if text.is_empty() { text } else { format!("{before}{text}{after}") };
        let info = [item.size.map(size).unwrap_or_default(), around("took ", list::taken(&item), ""), around("", list::average(&item), " on average")];
        window.set_info(info.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("  ·  ").into());
        window.set_folder(path_text(&item.folder));
        let hide = move || {
            with(move |ui| {
                let Some(window) = ui.done.remove(&id) else { return };
                if window.get_never() {
                    ui.core.set_settings(Settings { show_done: false, ..ui.core.settings() });
                }
                close(Some(window));
            })
        };
        window.on_cancel(hide);
        window.window().on_close_requested(move || {
            hide();
            CloseRequestResponse::HideWindow
        });
        for folder in [false, true] {
            let open = move || {
                with(move |ui| match ui.open(id, folder) {
                    Ok(()) => hide(),
                    Err(e) => ui.done.get(&id).iter().for_each(|w| w.set_error(e.into())),
                })
            };
            if folder { window.on_open_folder(open) } else { window.on_open(open) }
        }
        present!(window);
        self.done.insert(id, window);
    }
}
