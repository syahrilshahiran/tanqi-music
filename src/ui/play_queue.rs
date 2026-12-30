//! The Play queue's order: repeat mode, the shuffle order, and which index follows which. Pure, so the
//! prefetch and the schedule cannot disagree about what is next.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

pub fn build_shuffle_order(length: usize, start: usize) -> Vec<usize> {
    let mut rest: Vec<usize> = (0..length).filter(|&i| i != start).collect();
    // Fisher-Yates, seeded from the clock (no rand dependency needed here).
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15)
        | 1;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for i in (1..rest.len()).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        rest.swap(i, j);
    }
    if start < length {
        let mut out = vec![start];
        out.extend(rest);
        out
    } else {
        rest
    }
}

/// Which queue index follows `index`, or None for "stop here". A pure
/// function of an already-decided order so the prefetch and the schedule
/// can't disagree about what's next.
pub fn resolve_next_index(index: usize, len: usize, order: Option<&Vec<usize>>, repeat: RepeatMode) -> Option<usize> {
    if repeat == RepeatMode::One || len == 0 {
        return None;
    }
    if let Some(order) = order {
        if order.len() == len {
            let pos = order.iter().position(|&i| i == index)?;
            if pos + 1 < order.len() {
                return Some(order[pos + 1]);
            }
            return if repeat == RepeatMode::All { Some(order[0]) } else { None };
        }
    }
    if index + 1 < len {
        return Some(index + 1);
    }
    if repeat == RepeatMode::All {
        Some(0)
    } else {
        None
    }
}

/// Which index comes before `index`, or None at the start.
pub fn resolve_previous_index(index: usize, len: usize, order: Option<&Vec<usize>>) -> Option<usize> {
    match order {
        Some(order) if order.len() == len => {
            let pos = order.iter().position(|&i| i == index)?;
            pos.checked_sub(1).map(|p| order[p])
        }
        _ => index.checked_sub(1),
    }
}

/// Where the entry at `index` ends up once the one at `from` has been moved to `to`.
pub fn index_after_move(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < index && index <= to {
        index - 1
    } else if to <= index && index < from {
        index + 1
    } else {
        index
    }
}

/// How many Tracks in a row may fail to load before playback gives up. Skipping past a few bad files is
/// helpful; racing through a whole queue whose drive is not mounted is not.
const MAX_FAILURES_IN_A_ROW: usize = 10;

/// Which index to try after the one at `index` failed to load, or None to stop. `failures` counts the loads
/// that failed in a row, this one included, so a queue of nothing but bad files ends even on repeat.
pub fn next_after_failure(index: usize, len: usize, order: Option<&Vec<usize>>, repeat: RepeatMode, failures: usize) -> Option<usize> {
    if failures >= len.min(MAX_FAILURES_IN_A_ROW) {
        return None;
    }
    resolve_next_index(index, len, order, repeat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_follows_the_queue_or_the_shuffle_order_and_stops_at_the_start() {
        assert_eq!(resolve_previous_index(2, 3, None), Some(1));
        assert_eq!(resolve_previous_index(0, 3, None), None);
        let order = vec![2, 0, 1];
        assert_eq!(resolve_previous_index(0, 3, Some(&order)), Some(2));
        assert_eq!(resolve_previous_index(2, 3, Some(&order)), None);
        // A stale order (queue edited since) is ignored.
        assert_eq!(resolve_previous_index(2, 4, Some(&order)), Some(1));
    }

    #[test]
    fn moving_an_entry_carries_every_index_along() {
        for from in 0..6 {
            for to in 0..6 {
                let mut list: Vec<usize> = (0..6).collect();
                let moved = list.remove(from);
                list.insert(to, moved);
                for i in 0..6 {
                    assert_eq!(list[index_after_move(i, from, to)], i, "{i} when {from} moves to {to}");
                }
            }
        }
    }

    #[test]
    fn a_track_that_fails_to_load_is_skipped() {
        assert_eq!(next_after_failure(0, 3, None, RepeatMode::Off, 1), Some(1));
        assert_eq!(next_after_failure(2, 3, Some(&vec![2, 0, 1]), RepeatMode::Off, 1), Some(0));
        // Nothing after it, or told to stay on it.
        assert_eq!(next_after_failure(2, 3, None, RepeatMode::Off, 1), None);
        assert_eq!(next_after_failure(0, 3, None, RepeatMode::One, 1), None);
    }

    #[test]
    fn skipping_gives_up_when_everything_fails() {
        let tries = |len: usize| {
            let (mut index, mut failures) = (0, 1);
            while let Some(next) = next_after_failure(index, len, None, RepeatMode::All, failures) {
                index = next;
                failures += 1;
            }
            failures
        };
        assert_eq!(tries(1), 1);
        assert_eq!(tries(3), 3, "each once, though repeat is on");
        assert_eq!(tries(5000), MAX_FAILURES_IN_A_ROW);
    }

    #[test]
    fn shuffle_is_a_permutation_starting_at_the_current_track() {
        let order = build_shuffle_order(20, 7);
        assert_eq!(order[0], 7);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, (0..20).collect::<Vec<_>>());
    }

    #[test]
    fn next_follows_the_queue_and_stops_or_wraps_at_the_end() {
        assert_eq!(resolve_next_index(0, 3, None, RepeatMode::Off), Some(1));
        assert_eq!(resolve_next_index(2, 3, None, RepeatMode::Off), None);
        assert_eq!(resolve_next_index(2, 3, None, RepeatMode::All), Some(0));
        assert_eq!(resolve_next_index(0, 3, None, RepeatMode::One), None);
        assert_eq!(resolve_next_index(0, 0, None, RepeatMode::All), None);
    }

    #[test]
    fn next_follows_the_shuffle_order_when_it_matches_the_queue() {
        let order = vec![2, 0, 1];
        assert_eq!(resolve_next_index(2, 3, Some(&order), RepeatMode::Off), Some(0));
        assert_eq!(resolve_next_index(1, 3, Some(&order), RepeatMode::Off), None);
        assert_eq!(resolve_next_index(1, 3, Some(&order), RepeatMode::All), Some(2));
        // A stale order (queue edited since) is ignored.
        assert_eq!(resolve_next_index(0, 4, Some(&order), RepeatMode::Off), Some(1));
    }
}
