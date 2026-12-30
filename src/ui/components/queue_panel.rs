use crate::ui::{
    components::{dismiss::use_dismiss, icons::{CloseIcon, GripIcon, QueueIcon, TrashIcon}},
    player::use_player,
    reorder::use_reorder,
};
use dioxus::prelude::*;

/// The play queue as a popover above the player bar: jump to, drag to
/// reorder or remove entries, or clear everything but the playing track.
#[component]
pub fn QueuePanel() -> Element {
    let mut open = use_signal(|| false);
    let dom_id = use_dismiss(open);

    rsx! {
        div { id: "{dom_id}", class: "player-bar__queue",
            button {
                onclick: move |_| open.set(!open()),
                title: "Queue",
                "aria-label": "Queue",
                "aria-expanded": "{open()}",
                class: "dev-tag",
                QueueIcon { size: 14 }
                span { class: "tag-label", "Queue" }
            }
            if open() {
                div { class: "drawer-scrim", onclick: move |_| open.set(false) }
                div { class: "queue-panel",
                    QueueList { on_close: move |_| open.set(false) }
                }
            }
        }
    }
}

/// The queue itself: its heading with clear and close, and the list. Shown in a popover by `QueuePanel`
/// and over the mini player by itself.
#[component]
pub fn QueueList(on_close: EventHandler<()>) -> Element {
    let player = use_player();
    let queue = (player.queue)();
    let current = (player.current_index)();
    use_reorder("queue", move |from, to| player.move_in_queue(from, to));

    rsx! {
            div { class: "queue-panel__head",
                span { class: "section-label", "Queue · {queue.len()}" }
                button { class: "dev-tag", title: "Clear the queue", "aria-label": "Clear the queue", disabled: queue.len() < 2, onclick: move |_| player.clear_queue(), TrashIcon { size: 14 } }
                button {
                    class: "dev-tag",
                    title: "Close",
                    "aria-label": "Close queue",
                    onclick: move |_| on_close.call(()),
                    CloseIcon { size: 12 }
                }
            }
            if let Some(n) = player.cleared_count() {
                p { class: "queue-panel__undo", role: "status",
                    if n == 1 { "Removed 1 song." } else { "Removed {n} songs." }
                    button { class: "dev-tag", onclick: move |_| player.undo_clear(), "Undo" }
                }
            }
            if (player.shuffle)() {
                p { class: "queue-panel__note", "Shuffle is on: playback order differs from this list." }
            }
            ol { class: "queue-panel__list", "data-reorder": "queue", "data-rows": "",
                for (i, t) in queue.iter().enumerate() {
                    li {
                        key: "{i}-{t.id}",
                        class: if current == Some(i) { "queue-panel__row queue-panel__row--current" } else { "queue-panel__row" },
                        "data-row": "",
                        span { class: "queue-panel__num", "{i + 1:02}" }
                        button {
                            class: "queue-panel__body",
                            "data-row-main": "",
                            title: "Play",
                            onclick: move |_| player.play_index(i),
                            span { class: "queue-panel__title truncate", "{t.title}" }
                            span { class: "queue-panel__artist truncate", "{t.artist}" }
                        }
                        // Dragging and the arrow keys are handled in assets/reorder.js.
                        if queue.len() > 1 {
                            button {
                                class: "queue-panel__grip",
                                "data-grip": "",
                                title: "Drag to reorder",
                                "aria-label": "Move {t.title}: drag, or press the up and down arrow keys",
                                GripIcon { size: 14 }
                            }
                        }
                        button {
                            class: "queue-panel__btn",
                            "data-no-drag": "",
                            title: "Remove",
                            "aria-label": "Remove",
                            disabled: current == Some(i),
                            onclick: move |_| player.remove_from_queue(i),
                            CloseIcon { size: 12 }
                        }
                    }
                }
            }

    }
}
