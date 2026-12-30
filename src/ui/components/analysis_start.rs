//! Starting an analysis of many tracks, or of the one playing: the confirmation shared by the Library's
//! Tools and the EQ and Lyrics pages, and what those two pages show while they have nothing to list.

use crate::ui::{
    components::confirm_modal::ConfirmModal,
    jobs::{audio_analysis_job, bulk_audio_analysis_job, bulk_lyrics_analysis_job, count_tracks, lyrics_analysis_job, use_jobs, Job, JobKind, JobStatus, Jobs},
    player::use_player,
    Route,
};
use app_lib::with_store;
use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Analysis {
    Audio,
    Lyrics,
}

impl Analysis {
    /// Whether a job adds to this analysis' page: the whole-Library run, or one track's.
    fn includes(self, job: &Job) -> bool {
        match self {
            Analysis::Audio => matches!(job.kind, JobKind::Audio | JobKind::AudioTrack),
            Analysis::Lyrics => matches!(job.kind, JobKind::Lyrics | JobKind::DeepDive),
        }
    }
}

/// Runs `reload` now, whenever a job of this kind ends, and (while the page is still `empty`) after every
/// track, so the first result shows up by itself. Once there is a list it is left alone until the job ends:
/// cards should not move under the pointer.
pub fn use_analysis_updates(kind: Analysis, empty: impl Fn() -> bool + Copy + 'static, mut reload: impl FnMut() + 'static) {
    let jobs = use_jobs();
    let news = use_memo(move || {
        let live = empty();
        let all = jobs.jobs.read();
        all.iter()
            .filter(|j| kind.includes(j))
            .map(|j| (j.id.clone(), j.status.is_finished(), if live { j.progress.unwrap_or(0.0) } else { 0.0 }))
            .collect::<Vec<_>>()
    });
    use_effect(move || {
        news.read();
        reload();
    });
}

fn active_job(jobs: Jobs, kind: Analysis) -> Option<Job> {
    let all = jobs.jobs.read();
    let mine = || all.iter().filter(|j| kind.includes(j));
    mine().find(|j| j.status == JobStatus::Running).or_else(|| mine().find(|j| j.status == JobStatus::Queued)).cloned()
}

fn progress_text(job: &Job) -> String {
    match (job.status, job.progress) {
        (JobStatus::Queued, _) => "Waiting for other jobs to finish".to_string(),
        (_, Some(p)) => format!("{}%", (p * 100.0).round() as i64),
        _ => "Working…".to_string(),
    }
}

/// "Are you sure?" for analyzing the whole Library, then the job itself.
#[component]
pub fn AnalyzeAllConfirm(kind: Analysis, count: usize, on_close: EventHandler<()>, on_started: Option<EventHandler<()>>) -> Element {
    let jobs = use_jobs();
    let ai_remote = crate::ui::settings::use_settings().read().ai_provider.needs_key();
    let n = count_tracks(count);
    let (title, mut lines, label) = match kind {
        Analysis::Audio => (
            format!("Analyze audio for {n}?"),
            vec![
                "Every track is decoded and measured for bass, mid and treble levels, loudness, tempo and key, and given a suggested EQ. Tracks already analyzed with the current version are reused, so only new ones and older analyses take time.",
                "This keeps the processor busy and can take a while on a big Library (and drains the battery on a phone). It runs in the background, and you can cancel it from the jobs list.",
            ],
            "Analyze audio",
        ),
        Analysis::Lyrics if ai_remote => (
            format!("Analyze lyrics for {n}?"),
            vec![
                "Every track's lyrics are looked up and sent to your AI provider, which reads them: a vibe summary, annotations, topics and entities. Tracks already analyzed are skipped, and so are those with no lyrics or only instrumental.",
                "This sends every track's title, artist and lyrics to your provider and uses its credit or quota: one request per track, which adds up on a big Library. It runs in the background, and you can cancel it from the jobs list.",
            ],
            "Analyze lyrics",
        ),
        Analysis::Lyrics => (
            format!("Analyze lyrics for {n}?"),
            vec![
                "Every track's lyrics are looked up and read by the local AI model (Ollama): a vibe summary, annotations, topics and entities. Tracks already analyzed are skipped, and so are those with no lyrics or only instrumental.",
                "This is much heavier than audio analysis: one model run per track, which can take hours on a big Library. It runs in the background, and you can cancel it from the jobs list.",
            ],
            "Analyze lyrics",
        ),
    };
    if cfg!(target_os = "android") && kind == Analysis::Lyrics && !ai_remote {
        lines.push("On a phone, point Settings -> AI provider at a computer that is running Ollama. If it can't be reached, every track will fail.");
    }
    rsx! {
        ConfirmModal {
            title,
            lines: lines.into_iter().map(String::from).collect::<Vec<_>>(),
            confirm_label: label.to_string(),
            on_cancel: move |_| on_close.call(()),
            on_confirm: move |_| {
                // On the root scope: this dialog is gone before the tracks are read.
                dioxus::core::spawn_forever(async move {
                    let Ok(library) = with_store(|s| s.library()).await else { return };
                    let tracks = library.all_tracks();
                    jobs.enqueue(match kind {
                        Analysis::Audio => bulk_audio_analysis_job(tracks),
                        Analysis::Lyrics => bulk_lyrics_analysis_job(tracks),
                    });
                });
                if let Some(started) = on_started {
                    started.call(());
                }
                on_close.call(());
            },
        }
    }
}

