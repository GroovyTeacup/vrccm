use std::path::Path;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::worlds::{self, MappedWorld};

const SCHEMA: &str = include_str!("../schema.sql");

const WORLD_COLUMNS: &str = "\
w.id, w.name, w.description, w.author_id, w.author_name, \
w.capacity, w.recommended_capacity, w.release_status, \
w.image_url, w.thumbnail_image_url, w.thumbnail_path, \
w.created_at, w.updated_at, w.publication_date, w.labs_publication_date, \
w.visits, w.api_favorite_count, w.preview_youtube_id, w.platforms, \
w.added_at, w.last_refreshed_at, w.favorited, w.fetch_error, w.last_visited_at, w.note, \
w.visit_count";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorldDto {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author_id: String,
    pub author_name: String,
    pub capacity: Option<i64>,
    pub recommended_capacity: Option<i64>,
    pub release_status: String,
    pub image_url: String,
    pub thumbnail_image_url: String,
    pub thumbnail_path: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub publication_date: Option<String>,
    pub labs_publication_date: Option<String>,
    pub visits: Option<i64>,
    pub api_favorite_count: Option<i64>,
    pub preview_youtube_id: Option<String>,
    pub platforms: Vec<String>,
    pub added_at: String,
    pub last_refreshed_at: Option<String>,
    pub favorited: bool,
    pub fetch_error: Option<String>,
    pub last_visited_at: Option<String>,
    /// Free text the user wrote about this world. Local only: it is never sent
    /// to VRChat and survives a refresh.
    pub note: String,
    pub visit_count: i64,
    pub user_tags: Vec<String>,
    pub api_tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VisitStats {
    pub count: i64,
    pub first_at: Option<String>,
    pub last_at: Option<String>,
    /// Sum of the durations that are known. Visits whose length was never
    /// recorded contribute nothing rather than a guess, so this is a floor.
    pub total_ms: i64,
    /// How many of the visits have a known duration.
    pub timed_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecentVisit {
    pub world_id: String,
    pub world_name: String,
    pub last_at: String,
    pub count: i64,
    pub in_library: bool,
    pub thumbnail_path: Option<String>,
    pub thumbnail_image_url: Option<String>,
    /// Total time spent, from the visits whose length is known.
    pub total_ms: i64,
    pub photo_count: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub release_statuses: Vec<String>,
    #[serde(default)]
    pub favorited_only: bool,
    /// Only worlds that have never been entered. The inverse of the visit
    /// counter: useful for finding what is in the library but never played.
    #[serde(default)]
    pub never_visited: bool,
    /// Only worlds with no user tags. VRChat's own tags do not count: almost
    /// every world carries some, so counting them would find nothing.
    #[serde(default)]
    pub untagged: bool,
    /// Chip ids to invert: each entry excludes the worlds that chip would have
    /// kept. An id that also appears in the include lists is ignored, so a
    /// stale saved filter cannot produce an empty library.
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub author_name: String,
    #[serde(default = "default_sort")]
    pub sort: String,
}

fn default_sort() -> String {
    "added".into()
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            tags: Vec::new(),
            platforms: Vec::new(),
            release_statuses: Vec::new(),
            favorited_only: false,
            never_visited: false,
            untagged: false,
            exclude: Vec::new(),
            author_id: String::new(),
            author_name: String::new(),
            sort: default_sort(),
        }
    }
}

pub fn open(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open(path).map_err(|error| error.to_string())?;
    init(&connection)?;
    Ok(connection)
}

#[cfg(test)]
pub fn open_memory() -> Result<Connection, String> {
    let connection = Connection::open_in_memory().map_err(|error| error.to_string())?;
    init(&connection)?;
    Ok(connection)
}

