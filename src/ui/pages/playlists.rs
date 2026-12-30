//! The Library's Playlists tab and a single playlist's page.

use app_lib::models::{Track, TrackSummary};
use dioxus::prelude::*;

use crate::ui::components::icons::{BackIcon, CloseIcon, GripIcon, PauseIcon, PlayIcon};
use super::library::NoMatches;
use crate::ui::player::use_player;
use crate::ui::playlists::use_playlists;
use crate::ui::reorder::use_reorder;
use crate::ui::util::format_duration;

fn summary(t: &Track) -> TrackSummary {
    TrackSummary {
        id: t.id.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        duration_ms: t.duration_ms,
        thumbnail_url: t.thumbnail_url.clone(),
    }
}

/// The playlists whose name matches `query`, plus a field to start a new one.
#[component]
pub fn PlaylistList(query: String, on_open: EventHandler<i64>, on_clear: EventHandler<()>) -> Element {
    let playlists = use_playlists();
    let mut name = use_signal(String::new);
    let all = playlists.all();
    let none_yet = all.is_empty();
    let shown: Vec<_> = all.into_iter().filter(|p| super::library::matches(&query, &[&p.name])).collect();

    let mut create = move || {
        let n = name().trim().to_string();
        if n.is_empty() {
            return;
        }
        playlists.create(n, vec![], move |id| on_open.call(id));
        name.set(String::new());
    };

    rsx! {
        div { class: "playlists__new",
            input {
                class: "library__search",
                r#type: "text",
                placeholder: "New playlist name…",
                value: "{name}",
                oninput: move |e| name.set(e.value()),
                onkeydown: move |e| {
                    if e.key() == Key::Enter {
                        create();
                    }
                },
            }
            button { class: "library__tool-btn", onclick: move |_| create(), "Create" }
        }
        if none_yet {
            p { class: "empty-state", "No playlists yet. Name one above, or use + on any track." }
        } else if shown.is_empty() {
            NoMatches { what: "playlists", query, on_clear }
        }
        div { class: "library__tracks",
            for p in shown {
                button { key: "{p.id}", class: "library__row playlists__item", onclick: move |_| on_open.call(p.id),
                    div { class: "library__row-body",
                        p { class: "library__row-title", "{p.name}" }
                    }
                    span { class: "library__row-time", "{p.track_ids.len()}" }
                }
            }
        }
    }
}

