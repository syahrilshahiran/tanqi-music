//! A row of a track list, and the Play queue its list shares between the rows.

use app_lib::models::{Track, TrackSummary};
use dioxus::prelude::*;
use std::sync::Arc;

use crate::ui::components::{
    add_to_playlist::AddToPlaylist,
    icons::{HeartIcon, InfoIcon, PauseIcon, PlayIcon, QueueIcon},
    track_actions_sheet::TrackActionsSheet,
};
use crate::ui::favorites::use_favorites;
use crate::ui::player::use_player;
use crate::ui::util::format_duration;

fn to_summary(t: &Track) -> TrackSummary {
    TrackSummary {
        id: t.id.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        duration_ms: t.duration_ms,
        thumbnail_url: t.thumbnail_url.clone(),
    }
}

fn summaries(tracks: &[Track]) -> Vec<TrackSummary> {
    tracks.iter().map(to_summary).collect()
}

/// The Play queue a list hands to every one of its rows. Rows hold a handle, not a copy: it is cloned and
/// compared by pointer, and only turned into a Vec when a row is actually played.
#[derive(Clone)]
pub struct SharedQueue(Arc<Vec<TrackSummary>>);

impl SharedQueue {
    pub fn of(tracks: &[Track]) -> Self {
        SharedQueue(Arc::new(summaries(tracks)))
    }

    pub fn to_vec(&self) -> Vec<TrackSummary> {
        (*self.0).clone()
    }

    pub fn first(&self) -> Option<&TrackSummary> {
        self.0.first()
    }
}

impl PartialEq for SharedQueue {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[component]
pub fn TrackListRow(
    track: Track,
    number: Option<i64>,
    /// Show the track's artist (and album) under the title - needed on the
    /// flat Songs list and for guests on a compilation.
    show_artist: bool,
    /// Also show the album name after the artist (the flat Songs list; the
    /// album page already says which album it is).
    show_album: bool,
    queue: SharedQueue,
    on_info: EventHandler<TrackSummary>,
) -> Element {
    let player = use_player();
    let favorites = use_favorites();
    // Phone: the secondary actions open as a bottom sheet from the `⋯` button (CSS hides it at >= 960px).
    let mut menu_open = use_signal(|| false);
    let is_fav = favorites.contains(&track.id);
    let summary = to_summary(&track);
    // Memos, so a Track change or a pause redraws the rows it is about and not every row on the page.
    let id = track.id.clone();
    let is_current = use_memo(use_reactive!(|id| player.current_track().is_some_and(|t| t.id == id)))();
    let is_playing = is_current && (player.is_playing)();
    let sub = match (show_artist, show_album, &track.album) {
        (true, true, Some(album)) => format!("{} · {album}", track.artist),
        (true, _, _) => track.artist.clone(),
        _ => String::new(),
    };
    let (play_t, info_t, next_t, add_t, tap_t) = (summary.clone(), summary.clone(), summary.clone(), summary.clone(), summary);
    let fav_id = track.id.clone();
    rsx! {
        div {
            // `--sheet`: this row keeps only the heart and `⋯` on a phone; its other actions are in the sheet.
            class: if is_current { "library__row library__row--sheet library__row--current" } else { "library__row library__row--sheet" },
            "data-row": "",
            span {
                class: "library__row-num",
                onclick: {
                    let (t, q) = (tap_t.clone(), queue.clone());
                    move |_| player.play_or_toggle(t.clone(), q.to_vec())
                },
                if is_current {
                    if is_playing { PauseIcon { size: 11 } } else { PlayIcon { size: 11 } }
                } else if let Some(n) = number {
                    "{n}"
                }
            }
            div {
                class: "library__row-body",
                role: "button",
                "data-row-main": "",
                onclick: {
                    let (t, q) = (tap_t.clone(), queue.clone());
                    move |_| player.play_or_toggle(t.clone(), q.to_vec())
                },
                p { class: "library__row-title", "{track.title}" }
                if !sub.is_empty() {
                    p { class: "library__row-sub", "{sub}" }
                }
            }
            if let Some(ms) = track.duration_ms {
                span { class: "library__row-time", "{format_duration(ms)}" }
            }
            button {
                class: if is_fav { "library__row-info library__row-fav library__row-fav--on" } else { "library__row-info library__row-fav" },
                title: if is_fav { "Remove from favorites" } else { "Add to favorites" },
                "aria-label": "Favorite",
                "aria-pressed": "{is_fav}",
                onclick: move |_| favorites.toggle(fav_id.clone()),
                HeartIcon { size: 14, filled: is_fav }
            }
            button {
                class: "library__row-info",
                title: "Add to queue",
                "aria-label": "Add to queue",
                onclick: move |_| player.enqueue(add_t.clone()),
                QueueIcon { size: 14 }
            }
            AddToPlaylist { track_ids: vec![track.id.clone()] }
            button {
                class: "library__row-info library__row-next",
                title: "Play next",
                "aria-label": "Play next",
                onclick: move |_| player.play_after_current(next_t.clone()),
                "NEXT"
            }
            button {
                class: "library__row-info",
                title: "Track info",
                "aria-label": "Track info",
                onclick: move |_| on_info.call(info_t.clone()),
                InfoIcon { size: 14 }
            }
            button {
                class: "library__row-more",
                title: "More actions",
                "aria-label": "More actions",
                "aria-expanded": "{menu_open()}",
                onclick: move |_| menu_open.set(true),
                "⋯"
            }
            button {
                class: "library__row-play",
                title: if is_current && is_playing { "Pause" } else { "Play" },
                "aria-label": if is_current && is_playing { "Pause" } else { "Play" },
                onclick: move |_| player.play_or_toggle(play_t.clone(), queue.to_vec()),
                if is_current && is_playing { PauseIcon { size: 11 } } else { PlayIcon { size: 11 } }
            }
        }
        if menu_open() {
            TrackActionsSheet {
                track: to_summary(&track),
                on_info: move |t| on_info.call(t),
                on_close: move |_| menu_open.set(false),
            }
        }
    }
}
