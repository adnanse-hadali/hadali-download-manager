//! Which connection fetches which bytes. No network here, so it can be tested on its own.
use serde::{Deserialize, Serialize};

/// Below this size a piece is not split again; a free connection races it instead.
pub const MIN_SPLIT: u64 = 256 * 1024;

/// Bytes `start..end`; everything before `pos` is on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub start: u64,
    pub pos: u64,
    pub end: u64,
}

impl Piece {
    pub fn left(&self) -> u64 {
        self.end.saturating_sub(self.pos)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Always halve the piece that would finish last. Best for ordinary files.
    Halving,
    /// Fixed blocks in file order, split only at the end. Used for video servers.
    Blocks(u64),
}

#[derive(Clone, Copy, Debug, Default)]
struct Hold {
    owner: Option<usize>,
    racer: Option<usize>,
    /// Bytes per second of the owner, 0 while unknown.
    speed: f64,
}

#[derive(Debug)]
pub struct Plan {
    pieces: Vec<Piece>,
    holds: Vec<Hold>,
    in_order: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Fetch piece `index`, starting at `from`.
    Fetch { index: usize, from: u64 },
    /// Nothing useful to do right now.
    Wait,
    /// Every byte is on disk.
    Done,
}

impl Plan {
    pub fn new(total: u64, mode: Mode) -> Self {
        let mut pieces = Vec::new();
        match mode {
            Mode::Halving => pieces.push(Piece { start: 0, pos: 0, end: total }),
            Mode::Blocks(size) => {
                let size = size.max(MIN_SPLIT);
                let mut at = 0;
                while at < total {
                    let end = (at + size).min(total);
                    pieces.push(Piece { start: at, pos: at, end });
                    at = end;
                }
            }
        }
        Self::from_pieces(pieces, mode)
    }

    pub fn from_pieces(pieces: Vec<Piece>, mode: Mode) -> Self {
        let holds = vec![Hold::default(); pieces.len()];
        Self { pieces, holds, in_order: matches!(mode, Mode::Blocks(_)) }
    }

    /// True if the pieces cover `0..total` exactly once. A damaged saved state must never be trusted.
    pub fn is_sound(pieces: &[Piece], total: u64) -> bool {
        let mut sorted: Vec<_> = pieces.to_vec();
        sorted.sort_by_key(|p| p.start);
        let mut at = 0;
        for p in &sorted {
            if p.start != at || p.pos < p.start || p.pos > p.end || p.end < p.start {
                return false;
            }
            at = p.end;
        }
        at == total
    }

    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    pub fn piece(&self, index: usize) -> Piece {
        self.pieces[index]
    }

    pub fn done_bytes(&self) -> u64 {
        self.pieces.iter().map(|p| p.pos - p.start).sum()
    }

    pub fn finished(&self) -> bool {
        self.pieces.iter().all(|p| p.left() == 0)
    }

    pub fn active(&self) -> usize {
        self.holds.iter().map(|h| h.owner.is_some() as usize + h.racer.is_some() as usize).sum()
    }

    /// Pieces that a connection is working on right now.
    pub fn is_active(&self, index: usize) -> bool {
        self.holds[index].owner.is_some() || self.holds[index].racer.is_some()
    }

    fn seconds_left(&self, index: usize, usual: f64) -> f64 {
        let speed = if self.holds[index].speed > 0.0 { self.holds[index].speed } else { usual };
        self.pieces[index].left() as f64 / speed.max(1.0)
    }

    fn usual_speed(&self) -> f64 {
        let mut known: Vec<f64> = self.holds.iter().filter(|h| h.owner.is_some() && h.speed > 0.0).map(|h| h.speed).collect();
        if known.is_empty() {
            return 1.0;
        }
        known.sort_by(f64::total_cmp);
        known[known.len() / 2]
    }

    /// Gives worker `who` its next job.
    pub fn next(&mut self, who: usize) -> Next {
        if self.finished() {
            return Next::Done;
        }
        let free = self.pieces.iter().enumerate().filter(|(i, p)| p.left() > 0 && !self.is_active(*i));
        let pick = if self.in_order { free.min_by_key(|(_, p)| p.start) } else { free.max_by_key(|(_, p)| p.left()) };
        if let Some((index, piece)) = pick {
            let from = piece.pos;
            self.holds[index] = Hold { owner: Some(who), ..Hold::default() };
            return Next::Fetch { index, from };
        }
        // Everything is taken: help the piece that would finish last.
        let usual = self.usual_speed();
        let busy = |s: &Self, i: usize| s.holds[i].owner.is_some() && s.pieces[i].left() > 0;
        let last = |a: &usize, b: &usize| self.seconds_left(*a, usual).total_cmp(&self.seconds_left(*b, usual));
        let split = (0..self.pieces.len()).filter(|&i| busy(self, i) && self.holds[i].racer.is_none() && self.pieces[i].left() >= 2 * MIN_SPLIT).max_by(last);
        if let Some(index) = split {
            let piece = self.pieces[index];
            let own = if self.holds[index].speed > 0.0 { self.holds[index].speed } else { usual };
            // A slow connection keeps only the share it can finish at the same moment as the new one.
            let share = (own / (own + usual)).clamp(0.02, 0.5);
            let keep = ((piece.left() as f64 * share) as u64).clamp(MIN_SPLIT / 2, piece.left() - MIN_SPLIT);
            let middle = piece.pos + keep;
            self.pieces[index].end = middle;
            self.pieces.push(Piece { start: middle, pos: middle, end: piece.end });
            self.holds.push(Hold { owner: Some(who), ..Hold::default() });
            return Next::Fetch { index: self.pieces.len() - 1, from: middle };
        }
        let race = (0..self.pieces.len())
            .filter(|&i| busy(self, i) && self.holds[i].racer.is_none() && self.holds[i].owner != Some(who) && self.seconds_left(i, usual) > 0.3)
            .max_by(last);
        if let Some(index) = race {
            self.holds[index].racer = Some(who);
            return Next::Fetch { index, from: self.pieces[index].pos };
        }
        Next::Wait
    }