/// One playlist: play it, rename it, reorder or drop its tracks.
#[component]
pub fn PlaylistPage(id: i64, tracks: Vec<Track>, on_back: EventHandler<()>) -> Element {
    let player = use_player();
    let playlists = use_playlists();
    let mut confirm_delete = use_signal(|| false);
    let mut editing = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let mut commit = move || {
        let n = draft().trim().to_string();
        editing.set(false);
        if !n.is_empty() {
            playlists.rename(id, n);
        }
    };

    // The rows shown leave out Tracks that are gone from the Library, so they are looked up by what they
    // show: the dropped one takes the place of the row it was dropped on.
    let mut shown = use_signal(Vec::<usize>::new);
    use_reorder("playlist", move |from, to| {
        let shown = shown.peek();
        if let (Some(&from), Some(&to)) = (shown.get(from), shown.get(to)) {
            playlists.move_track(id, from, to);
        }
    });

    let Some(playlist) = playlists.get(id) else {
        return rsx! {
            button { class: "library__back", onclick: move |_| on_back.call(()),
                BackIcon { size: 12 }
                "Back" }
            p { class: "text-muted-sm", "That playlist no longer exists." }
        };
    };

    // (position in the playlist, track); ids with no file in the library are
    // kept in the playlist but not shown or played.
    let rows: Vec<(usize, Track)> = playlist
        .track_ids
        .iter()
        .enumerate()
        .filter_map(|(pos, tid)| tracks.iter().find(|t| &t.id == tid).map(|t| (pos, t.clone())))
        .collect();
    let places: Vec<usize> = rows.iter().map(|(pos, _)| *pos).collect();
    if *shown.peek() != places {
        shown.set(places);
    }
    let queue: Vec<TrackSummary> = rows.iter().map(|(_, t)| summary(t)).collect();
    let hidden = playlist.track_ids.len() - rows.len();
    let current = player.current_track().map(|t| t.id);
    let track_label = format!("{} track{}", rows.len(), if rows.len() == 1 { "" } else { "s" });

    rsx! {
        button { class: "library__back", onclick: move |_| on_back.call(()),
            BackIcon { size: 12 }
            "Back" }
        div { class: "playlists__head",
            if editing() {
                input {
                    class: "playlists__name",
                    r#type: "text",
                    value: "{draft}",
                    "aria-label": "Playlist name",
                    onmounted: move |e| {
                        spawn(async move {
                            let _ = e.set_focus(true).await;
                        });
                    },
                    oninput: move |e| draft.set(e.value()),
                    onkeydown: move |e| match e.key() {
                        Key::Enter => {
                            commit();
                        }
                        Key::Escape => editing.set(false),
                        _ => {}
                    },
                    onblur: move |_| {
                        if editing() {
                            commit();
                        }
                    },
                }
            } else {
                h2 {
                    class: "library__hero-title playlists__title",
                    title: "Double-click to rename",
                    ondoubleclick: {
                        let name = playlist.name.clone();
                        move |_| {
                            draft.set(name.clone());
                            editing.set(true);
                        }
                    },
                    "{playlist.name}"
                }
            }
            p { class: "text-muted-xs",
                "{track_label}"
                if hidden > 0 {
                    " · {hidden} missing from the library"
                }
            }
            div { class: "playlists__actions",
                button {
                    class: "btn-solid library__play-all",
                    disabled: queue.is_empty(),
                    onclick: {
                        let queue = queue.clone();
                        move |_| {
                            if let Some(first) = queue.first() {
                                player.play_track(first.clone(), Some(queue.clone()));
                            }
                        }
                    },
                    PlayIcon { size: 12 }
                    "Play"
                }
                button {
                    class: if confirm_delete() { "library__tool-btn playlists__delete--confirm" } else { "library__tool-btn" },
                    onclick: move |_| {
                        if confirm_delete() {
                            playlists.delete(id);
                            on_back.call(());
                        } else {
                            confirm_delete.set(true);
                        }
                    },
                    onmouseleave: move |_| confirm_delete.set(false),
                    if confirm_delete() { "Click again to delete" } else { "Delete playlist" }
                }
            }
        }
        if rows.is_empty() {
            p { class: "empty-state", "Empty. Add tracks with + or ⋯ on any track." }
        }
        div { class: "library__tracks", "data-reorder": "playlist", "data-rows": "",
            for (n, (pos, t)) in rows.iter().enumerate() {
                {
                    let (pos, s) = (*pos, summary(t));
                    let is_current = current.as_deref() == Some(t.id.as_str());
                    let queue = queue.clone();
                    let pausable = is_current && (player.is_playing)();
                    let (num_s, num_q) = (s.clone(), queue.clone());
                    let (tap_s, tap_q) = (s.clone(), queue.clone());
                    rsx! {
                        div {
                            key: "{pos}-{t.id}",
                            class: if is_current { "library__row library__row--current" } else { "library__row" },
                            "data-row": "",
                            span {
                                class: "library__row-num",
                                onclick: move |_| player.play_or_toggle(num_s.clone(), num_q.clone()),
                                "{n + 1}"
                            }
                            div {
                                class: "library__row-body",
                                role: "button",
                                "data-row-main": "",
                                onclick: move |_| player.play_or_toggle(tap_s.clone(), tap_q.clone()),
                                p { class: "library__row-title", "{t.title}" }
                                p { class: "library__row-sub", "{t.artist}" }
                            }
                            if let Some(ms) = t.duration_ms {
                                span { class: "library__row-time", "{format_duration(ms)}" }
                            }
                            // Dragging and the arrow keys are handled in assets/reorder.js.
                            if rows.len() > 1 {
                                button {
                                    class: "library__row-info library__row-grip",
                                    "data-grip": "",
                                    title: "Drag to reorder",
                                    "aria-label": "Move {t.title}: drag, or press the up and down arrow keys",
                                    GripIcon { size: 14 }
                                }
                            }
                            button {
                                class: "library__row-info",
                                "data-no-drag": "",
                                title: "Remove from playlist",
                                "aria-label": "Remove from playlist",
                                onclick: move |_| playlists.remove(id, pos),
                                CloseIcon { size: 14 }
                            }
                            button {
                                class: "library__row-play",
                                "data-no-drag": "",
                                title: if pausable { "Pause" } else { "Play" },
                                "aria-label": if pausable { "Pause" } else { "Play" },
                                onclick: move |_| player.play_or_toggle(s.clone(), queue.clone()),
                                if pausable { PauseIcon { size: 11 } } else { PlayIcon { size: 11 } }
                            }
                        }
                    }
                }
            }
        }
    }
}
