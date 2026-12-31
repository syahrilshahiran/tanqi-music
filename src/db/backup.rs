//! Copies of the database, and starting from one when the database itself is damaged. Most of it can be made
//! again by a Scan; Favorites, Playlists, Headphone corrections and AI readings can't.

use super::*;
use std::path::PathBuf;

const DB_FILE: &str = "tanqi-music.db";
const KEEP: usize = 3;
const EVERY: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// What it took to open the database.
#[derive(Debug, PartialEq)]
pub enum Opened {
    AsUsual,
    /// It was damaged; this is the newest copy that wasn't.
    FromBackup,
    /// It was damaged and there was no good copy.
    Empty,
}

/// Opens the database in `dir`, making its schema current. A copy is made first when this version of the app has
/// not opened it before, in case that change goes wrong. A damaged database is set aside as `….damaged`.
/// Any other failure (no access, a full disk) is returned: the data is still there, so it must not be replaced.
pub fn open_or_recover(dir: &Path, backups: &Path) -> rusqlite::Result<(Connection, Opened)> {
    let damage = match open_checked(dir, backups) {
        Ok(conn) => return Ok((conn, Opened::AsUsual)),
        Err(e) if is_damage(&e) => e,
        Err(e) => return Err(e),
    };
    log::error!("the database is damaged ({damage}); it is kept as {DB_FILE}.damaged");
    set_aside(dir);
    for copy in copies(backups) {
        let restored = std::fs::copy(&copy, dir.join(DB_FILE)).is_ok() && init_db(dir).and_then(|c| verify(&c)).is_ok();
        if restored {
            return Ok((init_db(dir)?, Opened::FromBackup));
        }
        log::warn!("{} can't be used either", copy.display());
        remove_files(dir);
    }
    Ok((init_db(dir)?, Opened::Empty))
}

fn open_checked(dir: &Path, backups: &Path) -> rusqlite::Result<Connection> {
    let path = dir.join(DB_FILE);
    let this_version = format!("-{}.db", env!("CARGO_PKG_VERSION"));
    let new_here = !copies(backups).iter().any(|c| c.to_string_lossy().ends_with(&this_version));
    if new_here && path.exists() {
        // Opened as it is: `init_db` would already bring it up to date.
        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        if let Err(e) = back_up(&conn, backups) {
            if is_damage(&e) {
                return Err(e);
            }
            log::warn!("couldn't back up the database: {e}");
        }
    }
    init_db(dir)
}

/// Makes a copy if the newest one is over a week old. Reads through a connection of its own, so it holds nothing up.
pub fn back_up_if_due(dir: &Path, backups: &Path) -> rusqlite::Result<bool> {
    let age = copies(backups).first().and_then(|c| std::fs::metadata(c).ok()?.modified().ok()?.elapsed().ok());
    if age.is_some_and(|a| a < EVERY) {
        return Ok(false);
    }
    back_up(&open_reader(dir)?, backups)?;
    Ok(true)
}

/// Deletes every copy, and a damaged database set aside: data the user deleted must not live on in one.
pub fn forget_backups(dir: &Path, backups: &Path) {
    let damaged = ["", "-wal", "-shm"].map(|end| dir.join(format!("{DB_FILE}.damaged{end}"))).into_iter().filter(|p| p.exists());
    for copy in copies(backups).into_iter().chain(damaged) {
        if let Err(e) = std::fs::remove_file(&copy) {
            log::warn!("couldn't delete {}: {e}", copy.display());
        }
    }
}

/// Writes a copy, checked before and named only once whole, then drops the oldest beyond `KEEP`.
fn back_up(conn: &Connection, backups: &Path) -> rusqlite::Result<()> {
    // A damaged database must not push out the good copies.
    verify(conn)?;
    let _ = std::fs::create_dir_all(backups);
    let name = format!("{}-{}.db", chrono::Utc::now().format("%Y%m%dT%H%M%S%3f"), env!("CARGO_PKG_VERSION"));
    let partial = backups.join("partial");
    let _ = std::fs::remove_file(&partial);
    conn.execute("VACUUM INTO ?1", [partial.to_string_lossy()])?;
    if let Err(e) = std::fs::rename(&partial, backups.join(name)) {
        log::warn!("couldn't keep the database copy: {e}");
    }
    for old in copies(backups).into_iter().skip(KEEP) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Newest first; the names start with the time.
fn copies(backups: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> =
        std::fs::read_dir(backups).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "db")).collect();
    found.sort();
    found.reverse();
    found
}

fn verify(conn: &Connection) -> rusqlite::Result<()> {
    let answer: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if answer == "ok" {
        return Ok(());
    }
    Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT), Some(answer)))
}

fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
}

