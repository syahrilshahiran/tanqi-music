//! The pages opened from the Library's lists: an artist's discography, and an album.

use app_lib::library::{Album, Artist};
use app_lib::models::{Track, TrackSummary};
use dioxus::prelude::*;

use super::rows::{SharedQueue, TrackListRow};
use crate::ui::components::{
    add_to_playlist::AddToPlaylist,
    icons::{BackIcon, PlayIcon},
    track_thumbnail::{ThumbKind, TrackThumbnail},
};
use crate::ui::player::use_player;
use crate::ui::util::{format_duration, plural};

fn album_meta(album: &Album) -> String {
    let mut bits = vec![];
    if let Some(y) = album.year {
        bits.push(y.to_string());
    }
    bits.push(plural(album.tracks.len(), "track"));
    let ms = album.duration_ms();
    if ms > 0 {
        bits.push(format_duration(ms));
    }
    bits.join(" · ")
}

/// What was open has left the Library since.
#[component]
pub fn Missing(on_back: EventHandler<()>) -> Element {
    rsx! {
        button { class: "library__back", onclick: move |_| on_back.call(()),
            BackIcon { size: 12 }
            "Back" }
        p { class: "text-muted-sm", "That item is no longer in the library." }
    }
}

/// An artist's discography: every album, oldest first, each with its tracks.
#[component]
pub fn ArtistPage(
    artist: Artist,
    /// The artist's own photo, when one has been fetched.
    picture: Option<String>,
    on_back: EventHandler<()>,
    on_open_album: EventHandler<String>,
    on_info: EventHandler<TrackSummary>,
) -> Element {
    let player = use_player();
    let all: Vec<Track> = artist.albums.iter().flat_map(|a| a.tracks.iter().cloned()).collect();
    let queue = SharedQueue::of(&all);
    rsx! {
        button { class: "library__back", onclick: move |_| on_back.call(()),
            BackIcon { size: 12 }
            "Back" }
        div { class: "library__hero",
            TrackThumbnail { url: picture.or_else(|| artist.cover().map(str::to_string)), class: "library__hero-img", fallback: None, kind: ThumbKind::Artist }
            div {
                h2 { class: "library__hero-title", "{artist.name}" }
                p { class: "text-muted-xs", "{plural(artist.albums.len(), \"album\")} · {plural(artist.track_count(), \"track\")}" }
                button {
                    class: "btn-solid library__play-all",
                    onclick: {
                        let queue = queue.clone();
                        move |_| {
                            if let Some(first) = queue.first() {
                                player.play_track(first.clone(), Some(queue.to_vec()));
                            }
                        }
                    },
                    PlayIcon { size: 12 }
                    "Play all"
                }
            }
        }
        for album in artist.albums.iter() {
            div { key: "{album.title}", class: "library__album-block",
                div { class: "library__album-head",
                    TrackThumbnail { url: album.cover.clone(), class: "library__album-thumb", fallback: None }
                    div {
                        button {
                            class: "library__album-link",
                            onclick: {
                                let id = album.id.clone();
                                move |_| on_open_album.call(id.clone())
                            },
                            "{album.title}"
                        }
                        p { class: "text-muted-xs",
                            if album.partial {
                                "On {album.artist} · "
                            }
                            "{album_meta(album)}"
                        }
                    }
                }
                AlbumTracks { album: album.clone(), on_info }
            }
        }
    }
}

#[component]
pub fn AlbumPage(
    album: Album,
    on_back: EventHandler<()>,
    on_open_artist: EventHandler<String>,
    on_info: EventHandler<TrackSummary>,
) -> Element {
    let player = use_player();
    let queue = SharedQueue::of(&album.tracks);
    let artists = album.artists();
    rsx! {
        button { class: "library__back", onclick: move |_| on_back.call(()),
            BackIcon { size: 12 }
            "Back" }
        div { class: "library__hero",
            TrackThumbnail { url: album.cover.clone(), class: "library__hero-img", fallback: None }
            div {
                h2 { class: "library__hero-title", "{album.title}" }
                p { class: "library__album-artists",
                    for (i, name) in artists.iter().enumerate() {
                        span { key: "{name}",
                            if i > 0 {
                                ", "
                            }
                            button {
                                class: "library__album-link",
                                onclick: {
                                    let name = name.clone();
                                    move |_| on_open_artist.call(name.clone())
                                },
                                "{name}"
                            }
                        }
                    }
                }
                p { class: "text-muted-xs", "{album_meta(&album)}" }
                div { class: "library__album-actions",
                    button {
                        class: "btn-solid library__play-all",
                        onclick: {
                            let queue = queue.clone();
                            move |_| {
                                if let Some(first) = queue.first() {
                                    player.play_track(first.clone(), Some(queue.to_vec()));
                                }
                            }
                        },
                        PlayIcon { size: 12 }
                        "Play album"
                    }
                    AddToPlaylist {
                        track_ids: album.tracks.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
                        class: "library__tool-btn playlists__album-add",
                    }
                }
            }
        }
        AlbumTracks { album, on_info }
    }
}

/// An album's track list, with a "Disc n" divider when it spans several.
#[component]
fn AlbumTracks(album: Album, on_info: EventHandler<TrackSummary>) -> Element {
    let queue = SharedQueue::of(&album.tracks);
    let multi = album.multi_disc;
    // With several artists on the album, every track names its own.
    let multi_artist = album.artists().len() > 1;
    let mut last_disc = None;
    rsx! {
        div { class: "library__tracks", "data-rows": "",
            for t in album.tracks.iter() {
                {
                    let disc = t.disc_no.unwrap_or(1);
                    let divider = multi && last_disc != Some(disc);
                    last_disc = Some(disc);
                    rsx! {
                        div { key: "{t.id}",
                            if divider {
                                p { class: "library__disc", "Disc {disc}" }
                            }
                            TrackListRow {
                            track: t.clone(),
                            number: t.track_no,
                            show_artist: multi_artist,
                            show_album: false,
                            queue: queue.clone(),
                            on_info,
                            }
                        }
                    }
                }
            }
        }
    }
}
