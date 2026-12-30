//! The Library's top level: its tabs, the filter and sort box, and the list each tab shows.

use app_lib::library::{group_key, sort_albums, sort_artists, sort_tracks, Album, Artist, Sort};
use app_lib::models::{Track, TrackSummary};
use dioxus::prelude::*;
use std::sync::Arc;

use super::data::LibraryState;
use super::place::{Page, Place, Tab, SONGS_PAGE};
use super::rows::{SharedQueue, TrackListRow};
use crate::ui::components::{
    dropdown::Dropdown,
    filter_pill::FilterPill,
    track_thumbnail::{ThumbKind, TrackThumbnail},
};
use crate::ui::favorites::use_favorites;
use crate::ui::library_sort::use_library_sort;
use crate::ui::pages::playlists::PlaylistList;
use crate::ui::util::{plural, with_key};

pub fn matches(query: &str, haystack: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || matches_needle(&q, haystack)
}

/// `needle` is already trimmed and lowercased (so a long list lowercases the query once, not per track).
fn matches_needle(needle: &str, haystack: &[&str]) -> bool {
    haystack.iter().any(|h| h.to_lowercase().contains(needle))
}

#[component]
pub fn Browse(state: LibraryState, on_info: EventHandler<TrackSummary>) -> Element {
    let Place { mut tab, mut stack, mut query, mut songs_shown, .. } = use_context::<Place>();
    let sorting = use_library_sort();
    let sorts = sorting.get();
    let clear = move |_| query.set(String::new());
    rsx! {
        div { class: "library__filters",
            // One Tab stop, with the arrow keys switching (assets/keys.js).
            div { class: "library__tabs", role: "tablist", "aria-label": "Library", "data-tabs": "",
                for t in Tab::ALL {
                    FilterPill {
                        key: "{t.id()}",
                        label: t.label().to_string(),
                        active: tab() == t,
                        is_tab: true,
                        on_click: move |_| {
                            tab.set(t);
                            t.remember();
                        },
                    }
                }
            }
            div { class: "library__find",
                input {
                    class: "library__search",
                    r#type: "search",
                    placeholder: "Filter…",
                    title: with_key("Filter", "/ or Ctrl+F"),
                    value: "{query}",
                    oninput: move |e| {
                        query.set(e.value());
                        songs_shown.set(SONGS_PAGE);
                    },
                }
                if !tab().sorts().is_empty() {
                    Dropdown {
                        class: "library__sort",
                        value: tab().sort_in(sorts).id().to_string(),
                        options: tab().sorts().iter().map(|(s, label)| (s.id().to_string(), label.to_string())).collect::<Vec<_>>(),
                        on_change: move |v: String| {
                            sorting.set(tab().with_sort(sorting.get(), Sort::from_id(&v)));
                            songs_shown.set(SONGS_PAGE);
                        },
                    }
                }
            }
        }
        match tab() {
            Tab::Artists | Tab::Albums | Tab::Tracks if state.library.read().track_count() == 0 => rsx! {
                p { class: "empty-state", "No tracks in your folders yet. Add some files and press Rescan." }
            },
            Tab::Artists => rsx! { ArtistGrid { state, on_clear: clear } },
            Tab::Albums => rsx! { AlbumGrid { state, on_clear: clear } },
            Tab::Playlists => rsx! {
                PlaylistList { query: query(), on_open: move |id: i64| stack.write().push(Page::Playlist(id)), on_clear: clear }
            },
            Tab::Tracks | Tab::Favorites => rsx! {
                TrackRows { state, only_favorites: tab() == Tab::Favorites, on_info, on_clear: clear }
            },
        }
    }
}

#[component]
fn ArtistGrid(state: LibraryState, on_clear: EventHandler<()>) -> Element {
    let Place { mut stack, query, .. } = use_context::<Place>();
    let LibraryState { library, artist_pictures, .. } = state;
    let q = query();
    let mut artists: Vec<Artist> = library.read().artists.iter().filter(|a| matches(&q, &[&a.name])).cloned().collect();
    sort_artists(&mut artists, use_library_sort().get().artists);
    if artists.is_empty() {
        return rsx! { NoMatches { what: "artists", query: q, on_clear } };
    }
    rsx! {
        div { class: "library__grid",
            for artist in artists {
                button {
                    key: "{artist.name}",
                    class: "library__card",
                    onclick: {
                        let name = artist.name.clone();
                        move |_| stack.write().push(Page::Artist(name.clone()))
                    },
                    TrackThumbnail {
                        url: artist_pictures.read().get(&group_key(&artist.name)).cloned().or_else(|| artist.cover().map(str::to_string)),
                        class: "library__card-img",
                        fallback: None,
                        kind: ThumbKind::Artist,
                    }
                    p { class: "library__card-title", "{artist.name}" }
                    p { class: "library__card-sub",
                        "{plural(artist.albums.len(), \"album\")} · {plural(artist.track_count(), \"track\")}"
                    }
                }
            }
        }
    }
}

