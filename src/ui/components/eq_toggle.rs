use crate::ui::{
    api,
    components::{
        confirm_modal::ConfirmModal,
        eq_controls::show_headphone_form,
        icons::{HeadphonesIcon, PlusIcon, PulseIcon},
    },
    jobs::{audio_analysis_job, use_jobs, JobKind},
    player::use_player,
};
use app_lib::models::TrackSummary;
use dioxus::prelude::*;

/// The EQ key in the player. Analyzed track: an on/off switch for its suggested EQ. Not analyzed
/// yet: a pulse icon with a plus, and pressing it asks (`on_ask`) whether to analyze it. While that runs it blinks.
#[component]
pub fn EqToggle(on_ask: EventHandler<TrackSummary>, on_add_headphone: EventHandler<()>) -> Element {
    let player = use_player();
    let jobs = use_jobs();
    let features = crate::ui::settings::use_features();
    // A restored (paused) track hasn't been loaded yet, so the player has no analysis for it; ask the store.
    // (A hook, so it is called before anything returns early, and only looks when Audio analysis is on.)
    let id = player.current_track().map(|t| t.id).unwrap_or_default();
    let analysis_on = features.audio;
    let saved = use_resource(use_reactive!(|(id, analysis_on)| async move {
        analysis_on && api::get_audio_analysis(id).await.ok().flatten().is_some()
    }));
    let Some(track) = player.current_track() else { return rsx! {} };

    // Audio analysis off: the EQ button is the Headphone correction's switch.
    if !features.audio {
        return rsx! { HeadphoneToggle { on_add: on_add_headphone } };
    }
    let analyzed = (player.analysis)().is_some() || saved.read().as_ref().copied().unwrap_or(false);
    let eq_enabled = (player.eq_enabled)();
    let target = format!("eq:{}", track.id);
    let busy = jobs
        .jobs
        .read()
        .iter()
        .any(|j| j.kind == JobKind::AudioTrack && !j.status.is_finished() && j.target == target);

    if analyzed {
        return rsx! {
            button {
                onclick: move |_| player.toggle_eq(),
                title: if eq_enabled { "Suggested EQ on - click to bypass" } else { "Suggested EQ off - click to apply" },
                "aria-label": "EQ",
                "aria-pressed": "{eq_enabled}",
                class: "dev-tag",
                span { class: "tag-icon", PulseIcon { size: 18 } }
                span { class: "tag-label", "EQ" }
            }
        };
    }
    rsx! {
        button {
            onclick: move |_| {
                if !busy {
                    on_ask.call(track.clone());
                }
            },
            title: if busy { "Analyzing this track..." } else { "Not analyzed yet - click to get a suggested EQ" },
            "aria-label": if busy { "Analyzing" } else { "Analyze for EQ" },
            "aria-pressed": "false",
            class: if busy { "dev-tag eq-toggle--busy" } else { "dev-tag" },
            span { class: "tag-icon",
                PulseIcon { size: 18 }
                if !busy {
                    span { class: "tag-icon__plus", PlusIcon { size: 9 } }
                }
            }
            span { class: "tag-label", "EQ" }
        }
    }
}

/// The song `EqToggle` asks about. Held by whoever shows the toggle, which also shows `AnalyzeTrackConfirm`
/// for it: inside the player bar the window would be laid out against the bar instead of the page.
pub fn use_analyze_prompt() -> Signal<Option<TrackSummary>> {
    let player = use_player();
    let mut asking = use_signal(|| None::<TrackSummary>);
    // Stopping takes the player away, and the question with it; it must not come back with the next song.
    use_effect(move || {
        if player.current_track().is_none() && asking.peek().is_some() {
            asking.set(None);
        }
    });
    asking
}

/// "Analyze this song?" before its suggested EQ can be worked out, then the job itself.
#[component]
pub fn AnalyzeTrackConfirm(asking: Signal<Option<TrackSummary>>) -> Element {
    let player = use_player();
    let jobs = use_jobs();
    let mut asking = asking;
    let Some(track) = asking() else { return rsx! {} };
    let after = if (player.user_touched_eq)() {
        "You have set the EQ by hand, so that stays as it is until you press “Use suggested” in the EQ panel."
    } else if (player.eq_enabled)() {
        "The suggested EQ is applied as soon as it is ready."
    } else {
        "EQ is switched off at the moment, so press the EQ button again afterwards to hear it."
    };
    rsx! {
        ConfirmModal {
            title: "Analyze “{track.title}”?",
            lines: vec![
                "This song has no suggested EQ yet. Tanqi has to measure its bass, mids, treble and loudness first. That runs in the background while you listen.".to_string(),
                after.to_string(),
            ],
            confirm_label: "Analyze",
            on_cancel: move |_| asking.set(None),
            on_confirm: move |_| {
                jobs.enqueue(audio_analysis_job(track.clone(), false));
                asking.set(None);
            },
        }
    }
}

/// The Headphone correction's switch: on when a correction is in use and applied; pressing it with none in
/// use picks the first saved one, and with none saved opens the EQ panel (`on_add`) at the form to add one. With Audio analysis off this is the player's EQ button; with it on it sits
/// next to the suggested-EQ button, so both are one press away.
#[component]
pub fn HeadphoneToggle(on_add: EventHandler<()>) -> Element {
    let player = use_player();
    if player.current_track().is_none() {
        return rsx! {};
    }
    let active = (player.correction_profile)().is_some();
    let on = active && (player.correction_enabled)();
    let saved = (player.headphones)();
    let first = saved.first().map(|h| h.id);
    let title = if active {
        if on { "Headphone correction on - click to bypass" } else { "Headphone correction off - click to apply" }
    } else if first.is_some() {
        "Use your saved headphone correction"
    } else {
        "No headphone correction saved - click to add one"
    };
    rsx! {
        button {
            onclick: move |_| {
                if active {
                    player.set_correction_enabled(!on);
                } else if let Some(id) = first {
                    player.select_headphone(Some(id));
                } else {
                    on_add.call(());
                    show_headphone_form();
                }
            },
            title: "{title}",
            "aria-label": "Headphone correction",
            "aria-pressed": "{on}",
            class: "dev-tag",
            span { class: "tag-icon", HeadphonesIcon { size: 18 } }
            span { class: "tag-label", "Phones" }
        }
    }
}