fn set_aside(dir: &Path) {
    // The -wal goes along: it can hold the latest changes.
    for end in ["", "-wal", "-shm"] {
        let (from, to) = (dir.join(format!("{DB_FILE}{end}")), dir.join(format!("{DB_FILE}.damaged{end}")));
        let _ = std::fs::remove_file(&to);
        if from.exists() {
            if let Err(e) = std::fs::rename(&from, &to) {
                log::warn!("couldn't set {} aside: {e}", from.display());
            }
        }
    }
}

fn remove_files(dir: &Path) {
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(dir.join(format!("{DB_FILE}{end}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dirs(PathBuf);

    impl Dirs {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("tanqi-backup-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Dirs(dir)
        }
        fn backups(&self) -> PathBuf {
            self.0.join("backups")
        }
        fn open(&self) -> rusqlite::Result<(Connection, Opened)> {
            open_or_recover(&self.0, &self.backups())
        }
        fn damage(&self) {
            for end in ["-wal", "-shm"] {
                let _ = std::fs::remove_file(self.0.join(format!("{DB_FILE}{end}")));
            }
            std::fs::write(self.0.join(DB_FILE), vec![b'x'; 8192]).unwrap();
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn hearts(conn: &Connection) -> Vec<String> {
        list_favorite_ids(conn).unwrap()
    }

    #[test]
    fn a_damaged_database_is_replaced_by_the_newest_good_copy_and_kept_aside() {
        let d = Dirs::new();
        let (conn, how) = d.open().unwrap();
        assert_eq!(how, Opened::AsUsual);
        set_favorite(&conn, "a", true).unwrap();
        drop(conn);
        assert!(back_up_if_due(&d.0, &d.backups()).unwrap());
        assert!(!back_up_if_due(&d.0, &d.backups()).unwrap(), "one a week");
        // A newer copy that is itself no good.
        std::fs::write(d.backups().join("99990101T000000000-9.db"), "junk").unwrap();

        d.damage();
        let (conn, how) = d.open().unwrap();
        assert_eq!((how, hearts(&conn)), (Opened::FromBackup, vec!["a".to_string()]));
        assert_eq!(std::fs::read(d.0.join("tanqi-music.db.damaged")).unwrap(), vec![b'x'; 8192]);
        drop(conn);
        assert_eq!(d.open().unwrap().1, Opened::AsUsual);
    }

    #[test]
    fn a_damaged_database_without_a_copy_starts_empty() {
        let d = Dirs::new();
        d.damage();
        let (conn, how) = d.open().unwrap();
        assert_eq!((how, hearts(&conn).len()), (Opened::Empty, 0));
    }

    #[test]
    fn a_database_that_only_cannot_be_opened_is_left_alone() {
        let d = Dirs::new();
        std::fs::create_dir(d.0.join(DB_FILE)).unwrap();
        assert!(d.open().is_err());
        assert!(d.0.join(DB_FILE).is_dir() && !d.0.join("tanqi-music.db.damaged").exists());
    }

    #[test]
    fn a_new_version_copies_the_database_before_changing_it() {
        let d = Dirs::new();
        let old = Connection::open(d.0.join(DB_FILE)).unwrap();
        old.execute_batch("CREATE TABLE saved_tracks (id TEXT PRIMARY KEY, video_id TEXT, title TEXT, artist TEXT, album TEXT, duration_ms INTEGER, thumbnail_url TEXT, saved_at TEXT, album_artist TEXT, track_no INTEGER, disc_no INTEGER, year INTEGER, root TEXT, mtime INTEGER)").unwrap();
        drop(old);
        drop(d.open().unwrap());
        let made = copies(&d.backups());
        assert_eq!(made.len(), 1);
        let copy = Connection::open(&made[0]).unwrap();
        assert!(copy.prepare("SELECT saved_at FROM saved_tracks").is_ok(), "as it was");
        drop(d.open().unwrap());
        assert_eq!(copies(&d.backups()).len(), 1, "once per version");
    }

    #[test]
    fn only_the_newest_copies_are_kept_and_deleting_data_forgets_them() {
        let d = Dirs::new();
        let (conn, _) = d.open().unwrap();
        for n in 0..5 {
            std::fs::create_dir_all(d.backups()).unwrap();
            std::fs::write(d.backups().join(format!("2020010{n}T000000000-0.db")), "old").unwrap();
        }
        back_up(&conn, &d.backups()).unwrap();
        let kept: Vec<String> = copies(&d.backups()).iter().map(|p| p.file_name().unwrap().to_string_lossy()[..8].to_string()).collect();
        assert_eq!(kept.len(), KEEP);
        assert_eq!(kept[1..], ["20200104", "20200103"]);
        let damaged = d.0.join("tanqi-music.db.damaged");
        std::fs::write(&damaged, "x").unwrap();
        forget_backups(&d.0, &d.backups());
        assert!(copies(&d.backups()).is_empty() && !damaged.exists());
    }
}
