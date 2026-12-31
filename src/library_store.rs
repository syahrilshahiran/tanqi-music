//! The Library store: owns every Track, Library folder and Scan result
//! (see GLOSSARY.md), and the grouping of Tracks into albums.
//!
//! The store never touches the filesystem or the network. A Scan is driven
//! through a `FolderScanner` adapter that does the file work (the real one
//! is `scanner::FsScanner`); the store decides what is new, changed or gone,
//! writes in atomic chunks, and owns the scan-version rule. Track ids are
//! opaque strings (`local:<path>` for scanned files).

use crate::db::{Db, StoreError};
use crate::library::{self, Library};
use crate::models::{MissingCover, Track, ScanSummary, TrackSummary};
use crate::moves::{self, Tags, Traits};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Bump when the scanner learns to read something new. A library last
/// scanned by an older version is re-read in full on the next `scan_all`,
/// so new abilities reach existing libraries.
/// v2: embedded cover art, more cover file names.
/// v3: tags inferred from the folder layout when a file has none.
/// v4: WAV tags without the NUL they end in.
const SCAN_VERSION: i64 = 4;

/// Tracks written per transaction. A failed chunk rolls back as a unit;
/// chunks already committed stay, so an interrupted Scan resumes by mtime.
const CHUNK: usize = 200;

/// A file the scanner saw, before any tags are read.
pub struct Found {
    pub id: String,
    pub mtime: i64,
    /// Opaque to the store; handed back to `FolderScanner::read`.
    pub path: PathBuf,
}

/// What walking a Library folder turned up.
#[derive(Default)]
pub struct Walked {
    /// Every audio file seen.
    pub files: Vec<Found>,
    /// Paths below the folder that can't be vouched for: unreadable, or an empty folder (which is what an
    /// unmounted drive leaves behind). Not seeing a file under one of these doesn't mean it was deleted.
    pub doubtful: Vec<PathBuf>,
}

/// What reading one file produced. The store adds the folder and mtime.
pub struct ScannedTrack {
    pub track: TrackSummary,
    pub album_artist: Option<String>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub year: Option<i64>,
}

/// The seam between the store and the filesystem. The store calls `read`
/// only for files it judged new or changed, and holds no lock while it runs.
pub trait FolderScanner {
    /// Every audio file under `folder`. `Err` means the folder can't be read
    /// (an unmounted drive): the store then removes nothing from it.
    fn walk(&self, folder: &str) -> Result<Walked, String>;
    /// `None` means the file holds something other than music for now (a network share answering with its
    /// error page): a Track already known keeps its details, a new one waits for a later scan.
    fn read(&self, folder: &str, found: &Found) -> Result<Option<ScannedTrack>, String>;
}

/// Outcome of `scan_all`. Folders that couldn't be reconciled are listed in
/// `failed`; the rest still count towards `summary`.
#[derive(Debug, Default)]
pub struct ScanReport {
    pub summary: ScanSummary,
    pub failed: Vec<(String, StoreError)>,
}

impl From<ScanSummary> for ScanReport {
    fn from(summary: ScanSummary) -> Self {
        ScanReport { summary, failed: Vec::new() }
    }
}

/// A Library folder and how many Tracks it currently holds.
#[derive(Debug, Clone, PartialEq)]
pub struct FolderInfo {
    pub path: String,
    pub tracks: usize,
}

/// Track ids a Scan has yet to act on, gathered over every folder it covers.
#[derive(Default)]
struct Changes {
    added: Vec<String>,
    /// The file is not there any more.
    gone: Vec<String>,
    /// Not seen, but maybe only out of reach (see `Walked::doubtful`).
    kept: Vec<String>,
    /// Kept without being read by a pass that was meant to read everything.
    unread: Vec<String>,
}

#[derive(Default)]
struct Settled {
    removed: usize,
    moved: usize,
    /// How many of the moved ones had been counted as kept.
    found_again: usize,
}

impl Settled {
    fn count_in(&self, summary: &mut ScanSummary) {
        summary.removed += self.removed;
        summary.moved += self.moved;
        summary.added -= self.moved;
        summary.kept -= self.found_again;
    }
}

#[derive(Clone)]
pub struct LibraryStore {
    db: Db,
}

impl LibraryStore {
    pub fn new(db: Db) -> Self {
        LibraryStore { db }
    }

    // ---------- tracks ----------

    /// Every Track, newest first.
    pub fn list_tracks(&self) -> Result<Vec<Track>, StoreError> {
        self.db.read(list_tracks)
    }

