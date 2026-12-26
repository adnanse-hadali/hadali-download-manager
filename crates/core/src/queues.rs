//! Queues: which waiting download starts next, limits of a queue, start and stop by the clock.
use crate::balance::{Balance, Wish};
use crate::{Core, Event, MAIN_QUEUE, Phase, Queue, State, limiter};
use chrono::{Datelike, Local, Timelike};
use std::sync::Arc;
use std::time::Instant;

/// Does this queue run at that moment, if it follows its clock? None: it has no complete time span.
fn in_span(queue: &Queue, day: usize, minute: u16) -> Option<bool> {
    let (start, stop) = (queue.start_at?, queue.stop_at?);
    Some(if start <= stop {
        queue.days[day] && (start..stop).contains(&minute)
    } else {
        // Over midnight: the early hours belong to the day before.
        queue.days[day] && minute >= start || queue.days[(day + 6) % 7] && minute < stop
    })
}

impl Core {
    pub fn queues(&self) -> Vec<Queue> {
        self.state().queues.values().cloned().collect()
    }

    pub fn queue(&self, id: i64) -> Option<Queue> {
        self.state().queues.get(&id).cloned()
    }

    /// Returns the number of the new queue. A name that exists gets a number behind it.
    pub fn add_queue(&self, name: &str, at_once: usize) -> i64 {
        let mut state = self.state();
        let name = if name.trim().is_empty() { "New queue" } else { name.trim() };
        let taken = |n: &str| state.queues.values().any(|q| q.name == n);
        let name = std::iter::once(name.to_string()).chain((2..).map(|i| format!("{name} {i}"))).find(|n| !taken(n)).unwrap_or_default();
        let mut queue = Queue { name, at_once: at_once.max(1), ..Queue::default() };
        if state.store.put_queue(&mut queue).is_err() {
            return MAIN_QUEUE;
        }
        let id = queue.id;
        state.queue_limits.insert(id, limiter(0));
        state.queues.insert(id, queue);
        drop(state);
        self.emit(Event::Changed);
        id
    }

    /// Everything except `running` can be changed here.
    pub fn set_queue(self: &Arc<Self>, queue: Queue) {
        {
            let mut state = self.state();
            let Some(old) = state.queues.get(&queue.id) else { return };
            let mut queue = Queue { running: old.running, at_once: queue.at_once.max(1), ..queue };
            if queue.name.trim().is_empty() {
                queue.name = old.name.clone();
            }
            let _ = state.store.put_queue(&mut queue);
            if let Some(limit) = state.queue_limits.get(&queue.id) {
                limit.set(queue.max_speed);
            }
            state.queues.insert(queue.id, queue);
        }
        self.emit(Event::Changed);
        self.pump();
    }

    /// Its downloads go to the main queue, which itself cannot be removed.
    pub fn remove_queue(self: &Arc<Self>, id: i64) {
        if id == MAIN_QUEUE {
            return;
        }
        self.stop_queue(id);
        let ids: Vec<i64> = self.state().items.values().filter(|i| i.queue == id).map(|i| i.id).collect();
        self.move_to_queue(&ids, MAIN_QUEUE);
        {
            let mut state = self.state();
            let _ = state.store.remove_queue(id);
            state.queues.remove(&id);
            state.queue_limits.remove(&id);
            if state.settings.later_queue == id {
                state.settings.later_queue = MAIN_QUEUE;
                let settings = state.settings.clone();
                let _ = state.store.set_settings(&settings);
            }
        }
        self.emit(Event::Changed);
    }

    /// Puts downloads at the end of a queue; 0 takes them out of any queue.
    pub fn move_to_queue(self: &Arc<Self>, ids: &[i64], queue: i64) {
        {
            let mut state = self.state();
            if queue != 0 && !state.queues.contains_key(&queue) {
                return;
            }
            let mut place = state.items.values().map(|i| i.place).max().unwrap_or(0);
            for id in ids {
                let State { items, store, .. } = &mut *state;
                let Some(item) = items.get_mut(id) else { continue };
                if item.queue != queue {
                    place += 1;
                    (item.queue, item.place) = (queue, place);
                }
                match item.phase {
                    Phase::Paused | Phase::Failed if queue != 0 => {
                        item.phase = Phase::Queued;
                        item.error.clear();
                    }
                    Phase::Queued if queue == 0 => item.phase = Phase::Paused,
                    _ => {}
                }
                let _ = store.put(item);
                if let Some(run) = state.running.get(id) {
                    run.limits.set(self.limits_of(&state, queue, &run.own, &run.squeeze));
                }
            }
        }
        self.emit(Event::Changed);
        self.pump();
    }

