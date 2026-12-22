//! Reading local world favorites and importing visit history from VRCX.
//!
//! VRCX keeps its game log in `%APPDATA%\VRCX\VRCX.sqlite3`, in a table called
//! `gamelog_location` with one row per room entry. Years of that history is
//! worth far more than what this app can build by itself, so it is imported
//! into `world_visits` rather than kept in a parallel table.
//!
//! Three things about that table are not obvious and all three matter:
//!
//! * `created_at` is when the room was **entered**, not when it was left. The
//!   exit is `created_at + time`, and `time` is in milliseconds.
//! * `created_at` is **UTC** (`...Z`), while our own visits are local
//!   wall-clock with no offset, because that is what the VRChat log prints.
//!   Converting is not cosmetic: without it the same visit imported once from
//!   VRCX and once from the log would not collide on `UNIQUE (world_id,
//!   entered_at)` and every visit would be counted twice.
//! * VRCX names are not reliable enough to overwrite the library: it stores
//!   `Wither | 萎える` where VRChat itself reports `Wither ｜ 萎える`, and
//!   fullwidth/halfwidth differences are common. Imported names only fill a
//!   blank.
//!
//! Both readers use normal SQLite locking and read-only connections. Never
//! copy live database files: the WAL can change between individual copies.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveDateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

/// Whether there is a VRCX database to import from.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VrcxStatus {
    pub found: bool,
    pub path: Option<String>,
    /// Visits already brought in by an earlier import.
    pub imported_visits: i64,
}

/// What an import would do, so the UI can show numbers before committing.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VrcxPreview {
    pub path: String,
    /// Rows in `gamelog_location`, including ones that cannot be used.
    pub rows_total: i64,
    /// Rows with a usable world id and location.
    pub rows_usable: i64,
    /// Distinct worlds among the usable rows.
    pub worlds: i64,
    pub first_at: Option<String>,
    pub last_at: Option<String>,
    /// Sum of the known durations.
    pub total_ms: i64,
    /// Usable rows that are not in this library yet.
    pub new_visits: i64,
    /// Rows already recorded from the log where VRCX knows the length and we
    /// do not — the visits an import actually improves.
    pub backfilled: i64,
    /// Rows already stored with the same length, which change nothing.
    pub unchanged: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct VrcxReport {
    pub rows_total: i64,
    pub rows_usable: i64,
    pub inserted: i64,
    pub backfilled: i64,
    pub unchanged: i64,
    /// Rows that collided with each other after conversion to local time.
    pub skipped: i64,
    pub total_ms: i64,
}

/// One usable row, already converted to our local wall-clock form.
#[derive(Debug, Clone)]
struct Visit {
    world_id: String,
    world_name: String,
    location: String,
    entered_at: String,
    duration_ms: Option<i64>,
}

#[derive(Debug)]
struct RawRow {
    created_at: String,
    location: Option<String>,
    world_id: Option<String>,
    world_name: Option<String>,
    time: Option<i64>,
}

/// Locate VRCX's database, honouring the override VRCX itself supports.
///
/// `VRCX_DatabaseLocation` in `VRCX.json` is how a user points VRCX at a
/// database on another drive; if they did that, the default path does not
/// exist at all. Reading the config first means the import finds the same file
/// VRCX is actually using.
pub fn find_database() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    let appdata = appdata.trim();
    if appdata.is_empty() {
        return None;
    }
    let folder = Path::new(appdata).join("VRCX");
    let config = folder.join("VRCX.json");
    if let Ok(text) = std::fs::read_to_string(&config) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(custom) = value
                .get("VRCX_DatabaseLocation")
                .and_then(|value| value.as_str())
            {
                let custom = custom.trim();
                if !custom.is_empty() && Path::new(custom).exists() {
                    return Some(PathBuf::from(custom));
                }
            }
        }
    }
    let path = folder.join("VRCX.sqlite3");
    path.exists().then_some(path)
}

