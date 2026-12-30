//! The window every modal is built on: the dimmed page behind it, the panel, and the ways to close it.
//! What makes it a bottom sheet on a phone is in the CSS (`.modal-scrim`); keeping the keyboard inside it
//! and giving focus back is assets/keys.js, and swiping it down is assets/drawer.js.

use dioxus::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A press outside the panel and Escape both call `on_close`. A press in here never reaches what it was
/// opened from, so a window (or a row) underneath does not react as well.
#[component]
pub fn Modal(
    /// On the backdrop, next to `modal-scrim`.
    class: String,
    panel_class: String,
    role: Option<String>,
    label: Option<String>,
    /// Off for a window that is easy to lose something in: only its own buttons and Escape close it.
    #[props(default = true)]
    outside_closes: bool,
    on_close: EventHandler<()>,
    /// Windows opened from this one. Beside the panel, so they cover it instead of being laid out in it.
    over: Option<Element>,
    children: Element,
) -> Element {
    use_escape_to_close(on_close);

    rsx! {
        div {
            class: "modal-scrim {class}",
            onclick: move |e| {
                e.stop_propagation();
                if outside_closes {
                    on_close.call(());
                }
            },
            div {
                class: "{panel_class}",
                role,
                "aria-label": label,
                onclick: move |e| e.stop_propagation(),
                {children}
            }
            {over}
        }
    }
}

/// Escape-to-close for a modal. The
/// listener is removed again when the component unmounts. Nested modals each
/// register their own; Escape closes the newest one only.
fn use_escape_to_close(on_close: EventHandler<()>) {
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    let id = use_hook(|| NEXT_ID.fetch_add(1, Ordering::Relaxed));
    use_future(move || async move {
        let mut ev = document::eval(&format!(
            r#"
            window.__tqEsc = window.__tqEsc || {{}};
            const newest = () => Math.max(...Object.keys(window.__tqEsc)) === {id};
            const h = (e) => {{ if (e.key === "Escape" && newest()) dioxus.send(1); }};
            window.__tqEsc[{id}] = h;
            window.addEventListener("keydown", h);
            await new Promise(() => {{}});
            "#
        ));
        while ev.recv::<i32>().await.is_ok() {
            on_close.call(());
        }
    });
    use_drop(move || {
        document::eval(&format!(
            "if (window.__tqEsc && window.__tqEsc[{id}]) {{ window.removeEventListener('keydown', window.__tqEsc[{id}]); delete window.__tqEsc[{id}]; }}"
        ));
    });
}