    /// Changes the order inside the queue by one step.
    pub fn move_in_queue(&self, id: i64, up: bool) {
        {
            let mut state = self.state();
            let Some(item) = state.items.get(&id) else { return };
            let (queue, place) = (item.queue, item.place);
            let same = state.items.values().filter(|i| i.queue == queue && i.id != id && !matches!(i.phase, Phase::Done));
            let other = if up { same.filter(|i| i.place < place).max_by_key(|i| i.place) } else { same.filter(|i| i.place > place).min_by_key(|i| i.place) };
            let Some((other, theirs)) = other.map(|i| (i.id, i.place)) else { return };
            let State { items, store, .. } = &mut *state;
            for (id, place) in [(id, theirs), (other, place)] {
                if let Some(item) = items.get_mut(&id) {
                    item.place = place;
                    let _ = store.put(item);
                }
            }
        }
        self.emit(Event::Changed);
    }

    fn set_running(&self, id: i64, running: bool) {
        let mut state = self.state();
        let State { queues, store, .. } = &mut *state;
        if let Some(queue) = queues.get_mut(&id).filter(|q| q.running != running) {
            queue.running = running;
            let _ = store.put_queue(queue);
        }
    }

    /// Loads everything in the queue that is not finished, also what was stopped or failed.
    pub fn start_queue(self: &Arc<Self>, id: i64) {
        {
            let mut state = self.state();
            let State { items, store, .. } = &mut *state;
            for item in items.values_mut().filter(|i| i.queue == id && matches!(i.phase, Phase::Paused | Phase::Failed)) {
                item.phase = Phase::Queued;
                item.error.clear();
                let _ = store.put(item);
            }
        }
        self.set_running(id, true);
        self.pump();
        self.emit(Event::Changed);
    }

    /// The running ones stop too and wait for the next start of the queue.
    pub fn stop_queue(self: &Arc<Self>, id: i64) {
        self.set_running(id, false);
        let running: Vec<i64> = {
            let state = self.state();
            state.items.values().filter(|i| i.queue == id && i.phase == Phase::Running).map(|i| i.id).collect()
        };
        running.iter().for_each(|i| self.halt(*i, Phase::Queued));
        self.emit(Event::Changed);
    }

    /// Starts waiting downloads while there is room.
    pub(crate) fn pump(self: &Arc<Self>) {
        loop {
            let next = {
                let mut state = self.state();
                if state.closing {
                    return;
                }
                let busy = |i: &&crate::Item| i.phase == Phase::Running || state.running.contains_key(&i.id) && i.phase != Phase::Asking;
                // One that waits for YouTube does not hold up the others.
                let active = |i: &&crate::Item| busy(i) && !state.running.get(&i.id).is_some_and(|r| r.live.waiting);
                let videos = state.items.values().filter(active).filter(|i| i.is_video()).count();
                let rests = state.youtube_rests();
                let mut room: Vec<(i64, usize)> = state.queues.values().filter(|q| q.running).map(|q| (q.id, q.at_once)).collect();
                room.push((0, state.settings.files_at_once));
                for item in state.items.values().filter(active) {
                    room.iter_mut().filter(|(q, _)| *q == item.queue).for_each(|(_, n)| *n = n.saturating_sub(1));
                }
                let mut waiting: Vec<&crate::Item> = state.items.values().filter(|i| i.phase == Phase::Queued && !state.running.contains_key(&i.id)).collect();
                waiting.sort_by_key(|i| i.place);
                let fits = |i: &&&crate::Item| room.iter().any(|(q, n)| *q == i.queue && *n > 0) && (!i.is_video() || videos < state.settings.videos_at_once && !rests);
                let next = waiting.iter().find(fits).map(|i| i.id);
                // A queue without work ends, so that something added later waits for its start again.
                let ended: Vec<i64> =
                    room.iter().map(|(q, _)| *q).filter(|q| *q != 0 && !state.items.values().any(|i| i.queue == *q && (i.phase == Phase::Queued || busy(&i)))).collect();
                let State { queues, store, items, .. } = &mut *state;
                for id in ended {
                    if let Some(queue) = queues.get_mut(&id) {
                        queue.running = false;
                        let _ = store.put_queue(queue);
                    }
                }
                // Taken while nobody else can look, so that two never take the same.
                next.and_then(|id| items.get_mut(&id)).map(|item| {
                    item.phase = Phase::Running;
                    let _ = store.put(item);
                    item.clone()
                })
            };
            let Some(item) = next else { return };
            // Outside of queues it is one of many that were started together: no window for each.
            if item.queue != 0 {
                self.emit(Event::Started { id: item.id, by_queue: true });
            }
            self.launch(item);
            self.emit(Event::Changed);
        }
    }