/// The path to use: the one the caller picked, or the detected one.
fn resolve(path: Option<&str>) -> Result<PathBuf, String> {
    if let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if !path.exists() {
            return Err(format!("There is no file at {}", path.display()));
        }
        return Ok(path);
    }
    find_database().ok_or_else(|| {
        "VRCX's database was not found. Select VRCX.sqlite3 or a SQLite backup.".to_string()
    })
}

pub fn status(connection: &Connection) -> Result<VrcxStatus, String> {
    let path = find_database();
    Ok(VrcxStatus {
        found: path.is_some(),
        path: path.map(|path| path.display().to_string()),
        imported_visits: imported_count(connection)?,
    })
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorldFavoriteCategory {
    name: String,
    world_ids: Vec<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorldFavorites {
    path: String,
    categories: Vec<WorldFavoriteCategory>,
}

pub fn world_favorites(path: Option<&Path>) -> Result<Option<WorldFavorites>, String> {
    let path = match path {
        Some(path) => path.to_path_buf(),
        None => match find_database() {
            Some(path) => path,
            None => return Ok(None),
        },
    };
    let categories = read_favorite_categories(&path)
        .map_err(|error| read_error("VRCX world favorites", error))?;
    Ok(Some(WorldFavorites {
        path: path.display().to_string(),
        categories,
    }))
}

fn read_favorite_categories(path: &Path) -> rusqlite::Result<Vec<WorldFavoriteCategory>> {
    let connection = open_read_only(path)?;
    // VRCX derives local categories from memberships, not a separate table.
    let mut statement = connection.prepare(
        "SELECT DISTINCT group_name, world_id FROM favorite_world
             WHERE typeof(group_name) = 'text' AND typeof(world_id) = 'text'
             ORDER BY group_name COLLATE BINARY, world_id COLLATE BINARY",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    for row in rows {
        let (name, id) = row?;
        if !name.trim().is_empty() && crate::worlds::is_canonical_world_id(&id) {
            groups.entry(name).or_default().push(id);
        }
    }
    Ok(groups
        .into_iter()
        .map(|(name, world_ids)| WorldFavoriteCategory { name, world_ids })
        .collect())
}

/// Read the visits out of a VRCX database, without touching our own.
///
/// Drop missing or noncanonical world IDs and the `traveling` placeholder
/// VRCX writes while changing instances.
fn read_visits(path: &Path) -> Result<(Vec<Visit>, i64), String> {
    let rows = read_visit_rows(path).map_err(|error| read_error("VRCX's game log", error))?;
    let total = rows.len() as i64;
    Ok((rows.into_iter().filter_map(convert).collect(), total))
}

// Release the snapshot before timestamp conversion or any local library work.
fn read_visit_rows(path: &Path) -> rusqlite::Result<Vec<RawRow>> {
    let connection = open_read_only(path)?;
    let mut statement = connection.prepare(
        "SELECT created_at, location, world_id, world_name, time
         FROM gamelog_location ORDER BY id ASC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(RawRow {
            created_at: row.get(0)?,
            location: row.get(1)?,
            world_id: row.get(2)?,
            world_name: row.get(3)?,
            time: row.get(4)?,
        })
    })?;
    rows.collect()
}

fn convert(row: RawRow) -> Option<Visit> {
    let world_id = row.world_id?;
    if !crate::worlds::is_canonical_world_id(&world_id) {
        return None;
    }
    let location = row.location.unwrap_or_default();
    if location.trim().is_empty() || location.trim() == "traveling" {
        return None;
    }
    let entered_at = local_stamp(&row.created_at)?;
    // A non-positive length is either a visit still open (the newest row) or an
    // enter-and-leave; recording it as a known zero would be a lie.
    let duration_ms = row.time.filter(|ms| *ms > 0);
    Some(Visit {
        world_id,
        world_name: row.world_name.unwrap_or_default().trim().to_string(),
        location,
        entered_at,
        duration_ms,
    })
}

/// VRCX's UTC stamp in our local wall-clock form.
fn local_stamp(value: &str) -> Option<String> {
    let stamp = |naive: NaiveDateTime| {
        DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)
            .with_timezone(&Local)
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string()
    };
    if let Ok(utc) = DateTime::parse_from_rfc3339(value) {
        return Some(
            utc.with_timezone(&Local)
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string(),
        );
    }
    // Older VRCX builds wrote the same shape without the offset. Read it as UTC
    // rather than discarding the row.
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(value, format) {
            return Some(stamp(naive));
        }
    }
    None
}