    pub fn track_count(&self) -> Result<usize, StoreError> {
        self.db.read(|c| c.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get::<_, i64>(0)))
            .map(|n| n as usize)
    }

    /// Every Track grouped into artists and albums.
    pub fn library(&self) -> Result<Library, StoreError> {
        Ok(library::build_library(&self.list_tracks()?))
    }

    /// Albums none of whose Tracks has a cover, for the cover fetch job.
    pub fn albums_missing_cover(&self) -> Result<Vec<MissingCover>, StoreError> {
        Ok(library::albums_missing_cover(&self.list_tracks()?)
            .into_iter()
            .map(|(artist, album, ids)| MissingCover { artist, album, ids })
            .collect())
    }

    /// Points Tracks at a cover (a `local:` path), overwriting any existing one.
    pub fn set_thumbnail(&self, ids: &[String], thumbnail_url: &str) -> Result<(), StoreError> {
        self.db.with(|c| {
            let tx = c.unchecked_transaction()?;
            for id in ids {
                tx.execute("UPDATE tracks SET thumbnail_url = ?2 WHERE id = ?1", params![id, thumbnail_url])?;
            }
            tx.commit()
        })
    }

    /// Wipes the whole library: every Track, every Library folder, and the
    /// analyses and translations saved for them, in one transaction. Files
    /// on disk are never touched. The scan version is left alone, so a
    /// folder added back afterwards is scanned incrementally as usual.
    pub fn clear(&self) -> Result<(), StoreError> {
        self.db.with(|c| {
            let tx = c.unchecked_transaction()?;
            for table in ["tracks", "library_folders", "audio_analysis", "lyrics_analysis", "lyrics_translation", "outlines", "artist_pictures"] {
                tx.execute(&format!("DELETE FROM {table}"), [])?;
            }
            tx.commit()
        })
    }

    // ---------- Library folders ----------

    pub fn list_folders(&self) -> Result<Vec<String>, StoreError> {
        self.db.with(|c| {
            let mut stmt = c.prepare("SELECT path FROM library_folders ORDER BY added_at")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
        })
    }

    /// Every Library folder with the number of Tracks it holds, oldest first.
    pub fn folder_stats(&self) -> Result<Vec<FolderInfo>, StoreError> {
        self.db.with(|c| {
            let mut stmt = c.prepare(
                "SELECT f.path, COUNT(t.id) FROM library_folders f
                 LEFT JOIN tracks t ON t.root = f.path
                 GROUP BY f.path ORDER BY f.added_at",
            )?;
            let rows = stmt.query_map([], |r| Ok(FolderInfo { path: r.get(0)?, tracks: r.get::<_, i64>(1)? as usize }))?;
            rows.collect::<rusqlite::Result<Vec<FolderInfo>>>()
        })
    }

    /// Forgets a folder and every Track scanned from it. Files on disk are
    /// never touched.
    pub fn remove_folder(&self, folder: &str) -> Result<(), StoreError> {
        self.db.with(|c| {
            let tx = c.unchecked_transaction()?;
            let ids: Vec<String> = {
                let mut stmt = tx.prepare("SELECT id FROM tracks WHERE root = ?1")?;
                let rows = stmt.query_map(params![folder], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            // The music may already be here again, from a folder it was moved to.
            let gone: HashSet<&str> = ids.iter().map(String::as_str).collect();
            let (old, rest): (Vec<_>, Vec<_>) = track_traits(&tx)?.into_iter().partition(|t| gone.contains(t.id.as_str()));
            for (from, to) in moves::pair(&old, &rest, moves::DESCRIBED) {
                follow(&tx, &from, &to)?;
            }
            delete_tracks(&tx, &ids)?;
            tx.execute("DELETE FROM library_folders WHERE path = ?1", params![folder])?;
            tx.commit()
        })
    }

    // ---------- Scan ----------

    /// Adds a Library folder (a no-op if already there) and scans it. A
    /// folder that can't be read is refused and not registered. Does not
    /// touch the scan version: one folder can't prove the rest were read.
    pub fn add_folder(&self, folder: &str, scanner: &dyn FolderScanner) -> Result<ScanSummary, StoreError> {
        let found = scanner.walk(folder).map_err(StoreError::Scanner)?;
        self.db.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO library_folders (path, added_at) VALUES (?1, ?2)",
                params![folder, chrono::Utc::now().to_rfc3339()],
            )
        })?;
        let mut changes = Changes::default();
        let result = self.reconcile(folder, found, scanner, &mut changes);
        // Even after a failure: what it added before that is in the Library.
        let settled = self.settle(changes);
        let mut summary = result?;
        settled?.count_in(&mut summary);
        Ok(summary)
    }

    /// Scans every Library folder, summing the results. A folder that fails
    /// is reported in `failed` and doesn't stop the others. The scan version
    /// becomes current only if every folder succeeded; otherwise the next
    /// `scan_all` re-reads everything.
    pub fn scan_all(&self, scanner: &dyn FolderScanner) -> Result<ScanReport, StoreError> {
        let mut report = ScanReport::default();
        let mut changes = Changes::default();
        for folder in self.list_folders()? {
            let result = scanner
                .walk(&folder)
                .map_err(StoreError::Scanner)
                .and_then(|found| self.reconcile(&folder, found, scanner, &mut changes));
            match result {
                Ok(s) => {
                    report.summary.added += s.added;
                    report.summary.updated += s.updated;
                    report.summary.kept += s.kept;
                    report.summary.total += s.total;
                }
                Err(e) => {
                    log::warn!("library rescan skipped {folder}: {e}");
                    report.failed.push((folder, e));
                }
            }
        }
        // Only now, so a file moved from one Library folder to another is seen in both.
        self.settle(changes)?.count_in(&mut report.summary);
        if report.failed.is_empty() {
            self.db.with(|c| set_scan_version(c, SCAN_VERSION))?;
        }
        Ok(report)
    }

    /// Brings one folder's rows in line with what the scanner found: reads
    /// only new or changed files (all of them if the scan version is stale),
    /// writes them in chunks, and notes in `changes` which files are gone (see `settle`).
    fn reconcile(&self, folder: &str, walked: Walked, scanner: &dyn FolderScanner, changes: &mut Changes) -> Result<ScanSummary, StoreError> {
        let Walked { files: found, doubtful } = walked;
        let (known, stale) = self.db.with(|c| {
            Ok::<_, rusqlite::Error>((library_mtimes(c, folder)?, scan_version(c) < SCAN_VERSION))
        })?;
        // An unmounted drive usually leaves its mount point behind as an empty, readable folder.
        // That looks the same as every file having been deleted, and guessing wrong would also lose
        // the analyses, so the Tracks stay until the user removes the folder.
        if found.is_empty() && !known.is_empty() {
            return Err(StoreError::Scanner(format!("{folder} is empty; its drive may not be mounted, so its tracks were kept")));
        }
        let mut summary = ScanSummary { total: found.len(), ..Default::default() };
        let mut seen = HashSet::with_capacity(found.len());
        let mut pending: Vec<(i64, ScannedTrack)> = Vec::new();
        let added = &mut changes.added;
        let mut not_music: Vec<String> = Vec::new();

        for f in &found {
            seen.insert(f.id.as_str());
            if !stale && known.get(&f.id) == Some(&f.mtime) {
                continue;
            }
            let Some(scanned) = scanner.read(folder, f).map_err(StoreError::Scanner)? else {
                // Its stored mtime stays as it was, so the next scan tries again.
                if known.contains_key(&f.id) {
                    not_music.push(f.id.clone());
                }
                continue;
            };
            pending.push((f.mtime, scanned));
            if pending.len() >= CHUNK {
                self.flush(folder, &mut pending, &mut summary, added)?;
            }
        }
        self.flush(folder, &mut pending, &mut summary, added)?;

        // Only a folder that could be walked and still holds audio gets here,
        // so a vanished drive never empties its tracks.
        // The same goes for a drive mounted further down: see `Walked::doubtful`.
        let (kept, gone): (Vec<String>, Vec<String>) = known
            .into_keys()
            .filter(|id| !seen.contains(id.as_str()))
            .partition(|id| is_under_any(id, &doubtful));
        summary.kept = kept.len() + not_music.len();
        if stale {
            changes.unread.extend(kept.iter().cloned().chain(not_music));
        }
        changes.kept.extend(kept);
        changes.gone.extend(gone);
        Ok(summary)
    }

    /// Finishes a Scan: hands what was saved for a moved file to the Track it is now, then drops the rows of
    /// files that are gone.
    fn settle(&self, changes: Changes) -> Result<Settled, StoreError> {
        let Changes { added, gone, kept, unread } = changes;
        let mut settled = Settled { removed: gone.len(), ..Default::default() };
        let departed = if added.is_empty() { Vec::new() } else { self.db.with(departed_traits)? };
        let mut moved: HashMap<String, String> = HashMap::new();
        if !gone.is_empty() || !departed.is_empty() || (!kept.is_empty() && !added.is_empty()) {
            let set = |ids: &[String]| ids.iter().cloned().collect::<HashSet<_>>();
            let (is_added, is_gone, is_kept) = (set(&added), set(&gone), set(&kept));
            let (mut old, mut unsure, mut new, mut rest) = (departed, Vec::new(), Vec::new(), Vec::new());
            for t in self.db.with(track_traits)? {
                match &t.id {
                    id if is_gone.contains(id) => old.push(t),
                    id if is_kept.contains(id) => unsure.push(t),
                    id if is_added.contains(id) => new.push(t),
                    _ => rest.push(t),
                }
            }
            let mut take = |old: &mut Vec<Traits>, new: &mut Vec<Traits>, rules| {
                let pairs = moves::pair(old, new, rules);
                let to: HashSet<&str> = pairs.iter().map(|(_, to)| to.as_str()).collect();
                new.retain(|t| !to.contains(t.id.as_str()));
                moved.extend(pairs);
                old.retain(|t| !moved.contains_key(&t.id));
            };
            take(&mut old, &mut new, moves::ANY);
            // Moving every file out of a folder leaves it empty, which is also what an unmounted drive looks like.
            // The same file turning up elsewhere in this very Scan settles it.
            take(&mut unsure, &mut new, moves::UNTOUCHED);
            // Added by an earlier Scan, or a second copy of a file that was deleted.
            take(&mut old, &mut rest, moves::DESCRIBED);

            for (from, _) in moved.iter().filter(|(_, to)| is_added.contains(*to)) {
                settled.moved += usize::from(is_gone.contains(from) || is_kept.contains(from));
                settled.found_again += usize::from(is_kept.contains(from));
            }
            settled.removed -= settled.moved - settled.found_again;
        }

        // Moved ones first: until its old row is gone, nothing is lost by stopping halfway.
        let left: Vec<String> = moved.keys().cloned().chain(gone.into_iter().filter(|id| !moved.contains_key(id))).collect();
        for chunk in left.chunks(CHUNK) {
            self.db.with(|c| {
                let tx = c.unchecked_transaction()?;
                for id in chunk {
                    if let Some(to) = moved.get(id) {
                        follow(&tx, id, to)?;
                    }
                }
                delete_tracks(&tx, chunk)?;
                tx.commit()
            })?;
        }
        // This pass will count as complete without having read these: forget their
        // mtime, so they are read when their files are back.
        for chunk in unread.chunks(CHUNK) {
            self.db.with(|c| {
                let tx = c.unchecked_transaction()?;
                for id in chunk {
                    tx.execute("UPDATE tracks SET mtime = NULL WHERE id = ?1", params![id])?;
                }
                tx.commit()
            })?;
        }
        Ok(settled)
    }

    /// Writes `pending` as one transaction; counts only once it commits.
    fn flush(&self, folder: &str, pending: &mut Vec<(i64, ScannedTrack)>, summary: &mut ScanSummary, added_ids: &mut Vec<String>) -> Result<(), StoreError> {
        if pending.is_empty() {
            return Ok(());
        }
        let (added, updated) = self.db.with(|c| {
            let tx = c.unchecked_transaction()?;
            let (mut added, mut updated) = (Vec::new(), 0);
            for (mtime, scanned) in pending.iter() {
                if upsert_scanned(&tx, folder, *mtime, scanned)? {
                    added.push(scanned.track.id.clone());
                } else {
                    updated += 1;
                }
            }
            tx.commit()?;
            Ok::<_, rusqlite::Error>((added, updated))
        })?;
        summary.added += added.len();
        added_ids.extend(added);
        summary.updated += updated;
        pending.clear();
        Ok(())
    }
}

