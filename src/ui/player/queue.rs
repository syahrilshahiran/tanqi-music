//! The Play queue: what comes next or before (following shuffle and repeat), the prefetch of the next
//! Track, and the edits (add, remove, move, clear, shuffle, repeat). The order rules themselves are pure and
//! live in `play_queue`.

use super::*;

impl Player {
    pub fn has_next(&self) -> bool {
        let Some(idx) = (self.current_index)() else { return false };
        let repeat = (self.repeat)();
        repeat == RepeatMode::One
            || resolve_next_index(idx, self.queue.read().len(), self.shuffle_order_if_on().as_ref(), repeat).is_some()
    }

    /// Previous always has something to do while a Track is up: on the first one it restarts it.
    pub fn has_previous(&self) -> bool {
        (self.current_index)().is_some()
    }

    pub(super) fn shuffle_order_if_on(&self) -> Option<Vec<usize>> {
        if (self.shuffle)() {
            (self.shuffle_order)()
        } else {
            None
        }
    }

    /// Has the engine open the track after `index` ahead of time. A failure
    /// just means that transition isn't gapless.
    pub(super) fn schedule_prefetch(&self, index: usize) {
        let mut this = *self;
        let queue = this.queue.peek();
        let next_idx = resolve_next_index(index, queue.len(), this.shuffle_order_if_on_peek().as_ref(), *this.repeat.peek());
        let token = *this.next_token.peek() + 1;
        this.next_token.set(token);
        let Some(ni) = next_idx else {
            this.next_info.set(None);
            cmd("setNext", json!(null));
            return;
        };
        let Some(track) = queue.get(ni).cloned() else { return };
        drop(queue);
        let existing = this.next_info.peek().clone();
        if let Some(existing) = existing {
            if existing.id == track.id {
                this.next_info.set(Some(NextInfo { index: ni, ..existing }));
                self.refresh_next();
                return;
            }
        }
        this.next_info.set(None);
        let with_analysis = self.audio_analysis_on();
        spawn(async move {
            let Ok((url, analysis)) = Self::resolve_source(&track, with_analysis).await else { return };
            if token != *this.next_token.peek() {
                return;
            }
            let (norm, eq) = (norm_db(&analysis), this.next_eq(&analysis));
            this.next_info.set(Some(NextInfo { index: ni, id: track.id.clone(), analysis }));
            cmd("setNext", json!({"key": track.id, "url": url, "normDb": norm, "eq": eq}));
        });
    }

    /// Tells the engine the level and EQ of the next Track again; it keeps the audio it has for it.
    pub(super) fn refresh_next(&self) {
        let Some(info) = self.next_info.peek().clone() else { return };
        cmd("setNext", json!({"key": info.id, "url": "", "normDb": norm_db(&info.analysis), "eq": self.next_eq(&info.analysis)}));
    }

    /// The EQ a Track will start with; null when the user set the sliders, which then stay as they are.
    fn next_eq(&self, analysis: &Option<AudioAnalysis>) -> Value {
        if *self.user_touched_eq.peek() {
            return Value::Null;
        }
        let (bands, preamp) = self.suggested_for(analysis);
        json!({"bands": bands.iter().map(|b| json!({"freq": b.freq, "gain": b.gain, "q": b.q})).collect::<Vec<_>>(), "preampDb": preamp})
    }

    pub(super) fn shuffle_order_if_on_peek(&self) -> Option<Vec<usize>> {
        if *self.shuffle.peek() {
            self.shuffle_order.peek().clone()
        } else {
            None
        }
    }

    /// Lets go of the prefetched track, here and in the engine. Both have to: `schedule_prefetch` takes a track
    /// still in `next_info` to be one the engine holds, and doesn't send its address again.
    pub(super) fn reset_prefetch(&self) {
        let mut this = *self;
        let t = *this.next_token.peek() + 1;
        this.next_token.set(t);
        this.next_info.set(None);
        cmd("setNext", json!(null));
    }

    // ---- queue editing ----

    /// Swaps in an edited queue and re-derives what depends on queue
    /// positions: the shuffle order (rebuilt, with `after_current` placed
    /// right behind the playing track) and the gapless lookahead.
    pub(super) fn queue_edited(&self, queue: Vec<TrackSummary>, index: Option<usize>, after_current: Option<usize>) {
        let order = self.shuffle_order.peek().is_some().then(|| {
            let mut order = build_shuffle_order(queue.len(), index.unwrap_or(0));
            if let (Some(ac), Some(cur)) = (after_current, index) {
                order.retain(|&i| i != ac);
                let at = order.iter().position(|&i| i == cur).map_or(0, |p| p + 1);
                order.insert(at, ac);
            }
            order
        });
        self.set_queue(queue, index, order);
    }