fn open_read_only(path: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(std::time::Duration::from_millis(500))?;
    connection.pragma_update(None, "query_only", true)?;
    Ok(connection)
}

fn read_error(source: &str, error: rusqlite::Error) -> String {
    use rusqlite::ErrorCode;
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) =>
            "VRCX's database is busy. Try again, close VRCX temporarily, or select a backup.".into(),
        Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly | ErrorCode::PermissionDenied) =>
            format!("Could not open {source} for reading. Check file permissions or select a readable backup. ({error})"),
        _ => format!("Could not read {source}. Select a valid VRCX database or backup. ({error})"),
    }
}

/// Describe what an import would change, without changing anything.
pub fn preview(connection: &Connection, path: Option<&str>) -> Result<VrcxPreview, String> {
    let path = resolve(path)?;
    let (visits, rows_total) = read_visits(&path)?;
    let existing = existing_visits(connection)?;

    let mut worlds = HashSet::new();
    let mut first: Option<String> = None;
    let mut last: Option<String> = None;
    let mut total_ms = 0i64;
    let mut new_visits = 0i64;
    let mut backfilled = 0i64;
    let mut unchanged = 0i64;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for visit in &visits {
        if !seen.insert((visit.world_id.clone(), visit.entered_at.clone())) {
            continue;
        }
        worlds.insert(visit.world_id.clone());
        total_ms += visit.duration_ms.unwrap_or(0);
        if first.as_ref().map_or(true, |at| &visit.entered_at < at) {
            first = Some(visit.entered_at.clone());
        }
        if last.as_ref().map_or(true, |at| &visit.entered_at > at) {
            last = Some(visit.entered_at.clone());
        }
        match existing.get(&(visit.world_id.clone(), visit.entered_at.clone())) {
            None => new_visits += 1,
            Some(None) if visit.duration_ms.is_some() => backfilled += 1,
            Some(_) => unchanged += 1,
        }
    }
    Ok(VrcxPreview {
        path: path.display().to_string(),
        rows_total,
        rows_usable: visits.len() as i64,
        worlds: worlds.len() as i64,
        first_at: first,
        last_at: last,
        total_ms,
        new_visits,
        backfilled,
        unchanged,
    })
}

/// Every visit we already know, with its duration so a backfill can be spotted.
fn existing_visits(
    connection: &Connection,
) -> Result<HashMap<(String, String), Option<i64>>, String> {
    let mut statement = connection
        .prepare("SELECT world_id, entered_at, duration_ms FROM world_visits")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                row.get::<_, Option<i64>>(2)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut map = HashMap::new();
    for row in rows {
        let (key, duration) = row.map_err(|error| error.to_string())?;
        map.insert(key, duration);
    }
    Ok(map)
}