/// Whether the file a Track id names is one of `paths` or somewhere below one.
fn is_under_any(id: &str, paths: &[PathBuf]) -> bool {
    // Ids hold the path as lossy text, so compare against the same.
    crate::local_ref::decode(id)
        .is_some_and(|file| paths.iter().any(|p| Path::new(file).starts_with(&*p.to_string_lossy())))
}

// ---------- SQL ----------

fn row_to_track(row: &rusqlite::Row) -> rusqlite::Result<Track> {
    Ok(Track {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        duration_ms: row.get(4)?,
        thumbnail_url: row.get(5)?,
        added_at: row.get(6)?,
        album_artist: row.get(7)?,
        track_no: row.get(8)?,
        disc_no: row.get(9)?,
        year: row.get(10)?,
    })
}

const TRACK_COLUMNS: &str = "id, title, artist, album, duration_ms, thumbnail_url, added_at, album_artist, track_no, disc_no, year";

fn get_track(conn: &Connection, id: &str) -> rusqlite::Result<Option<Track>> {
    conn.query_row(
        &format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE id = ?1"),
        params![id],
        row_to_track,
    )
    .optional()
}

fn list_tracks(conn: &Connection) -> rusqlite::Result<Vec<Track>> {
    let mut stmt = conn.prepare(&format!("SELECT {TRACK_COLUMNS} FROM tracks ORDER BY added_at DESC"))?;
    let rows = stmt.query_map([], row_to_track)?;
    rows.collect()
}

