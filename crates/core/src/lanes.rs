//! Shares one video between several players: each works on another missing part, and who is done takes half of the largest one.

/// A part shorter than this (seconds) is not split any more: opening a second player there costs more than it gains.
const SPLIT: f64 = 24.0;
/// A player reports its position a little before or after what we have already sorted in.
const BLUR: f64 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Part {
    from: f64,
    to: f64,
    /// Which player works here.
    lane: Option<usize>,
}

/// `at`: how far each player has got (or where it was sent).
fn parts(holes: &[(f64, f64)], at: &[f64]) -> Vec<Part> {
    let mut cuts = at.to_vec();
    cuts.sort_by(f64::total_cmp);
    let mut parts = Vec::new();
    for &(mut from, to) in holes {
        // A player in the middle of a hole was just sent there and has not delivered yet. What lies before it is somebody else's.
        for &cut in &cuts {
            if cut > from + BLUR && cut < to {
                parts.push(Part { from, to: cut, lane: None });
                from = cut;
            }
        }
        parts.push(Part { from, to, lane: None });
    }
    for (lane, &at_lane) in at.iter().enumerate() {
        let Some(part) = parts.iter_mut().find(|p| p.to > at_lane + 0.5 && p.from < at_lane + BLUR) else { continue };
        // Two players at the same part: the one that is further ahead keeps it.
        if part.lane.is_none_or(|other| at[other] < at_lane) {
            part.lane = Some(lane);
        }
    }
    parts
}

/// Players that have nothing to do where they are.
pub fn free(holes: &[(f64, f64)], at: &[f64]) -> Vec<usize> {
    let parts = parts(holes, at);
    (0..at.len()).filter(|lane| !parts.iter().any(|p| p.lane == Some(*lane))).collect()
}

/// The best place for one more player, if one is worth it.
pub fn next(holes: &[(f64, f64)], at: &[f64]) -> Option<f64> {
    let place = |p: &Part| match p.lane {
        None => Some((p.to - p.from, p.from)),
        Some(lane) => {
            let from = p.from.max(at[lane]);
            let half = (p.to - from) / 2.0;
            (half >= SPLIT).then_some((half, from + half))
        }
    };
    parts(holes, at).iter().filter_map(place).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, at)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_video_is_shared() {
        let all = [(0.0, 800.0)];
        assert_eq!(next(&all, &[]), Some(0.0));
        assert_eq!(next(&all, &[0.0]), Some(400.0));
        assert_eq!(next(&all, &[0.0, 400.0]), Some(600.0));
        assert!(free(&all, &[0.0, 400.0, 600.0]).is_empty());
        // The first one has reached the second one's part and now helps where most is left.
        let later = [(550.0, 600.0), (640.0, 800.0)];
        assert_eq!(free(&later, &[400.0, 550.0, 640.0]), [0]);
        assert_eq!(next(&later, &[550.0, 640.0]), Some(720.0));
    }

    #[test]
    fn small_rests_are_not_split_but_never_forgotten() {
        assert_eq!(next(&[(90.0, 120.0)], &[90.0]), None);
        assert_eq!(next(&[(0.0, 40.0)], &[0.0]), None, "a short clip needs one player");
        // A single missing piece behind the player.
        assert_eq!(next(&[(50.0, 55.0), (100.0, 130.0)], &[101.0]), Some(50.0));
        assert_eq!(free(&[(50.0, 55.0)], &[130.0]), [0]);
    }

    #[test]
    fn a_position_slightly_off_still_counts() {
        assert!(free(&[(100.0, 300.0)], &[104.0]).is_empty());
        assert!(free(&[(100.0, 300.0)], &[95.0]).is_empty());
        assert_eq!(next(&[(100.0, 300.0)], &[104.0]), Some(202.0));
        assert_eq!(free(&[(100.0, 300.0)], &[104.0, 60.0]), [1]);
        assert!(free(&[], &[10.0, 20.0]).len() == 2);
    }

    /// Plays the whole thing: every second must be loaded, and nothing twice by much.
    #[test]
    fn players_finish_together() {
        for players in 1..=4 {
            let mut have = vec![false; 900];
            let mut at: Vec<f64> = vec![0.0];
            let (mut rounds, mut twice) = (0, 0);
            let holes = |have: &[bool]| {
                let mut h: Vec<(f64, f64)> = vec![];
                for (i, _) in have.iter().enumerate().filter(|(_, x)| !**x) {
                    match h.last_mut() {
                        Some(l) if l.1 == i as f64 => l.1 += 1.0,
                        _ => h.push((i as f64, i as f64 + 1.0)),
                    }
                }
                h
            };
            while have.iter().any(|x| !x) {
                rounds += 1;
                assert!(rounds < 2000, "{players} players never finish: {:?} {at:?}", holes(&have));
                for (n, a) in at.iter_mut().enumerate() {
                    for _ in 0..(3 + n) {
                        let i = *a as usize;
                        if i < 900 {
                            twice += have[i] as i32;
                            have[i] = true;
                            *a += 1.0;
                        }
                    }
                }
                let h = holes(&have);
                // As in video.rs: one per round, and who has nothing to do is closed.
                if let Some(lane) = free(&h, &at).first().copied() {
                    let mut others = at.clone();
                    others.remove(lane);
                    match next(&h, &others) {
                        Some(place) => at[lane] = place.floor(),
                        None => _ = at.remove(lane),
                    }
                    continue;
                }
                if at.len() < players
                    && let Some(place) = next(&h, &at)
                {
                    at.push(place.floor());
                }
            }
            assert!(twice < 60, "{players}: {twice} seconds loaded twice");
            let best = 900 / (0..players).map(|n| 3 + n).sum::<usize>();
            assert!(rounds < best * 13 / 10 + 12, "{players} players need {rounds} rounds instead of {best}");
        }
    }
}