    /// Gives worker `who` the piece whose next byte is `from`.
    pub fn take_at(&mut self, who: usize, from: u64) -> usize {
        let index = self.pieces.iter().position(|p| p.pos == from && p.left() > 0).unwrap_or(0);
        if let Some(hold) = self.holds.get_mut(index) {
            *hold = Hold { owner: Some(who), ..Hold::default() };
        }
        index
    }

    /// For servers without ranges: a broken download begins again.
    pub fn restart(&mut self, index: usize) {
        self.pieces[index].pos = self.pieces[index].start;
    }

    /// Bytes up to `to` of piece `index` are on disk. Two racing connections write the same bytes, so the furthest one counts.
    pub fn advance(&mut self, index: usize, to: u64) {
        let piece = &mut self.pieces[index];
        piece.pos = piece.pos.max(to.min(piece.end));
    }

    pub fn set_speed(&mut self, index: usize, who: usize, speed: f64) {
        if self.holds[index].owner == Some(who) {
            self.holds[index].speed = speed;
        }
    }

    pub fn release(&mut self, index: usize, who: usize) {
        let hold = &mut self.holds[index];
        if hold.racer == Some(who) {
            hold.racer = None;
        }
        if hold.owner == Some(who) {
            hold.owner = hold.racer.take();
            hold.speed = 0.0;
        }
    }

    /// True if this connection is so much slower than the others that a fresh one is worth trying.
    pub fn is_laggard(&self, index: usize, who: usize) -> bool {
        let hold = self.holds[index];
        let others = self.holds.iter().filter(|h| h.owner.is_some() && h.speed > 0.0).count();
        hold.owner == Some(who) && hold.speed > 0.0 && others >= 3 && hold.speed < self.usual_speed() / 5.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn halving_covers_the_file_exactly() {
        let mut plan = Plan::new(100 * MB, Mode::Halving);
        for who in 0..16 {
            assert!(matches!(plan.next(who), Next::Fetch { .. }));
        }
        assert_eq!(plan.active(), 16);
        assert!(Plan::is_sound(plan.pieces(), 100 * MB));
    }

    #[test]
    fn blocks_go_out_in_file_order() {
        let mut plan = Plan::new(23 * MB, Mode::Blocks(5 * MB));
        for who in 0..5 {
            assert_eq!(plan.next(who), Next::Fetch { index: who, from: who as u64 * 5 * MB });
        }
        assert!(matches!(plan.next(5), Next::Fetch { index: 5, .. }), "splits once no block is left");
        assert!(Plan::is_sound(plan.pieces(), 23 * MB));
    }

    #[test]
    fn slow_connection_keeps_a_small_share() {
        let mut plan = Plan::new(80 * MB, Mode::Halving);
        for who in 0..4 {
            plan.next(who);
        }
        for i in 0..4 {
            plan.set_speed(i, i, if i == 0 { 10_000.0 } else { 2_000_000.0 });
        }
        let before = plan.piece(0).left();
        plan.next(4);
        assert!(plan.piece(0).left() < before / 20, "kept {} of {before}", plan.piece(0).left());
        assert!(plan.is_laggard(0, 0));
        assert!(Plan::is_sound(plan.pieces(), 80 * MB));
    }

    #[test]
    fn small_rest_is_raced_and_counted_once() {
        let mut plan = Plan::new(200 * 1024, Mode::Halving);
        assert_eq!(plan.next(0), Next::Fetch { index: 0, from: 0 });
        plan.set_speed(0, 0, 1000.0);
        assert_eq!(plan.next(1), Next::Fetch { index: 0, from: 0 });
        assert_eq!(plan.next(2), Next::Wait);
        plan.advance(0, 100 * 1024);
        plan.advance(0, 50 * 1024);
        assert_eq!(plan.done_bytes(), 100 * 1024);
        plan.release(0, 0);
        assert_eq!(plan.active(), 1, "the racer carries on");
        plan.advance(0, u64::MAX);
        assert_eq!(plan.next(3), Next::Done);
    }

    #[test]
    fn damaged_state_is_noticed() {
        let p = |start, pos, end| Piece { start, pos, end };
        assert!(Plan::is_sound(&[p(5, 5, 9), p(0, 3, 5)], 9));
        assert!(!Plan::is_sound(&[p(0, 3, 5), p(6, 6, 9)], 9), "gap");
        assert!(!Plan::is_sound(&[p(0, 3, 5), p(4, 6, 9)], 9), "overlap");
        assert!(!Plan::is_sound(&[p(0, 7, 5), p(5, 6, 9)], 9), "past the end");
        assert!(!Plan::is_sound(&[p(0, 0, 5)], 9), "too short");
    }
}