/// Inserts a scanned file, or refreshes every scanned field if its
/// `id` (the `local:` path) is already there. Returns true when the
/// row was new. A scan that finds no cover keeps the one already set.
fn upsert_scanned(conn: &Connection, root: &str, mtime: i64, scanned: &ScannedTrack) -> rusqlite::Result<bool> {
    let t = &scanned.track;
    let existed = get_track(conn, &t.id)?.is_some();
    if existed {
        conn.execute(
            "UPDATE tracks SET title = ?2, artist = ?3, album = ?4, duration_ms = ?5, thumbnail_url = COALESCE(?6, thumbnail_url),
                album_artist = ?7, track_no = ?8, disc_no = ?9, year = ?10, root = ?11, mtime = ?12
             WHERE id = ?1",
            params![
                t.id, t.title, t.artist, t.album, t.duration_ms, t.thumbnail_url,
                scanned.album_artist, scanned.track_no, scanned.disc_no, scanned.year, root, mtime
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO tracks (id, title, artist, album, duration_ms, thumbnail_url, added_at,
                album_artist, track_no, disc_no, year, root, mtime)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                t.id, t.title, t.artist, t.album,
                t.duration_ms, t.thumbnail_url, chrono::Utc::now().to_rfc3339(),
                scanned.album_artist, scanned.track_no, scanned.disc_no, scanned.year, root, mtime
            ],
        )?;
    }
    conn.execute("DELETE FROM departed_tracks WHERE id = ?1", params![t.id])?;
    Ok(!existed)
}

