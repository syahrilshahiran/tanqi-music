use dioxus::prelude::*;

#[component]
pub fn FilterPill(
    label: String,
    active: bool,
    /// One of a set of tabs, rather than a filter that is on or off.
    #[props(default)]
    is_tab: bool,
    on_click: EventHandler<()>,
) -> Element {
    let cls = if active { "filter-pill--active" } else { "" };
    rsx! {
        button {
            onclick: move |_| on_click.call(()),
            class: "filter-pill {cls}",
            role: if is_tab { "tab" },
            "aria-selected": if is_tab { "{active}" },
            "aria-pressed": if !is_tab { "{active}" },
            "{label}"
        }
    }
}
