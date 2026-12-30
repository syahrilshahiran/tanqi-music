use crate::ui::{api, components::icons::CheckIcon, util::plural};
use app_lib::commands::FolderListing;
use dioxus::prelude::*;

/// Where it starts: the phone's shared storage.
const BROWSE_START: &str = "/storage/emulated/0";

/// Walks the phone's folders to choose one, as Android has no native folder dialog. The inside of a window:
/// used by the Library's Folders popup and by the first-run welcome.
#[component]
pub fn FolderBrowser(busy: bool, on_cancel: EventHandler<()>, on_pick: EventHandler<String>) -> Element {
    let mut listing = use_signal(|| None::<FolderListing>);
    let mut error = use_signal(|| None::<String>);
    let open_dir = move |path: String| {
        spawn(async move {
            match api::list_subfolders(path).await {
                Ok(found) => {
                    listing.set(Some(found));
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    use_hook(move || open_dir(BROWSE_START.to_string()));

    rsx! {
        div { class: "folders__head",
            p { class: "folders__title", "Choose a folder" }
            button { class: "library__tool-btn", onclick: move |_| on_cancel.call(()), "Cancel" }
        }
        if let Some(here) = listing() {
            div { class: "folders__here",
                p { class: "folders__path", "{here.path}" }
                p { class: "folders__count", "{plural(here.audio_files, \"audio file\")} here" }
            }
            div { class: "folders__body",
                if let Some(parent) = here.parent.clone() {
                    button { class: "folders__dir", onclick: move |_| open_dir(parent.clone()), "↑  Up" }
                }
                for (name, path) in here.folders.clone() {
                    button {
                        key: "{path}",
                        class: "folders__dir",
                        onclick: move |_| open_dir(path.clone()),
                        "{name}"
                    }
                }
                if here.folders.is_empty() {
                    p { class: "folders__empty", "No sub-folders." }
                }
            }
        }
        if let Some(e) = error() {
            p { class: "folders__error", "{e}" }
        }
        if let Some(here) = listing() {
            div { class: "folders__foot",
                button {
                    class: "library__tool-btn",
                    disabled: busy,
                    onclick: move |_| on_pick.call(here.path.clone()),
                    CheckIcon { size: 16 }
                    "Use this folder"
                }
            }
        }
    }
}
