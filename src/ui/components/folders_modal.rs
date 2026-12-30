use crate::ui::{
    util::plural,
    components::{
        folder_browser::FolderBrowser,
        icons::{CloseIcon, PlusIcon, RefreshIcon, TrashIcon},
        modal::Modal,
    },
};
use app_lib::library_store::FolderInfo;
use dioxus::prelude::*;

/// The Library's folders: each with its path and how many Tracks it holds,
/// plus adding and removing. On desktop "Add folder" opens the native dialog
/// (`on_add_native`); on Android, which has none, it opens
/// `FolderBrowser` in here and hands the chosen path to `on_add_path`.
#[component]
pub fn FoldersModal(
    folders: Vec<FolderInfo>,
    busy: bool,
    /// A status or error line from the page, so it is not hidden behind this popup.
    note: Option<String>,
    /// Open straight into the folder browser (the empty Library's button).
    start_adding: bool,
    on_close: EventHandler<()>,
    on_add_native: EventHandler<()>,
    on_add_path: EventHandler<String>,
    on_remove: EventHandler<String>,
    on_rescan: EventHandler<()>,
) -> Element {
    let mut browsing = use_signal(|| start_adding && cfg!(target_os = "android"));
    // A Remove drops the folder's Tracks from the Library, so it asks twice.
    let mut confirming = use_signal(|| None::<String>);

    rsx! {
        Modal {
            class: "folders",
            panel_class: "folders__panel",
            on_close,
            if browsing() {
                FolderBrowser {
                    busy,
                    on_cancel: move |_| browsing.set(false),
                    on_pick: move |path| {
                        on_add_path.call(path);
                        browsing.set(false);
                    },
                }
            } else {
                div { class: "folders__head",
                    p { class: "folders__title", "Library folders" }
                    button { class: "library__tool-btn btn--icon", title: "Close", "aria-label": "Close", onclick: move |_| on_close.call(()), CloseIcon { size: 18 } }
                }
                div { class: "folders__body",
                    if folders.is_empty() {
                        p { class: "folders__empty", "No folders yet. Add the one your music lives in." }
                    }
                    for folder in folders.clone() {
                        div { key: "{folder.path}", class: "folders__row",
                            div { class: "folders__row-main",
                                p { class: "folders__path", "{folder.path}" }
                                p { class: "folders__count", "{plural(folder.tracks, \"track\")}" }
                            }
                            if confirming().as_deref() == Some(folder.path.as_str()) {
                                button {
                                    class: "folders__remove folders__remove--confirm",
                                    title: "Removes its Tracks from the Library; files on disk are untouched",
                                    onclick: {
                                        let path = folder.path.clone();
                                        move |_| {
                                            confirming.set(None);
                                            on_remove.call(path.clone());
                                        }
                                    },
                                    "Remove?"
                                }
                            } else {
                                button {
                                    class: "folders__remove",
                                    title: "Stop watching this folder (files on disk are untouched)",
                                    onclick: {
                                        let path = folder.path.clone();
                                        move |_| confirming.set(Some(path.clone()))
                                    },
                                    "aria-label": "Remove",
                                    TrashIcon { size: 18 }
                                }
                            }
                        }
                    }
                }
                if busy {
                    p { class: "folders__note", "Scanning…" }
                } else if let Some(note) = note {
                    p { class: "folders__note", "{note}" }
                }
                div { class: "folders__foot",
                    button {
                        class: "library__tool-btn",
                        disabled: busy || folders.is_empty(),
                        title: "Look for new, changed and deleted files in every folder",
                        onclick: move |_| on_rescan.call(()),
                        RefreshIcon { size: 16 }
                        "Rescan"
                    }
                    button {
                        class: "library__tool-btn",
                        disabled: busy,
                        onclick: move |_| {
                            if cfg!(target_os = "android") {
                                browsing.set(true);
                            } else {
                                on_add_native.call(());
                            }
                        },
                        PlusIcon { size: 16 }
                        "Add folder"
                    }
                }
            }
        }
    }
}
