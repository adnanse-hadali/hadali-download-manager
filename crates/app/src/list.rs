//! The main window.
use crate::{Item, Live, MainWindow, Nav, Phase, RemoveWindow, Row, Settings, Ui, close, kind, size, text, time, update, with};
use hdm_core::{Column, Source};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, VecModel};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::rc::Rc;

pub struct List {
    rows: Rc<VecModel<Row>>,
    queues: Rc<VecModel<Nav>>,
    counts: Rc<VecModel<i32>>,
    chosen: BTreeSet<i64>,
    /// Where a selection with Shift begins, and the row the keyboard is on.
    anchor: i64,
    cursor: i64,
    order: Vec<i64>,
}

impl List {
    pub fn new(main: &MainWindow) -> Self {
        let (rows, queues, counts) = (Rc::new(VecModel::default()), Rc::new(VecModel::default()), Rc::new(VecModel::default()));
        main.set_rows(ModelRc::from(rows.clone()));
        main.set_queues(ModelRc::from(queues.clone()));
        main.set_counts(ModelRc::from(counts.clone()));
        main.on_add(|| with(|ui| ui.ask_address()));
        main.on_playlist(|| with(|ui| ui.open_playlist("")));
        main.on_custom(|| with(Ui::open_custom));
        main.on_connect(|| with(Ui::open_connect));
        main.on_settings(|| with(|ui| ui.open_settings(None)));
        main.on_changed_view(|| {
            with(|ui| {
                ui.main.set_message("".into());
                ui.refresh();
            })
        });
        main.on_sort_by(|column| with(move |ui| ui.sort_by(column)));
        main.on_click(|id, more, range| with(move |ui| ui.click(id as i64, more, range)));
        main.on_open_row(|id| with(move |ui| ui.open_row(id as i64)));
        main.on_key(|key, shift| with(move |ui| ui.key(&key, shift)));
        main.on_resume(|| with(|ui| ui.core.resume(&ui.picked(|p| matches!(p, Phase::Paused | Phase::Failed | Phase::Queued)))));
        main.on_stop(|| with(|ui| ui.core.stop(&ui.picked(|p| matches!(p, Phase::Running | Phase::Queued)))));
        main.on_remove(|| with(|ui| ui.ask_remove()));
        main.on_open(|| with(|ui| ui.open_picked(false)));
        main.on_open_folder(|| with(|ui| ui.open_picked(true)));
        main.on_details(|| with(|ui| ui.list.chosen.first().copied().iter().for_each(|id| ui.show_progress(*id))));
        main.on_resume_all(|| with(|ui| ui.core.resume(&ui.all(|p| matches!(p, Phase::Paused | Phase::Failed)))));
        main.on_stop_all(|| {
            with(Ui::stop_all);
        });
        main.on_move_to(|queue| with(move |ui| ui.core.move_to_queue(&ui.picked(|p| p != Phase::Done), queue as i64)));
        main.on_copy_address(|| with(|ui| ui.copy_address()));
        main.on_queue_switch(|id| with(move |ui| ui.switch_queue(id as i64)));
        main.on_queue_new(|| with(|ui| ui.new_queue()));
        main.on_queue_edit(|id| with(move |ui| ui.open_queues(id as i64)));
        // Closing the window keeps downloads going; "Quit" is in the tray menu and in the settings.
        main.window().on_close_requested(|| CloseRequestResponse::HideWindow);
        Self { rows, queues, counts, chosen: BTreeSet::new(), anchor: 0, cursor: 0, order: Vec::new() }
    }
}

/// 0..1
pub fn share(item: &Item) -> f64 {
    match (item.phase, item.size) {
        (Phase::Done, _) => 1.0,
        (_, Some(size)) if size > 0 => (item.done as f64 / size as f64).min(1.0),
        _ => 0.0,
    }
}

pub fn left(item: &Item, live: Option<&Live>) -> Option<f64> {
    live.filter(|l| item.phase == Phase::Running && !l.waiting)?.left
}