    /// Swaps in an edited queue with its shuffle order, and fetches whatever is next now.
    fn set_queue(&self, queue: Vec<TrackSummary>, index: Option<usize>, order: Option<Vec<usize>>) {
        let mut this = *self;
        this.cleared.set(None);
        this.shuffle_order.set(order);
        this.queue.set(queue);
        this.current_index.set(index);
        self.reset_prefetch();
        if let Some(i) = index {
            self.schedule_prefetch(i);
        }
    }

    /// Plays `track` right after the current one. With nothing queued it
    /// just starts playing.
    pub fn play_after_current(&self, track: TrackSummary) {
        let Some(idx) = *self.current_index.peek() else {
            self.play_track(track, None);
            return;
        };
        let mut queue = self.queue.peek().clone();
        queue.insert(idx + 1, track);
        self.queue_edited(queue, Some(idx), Some(idx + 1));
    }

    /// Adds `track` to the end of the queue.
    pub fn enqueue(&self, track: TrackSummary) {
        let Some(idx) = *self.current_index.peek() else {
            self.play_track(track, None);
            return;
        };
        let mut queue = self.queue.peek().clone();
        queue.push(track);
        self.queue_edited(queue, Some(idx), None);
    }

    /// Drops the entry at `index` (never the one playing).
    pub fn remove_from_queue(&self, index: usize) {
        let Some(cur) = *self.current_index.peek() else { return };
        let mut queue = self.queue.peek().clone();
        if index == cur || index >= queue.len() {
            return;
        }
        queue.remove(index);
        self.queue_edited(queue, Some(if index < cur { cur - 1 } else { cur }), None);
    }

    /// Moves the entry at `from` to sit at `to`. The shuffle order keeps its songs in the same order: only
    /// their places in the list changed, so what has been played stays played.
    pub fn move_in_queue(&self, from: usize, to: usize) {
        let Some(cur) = *self.current_index.peek() else { return };
        let mut queue = self.queue.peek().clone();
        if from == to || from >= queue.len() || to >= queue.len() {
            return;
        }
        let track = queue.remove(from);
        queue.insert(to, track);
        let order = self.shuffle_order.peek().as_ref().map(|o| o.iter().map(|&i| index_after_move(i, from, to)).collect());
        self.set_queue(queue, Some(index_after_move(cur, from, to)), order);
    }

    /// Keeps only the playing track. `undo_clear` brings the rest back, until the queue is changed again.
    pub fn clear_queue(&self) {
        let mut this = *self;
        let (Some(track), Some(index)) = (self.current_track(), *self.current_index.peek()) else { return };
        let queue = self.queue.peek().clone();
        if queue.len() < 2 {
            return;
        }
        let before = ClearedQueue { queue, index, order: self.shuffle_order.peek().clone() };
        self.queue_edited(vec![track], Some(0), None);
        this.cleared.set(Some(before));
    }

    /// How many songs `undo_clear` would bring back, if there is anything to undo.
    pub fn cleared_count(&self) -> Option<usize> {
        self.cleared.read().as_ref().map(|c| c.queue.len() - 1)
    }

    /// Puts back what `clear_queue` took out, around the song that is playing.
    pub fn undo_clear(&self) {
        let Some(before) = self.cleared.peek().clone() else { return };
        // Shuffle may have been switched since: off needs no order, on needs one.
        let order = (*self.shuffle.peek()).then(|| before.order.unwrap_or_else(|| build_shuffle_order(before.queue.len(), before.index)));
        self.set_queue(before.queue, Some(before.index), order);
    }

    /// Jumps to the entry at `index`.
    pub fn play_index(&self, index: usize) {
        let mut this = *self;
        let Some(track) = this.queue.peek().get(index).cloned() else { return };
        self.reset_prefetch();
        this.current_index.set(Some(index));
        self.load_and_play(track, index);
    }

    pub fn toggle_shuffle(&self) {
        let mut this = *self;
        let next = !*this.shuffle.peek();
        this.shuffle.set(next);
        this.shuffle_order.set(if next {
            Some(build_shuffle_order(this.queue.peek().len(), this.current_index.peek().unwrap_or(0)))
        } else {
            None
        });
        // Whatever was prefetched was chosen under the old order.
        self.reset_prefetch();
        let cur = *this.current_index.peek();
        if let Some(i) = cur {
            self.schedule_prefetch(i);
        }
    }

    pub fn cycle_repeat(&self) {
        let mut this = *self;
        let next = match *this.repeat.peek() {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        this.repeat.set(next);
        self.reset_prefetch();
        if next != RepeatMode::One {
            let cur = *this.current_index.peek();
            if let Some(i) = cur {
                self.schedule_prefetch(i);
            }
        }
    }
}