/// Import the history. Safe to run repeatedly: a visit that already exists is
/// only touched to fill in a duration it is missing.
pub fn import(connection: &Connection, path: Option<&str>) -> Result<VrcxReport, String> {
    let path = resolve(path)?;
    let (visits, rows_total) = read_visits(&path)?;
    let mut report = VrcxReport {
        rows_total,
        rows_usable: visits.len() as i64,
        ..Default::default()
    };

    // One transaction for the whole import: 13k rows one-by-one without it
    // would fsync per row.
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(|error| error.to_string())?;

    let outcome = (|| -> Result<(), String> {
        let mut statement = connection
            .prepare(
                "INSERT INTO world_visits (world_id, world_name, location, entered_at, duration_ms, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'vrcx')
                 ON CONFLICT(world_id, entered_at) DO UPDATE SET
                    duration_ms = COALESCE(world_visits.duration_ms, excluded.duration_ms),
                    world_name = CASE
                        WHEN world_visits.world_name = '' THEN excluded.world_name
                        ELSE world_visits.world_name
                    END",
            )
            .map_err(|error| error.to_string())?;

        // VRCX is unique on (created_at, location), but two rows can still land
        // on the same second after conversion to local time, and a duplicate key
        // inside one transaction would abort the whole import.
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for visit in &visits {
            if !seen.insert((visit.world_id.clone(), visit.entered_at.clone())) {
                report.skipped += 1;
                continue;
            }
            let before: Option<Option<i64>> = connection
                .query_row(
                    "SELECT duration_ms FROM world_visits WHERE world_id = ?1 AND entered_at = ?2",
                    rusqlite::params![visit.world_id, visit.entered_at],
                    |row| row.get(0),
                )
                .ok();
            statement
                .execute(rusqlite::params![
                    visit.world_id,
                    visit.world_name,
                    visit.location,
                    visit.entered_at,
                    visit.duration_ms
                ])
                .map_err(|error| error.to_string())?;
            match before {
                None => report.inserted += 1,
                // Already there with no length, and now it has one.
                Some(None) if visit.duration_ms.is_some() => report.backfilled += 1,
                Some(_) => report.unchanged += 1,
            }
            report.total_ms += visit.duration_ms.unwrap_or(0);
        }

        // The denormalized cache drives the "recently visited" sort, so it has
        // to catch up with history that predates this install.
        connection
            .execute(
                "UPDATE worlds SET last_visited_at = (
                    SELECT MAX(entered_at) FROM world_visits WHERE world_id = worlds.id
                 )
                 WHERE EXISTS (SELECT 1 FROM world_visits WHERE world_id = worlds.id)
                   AND (last_visited_at IS NULL OR last_visited_at < (
                        SELECT MAX(entered_at) FROM world_visits WHERE world_id = worlds.id
                   ))",
                [],
            )
            .map_err(|error| error.to_string())?;
        crate::db::refresh_visit_counts(connection)?;
        Ok(())
    })();

    match outcome {
        Ok(()) => {
            connection
                .execute_batch("COMMIT")
                .map_err(|error| error.to_string())?;
            Ok(report)
        }
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// Remove everything an import brought in, leaving log-recorded visits alone.
pub fn clear_imported(connection: &Connection) -> Result<i64, String> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    // Before deletion the imported rows still identify the affected worlds.
    // MAX returns NULL when no visits will remain.
    transaction
        .execute(
            "UPDATE worlds SET last_visited_at = (
                SELECT MAX(entered_at) FROM world_visits
                WHERE world_id = worlds.id AND source <> 'vrcx'
             ) WHERE id IN (SELECT world_id FROM world_visits WHERE source = 'vrcx')",
            [],
        )
        .map_err(|error| error.to_string())?;
    let removed = transaction
        .execute("DELETE FROM world_visits WHERE source = 'vrcx'", [])
        .map_err(|error| error.to_string())?;
    crate::db::refresh_visit_counts(&transaction)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(removed as i64)
}

