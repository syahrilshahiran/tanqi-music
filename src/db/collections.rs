//! Favorites and playlists.

use super::*;

pub fn list_favorite_ids(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT track_id FROM favorites")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    rows.collect()
}

pub fn set_favorite(conn: &Connection, track_id: &str, favorite: bool) -> rusqlite::Result<()> {
    if favorite {
        conn.execute(
            "INSERT OR IGNORE INTO favorites (track_id, added_at) VALUES (?1, ?2)",
            rusqlite::params![track_id, chrono::Utc::now().to_rfc3339()],
        )?;
    } else {
        conn.execute("DELETE FROM favorites WHERE track_id = ?1", [track_id])?;
    }
    Ok(())
}

pub fn list_playlists(conn: &Connection) -> rusqlite::Result<Vec<Playlist>> {
    let mut lists: Vec<Playlist> = conn
        .prepare("SELECT id, name FROM playlists ORDER BY name COLLATE NOCASE, id")?
        .query_map([], |r| Ok(Playlist { id: r.get(0)?, name: r.get(1)?, track_ids: vec![] }))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare("SELECT playlist_id, track_id FROM playlist_tracks ORDER BY playlist_id, position")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (id, track_id) = row?;
        if let Some(list) = lists.iter_mut().find(|l| l.id == id) {
            list.track_ids.push(track_id);
        }
    }
    Ok(lists)
}

pub fn create_playlist(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO playlists (name, created_at) VALUES (?1, ?2)",
        rusqlite::params![name, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn rename_playlist(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE playlists SET name = ?1 WHERE id = ?2", rusqlite::params![name, id])?;
    Ok(())
}

pub fn delete_playlist(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])?;
    conn.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
    Ok(())
}

/// Appends the tracks that aren't already in the playlist, in order.
pub fn add_to_playlist(conn: &Connection, id: i64, track_ids: &[String]) -> rusqlite::Result<()> {
    let mut next: i64 = conn.query_row(
        "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
        [id],
        |r| r.get(0),
    )?;
    for track_id in track_ids {
        let present: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2)",
            rusqlite::params![id, track_id],
            |r| r.get(0),
        )?;
        if !present {
            conn.execute(
                "INSERT INTO playlist_tracks (playlist_id, position, track_id) VALUES (?1, ?2, ?3)",
                rusqlite::params![id, next, track_id],
            )?;
            next += 1;
        }
    }
    Ok(())
}

pub fn remove_from_playlist(conn: &Connection, id: i64, position: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND position = ?2", rusqlite::params![id, position])?;
    conn.execute(
        "UPDATE playlist_tracks SET position = position - 1 WHERE playlist_id = ?1 AND position > ?2",
        rusqlite::params![id, position],
    )?;
    Ok(())
}

/// Points everything the user said about `old` at `new`, for a file that moved. An entry that would repeat a
/// Track in its playlist is dropped.
pub fn follow_track(conn: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE OR IGNORE favorites SET track_id = ?2 WHERE track_id = ?1", [old, new])?;
    conn.execute("DELETE FROM favorites WHERE track_id = ?1", [old])?;
    conn.execute(
        "UPDATE playlist_tracks SET track_id = ?2 WHERE track_id = ?1
             AND playlist_id NOT IN (SELECT playlist_id FROM playlist_tracks WHERE track_id = ?2)",
        [old, new],
    )?;
    let repeats: Vec<(i64, i64)> = conn
        .prepare("SELECT playlist_id, position FROM playlist_tracks WHERE track_id = ?1")?
        .query_map([old], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, position) in repeats {
        remove_from_playlist(conn, id, position)?;
    }
    Ok(())
}

/// Moves the entry at `from` to sit at `to`; the ones between shift by one to make room.
pub fn move_in_playlist(conn: &Connection, id: i64, from: i64, to: i64) -> rusqlite::Result<()> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1", [id], |r| r.get(0))?;
    if !(0..count).contains(&from) || !(0..count).contains(&to) {
        return Ok(());
    }
    conn.execute(
        "UPDATE playlist_tracks
         SET position = CASE WHEN position = ?2 THEN ?3 WHEN ?2 < ?3 THEN position - 1 ELSE position + 1 END
         WHERE playlist_id = ?1 AND position BETWEEN MIN(?2, ?3) AND MAX(?2, ?3)",
        rusqlite::params![id, from, to],
    )?;
    Ok(())
}
