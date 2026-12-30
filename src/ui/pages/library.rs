//! Local music library, browsed as a discography: Artists -> Albums ->
//! tracks, built from the tags of the files in the watched folders.
//!
//! This is the page itself; its parts are in `library/`.

mod browse;
mod data;
mod discography;
mod header;
mod place;
mod rows;

pub use browse::{matches, NoMatches};
pub use place::use_library_place_provider;

use app_lib::library::group_key;
use app_lib::models::TrackSummary;
use dioxus::prelude::*;

use crate::ui::components::song_info_modal::SongInfoModal;
use crate::ui::pages::playlists::PlaylistPage;
use browse::Browse;
use data::{use_library_state, LibraryState};
use discography::{AlbumPage, ArtistPage, Missing};
use header::LibraryHeader;
use place::{Page, Place};

#[component]
pub fn Library() -> Element {
    let state = use_library_state();
    let LibraryState { library, folders, artist_pictures, loading, scanning, .. } = state;
    let Place { mut stack, mut query, mut home_seen, .. } = use_context::<Place>();
    let mut tools_open = use_signal(|| false);
    let mut show_folders = use_signal(|| false);
    // The empty Library's button opens the Folders popup already browsing (Android has no native picker).
    let mut add_on_open = use_signal(|| false);
    let mut info_track = use_signal(|| None::<TrackSummary>);
    let on_info = move |t| info_track.set(Some(t));
    // The wordmark was clicked: back to the top level of the Library.
    let home = use_context::<crate::ui::HomeTick>().0;

    use_effect(move || {
        let tick = home();
        if tick != *home_seen.peek() {
            home_seen.set(tick);
            stack.write().clear();
            query.set(String::new());
        }
    });

    // Scroll with the drill-down: a new artist/album page opens at its top,
    // and Back returns to where the list was (see `tqLibNav` in boot.js).
    use_effect(move || {
        let depth = stack.read().len();
        document::eval(&format!("tqLibNav({depth})"));
    });
    // Coming back from another page: once the list is there again, scroll to where it was left.
    use_effect(move || {
        if !loading() {
            document::eval("tqLibReturn()");
        }
    });

    // Also reload when the library may have changed behind the page's back: the
    // wordmark was tapped, onboarding added the first folder, or (Android) the
    // storage permission arrived and a Scan ran.
    use_effect(move || {
        if home() > 0 {
            state.load.call(());
        }
    });

    // The player's artist name was clicked: open that artist's page.
    let open_target = crate::ui::targets::use_open_target();
    use_effect(move || {
        if let Some(name) = open_target.track_for("artist") {
            document::eval("tqLibForget(); window.scrollTo(0, 0)");
            tools_open.set(false);
            stack.set(vec![Page::Artist(name)]);
            query.set(String::new());
            open_target.clear();
        }
    });

    if loading() {
        return rsx! { p { class: "text-muted-sm", "Loading…" } };
    }
    let has_folders = !folders.read().is_empty();
    let top_level = stack.read().is_empty();

    // One layout for the empty Library and the full one, so the header (and a window open from it) stays put
    // while the first folder comes in.
    rsx! {
        LibraryHeader { state, top_level, tools_open, show_folders, add_on_open }
        if has_folders {
            match stack.read().last().cloned() {
                Some(Page::Artist(name)) => {
                    let artist = library.read().artists.iter().find(|a| group_key(&a.name) == group_key(&name)).cloned();
                    match artist {
                        Some(artist) => rsx! {
                            ArtistPage {
                                picture: artist_pictures.read().get(&group_key(&artist.name)).cloned(),
                                artist,
                                on_back: move |_| { stack.write().pop(); },
                                on_open_album: move |id: String| stack.write().push(Page::Album(id)),
                                on_info,
                            }
                        },
                        None => rsx! { Missing { on_back: move |_| { stack.write().pop(); } } },
                    }
                }
                Some(Page::Playlist(id)) => rsx! {
                    PlaylistPage { id, tracks: library.read().all_tracks(), on_back: move |_| { stack.write().pop(); } }
                },
                Some(Page::Album(id)) => {
                    let album = library.read().albums.iter().find(|a| a.id == id).cloned();
                    match album {
                        Some(album) => rsx! {
                            AlbumPage {
                                album,
                                on_back: move |_| { stack.write().pop(); },
                                on_open_artist: move |name: String| stack.write().push(Page::Artist(name)),
                                on_info,
                            }
                        },
                        None => rsx! { Missing { on_back: move |_| { stack.write().pop(); } } },
                    }
                }
                None => rsx! { Browse { state, on_info } },
            }
        } else {
            div { class: "library__empty",
                h2 { class: "library__empty-title", "No music yet" }
                p { class: "library__empty-text",
                    "Add the folder your music lives in. It's scanned recursively and organised by the artist, album and track tags in your files."
                }
                button {
                    class: "btn-solid",
                    disabled: scanning(),
                    onclick: move |_| {
                        if cfg!(target_os = "android") {
                            add_on_open.set(true);
                            show_folders.set(true);
                        } else {
                            state.add_native.call(());
                        }
                    },
                    "Add music folder"
                }
            }
        }
        if let Some(t) = info_track() {
            SongInfoModal { track: t, on_close: move |_| info_track.set(None) }
        }
    }
}
