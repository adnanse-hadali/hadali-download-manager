//! The window in which queues are made, changed and removed.
use crate::{Item, Live, Nav, Phase, QueueWindow, Ui, Waiting, close, list, size, text, update, with};
use hdm_core::{MAIN_QUEUE, Queue};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;

pub struct Queues {
    pub window: QueueWindow,
    chosen: i64,
    names: Rc<VecModel<Nav>>,
    items: Rc<VecModel<Waiting>>,
}

impl Queues {
    /// Shows the values of the chosen queue. Not on every refresh, because the user may be writing in one of the fields.
    fn fill(&self, queue: &Queue) {
        let window = &self.window;
        window.set_chosen(queue.id as i32);
        window.set_name(queue.name.as_str().into());
        window.set_at_once(queue.at_once as i32);
        window.set_most((queue.max_speed / 1000) as i32);
        window.set_least((queue.min_speed / 1000) as i32);
        window.set_timed_start(queue.start_at.is_some());
        window.set_timed_stop(queue.stop_at.is_some());
        window.set_start_at(text::clock(queue.start_at.unwrap_or(22 * 60)).into());
        window.set_stop_at(text::clock(queue.stop_at.unwrap_or(6 * 60)).into());
        window.set_days(ModelRc::new(VecModel::from(queue.days.to_vec())));
        window.set_error("".into());
    }

    fn read(&self, old: Queue) -> Result<Queue, &'static str> {
        let window = &self.window;
        let time = |on: bool, text: &str| if on { text::minutes(text).map(Some).ok_or("Please write times like 22:30.") } else { Ok(None) };
        let mut days = [false; 7];
        window.get_days().iter().zip(&mut days).for_each(|(from, to)| *to = from);
        let queue = Queue {
            name: window.get_name().trim().into(),
            at_once: window.get_at_once().max(1) as usize,
            max_speed: window.get_most().max(0) as u64 * 1000,
            min_speed: window.get_least().max(0) as u64 * 1000,
            start_at: time(window.get_timed_start(), &window.get_start_at())?,
            stop_at: time(window.get_timed_stop(), &window.get_stop_at())?,
            days,
            ..old
        };
        if queue.max_speed > 0 && queue.min_speed > queue.max_speed {
            return Err("The minimum speed is higher than the maximum speed.");
        }
        Ok(queue)
    }
}

impl Ui {
    /// Shows a queue; 0 means the first one.
    pub fn open_queues(&mut self, id: i64) {
        let Some(queue) = self.core.queue(if id == 0 { MAIN_QUEUE } else { id }) else { return };
        if self.queues.is_none() {
            let Ok(window) = QueueWindow::new() else { return };
            let (names, items) = (Rc::new(VecModel::default()), Rc::new(VecModel::default()));
            window.set_queues(ModelRc::from(names.clone()));
            window.set_items(ModelRc::from(items.clone()));
            let hide = || with(|ui| drop(close(ui.queues.take().map(|q| q.window))));
            window.on_cancel(hide);
            window.window().on_close_requested(move || {
                hide();
                CloseRequestResponse::HideWindow
            });
            window.on_choose(|id| with(move |ui| ui.open_queues(id as i64)));
            window.on_add(|| with(|ui| ui.new_queue()));
            window.on_switch(|| {
                with(|ui| {
                    if let Some(q) = &ui.queues {
                        ui.switch_queue(q.chosen);
                    }
                })
            });
            window.on_delete(|| {
                with(|ui| {
                    if let Some(q) = &ui.queues {
                        ui.core.remove_queue(q.chosen);
                        ui.open_queues(MAIN_QUEUE);
                    }
                })
            });
            window.on_edited(|| {
                with(|ui| {
                    let Some(q) = &ui.queues else { return };
                    let Some(old) = ui.core.queue(q.chosen) else { return };
                    match q.read(old) {
                        Ok(queue) => {
                            ui.core.set_queue(queue);
                            q.window.set_error("".into());
                        }
                        Err(e) => q.window.set_error(e.into()),
                    }
                })
            });
            window.on_move(|id, up| with(move |ui| ui.core.move_in_queue(id as i64, up)));
            window.on_take_out(|id| with(move |ui| ui.core.move_to_queue(&[id as i64], 0)));
            self.queues = Some(Queues { window, chosen: queue.id, names, items });
        }
        if let Some(open) = &mut self.queues {
            open.chosen = queue.id;
            open.fill(&queue);
            present!(open.window);
        }
        self.refresh();
    }

    pub fn new_queue(&mut self) {
        let id = self.core.add_queue("New queue", 2);
        self.open_queues(id);
    }

    pub fn switch_queue(&mut self, id: i64) {
        match self.core.queue(id) {
            Some(queue) if queue.running => self.core.stop_queue(id),
            Some(_) => self.core.start_queue(id),
            None => {}
        }
        self.refresh();
    }

    pub fn refresh_queues(&mut self, items: &[(Item, Option<Live>)]) {
        let Some(open) = &self.queues else { return };
        let queues = self.core.queues();
        let waits = |queue: i64| items.iter().filter(move |(i, _)| i.queue == queue && !matches!(i.phase, Phase::Done | Phase::Asking));
        update(&open.names, queues.iter().map(|q| Nav { id: q.id as i32, name: q.name.as_str().into(), running: q.running, count: waits(q.id).count() as i32 }).collect());
        open.window.set_running(queues.iter().any(|q| q.id == open.chosen && q.running));
        let mut rows: Vec<&(Item, Option<Live>)> = waits(open.chosen).collect();
        rows.sort_by_key(|(i, _)| i.place);
        let info = |item: &Item, live: Option<&Live>| match item.phase {
            Phase::Running => format!("{} · {}", list::percent(item), list::speed_text(live.map_or(0.0, |l| l.speed))),
            Phase::Queued => item.size.map(size).unwrap_or_default(),
            _ => list::status(item, live, None).chars().take(40).collect(),
        };
        update(&open.items, rows.iter().map(|(i, l)| Waiting { id: i.id as i32, name: i.name.as_str().into(), info: info(i, l.as_ref()).into() }).collect());
    }
}