/// The page with nothing on it yet: start with the song that is playing or the whole Library, watch it work,
/// or see why the last try brought nothing.
#[component]
pub fn AnalysisEmpty(kind: Analysis) -> Element {
    let jobs = use_jobs();
    let player = use_player();
    let mut confirming = use_signal(|| false);
    let count = use_resource(|| async { with_store(|s| s.track_count()).await.unwrap_or(0) as usize });

    if let Some(job) = active_job(jobs, kind) {
        let id = job.id.clone();
        return rsx! {
            div { class: "analysis-empty", role: "status",
                h2 { class: "analysis-empty__title", if job.status == JobStatus::Queued { "Up next" } else { "Analyzing…" } }
                p { class: "analysis-empty__text",
                    "{job.label} · {progress_text(&job)}"
                    if let Some(detail) = &job.detail {
                        br {}
                        "{detail}"
                    }
                }
                p { class: "analysis-empty__text", "Results show up here as soon as they are ready. You can leave this page meanwhile." }
                button { class: "library__tool-btn", onclick: move |_| jobs.cancel(&id), "Cancel" }
            }
        };
    }

    // Why the last try left the page empty, if there was one.
    let trouble = jobs.jobs.read().iter().rev().find(|j| kind.includes(j)).and_then(|j| match (j.status, kind) {
        (JobStatus::Failed, _) => Some(format!("{} failed: {}", j.label, j.error.as_deref().unwrap_or("no reason given"))),
        (JobStatus::Done, Analysis::Lyrics) => Some("The last run finished, but found no lyrics to analyze.".to_string()),
        _ => None,
    });
    let Some(total) = count() else { return rsx! {} };
    let current = player.current_track();
    let has_current = current.is_some();

    rsx! {
        div { class: "analysis-empty",
            h2 { class: "analysis-empty__title", "Nothing analyzed yet" }
            if let Some(trouble) = trouble {
                div { class: "alert-error analysis-empty__trouble", role: "alert", "{trouble}" }
            }
            p { class: "analysis-empty__text",
                match kind {
                    Analysis::Audio => "An audio analysis measures a track's bass, mids, treble, tempo and key, and suggests an EQ for it.",
                    Analysis::Lyrics => "A lyrics analysis has the AI model read a track's lyrics, and lists it here by topic and by who or what it mentions.",
                }
            }
            if total == 0 {
                Link { to: Route::Library {}, class: "btn-solid", "Add music in the Library" }
            } else {
                div { class: "analysis-empty__actions",
                    if let Some(track) = current {
                        button {
                            class: "btn-solid analysis-empty__current",
                            title: "Analyze “{track.title}”",
                            onclick: {
                                let track = track.clone();
                                move |_| {
                                    jobs.enqueue(match kind {
                                        Analysis::Audio => audio_analysis_job(track.clone(), false),
                                        Analysis::Lyrics => lyrics_analysis_job(track.clone()),
                                    });
                                }
                            },
                            "Analyze “{track.title}”"
                        }
                    }
                    button {
                        class: if has_current { "library__tool-btn" } else { "btn-solid" },
                        onclick: move |_| confirming.set(true),
                        "Analyze the whole Library ({total})"
                    }
                }
                if !has_current {
                    p { class: "analysis-empty__text analysis-empty__hint", "Or play a song first, to analyze just that one." }
                }
            }
        }
        if confirming() {
            AnalyzeAllConfirm { kind, count: total, on_close: move |_| confirming.set(false) }
        }
    }
}

/// Above a list that already has something: that more is on its way, and a button to show it now.
#[component]
pub fn AnalysisProgress(kind: Analysis, on_refresh: EventHandler<()>) -> Element {
    let Some(job) = active_job(use_jobs(), kind) else { return rsx! {} };
    rsx! {
        div { class: "analysis-progress", role: "status",
            span { "{job.label} · {progress_text(&job)}" }
            button { class: "library__tool-btn", onclick: move |_| on_refresh.call(()), "Show new results" }
        }
    }
}