#[component]
fn AlbumGrid(state: LibraryState, on_clear: EventHandler<()>) -> Element {
    let Place { mut stack, query, .. } = use_context::<Place>();
    let q = query();
    let mut albums: Vec<Album> =
        state.library.read().albums.iter().filter(|al| matches(&q, &[&al.title, &al.artist])).cloned().collect();
    sort_albums(&mut albums, use_library_sort().get().albums);
    if albums.is_empty() {
        return rsx! { NoMatches { what: "albums", query: q, on_clear } };
    }
    rsx! {
        div { class: "library__grid",
            for album in albums {
                AlbumCard {
                    key: "{album.artist}/{album.title}",
                    album: album.clone(),
                    on_open: move |id: String| stack.write().push(Page::Album(id)),
                }
            }
        }
    }
}

#[component]
fn AlbumCard(album: Album, on_open: EventHandler<String>) -> Element {
    let id = album.id.clone();
    rsx! {
        button {
            class: "library__card",
            // The card cuts long names short.
            title: "{album.title} - {album.artist}",
            onclick: move |_| on_open.call(id.clone()),
            TrackThumbnail { url: album.cover.clone(), class: "library__card-img", fallback: None }
            p { class: "library__card-title", "{album.title}" }
            p { class: "library__card-sub", "{album.artist}" }
            if let Some(y) = album.year {
                p { class: "library__card-sub", "{y}" }
            }
        }
    }
}

/// The Tracks / Favorites list as filtered by the search box, built once per change of tab, query, library or
/// hearts rather than on every render.
#[derive(Clone)]
struct TrackList {
    tracks: Arc<Vec<Track>>,
    queue: SharedQueue,
}

impl PartialEq for TrackList {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tracks, &other.tracks)
    }
}

/// The Tracks and Favorites lists.
#[component]
fn TrackRows(state: LibraryState, only_favorites: bool, on_info: EventHandler<TrackSummary>, on_clear: EventHandler<()>) -> Element {
    let Place { query, mut songs_shown, .. } = use_context::<Place>();
    let favorites = use_favorites();
    let sorting = use_library_sort();
    let list = use_memo(use_reactive!(|only_favorites| {
        let needle = query().trim().to_lowercase();
        let mut tracks: Vec<Track> = state
            .library
            .read()
            .albums
            .iter()
            .flat_map(|al| al.tracks.iter())
            .filter(|t| !only_favorites || favorites.contains(&t.id))
            .filter(|t| needle.is_empty() || matches_needle(&needle, &[&t.title, &t.artist, t.album.as_deref().unwrap_or("")]))
            .cloned()
            .collect();
        sort_tracks(&mut tracks, sorting.get().tracks);
        let queue = SharedQueue::of(&tracks);
        TrackList { tracks: Arc::new(tracks), queue }
    }));
    let q = query();
    let what = if only_favorites { "favorites" } else { "tracks" };
    let list = list();
    let all = list.tracks.clone();
    let shown = songs_shown().min(all.len());
    rsx! {
        if all.is_empty() {
            if q.trim().is_empty() {
                p { class: "empty-state", "No favorites yet. Tap the heart on a track." }
            } else {
                NoMatches { what, query: q, on_clear }
            }
        }
        div { class: "library__tracks", "data-rows": "",
            for t in all.iter().take(shown) {
                TrackListRow {
                    key: "{t.id}",
                    track: t.clone(),
                    number: None,
                    show_artist: true,
                    show_album: true,
                    queue: list.queue.clone(),
                    on_info,
                }
            }
        }
        if shown < all.len() {
            button {
                class: "library__tool-btn library__more",
                onclick: move |_| songs_shown.set(songs_shown() + SONGS_PAGE),
                "Show more ({all.len() - shown} left)"
            }
        }
    }
}

/// The filter left nothing to show.
#[component]
pub fn NoMatches(what: &'static str, query: String, on_clear: EventHandler<()>) -> Element {
    rsx! {
        div { class: "empty-state",
            p { "No {what} match “{query.trim()}”." }
            button { class: "library__tool-btn library__clear", onclick: move |_| on_clear.call(()), "Clear filter" }
        }
    }
}