/// A video in many parts has no certain size before its end.
pub fn size_text(item: &Item, unknown: &str) -> String {
    let about = if matches!(item.source, Source::Stream(_)) && item.phase != Phase::Done { "about " } else { "" };
    item.size.map_or(unknown.into(), |bytes| format!("{about}{}", size(bytes)))
}

/// How long it has been running, without the user's pauses.
pub fn taken(item: &Item) -> String {
    if item.spent > 0 { time((item.spent as f64 / 1000.0).max(1.0)) } else { String::new() }
}

/// Over the whole time.
pub fn average(item: &Item) -> String {
    if item.spent >= 1000 && item.done > 0 { speed_text(item.done as f64 * 1000.0 / item.spent as f64) } else { String::new() }
}

pub fn percent(item: &Item) -> String {
    if item.size.is_some() || item.phase == Phase::Done { format!("{:.0}%", (share(item) * 100.0).floor()) } else { String::new() }
}

pub fn speed_text(speed: f64) -> String {
    if speed >= 1000.0 { format!("{}/s", size(speed as u64)) } else { "0 KB/s".into() }
}

pub fn status(item: &Item, live: Option<&Live>, queue: Option<&str>) -> String {
    match item.phase {
        Phase::Asking => "Waiting for your answer".into(),
        Phase::Queued => queue.map_or("Waiting".into(), |q| format!("Waiting in “{q}”")),
        Phase::Running => live.map(|l| l.note.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Downloading".into()),
        Phase::Paused => "Stopped".into(),
        Phase::Done => "Finished".into(),
        Phase::Failed => item.error.clone(),
    }
}

impl Ui {
    fn sort_by(&mut self, column: i32) {
        let column = [Column::Name, Column::Size, Column::Progress, Column::Speed, Column::Left, Column::Date, Column::Taken][column.clamp(0, 6) as usize];
        let old = self.core.settings();
        // The first click shows what is most interesting on top: names from A, everything else from the largest or newest.
        let descending = if old.sort == column { !old.descending } else { column != Column::Name };
        self.core.set_settings(Settings { sort: column, descending, ..old });
        self.refresh();
    }

    fn picked(&self, fits: impl Fn(Phase) -> bool) -> Vec<i64> {
        self.list.chosen.iter().copied().filter(|id| self.core.item(*id).is_some_and(|(i, _)| fits(i.phase))).collect()
    }

    pub fn all(&self, fits: impl Fn(Phase) -> bool) -> Vec<i64> {
        self.core.items().iter().filter(|(i, _)| fits(i.phase)).map(|(i, _)| i.id).collect()
    }

    fn click(&mut self, id: i64, more: bool, range: bool) {
        let list = &mut self.list;
        self.main.set_message("".into());
        let place = |id: i64| list.order.iter().position(|o| *o == id);
        if let (true, Some(a), Some(b)) = (range, place(list.anchor), place(id)) {
            list.chosen = list.order[a.min(b)..=a.max(b)].iter().copied().collect();
        } else if more {
            if !list.chosen.remove(&id) {
                list.chosen.insert(id);
            }
            list.anchor = id;
        } else {
            list.chosen = BTreeSet::from([id]);
            list.anchor = id;
        }
        list.cursor = id;
        self.refresh();
    }

    fn key(&mut self, key: &str, shift: bool) {
        let order = &self.list.order;
        match key {
            "up" | "down" if !order.is_empty() => {
                let next = match order.iter().position(|o| *o == self.list.cursor) {
                    None => 0,
                    Some(at) if key == "up" => at.saturating_sub(1),
                    Some(at) => (at + 1).min(order.len() - 1),
                };
                let id = order[next];
                self.click(id, false, shift);
                self.main.invoke_scroll_to(next as i32);
            }
            "all" => {
                self.list.chosen = order.iter().copied().collect();
                self.refresh();
            }
            "none" => {
                self.list.chosen.clear();
                self.main.set_message("".into());
                self.refresh();
            }
            "delete" => self.ask_remove(),
            "enter" if self.list.chosen.len() == 1 => self.open_row(self.list.cursor),
            _ => {}
        }
    }

    /// A finished file opens, everything else shows its window.
    fn open_row(&mut self, id: i64) {
        match self.core.item(id) {
            Some((item, _)) if item.phase == Phase::Done => self.say(self.open(id, false)),
            Some(_) => self.show_progress(id),
            None => {}
        }
    }

    fn open_picked(&mut self, folder: bool) {
        if let Some(id) = self.list.chosen.first().copied() {
            self.say(self.open(id, folder));
        }
    }

    fn say(&self, result: Result<(), &'static str>) {
        self.main.set_message(result.err().unwrap_or("").into());
    }

    fn copy_address(&self) {
        let Some((item, _)) = self.list.chosen.first().and_then(|id| self.core.item(*id)) else { return };
        let address = match &item.source {
            Source::File { url, .. } => url.clone(),
            Source::Video { id, .. } => format!("https://www.youtube.com/watch?v={id}"),
            Source::Stream(stream) => stream.page.clone(),
        };
        self.main.invoke_copy_text(address.into());
    }

    fn ask_remove(&mut self) {
        let items: Vec<Item> = self.list.chosen.iter().filter_map(|id| self.core.item(*id)).map(|(i, _)| i).collect();
        let Some(first) = items.first() else { return };
        let Ok(window) = RemoveWindow::new() else { return };
        self.remove = close(self.remove.take());
        window.set_question(if items.len() == 1 { format!("Remove “{}” from the list?", first.name) } else { format!("Remove {} downloads from the list?", items.len()) }.into());
        window.set_finished(items.iter().any(|i| i.phase == Phase::Done));
        window.set_unfinished(items.iter().any(|i| i.phase != Phase::Done));
        window.on_cancel(|| with(|ui| ui.remove = close(ui.remove.take())));
        window.window().on_close_requested(|| {
            with(|ui| ui.remove = close(ui.remove.take()));
            CloseRequestResponse::HideWindow
        });
        let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
        window.on_accept(move || {
            let ids = ids.clone();
            with(move |ui| {
                let delete = ui.remove.as_ref().is_some_and(|w| w.get_delete_file());
                ui.core.remove(&ids, delete);
                ui.list.chosen.clear();
                ui.remove = close(ui.remove.take());
            })
        });
        present!(window);
        self.remove = Some(window);
    }

    pub fn refresh_list(&mut self, items: &[(Item, Option<Live>)]) {
        let settings = self.core.settings();
        let queues = self.core.queues();
        let queue_name = |id: i64| queues.iter().find(|q| q.id == id).map(|q| q.name.as_str());
        // A download without the user's answer is not a download yet.
        let items: Vec<&(Item, Option<Live>)> = items.iter().filter(|(i, _)| i.phase != Phase::Asking).collect();
        let fits = |view: i32, item: &Item| match view {
            1 => !matches!(item.phase, Phase::Done | Phase::Failed),
            2 => item.phase == Phase::Done,
            3 => item.phase == Phase::Failed,
            100.. => item.queue == (view - 100) as i64 && item.phase != Phase::Done,
            _ => true,
        };
        let count = |view: i32| items.iter().filter(|(i, _)| fits(view, i)).count() as i32;
        update(&self.list.counts, (0..4).map(count).collect());
        update(&self.list.queues, queues.iter().map(|q| Nav { id: q.id as i32, name: q.name.as_str().into(), running: q.running, count: count(100 + q.id as i32) }).collect());
        let mut view = self.main.get_view();
        if view >= 100 && queue_name((view - 100) as i64).is_none() {
            view = 0;
            self.main.set_view(0);
        }

        let search = self.main.get_search().trim().to_lowercase();
        let mut shown: Vec<&(Item, Option<Live>)> =
            items.iter().copied().filter(|(i, _)| fits(view, i) && (search.is_empty() || i.name.to_lowercase().contains(&search))).collect();
        let speed = |live: &Option<Live>| live.as_ref().map_or(0.0, |l| l.speed);
        let order = |(a, la): &(Item, Option<Live>), (b, lb): &(Item, Option<Live>)| -> Ordering {
            match settings.sort {
                Column::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Column::Size => a.size.cmp(&b.size),
                Column::Progress => share(a).total_cmp(&share(b)),
                Column::Speed => speed(la).total_cmp(&speed(lb)),
                Column::Left => left(a, la.as_ref()).unwrap_or(-1.0).total_cmp(&left(b, lb.as_ref()).unwrap_or(-1.0)),
                Column::Date => a.added.cmp(&b.added),
                Column::Taken => a.spent.cmp(&b.spent),
            }
            .then(a.id.cmp(&b.id))
        };
        shown.sort_by(|a, b| if settings.descending { order(b, a) } else { order(a, b) });
        self.main.set_sort(settings.sort as i32);
        self.main.set_descending(settings.descending);

        self.list.order = shown.iter().map(|(i, _)| i.id).collect();
        let known: BTreeSet<i64> = self.list.order.iter().copied().collect();
        self.list.chosen.retain(|id| known.contains(id));
        let rows = shown.iter().map(|(item, live)| {
            let label = match &item.source {
                Source::Video { label, .. } => format!("{label} · "),
                Source::Stream(stream) if !stream.label.is_empty() => format!("{} · ", stream.label),
                _ => String::new(),
            };
            let speed = speed(live);
            Row {
                id: item.id as i32,
                name: item.name.as_str().into(),
                kind: kind(&item.name),
                size: size_text(item, "").replace("about ", "≈ ").into(),
                progress: share(item) as f32,
                percent: percent(item).into(),
                speed: if item.phase == Phase::Running { speed_text(speed).into() } else { "".into() },
                left: left(item, live.as_ref()).map(time).unwrap_or_default().into(),
                taken: taken(item).into(),
                status: format!("{label}{}", status(item, live.as_ref(), queue_name(item.queue))).into(),
                date: text::date(item.added).into(),
                phase: item.phase as i32,
                chosen: self.list.chosen.contains(&item.id),
            }
        });
        update(&self.list.rows, rows.collect());

        let chosen: Vec<&Item> = shown.iter().map(|(i, _)| i).filter(|i| self.list.chosen.contains(&i.id)).collect();
        let one = chosen.len() == 1;
        self.main.set_picked(chosen.len() as i32);
        self.main.set_can_resume(chosen.iter().any(|i| matches!(i.phase, Phase::Paused | Phase::Failed) || one && i.phase == Phase::Queued));
        self.main.set_can_stop(chosen.iter().any(|i| matches!(i.phase, Phase::Running | Phase::Queued)));
        self.main.set_can_open(one && chosen[0].phase == Phase::Done);
        let sum = |items: &mut dyn Iterator<Item = &Item>| items.filter_map(|i| i.size).sum::<u64>();
        self.main.set_summary(
            match chosen.len() {
                0 | 1 if shown.is_empty() => String::new(),
                0 | 1 => format!("{} {} · {}", shown.len(), if shown.len() == 1 { "download" } else { "downloads" }, size(sum(&mut shown.iter().map(|(i, _)| i)))),
                n => format!("{n} selected · {}", size(sum(&mut chosen.into_iter()))),
            }
            .into(),
        );
        let busy = items.iter().any(|(i, _)| i.phase == Phase::Running);
        self.main.set_total(if busy { speed_text(items.iter().map(|(_, l)| speed(l)).sum()).into() } else { "".into() });
        let names = self.core.browser_names();
        self.main.set_browser(!names.is_empty());
        self.main.set_browser_text(format!("Connected: {}", names.join(", ")).into());
    }
}
