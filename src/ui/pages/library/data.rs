//! What the Library page shows and the work behind it: reading the Library, its folders, and Scans.

use app_lib::db::StoreError;
use app_lib::library::Library;
use app_lib::library_store::{FolderInfo, ScanReport};
use app_lib::scanner::FsScanner;
use app_lib::with_store;
use dioxus::prelude::*;
use std::{collections::HashMap, future::Future, pin::Pin};

use crate::ui::api;
use crate::ui::jobs::{use_jobs, JobKind};
use crate::ui::util::plural;

type ScanOp = Pin<Box<dyn Future<Output = Result<ScanReport, String>>>>;

/// Shared by the page's parts. The actions are callbacks of the page itself: whatever they start keeps running
/// when the button or window that asked for it goes away.
#[derive(Clone, Copy, PartialEq)]
pub struct LibraryState {
    pub library: Signal<Library>,
    pub folders: Signal<Vec<FolderInfo>>,
    /// Artist photos by `group_key` of the name; an artist without one shows an album cover.
    pub artist_pictures: Signal<HashMap<String, String>>,
    pub loading: Signal<bool>,
    pub scanning: Signal<bool>,
    pub status: Signal<Option<String>>,
    pub error: Signal<Option<String>>,
    pub load: Callback<()>,
    pub rescan: Callback<()>,
    /// Desktop: the native folder dialog, then a Scan of what was picked.
    pub add_native: Callback<()>,
    /// Android: the Folders popup browsed to a path itself.
    pub add_path: Callback<String>,
    pub remove_folder: Callback<String>,
}

pub fn use_library_state() -> LibraryState {
    let mut library = use_signal(Library::default);
    let mut folders = use_signal(Vec::<FolderInfo>::new);
    let mut artist_pictures = use_signal(HashMap::<String, String>::new);
    let mut loading = use_signal(|| true);
    let mut scanning = use_signal(|| false);
    let mut status = use_signal(|| app_lib::app::startup_notice().map(String::from));
    let mut error = use_signal(|| None::<String>);

    let load = use_callback(move |_: ()| {
        spawn(async move {
            if let Ok(pics) = api::list_artist_pictures().await {
                artist_pictures.set(pics);
            }
            match with_store(|s| Ok::<_, StoreError>((s.library()?, s.folder_stats()?))).await {
                Ok((l, f)) => {
                    library.set(l);
                    folders.set(f);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            loading.set(false);
        });
    });
    // After every Scan; the one at startup may still be running. Subscribed before the first load, so whatever that misses is heard of.
    let changes = use_hook(|| app_lib::app::library_changes().subscribe());
    use_hook(move || load.call(()));
    use_future(move || {
        let mut changes = changes.clone();
        async move {
            while changes.changed().await.is_ok() {
                load.call(());
            }
        }
    });

    // Runs a scan-like operation with the shared busy flag and a summary line.
    let run_scan = use_callback(move |op: ScanOp| {
        scanning.set(true);
        status.set(None);
        spawn(async move {
            match op.await {
                Ok(report) => {
                    let s = report.summary;
                    let mut parts = vec![format!("{} added", s.added)];
                    if s.moved > 0 {
                        parts.push(format!("{} moved", s.moved));
                    }
                    if s.updated > 0 {
                        parts.push(format!("{} updated", s.updated));
                    }
                    if s.removed > 0 {
                        parts.push(format!("{} removed", s.removed));
                    }
                    if s.kept > 0 {
                        parts.push(format!("{} kept, though their files couldn't be read", plural(s.kept, "track")));
                    }
                    if !report.failed.is_empty() {
                        parts.push(format!("{} unavailable", plural(report.failed.len(), "folder")));
                    }
                    status.set(Some(format!("Scanned {}: {}", plural(s.total, "file"), parts.join(", "))));
                    app_lib::app::library_changed();
                }
                Err(e) => error.set(Some(e)),
            }
            scanning.set(false);
        });
    });

    let add_native = use_callback(move |_: ()| {
        spawn(async move {
            match api::pick_local_audio_folder().await {
                Ok(None) => {} // cancelled
                Ok(Some(folder)) => run_scan.call(Box::pin(async move {
                    with_store(move |s| s.add_folder(&folder, &FsScanner::default())).await.map(ScanReport::from)
                })),
                Err(e) => error.set(Some(e)),
            }
        });
    });
    let add_path = use_callback(move |folder: String| {
        run_scan.call(Box::pin(async move {
            with_store(move |s| s.add_folder(&folder, &FsScanner::default())).await.map(ScanReport::from)
        }));
    });
    let rescan = use_callback(move |_: ()| run_scan.call(Box::pin(with_store(|s| s.scan_all(&FsScanner::default())))));
    let remove_folder = use_callback(move |folder: String| {
        spawn(async move {
            match with_store(move |s| s.remove_folder(&folder)).await {
                Ok(()) => app_lib::app::library_changed(),
                Err(e) => error.set(Some(e)),
            }
        });
    });

    // Reload when a cover or picture fetch finishes, so the new art shows without a manual rescan.
    // Memos, so progress ticks don't retrigger the effect.
    let covers_running = use_job_running(JobKind::Covers);
    let pictures_running = use_job_running(JobKind::ArtistPictures);
    let mut was_running = use_signal(|| false);
    use_effect(move || {
        let running = covers_running() || pictures_running();
        if *was_running.peek() && !running {
            load.call(());
        }
        was_running.set(running);
    });

    LibraryState { library, folders, artist_pictures, loading, scanning, status, error, load, rescan, add_native, add_path, remove_folder }
}

/// Whether a job of this kind is waiting or running. Changes when that does, not on every progress tick.
pub fn use_job_running(kind: JobKind) -> Memo<bool> {
    let jobs = use_jobs();
    use_memo(move || jobs.jobs.read().iter().any(|j| j.kind == kind && !j.status.is_finished()))
}
