//! Player state: queue, shuffle/repeat, EQ, volume. The Web Audio graph and
//! gapless scheduling live in `assets/engine.js`; this side decides *what*
//! plays and tells the engine.

use super::api;
use super::suggestion::Suggested;
use super::util::file_url;
use app_lib::mpris::{MprisCommand, NowPlaying};
use app_lib::models::{AudioAnalysis, HeadphoneProfile, TrackSummary};
use dioxus::prelude::*;
use serde_json::{json, Value};

pub use super::correction::{parse_parametric_eq, CorrectionProfile};
mod eq;
mod media_session;
mod queue;
mod session;

pub use media_session::use_mpris;
use media_session::push_now_playing;
use super::engine::{cmd, volume_gain, waveform_from};
pub use super::play_queue::RepeatMode;
use super::play_queue::{build_shuffle_order, index_after_move, next_after_failure, resolve_next_index, resolve_previous_index};

/// Starting-point frequencies for a never-analyzed track.
pub const EQ_FREQUENCIES: [f32; 10] = [31.0, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
const DEFAULT_EQ_Q: f32 = 1.4;

/// Loudness normalization for an analysis with no measured LUFS (made before it existed): how far its
/// `overall_db` may be pulled toward `TARGET_LEVEL_DBFS`, and the target itself (gated RMS dBFS).
const MAX_NORMALIZATION_DB: f32 = 8.0;
const TARGET_LEVEL_DBFS: f32 = -14.0;

/// Further into a Track than this, Previous restarts it instead of leaving it.
const RESTART_AFTER_SECONDS: f64 = 3.0;
/// A second click on the same row within this time is the other half of a double-click.
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(500);

const VOLUME_STORAGE_KEY: &str = "tanqi-volume";

/// One live tone-EQ band; both `freq` and the band count are freely
/// user-adjustable.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LiveEqBand {
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

fn default_eq_bands() -> Vec<LiveEqBand> {
    EQ_FREQUENCIES.iter().map(|&freq| LiveEqBand { freq, gain: 0.0, q: DEFAULT_EQ_Q }).collect()
}

/// A track's Suggested EQ at the chosen strength: the live bands and the preamp that goes with them.
fn suggested_from(a: &AudioAnalysis, strength: f32) -> (Vec<LiveEqBand>, f32) {
    let s = Suggested::of(a, strength);
    (s.triples().map(|(freq, gain, q)| LiveEqBand { freq, gain, q }).collect(), s.preamp)
}

fn norm_db(analysis: &Option<AudioAnalysis>) -> Option<f32> {
    analysis.as_ref().map(|a| match a.loudness_lufs {
        // Measured to BS.1770: toward the target LUFS, boosts held back by the track's true peak.
        Some(lufs) => app_lib::audio::normalisation_gain_db(lufs, a.true_peak_db),
        // An analysis from before loudness was measured: the old gated-RMS estimate.
        None => (TARGET_LEVEL_DBFS - a.overall_db).clamp(-MAX_NORMALIZATION_DB, MAX_NORMALIZATION_DB),
    })
}

/// Where seeking `by` seconds from `position` lands. Forward it stops a second short of the end, so the
/// key itself never skips to the next Track (the last second then plays out as usual); None when there is nowhere to go.
fn seek_target(position: f64, by: f64, duration: f64) -> Option<f64> {
    let to = (position + by).clamp(0.0, (duration - 1.0).max(0.0));
    (duration > 0.0 && (by < 0.0 || to > position)).then_some(to)
}

#[derive(Clone, PartialEq)]
struct PendingLoad {
    token: u64,
    index: usize,
    analysis: Option<AudioAnalysis>,
    /// Where in the Track to start (non-zero when picking up a restored session).
    offset: f64,
}

#[derive(Clone, PartialEq)]
struct ClearedQueue {
    queue: Vec<TrackSummary>,
    index: usize,
    order: Option<Vec<usize>>,
}

#[derive(Clone, PartialEq)]
struct NextInfo {
    index: usize,
    id: String,
    analysis: Option<AudioAnalysis>,
}

#[derive(Clone, Copy)]
pub struct Player {
    pub queue: Signal<Vec<TrackSummary>>,
    pub current_index: Signal<Option<usize>>,
    pub is_playing: Signal<bool>,
    pub loading: Signal<bool>,
    pub error: Signal<Option<String>>,
    /// Updated ~20x/s while playing; read it only where it's displayed.
    pub position: Signal<f64>,
    pub duration: Signal<f64>,
    /// Normalized 0-1 peaks across the whole track (empty while nothing's
    /// loaded).
    pub waveform: Signal<Vec<f32>>,
    pub eq_enabled: Signal<bool>,
    /// How much of a track's Suggested EQ is applied, 0.0-1.0 (the Suggested EQ strength setting).
    pub eq_strength: Signal<f32>,
    /// The current track's cached EQ analysis; None = not analyzed yet.
    pub analysis: Signal<Option<AudioAnalysis>>,
    pub eq_bands: Signal<Vec<LiveEqBand>>,
    pub eq_preamp: Signal<f32>,
    pub correction_profile: Signal<Option<CorrectionProfile>>,
    pub correction_enabled: Signal<bool>,
    /// Headphone corrections saved by name, and the one in use (None: no correction).
    pub headphones: Signal<Vec<HeadphoneProfile>>,
    pub active_headphone: Signal<Option<i64>>,
    pub shuffle: Signal<bool>,
    pub repeat: Signal<RepeatMode>,
    pub volume: Signal<f32>,
    pub muted: Signal<bool>,
    // internals
    shuffle_order: Signal<Option<Vec<usize>>>,
    /// The queue as it was before "Clear", while that can still be undone.
    cleared: Signal<Option<ClearedQueue>>,
    load_token: Signal<u64>,
    next_token: Signal<u64>,
    pub user_touched_eq: Signal<bool>,
    pending: Signal<Option<PendingLoad>>,
    /// Set after a restart restored the last session: the current Track is not loaded yet
    /// (nothing plays until the user presses play), and this is where in it to start.
    resume_at: Signal<Option<f64>>,
    next_info: Signal<Option<NextInfo>>,
    /// Loads that failed since a Track last started (see `load_failed`).
    failures: Signal<usize>,
    correction_structure: Signal<bool>,
    /// When the user last pressed play/pause (see the `time` event).
    last_toggle: Signal<Option<std::time::Instant>>,
    /// The row last clicked, and when (see `play_or_toggle`).
    last_row_click: Signal<Option<(String, std::time::Instant)>>,
    /// The app's shared settings, handed in by whoever provides the player.
    settings: Signal<app_lib::models::AppSettings>,
}

pub fn use_player_provider(settings: Signal<app_lib::models::AppSettings>) -> Player {
    let player = use_context_provider(|| Player {
        queue: Signal::new(vec![]),
        current_index: Signal::new(None),
        is_playing: Signal::new(false),
        loading: Signal::new(false),
        error: Signal::new(None),
        position: Signal::new(0.0),
        duration: Signal::new(0.0),
        waveform: Signal::new(vec![]),
        eq_enabled: Signal::new(true),
        eq_strength: Signal::new(app_lib::models::DEFAULT_EQ_STRENGTH_PERCENT as f32 / 100.0),
        analysis: Signal::new(None),
        eq_bands: Signal::new(default_eq_bands()),
        eq_preamp: Signal::new(0.0),
        correction_profile: Signal::new(None),
        correction_enabled: Signal::new(true),
        headphones: Signal::new(vec![]),
        active_headphone: Signal::new(None),
        shuffle: Signal::new(false),
        repeat: Signal::new(RepeatMode::Off),
        volume: Signal::new(1.0),
        muted: Signal::new(false),
        shuffle_order: Signal::new(None),
        cleared: Signal::new(None),
        load_token: Signal::new(0),
        next_token: Signal::new(0),
        user_touched_eq: Signal::new(false),
        pending: Signal::new(None),
        resume_at: Signal::new(None),
        next_info: Signal::new(None),
        failures: Signal::new(0),
        correction_structure: Signal::new(true),
        last_toggle: Signal::new(None),
        last_row_click: Signal::new(None),
        settings,
    });

    // Engine -> Rust events (time ticks, loaded, promoted, ended...).
    use_future(move || async move {
        let mut ev = document::eval(
            "tqEngine.setEmitter((e) => dioxus.send(e)); await new Promise(() => {});",
        );
        while let Ok(v) = ev.recv::<Value>().await {
            player.on_event(v);
        }
    });

    // An audio analysis finished while its song was already playing: the song was loaded without
    // one, so give the player the new result now (suggested EQ and loudness) instead of waiting for
    // the next time the song is started.
    let jobs = super::jobs::use_jobs();
    use_effect(move || {
        let finished = jobs
            .jobs
            .read()
            .iter()
            .filter(|j| matches!(j.kind, super::jobs::JobKind::Audio | super::jobs::JobKind::AudioTrack) && j.status == super::jobs::JobStatus::Done)
            .count();
        if finished == 0 {
            return;
        }
        let Some(track) = player.current_track() else { return };
        if player.analysis.peek().is_some() || !player.audio_analysis_on() {
            return;
        }
        spawn(async move {
            if let Ok(Some(a)) = api::get_audio_analysis(track.id.clone()).await {
                // Still the same song, and still without one?
                if player.current_track().map(|t| t.id) == Some(track.id) && player.analysis.peek().is_none() {
                    let mut p = player;
                    p.analysis.set(Some(a.clone()));
                    player.seed_eq_from(&Some(a));
                }
            }
        });
    });

    // The EQ button starts as it was left (on the first time); the strength is the one chosen in Settings.
    use_future(move || async move {
        player.restore_eq_enabled().await;
        if let Ok(settings) = api::get_settings().await {
            let mut p = player;
            p.eq_strength.set(settings.eq_strength_percent as f32 / 100.0);
        }
    });

    // Saved headphone corrections, and the one that was in use last time.
    use_future(move || async move {
        let (Ok(list), Ok(active)) = (api::list_headphone_profiles().await, api::get_active_headphone().await) else { return };
        let mut p = player;
        p.headphones.set(list);
        player.apply_headphone(active);
    });

    // Restore the stored volume once.
    use_future(move || async move {
        let mut ev = document::eval(&format!(
            "try {{ dioxus.send(localStorage.getItem('{VOLUME_STORAGE_KEY}')) }} catch (e) {{ dioxus.send(null) }}"
        ));
        if let Ok(Some(raw)) = ev.recv::<Option<String>>().await {
            if let Ok(v) = raw.parse::<f32>() {
                let mut vol = player.volume;
                vol.set(v.clamp(0.0, 1.0));
            }
        }
    });

    // Pick up where the last session left off, paused. Saving waits until this has
    // looked, or the empty queue of a fresh start would erase what it is about to read.
    let mut restored = use_signal(|| false);
    use_future(move || async move {
        player.restore_last().await;
        restored.set(true);
    });

    // Remember the Play queue whenever it or the current Track changes, and the
    // position in the Track every few seconds while playing.
    use_effect(move || {
        let _ = ((player.queue)(), (player.current_index)());
        if restored() {
            player.persist_queue();
        }
    });
    use_future(move || async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            if *player.is_playing.peek() {
                player.persist_position();
            }
        }
    });

    // Live-apply EQ (gain/freq/preamp/on-off, add/remove/reset) to the graph.
    use_effect(move || {
        let bands: Vec<Value> = (player.eq_bands)()
            .iter()
            .map(|b| json!({"freq": b.freq, "gain": b.gain, "q": b.q}))
            .collect();
        cmd("setEq", json!({"bands": bands, "preampDb": (player.eq_preamp)(), "enabled": (player.eq_enabled)()}));
    });

    // The next Track is already set up with an EQ of its own; keep that in step with the choices here.
    use_effect(move || {
        let _ = ((player.user_touched_eq)(), (player.eq_strength)());
        player.refresh_next();
    });

    // Volume / mute (setTargetAtTime in the engine avoids clicks), persisted.
    use_effect(move || {
        let (v, m) = ((player.volume)(), (player.muted)());
        cmd("setVolume", json!({"gain": volume_gain(v, m)}));
        document::eval(&format!("try {{ localStorage.setItem('{VOLUME_STORAGE_KEY}', '{v}') }} catch (e) {{}}"));
    });

    // Correction profile (imported headphone EQ).
    use_effect(move || {
        let enabled = (player.correction_enabled)();
        let profile = (player.correction_profile)();
        let structure = *player.correction_structure.peek();
        let js = profile.as_ref().map(|p| {
            json!({
                "preampDb": p.preamp_db,
                "bands": p.bands.iter().map(|b| json!({"type": b.kind.js(), "freq": b.freq, "gain": b.gain, "q": b.q})).collect::<Vec<_>>()
            })
        });
        cmd("setCorrection", json!({"profile": js, "enabled": enabled, "structure": structure}));
        let mut s = player.correction_structure;
        s.set(false);
    });

    player
}

