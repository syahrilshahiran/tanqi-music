//! Lists whose rows can be dragged into another order. The dragging itself is `assets/reorder.js`, which
//! also describes the markup it needs; this side only hears where a row was dropped.

use dioxus::prelude::*;

/// Calls `on_move(from, to)` when a row of the list marked `data-reorder="{name}"` is dropped in another
/// place: the row at `from` now belongs at `to`, both counted among the rows shown.
pub fn use_reorder(name: &'static str, mut on_move: impl FnMut(usize, usize) + Copy + 'static) {
    let id = use_hook(|| {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    });
    use_future(move || async move {
        let mut ev = document::eval(&format!(
            "const f = (from, to) => dioxus.send([from, to]); (window.__tqReorder ||= {{}})[{id}] = f; tqReorder.on('{name}', f); await new Promise(() => {{}});"
        ));
        while let Ok((from, to)) = ev.recv::<(usize, usize)>().await {
            on_move(from, to);
        }
    });
    // Another list of the same name may have taken over by now; `off` leaves that one alone.
    use_drop(move || {
        document::eval(&format!(
            "if (window.__tqReorder?.[{id}]) {{ tqReorder.off('{name}', window.__tqReorder[{id}]); delete window.__tqReorder[{id}]; }}"
        ));
    });
}