/// How many imported visits are currently stored.
pub fn imported_count(connection: &Connection) -> Result<i64, String> {
    connection
        .query_row(
            "SELECT COUNT(*) FROM world_visits WHERE source = 'vrcx'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worlds::SAMPLE_WORLD_ID as WORLD_A;

    const WORLD_B: &str = "wrld_00000000-0000-4000-8000-00000000000b";
    const WORLD_C: &str = "wrld_00000000-0000-4000-8000-00000000000c";

    #[test]
    fn utc_stamps_become_local_wall_clock() {
        // The exact pair seen in a real pair of databases: VRCX wrote
        // 02:08:27Z and the log watcher wrote 19:08:27 the previous evening.
        let stamp = local_stamp("2026-11-29T02:08:27.000Z").unwrap();
        assert_eq!(stamp.len(), 19, "no offset, matching the log format");
        let parsed = NaiveDateTime::parse_from_str(&stamp, "%Y-%m-%dT%H:%M:%S").unwrap();
        let expected = DateTime::parse_from_rfc3339("2026-11-29T02:08:27.000Z")
            .unwrap()
            .with_timezone(&Local)
            .naive_local();
        assert_eq!(parsed, expected);
    }

    #[test]
    fn stamps_without_an_offset_are_read_as_utc() {
        let with_offset = local_stamp("2026-11-29T02:08:27.000Z").unwrap();
        let without = local_stamp("2026-11-29T02:08:27").unwrap();
        assert_eq!(with_offset, without);
    }

    #[test]
    fn unusable_rows_are_dropped() {
        let base = RawRow {
            created_at: "2026-11-29T02:08:27.000Z".into(),
            location: Some(format!("{WORLD_A}:1~region(us)")),
            world_id: Some(WORLD_A.into()),
            world_name: Some("  A World  ".into()),
            time: Some(60000),
        };
        let visit = convert(base).unwrap();
        assert_eq!(visit.world_name, "A World");
        assert_eq!(visit.duration_ms, Some(60000));

        // The placeholder VRCX writes while switching instances.
        let traveling = RawRow {
            created_at: "2026-11-29T02:08:27.000Z".into(),
            location: Some("traveling".into()),
            world_id: Some(WORLD_A.into()),
            world_name: None,
            time: None,
        };
        assert!(convert(traveling).is_none());

        // Not a world at all.
        let junk = RawRow {
            created_at: "2026-11-29T02:08:27.000Z".into(),
            location: Some(format!("{WORLD_A}:1")),
            world_id: Some(String::new()),
            world_name: None,
            time: None,
        };
        assert!(convert(junk).is_none());
    }

    #[test]
    fn an_open_session_has_no_duration() {
        let row = RawRow {
            created_at: "2026-11-29T02:08:27.000Z".into(),
            location: Some(format!("{WORLD_A}:1")),
            world_id: Some(WORLD_A.into()),
            world_name: Some("A".into()),
            time: Some(0),
        };
        assert_eq!(convert(row).unwrap().duration_ms, None);
    }

    fn source_fixture() -> (tempfile::TempDir, PathBuf, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("VRCX.sqlite3");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE favorite_world (group_name TEXT, world_id TEXT);
             CREATE TABLE gamelog_location (id INTEGER PRIMARY KEY, created_at TEXT,
                 location TEXT, world_id TEXT, world_name TEXT, time INTEGER);",
            )
            .unwrap();
        (dir, path, writer)
    }

    #[test]
    fn source_reader_is_query_only_with_a_short_lock_wait() {
        let (_dir, path, _writer) = source_fixture();
        let reader = open_read_only(&path).unwrap();
        assert!(reader.is_readonly("main").unwrap());
        assert!(reader
            .query_row("PRAGMA query_only", [], |r| r.get::<_, bool>(0))
            .unwrap());
        assert_eq!(
            reader
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            500
        );
        assert!(reader.execute("DELETE FROM favorite_world", []).is_err());
        assert!(reader
            .execute("CREATE TEMP TABLE forbidden (id INTEGER)", [])
            .is_err());
    }

    #[test]
    fn exclusive_lock_stops_both_importers_until_retry() {
        let (_dir, path, writer) = source_fixture();
        writer
            .execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;")
            .unwrap();
        for error in [
            read_visits(&path).unwrap_err(),
            world_favorites(Some(&path)).unwrap_err(),
        ] {
            assert!(
                error.contains("busy") && error.contains("backup"),
                "{error}"
            );
        }
        writer.execute_batch("ROLLBACK").unwrap();
        assert_eq!(read_visits(&path).unwrap().1, 0);
        assert!(world_favorites(Some(&path))
            .unwrap()
            .unwrap()
            .categories
            .is_empty());
        assert_eq!(
            writer
                .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "delete"
        );
    }

    #[test]
    fn wal_reads_see_only_committed_rows_and_do_not_block_the_writer() {
        let (_dir, path, writer) = source_fixture();
        writer
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        let insert = |id: &str| {
            writer
                .execute("INSERT INTO favorite_world VALUES ('Games', ?1)", [id])
                .unwrap();
            writer
                .execute(
                    "INSERT INTO gamelog_location (created_at, location, world_id, time)
                            VALUES ('2026-01-01T10:00:00Z', 'fixture', ?1, 1000)",
                    [id],
                )
                .unwrap();
        };
        insert(WORLD_B);
        let reader = open_read_only(&path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let count = || {
            reader
                .query_row("SELECT count(*) FROM favorite_world", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(count(), 1);
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        insert(WORLD_C);
        let check = |expected: &[&str]| {
            let result = world_favorites(Some(&path)).unwrap().unwrap();
            assert_eq!(result.categories[0].world_ids, expected);
            let (visits, total) = read_visits(&path).unwrap();
            assert_eq!(total as usize, expected.len());
            assert_eq!(
                visits
                    .iter()
                    .map(|v| v.world_id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        };
        check(&[WORLD_B]);
        writer.execute_batch("COMMIT").unwrap();
        assert_eq!(count(), 1);
        for _ in 0..3 {
            check(&[WORLD_B, WORLD_C]);
        }
        reader.execute_batch("ROLLBACK").unwrap();
        assert_eq!(
            writer
                .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        assert_eq!(
            writer
                .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }

    #[test]
    fn world_favorites_reads_local_groups_without_a_game_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favorites.sqlite3");
        let source = Connection::open(&path).unwrap();
        source.execute_batch("CREATE TABLE favorite_world (id INTEGER PRIMARY KEY, created_at TEXT, world_id TEXT, group_name TEXT);
                              CREATE TABLE favorite_avatar (avatar_id TEXT, group_name TEXT);").unwrap();
        assert!(world_favorites(Some(&path))
            .unwrap()
            .unwrap()
            .categories
            .is_empty());
        let first = "wrld_00000000-0000-4000-8000-000000000001";
        let second = "wrld_00000000-0000-4000-8000-000000000002";
        for (id, group) in [
            (second, "景色"),
            (first, "景色"),
            (first, "Games"),
            (first, "Games"),
            ("bad ID", "Invalid"),
            (second, "  "),
        ] {
            source
                .execute(
                    "INSERT INTO favorite_world (world_id, group_name) VALUES (?1, ?2)",
                    [id, group],
                )
                .unwrap();
        }
        source
            .execute(
                "INSERT INTO favorite_world (world_id, group_name) VALUES (NULL, 'Invalid')",
                [],
            )
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let result = world_favorites(Some(&path)).unwrap().unwrap();
        assert_eq!(result.path, path.display().to_string());
        assert_eq!(
            result.categories,
            vec![
                WorldFavoriteCategory {
                    name: "Games".into(),
                    world_ids: vec![first.into()]
                },
                WorldFavoriteCategory {
                    name: "景色".into(),
                    world_ids: vec![first.into(), second.into()]
                },
            ]
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn world_favorites_rejects_unrelated_sqlite_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unrelated.db");
        let source = Connection::open(&path).unwrap();
        source
            .execute_batch("CREATE TABLE other (name TEXT);")
            .unwrap();
        let error = world_favorites(Some(&path)).unwrap_err();
        assert!(error.contains("VRCX world favorites"), "{error}");
    }

    /// Build a throwaway VRCX-shaped database to import from.
    fn fake_vrcx(label: &str, rows: &[(&str, &str, &str, i64)]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "vrccm-vrcx-{label}-{}.sqlite3",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE gamelog_location (
                    id INTEGER PRIMARY KEY, created_at TEXT, location TEXT,
                    world_id TEXT, world_name TEXT, time INTEGER, group_name TEXT
                );",
            )
            .unwrap();
        for (created_at, world_id, name, time) in rows {
            connection
                .execute(
                    "INSERT INTO gamelog_location (created_at, location, world_id, world_name, time)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![created_at, format!("{world_id}:1~region(us)"), world_id, name, time],
                )
                .unwrap();
        }
        path
    }

    #[test]
    fn preview_and_import_require_an_exact_world_id() {
        let at = "2026-11-01T10:00:00.000Z";
        let source = fake_vrcx(
            "ids",
            &[
                (at, "wrld_", "Prefix", 1000),
                (at, "wrld_a", "Short", 1000),
                (
                    at,
                    "wrld_00000000-0000-4000-8000-00000000000g",
                    "Nonhex",
                    1000,
                ),
                (
                    at,
                    "wrld_0000000-00000-4000-8000-000000000001",
                    "Groups",
                    1000,
                ),
                (at, &format!("{WORLD_A}:1"), "Instance", 1000),
                (at, &format!("{WORLD_A}extra"), "Suffix", 1000),
                (at, &format!(" {WORLD_A} "), "Padded", 1000),
                (at, &WORLD_C.replace('c', "C"), "Uppercase", 1000),
                (at, &format!("{WORLD_A}&attach=0"), "Query", 1000),
                (at, &format!("{}é", &WORLD_A[..40]), "Unicode", 1000),
                (
                    at,
                    &format!("https://vrchat.com/home/world/{WORLD_A}"),
                    "Link",
                    1000,
                ),
                (at, WORLD_B, "Valid", 60000),
            ],
        );
        let connection = crate::db::open_memory().unwrap();
        let path = Some(source.to_str().unwrap());
        let preview = preview(&connection, path).unwrap();
        let report = import(&connection, path).unwrap();
        std::fs::remove_file(source).unwrap();

        assert_eq!(preview.rows_total, 12);
        assert_eq!((preview.rows_usable, preview.new_visits), (1, 1));
        assert_eq!((report.rows_usable, report.inserted), (1, 1));
        assert_eq!(imported_count(&connection).unwrap(), 1);
        assert_eq!(
            crate::db::visit_stats(&connection, WORLD_B)
                .unwrap()
                .total_ms,
            60000
        );
    }

    #[test]
    fn import_inserts_new_visits_and_is_repeatable() {
        let source = fake_vrcx(
            "repeat",
            &[
                ("2026-11-01T10:00:00.000Z", WORLD_A, "A World", 3_600_000),
                ("2026-11-02T10:00:00.000Z", WORLD_B, "B World", 1_800_000),
                ("2026-11-03T10:00:00.000Z", "traveling", "", 0),
            ],
        );

        let connection = crate::db::open_memory().unwrap();
        let first = import(&connection, Some(source.to_str().unwrap())).unwrap();
        assert_eq!(first.rows_total, 3);
        assert_eq!(first.rows_usable, 2, "the traveling row is dropped");
        assert_eq!(first.inserted, 2);
        assert_eq!(first.total_ms, 5_400_000);

        // Running it again must not double anything.
        let again = import(&connection, Some(source.to_str().unwrap())).unwrap();
        assert_eq!(again.inserted, 0);
        assert_eq!(again.unchanged, 2);
        assert_eq!(imported_count(&connection).unwrap(), 2);

        let stats = crate::db::visit_stats(&connection, WORLD_A).unwrap();
        assert_eq!(stats.count, 1);
        assert_eq!(stats.total_ms, 3_600_000);
        assert_eq!(stats.timed_count, 1);

        // Clearing removes only what the import added.
        assert_eq!(clear_imported(&connection).unwrap(), 2);
        assert_eq!(
            crate::db::visit_stats(&connection, WORLD_A).unwrap().count,
            0
        );
        std::fs::remove_file(source).unwrap();
    }

    #[test]
    fn clear_imported_restores_last_visits_and_visited_order() {
        use crate::db;

        let connection = db::open_memory().unwrap();
        for id in [WORLD_A, WORLD_B, WORLD_C] {
            db::ensure_stub(&connection, id, id, "2026-10-31T00:00:00").unwrap();
        }
        let b_log = "2026-11-01T10:00:00";
        let c_log = "2026-11-02T10:00:00";
        db::note_visit(&connection, WORLD_B, "B", &format!("{WORLD_B}:1"), b_log).unwrap();
        db::note_visit(&connection, WORLD_C, "C", &format!("{WORLD_C}:1"), c_log).unwrap();

        let a_import = "2026-11-05T10:00:00.000Z";
        let b_import = "2026-11-04T10:00:00.000Z";
        let source = fake_vrcx(
            "undo",
            &[
                (a_import, WORLD_A, "A", 60_000),
                (b_import, WORLD_B, "B", 90_000),
            ],
        );
        let report = import(&connection, Some(source.to_str().unwrap()));
        std::fs::remove_file(source).unwrap();
        assert_eq!(report.unwrap().inserted, 2);

        let query = db::SearchQuery {
            sort: "visited".into(),
            ..Default::default()
        };
        let visited = || {
            db::search(&connection, &query)
                .unwrap()
                .into_iter()
                .map(|w| (w.id, w.visit_count, w.last_visited_at))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            visited(),
            [
                (WORLD_A.into(), 1, local_stamp(a_import)),
                (WORLD_B.into(), 2, local_stamp(b_import)),
                (WORLD_C.into(), 1, Some(c_log.into())),
            ]
        );

        assert_eq!(clear_imported(&connection).unwrap(), 2);
        assert_eq!(
            visited(),
            [
                (WORLD_C.into(), 1, Some(c_log.into())),
                (WORLD_B.into(), 1, Some(b_log.into())),
                (WORLD_A.into(), 0, None),
            ]
        );
        let remaining = db::visit_stats(&connection, WORLD_B).unwrap();
        assert_eq!(remaining.last_at.as_deref(), Some(b_log));
        assert_eq!(remaining.timed_count, 0);
    }

    #[test]
    fn import_backfills_a_duration_the_log_did_not_know() {
        let source = fake_vrcx(
            "backfill",
            &[("2026-11-02T10:00:00.000Z", WORLD_A, "A World", 7_200_000)],
        );

        let connection = crate::db::open_memory().unwrap();
        // The same visit, already recorded from the log but with no length.
        let stamp = local_stamp("2026-11-02T10:00:00.000Z").unwrap();
        crate::db::note_visit(
            &connection,
            WORLD_A,
            "A World",
            &format!("{WORLD_A}:1"),
            &stamp,
        )
        .unwrap();

        let preview = preview(&connection, Some(source.to_str().unwrap())).unwrap();
        assert_eq!(preview.new_visits, 0);
        assert_eq!(preview.backfilled, 1);

        let report = import(&connection, Some(source.to_str().unwrap())).unwrap();
        assert_eq!(report.backfilled, 1);
        assert_eq!(report.inserted, 0);
        assert_eq!(
            crate::db::visit_stats(&connection, WORLD_A)
                .unwrap()
                .total_ms,
            7_200_000
        );
        std::fs::remove_file(source).unwrap();
    }
}
