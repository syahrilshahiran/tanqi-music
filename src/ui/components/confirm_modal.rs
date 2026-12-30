use crate::ui::components::modal::Modal;
use dioxus::prelude::*;

/// "Are you sure?" for something heavy. A centred dialog on desktop and a
/// bottom sheet on a phone (the shared `.modal-scrim` rules do that).
/// Clicking outside, Escape and Cancel all cancel.
#[component]
pub fn ConfirmModal(
    title: String,
    /// One paragraph each.
    lines: Vec<String>,
    confirm_label: String,
    /// Style the confirm button as destructive.
    danger: Option<bool>,
    on_confirm: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    rsx! {
        Modal {
            class: "confirm",
            panel_class: "confirm__panel",
            role: "alertdialog",
            label: title.clone(),
            on_close: on_cancel,
            p { class: "confirm__title", "{title}" }
            for (i, line) in lines.iter().enumerate() {
                p { key: "{i}", class: "confirm__line", "{line}" }
            }
            div { class: "confirm__actions",
                button { class: "library__tool-btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    class: if danger.unwrap_or(false) { "btn-solid confirm__go confirm__go--danger" } else { "btn-solid confirm__go" },
                    onclick: move |_| on_confirm.call(()),
                    "{confirm_label}"
                }
            }
        }
    }
}