pub fn use_player() -> Player {
    use_context::<Player>()
}

impl Player {
    // ---- derived state ----

    pub fn current_track(&self) -> Option<TrackSummary> {
        let idx = (self.current_index)()?;
        self.queue.read().get(idx).cloned()
    }

    pub fn get_position(&self) -> f64 {
        *self.position.peek()
    }

    // ---- events from the engine ----

    fn on_event(&self, v: Value) {
        let mut this = *self;
        match v["ev"].as_str().unwrap_or("") {
            "time" => {
                this.position.set(v["t"].as_f64().unwrap_or(0.0));
                // The engine is the truth about whether sound is coming out: if it is playing while the
                // button says paused (the two drifted apart), correct the button so it can be pressed to
                // stop. The grace period skips ticks that were already in flight when the user paused.
                let settled = this.last_toggle.peek().is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(800));
                if v["playing"].as_bool() == Some(true) && settled && !*this.is_playing.peek() && !*this.loading.peek() {
                    this.is_playing.set(true);
                }
            }
            // The spacebar (see the key handler in engine.js).
            "toggle" => {
                if !*this.loading.peek() {
                    this.toggle_play_pause();
                }
            }
            // The arrow keys (same place).
            "previous" => this.play_previous(),
            "next" => this.play_next(),
            "seekBy" => {
                let by = v["seconds"].as_f64().unwrap_or(0.0);
                if this.current_index.peek().is_some() && !*this.loading.peek() {
                    if let Some(to) = seek_target(this.get_position(), by, *this.duration.peek()) {
                        this.seek_to(to);
                    }
                }
            }
            "loaded" => {
                let token = v["token"].as_u64().unwrap_or(0);
                let Some(p) = this.pending.peek().clone() else { return };
                if p.token != token || token != *this.load_token.peek() {
                    return;
                }
                this.pending.set(None);
                let duration = v["duration"].as_f64().unwrap_or(0.0);
                let waveform = waveform_from(&v["waveform"]);
                this.start_track(p, duration, waveform);
            }
            "loadError" => {
                let token = v["token"].as_u64().unwrap_or(0);
                if token == *this.load_token.peek() {
                    this.load_failed(v["message"].as_str().unwrap_or("playback failed"));
                }
            }
            // Playing, but the rest of the file can't be read any more.
            "playError" => {
                this.is_playing.set(false);
                this.load_failed(v["message"].as_str().unwrap_or("playback failed"));
            }
            // The current Track's waveform and exact length, a moment after it started.
            "outline" => {
                this.duration.set(v["duration"].as_f64().unwrap_or(0.0));
                this.waveform.set(waveform_from(&v["waveform"]));
            }
            "promoted" => {
                let key = v["key"].as_str().unwrap_or("").to_string();
                let Some(next) = this.next_info.peek().clone() else { return };
                if next.id != key {
                    return;
                }
                this.next_info.set(None);
                this.error.set(None);
                this.failures.set(0);
                this.resume_at.set(None);
                this.duration.set(v["duration"].as_f64().unwrap_or(0.0));
                this.waveform.set(waveform_from(&v["waveform"]));
                this.analysis.set(next.analysis.clone());
                this.position.set(0.0);
                this.current_index.set(Some(next.index));
                this.is_playing.set(true);
                this.seed_eq_from(&next.analysis);
                this.schedule_prefetch(next.index);
            }
            "nextMiss" => {
                if let (Some(idx), q) = (*this.current_index.peek(), this.queue.peek().clone()) {
                    if let Some(t) = q.get(idx) {
                        this.load_and_play(t.clone(), idx);
                    }
                }
            }
            "ended" => {
                this.is_playing.set(false);
                let d = *this.duration.peek();
                this.position.set(d);
                this.play_next();
            }
            _ => {}
        }
    }

    // ---- loading ----

    /// Resolves the engine URL for a local-file track and fetches its cached
    /// analysis.
    async fn resolve_source(track: &TrackSummary, with_analysis: bool) -> Result<(String, Option<AudioAnalysis>), String> {
        let Some(path) = app_lib::local_ref::decode(&track.id) else {
            return Err("only local files can be played".to_string());
        };
        // With Audio analysis switched off a track plays as it is: no suggestion, no levelling.
        let analysis = if with_analysis { api::get_audio_analysis(track.id.clone()).await.ok().flatten() } else { None };
        Ok((file_url(path), analysis))
    }

    fn load_and_play(&self, track: TrackSummary, index: usize) {
        self.load_and_play_at(track, index, 0.0);
    }

    fn load_and_play_at(&self, track: TrackSummary, index: usize, offset: f64) {
        let mut this = *self;
        let token = *this.load_token.peek() + 1;
        this.load_token.set(token);
        this.resume_at.set(None);
        this.loading.set(true);
        this.error.set(None);
        this.position.set(offset);
        this.duration.set(0.0);
        this.waveform.set(vec![]);
        this.analysis.set(None);
        this.pending.set(None);
        // Clean up whatever the previous track downloaded.
        self.reset_prefetch();
        cmd("stop", json!({}));
        this.is_playing.set(false);

        let with_analysis = self.audio_analysis_on();
        spawn(async move {
            match Self::resolve_source(&track, with_analysis).await {
                Err(e) => {
                    if token == *this.load_token.peek() {
                        this.load_failed(&e);
                    }
                }
                Ok((url, analysis)) => {
                    if token != *this.load_token.peek() {
                        return;
                    }
                    this.pending.set(Some(PendingLoad { token, index, analysis, offset }));
                    cmd("load", json!({"token": token, "url": url}));
                }
            }
        });
    }

    /// The current Track couldn't be loaded (missing, corrupt, a format the webview can't decode): says so
    /// and moves on to the next one, so one bad file doesn't end the queue.
    fn load_failed(&self, message: &str) {
        let mut this = *self;
        this.loading.set(false);
        let failures = *this.failures.peek() + 1;
        let queue = this.queue.peek().clone();
        let index = *this.current_index.peek();
        let title = index.and_then(|i| queue.get(i)).map(|t| t.title.clone()).unwrap_or_default();
        let next = index.and_then(|i| {
            next_after_failure(i, queue.len(), self.shuffle_order_if_on_peek().as_ref(), *this.repeat.peek(), failures)
        });
        if let Some((ni, track)) = next.and_then(|ni| Some((ni, queue.get(ni)?.clone()))) {
            this.failures.set(failures);
            this.current_index.set(Some(ni));
            self.load_and_play(track, ni);
            // After the load, which clears the last error. It stays up while the next Track plays.
            this.error.set(Some(format!("Skipped \u{201c}{title}\u{201d}: {message}")));
        } else {
            this.failures.set(0);
            // The engine holds nothing to resume, so pressing play has to load the Track again.
            this.resume_at.set(Some(0.0));
            this.error.set(Some(format!("Couldn't play \u{201c}{title}\u{201d}: {message}")));
        }
    }

    fn seed_eq_from(&self, analysis: &Option<AudioAnalysis>) {
        let mut this = *self;
        if !*self.user_touched_eq.peek() {
            let (bands, preamp) = this.suggested_for(analysis);
            this.eq_bands.set(bands);
            this.eq_preamp.set(preamp);
        }
        cmd("setNorm", json!({"db": norm_db(analysis)}));
    }

    fn start_track(&self, p: PendingLoad, duration: f64, waveform: Vec<f32>) {
        let mut this = *self;
        this.failures.set(0);
        this.duration.set(duration);
        this.waveform.set(waveform);
        this.analysis.set(p.analysis.clone());
        // EQ must reach the engine before the source starts.
        if !*this.user_touched_eq.peek() {
            let (bands, preamp) = this.suggested_for(&p.analysis);
            let js: Vec<Value> = bands.iter().map(|b| json!({"freq": b.freq, "gain": b.gain, "q": b.q})).collect();
            cmd("setEq", json!({"bands": js, "preampDb": preamp, "enabled": *this.eq_enabled.peek()}));
            this.eq_bands.set(bands);
            this.eq_preamp.set(preamp);
        }
        cmd("start", json!({"token": p.token, "normDb": norm_db(&p.analysis), "offset": p.offset}));
        this.is_playing.set(true);
        this.loading.set(false);
        this.schedule_prefetch(p.index);
    }

    // ---- transport ----

    /// Starts playing `track`; `queue`, if given, becomes the play queue
    /// with `track` as the starting point.
    pub fn play_track(&self, track: TrackSummary, queue: Option<Vec<TrackSummary>>) {
        let mut this = *self;
        let next_queue = queue.unwrap_or_else(|| vec![track.clone()]);
        let idx = next_queue.iter().position(|t| t.id == track.id).unwrap_or(0);
        self.reset_prefetch();
        this.cleared.set(None);
        if this.shuffle_order.peek().is_some() {
            this.shuffle_order.set(Some(build_shuffle_order(next_queue.len(), idx)));
        }
        this.queue.set(next_queue);
        this.current_index.set(Some(idx));
        self.load_and_play(track, idx);
    }

    /// A click on a Track's row: plays it, or pauses / resumes it when it is already the current one. A
    /// double-click counts as one click, or its second half would pause what the first just started.
    pub fn play_or_toggle(&self, track: TrackSummary, queue: Vec<TrackSummary>) {
        let mut this = *self;
        let doubled = this.last_row_click.peek().as_ref().is_some_and(|(id, at)| *id == track.id && at.elapsed() < DOUBLE_CLICK);
        this.last_row_click.set(Some((track.id.clone(), std::time::Instant::now())));
        if doubled {
            return;
        }
        let index = *this.current_index.peek();
        let is_current = index.and_then(|i| this.queue.peek().get(i).map(|t| t.id == track.id)).unwrap_or(false);
        if !is_current {
            self.play_track(track, Some(queue));
        } else if !*this.loading.peek() {
            self.toggle_play_pause();
        }
    }

    pub fn toggle_play_pause(&self) {
        let mut this = *self;
        // Read it out first: `peek()` holds a borrow that clearing it (in `load_and_play_at`) would trip over.
        let resume_at = *this.resume_at.peek();
        this.last_toggle.set(Some(std::time::Instant::now()));
        if *this.is_playing.peek() {
            cmd("pause", json!({}));
            this.is_playing.set(false);
            self.persist_position();
        } else if let Some(offset) = resume_at {
            // The restored session's Track is not loaded yet: load it and start where it left off.
            let index = *this.current_index.peek();
            if let (Some(track), Some(index)) = (self.current_track(), index) {
                self.load_and_play_at(track, index, offset);
            }
        } else if this.current_index.peek().is_some() {
            cmd("resume", json!({}));
            this.is_playing.set(true);
        }
    }

    pub fn play_next(&self) {
        let mut this = *self;
        let Some(idx) = *this.current_index.peek() else { return };
        let queue = this.queue.peek().clone();
        let repeat = *this.repeat.peek();

        // Repeat-one restarts the buffer that's already decoded.
        if repeat == RepeatMode::One {
            if this.resume_at.peek().is_some() {
                // Stopped or just restored: nothing is decoded yet.
                this.resume_at.set(Some(0.0));
                self.toggle_play_pause();
                return;
            }
            this.position.set(0.0);
            cmd("seek", json!({"t": 0}));
            if !*this.is_playing.peek() {
                cmd("resume", json!({}));
                this.is_playing.set(true);
            }
            return;
        }

        let Some(ni) = resolve_next_index(idx, queue.len(), self.shuffle_order_if_on_peek().as_ref(), repeat) else { return };
        let Some(next) = queue.get(ni).cloned() else { return };
        this.current_index.set(Some(ni));

        // Already prefetched: start it immediately, no re-download.
        let prefetched = this.next_info.peek().clone();
        if let Some(info) = prefetched {
            if info.id == next.id {
                this.next_info.set(Some(NextInfo { index: ni, ..info.clone() }));
                cmd("startNext", json!({"key": info.id, "normDb": norm_db(&info.analysis)}));
                return;
            }
        }
        self.load_and_play(next, ni);
    }

    /// Back to the start of the current Track, or to the one before it when pressed near the start.
    pub fn play_previous(&self) {
        let mut this = *self;
        let Some(idx) = *this.current_index.peek() else { return };
        let queue = this.queue.peek().clone();
        let previous = resolve_previous_index(idx, queue.len(), self.shuffle_order_if_on_peek().as_ref());
        let target = previous.filter(|_| self.get_position() <= RESTART_AFTER_SECONDS);
        let Some((prev_idx, prev)) = target.and_then(|i| Some((i, queue.get(i)?.clone()))) else {
            self.seek_to(0.0);
            return;
        };
        self.reset_prefetch();
        this.current_index.set(Some(prev_idx));
        self.load_and_play(prev, prev_idx);
    }

    pub fn seek_to(&self, seconds: f64) {
        let mut this = *self;
        this.position.set(seconds);
        if this.resume_at.peek().is_some() {
            this.resume_at.set(Some(seconds));
        }
        cmd("seek", json!({"t": seconds}));
        push_now_playing(this.now_playing());
    }

    /// Brackets a seek-bar drag so the engine's time ticks don't fight it.
    pub fn set_seeking(&self, seeking: bool) {
        cmd("seeking", json!({"on": seeking}));
    }

    pub fn set_volume(&self, v: f32) {
        let mut this = *self;
        this.volume.set(v.clamp(0.0, 1.0));
        // Moving the slider at all means "I want to hear this level".
        this.muted.set(false);
    }

    pub fn toggle_mute(&self) {
        let mut this = *self;
        let m = *this.muted.peek();
        this.muted.set(!m);
    }

    /// Stops playback and goes back to the start of the current Track. The queue stays, so pressing play
    /// starts it again (which loads it: the engine lets go of the audio).
    pub fn stop(&self) {
        let mut this = *self;
        if this.current_index.peek().is_none() {
            return;
        }
        // Whatever is still loading is no longer wanted.
        let t = *this.load_token.peek() + 1;
        this.load_token.set(t);
        this.pending.set(None);
        self.reset_prefetch();
        cmd("stop", json!({}));
        this.last_toggle.set(Some(std::time::Instant::now()));
        this.resume_at.set(Some(0.0));
        this.is_playing.set(false);
        this.loading.set(false);
        this.error.set(None);
        this.position.set(0.0);
        self.persist_position();
    }
}

#[cfg(test)]
mod seek_tests {
    use super::seek_target;

    #[test]
    fn seeking_by_a_step_stays_inside_the_track() {
        assert_eq!(seek_target(10.0, 5.0, 40.0), Some(15.0));
        assert_eq!(seek_target(10.0, -5.0, 40.0), Some(5.0));
        assert_eq!(seek_target(2.0, -5.0, 40.0), Some(0.0));
        assert_eq!(seek_target(37.0, 5.0, 40.0), Some(39.0));
        // Already in the last second: not back, not on to the next Track.
        assert_eq!(seek_target(39.5, 5.0, 40.0), None);
        // Nothing loaded.
        assert_eq!(seek_target(0.0, 5.0, 0.0), None);
    }
}
