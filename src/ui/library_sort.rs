//! How each Library list is sorted: chosen on the page, shared from the app's root so it outlives a visit to
//! another tab, and remembered in the webview's local storage for the next start.

use app_lib::library::Sort;
use dioxus::prelude::*;

const STORAGE_KEY: &str = "tanqi-library-sort";

/// The chosen order of the Artists, Albums and Tracks (with Favorites) lists.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Sorts {
    pub artists: Sort,
    pub albums: Sort,
    pub tracks: Sort,
}

impl Default for Sorts {
    fn default() -> Self {
        Sorts { artists: Sort::Artist, albums: Sort::Artist, tracks: Sort::Artist }
    }
}

impl Sorts {
    fn to_text(self) -> String {
        [self.artists, self.albums, self.tracks].map(Sort::id).join(",")
    }

    /// Anything unknown falls back to the default order.
    fn from_text(text: &str) -> Self {
        let mut parts = text.split(',').map(Sort::from_id);
        let mut next = || parts.next().unwrap_or_default();
        Sorts { artists: next(), albums: next(), tracks: next() }
    }
}

#[derive(Clone, Copy)]
pub struct LibrarySort(Signal<Sorts>);

impl LibrarySort {
    pub fn get(&self) -> Sorts {
        (self.0)()
    }

    pub fn set(&self, sorts: Sorts) {
        let mut signal = self.0;
        signal.set(sorts);
        document::eval(&format!("try {{ localStorage.setItem('{STORAGE_KEY}', '{}') }} catch (e) {{}}", sorts.to_text()));
    }
}

pub fn use_library_sort_provider() {
    let sort = use_context_provider(|| LibrarySort(Signal::new(Sorts::default())));
    use_future(move || async move {
        let mut ev = document::eval(&format!(
            "try {{ dioxus.send(localStorage.getItem('{STORAGE_KEY}')) }} catch (e) {{ dioxus.send(null) }}"
        ));
        if let Ok(Some(saved)) = ev.recv::<Option<String>>().await {
            let mut signal = sort.0;
            signal.set(Sorts::from_text(&saved));
        }
    });
}

pub fn use_library_sort() -> LibrarySort {
    use_context::<LibrarySort>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_order_comes_back_and_nonsense_is_ignored() {
        let sorts = Sorts { artists: Sort::MostTracks, albums: Sort::Newest, tracks: Sort::Title };
        assert_eq!(Sorts::from_text(&sorts.to_text()), sorts);
        assert_eq!(Sorts::from_text(""), Sorts::default());
        assert_eq!(Sorts::from_text("bogus,newest"), Sorts { albums: Sort::Newest, ..Default::default() });
    }
}
