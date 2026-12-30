//! Where the user is in the Library: the tab, the page opened from it, and the filter.

use app_lib::library::Sort;
use dioxus::prelude::*;

use crate::ui::library_sort::Sorts;

/// How many rows the flat Songs tab renders at first; "Show more" adds this
/// many again. A library can hold tens of thousands of tracks.
pub const SONGS_PAGE: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Artists,
    Albums,
    Tracks,
    Favorites,
    Playlists,
}

/// Where the tab last picked is kept in the webview's local storage, for the next start.
const TAB_KEY: &str = "tanqi-library-tab";

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Artists, Tab::Albums, Tab::Tracks, Tab::Favorites, Tab::Playlists];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Artists => "Artists",
            Tab::Albums => "Albums",
            Tab::Tracks => "Tracks",
            Tab::Favorites => "Favorites",
            Tab::Playlists => "Playlists",
        }
    }

    /// What it is saved as. Kept apart from the label, so rewording a tab doesn't forget it.
    pub fn id(self) -> &'static str {
        match self {
            Tab::Artists => "artists",
            Tab::Albums => "albums",
            Tab::Tracks => "tracks",
            Tab::Favorites => "favorites",
            Tab::Playlists => "playlists",
        }
    }

    fn from_id(id: &str) -> Option<Tab> {
        Tab::ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn remember(self) {
        document::eval(&format!("try {{ localStorage.setItem('{TAB_KEY}', '{}') }} catch (e) {{}}", self.id()));
    }

    /// The orders this list can be shown in, with their labels. Playlists have none.
    pub fn sorts(self) -> &'static [(Sort, &'static str)] {
        match self {
            Tab::Artists => &[(Sort::Artist, "By name"), (Sort::MostTracks, "Most tracks"), (Sort::RecentlyAdded, "Recently added")],
            Tab::Albums => &[
                (Sort::Artist, "By artist"),
                (Sort::Title, "By title"),
                (Sort::Newest, "Newest first"),
                (Sort::RecentlyAdded, "Recently added"),
            ],
            Tab::Tracks | Tab::Favorites => &[(Sort::Artist, "By artist"), (Sort::Title, "By title"), (Sort::RecentlyAdded, "Recently added")],
            Tab::Playlists => &[],
        }
    }

    pub fn sort_in(self, sorts: Sorts) -> Sort {
        match self {
            Tab::Artists => sorts.artists,
            Tab::Albums => sorts.albums,
            _ => sorts.tracks,
        }
    }

    pub fn with_sort(self, sorts: Sorts, by: Sort) -> Sorts {
        match self {
            Tab::Artists => Sorts { artists: by, ..sorts },
            Tab::Albums => Sorts { albums: by, ..sorts },
            _ => Sorts { tracks: by, ..sorts },
        }
    }
}

/// A drill-down page. The stack of these is the back-navigation history.
#[derive(Clone, PartialEq)]
pub enum Page {
    Artist(String),
    /// Album id (see `Album::id`).
    Album(String),
    /// Playlist id.
    Playlist(i64),
}

/// Where the user is in the Library. Held at the app's root, so going to another page (or the mini player)
/// and back lands on the same tab, drill-down page and filter. Only the tab outlives the app.
#[derive(Clone, Copy)]
pub struct Place {
    pub tab: Signal<Tab>,
    pub stack: Signal<Vec<Page>>,
    pub query: Signal<String>,
    pub songs_shown: Signal<usize>,
    /// The `HomeTick` already acted on: one that moved on means "back to the top level".
    pub home_seen: Signal<u32>,
}

pub fn use_library_place_provider() {
    let place = use_context_provider(|| Place {
        tab: Signal::new(Tab::Artists),
        stack: Signal::new(Vec::new()),
        query: Signal::new(String::new()),
        songs_shown: Signal::new(SONGS_PAGE),
        home_seen: Signal::new(0),
    });
    use_future(move || async move {
        let mut ev = document::eval(&format!(
            "try {{ dioxus.send(localStorage.getItem('{TAB_KEY}')) }} catch (e) {{ dioxus.send(null) }}"
        ));
        if let Some(saved) = ev.recv::<Option<String>>().await.ok().flatten().as_deref().and_then(Tab::from_id) {
            let mut tab = place.tab;
            tab.set(saved);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::Tab;

    #[test]
    fn the_saved_tab_comes_back_and_nonsense_is_ignored() {
        for tab in Tab::ALL {
            assert_eq!(Tab::from_id(tab.id()), Some(tab));
        }
        assert_eq!(Tab::from_id(""), None);
        assert_eq!(Tab::from_id("Songs"), None);
    }
}