/// `id -> mtime` for every file previously scanned from `root`.
fn library_mtimes(conn: &Connection, root: &str) -> rusqlite::Result<HashMap<String, i64>> {
    let mut stmt = conn.prepare("SELECT id, COALESCE(mtime, -1) FROM tracks WHERE root = ?1")?;
    let rows = stmt.query_map(params![root], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    rows.collect()
}

/// Which version of the scanner last completed a full pass over every folder.
fn scan_version(conn: &Connection) -> i64 {
    conn.query_row("SELECT value FROM settings WHERE key = 'scan_version'", [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn set_scan_version(conn: &Connection, version: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES ('scan_version', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![version.to_string()],
    )?;
    Ok(())
}

const TRAIT_COLUMNS: &str = "id, title, artist, album, album_artist, track_no, disc_no, duration_ms, mtime";

/// Whether a Favorite or Playlist refers to the Track `id` of the table at hand.
const IS_COLLECTED: &str = "(id IN (SELECT track_id FROM favorites) OR id IN (SELECT track_id FROM playlist_tracks))";

fn traits(conn: &Connection, from: &str) -> rusqlite::Result<Vec<Traits>> {
    let mut stmt = conn.prepare(&format!("SELECT {TRAIT_COLUMNS} FROM {from}"))?;
    let rows = stmt.query_map([], |r| {
        let tags = Tags {
            title: r.get(1)?,
            artist: r.get(2)?,
            album: r.get(3)?,
            album_artist: r.get(4)?,
            track_no: r.get(5)?,
            disc_no: r.get(6)?,
        };
        Ok(Traits { id: r.get(0)?, tags, duration_ms: r.get(7)?, mtime: r.get(8)? })
    })?;
    rows.collect()
}

fn track_traits(conn: &Connection) -> rusqlite::Result<Vec<Traits>> {
    traits(conn, "tracks")
}

fn departed_traits(conn: &Connection) -> rusqlite::Result<Vec<Traits>> {
    traits(conn, &format!("departed_tracks WHERE {IS_COLLECTED}"))
}

/// What is worked out about a Track and kept by its id.
const PER_TRACK: [&str; 4] = ["audio_analysis", "lyrics_analysis", "lyrics_translation", "outlines"];

/// Hands everything saved for `old` to `new`, the same file at another path. What `new` already has stays.
/// The row of `old` is left for `delete_tracks`.
fn follow(conn: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    crate::db::follow_track(conn, old, new)?;
    for table in PER_TRACK {
        conn.execute(&format!("UPDATE OR IGNORE {table} SET track_id = ?2 WHERE track_id = ?1"), params![old, new])?;
    }
    if let Some(was) = get_track(conn, old)? {
        // A cover from the folder it left may have moved too; the Scan looked for one where the file is now.
        let old_folder = crate::local_ref::decode(old).and_then(|p| Path::new(p).parent());
        let cover = was.thumbnail_url.filter(|c| {
            !crate::local_ref::decode(c).is_some_and(|c| old_folder.is_some_and(|f| Path::new(c).starts_with(f)))
        });
        conn.execute(
            "UPDATE tracks SET added_at = MIN(added_at, ?2), thumbnail_url = COALESCE(thumbnail_url, ?3) WHERE id = ?1",
            params![new, was.added_at, cover],
        )?;
    }
    conn.execute("DELETE FROM departed_tracks WHERE id = ?1", params![old])?;
    Ok(())
}

/// Drops Tracks (and their analyses) for files that no longer exist. One in a Favorite or Playlist leaves its
/// description behind, to be recognised by if the file turns up elsewhere.
fn delete_tracks(conn: &Connection, ids: &[String]) -> rusqlite::Result<()> {
    for id in ids {
        conn.execute(
            &format!("INSERT OR REPLACE INTO departed_tracks ({TRAIT_COLUMNS}) SELECT {TRAIT_COLUMNS} FROM tracks WHERE id = ?1 AND {IS_COLLECTED}"),
            params![id],
        )?;
        conn.execute("DELETE FROM tracks WHERE id = ?1", params![id])?;
        for table in PER_TRACK {
            conn.execute(&format!("DELETE FROM {table} WHERE track_id = ?1"), params![id])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn store() -> LibraryStore {
        LibraryStore::new(Db::in_memory().unwrap())
    }

    fn version(store: &LibraryStore) -> i64 {
        store.db.with(|c| Ok::<_, rusqlite::Error>(scan_version(c))).unwrap()
    }

    fn set_version(store: &LibraryStore, v: i64) {
        store.db.with(|c| set_scan_version(c, v)).unwrap();
    }

    /// A row as an earlier version of the app left it, with a chosen timestamp.
    fn insert_track(store: &LibraryStore, id: &str, added_at: &str) {
        store
            .db
            .with(|c| {
                c.execute(
                    "INSERT INTO tracks (id, title, artist, added_at) VALUES (?1, 'A Song', 'An Artist', ?2)",
                    params![id, added_at],
                )
            })
            .unwrap();
    }

    fn sample_track(id: &str) -> TrackSummary {
        TrackSummary {
            id: id.to_string(),
            title: "A Test Song".to_string(),
            artist: "Test Artist".to_string(),
            album: Some("Test Album".to_string()),
            duration_ms: Some(180_000),
            thumbnail_url: Some("https://example.com/thumb.jpg".to_string()),
        }
    }

    /// Scripted filesystem: per folder, either a walk error or `(name, mtime)`
    /// files. Records every `read` so tests can assert what was re-read.
    #[derive(Default)]
    struct FakeScanner {
        folders: RefCell<HashMap<String, Result<Vec<(String, i64)>, String>>>,
        doubtful: RefCell<Vec<PathBuf>>,
        reads: RefCell<Vec<String>>,
        cover: RefCell<Option<String>>,
    }

    impl FakeScanner {
        fn with(folder: &str, files: &[(&str, i64)]) -> Self {
            let s = FakeScanner::default();
            s.set(folder, files);
            s
        }
        fn set(&self, folder: &str, files: &[(&str, i64)]) {
            self.folders
                .borrow_mut()
                .insert(folder.to_string(), Ok(files.iter().map(|(n, m)| (n.to_string(), *m)).collect()));
        }
        fn unmount(&self, folder: &str) {
            self.folders.borrow_mut().insert(folder.to_string(), Err(format!("{folder} is not available")));
        }
        fn take_reads(&self) -> Vec<String> {
            std::mem::take(&mut *self.reads.borrow_mut())
        }
        fn id(folder: &str, name: &str) -> String {
            crate::local_ref::encode(format!("{folder}/{name}"))
        }
    }

    impl FolderScanner for FakeScanner {
        fn walk(&self, folder: &str) -> Result<Walked, String> {
            self.folders.borrow()[folder].clone().map(|files| Walked {
                doubtful: self.doubtful.borrow().clone(),
                files: files
                    .into_iter()
                    .map(|(name, mtime)| Found {
                        id: FakeScanner::id(folder, &name),
                        mtime,
                        path: PathBuf::from(format!("{folder}/{name}")),
                    })
                    .collect(),
            })
        }
        fn read(&self, _folder: &str, found: &Found) -> Result<Option<ScannedTrack>, String> {
            self.reads.borrow_mut().push(found.id.clone());
            let name = found.path.file_name().unwrap().to_string_lossy().to_string();
            let mut track = sample_track(&found.id);
            track.title = name;
            track.thumbnail_url = self.cover.borrow().clone();
            Ok(Some(ScannedTrack { track, album_artist: Some("Band".into()), track_no: Some(2), disc_no: Some(1), year: Some(2001) }))
        }
    }

    fn titles(store: &LibraryStore) -> Vec<String> {
        let mut t: Vec<_> = store.list_tracks().unwrap().into_iter().map(|t| t.title).collect();
        t.sort();
        t
    }

    // ---------- tracks ----------

    #[test]
    fn tracks_list_newest_first() {
        let store = store();
        insert_track(&store, "vid1", "2026-01-01T00:00:00Z");
        insert_track(&store, "vid2", "2099-01-01T00:00:00Z");
        let tracks = store.list_tracks().unwrap();
        assert_eq!((tracks[0].id.as_str(), tracks[1].id.as_str()), ("vid2", "vid1"));
    }

    // ---------- folders ----------

    #[test]
    fn folder_stats_count_each_folders_tracks() {
        let store = store();
        let scanner = FakeScanner::with("/a", &[("one.mp3", 1), ("two.mp3", 1)]);
        scanner.set("/b", &[]);
        store.add_folder("/a", &scanner).unwrap();
        store.add_folder("/b", &scanner).unwrap();
        assert_eq!(
            store.folder_stats().unwrap(),
            vec![FolderInfo { path: "/a".into(), tracks: 2 }, FolderInfo { path: "/b".into(), tracks: 0 }]
        );
    }

    #[test]
    fn adding_the_same_folder_twice_is_a_no_op() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[]);
        store.add_folder("/m", &scanner).unwrap();
        store.add_folder("/m", &scanner).unwrap();
        assert_eq!(store.list_folders().unwrap(), vec!["/m".to_string()]);
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_not_registered() {
        let store = store();
        let scanner = FakeScanner::default();
        scanner.unmount("/gone");
        assert!(matches!(store.add_folder("/gone", &scanner), Err(StoreError::Scanner(_))));
        assert!(store.list_folders().unwrap().is_empty());
    }

    #[test]
    fn removing_a_folder_drops_only_its_tracks_and_their_analyses() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1)]);
        scanner.set("/n", &[("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        store.add_folder("/n", &scanner).unwrap();
        store
            .db
            .with(|c| {
                c.execute("INSERT INTO audio_analysis (track_id, bass_db, mid_db, treble_db, overall_db, created_at) VALUES ('local:/m/a.flac', 0, 0, 0, 0, 'x')", [])
            })
            .unwrap();

        store.remove_folder("/m").unwrap();

        assert_eq!(store.list_folders().unwrap(), vec!["/n".to_string()]);
        assert_eq!(titles(&store), vec!["b.flac".to_string()]);
        let analyses: i64 = store.db.with(|c| c.query_row("SELECT COUNT(*) FROM audio_analysis", [], |r| r.get(0))).unwrap();
        assert_eq!(analyses, 0);
    }

    // ---------- Scan ----------

    #[test]
    fn a_changed_file_is_refreshed_in_place_and_an_unchanged_one_is_not_read() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 10), ("b.flac", 10)]);
        let first = store.add_folder("/m", &scanner).unwrap();
        assert_eq!((first.added, first.updated), (2, 0));
        store.scan_all(&scanner).unwrap(); // brings the library up to the current scan version
        scanner.take_reads();

        scanner.set("/m", &[("a.flac", 20), ("b.flac", 10)]);
        let report = store.scan_all(&scanner).unwrap();

        assert_eq!((report.summary.added, report.summary.updated, report.summary.total), (0, 1, 2));
        assert_eq!(scanner.take_reads(), vec!["local:/m/a.flac".to_string()]);
        let row = store.list_tracks().unwrap().into_iter().find(|t| t.title == "a.flac").unwrap();
        assert_eq!((row.track_no, row.year), (Some(2), Some(2001)));
        assert_eq!(store.track_count().unwrap(), 2);
    }

    #[test]
    fn a_stale_scan_version_rereads_every_file_once() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 10), ("b.flac", 10)]);
        store.add_folder("/m", &scanner).unwrap();
        assert_eq!(version(&store), 0, "add_folder never marks the version");
        scanner.take_reads();

        let upgrade = store.scan_all(&scanner).unwrap();
        assert_eq!((upgrade.summary.added, upgrade.summary.updated), (0, 2));
        assert_eq!(scanner.take_reads().len(), 2);
        assert_eq!(version(&store), SCAN_VERSION);

        store.scan_all(&scanner).unwrap();
        assert!(scanner.take_reads().is_empty());
    }

    #[test]
    fn a_vanished_file_is_removed() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();

        scanner.set("/m", &[("b.flac", 1)]);
        let report = store.scan_all(&scanner).unwrap();

        assert_eq!((report.summary.removed, report.summary.total), (1, 1));
        assert_eq!(titles(&store), vec!["b.flac".to_string()]);
    }

    #[test]
    fn an_unreadable_folder_keeps_its_tracks_and_leaves_the_version_alone() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        store.scan_all(&scanner).unwrap();
        assert_eq!(version(&store), SCAN_VERSION);
        set_version(&store, SCAN_VERSION - 1);

        scanner.unmount("/m");
        let report = store.scan_all(&scanner).unwrap();

        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.summary.removed, 0);
        assert_eq!(store.track_count().unwrap(), 1);
        assert_eq!(version(&store), SCAN_VERSION - 1, "a skipped folder must not mark the scan complete");
    }

    #[test]
    fn a_folder_that_turns_up_empty_keeps_its_tracks_and_analyses() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        store
            .db
            .with(|c| {
                c.execute_batch(
                    "INSERT INTO audio_analysis (track_id, bass_db, mid_db, treble_db, overall_db, created_at)
                         VALUES ('local:/m/a.flac', 0, 0, 0, 0, 'x');
                     INSERT INTO lyrics_analysis (track_id, vibe_summary, annotations, lines, model, created_at)
                         VALUES ('local:/m/a.flac', 'Upbeat.', '[]', '[]', 'qwen3:8b', 'x');
                     INSERT INTO lyrics_translation (track_id, lines, translations, model, created_at)
                         VALUES ('local:/m/a.flac', '[]', '[]', 'qwen3:8b', 'x');",
                )
            })
            .unwrap();

        scanner.set("/m", &[]); // the drive is not mounted: its mount point is an empty folder
        let report = store.scan_all(&scanner).unwrap();

        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.summary.removed, 0);
        assert_eq!(titles(&store), vec!["a.flac", "b.flac"]);
        for table in ["audio_analysis", "lyrics_analysis", "lyrics_translation"] {
            let rows: i64 = store.db.with(|c| c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))).unwrap();
            assert_eq!(rows, 1, "{table}");
        }

        // Mounted again: nothing was lost, so nothing is new.
        scanner.set("/m", &[("a.flac", 1), ("b.flac", 1)]);
        let back = store.scan_all(&scanner).unwrap();
        assert!(back.failed.is_empty());
        assert_eq!((back.summary.added, back.summary.removed), (0, 0));
    }

    #[test]
    fn only_tracks_under_a_doubtful_subfolder_are_kept() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1), ("usb/c.flac", 1), ("usb2/d.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        store.scan_all(&scanner).unwrap();

        // b and d were deleted; c is on a drive that isn't mounted ("usb2" only looks like "usb").
        scanner.set("/m", &[("a.flac", 1)]);
        scanner.doubtful.replace(vec![PathBuf::from("/m/usb")]);
        let report = store.scan_all(&scanner).unwrap();

        assert!(report.failed.is_empty());
        assert_eq!((report.summary.removed, report.summary.kept), (2, 1));
        assert_eq!(titles(&store), vec!["a.flac", "c.flac"]);
    }

    #[test]
    fn a_kept_track_missed_by_an_upgrade_scan_is_read_when_it_returns() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("usb/c.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        assert!(version(&store) < SCAN_VERSION);

        scanner.set("/m", &[("a.flac", 1)]);
        scanner.doubtful.replace(vec![PathBuf::from("/m/usb")]);
        store.scan_all(&scanner).unwrap();
        assert_eq!(version(&store), SCAN_VERSION);
        scanner.take_reads();

        scanner.set("/m", &[("a.flac", 1), ("usb/c.flac", 1)]);
        scanner.doubtful.take();
        store.scan_all(&scanner).unwrap();
        assert_eq!(scanner.take_reads(), vec!["local:/m/usb/c.flac".to_string()]);
    }

    #[test]
    fn one_failed_folder_does_not_stop_the_others_or_mark_the_version() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1)]);
        scanner.set("/n", &[("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        store.add_folder("/n", &scanner).unwrap();

        scanner.unmount("/m");
        scanner.set("/n", &[("b.flac", 1), ("c.flac", 1)]);
        let report = store.scan_all(&scanner).unwrap();

        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, "/m");
        assert_eq!(report.summary.added, 1);
        assert_eq!(titles(&store), vec!["a.flac", "b.flac", "c.flac"]);
        assert_eq!(version(&store), 0);
    }

    #[test]
    fn a_rescan_that_finds_no_cover_keeps_the_one_already_set() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        store.set_thumbnail(&["local:/m/a.flac".to_string()], "local:/covers/x.jpg").unwrap();

        scanner.set("/m", &[("a.flac", 2)]);
        store.scan_all(&scanner).unwrap();

        let row = store.list_tracks().unwrap().remove(0);
        assert_eq!(row.thumbnail_url.as_deref(), Some("local:/covers/x.jpg"));
    }

    fn many(n: usize) -> Vec<(String, i64)> {
        (0..n).map(|i| (format!("t{i:03}"), 1)).collect()
    }

    fn set_many(scanner: &FakeScanner, n: usize) {
        let files = many(n);
        let refs: Vec<(&str, i64)> = files.iter().map(|(s, m)| (s.as_str(), *m)).collect();
        scanner.set("/m", &refs);
    }

    #[test]
    fn a_failed_chunk_rolls_back_alone_and_the_next_scan_resumes_where_it_stopped() {
        let store = store();
        let scanner = FakeScanner::default();
        set_many(&scanner, 450);
        set_version(&store, SCAN_VERSION); // so resuming is by mtime, not a full re-read
        // The write of t300 (second chunk) fails.
        store
            .db
            .with(|c| {
                c.execute_batch(
                    "CREATE TRIGGER boom BEFORE INSERT ON tracks WHEN NEW.title = 't300'
                     BEGIN SELECT RAISE(ABORT, 'boom'); END;",
                )
            })
            .unwrap();

        let err = store.add_folder("/m", &scanner).unwrap_err();
        assert!(matches!(err, StoreError::Sqlite(_)));
        assert_eq!(store.track_count().unwrap(), 200, "first chunk committed, failed chunk rolled back");

        store.db.with(|c| c.execute_batch("DROP TRIGGER boom")).unwrap();
        scanner.take_reads();
        let resumed = store.add_folder("/m", &scanner).unwrap();

        assert_eq!((resumed.added, resumed.updated, resumed.total), (250, 0, 450));
        assert_eq!(scanner.take_reads().len(), 250, "the 200 committed files are not read again");
        assert_eq!(store.track_count().unwrap(), 450);
    }

    #[test]
    fn a_scanner_failure_on_one_file_fails_the_folder() {
        struct Broken;
        impl FolderScanner for Broken {
            fn walk(&self, _: &str) -> Result<Walked, String> {
                let files = vec![Found { id: "local:/m/a".into(), mtime: 1, path: PathBuf::from("/m/a") }];
                Ok(Walked { files, ..Default::default() })
            }
            fn read(&self, _: &str, _: &Found) -> Result<Option<ScannedTrack>, String> {
                Err("unreadable".into())
            }
        }
        let store = store();
        assert!(matches!(store.add_folder("/m", &Broken), Err(StoreError::Scanner(_))));
        assert_eq!(store.track_count().unwrap(), 0);
    }

    // ---------- moved files ----------

    /// Hearts a Track, puts it in a playlist after "local:/other", and saves an analysis and a translation.
    fn collect(store: &LibraryStore, id: &str) {
        store
            .db
            .with(|c| {
                crate::db::set_favorite(c, id, true)?;
                let list = crate::db::create_playlist(c, "Mix")?;
                crate::db::add_to_playlist(c, list, &["local:/other".into(), id.into()])?;
                c.execute("INSERT INTO audio_analysis (track_id, bass_db, mid_db, treble_db, overall_db, created_at) VALUES (?1, 0, 0, 0, 0, 'x')", [id])?;
                c.execute("INSERT INTO lyrics_translation (track_id, lines, translations, model, created_at) VALUES (?1, '[]', '[]', 'm', 'x')", [id])
            })
            .unwrap();
    }

    fn collected(store: &LibraryStore) -> (Vec<String>, Vec<String>, Vec<String>) {
        store
            .db
            .with(|c| {
                let analysed = c
                    .prepare("SELECT track_id FROM audio_analysis UNION ALL SELECT track_id FROM lyrics_translation")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok::<_, rusqlite::Error>((crate::db::list_favorite_ids(c)?, crate::db::list_playlists(c)?.remove(0).track_ids, analysed))
            })
            .unwrap()
    }

    #[test]
    fn a_saved_waveform_lasts_as_long_as_its_file_is_the_same_and_moves_with_it() {
        use crate::db::{get_outline, save_outline};
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        let o = crate::audio::stream::Outline { peaks: vec![0.0, 0.2, 1.0], seconds: 61.5 };
        let get = |id: &str, mtime, size| store.db.with(|c| get_outline(c, id, mtime, size)).unwrap();
        for id in ["local:/m/a.flac", "local:/elsewhere.flac"] {
            store.db.with(|c| save_outline(c, id, 7, 9, &o)).unwrap();
        }
        assert_eq!(get("local:/m/a.flac", 7, 9), Some(o.clone()));
        assert_eq!((get("local:/m/a.flac", 8, 9), get("local:/m/a.flac", 7, 10)), (None, None));
        assert_eq!(get("local:/elsewhere.flac", 7, 9), None, "not in the library");
        store.db.with(|c| follow(c, "local:/m/a.flac", "local:/m/b.flac")).unwrap();
        assert_eq!(get("local:/m/b.flac", 7, 9), Some(o));
        store.db.with(|c| delete_tracks(c, &["local:/m/b.flac".into()])).unwrap();
        assert_eq!(get("local:/m/b.flac", 7, 9), None);
    }

    fn assert_all_at(store: &LibraryStore, id: &str) {
        let id = id.to_string();
        assert_eq!(collected(store), (vec![id.clone()], vec!["local:/other".into(), id.clone()], vec![id.clone(), id]));
    }

    #[test]
    fn a_moved_file_keeps_its_heart_playlist_place_and_analyses() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        collect(&store, "local:/m/a.flac");
        store.set_thumbnail(&["local:/m/a.flac".to_string()], "local:/covers/x.jpg").unwrap();
        store.db.with(|c| c.execute("UPDATE tracks SET added_at = '2020-01-01T00:00:00Z' WHERE title = 'a.flac'", [])).unwrap();

        scanner.set("/m", &[("sub/a.flac", 1), ("b.flac", 1)]);
        let s = store.scan_all(&scanner).unwrap().summary;

        assert_eq!((s.moved, s.added, s.removed, s.kept), (1, 0, 0, 0));
        assert_all_at(&store, "local:/m/sub/a.flac");
        let row = store.list_tracks().unwrap().pop().unwrap();
        assert_eq!((row.id.as_str(), row.added_at.as_str()), ("local:/m/sub/a.flac", "2020-01-01T00:00:00Z"));
        assert_eq!(row.thumbnail_url.as_deref(), Some("local:/covers/x.jpg"));
    }

    #[test]
    fn a_renamed_file_without_tags_is_known_by_its_mtime() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 7), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        collect(&store, "local:/m/a.flac");

        scanner.set("/m", &[("z.flac", 7), ("b.flac", 1)]); // the scripted title is the file name
        assert_eq!(store.scan_all(&scanner).unwrap().summary.moved, 1);
        assert_all_at(&store, "local:/m/z.flac");
    }

    #[test]
    fn a_file_moved_between_folders_is_followed_whichever_is_scanned_first() {
        for (from, to) in [("/m", "/n"), ("/n", "/m")] {
            let store = store();
            let scanner = FakeScanner::with(from, &[("a.flac", 1), ("b.flac", 1)]);
            scanner.set(to, &[("c.flac", 1)]);
            store.add_folder("/m", &scanner).unwrap();
            store.add_folder("/n", &scanner).unwrap();
            collect(&store, &FakeScanner::id(from, "a.flac"));

            scanner.set(from, &[("b.flac", 1)]);
            scanner.set(to, &[("a.flac", 1), ("c.flac", 1)]);
            let s = store.scan_all(&scanner).unwrap().summary;
            assert_eq!((s.moved, s.added, s.removed), (1, 0, 0));
            assert_all_at(&store, &FakeScanner::id(to, "a.flac"));
        }
    }

    #[test]
    fn a_library_moved_to_a_new_folder_is_followed_in_either_order() {
        for remove_first in [true, false] {
            let store = store();
            let scanner = FakeScanner::with("/old", &[("a.flac", 1), ("b.flac", 1)]);
            scanner.set("/new", &[("a.flac", 1), ("b.flac", 1)]);
            store.add_folder("/old", &scanner).unwrap();
            collect(&store, "local:/old/a.flac");
            if remove_first {
                store.remove_folder("/old").unwrap();
                store.add_folder("/new", &scanner).unwrap();
            } else {
                store.add_folder("/new", &scanner).unwrap();
                store.remove_folder("/old").unwrap();
            }
            let (hearts, list, analysed) = collected(&store);
            assert_eq!(hearts, ["local:/new/a.flac"]);
            assert_eq!(list, ["local:/other", "local:/new/a.flac"]);
            // Analyses go with a removed folder, unless the music is already there again.
            assert_eq!(analysed.len(), if remove_first { 0 } else { 2 });
            let departed: i64 = store.db.with(|c| c.query_row("SELECT COUNT(*) FROM departed_tracks", [], |r| r.get(0))).unwrap();
            assert_eq!(departed, 0);
        }
    }

    #[test]
    fn a_file_that_returns_elsewhere_in_a_later_scan_gets_its_heart_back() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        collect(&store, "local:/m/a.flac");
        scanner.set("/m", &[("b.flac", 1)]);
        assert_eq!(store.scan_all(&scanner).unwrap().summary.removed, 1);

        scanner.set("/m", &[("b.flac", 1), ("sub/a.flac", 9)]);
        let s = store.scan_all(&scanner).unwrap().summary;
        assert_eq!((s.added, s.moved), (1, 0));
        assert_eq!(collected(&store).0, ["local:/m/sub/a.flac"]);
    }

    #[test]
    fn emptying_a_subfolder_moves_its_tracks_only_when_the_same_files_turn_up() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("old/a.flac", 1), ("old/b.flac", 2), ("c.flac", 3)]);
        store.add_folder("/m", &scanner).unwrap();
        collect(&store, "local:/m/old/a.flac");

        // "old" is still there, empty, like an unmounted drive. b is a newer copy, so the first may well return.
        scanner.set("/m", &[("new/a.flac", 1), ("new/b.flac", 9), ("c.flac", 3)]);
        scanner.doubtful.replace(vec![PathBuf::from("/m/old")]);
        let s = store.scan_all(&scanner).unwrap().summary;
        assert_eq!((s.moved, s.added, s.removed, s.kept), (1, 1, 0, 1));
        assert_all_at(&store, "local:/m/new/a.flac");
        assert_eq!(titles(&store), ["a.flac", "b.flac", "b.flac", "c.flac"]);
    }

    #[test]
    fn deleting_a_second_copy_hands_its_heart_to_the_first_without_repeating_it_in_a_playlist() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("copy/a.flac", 5)]);
        store.add_folder("/m", &scanner).unwrap();
        collect(&store, "local:/m/copy/a.flac");
        store.db.with(|c| crate::db::add_to_playlist(c, 1, &["local:/m/a.flac".into(), "local:/last".into()])).unwrap();

        scanner.set("/m", &[("a.flac", 1)]);
        let s = store.scan_all(&scanner).unwrap().summary;
        assert_eq!((s.moved, s.added, s.removed), (0, 0, 1));
        let (hearts, list, _) = collected(&store);
        assert_eq!(hearts, ["local:/m/a.flac"]);
        assert_eq!(list, ["local:/other", "local:/m/a.flac", "local:/last"]);
        let positions: Vec<i64> = store
            .db
            .with(|c| c.prepare("SELECT position FROM playlist_tracks ORDER BY position")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>())
            .unwrap();
        assert_eq!(positions, [0, 1, 2]);
    }

    #[test]
    fn a_deleted_file_does_not_hand_its_heart_to_a_different_new_song() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        collect(&store, "local:/m/a.flac");
        scanner.set("/m", &[("b.flac", 1), ("new.flac", 2)]); // the same length, but nothing else
        let s = store.scan_all(&scanner).unwrap().summary;
        assert_eq!((s.moved, s.added, s.removed), (0, 1, 1));
        assert_eq!(collected(&store).0, ["local:/m/a.flac"]);
    }

    // ---------- clear ----------

    #[test]
    fn clearing_wipes_tracks_folders_and_every_analysis_but_not_the_scan_version() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();
        insert_track(&store, "vid1", "2026-01-01T00:00:00Z");
        store.scan_all(&scanner).unwrap();
        store
            .db
            .with(|c| {
                c.execute_batch(
                    "INSERT INTO audio_analysis (track_id, bass_db, mid_db, treble_db, overall_db, created_at)
                         VALUES ('vid1', 0, 0, 0, 0, 'x');
                     INSERT INTO lyrics_analysis (track_id, vibe_summary, annotations, lines, model, created_at)
                         VALUES ('vid1', 'Upbeat.', '[]', '[]', 'qwen3:8b', 'x');
                     INSERT INTO lyrics_translation (track_id, lines, translations, model, created_at)
                         VALUES ('vid1', '[]', '[]', 'qwen3:8b', 'x');",
                )
            })
            .unwrap();
        let rows = |table: &str| -> i64 {
            store.db.with(|c| c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))).unwrap()
        };
        assert_eq!((rows("tracks"), rows("library_folders")), (2, 1));
        assert_eq!((rows("audio_analysis"), rows("lyrics_analysis"), rows("lyrics_translation")), (1, 1, 1));

        store.clear().unwrap();

        for table in ["tracks", "library_folders", "audio_analysis", "lyrics_analysis", "lyrics_translation"] {
            assert_eq!(rows(table), 0, "{table}");
        }
        assert_eq!(version(&store), SCAN_VERSION);
        assert!(store.list_folders().unwrap().is_empty());
    }

    // ---------- grouping ----------

    #[test]
    fn the_library_groups_scanned_tracks_and_lists_albums_without_a_cover() {
        let store = store();
        let scanner = FakeScanner::with("/m", &[("a.flac", 1), ("b.flac", 1)]);
        store.add_folder("/m", &scanner).unwrap();

        let library = store.library().unwrap();
        assert_eq!(library.track_count(), 2);
        assert_eq!(library.albums.len(), 1);

        let missing = store.albums_missing_cover().unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].album, "Test Album");
        assert_eq!(missing[0].ids.len(), 2);

        *scanner.cover.borrow_mut() = Some("local:/covers/x.jpg".to_string());
        scanner.set("/m", &[("a.flac", 2), ("b.flac", 2)]);
        store.scan_all(&scanner).unwrap();
        assert!(store.albums_missing_cover().unwrap().is_empty());
    }
}