pub fn init(connection: &Connection) -> Result<(), String> {
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(|error| error.to_string())?;
    connection
        .pragma_update(None, "busy_timeout", 5000)
        .map_err(|error| error.to_string())?;
    let _ = connection.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0));
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if version == 0 {
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| error.to_string())?;
        transaction
            .execute_batch(SCHEMA)
            .map_err(|error| error.to_string())?;
        // Stamp the latest version: `schema.sql` already contains every later
        // column, so a lower stamp replays migrations against columns that
        // exist and fails on the first non-idempotent `ALTER TABLE ... ADD`.
        transaction
            .pragma_update(None, "user_version", 18_i64)
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())?;
        return Ok(());
    }
    if version >= 18 {
        return Ok(());
    }
    // One transaction for the chain: a failed or interrupted upgrade must not
    // leave half-created tables with the old version stamp.
    let migration = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    let connection: &Connection = &migration;
    if version < 2 {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS saved_filters (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                    query TEXT NOT NULL DEFAULT '',
                    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags)),
                    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
                    release_statuses TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(release_statuses)),
                    favorited_only INTEGER NOT NULL DEFAULT 0 CHECK (favorited_only IN (0, 1)),
                    sort TEXT NOT NULL DEFAULT 'added',
                    created_at TEXT NOT NULL
                );",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 2_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 3 {
        connection
            .execute_batch(
                "ALTER TABLE saved_filters ADD COLUMN author_id TEXT NOT NULL DEFAULT '';
                 ALTER TABLE saved_filters ADD COLUMN author_name TEXT NOT NULL DEFAULT '';",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 3_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 4 {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS pictures (
                    path TEXT PRIMARY KEY,
                    file_name TEXT NOT NULL,
                    file_size INTEGER NOT NULL,
                    modified_at INTEGER NOT NULL,
                    taken_at TEXT,
                    width INTEGER,
                    height INTEGER,
                    world_id TEXT NOT NULL DEFAULT '',
                    world_name TEXT NOT NULL DEFAULT '',
                    author_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    instance_id TEXT NOT NULL DEFAULT '',
                    note TEXT NOT NULL DEFAULT '',
                    players TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(players)),
                    search_text TEXT NOT NULL DEFAULT '',
                    indexed_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_pictures_taken ON pictures(taken_at);
                CREATE INDEX IF NOT EXISTS idx_pictures_world_name ON pictures(world_name);",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 4_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 5 {
        connection
            .execute_batch(
                "ALTER TABLE worlds ADD COLUMN last_visited_at TEXT;
                 CREATE INDEX IF NOT EXISTS idx_worlds_visited ON worlds(last_visited_at);
                 CREATE TABLE IF NOT EXISTS log_offsets (
                    path TEXT PRIMARY KEY,
                    position INTEGER NOT NULL
                 );",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 5_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 6 {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS world_visits (
                    id INTEGER PRIMARY KEY,
                    world_id TEXT NOT NULL,
                    world_name TEXT NOT NULL DEFAULT '',
                    location TEXT NOT NULL DEFAULT '',
                    entered_at TEXT NOT NULL,
                    UNIQUE (world_id, entered_at)
                 );
                 CREATE INDEX IF NOT EXISTS idx_world_visits_world ON world_visits(world_id);
                 CREATE INDEX IF NOT EXISTS idx_world_visits_entered ON world_visits(entered_at);
                 INSERT OR IGNORE INTO world_visits (world_id, world_name, entered_at)
                    SELECT id, name, last_visited_at FROM worlds
                    WHERE last_visited_at IS NOT NULL;",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 6_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 7 {
        // How long each visit lasted, and which side recorded it. The columns
        // are added to a table that may already hold rows, so both need a
        // default that keeps existing visits valid: unknown duration, log
        // origin (the only way a row could have existed before this version).
        connection
            .execute_batch(
                "ALTER TABLE world_visits ADD COLUMN duration_ms INTEGER;
                 ALTER TABLE world_visits ADD COLUMN source TEXT NOT NULL DEFAULT 'log';
                 CREATE INDEX IF NOT EXISTS idx_world_visits_source ON world_visits(source);",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 7_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 8 {
        // Saved filters gain the "never visited" flag so a filter built around
        // "what have I not played yet" comes back as it was left. The table is
        // created first because a database can be old enough to have skipped
        // it entirely, and `pragma_table_info` guards the ALTER for installs
        // that already have the column.
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS saved_filters (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                    query TEXT NOT NULL DEFAULT '',
                    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags)),
                    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
                    release_statuses TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(release_statuses)),
                    favorited_only INTEGER NOT NULL DEFAULT 0 CHECK (favorited_only IN (0, 1)),
                    never_visited INTEGER NOT NULL DEFAULT 0 CHECK (never_visited IN (0, 1)),
                    sort TEXT NOT NULL DEFAULT 'added',
                    author_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL
                );",
            )
            .map_err(|error| error.to_string())?;
        let columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('saved_filters') WHERE name = 'never_visited'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if columns == 0 {
            connection
                .execute_batch(
                    "ALTER TABLE saved_filters ADD COLUMN never_visited INTEGER NOT NULL DEFAULT 0;",
                )
                .map_err(|error| error.to_string())?;
        }
        connection
            .pragma_update(None, "user_version", 8_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 10 {
        // `app_meta` gives the in-progress visit somewhere to live across a
        // restart; before this it was memory-only, so a restart lost the
        // ability to ever close that visit.
        //
        // A short-lived build also added an `estimated` column for durations
        // inferred from the next visit. Guessing was dropped because that gap
        // also contains menu time and time away, so the column is removed
        // again here rather than left as dead weight on installs that saw it.
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS app_meta (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                 );",
            )
            .map_err(|error| error.to_string())?;
        let guessed: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('world_visits') WHERE name = 'estimated'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if guessed > 0 {
            // Clear the guesses first, so dropping the column cannot leave a
            // fabricated duration with nothing marking it as invented.
            connection
                .execute_batch(
                    "UPDATE world_visits SET duration_ms = NULL WHERE estimated = 1;
                     ALTER TABLE world_visits DROP COLUMN estimated;",
                )
                .map_err(|error| error.to_string())?;
        }
        connection
            .pragma_update(None, "user_version", 10_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 11 {
        // A free-text note on a world, written by the user and stored only
        // here. It is folded into the search index so a note is as findable as
        // a name, which means the index has to be rebuilt: the triggers below
        // only fire on rows that change, and existing notes start empty.
        connection
            .execute_batch(
                "ALTER TABLE worlds ADD COLUMN note TEXT NOT NULL DEFAULT '';
                 DROP TRIGGER IF EXISTS worlds_ai;
                 DROP TRIGGER IF EXISTS worlds_ad;
                 DROP TRIGGER IF EXISTS worlds_au;
                 DROP TABLE IF EXISTS worlds_fts;
                 CREATE VIRTUAL TABLE worlds_fts USING fts5(
                     name,
                     description,
                     author_name,
                     note,
                     content='worlds',
                     content_rowid='rowid'
                 );
                 CREATE TRIGGER worlds_ai AFTER INSERT ON worlds BEGIN
                     INSERT INTO worlds_fts(rowid, name, description, author_name, note)
                     VALUES (new.rowid, new.name, new.description, new.author_name, new.note);
                 END;
                 CREATE TRIGGER worlds_ad AFTER DELETE ON worlds BEGIN
                     INSERT INTO worlds_fts(worlds_fts, rowid, name, description, author_name, note)
                     VALUES ('delete', old.rowid, old.name, old.description, old.author_name, old.note);
                 END;
                 CREATE TRIGGER worlds_au AFTER UPDATE ON worlds BEGIN
                     INSERT INTO worlds_fts(worlds_fts, rowid, name, description, author_name, note)
                     VALUES ('delete', old.rowid, old.name, old.description, old.author_name, old.note);
                     INSERT INTO worlds_fts(rowid, name, description, author_name, note)
                     VALUES (new.rowid, new.name, new.description, new.author_name, new.note);
                 END;
                 INSERT INTO worlds_fts(rowid, name, description, author_name, note)
                     SELECT rowid, name, description, author_name, note FROM worlds;",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 11_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 12 {
        // Saved filters gain the "untagged" flag, alongside "never visited".
        // Guarded the same way, so an install that already has the column (a
        // fresh schema run) is left alone.
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS saved_filters (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                    query TEXT NOT NULL DEFAULT '',
                    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags)),
                    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
                    release_statuses TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(release_statuses)),
                    favorited_only INTEGER NOT NULL DEFAULT 0 CHECK (favorited_only IN (0, 1)),
                    never_visited INTEGER NOT NULL DEFAULT 0 CHECK (never_visited IN (0, 1)),
                    untagged INTEGER NOT NULL DEFAULT 0 CHECK (untagged IN (0, 1)),
                    sort TEXT NOT NULL DEFAULT 'added',
                    author_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL
                );",
            )
            .map_err(|error| error.to_string())?;
        let columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('saved_filters') WHERE name = 'untagged'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if columns == 0 {
            connection
                .execute_batch(
                    "ALTER TABLE saved_filters ADD COLUMN untagged INTEGER NOT NULL DEFAULT 0;",
                )
                .map_err(|error| error.to_string())?;
        }
        connection
            .pragma_update(None, "user_version", 12_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 13 {
        // The thumbnail pipeline caches a small JPEG per picture. `thumb_file`
        // is NULL when decoding failed, and `error` says why; a row
        // is only valid while its size and mtime match the `pictures` row, so a
        // replaced file is regenerated without any hashing.
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS picture_thumbs (
                    path TEXT PRIMARY KEY,
                    file_size INTEGER NOT NULL,
                    modified_at INTEGER NOT NULL,
                    thumb_file TEXT,
                    color INTEGER,
                    error TEXT,
                    created_at TEXT NOT NULL
                );",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 13_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 14 {
        // The average-colour placeholder was removed: the grid paints the tile
        // when it lands and a flat block before that, so the column is dead
        // weight. SQLite cannot drop a column in place on every version this
        // ships against, so the table is rebuilt and the rows copied across.
        connection
            .execute_batch(
                "CREATE TABLE picture_thumbs_new (
                    path TEXT PRIMARY KEY,
                    file_size INTEGER NOT NULL,
                    modified_at INTEGER NOT NULL,
                    thumb_file TEXT,
                    error TEXT,
                    created_at TEXT NOT NULL
                );
                INSERT INTO picture_thumbs_new (path, file_size, modified_at, thumb_file, error, created_at)
                    SELECT path, file_size, modified_at, thumb_file, error, created_at FROM picture_thumbs;
                DROP TABLE picture_thumbs;
                ALTER TABLE picture_thumbs_new RENAME TO picture_thumbs;",
            )
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 14_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 15 {
        // A local flag, like worlds.favorited. The indexer never writes it, so
        // a refresh leaves favorites in place. Fixtures that skip the pictures
        // table (they start mid-chain) have nothing to alter.
        let has_pictures: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pictures'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if has_pictures != 0 {
            connection
                .execute_batch(
                    "ALTER TABLE pictures ADD COLUMN favorited INTEGER NOT NULL DEFAULT 0 CHECK (favorited IN (0, 1));
                     CREATE INDEX IF NOT EXISTS idx_pictures_favorited ON pictures(favorited);",
                )
                .map_err(|error| error.to_string())?;
        }
        connection
            .pragma_update(None, "user_version", 15_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 16 {
        // The world list sorts by how many photos were taken in each world.
        let has_pictures: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pictures'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if has_pictures != 0 {
            connection
                .execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_pictures_world ON pictures(world_id);",
                )
                .map_err(|error| error.to_string())?;
        }
        connection
            .pragma_update(None, "user_version", 16_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 17 {
        // The list used to count `world_visits` on every search. The count is
        // stored on the world instead, and kept current where visits are written.
        // A fixture that skipped the worlds table has nothing to alter.
        let has_worlds: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'worlds'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if has_worlds != 0 {
            connection
                .execute_batch(
                    "ALTER TABLE worlds ADD COLUMN visit_count INTEGER NOT NULL DEFAULT 0;",
                )
                .map_err(|error| error.to_string())?;
            let has_visits: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'world_visits'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if has_visits != 0 {
                connection
                    .execute(
                        "UPDATE worlds SET visit_count = (
                            SELECT COUNT(*) FROM world_visits WHERE world_id = worlds.id
                         )",
                        [],
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        connection
            .pragma_update(None, "user_version", 17_i64)
            .map_err(|error| error.to_string())?;
    }
    if version != 0 && version < 18 {
        // Saved filters gain the chip exclusion list, so a filter built with a
        // NOT chip comes back inverted. Guarded like the earlier ALTERs because
        // a fresh schema already has the column, and a fixture may have no
        // saved_filters table at all.
        let has_saved_filters: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'saved_filters'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if has_saved_filters != 0 {
            let columns: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('saved_filters') WHERE name = 'exclude'",
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if columns == 0 {
                connection
                    .execute_batch(
                        "ALTER TABLE saved_filters ADD COLUMN exclude TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(exclude));",
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        connection
            .pragma_update(None, "user_version", 18_i64)
            .map_err(|error| error.to_string())?;
    }
    migration.commit().map_err(|error| error.to_string())?;
    Ok(())
}

/// Insert a placeholder row so a world that only exists in a log line or a
/// screenshot still shows up in the library. A refresh fills in the rest.
pub fn ensure_stub(connection: &Connection, id: &str, name: &str, now: &str) -> Result<(), String> {
    let label = if name.trim().is_empty() {
        id
    } else {
        name.trim()
    };
    connection
        .execute(
            "INSERT INTO worlds (id, name, added_at, fetch_error)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO NOTHING",
            params![
                id,
                label,
                now,
                "Added automatically from a screenshot. Refresh to fetch details."
            ],
        )
        .map_err(|error| error.to_string())?;
    // Visits can exist before the stub does. The stored count has to catch up.
    sync_visit_count(connection, id)?;
    Ok(())
}

pub fn save_mapped(
    connection: &Connection,
    world: &MappedWorld,
    thumbnail_path: Option<&str>,
    refreshed_at: &str,
) -> Result<(), String> {
    let platforms = serde_json::to_string(&world.platforms).map_err(|error| error.to_string())?;
    connection
        .execute(
            "INSERT INTO worlds (
                id, name, description, author_id, author_name,
                capacity, recommended_capacity, release_status,
                image_url, thumbnail_image_url, thumbnail_path,
                created_at, updated_at, publication_date, labs_publication_date,
                visits, api_favorite_count, preview_youtube_id, platforms,
                added_at, last_refreshed_at, favorited, fetch_error
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8,
                ?9, ?10, ?11,
                ?12, ?13, ?14, ?15,
                ?16, ?17, ?18, ?19,
                ?20, ?21, 0, NULL
             )
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                author_id = excluded.author_id,
                author_name = excluded.author_name,
                capacity = excluded.capacity,
                recommended_capacity = excluded.recommended_capacity,
                release_status = excluded.release_status,
                image_url = excluded.image_url,
                thumbnail_image_url = excluded.thumbnail_image_url,
                thumbnail_path = COALESCE(excluded.thumbnail_path, worlds.thumbnail_path),
                created_at = excluded.created_at,
                updated_at = excluded.updated_at,
                publication_date = excluded.publication_date,
                labs_publication_date = excluded.labs_publication_date,
                visits = excluded.visits,
                api_favorite_count = excluded.api_favorite_count,
                preview_youtube_id = excluded.preview_youtube_id,
                platforms = excluded.platforms,
                last_refreshed_at = excluded.last_refreshed_at,
                fetch_error = NULL",
            params![
                world.id,
                world.name,
                world.description,
                world.author_id,
                world.author_name,
                world.capacity,
                world.recommended_capacity,
                world.release_status,
                world.image_url,
                world.thumbnail_image_url,
                thumbnail_path,
                world.created_at,
                world.updated_at,
                world.publication_date,
                world.labs_publication_date,
                world.visits,
                world.api_favorite_count,
                world.preview_youtube_id,
                platforms,
                refreshed_at,
                refreshed_at,
            ],
        )
        .map_err(|error| error.to_string())?;
    sync_visit_count(connection, &world.id)?;
    Ok(())
}

/// None for a visit outside the library, an empty path for a saved world without a tile.
pub fn world_thumbnail_path(connection: &Connection, id: &str) -> Result<Option<String>, String> {
    connection
        .query_row(
            "SELECT COALESCE(thumbnail_path, '') FROM worlds WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())
}

pub fn set_world_thumbnail_path(
    connection: &Connection,
    id: &str,
    path: &str,
) -> Result<(), String> {
    connection
        .execute(
            "UPDATE worlds SET thumbnail_path = ?2 WHERE id = ?1",
            params![id, path],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn set_fetch_error(connection: &Connection, id: &str, message: &str) -> Result<(), String> {
    connection
        .execute(
            "UPDATE worlds SET fetch_error = ?2 WHERE id = ?1",
            params![id, message],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn replace_api_tags(connection: &Connection, id: &str, tags: &[String]) -> Result<(), String> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    transaction
        .execute(
            "DELETE FROM world_tags WHERE world_id = ?1 AND source = 'api'",
            params![id],
        )
        .map_err(|error| error.to_string())?;
    for tag in tags {
        let name = tag.trim();
        if name.is_empty() {
            continue;
        }
        let tag_id = ensure_tag(&transaction, name)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO world_tags (world_id, tag_id, source) VALUES (?1, ?2, 'api')",
                params![id, tag_id],
            )
            .map_err(|error| error.to_string())?;
    }
    prune_orphan_tags(&transaction)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(())
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for tag in tags {
        let Some(name) = normalize_user_tag(tag.trim()) else {
            continue;
        };
        if unique
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        unique.push(name);
    }
    unique
}

/// Replace a world's user tags without opening a transaction, so a caller that
/// already holds one can batch several worlds.
pub(crate) fn write_user_tags(
    connection: &Connection,
    id: &str,
    tags: &[String],
) -> Result<(), String> {
    let unique = normalize_tags(tags);
    connection
        .execute(
            "DELETE FROM world_tags WHERE world_id = ?1 AND source = 'user'",
            params![id],
        )
        .map_err(|error| error.to_string())?;
    for name in &unique {
        let tag_id = ensure_tag(connection, name)?;
        connection
            .execute(
                "INSERT OR IGNORE INTO world_tags (world_id, tag_id, source) VALUES (?1, ?2, 'user')",
                params![id, tag_id],
            )
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn set_user_tags(connection: &Connection, id: &str, tags: &[String]) -> Result<(), String> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    write_user_tags(&transaction, id, tags)?;
    prune_orphan_tags(&transaction)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(())
}

/// Replace the note on a world. The FTS index follows automatically through
/// the `worlds_au` trigger, so a note is searchable as soon as it is saved.
pub fn set_note(connection: &Connection, id: &str, note: &str) -> Result<(), String> {
    connection
        .execute(
            "UPDATE worlds SET note = ?2 WHERE id = ?1",
            params![id, note],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// A world's current user tags, in name order.
pub fn user_tags_of(connection: &Connection, id: &str) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare(
            "SELECT t.name FROM world_tags wt
             JOIN tags t ON t.id = wt.tag_id
             WHERE wt.world_id = ?1 AND wt.source = 'user'
             ORDER BY t.name COLLATE NOCASE",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![id], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

/// Add and remove tags across many worlds in one transaction.
///
/// This is a read-modify-write per world, not a bulk insert: the worlds in a
/// selection start with different tag sets, so `INSERT OR IGNORE` would add
/// correctly but could not remove only the tags that are actually present.
/// Worlds not in the library are skipped. Returns how many worlds were written.
pub fn set_user_tags_many(
    connection: &Connection,
    ids: &[String],
    add: &[String],
    remove: &[String],
) -> Result<usize, String> {
    let add = normalize_tags(add);
    let remove = normalize_tags(remove);
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    let mut changed = 0usize;
    for id in ids {
        if !world_exists(&transaction, id)? {
            continue;
        }
        let mut next: Vec<String> = user_tags_of(&transaction, id)?
            .into_iter()
            .filter(|tag| !remove.iter().any(|gone| gone.eq_ignore_ascii_case(tag)))
            .collect();
        for tag in &add {
            if !next
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(tag))
            {
                next.push(tag.clone());
            }
        }
        write_user_tags(&transaction, id, &next)?;
        changed += 1;
    }
    prune_orphan_tags(&transaction)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(changed)
}

/// Rename a user tag, rewriting its whole subtree: renaming `Vibe` also turns
/// `Vibe/Dark` into `Mood/Dark`.
///
/// Only `source = 'user'` rows move. The `tags` table is keyed on the name and
/// shared with VRChat's tags, so a row that also carries API rows keeps its
/// name and the user rows move to a sibling instead; otherwise a refresh would
/// be the only thing that puts the VRChat tag back.
///
/// Renaming onto a name that already exists merges the worlds into it, and
/// saved filters are rewritten in the same transaction so none of them end up
/// filtering on a name that no longer exists. Returns how many worlds had one
/// of the tags.
pub fn rename_user_tag(connection: &Connection, from: &str, to: &str) -> Result<usize, String> {
    let from = normalize_user_tag(from.trim()).ok_or_else(|| "A tag needs a name.".to_string())?;
    let to = normalize_user_tag(to.trim()).ok_or_else(|| "A tag needs a name.".to_string())?;
    if from == to {
        return Ok(0);
    }
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    // Read the subtree before touching anything: a rename must not see rows it
    // has already rewritten.
    let rows: Vec<(i64, String)> = {
        let mut statement = transaction
            .prepare(
                // Deepest first, so a parent that lands inside its own subtree
                // does not swallow the children that have not moved yet.
                "SELECT id, name FROM tags WHERE name = ?1 OR name LIKE ?2 ESCAPE '\\'
                 ORDER BY LENGTH(name) DESC, name COLLATE NOCASE",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![from, like_prefix(&from)], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        rows
    };
    if rows.is_empty() {
        return Ok(0);
    }
    let mut affected: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (id, _) in &rows {
        let mut statement = transaction
            .prepare(
                "SELECT DISTINCT world_id FROM world_tags WHERE tag_id = ?1 AND source = 'user'",
            )
            .map_err(|error| error.to_string())?;
        let worlds = statement
            .query_map(params![id], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        for world in worlds {
            affected.insert(world.map_err(|error| error.to_string())?);
        }
    }
    for (id, name) in &rows {
        let Some(new_name) = rewrite_tag_path(name, &from, &to) else {
            continue;
        };
        if new_name == *name {
            continue;
        }
        let shared = tag_has_api_rows(&transaction, *id)?;
        let target = ensure_tag(&transaction, &new_name)?;
        if target == *id && !shared {
            // A case-only change stays on the same row: the name is UNIQUE
            // NOCASE, so no second row could hold it anyway.
            transaction
                .execute(
                    "UPDATE tags SET name = ?2 WHERE id = ?1",
                    params![id, new_name],
                )
                .map_err(|error| error.to_string())?;
        } else if target == *id {
            return Err(
                "That tag is also used by VRChat, so its spelling cannot be changed.".into(),
            );
        } else {
            transaction
                .execute(
                    "INSERT OR IGNORE INTO world_tags (world_id, tag_id, source)
                     SELECT world_id, ?2, 'user' FROM world_tags
                     WHERE tag_id = ?1 AND source = 'user'",
                    params![id, target],
                )
                .map_err(|error| error.to_string())?;
            transaction
                .execute(
                    "DELETE FROM world_tags WHERE tag_id = ?1 AND source = 'user'",
                    params![id],
                )
                .map_err(|error| error.to_string())?;
        }
    }
    prune_orphan_tags(&transaction)?;
    for filter in list_saved_filters(&transaction)? {
        let next: Vec<String> = filter
            .tags
            .iter()
            .map(|tag| rewrite_tag_path(tag, &from, &to).unwrap_or_else(|| tag.clone()))
            .collect();
        if next != filter.tags {
            save_filter(
                &transaction,
                &SavedFilter {
                    tags: next,
                    ..filter
                },
            )?;
        }
    }
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(affected.len())
}

/// Delete a user tag and its subtree. VRChat's tags are untouched. Returns how
/// many worlds lost a tag.
pub fn delete_user_tag(connection: &Connection, name: &str) -> Result<usize, String> {
    let name = normalize_user_tag(name.trim()).ok_or_else(|| "A tag needs a name.".to_string())?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    let ids: Vec<i64> = {
        let mut statement = transaction
            .prepare("SELECT id FROM tags WHERE name = ?1 OR name LIKE ?2 ESCAPE '\\'")
            .map_err(|error| error.to_string())?;
        let ids = statement
            .query_map(params![name, like_prefix(&name)], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        ids
    };
    if ids.is_empty() {
        return Ok(0);
    }
    let mut affected: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for id in &ids {
        let mut statement = transaction
            .prepare(
                "SELECT DISTINCT world_id FROM world_tags WHERE tag_id = ?1 AND source = 'user'",
            )
            .map_err(|error| error.to_string())?;
        let worlds = statement
            .query_map(params![id], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        for world in worlds {
            affected.insert(world.map_err(|error| error.to_string())?);
        }
        transaction
            .execute(
                "DELETE FROM world_tags WHERE tag_id = ?1 AND source = 'user'",
                params![id],
            )
            .map_err(|error| error.to_string())?;
    }
    prune_orphan_tags(&transaction)?;
    for filter in list_saved_filters(&transaction)? {
        let next: Vec<String> = filter
            .tags
            .iter()
            .filter(|tag| !tag_path_matches(tag, &name))
            .cloned()
            .collect();
        if next != filter.tags {
            save_filter(
                &transaction,
                &SavedFilter {
                    tags: next,
                    ..filter
                },
            )?;
        }
    }
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(affected.len())
}

fn tag_has_api_rows(connection: &Connection, id: i64) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM world_tags WHERE tag_id = ?1 AND source = 'api')",
            params![id],
            |row| row.get::<_, i64>(0),
        )
        .map(|exists| exists != 0)
        .map_err(|error| error.to_string())
}

/// Drop tag rows nothing points at any more, so a rename or delete does not
/// leave a ghost name behind in the catalogue or the autocomplete.
fn prune_orphan_tags(connection: &Connection) -> Result<(), String> {
    connection
        .execute(
            "DELETE FROM tags WHERE NOT EXISTS (SELECT 1 FROM world_tags WHERE tag_id = tags.id)",
            [],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// A `LIKE` pattern matching everything under `name`, with the wildcards in the
/// name itself escaped. `LIKE` folds ASCII case the same way `COLLATE NOCASE`
/// does, so this finds `Vibe/Dark` from `vibe`.
fn like_prefix(name: &str) -> String {
    let mut escaped = String::new();
    for ch in name.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push_str("/%");
    escaped
}

/// Whether `name` is `from` itself or sits under it (`from/Dark`).
fn tag_path_matches(name: &str, from: &str) -> bool {
    split_at_prefix(name, from).is_some()
}

/// `name` with `from` swapped for `to`, or None when it is not under `from`.
fn rewrite_tag_path(name: &str, from: &str, to: &str) -> Option<String> {
    let split = split_at_prefix(name, from)?;
    Some(format!("{}{}", to, &name[split..]))
}

/// The byte offset in `name` just past `prefix`, when `name` is `prefix` itself
/// or `prefix` followed by a `/`. Byte lengths can differ from the prefix's own
/// when the case differs outside ASCII, so this walks characters rather than
/// slicing on `prefix.len()`.
fn split_at_prefix(name: &str, prefix: &str) -> Option<usize> {
    let mut chars = name.char_indices();
    for _ in 0..prefix.chars().count() {
        chars.next()?;
    }
    let split = chars.next().map(|(index, _)| index).unwrap_or(name.len());
    if !name[..split].eq_ignore_ascii_case(prefix) {
        return None;
    }
    match name[split..].chars().next() {
        None | Some('/') => Some(split),
        Some(_) => None,
    }
}

fn ensure_tag(connection: &Connection, name: &str) -> Result<i64, String> {
    connection
        .execute(
            "INSERT INTO tags (name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
            params![name],
        )
        .map_err(|error| error.to_string())?;
    connection
        .query_row(
            "SELECT id FROM tags WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())
}

pub fn set_favorite(connection: &Connection, id: &str, favorited: bool) -> Result<(), String> {
    let changed = connection
        .execute(
            "UPDATE worlds SET favorited = ?2 WHERE id = ?1",
            params![id, if favorited { 1 } else { 0 }],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err("That world is not in the library.".into());
    }
    Ok(())
}

pub fn delete_world(connection: &Connection, id: &str) -> Result<(), String> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    transaction
        .execute("DELETE FROM worlds WHERE id = ?1", params![id])
        .map_err(|error| error.to_string())?;
    prune_orphan_tags(&transaction)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(())
}

/// Delete many worlds in one transaction. Ids that are not present are skipped.
/// Returns how many rows were actually removed.
pub fn delete_worlds(connection: &Connection, ids: &[String]) -> Result<usize, String> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    let mut deleted = 0usize;
    for id in ids {
        deleted += transaction
            .execute("DELETE FROM worlds WHERE id = ?1", params![id])
            .map_err(|error| error.to_string())?;
    }
    prune_orphan_tags(&transaction)?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(deleted)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagCount {
    pub name: String,
    pub count: i64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedFilter {
    pub id: i64,
    pub name: String,
    pub query: String,
    pub tags: Vec<String>,
    pub platforms: Vec<String>,
    pub release_statuses: Vec<String>,
    pub favorited_only: bool,
    #[serde(default)]
    pub never_visited: bool,
    #[serde(default)]
    pub untagged: bool,
    /// Chip ids that are inverted in this filter, e.g. `["standalonewindows"]`
    /// for "not PC".
    #[serde(default)]
    pub exclude: Vec<String>,
    pub sort: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub author_name: String,
}

pub fn tag_summary(connection: &Connection, query: &SearchQuery) -> Result<Vec<TagCount>, String> {
    let Some((filter, values)) = search_filter(query)? else {
        return Ok(Vec::new());
    };
    let sql = format!(
        "SELECT t.name, wt.source, wt.world_id
         FROM tags t
         JOIN world_tags wt ON wt.tag_id = t.id
         WHERE wt.world_id IN (SELECT w.id FROM worlds w WHERE {filter})"
    );
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params_from_iter(values.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    let mut groups: std::collections::BTreeMap<
        (String, String),
        std::collections::BTreeSet<String>,
    > = std::collections::BTreeMap::new();
    for (name, source, world_id) in rows {
        if source == "user" {
            for prefix in tag_prefixes(&name) {
                groups
                    .entry((prefix, "user".to_string()))
                    .or_default()
                    .insert(world_id.clone());
            }
        } else {
            groups.entry((name, source)).or_default().insert(world_id);
        }
    }
    let mut tags: Vec<TagCount> = groups
        .into_iter()
        .map(|((name, source), worlds)| TagCount {
            name,
            count: worlds.len() as i64,
            source,
        })
        .collect();
    tags.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.source.cmp(&right.source))
    });
    Ok(tags)
}

fn tag_prefixes(name: &str) -> Vec<String> {
    let mut prefixes = Vec::new();
    let mut path = String::new();
    for (index, part) in name
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .enumerate()
    {
        if index > 0 {
            path.push('/');
        }
        path.push_str(part);
        prefixes.push(path.clone());
    }
    prefixes
}

fn normalize_user_tag(name: &str) -> Option<String> {
    let path = tag_prefixes(name).pop()?;
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

pub fn list_saved_filters(connection: &Connection) -> Result<Vec<SavedFilter>, String> {
    let mut statement = connection
        .prepare(
            "SELECT id, name, query, tags, platforms, release_statuses, favorited_only,
                    never_visited, sort, author_id, author_name, untagged, exclude
             FROM saved_filters
             ORDER BY name COLLATE NOCASE",
        )
        .map_err(|error| error.to_string())?;
    let filters = statement
        .query_map([], read_saved_filter)
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(filters)
}

pub fn save_filter(connection: &Connection, filter: &SavedFilter) -> Result<SavedFilter, String> {
    let name = filter.name.trim();
    if name.is_empty() {
        return Err("A saved filter needs a name.".into());
    }
    let tags = serde_json::to_string(&filter.tags).map_err(|error| error.to_string())?;
    let platforms = serde_json::to_string(&filter.platforms).map_err(|error| error.to_string())?;
    let statuses =
        serde_json::to_string(&filter.release_statuses).map_err(|error| error.to_string())?;
    let exclude = serde_json::to_string(&filter.exclude).map_err(|error| error.to_string())?;
    connection
        .execute(
            "INSERT INTO saved_filters (
                name, query, tags, platforms, release_statuses, favorited_only,
                never_visited, sort, author_id, author_name, created_at, untagged, exclude
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(name) DO UPDATE SET
                query = excluded.query,
                tags = excluded.tags,
                platforms = excluded.platforms,
                release_statuses = excluded.release_statuses,
                favorited_only = excluded.favorited_only,
                never_visited = excluded.never_visited,
                sort = excluded.sort,
                author_id = excluded.author_id,
                author_name = excluded.author_name,
                untagged = excluded.untagged,
                exclude = excluded.exclude",
            params![
                name,
                filter.query,
                tags,
                platforms,
                statuses,
                if filter.favorited_only { 1 } else { 0 },
                if filter.never_visited { 1 } else { 0 },
                if filter.sort.is_empty() {
                    "added"
                } else {
                    filter.sort.as_str()
                },
                filter.author_id.trim(),
                filter.author_name.trim(),
                worlds::now_iso(),
                if filter.untagged { 1 } else { 0 },
                exclude,
            ],
        )
        .map_err(|error| error.to_string())?;
    connection
        .query_row(
            "SELECT id, name, query, tags, platforms, release_statuses, favorited_only,
                    never_visited, sort, author_id, author_name, untagged, exclude
             FROM saved_filters WHERE name = ?1",
            params![name],
            read_saved_filter,
        )
        .map_err(|error| error.to_string())
}

pub fn delete_saved_filter(connection: &Connection, id: i64) -> Result<(), String> {
    connection
        .execute("DELETE FROM saved_filters WHERE id = ?1", params![id])
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn read_saved_filter(row: &rusqlite::Row<'_>) -> rusqlite::Result<SavedFilter> {
    let tags: String = row.get(3)?;
    let platforms: String = row.get(4)?;
    let statuses: String = row.get(5)?;
    let favorited: i64 = row.get(6)?;
    let never_visited: i64 = row.get(7)?;
    // Appended last so the existing indices stay put: `exclude` is index 12.
    let exclude: String = row.get(12)?;
    Ok(SavedFilter {
        id: row.get(0)?,
        name: row.get(1)?,
        query: row.get(2)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        platforms: serde_json::from_str(&platforms).unwrap_or_default(),
        release_statuses: serde_json::from_str(&statuses).unwrap_or_default(),
        favorited_only: favorited != 0,
        never_visited: never_visited != 0,
        sort: row.get(8)?,
        author_id: row.get(9)?,
        author_name: row.get(10)?,
        untagged: row.get::<_, i64>(11)? != 0,
        exclude: serde_json::from_str(&exclude).unwrap_or_default(),
    })
}

pub fn list_user_tags(connection: &Connection) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare(
            "SELECT DISTINCT t.name FROM tags t
             JOIN world_tags wt ON wt.tag_id = t.id AND wt.source = 'user'
             ORDER BY t.name COLLATE NOCASE",
        )
        .map_err(|error| error.to_string())?;
    let tags = statement
        .query_map([], |row| row.get(0))
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<String>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(tags)
}

pub fn load_world(connection: &Connection, id: &str) -> Result<Option<WorldDto>, String> {
    let mut worlds = load_where(
        connection,
        "w.id = ?1",
        vec![rusqlite::types::Value::Text(id.into())],
    )?;
    Ok(worlds.pop())
}

pub fn search(connection: &Connection, query: &SearchQuery) -> Result<Vec<WorldDto>, String> {
    let Some((filter, values)) = search_filter(query)? else {
        return Ok(Vec::new());
    };
    let sql = format!(
        "SELECT {WORLD_COLUMNS} FROM worlds w WHERE {filter} {}",
        order_clause(&query.sort)
    );

    query_worlds(connection, &sql, values)
}

/// The `WHERE` body for a library search, written against the `worlds w` alias.
/// `None` means the text query cannot match anything.
fn search_filter(
    query: &SearchQuery,
) -> Result<Option<(String, Vec<rusqlite::types::Value>)>, String> {
    let mut sql = String::from("1=1");
    let mut values: Vec<rusqlite::types::Value> = Vec::new();

    match crate::query::compile(&query.query)? {
        crate::query::TextQuery::Empty => {}
        crate::query::TextQuery::MatchNone => return Ok(None),
        crate::query::TextQuery::Sql {
            sql: text_sql,
            values: text_values,
        } => {
            sql.push_str(" AND (");
            sql.push_str(&text_sql);
            sql.push(')');
            values.extend(text_values);
        }
    }

    let mut tags = Vec::new();
    for tag in &query.tags {
        let name = tag.trim();
        if name.is_empty() {
            continue;
        }
        if tags
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(name))
        {
            continue;
        }
        tags.push(name.to_string());
    }
    if !tags.is_empty() {
        for tag in tags {
            sql.push_str(
                " AND EXISTS (
                    SELECT 1 FROM world_tags wt
                    JOIN tags t ON t.id = wt.tag_id
                    WHERE wt.world_id = w.id AND ",
            );
            sql.push_str(&crate::query::tag_match(&tag, &mut values));
            sql.push(')');
        }
    }

    let platforms: Vec<String> = query
        .platforms
        .iter()
        .map(|platform| platform.trim().to_string())
        .filter(|platform| !platform.is_empty())
        .collect();
    if !platforms.is_empty() {
        sql.push_str(" AND (");
        for (index, platform) in platforms.iter().enumerate() {
            if index > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str("EXISTS (SELECT 1 FROM json_each(w.platforms) WHERE json_each.value = ?)");
            values.push(rusqlite::types::Value::Text(platform.clone()));
        }
        sql.push(')');
    }

    let statuses: Vec<String> = query
        .release_statuses
        .iter()
        .map(|status| status.trim().to_lowercase())
        .filter(|status| !status.is_empty())
        .collect();
    if !statuses.is_empty() {
        // VRChat reports the status lowercased ("public"), while the filter
        // chip reads "Public". Compare lowercased so both spellings match, and
        // a filter saved before the chips used ids keeps working.
        sql.push_str(" AND LOWER(w.release_status) IN (");
        sql.push_str(&placeholders(statuses.len()));
        sql.push(')');
        for status in statuses {
            values.push(rusqlite::types::Value::Text(status));
        }
    }

    if query.favorited_only {
        sql.push_str(" AND w.favorited = 1");
    }

    // Against the visits table rather than `worlds.last_visited_at`: the cache
    // is only written when a visit is recorded through the watcher, while the
    // table also holds years of imported history. A world visited before this
    // install existed is not unvisited.
    if query.never_visited {
        sql.push_str(" AND NOT EXISTS (SELECT 1 FROM world_visits v WHERE v.world_id = w.id)");
    }

    // Only user tags count: VRChat tags every world with a pile of `author_tag_`
    // and `admin_` labels, so counting those would leave nothing untagged.
    if query.untagged {
        sql.push_str(
            " AND NOT EXISTS (SELECT 1 FROM world_tags wt WHERE wt.world_id = w.id AND wt.source = 'user')",
        );
    }

    let exclusions = exclusions(query);

    for flag in &exclusions.flags {
        match flag.as_str() {
            "favorited" => sql.push_str(" AND w.favorited = 0"),
            // The inverse of `never_visited`: keep the worlds that do have a
            // visit, read from the table rather than the cache for the same
            // reason the include path does.
            "never_visited" => {
                sql.push_str(" AND EXISTS (SELECT 1 FROM world_visits v WHERE v.world_id = w.id)")
            }
            "untagged" => sql.push_str(
                " AND EXISTS (SELECT 1 FROM world_tags wt WHERE wt.world_id = w.id AND wt.source = 'user')",
            ),
            _ => {}
        }
    }

    for platform in &exclusions.platforms {
        sql.push_str(
            " AND NOT EXISTS (SELECT 1 FROM json_each(w.platforms) WHERE json_each.value = ?)",
        );
        values.push(rusqlite::types::Value::Text(platform.clone()));
    }

    if !exclusions.statuses.is_empty() {
        sql.push_str(" AND LOWER(w.release_status) NOT IN (");
        sql.push_str(&placeholders(exclusions.statuses.len()));
        sql.push(')');
        for status in &exclusions.statuses {
            values.push(rusqlite::types::Value::Text(status.clone()));
        }
    }

    let author_id = query.author_id.trim();
    if !author_id.is_empty() {
        sql.push_str(" AND w.author_id = ?");
        values.push(rusqlite::types::Value::Text(author_id.to_string()));
    } else {
        let author_name = query.author_name.trim();
        if !author_name.is_empty() {
            sql.push_str(" AND w.author_name = ? COLLATE NOCASE");
            values.push(rusqlite::types::Value::Text(author_name.to_string()));
        }
    }

    Ok(Some((sql, values)))
}

/// Chip ids that invert a filter, split by the kind of predicate they need.
#[derive(Default)]
struct Exclusions {
    flags: Vec<String>,
    platforms: Vec<String>,
    statuses: Vec<String>,
}

/// Normalise `query.exclude` the way the include lists are normalised: trim,
/// drop blanks, dedupe case-insensitively. An id that the include lists already
/// ask for is dropped, because "include and exclude" would otherwise match
/// nothing and a stale saved filter could empty the library.
fn exclusions(query: &SearchQuery) -> Exclusions {
    let included_platforms: Vec<String> = query
        .platforms
        .iter()
        .map(|platform| platform.trim().to_lowercase())
        .filter(|platform| !platform.is_empty())
        .collect();
    let included_statuses: Vec<String> = query
        .release_statuses
        .iter()
        .map(|status| status.trim().to_lowercase())
        .filter(|status| !status.is_empty())
        .collect();

    let mut result = Exclusions::default();
    for raw in &query.exclude {
        let id = raw.trim().to_lowercase();
        if id.is_empty() {
            continue;
        }
        let already_included = included_platforms.iter().any(|item| *item == id)
            || included_statuses.iter().any(|item| *item == id)
            || (id == "favorited" && query.favorited_only)
            || (id == "never_visited" && query.never_visited)
            || (id == "untagged" && query.untagged);
        if already_included {
            continue;
        }
        let bucket = match id.as_str() {
            "favorited" | "never_visited" | "untagged" => &mut result.flags,
            "standalonewindows" | "android" | "ios" => &mut result.platforms,
            "public" | "private" | "hidden" => &mut result.statuses,
            // An unknown id is not a filter anyone can see or clear, so it is
            // dropped rather than silently matching nothing.
            _ => continue,
        };
        if !bucket.contains(&id) {
            bucket.push(id);
        }
    }
    result
}

/// The sort key with any inverting `-` removed, plus whether it was there.
/// Direction rides in the string so a saved filter round-trips it without a
/// second column.
fn parse_sort(sort: &str) -> (&str, bool) {
    match sort.strip_prefix('-') {
        Some(rest) => (rest, true),
        None => (sort, false),
    }
}

/// Whether a key's natural order is ascending. Only `name` is: A to Z reads
/// naturally, while everything else (recency, counts) reads newest or largest
/// first.
fn natural_ascending(key: &str) -> bool {
    key == "name"
}

/// The `ORDER BY` for a sort string.
///
/// Every term starts with an emptiness guard that is never flipped, so a world
/// with no value for the sort key stays at the bottom whichever direction the
/// user picked; inverting must not float the blanks to the top. The final
/// `w.id ASC` tie-break is also fixed, so paging is stable in both directions.
fn order_clause(sort: &str) -> String {
    let (key, inverted) = parse_sort(sort);
    let descending = natural_ascending(key) == inverted;
    let direction = if descending { "DESC" } else { "ASC" };
    match key {
        "name" => format!(
            // A world whose name never arrived has nothing to order on, so it
            // stays at the bottom in both directions like every other key.
            "ORDER BY COALESCE(w.name, '') = '' ASC, \
             w.name COLLATE NOCASE {direction}, w.id ASC"
        ),
        "updated" => format!(
            "ORDER BY COALESCE(w.updated_at, '') = '' ASC, \
             COALESCE(w.updated_at, '') {direction}, w.id ASC"
        ),
        "visits" => format!(
            "ORDER BY COALESCE(w.visits, -1) = -1 ASC, \
             COALESCE(w.visits, -1) {direction}, w.id ASC"
        ),
        "visited" => format!(
            "ORDER BY COALESCE(w.last_visited_at, '') = '' ASC, \
             COALESCE(w.last_visited_at, '') {direction}, w.id ASC"
        ),
        "myvisits" => format!(
            "ORDER BY w.visit_count {direction}, \
             COALESCE(w.last_visited_at, '') = '' ASC, \
             COALESCE(w.last_visited_at, '') {direction}, w.id ASC"
        ),
        // Summed rather than averaged: the question this answers is "where have
        // I actually spent my time", and one long session should count for more
        // than several short ones. A world whose visits were never timed sums to
        // zero and sorts with the rest of the unknowns instead of outranking
        // them, which is the honest ordering — it is not known to be more.
        "timespent" => format!(
            // The zero guard is unflipped for the same reason as the others: a
            // world whose visits were never timed sums to zero, which is an
            // unknown rather than a real "no time spent", so inverting must not
            // float it above the worlds that do have a measured total.
            "ORDER BY COALESCE((SELECT SUM(v.duration_ms) FROM world_visits v \
             WHERE v.world_id = w.id), 0) = 0 ASC, \
             COALESCE((SELECT SUM(v.duration_ms) FROM world_visits v \
             WHERE v.world_id = w.id), 0) {direction}, \
             COALESCE(w.last_visited_at, '') = '' ASC, \
             COALESCE(w.last_visited_at, '') {direction}, w.id ASC"
        ),
        // Every indexed picture for that world, including ones the gallery
        // hides until asked. A world with none sorts after the ones that have some.
        "photos" => format!(
            "ORDER BY (SELECT COUNT(*) FROM pictures p WHERE p.world_id = w.id) {direction}, \
             w.id ASC"
        ),
        "favorites" => format!(
            "ORDER BY COALESCE(w.api_favorite_count, -1) = -1 ASC, \
             COALESCE(w.api_favorite_count, -1) {direction}, w.id ASC"
        ),
        "created" => format!(
            "ORDER BY COALESCE(w.created_at, '') = '' ASC, \
             COALESCE(w.created_at, '') {direction}, w.id ASC"
        ),
        _ => format!("ORDER BY w.added_at {direction}, w.id ASC"),
    }
}

fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(", ")
}

fn load_where(
    connection: &Connection,
    where_sql: &str,
    values: Vec<rusqlite::types::Value>,
) -> Result<Vec<WorldDto>, String> {
    let sql = format!("SELECT {WORLD_COLUMNS} FROM worlds w WHERE {where_sql}");
    query_worlds(connection, &sql, values)
}

fn query_worlds(
    connection: &Connection,
    sql: &str,
    values: Vec<rusqlite::types::Value>,
) -> Result<Vec<WorldDto>, String> {
    let mut statement = connection.prepare(sql).map_err(|error| error.to_string())?;
    let mut rows = statement
        .query(params_from_iter(values.iter()))
        .map_err(|error| error.to_string())?;
    let mut worlds = Vec::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        worlds.push(read_world(row)?);
    }
    drop(rows);
    drop(statement);
    attach_tags(connection, &mut worlds)?;
    Ok(worlds)
}

fn read_world(row: &rusqlite::Row<'_>) -> Result<WorldDto, String> {
    let platforms_text: String = row.get(18).map_err(|error| error.to_string())?;
    let platforms = serde_json::from_str(&platforms_text).unwrap_or_default();
    let favorited: i64 = row.get(21).map_err(|error| error.to_string())?;
    Ok(WorldDto {
        id: row.get(0).map_err(|error| error.to_string())?,
        name: row.get(1).map_err(|error| error.to_string())?,
        description: row.get(2).map_err(|error| error.to_string())?,
        author_id: row.get(3).map_err(|error| error.to_string())?,
        author_name: row.get(4).map_err(|error| error.to_string())?,
        capacity: row.get(5).map_err(|error| error.to_string())?,
        recommended_capacity: row.get(6).map_err(|error| error.to_string())?,
        release_status: row.get(7).map_err(|error| error.to_string())?,
        image_url: row.get(8).map_err(|error| error.to_string())?,
        thumbnail_image_url: row.get(9).map_err(|error| error.to_string())?,
        thumbnail_path: row.get(10).map_err(|error| error.to_string())?,
        created_at: row.get(11).map_err(|error| error.to_string())?,
        updated_at: row.get(12).map_err(|error| error.to_string())?,
        publication_date: row.get(13).map_err(|error| error.to_string())?,
        labs_publication_date: row.get(14).map_err(|error| error.to_string())?,
        visits: row.get(15).map_err(|error| error.to_string())?,
        api_favorite_count: row.get(16).map_err(|error| error.to_string())?,
        preview_youtube_id: row.get(17).map_err(|error| error.to_string())?,
        platforms,
        added_at: row.get(19).map_err(|error| error.to_string())?,
        last_refreshed_at: row.get(20).map_err(|error| error.to_string())?,
        favorited: favorited != 0,
        fetch_error: row.get(22).map_err(|error| error.to_string())?,
        last_visited_at: row.get(23).map_err(|error| error.to_string())?,
        note: row.get(24).map_err(|error| error.to_string())?,
        visit_count: row.get(25).map_err(|error| error.to_string())?,
        user_tags: Vec::new(),
        api_tags: Vec::new(),
    })
}

fn attach_tags(connection: &Connection, worlds: &mut [WorldDto]) -> Result<(), String> {
    if worlds.is_empty() {
        return Ok(());
    }
    let mut sql = String::from(
        "SELECT wt.world_id, t.name, wt.source FROM world_tags wt
         JOIN tags t ON t.id = wt.tag_id
         WHERE wt.world_id IN (",
    );
    sql.push_str(&placeholders(worlds.len()));
    sql.push_str(") ORDER BY t.name COLLATE NOCASE");
    let values: Vec<rusqlite::types::Value> = worlds
        .iter()
        .map(|world| rusqlite::types::Value::Text(world.id.clone()))
        .collect();
    let mut index: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(worlds.len());
    for (slot, world) in worlds.iter().enumerate() {
        index.insert(world.id.clone(), slot);
    }
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query(params_from_iter(values.iter()))
        .map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let world_id: String = row.get(0).map_err(|error| error.to_string())?;
        let name: String = row.get(1).map_err(|error| error.to_string())?;
        let source: String = row.get(2).map_err(|error| error.to_string())?;
        let Some(&slot) = index.get(&world_id) else {
            continue;
        };
        let world = &mut worlds[slot];
        if source == "user" {
            world.user_tags.push(name);
        } else {
            world.api_tags.push(name);
        }
    }
    Ok(())
}

/// Record a world entry. Appends to `world_visits` and keeps the denormalized
/// `worlds.last_visited_at` cache in step for sorting.
///
/// Returns true only when this is a visit that was not already recorded, so
/// re-reading the same log lines on launch is silent. The visit is stored even
/// when the world is not in the library.
pub fn note_visit(
    connection: &Connection,
    id: &str,
    name: &str,
    location: &str,
    at: &str,
) -> Result<bool, String> {
    let inserted = connection
        .execute(
            "INSERT INTO world_visits (world_id, world_name, location, entered_at, source)
             VALUES (?1, ?2, ?3, ?4, 'log')
             ON CONFLICT(world_id, entered_at) DO NOTHING",
            params![id, name.trim(), location, at],
        )
        .map_err(|error| error.to_string())?;
    if inserted == 0 {
        return Ok(false);
    }
    connection
        .execute(
            "UPDATE worlds SET
                last_visited_at = CASE
                    WHEN last_visited_at IS NULL OR last_visited_at < ?2 THEN ?2
                    ELSE last_visited_at
                END,
                visit_count = visit_count + 1
             WHERE id = ?1",
            params![id, at],
        )
        .map_err(|error| error.to_string())?;
    Ok(true)
}

/// Fill in how long a visit lasted, from a leave line or from the last line the
/// session wrote.
///
/// Only rows that are still open are touched: a duration already recorded (by
/// an earlier replay, or by a VRCX import that knows better) is never
/// overwritten with a later guess.
pub fn note_leave(
    connection: &Connection,
    id: &str,
    at: &str,
    duration_ms: i64,
) -> Result<(), String> {
    if duration_ms <= 0 {
        return Ok(());
    }
    connection
        .execute(
            "UPDATE world_visits SET duration_ms = ?3
             WHERE world_id = ?1 AND entered_at = ?2 AND duration_ms IS NULL",
            params![id, at, duration_ms],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Read a value from `app_meta`.
pub fn meta_get(connection: &Connection, key: &str) -> Result<Option<String>, String> {
    connection
        .query_row(
            "SELECT value FROM app_meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())
}

/// Write or clear a value in `app_meta`. A `None` removes the key.
pub fn meta_set(connection: &Connection, key: &str, value: Option<&str>) -> Result<(), String> {
    match value {
        Some(value) => connection
            .execute(
                "INSERT INTO app_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|error| error.to_string())?,
        None => connection
            .execute("DELETE FROM app_meta WHERE key = ?1", params![key])
            .map_err(|error| error.to_string())?,
    };
    Ok(())
}

/// Visit count and first/last entry for one world, counting entries made
/// before the world was added to the library.
pub fn visit_stats(connection: &Connection, id: &str) -> Result<VisitStats, String> {
    connection
        .query_row(
            "SELECT COUNT(*), MIN(entered_at), MAX(entered_at),
                    COALESCE(SUM(duration_ms), 0), COUNT(duration_ms)
             FROM world_visits WHERE world_id = ?1",
            params![id],
            |row| {
                Ok(VisitStats {
                    count: row.get(0)?,
                    first_at: row.get(1)?,
                    last_at: row.get(2)?,
                    total_ms: row.get(3)?,
                    timed_count: row.get(4)?,
                })
            },
        )
        .map_err(|error| error.to_string())
}

/// One visit, for the history list under a world's stats.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VisitEntry {
    pub entered_at: String,
    pub duration_ms: Option<i64>,
    pub source: String,
}

/// Most recent visits to one world, newest first.
pub fn visit_history(
    connection: &Connection,
    id: &str,
    limit: usize,
) -> Result<Vec<VisitEntry>, String> {
    let mut statement = connection
        .prepare(
            "SELECT entered_at, duration_ms, source FROM world_visits
             WHERE world_id = ?1
             ORDER BY entered_at DESC
             LIMIT ?2",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![id, limit as i64], |row| {
            Ok(VisitEntry {
                entered_at: row.get(0)?,
                duration_ms: row.get(1)?,
                source: row.get(2)?,
            })
        })
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

/// Set one world's stored visit count from `world_visits`.
///
/// Used when a world is created after its visits, so the default of zero does
/// not hide history that was recorded first.
pub fn sync_visit_count(connection: &Connection, id: &str) -> Result<(), String> {
    connection
        .execute(
            "UPDATE worlds SET visit_count = (
                SELECT COUNT(*) FROM world_visits WHERE world_id = ?1
             ) WHERE id = ?1",
            params![id],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Recompute every world's stored visit count.
///
/// A bulk import or a clear touches thousands of rows, so one update is cheaper
/// than keeping the counter in step per row.
pub fn refresh_visit_counts(connection: &Connection) -> Result<(), String> {
    connection
        .execute(
            "UPDATE worlds SET visit_count = (
                SELECT COUNT(*) FROM world_visits WHERE world_id = worlds.id
             )",
            [],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Recently entered worlds, most recent first, whether or not they are in the
/// library. `in_library` lets the caller offer an add action.
pub fn recent_visits(
    connection: &Connection,
    limit: Option<usize>,
) -> Result<Vec<RecentVisit>, String> {
    // None requests all history. Only SQLite needs the negative LIMIT sentinel.
    let limit = limit.map_or(-1, |n| n.clamp(1, 200) as i64);
    let mut statement = connection
        .prepare(
            "SELECT v.world_id,
                    COALESCE(NULLIF(w.name, ''),
                             (SELECT named.world_name FROM world_visits named
                              WHERE named.world_id = v.world_id AND named.world_name <> ''
                              ORDER BY named.entered_at DESC LIMIT 1),
                             v.world_id),
                    MAX(v.entered_at),
                    COUNT(*),
                    w.id IS NOT NULL,
                    COALESCE(SUM(v.duration_ms), 0),
                    w.thumbnail_path, w.thumbnail_image_url,
                    (SELECT COUNT(*) FROM pictures p WHERE p.world_id = v.world_id)
             FROM world_visits v
             LEFT JOIN worlds w ON w.id = v.world_id
             GROUP BY v.world_id
             ORDER BY MAX(v.entered_at) DESC, v.world_id
             LIMIT ?1",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![limit], |row| {
            Ok(RecentVisit {
                world_id: row.get(0)?,
                world_name: row.get(1)?,
                last_at: row.get(2)?,
                count: row.get(3)?,
                in_library: row.get::<_, i64>(4)? != 0,
                total_ms: row.get(5)?,
                thumbnail_path: row.get(6)?,
                thumbnail_image_url: row.get(7)?,
                photo_count: row.get(8)?,
            })
        })
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

pub fn log_offsets(
    connection: &Connection,
) -> Result<std::collections::HashMap<String, i64>, String> {
    let mut statement = connection
        .prepare("SELECT path, position FROM log_offsets")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(rows.into_iter().collect())
}

pub fn save_log_offset(connection: &Connection, path: &str, position: i64) -> Result<(), String> {
    connection
        .execute(
            "INSERT INTO log_offsets (path, position) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET position = excluded.position",
            params![path, position],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn worlds_present(connection: &Connection, ids: &[String]) -> Result<Vec<bool>, String> {
    ids.iter().map(|id| world_exists(connection, id)).collect()
}

pub fn world_exists(connection: &Connection, id: &str) -> Result<bool, String> {
    let found: Option<i64> = connection
        .query_row("SELECT 1 FROM worlds WHERE id = ?1", params![id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(|error| error.to_string())?;
    Ok(found.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worlds::{parse_api_json, SAMPLE_WORLD_ID};

    fn sample() -> MappedWorld {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sample-data/wrld_00000000-0000-4000-8000-000000000001.json");
        let text = std::fs::read_to_string(path).unwrap();
        parse_api_json(&text).unwrap()
    }

    #[test]
    fn init_is_safe_to_run_twice() {
        let connection = open_memory().unwrap();
        // A fresh database is stamped at the schema it was created from. A
        // second init must not try to rebuild tables that already have that shape.
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 18);
        init(&connection).unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 18);
    }

    #[test]
    fn a_version_sixteen_database_stores_visit_counts() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE worlds (
                    id TEXT PRIMARY KEY,
                    added_at TEXT NOT NULL
                );
                CREATE TABLE world_visits (
                    world_id TEXT NOT NULL,
                    entered_at TEXT NOT NULL,
                    PRIMARY KEY (world_id, entered_at)
                );
                INSERT INTO worlds (id, added_at) VALUES ('wrld_a', '2026-01-01T00:00:00');
                INSERT INTO world_visits (world_id, entered_at)
                    VALUES ('wrld_a', '2026-01-02T00:00:00'), ('wrld_a', '2026-01-03T00:00:00');
                PRAGMA user_version = 16;",
            )
            .unwrap();

        init(&connection).unwrap();

        let count: i64 = connection
            .query_row(
                "SELECT visit_count FROM worlds WHERE id = 'wrld_a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn a_version_twelve_database_gains_the_picture_thumbs_table() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        // The shape a v12 install left behind: no thumbnail table at all.
        connection
            .execute_batch(
                "CREATE TABLE pictures (
                    path TEXT PRIMARY KEY, file_name TEXT NOT NULL,
                    file_size INTEGER NOT NULL, modified_at INTEGER NOT NULL,
                    taken_at TEXT, width INTEGER, height INTEGER,
                    world_id TEXT NOT NULL DEFAULT '', world_name TEXT NOT NULL DEFAULT '',
                    author_id TEXT NOT NULL DEFAULT '', author_name TEXT NOT NULL DEFAULT '',
                    instance_id TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '',
                    players TEXT NOT NULL DEFAULT '[]', search_text TEXT NOT NULL DEFAULT '',
                    indexed_at TEXT NOT NULL
                );
                PRAGMA user_version = 12;",
            )
            .unwrap();

        init(&connection).unwrap();

        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 18);
        // The table is usable, and a second run is a no-op.
        let columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('picture_thumbs')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 6);
        init(&connection).unwrap();
    }

    #[test]
    fn worlds_present_flags_ids_already_in_the_library() {
        let connection = open_memory().unwrap();
        let world = sample();
        save_mapped(&connection, &world, None, "2026-01-01T00:00:00Z").unwrap();
        let other = "wrld_00000000-0000-4000-8000-000000000099".to_string();
        let flags = worlds_present(&connection, &[world.id.clone(), other]).unwrap();
        assert_eq!(flags, vec![true, false]);
    }

    #[test]
    fn a_version_thirteen_database_loses_the_colour_column_and_keeps_its_rows() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        // The shape a v13 install left behind: the table still has `color`.
        connection
            .execute_batch(
                "CREATE TABLE picture_thumbs (
                    path TEXT PRIMARY KEY,
                    file_size INTEGER NOT NULL,
                    modified_at INTEGER NOT NULL,
                    thumb_file TEXT,
                    color INTEGER,
                    error TEXT,
                    created_at TEXT NOT NULL
                );
                INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, color, error, created_at)
                    VALUES ('a.png', 10, 20, 'C:/tiles/a.jpg', 0x123456, NULL, '');
                PRAGMA user_version = 13;",
            )
            .unwrap();

        init(&connection).unwrap();

        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 18);
        // `color` is gone, and the row survived with its tile intact.
        let has_color: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('picture_thumbs') WHERE name = 'color'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_color, 0);
        let (path, thumb): (String, Option<String>) = connection
            .query_row("SELECT path, thumb_file FROM picture_thumbs", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(path, "a.png");
        assert_eq!(thumb.as_deref(), Some("C:/tiles/a.jpg"));
    }

    #[test]
    fn a_version_fourteen_database_gains_picture_favorites() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pictures (
                    path TEXT PRIMARY KEY, file_name TEXT NOT NULL,
                    file_size INTEGER NOT NULL, modified_at INTEGER NOT NULL,
                    taken_at TEXT, width INTEGER, height INTEGER,
                    world_id TEXT NOT NULL DEFAULT '', world_name TEXT NOT NULL DEFAULT '',
                    author_id TEXT NOT NULL DEFAULT '', author_name TEXT NOT NULL DEFAULT '',
                    instance_id TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '',
                    players TEXT NOT NULL DEFAULT '[]', search_text TEXT NOT NULL DEFAULT '',
                    indexed_at TEXT NOT NULL
                );
                INSERT INTO pictures (path, file_name, file_size, modified_at, indexed_at)
                    VALUES ('a.png', 'a.png', 1, 1, '');
                PRAGMA user_version = 14;",
            )
            .unwrap();

        init(&connection).unwrap();

        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 18);
        let favorited: i64 = connection
            .query_row(
                "SELECT favorited FROM pictures WHERE path = 'a.png'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(favorited, 0);
    }

    #[test]
    fn a_version_six_database_gains_duration_and_source() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        // The shape a v6 install left behind: visits with no length and no
        // record of where they came from.
        connection
            .execute_batch(
                "CREATE TABLE worlds (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '',
                    description TEXT NOT NULL DEFAULT '', author_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '', capacity INTEGER,
                    recommended_capacity INTEGER, release_status TEXT NOT NULL DEFAULT '',
                    image_url TEXT NOT NULL DEFAULT '', thumbnail_image_url TEXT NOT NULL DEFAULT '',
                    thumbnail_path TEXT, created_at TEXT, updated_at TEXT,
                    publication_date TEXT, labs_publication_date TEXT, visits INTEGER,
                    api_favorite_count INTEGER, preview_youtube_id TEXT,
                    platforms TEXT NOT NULL DEFAULT '[]',
                    added_at TEXT NOT NULL, last_refreshed_at TEXT,
                    favorited INTEGER NOT NULL DEFAULT 0, fetch_error TEXT, last_visited_at TEXT
                );
                CREATE TABLE world_visits (
                    id INTEGER PRIMARY KEY, world_id TEXT NOT NULL,
                    world_name TEXT NOT NULL DEFAULT '', location TEXT NOT NULL DEFAULT '',
                    entered_at TEXT NOT NULL, UNIQUE (world_id, entered_at)
                );
                CREATE TABLE saved_filters (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                    query TEXT NOT NULL DEFAULT '',
                    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags)),
                    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
                    release_statuses TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(release_statuses)),
                    favorited_only INTEGER NOT NULL DEFAULT 0 CHECK (favorited_only IN (0, 1)),
                    sort TEXT NOT NULL DEFAULT 'added',
                    author_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL
                );
                INSERT INTO world_visits (world_id, world_name, entered_at)
                    VALUES ('wrld_a', 'A', '2026-11-01T10:00:00');
                PRAGMA user_version = 6;",
            )
            .unwrap();

        init(&connection).unwrap();

        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 18);
        // The existing visit survives with an unknown duration and a log
        // origin, which is the only way it could have been recorded.
        let (duration, source): (Option<i64>, String) = connection
            .query_row(
                "SELECT duration_ms, source FROM world_visits WHERE world_id = 'wrld_a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(duration, None);
        assert_eq!(source, "log");
    }

    #[test]
    fn ensure_stub_adds_placeholder_and_never_overwrites() {
        let connection = open_memory().unwrap();
        ensure_stub(
            &connection,
            "wrld_stub",
            "  Stub World  ",
            "2026-11-26T00:00:00Z",
        )
        .unwrap();
        let loaded = load_world(&connection, "wrld_stub").unwrap().unwrap();
        assert_eq!(loaded.name, "Stub World");
        assert!(loaded.fetch_error.is_some());
        assert!(world_exists(&connection, "wrld_stub").unwrap());

        // A second auto-add for the same world must not clobber the first row.
        ensure_stub(
            &connection,
            "wrld_stub",
            "Other Name",
            "2026-11-27T00:00:00Z",
        )
        .unwrap();
        let again = load_world(&connection, "wrld_stub").unwrap().unwrap();
        assert_eq!(again.name, "Stub World");
        assert_eq!(again.added_at, "2026-11-26T00:00:00Z");

        // An empty name falls back to the id so the row is still usable.
        ensure_stub(&connection, "wrld_blank", "   ", "2026-11-26T00:00:00Z").unwrap();
        assert_eq!(
            load_world(&connection, "wrld_blank").unwrap().unwrap().name,
            "wrld_blank"
        );
    }

    #[test]
    fn sample_world_roundtrip_keeps_local_fields() {
        let connection = open_memory().unwrap();
        let mapped = sample();
        ensure_stub(
            &connection,
            &mapped.id,
            &mapped.name,
            "2026-11-26T00:00:00Z",
        )
        .unwrap();
        save_mapped(
            &connection,
            &mapped,
            Some("C:/thumbs/a.jpg"),
            "2026-11-26T01:00:00Z",
        )
        .unwrap();
        replace_api_tags(&connection, &mapped.id, &mapped.api_tags).unwrap();
        set_user_tags(&connection, &mapped.id, &["filming".into()]).unwrap();
        set_favorite(&connection, &mapped.id, true).unwrap();

        let loaded = load_world(&connection, &mapped.id).unwrap().unwrap();
        assert_eq!(loaded.name, mapped.name);
        assert_eq!(loaded.visits, Some(1_031_605));
        assert_eq!(loaded.api_favorite_count, Some(3242));
        assert_eq!(loaded.thumbnail_path.as_deref(), Some("C:/thumbs/a.jpg"));
        assert_eq!(loaded.added_at, "2026-11-26T00:00:00Z");
        assert_eq!(
            loaded.last_refreshed_at.as_deref(),
            Some("2026-11-26T01:00:00Z")
        );
        assert!(loaded.favorited);
        assert_eq!(loaded.user_tags, vec!["filming".to_string()]);
        assert!(loaded.api_tags.iter().any(|tag| tag == "author_tag_idle"));
        assert_eq!(
            loaded.platforms,
            vec![
                "standalonewindows".to_string(),
                "android".to_string(),
                "ios".to_string()
            ]
        );

        save_mapped(&connection, &mapped, None, "2026-11-26T02:00:00Z").unwrap();
        replace_api_tags(&connection, &mapped.id, &["system_updated_recently".into()]).unwrap();
        let refreshed = load_world(&connection, &mapped.id).unwrap().unwrap();
        assert_eq!(refreshed.thumbnail_path.as_deref(), Some("C:/thumbs/a.jpg"));
        assert_eq!(refreshed.added_at, "2026-11-26T00:00:00Z");
        assert!(refreshed.favorited);
        assert_eq!(refreshed.user_tags, vec!["filming".to_string()]);
        assert_eq!(
            refreshed.api_tags,
            vec!["system_updated_recently".to_string()]
        );
        assert!(!refreshed
            .api_tags
            .iter()
            .any(|tag| tag == "author_tag_idle"));
    }

    #[test]
    fn a_note_survives_a_refresh_and_is_searchable() {
        let connection = open_memory().unwrap();
        let mapped = sample();
        save_mapped(&connection, &mapped, None, "2026-11-26T01:00:00Z").unwrap();

        set_note(&connection, &mapped.id, "bring the projection lens").unwrap();
        assert_eq!(
            load_world(&connection, &mapped.id).unwrap().unwrap().note,
            "bring the projection lens"
        );

        // A refresh rewrites every API-owned column; the note is not one of
        // them, so it has to come through untouched.
        save_mapped(&connection, &mapped, None, "2026-11-26T02:00:00Z").unwrap();
        assert_eq!(
            load_world(&connection, &mapped.id).unwrap().unwrap().note,
            "bring the projection lens"
        );

        // The note is in the FTS index, so a word only it contains finds the
        // world. Nothing else in the sample row says "projection".
        let query = SearchQuery {
            query: "projection".into(),
            tags: Vec::new(),
            platforms: Vec::new(),
            release_statuses: Vec::new(),
            favorited_only: false,
            never_visited: false,
            untagged: false,
            exclude: Vec::new(),
            author_id: String::new(),
            author_name: String::new(),
            sort: default_sort(),
        };
        let found = search(&connection, &query).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, mapped.id);

        // Clearing it must also clear it from the index.
        set_note(&connection, &mapped.id, "").unwrap();
        assert!(search(&connection, &query).unwrap().is_empty());
    }

    #[test]
    fn search_filters_text_tags_platform_status_and_favorite() {
        let connection = open_memory().unwrap();
        let mut forge = sample();
        save_mapped(&connection, &forge, None, "2026-11-26T01:00:00Z").unwrap();
        replace_api_tags(&connection, &forge.id, &forge.api_tags).unwrap();
        set_user_tags(&connection, &forge.id, &["filming".into(), "chill".into()]).unwrap();
        set_favorite(&connection, &forge.id, true).unwrap();

        let mut other = MappedWorld {
            id: "wrld_aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
            name: "Quiet Room".into(),
            description: "Nothing happening.".into(),
            author_id: "usr_1".into(),
            author_name: "Someone".into(),
            capacity: Some(8),
            recommended_capacity: None,
            release_status: "private".into(),
            image_url: String::new(),
            thumbnail_image_url: String::new(),
            created_at: None,
            updated_at: None,
            publication_date: None,
            labs_publication_date: None,
            visits: Some(3),
            api_favorite_count: None,
            preview_youtube_id: None,
            platforms: vec!["android".into()],
            api_tags: vec![],
        };
        let _ = &mut forge;
        save_mapped(&connection, &other, None, "2026-11-26T03:00:00Z").unwrap();
        set_user_tags(&connection, &other.id, &["chill".into()]).unwrap();
        other.release_status = "private".into();

        let forge_hits = search(
            &connection,
            &SearchQuery {
                query: "sample".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(forge_hits.len(), 1);
        assert_eq!(forge_hits[0].id, SAMPLE_WORLD_ID);

        let both_tags = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec!["filming".into(), "chill".into()],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "name".into(),
            },
        )
        .unwrap();
        assert_eq!(both_tags.len(), 1);
        assert_eq!(both_tags[0].id, SAMPLE_WORLD_ID);

        let chill = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec!["chill".into()],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "name".into(),
            },
        )
        .unwrap();
        assert_eq!(chill.len(), 2);

        let api_tag = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec!["author_tag_idle".into()],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(api_tag.len(), 1);

        let quest = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec!["android".into()],
                release_statuses: vec!["private".into()],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "visits".into(),
            },
        )
        .unwrap();
        assert_eq!(quest.len(), 1);
        assert_eq!(quest[0].name, "Quiet Room");

        // The filter chips read "Private" while the API stores "private"; the
        // capitalised spelling has to match the same rows.
        let capitalised = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec!["Private".into(), "Hidden".into()],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "visits".into(),
            },
        )
        .unwrap();
        assert_eq!(capitalised.len(), 1);
        assert_eq!(capitalised[0].name, "Quiet Room");

        let favorites = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: true,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "updated".into(),
            },
        )
        .unwrap();
        assert_eq!(favorites.len(), 1);
        assert!(favorites[0].favorited);

        let by_author = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: "usr_1".into(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(by_author.len(), 1);
        assert_eq!(by_author[0].name, "Quiet Room");

        let nonsense = search(
            &connection,
            &SearchQuery {
                query: "***".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert!(nonsense.is_empty());

        let either = search(
            &connection,
            &SearchQuery {
                query: "sample OR quiet".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "name".into(),
            },
        )
        .unwrap();
        assert_eq!(either.len(), 2);

        let tagged = search(
            &connection,
            &SearchQuery {
                query: "sample AND #filming".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].id, SAMPLE_WORLD_ID);

        let excluded = search(
            &connection,
            &SearchQuery {
                query: "NOT #filming".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "name".into(),
            },
        )
        .unwrap();
        assert!(excluded.iter().all(|world| world.id != SAMPLE_WORLD_ID));
        assert!(excluded.iter().any(|world| world.name == "Quiet Room"));

        let typo = search(
            &connection,
            &SearchQuery {
                query: "Sampel".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(typo.len(), 1);
        assert_eq!(typo[0].id, SAMPLE_WORLD_ID);

        assert!(search(
            &connection,
            &SearchQuery {
                query: "(forge".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .is_err());
    }

    /// A world with no visit row is "unvisited", and the time-spent order
    /// ranks by the summed duration rather than by visit count.
    #[test]
    fn search_filters_unvisited_and_orders_by_time_spent() {
        let connection = open_memory().unwrap();
        let played = sample();
        save_mapped(&connection, &played, None, "2026-11-26T01:00:00Z").unwrap();
        let mut idle = played.clone();
        idle.id = "wrld_aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into();
        idle.name = "Quiet Room".into();
        save_mapped(&connection, &idle, None, "2026-11-26T02:00:00Z").unwrap();

        // Two short visits to the first world, one longer visit to the second:
        // ordering by total time must put the second first even though the
        // first has more visits.
        note_visit(
            &connection,
            &played.id,
            "Forge",
            "a:1",
            "2026-11-27T10:00:00",
        )
        .unwrap();
        note_leave(
            &connection,
            &played.id,
            "2026-11-27T10:00:00",
            30 * 60 * 1000,
        )
        .unwrap();
        note_visit(
            &connection,
            &played.id,
            "Forge",
            "a:2",
            "2026-11-27T12:00:00",
        )
        .unwrap();
        note_leave(
            &connection,
            &played.id,
            "2026-11-27T12:00:00",
            30 * 60 * 1000,
        )
        .unwrap();
        note_visit(
            &connection,
            &idle.id,
            "Quiet Room",
            "b:1",
            "2026-11-27T14:00:00",
        )
        .unwrap();
        note_leave(
            &connection,
            &idle.id,
            "2026-11-27T14:00:00",
            3 * 60 * 60 * 1000,
        )
        .unwrap();

        let by_time = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "timespent".into(),
            },
        )
        .unwrap();
        assert_eq!(by_time.len(), 2);
        assert_eq!(by_time[0].id, idle.id);

        let unvisited = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: true,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert!(unvisited.is_empty());

        // A third world that was never entered is the only one left.
        let mut fresh = played.clone();
        fresh.id = "wrld_bbbbbbbb-cccc-dddd-eeee-ffffffffffff".into();
        fresh.name = "Untouched".into();
        save_mapped(&connection, &fresh, None, "2026-11-26T03:00:00Z").unwrap();
        let unvisited = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: true,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(unvisited.len(), 1);
        assert_eq!(unvisited[0].id, fresh.id);
    }

    /// "Untagged" counts only the user's own tags: VRChat labels almost every
    /// world with `author_tag_` and `admin_` tags, so counting those would
    /// report nothing as untagged.
    #[test]
    fn search_filters_worlds_with_no_user_tags() {
        let connection = open_memory().unwrap();
        let forge = sample();
        save_mapped(&connection, &forge, None, "2026-11-26T01:00:00Z").unwrap();
        replace_api_tags(&connection, &forge.id, &forge.api_tags).unwrap();
        set_user_tags(&connection, &forge.id, &["chill".into()]).unwrap();

        let mut bare = forge.clone();
        bare.id = "wrld_aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into();
        bare.name = "Bare Room".into();
        save_mapped(&connection, &bare, None, "2026-11-26T02:00:00Z").unwrap();
        // Only VRChat's tags: still untagged as far as the user is concerned.
        replace_api_tags(&connection, &bare.id, &bare.api_tags).unwrap();
        assert!(!bare.api_tags.is_empty());

        let untagged = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: true,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(untagged.len(), 1);
        assert_eq!(untagged[0].id, bare.id);

        // Clearing the only user tag makes the first world untagged too.
        set_user_tags(&connection, &forge.id, &[]).unwrap();
        let untagged = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: true,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(untagged.len(), 2);
    }

    /// An unknown length stays unknown: a visit with no leave line is never
    /// filled from the next visit's start, because that gap also contains menu
    /// time and time away from VRChat.
    #[test]
    fn an_open_visit_stays_untimed() {
        let connection = open_memory().unwrap();
        note_visit(&connection, "wrld_1", "One", "a:1", "2026-11-27T10:00:00").unwrap();
        note_visit(&connection, "wrld_2", "Two", "b:1", "2026-11-27T10:30:00").unwrap();

        let stats = visit_stats(&connection, "wrld_1").unwrap();
        assert_eq!(stats.total_ms, 0);
        assert_eq!(stats.count, 1);
        assert_eq!(stats.timed_count, 0);
    }

    /// A recorded duration is never overwritten, so a replayed log or a VRCX
    /// import that knows better cannot be clobbered by a later close.
    #[test]
    fn a_known_duration_is_not_overwritten() {
        let connection = open_memory().unwrap();
        note_visit(&connection, "wrld_1", "One", "a:1", "2026-11-27T10:00:00").unwrap();
        note_leave(&connection, "wrld_1", "2026-11-27T10:00:00", 20 * 60 * 1000).unwrap();
        note_leave(&connection, "wrld_1", "2026-11-27T10:00:00", 99 * 60 * 1000).unwrap();
        assert_eq!(
            visit_stats(&connection, "wrld_1").unwrap().total_ms,
            20 * 60 * 1000
        );
    }

    /// The open visit has to survive a restart, because it is the only record
    /// that a visit was ever in progress.
    #[test]
    fn the_open_visit_roundtrips_through_meta() {
        let connection = open_memory().unwrap();
        assert_eq!(meta_get(&connection, "open_visit").unwrap(), None);
        meta_set(&connection, "open_visit", Some(r#"{"world_id":"wrld_1"}"#)).unwrap();
        assert_eq!(
            meta_get(&connection, "open_visit").unwrap().as_deref(),
            Some(r#"{"world_id":"wrld_1"}"#)
        );
        meta_set(&connection, "open_visit", Some(r#"{"world_id":"wrld_2"}"#)).unwrap();
        assert_eq!(
            meta_get(&connection, "open_visit").unwrap().as_deref(),
            Some(r#"{"world_id":"wrld_2"}"#)
        );
        meta_set(&connection, "open_visit", None).unwrap();
        assert_eq!(meta_get(&connection, "open_visit").unwrap(), None);
    }

    #[test]
    fn photos_sort_puts_the_world_with_more_pictures_first() {
        let connection = open_memory().unwrap();
        let mut busy = sample();
        busy.id = "wrld_00000000-0000-4000-8000-0000000000b1".into();
        let mut quiet = sample();
        quiet.id = "wrld_00000000-0000-4000-8000-0000000000b2".into();
        save_mapped(&connection, &busy, None, "2026-11-26T01:00:00Z").unwrap();
        save_mapped(&connection, &quiet, None, "2026-11-26T02:00:00Z").unwrap();
        for (path, world_id) in [
            ("a.png", busy.id.as_str()),
            ("b.png", busy.id.as_str()),
            ("c.png", quiet.id.as_str()),
            ("loose.png", ""),
        ] {
            connection
                .execute(
                    "INSERT INTO pictures (path, file_name, file_size, modified_at, world_id, indexed_at)
                     VALUES (?1, ?1, 1, 1, ?2, '2026-11-26T00:00:00Z')",
                    params![path, world_id],
                )
                .unwrap();
        }

        let found = search(
            &connection,
            &SearchQuery {
                sort: "photos".into(),
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, busy.id);
        assert_eq!(found[1].id, quiet.id);
    }

    #[test]
    fn tag_counts_follow_the_worlds_currently_listed() {
        let connection = open_memory().unwrap();
        let mut horror = sample();
        horror.id = "wrld_00000000-0000-4000-8000-0000000000a1".into();
        let mut chill_only = sample();
        chill_only.id = "wrld_00000000-0000-4000-8000-0000000000a2".into();
        save_mapped(&connection, &horror, None, "2026-11-26T01:00:00Z").unwrap();
        save_mapped(&connection, &chill_only, None, "2026-11-26T01:00:00Z").unwrap();
        set_user_tags(&connection, &horror.id, &["Horror".into(), "Chill".into()]).unwrap();
        set_user_tags(&connection, &chill_only.id, &["Chill".into()]).unwrap();
        set_favorite(&connection, &horror.id, true).unwrap();

        let favorited = tag_summary(
            &connection,
            &SearchQuery {
                favorited_only: true,
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(user_count(&favorited, "Horror"), 1);
        assert_eq!(user_count(&favorited, "Chill"), 1);

        // The selected tag stays in the filter, so Chill counts only the
        // listed Horror world, not the other world that is also Chill.
        let within_horror = tag_summary(
            &connection,
            &SearchQuery {
                tags: vec!["Horror".into()],
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(user_count(&within_horror, "Horror"), 1);
        assert_eq!(user_count(&within_horror, "Chill"), 1);
    }

    fn user_count(counts: &[TagCount], name: &str) -> i64 {
        counts
            .iter()
            .find(|tag| tag.name == name && tag.source == "user")
            .map(|tag| tag.count)
            .unwrap_or(0)
    }

    #[test]
    fn tag_counts_and_saved_filters_roundtrip() {
        let connection = open_memory().unwrap();
        let forge = sample();
        save_mapped(&connection, &forge, None, "2026-11-26T01:00:00Z").unwrap();
        replace_api_tags(&connection, &forge.id, &forge.api_tags).unwrap();
        set_user_tags(&connection, &forge.id, &["filming".into(), "chill".into()]).unwrap();
        let counts = tag_summary(&connection, &SearchQuery::default()).unwrap();
        assert_eq!(
            counts
                .iter()
                .find(|tag| tag.name == "filming" && tag.source == "user")
                .unwrap()
                .count,
            1
        );
        assert!(counts
            .iter()
            .any(|tag| tag.name == "author_tag_idle" && tag.source == "api"));

        set_user_tags(
            &connection,
            &forge.id,
            &["Vibe / Dark".into(), "Vibe/Chill".into()],
        )
        .unwrap();
        let grouped = tag_summary(&connection, &SearchQuery::default()).unwrap();
        assert_eq!(
            grouped
                .iter()
                .find(|tag| tag.name == "Vibe/Dark")
                .unwrap()
                .count,
            1
        );
        assert_eq!(
            grouped.iter().find(|tag| tag.name == "Vibe").unwrap().count,
            1
        );

        let parent = search(
            &connection,
            &SearchQuery {
                query: "#Vibe".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(parent.len(), 1);
        assert_eq!(parent[0].id, forge.id);

        let child = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec!["Vibe/Dark".into()],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert_eq!(child.len(), 1);

        let leaf_only = search(
            &connection,
            &SearchQuery {
                query: "#Dark".into(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .unwrap();
        assert!(leaf_only.is_empty());

        let saved = save_filter(
            &connection,
            &SavedFilter {
                id: 0,
                name: "Filming spots".into(),
                query: "sample OR #filming".into(),
                tags: vec!["chill".into()],
                platforms: vec!["standalonewindows".into()],
                release_statuses: vec!["public".into()],
                favorited_only: true,
                never_visited: false,
                untagged: true,
                exclude: Vec::new(),
                sort: "name".into(),
                author_id: "usr_1".into(),
                author_name: "Someone".into(),
            },
        )
        .unwrap();
        assert!(saved.id > 0);
        let listed = list_saved_filters(&connection).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].query, "sample OR #filming");
        assert_eq!(listed[0].tags, vec!["chill".to_string()]);
        assert!(listed[0].favorited_only);
        assert!(listed[0].untagged);
        assert_eq!(listed[0].author_id, "usr_1");
        assert_eq!(listed[0].author_name, "Someone");
        delete_saved_filter(&connection, saved.id).unwrap();
        assert!(list_saved_filters(&connection).unwrap().is_empty());
    }

    #[test]
    fn note_visit_counts_each_entry_and_ignores_repeats() {
        let connection = open_memory().unwrap();
        save_mapped(&connection, &sample(), None, "2026-11-01T00:00:00").unwrap();

        // Three separate entries into the same world.
        assert!(note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "wrld_x:1",
            "2026-11-02T10:00:00"
        )
        .unwrap());
        assert!(note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "wrld_x:2",
            "2026-11-02T14:30:00"
        )
        .unwrap());
        assert!(note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "wrld_x:3",
            "2026-11-03T09:15:00"
        )
        .unwrap());

        // The same log line parsed again on relaunch must not add a visit.
        assert!(!note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "wrld_x:1",
            "2026-11-02T10:00:00"
        )
        .unwrap());
        assert!(!note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "wrld_x:3",
            "2026-11-03T09:15:00"
        )
        .unwrap());

        let stats = visit_stats(&connection, SAMPLE_WORLD_ID).unwrap();
        assert_eq!(stats.count, 3);
        assert_eq!(stats.first_at.as_deref(), Some("2026-11-02T10:00:00"));
        assert_eq!(stats.last_at.as_deref(), Some("2026-11-03T09:15:00"));

        // The denormalized cache tracks the newest entry.
        let world = load_world(&connection, SAMPLE_WORLD_ID).unwrap().unwrap();
        assert_eq!(
            world.last_visited_at.as_deref(),
            Some("2026-11-03T09:15:00")
        );
        assert_eq!(world.visit_count, 3);
    }

    #[test]
    fn visits_are_kept_for_worlds_outside_the_library() {
        let connection = open_memory().unwrap();
        let drifter = "wrld_11111111-2222-3333-4444-555555555555";
        assert!(note_visit(
            &connection,
            drifter,
            "Somewhere Else",
            "",
            "2026-11-04T12:00:00"
        )
        .unwrap());

        // Not in the library, so it has no world row...
        assert!(load_world(&connection, drifter).unwrap().is_none());
        // ...but the visit is still counted.
        assert_eq!(visit_stats(&connection, drifter).unwrap().count, 1);

        let recent = recent_visits(&connection, Some(10)).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].world_id, drifter);
        assert_eq!(recent[0].world_name, "Somewhere Else");
        assert!(!recent[0].in_library);
    }

    #[test]
    fn deleting_a_world_keeps_its_visit_history() {
        let connection = open_memory().unwrap();
        save_mapped(&connection, &sample(), None, "2026-11-01T00:00:00").unwrap();
        note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "",
            "2026-11-02T10:00:00",
        )
        .unwrap();
        note_visit(
            &connection,
            SAMPLE_WORLD_ID,
            "Forge",
            "",
            "2026-11-05T10:00:00",
        )
        .unwrap();

        delete_world(&connection, SAMPLE_WORLD_ID).unwrap();

        // The library entry is gone; where the user actually went is not.
        assert!(load_world(&connection, SAMPLE_WORLD_ID).unwrap().is_none());
        assert_eq!(visit_stats(&connection, SAMPLE_WORLD_ID).unwrap().count, 2);
        let recent = recent_visits(&connection, Some(10)).unwrap();
        assert_eq!(recent[0].count, 2);
        assert!(!recent[0].in_library);
    }

    #[test]
    fn recent_visits_uses_latest_known_name_without_changing_last_entry() {
        let connection = open_memory().unwrap();
        let id = "wrld_aaaaaaaa-0000-0000-0000-000000000000";
        note_visit(&connection, id, "Old", "", "2026-11-01T08:00:00").unwrap();
        note_visit(&connection, id, "Garden", "", "2026-11-02T08:00:00").unwrap();
        note_visit(&connection, id, "", "", "2026-11-03T08:00:00").unwrap();
        let rows = recent_visits(&connection, Some(10)).unwrap();
        assert_eq!(rows[0].world_name, "Garden");
        assert_eq!(rows[0].last_at, "2026-11-03T08:00:00");
        assert_eq!(rows[0].count, 3);
    }

    #[test]
    fn recent_visits_can_include_all_worlds_and_saved_thumbnails() {
        let connection = open_memory().unwrap();
        for i in 0..201 {
            let id = format!("wrld_{i:08}-0000-0000-0000-000000000000");
            note_visit(&connection, &id, "Logged", "", "2026-11-01T08:00:00").unwrap();
        }
        let id = "wrld_00000000-0000-0000-0000-000000000000";
        ensure_stub(&connection, id, "Saved", "2026-11-02T00:00:00").unwrap();
        connection
            .execute(
                "UPDATE worlds SET thumbnail_path = 'cached.png',
                                 thumbnail_image_url = 'https://example.invalid/image.png' WHERE id = ?1",
                [id],
            )
            .unwrap();
        let rows = recent_visits(&connection, None).unwrap();
        assert_eq!(rows.len(), 201);
        assert_eq!(rows[0].world_name, "Saved");
        assert_eq!(rows[0].thumbnail_path.as_deref(), Some("cached.png"));
        assert!(rows[0].in_library);
        assert!(!rows[200].in_library);
        assert_eq!(
            rows[0].thumbnail_image_url.as_deref(),
            Some("https://example.invalid/image.png")
        );
        assert_eq!(rows[200].thumbnail_path, None);
        assert_eq!(rows[200].thumbnail_image_url, None);
        assert_eq!(recent_visits(&connection, Some(20)).unwrap().len(), 20);
        assert_eq!(recent_visits(&connection, Some(0)).unwrap().len(), 1);
        assert_eq!(recent_visits(&connection, Some(201)).unwrap().len(), 200);
    }

    #[test]
    fn recent_visits_groups_by_world_and_orders_by_newest() {
        let connection = open_memory().unwrap();
        let a = "wrld_aaaaaaaa-0000-0000-0000-000000000000";
        let b = "wrld_bbbbbbbb-0000-0000-0000-000000000000";
        note_visit(&connection, a, "Older", "", "2026-11-01T08:00:00").unwrap();
        note_visit(&connection, b, "Newer", "", "2026-11-02T08:00:00").unwrap();
        note_visit(&connection, a, "Older", "", "2026-11-03T08:00:00").unwrap();

        connection
            .execute(
                "INSERT INTO pictures (path, file_name, file_size, modified_at, indexed_at, world_id)
                 VALUES ('one.png', 'one.png', 1, 1, '2026-11-03', ?1)",
                [a],
            )
            .unwrap();
        let recent = recent_visits(&connection, Some(10)).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].photo_count, 1);
        assert_eq!(recent[1].photo_count, 0);
        assert_eq!(recent[0].world_id, a);
        assert_eq!(recent[0].count, 2);
        assert_eq!(recent[1].world_id, b);
        assert_eq!(recent[1].count, 1);
    }

    #[test]
    fn sorting_by_my_visits_outranks_the_api_count() {
        let connection = open_memory().unwrap();
        let popular = "wrld_cccccccc-0000-0000-0000-000000000000";
        let mine = "wrld_dddddddd-0000-0000-0000-000000000000";
        ensure_stub(&connection, popular, "Popular", "2026-11-01T00:00:00").unwrap();
        ensure_stub(&connection, mine, "Mine", "2026-11-01T00:00:00").unwrap();
        connection
            .execute(
                "UPDATE worlds SET visits = 9000000 WHERE id = ?1",
                params![popular],
            )
            .unwrap();
        note_visit(&connection, mine, "Mine", "", "2026-11-02T08:00:00").unwrap();
        note_visit(&connection, mine, "Mine", "", "2026-11-03T08:00:00").unwrap();

        let by_mine = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: Vec::new(),
                platforms: Vec::new(),
                release_statuses: Vec::new(),
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                author_id: String::new(),
                author_name: String::new(),
                sort: "myvisits".into(),
            },
        )
        .unwrap();
        assert_eq!(by_mine[0].id, mine);
        assert_eq!(by_mine[0].visit_count, 2);
        assert_eq!(by_mine[1].visit_count, 0);
    }

    #[test]
    fn set_user_tags_many_adds_and_removes_per_world() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();
        ensure_stub(&connection, "wrld_b", "B", "2026-11-26T00:00:00Z").unwrap();
        set_user_tags(&connection, "wrld_a", &["keep".into(), "drop".into()]).unwrap();
        set_user_tags(&connection, "wrld_b", &["drop".into()]).unwrap();

        let changed = set_user_tags_many(
            &connection,
            &["wrld_a".into(), "wrld_b".into()],
            &["added".into()],
            &["drop".into()],
        )
        .unwrap();
        assert_eq!(changed, 2);

        let a = user_tags_of(&connection, "wrld_a").unwrap();
        assert_eq!(a, vec!["added".to_string(), "keep".to_string()]);
        let b = user_tags_of(&connection, "wrld_b").unwrap();
        assert_eq!(b, vec!["added".to_string()]);
    }

    #[test]
    fn set_user_tags_many_skips_worlds_not_in_the_library() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();

        let changed = set_user_tags_many(
            &connection,
            &["wrld_a".into(), "wrld_missing".into()],
            &["added".into()],
            &[],
        )
        .unwrap();
        assert_eq!(changed, 1);
        assert!(user_tags_of(&connection, "wrld_missing")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn rename_user_tag_moves_the_subtree_and_merges() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();
        ensure_stub(&connection, "wrld_b", "B", "2026-11-26T00:00:00Z").unwrap();
        ensure_stub(&connection, "wrld_c", "C", "2026-11-26T00:00:00Z").unwrap();
        set_user_tags(&connection, "wrld_a", &["Vibe".into(), "Vibe/Dark".into()]).unwrap();
        set_user_tags(&connection, "wrld_b", &["Mood/Dark".into()]).unwrap();
        set_user_tags(&connection, "wrld_c", &["unrelated".into()]).unwrap();

        // Renaming the parent takes the child along, and the child lands on a
        // name that already exists: the two worlds merge into one tag. Only
        // wrld_a's own tag set changes; wrld_b already had `Mood/Dark`.
        let worlds = rename_user_tag(&connection, "Vibe", "Mood").unwrap();
        assert_eq!(worlds, 1);
        assert_eq!(
            user_tags_of(&connection, "wrld_a").unwrap(),
            vec!["Mood".to_string(), "Mood/Dark".to_string()]
        );
        assert_eq!(
            user_tags_of(&connection, "wrld_b").unwrap(),
            vec!["Mood/Dark".to_string()]
        );
        assert_eq!(
            user_tags_of(&connection, "wrld_c").unwrap(),
            vec!["unrelated".to_string()]
        );

        let counts = tag_summary(&connection, &SearchQuery::default()).unwrap();
        assert!(counts.iter().all(|tag| !tag.name.starts_with("Vibe")));
        assert_eq!(
            counts
                .iter()
                .find(|tag| tag.name == "Mood/Dark" && tag.source == "user")
                .unwrap()
                .count,
            2
        );
    }

    #[test]
    fn rename_user_tag_leaves_the_vrchat_tag_of_the_same_name_alone() {
        let connection = open_memory().unwrap();
        let forge = sample();
        save_mapped(&connection, &forge, None, "2026-11-26T01:00:00Z").unwrap();
        replace_api_tags(&connection, &forge.id, &["chill".into()]).unwrap();
        set_user_tags(&connection, &forge.id, &["chill".into()]).unwrap();

        rename_user_tag(&connection, "chill", "relax").unwrap();
        assert_eq!(
            user_tags_of(&connection, &forge.id).unwrap(),
            vec!["relax".to_string()]
        );
        let loaded = load_world(&connection, &forge.id).unwrap().unwrap();
        assert_eq!(loaded.api_tags, vec!["chill".to_string()]);
    }

    #[test]
    fn rename_user_tag_accepts_a_case_only_change() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();
        set_user_tags(&connection, "wrld_a", &["vibe".into(), "vibe/dark".into()]).unwrap();

        rename_user_tag(&connection, "vibe", "Vibe").unwrap();
        assert_eq!(
            user_tags_of(&connection, "wrld_a").unwrap(),
            vec!["Vibe".to_string(), "Vibe/dark".to_string()]
        );
        // Nothing is left behind under the old spelling.
        assert_eq!(
            list_user_tags(&connection).unwrap(),
            vec!["Vibe".to_string(), "Vibe/dark".to_string()]
        );
    }

    #[test]
    fn delete_user_tag_removes_the_subtree_and_prunes_orphans() {
        let connection = open_memory().unwrap();
        let forge = sample();
        save_mapped(&connection, &forge, None, "2026-11-26T01:00:00Z").unwrap();
        replace_api_tags(&connection, &forge.id, &["author_tag_idle".into()]).unwrap();
        set_user_tags(
            &connection,
            &forge.id,
            &["Vibe".into(), "Vibe/Dark".into(), "keep".into()],
        )
        .unwrap();

        let worlds = delete_user_tag(&connection, "vibe").unwrap();
        assert_eq!(worlds, 1);
        assert_eq!(
            user_tags_of(&connection, &forge.id).unwrap(),
            vec!["keep".to_string()]
        );
        assert_eq!(
            list_user_tags(&connection).unwrap(),
            vec!["keep".to_string()]
        );
        // The API tag is a different row and survives.
        assert_eq!(
            load_world(&connection, &forge.id)
                .unwrap()
                .unwrap()
                .api_tags,
            vec!["author_tag_idle".to_string()]
        );
        let orphans: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM tags WHERE name LIKE 'Vibe%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
    }

    #[test]
    fn tag_rename_and_delete_rewrite_saved_filters() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();
        set_user_tags(&connection, "wrld_a", &["Vibe/Dark".into(), "keep".into()]).unwrap();
        save_filter(
            &connection,
            &SavedFilter {
                id: 0,
                name: "dark".into(),
                query: String::new(),
                tags: vec!["Vibe/Dark".into(), "keep".into()],
                platforms: Vec::new(),
                release_statuses: Vec::new(),
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: Vec::new(),
                sort: "added".into(),
                author_id: String::new(),
                author_name: String::new(),
            },
        )
        .unwrap();

        rename_user_tag(&connection, "Vibe", "Mood").unwrap();
        assert_eq!(
            list_saved_filters(&connection).unwrap()[0].tags,
            vec!["Mood/Dark".to_string(), "keep".to_string()]
        );

        delete_user_tag(&connection, "Mood").unwrap();
        assert_eq!(
            list_saved_filters(&connection).unwrap()[0].tags,
            vec!["keep".to_string()]
        );
    }

    #[test]
    fn delete_worlds_counts_only_rows_that_existed() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();
        ensure_stub(&connection, "wrld_b", "B", "2026-11-26T00:00:00Z").unwrap();

        let deleted = delete_worlds(
            &connection,
            &["wrld_a".into(), "wrld_b".into(), "wrld_gone".into()],
        )
        .unwrap();
        assert_eq!(deleted, 2);
        assert!(!world_exists(&connection, "wrld_a").unwrap());
        assert!(!world_exists(&connection, "wrld_b").unwrap());
    }

    /// A database that reached v17 before saved filters could exclude a chip
    /// gains the column, and its existing rows read as "nothing excluded".
    #[test]
    fn a_version_seventeen_database_gains_the_exclude_column() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE saved_filters (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                    query TEXT NOT NULL DEFAULT '',
                    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags)),
                    platforms TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(platforms)),
                    release_statuses TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(release_statuses)),
                    favorited_only INTEGER NOT NULL DEFAULT 0 CHECK (favorited_only IN (0, 1)),
                    never_visited INTEGER NOT NULL DEFAULT 0 CHECK (never_visited IN (0, 1)),
                    untagged INTEGER NOT NULL DEFAULT 0 CHECK (untagged IN (0, 1)),
                    sort TEXT NOT NULL DEFAULT 'added',
                    author_id TEXT NOT NULL DEFAULT '',
                    author_name TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL
                );
                INSERT INTO saved_filters (name, created_at) VALUES ('old', '');
                PRAGMA user_version = 17;",
            )
            .unwrap();

        init(&connection).unwrap();

        let listed = list_saved_filters(&connection).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].exclude.is_empty());
        init(&connection).unwrap();
    }

    fn sorted_names(connection: &Connection, sort: &str) -> Vec<String> {
        search(
            connection,
            &SearchQuery {
                sort: sort.into(),
                ..SearchQuery::default()
            },
        )
        .unwrap()
        .into_iter()
        .map(|world| world.name)
        .collect()
    }

    /// A leading `-` inverts a sort key. Only `name` reads naturally ascending,
    /// so `-name` is Z to A while `-updated` puts the oldest first.
    #[test]
    fn search_inverts_the_sort_direction() {
        let connection = open_memory().unwrap();
        let mut alpha = sample();
        alpha.id = "wrld_aaaaaaaa-0000-4000-8000-000000000001".into();
        alpha.name = "Alpha".into();
        alpha.updated_at = Some("2026-01-01T00:00:00Z".into());
        save_mapped(&connection, &alpha, None, "2026-11-26T01:00:00Z").unwrap();
        let mut beta = sample();
        beta.id = "wrld_bbbbbbbb-0000-4000-8000-000000000002".into();
        beta.name = "Beta".into();
        beta.updated_at = Some("2026-06-01T00:00:00Z".into());
        save_mapped(&connection, &beta, None, "2026-11-26T02:00:00Z").unwrap();

        assert_eq!(sorted_names(&connection, "name"), vec!["Alpha", "Beta"]);
        assert_eq!(sorted_names(&connection, "-name"), vec!["Beta", "Alpha"]);
        assert_eq!(sorted_names(&connection, "updated"), vec!["Beta", "Alpha"]);
        assert_eq!(sorted_names(&connection, "-updated"), vec!["Alpha", "Beta"]);

        // A world with no name has nothing to order on, so it stays last in
        // both directions instead of changing ends when the sort inverts.
        let mut nameless = sample();
        nameless.id = "wrld_dddddddd-0000-4000-8000-000000000004".into();
        nameless.name = String::new();
        save_mapped(&connection, &nameless, None, "2026-11-26T05:00:00Z").unwrap();
        assert_eq!(sorted_names(&connection, "name"), vec!["Alpha", "Beta", ""]);
        assert_eq!(
            sorted_names(&connection, "-name"),
            vec!["Beta", "Alpha", ""]
        );
    }

    /// A world with no value for the sort key stays at the bottom whichever way
    /// the key is pointing: inverting must not float the blanks to the top.
    #[test]
    fn search_keeps_worlds_with_no_value_last_when_inverted() {
        let connection = open_memory().unwrap();
        let mut alpha = sample();
        alpha.id = "wrld_aaaaaaaa-0000-4000-8000-000000000001".into();
        alpha.name = "Alpha".into();
        alpha.updated_at = Some("2026-01-01T00:00:00Z".into());
        save_mapped(&connection, &alpha, None, "2026-11-26T01:00:00Z").unwrap();
        let mut blank = sample();
        blank.id = "wrld_cccccccc-0000-4000-8000-000000000003".into();
        blank.name = "Blank".into();
        blank.updated_at = None;
        save_mapped(&connection, &blank, None, "2026-11-26T03:00:00Z").unwrap();
        let mut beta = sample();
        beta.id = "wrld_bbbbbbbb-0000-4000-8000-000000000002".into();
        beta.name = "Beta".into();
        beta.updated_at = Some("2026-06-01T00:00:00Z".into());
        save_mapped(&connection, &beta, None, "2026-11-26T04:00:00Z").unwrap();

        assert_eq!(
            sorted_names(&connection, "updated"),
            vec!["Beta", "Alpha", "Blank"]
        );
        assert_eq!(
            sorted_names(&connection, "-updated"),
            vec!["Alpha", "Beta", "Blank"]
        );
    }

    #[test]
    fn search_excludes_a_platform() {
        let connection = open_memory().unwrap();
        let mut pc_only = sample();
        pc_only.id = "wrld_aaaaaaaa-0000-4000-8000-000000000001".into();
        pc_only.name = "PC Only".into();
        pc_only.platforms = vec!["standalonewindows".into()];
        save_mapped(&connection, &pc_only, None, "2026-11-26T01:00:00Z").unwrap();
        let mut quest_only = sample();
        quest_only.id = "wrld_bbbbbbbb-0000-4000-8000-000000000002".into();
        quest_only.name = "Quest Only".into();
        quest_only.platforms = vec!["android".into()];
        save_mapped(&connection, &quest_only, None, "2026-11-26T02:00:00Z").unwrap();

        let hits = search(
            &connection,
            &SearchQuery {
                exclude: vec!["android".into()],
                sort: "name".into(),
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "PC Only");
    }

    #[test]
    fn search_excludes_never_visited_and_untagged() {
        let connection = open_memory().unwrap();
        let mut visited = sample();
        visited.id = "wrld_aaaaaaaa-0000-4000-8000-000000000001".into();
        visited.name = "Visited".into();
        save_mapped(&connection, &visited, None, "2026-11-26T01:00:00Z").unwrap();
        let mut unvisited = sample();
        unvisited.id = "wrld_bbbbbbbb-0000-4000-8000-000000000002".into();
        unvisited.name = "Unvisited".into();
        save_mapped(&connection, &unvisited, None, "2026-11-26T02:00:00Z").unwrap();
        note_visit(
            &connection,
            &visited.id,
            "Visited",
            "a:1",
            "2026-11-27T10:00:00",
        )
        .unwrap();
        set_user_tags(&connection, &visited.id, &["chill".into()]).unwrap();

        // Excluding "unvisited" keeps only the worlds with a visit row.
        let visited_only = search(
            &connection,
            &SearchQuery {
                exclude: vec!["never_visited".into()],
                sort: "name".into(),
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(visited_only.len(), 1);
        assert_eq!(visited_only[0].name, "Visited");

        // Excluding "untagged" keeps only the worlds with a user tag.
        let tagged_only = search(
            &connection,
            &SearchQuery {
                exclude: vec!["untagged".into()],
                sort: "name".into(),
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(tagged_only.len(), 1);
        assert_eq!(tagged_only[0].name, "Visited");

        // Excluding "favorited" is the inverse of the favorite chip.
        set_favorite(&connection, &visited.id, true).unwrap();
        let unfavorited = search(
            &connection,
            &SearchQuery {
                exclude: vec!["favorited".into()],
                sort: "name".into(),
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(unfavorited.len(), 1);
        assert_eq!(unfavorited[0].name, "Unvisited");
    }

    /// Inverting the time-spent order must not float a world whose visits were
    /// never timed (sum zero) above one with a measured total: zero is an
    /// unknown, so it stays last in both directions.
    #[test]
    fn search_keeps_untimed_worlds_last_when_time_spent_is_inverted() {
        let connection = open_memory().unwrap();
        let mut measured = sample();
        measured.id = "wrld_aaaaaaaa-0000-4000-8000-000000000001".into();
        measured.name = "Measured".into();
        save_mapped(&connection, &measured, None, "2026-11-26T01:00:00Z").unwrap();
        let mut untimed = sample();
        untimed.id = "wrld_bbbbbbbb-0000-4000-8000-000000000002".into();
        untimed.name = "Untimed".into();
        save_mapped(&connection, &untimed, None, "2026-11-26T02:00:00Z").unwrap();

        // The measured world has a visit with a known length; the other has a
        // visit whose length is unknown, so it sums to zero.
        note_visit(
            &connection,
            &measured.id,
            "Measured",
            "a:1",
            "2026-11-27T10:00:00",
        )
        .unwrap();
        note_leave(
            &connection,
            &measured.id,
            "2026-11-27T10:00:00",
            45 * 60 * 1000,
        )
        .unwrap();
        note_visit(
            &connection,
            &untimed.id,
            "Untimed",
            "a:2",
            "2026-11-27T12:00:00",
        )
        .unwrap();

        assert_eq!(
            sorted_names(&connection, "timespent"),
            vec!["Measured", "Untimed"]
        );
        assert_eq!(
            sorted_names(&connection, "-timespent"),
            vec!["Measured", "Untimed"]
        );
    }

    /// A stale filter that asks for a chip both ways must not match nothing:
    /// the include list wins and the exclusion is dropped.
    #[test]
    fn search_drops_an_exclusion_that_is_also_included() {
        let connection = open_memory().unwrap();
        let mut quest = sample();
        quest.id = "wrld_aaaaaaaa-0000-4000-8000-000000000001".into();
        quest.name = "Quest Room".into();
        quest.platforms = vec!["android".into()];
        save_mapped(&connection, &quest, None, "2026-11-26T01:00:00Z").unwrap();

        let hits = search(
            &connection,
            &SearchQuery {
                platforms: vec!["android".into()],
                exclude: vec!["android".into(), "ANDROID".into(), "  ".into()],
                sort: "name".into(),
                ..SearchQuery::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "Quest Room");
    }

    #[test]
    fn saved_filter_round_trips_the_exclude_list_and_inverted_sort() {
        let connection = open_memory().unwrap();
        let saved = save_filter(
            &connection,
            &SavedFilter {
                id: 0,
                name: "Not PC".into(),
                query: String::new(),
                tags: Vec::new(),
                platforms: Vec::new(),
                release_statuses: Vec::new(),
                favorited_only: false,
                never_visited: false,
                untagged: false,
                exclude: vec!["standalonewindows".into(), "favorited".into()],
                sort: "-name".into(),
                author_id: String::new(),
                author_name: String::new(),
            },
        )
        .unwrap();
        assert_eq!(saved.exclude, vec!["standalonewindows", "favorited"]);
        assert_eq!(saved.sort, "-name");

        let listed = list_saved_filters(&connection).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].exclude,
            vec!["standalonewindows".to_string(), "favorited".to_string()]
        );
        assert_eq!(listed[0].sort, "-name");
    }

    #[test]
    fn a_failed_migration_rolls_back_its_partial_schema() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        // A v13 table missing a column makes the v14 copy fail after it has
        // already created the replacement table.
        connection
            .execute_batch(
                "CREATE TABLE picture_thumbs (
                    path TEXT PRIMARY KEY,
                    file_size INTEGER NOT NULL,
                    modified_at INTEGER NOT NULL,
                    thumb_file TEXT,
                    color INTEGER,
                    created_at TEXT NOT NULL
                );
                PRAGMA user_version = 13;",
            )
            .unwrap();

        assert!(init(&connection).is_err());

        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 13);
        let leftover: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'picture_thumbs_new'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(leftover, 0);
    }

    #[test]
    fn orphan_tags_are_pruned_when_their_last_link_goes() {
        let connection = open_memory().unwrap();
        let tag_names = || {
            let mut statement = connection
                .prepare("SELECT name FROM tags ORDER BY name COLLATE NOCASE")
                .unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        ensure_stub(&connection, "wrld_a", "A", "2026-11-26T00:00:00Z").unwrap();
        ensure_stub(&connection, "wrld_b", "B", "2026-11-26T00:00:00Z").unwrap();

        set_user_tags(&connection, "wrld_a", &["Solo".into(), "Shared".into()]).unwrap();
        set_user_tags(&connection, "wrld_b", &["Shared".into()]).unwrap();
        set_user_tags(&connection, "wrld_a", &["Shared".into()]).unwrap();
        assert_eq!(tag_names(), vec!["Shared".to_string()]);

        replace_api_tags(&connection, "wrld_a", &["ApiTemp".into()]).unwrap();
        replace_api_tags(&connection, "wrld_a", &[]).unwrap();
        assert_eq!(tag_names(), vec!["Shared".to_string()]);

        set_user_tags(&connection, "wrld_b", &["OnlyB".into()]).unwrap();
        assert_eq!(tag_names(), vec!["OnlyB".to_string(), "Shared".to_string()]);
        delete_world(&connection, "wrld_b").unwrap();
        assert_eq!(tag_names(), vec!["Shared".to_string()]);

        delete_world(&connection, "wrld_a").unwrap();
        assert!(tag_names().is_empty());

        ensure_stub(&connection, "wrld_c", "C", "2026-11-26T00:00:00Z").unwrap();
        set_user_tags(&connection, "wrld_c", &["OnlyC".into()]).unwrap();
        delete_worlds(&connection, &["wrld_c".into()]).unwrap();
        assert!(tag_names().is_empty());
    }
}
