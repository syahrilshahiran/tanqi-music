use dioxus::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

/// For a popover: returns a DOM id to put on its root element (the button
/// that opens it included). While `open` is true, a press outside that
/// element, Escape, or another popover opening sets it back to false. One
/// inside another leaves the outer one open. The listening is in
/// assets/dismiss.js.
pub fn use_dismiss(mut open: Signal<bool>) -> String {
    let dom_id = use_hook(|| format!("dismiss-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed)));
    let mut listening = use_signal(|| false);
    use_effect({
        let dom_id = dom_id.clone();
        move || {
            let is_open = open();
            if is_open == *listening.peek() {
                return;
            }
            listening.set(is_open);
            if !is_open {
                document::eval(&format!("window.tqDismiss.close('{dom_id}')"));
                return;
            }
            let mut ev = document::eval(&format!("window.tqDismiss.open('{dom_id}', (byUser) => dioxus.send(byUser))"));
            spawn(async move {
                if let Ok(true) = ev.recv::<bool>().await {
                    open.set(false);
                }
            });
        }
    });
    dom_id
}
