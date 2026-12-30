//! The top of the Library page: its title and counts, the Tools menu with the windows it opens, and what the
//! last Scan had to say.

use app_lib::library::group_key;
use app_lib::with_store;
use dioxus::prelude::*;

use super::data::{use_job_running, LibraryState};
use crate::ui::components::{
    analysis_start::{Analysis, AnalyzeAllConfirm},
    folders_modal::FoldersModal,
    icons::{FolderIcon, GearIcon, ImageIcon, LyricsIcon, PulseIcon, RefreshIcon, UserIcon},
};
use crate::ui::jobs::{fetch_artist_pictures_job, fetch_covers_job, use_jobs, JobKind};
use crate::ui::util::plural;

#[component]
pub fn LibraryHeader(
    state: LibraryState,
    /// The title and tools belong to the top level; an artist, album or playlist starts at the top instead.
    top_level: bool,
    /// Phone: the tool buttons live in a bottom drawer opened from the gear next to the title.
    tools_open: Signal<bool>,
    show_folders: Signal<bool>,
    /// Open the Folders popup already browsing.
    add_on_open: Signal<bool>,
) -> Element {
    let LibraryState { library, folders, artist_pictures, scanning, mut status, mut error, .. } = state;
    let (mut tools_open, mut show_folders, mut add_on_open) = (tools_open, show_folders, add_on_open);
    let jobs = use_jobs();
    let features = crate::ui::settings::use_features();
    let needs_permission = use_context::<crate::ui::NeedsStoragePermission>().0;
    // Bulk analysis runs over the whole Library, so it is confirmed first.
    let mut confirm = use_signal(|| None::<Analysis>);
    let covers_queued = use_job_running(JobKind::Covers)();
    let pictures_queued = use_job_running(JobKind::ArtistPictures)();
    let audio_queued = use_job_running(JobKind::Audio)();
    let lyrics_queued = use_job_running(JobKind::Lyrics)();
    let counts = {
        let l = library.read();
        let tracks = l.track_count();
        (tracks > 0).then(|| format!("{} · {} · {}", plural(l.artists.len(), "artist"), plural(l.albums.len(), "album"), plural(tracks, "track")))
    };

    rsx! {
        if top_level {
        div {
            class: "library__header",
            onkeydown: move |e| {
                if tools_open() && e.key() == Key::Escape {
                    tools_open.set(false);
                }
            },
            div { class: "library__heading",
                div { class: "library__title-row",
                    h1 { class: "library__title", "Library" }
                    button {
                        class: "library__tool-btn library__tools-toggle",
                        title: "Folders, rescan, covers and analysis",
                        "aria-label": "Library tools",
                        "aria-expanded": "{tools_open()}",
                        onclick: move |_| tools_open.set(!tools_open()),
                        GearIcon { size: 22 }
                        span { class: "library__tools-word", "Tools" }
                    }
                }
                if let Some(counts) = counts {
                    p { class: "text-muted-xs",
                        "{counts}"
                    }
                }
            }
            if tools_open() {
                div { class: "library__drawer-scrim", onclick: move |_| tools_open.set(false) }
            }
            // A menu under the button, or a bottom drawer on a phone. Choosing a tool closes it (clicks bubble up to here).
            div {
                class: if tools_open() { "library__tools library__tools--open" } else { "library__tools" },
                onclick: move |_| tools_open.set(false),
                button {
                    class: "library__tool-btn",
                    onclick: move |_| {
                        add_on_open.set(false);
                        show_folders.set(true);
                    },
                    FolderIcon { size: 18 }
                    span { class: "tool-label", if folders().is_empty() { "Folders" } else { "Folders ({folders().len()})" } }
                }
                if !folders().is_empty() {
                    button { class: "library__tool-btn", disabled: scanning(), onclick: move |_| state.rescan.call(()), RefreshIcon { size: 18 }, span { class: "tool-label", if scanning() { "Scanning…" } else { "Rescan" } } }
                    button {
                        class: "library__tool-btn",
                        disabled: covers_queued,
                        title: "Look up cover art on iTunes for albums that have none",
                        onclick: move |_| {
                            spawn(async move {
                                match with_store(|s| s.albums_missing_cover()).await {
                                    Ok(albums) if albums.is_empty() => status.set(Some("Every album already has a cover".to_string())),
                                    Ok(albums) => {
                                        jobs.enqueue(fetch_covers_job(albums));
                                        // Covers land as the job runs; the page refreshes on the next Rescan or visit.
                                    }
                                    Err(e) => error.set(Some(e)),
                                }
                            });
                        },
                        ImageIcon { size: 18 }
                        span { class: "tool-label", if covers_queued { "Queued…" } else { "Fetch covers" } }
                    }
                    button {
                        class: "library__tool-btn",
                        disabled: pictures_queued,
                        title: "Look up each artist's picture on YouTube Music (exact name matches only)",
                        onclick: move |_| {
                            let have = artist_pictures.read().clone();
                            let missing: Vec<String> = library
                                .read()
                                .artists
                                .iter()
                                .filter(|a| !have.contains_key(&group_key(&a.name)))
                                .map(|a| a.name.clone())
                                .collect();
                            if missing.is_empty() {
                                status.set(Some("Every artist already has a picture".to_string()));
                            } else {
                                jobs.enqueue(fetch_artist_pictures_job(missing));
                            }
                        },
                        UserIcon { size: 18 }
                        span { class: "tool-label", if pictures_queued { "Queued…" } else { "Artist pictures" } }
                    }
                    if features.audio {
                    button {
                        class: "library__tool-btn",
                        disabled: audio_queued,
                        title: "Measure every track and suggest an EQ for it",
                        // Stay in the drawer: Cancel should land back in it.
                        onclick: move |e| {
                            e.stop_propagation();
                            confirm.set(Some(Analysis::Audio));
                        },
                        PulseIcon { size: 18 }
                        span { class: "tool-label", if audio_queued { "Queued…" } else { "Analyze audio" } }
                    }
                    }
                    if features.lyrics_ai {
                    button {
                        class: "library__tool-btn",
                        disabled: lyrics_queued,
                        title: "Run the AI lyrics analysis on every track",
                        onclick: move |e| {
                            e.stop_propagation();
                            confirm.set(Some(Analysis::Lyrics));
                        },
                        LyricsIcon { size: 18 }
                        span { class: "tool-label", if lyrics_queued { "Queued…" } else { "Analyze lyrics" } }
                    }
                    }
                }
            }
        }
        if scanning() {
            p { class: "text-muted-xs", "Scanning folders…" }
        }
        if let Some(s) = status() {
            p { class: "library__import-ok", "{s}" }
        }
        }
        if needs_permission() {
            div { class: "alert-error library__alert",
                p { "Tanqi can't read your music: access to music and audio was refused. Allow it in Settings, then come back." }
                button {
                    class: "library__tool-btn",
                    onclick: move |_| {
                        document::eval("TqAndroid.openAppSettings()");
                    },
                    "Open settings"
                }
            }
        }
        if let Some(e) = error() {
            div { class: "alert-error library__alert", "{e}" }
        }
        if let Some(kind) = confirm() {
            AnalyzeAllConfirm {
                kind,
                count: library.read().all_tracks().len(),
                on_close: move |_| confirm.set(None),
                on_started: move |_| tools_open.set(false),
            }
        }
        if show_folders() {
            FoldersModal {
                folders: folders(),
                busy: scanning(),
                note: error().or(status()),
                start_adding: add_on_open(),
                on_close: move |_| show_folders.set(false),
                on_add_native: move |_| state.add_native.call(()),
                on_add_path: move |p: String| state.add_path.call(p),
                on_remove: move |p: String| state.remove_folder.call(p),
                on_rescan: move |_| state.rescan.call(()),
            }
        }
    }
}