    // ---- the clock ----

    /// The app was not running at the start time, but the time span is not over yet.
    pub(crate) fn catch_up_schedule(self: &Arc<Self>) {
        let now = Local::now();
        let (day, minute) = (now.weekday().num_days_from_monday() as usize, (now.hour() * 60 + now.minute()) as u16);
        for queue in self.queues().into_iter().filter(|q| !q.running && in_span(q, day, minute) == Some(true)) {
            self.start_queue(queue.id);
        }
    }

    pub(crate) fn mind_schedule(self: &Arc<Self>) {
        let now = Local::now();
        // Looked at every second, so each minute is met exactly in its first seconds.
        if now.second() > 1 {
            return;
        }
        let (day, minute) = (now.weekday().num_days_from_monday() as usize, (now.hour() * 60 + now.minute()) as u16);
        for queue in self.queues() {
            if !queue.running && queue.start_at == Some(minute) && queue.days[day] {
                self.start_queue(queue.id);
            } else if queue.running && queue.stop_at == Some(minute) {
                self.stop_queue(queue.id);
            }
        }
    }

    // ---- minimum speed ----

    pub(crate) fn serve_minimum(&self, balance: &mut Balance) {
        let state = self.state();
        let speed = |queue: i64| state.running.iter().filter(|(id, _)| state.items.get(id).is_some_and(|i| i.queue == queue)).map(|(_, r)| r.flow).sum::<f64>();
        let active = |queue: i64| state.running.keys().any(|id| state.items.get(id).is_some_and(|i| i.queue == queue && i.phase == Phase::Running));
        let wishing: Vec<&Queue> = state.queues.values().filter(|q| q.min_speed > 0 && active(q.id)).collect();
        let wishes: Vec<Wish> = wishing.iter().map(|q| Wish { speed: speed(q.id), min: q.min_speed as f64 }).collect();
        let others: Vec<&crate::Running> =
            state.running.iter().filter(|(id, _)| state.items.get(id).is_some_and(|i| wishing.iter().all(|q| q.id != i.queue))).map(|(_, r)| r).collect();
        let seen: Vec<(f64, u64)> = others.iter().map(|r| (r.flow, r.squeeze.get())).collect();
        for (run, limit) in others.iter().zip(balance.step(&wishes, &seen, Instant::now())) {
            run.squeeze.set(limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_knows_midnight_and_weekdays() {
        let mut days = [false; 7];
        days[4] = true; // Friday
        let night = Queue { start_at: Some(22 * 60), stop_at: Some(6 * 60), days, ..Queue::default() };
        for (day, minute, want) in [(4, 21 * 60 + 59, false), (4, 22 * 60, true), (5, 5 * 60, true), (5, 6 * 60, false), (4, 5 * 60, false), (5, 23 * 60, false)] {
            assert_eq!(in_span(&night, day, minute), Some(want), "day {day}, minute {minute}");
        }
        let noon = Queue { start_at: Some(600), stop_at: Some(720), ..Queue::default() };
        assert_eq!([599, 600, 719, 720].map(|m| in_span(&noon, 0, m)), [Some(false), Some(true), Some(true), Some(false)]);
        assert_eq!(in_span(&Queue { start_at: Some(600), ..Queue::default() }, 0, 700), None);
    }
}
