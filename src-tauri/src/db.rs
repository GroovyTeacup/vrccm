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
w.added_at, w.last_refreshed_at, w.favorited, w.fetch_error";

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
    pub user_tags: Vec<String>,
    pub api_tags: Vec<String>,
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
        connection
            .execute_batch(SCHEMA)
            .map_err(|error| error.to_string())?;
        connection
            .pragma_update(None, "user_version", 5_i64)
            .map_err(|error| error.to_string())?;
    } else if version < 2 {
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
    Ok(())
}

/// Insert a placeholder row so a world that only exists in a log line or a
/// screenshot still shows up in the library. A refresh fills in the rest.
pub fn ensure_stub(
    connection: &Connection,
    id: &str,
    name: &str,
    now: &str,
) -> Result<(), String> {
    let label = if name.trim().is_empty() { id } else { name.trim() };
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
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(())
}

pub fn set_user_tags(connection: &Connection, id: &str, tags: &[String]) -> Result<(), String> {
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
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    transaction
        .execute(
            "DELETE FROM world_tags WHERE world_id = ?1 AND source = 'user'",
            params![id],
        )
        .map_err(|error| error.to_string())?;
    for name in &unique {
        let tag_id = ensure_tag(&transaction, name)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO world_tags (world_id, tag_id, source) VALUES (?1, ?2, 'user')",
                params![id, tag_id],
            )
            .map_err(|error| error.to_string())?;
    }
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(())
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
    connection
        .execute("DELETE FROM worlds WHERE id = ?1", params![id])
        .map_err(|error| error.to_string())?;
    Ok(())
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
    pub sort: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub author_name: String,
}

pub fn tag_summary(connection: &Connection) -> Result<Vec<TagCount>, String> {
    let mut statement = connection
        .prepare(
            "SELECT t.name, wt.source, wt.world_id
             FROM tags t
             JOIN world_tags wt ON wt.tag_id = t.id",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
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
            "SELECT id, name, query, tags, platforms, release_statuses, favorited_only, sort,
                    author_id, author_name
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
    connection
        .execute(
            "INSERT INTO saved_filters (
                name, query, tags, platforms, release_statuses, favorited_only, sort,
                author_id, author_name, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(name) DO UPDATE SET
                query = excluded.query,
                tags = excluded.tags,
                platforms = excluded.platforms,
                release_statuses = excluded.release_statuses,
                favorited_only = excluded.favorited_only,
                sort = excluded.sort,
                author_id = excluded.author_id,
                author_name = excluded.author_name",
            params![
                name,
                filter.query,
                tags,
                platforms,
                statuses,
                if filter.favorited_only { 1 } else { 0 },
                if filter.sort.is_empty() {
                    "added"
                } else {
                    filter.sort.as_str()
                },
                filter.author_id.trim(),
                filter.author_name.trim(),
                worlds::now_iso(),
            ],
        )
        .map_err(|error| error.to_string())?;
    connection
        .query_row(
            "SELECT id, name, query, tags, platforms, release_statuses, favorited_only, sort,
                    author_id, author_name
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
    Ok(SavedFilter {
        id: row.get(0)?,
        name: row.get(1)?,
        query: row.get(2)?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        platforms: serde_json::from_str(&platforms).unwrap_or_default(),
        release_statuses: serde_json::from_str(&statuses).unwrap_or_default(),
        favorited_only: favorited != 0,
        sort: row.get(7)?,
        author_id: row.get(8)?,
        author_name: row.get(9)?,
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
    let mut sql = format!("SELECT {WORLD_COLUMNS} FROM worlds w WHERE 1=1");
    let mut values: Vec<rusqlite::types::Value> = Vec::new();

    match crate::query::compile(&query.query)? {
        crate::query::TextQuery::Empty => {}
        crate::query::TextQuery::MatchNone => return Ok(Vec::new()),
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
        .map(|status| status.trim().to_string())
        .filter(|status| !status.is_empty())
        .collect();
    if !statuses.is_empty() {
        sql.push_str(" AND w.release_status IN (");
        sql.push_str(&placeholders(statuses.len()));
        sql.push(')');
        for status in statuses {
            values.push(rusqlite::types::Value::Text(status));
        }
    }

    if query.favorited_only {
        sql.push_str(" AND w.favorited = 1");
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

    sql.push(' ');
    sql.push_str(order_clause(&query.sort));
    query_worlds(connection, &sql, values)
}

fn order_clause(sort: &str) -> &'static str {
    match sort {
        "name" => "ORDER BY w.name COLLATE NOCASE ASC, w.id ASC",
        "updated" => "ORDER BY COALESCE(w.updated_at, '') DESC, w.id ASC",
        "visits" => "ORDER BY COALESCE(w.visits, -1) DESC, w.id ASC",
        "visited" => "ORDER BY COALESCE(w.last_visited_at, '') DESC, w.id ASC",
        "favorites" => "ORDER BY COALESCE(w.api_favorite_count, -1) DESC, w.id ASC",
        "created" => "ORDER BY COALESCE(w.created_at, '') DESC, w.id ASC",
        _ => "ORDER BY w.added_at DESC, w.id ASC",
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
        if let Some(world) = worlds.iter_mut().find(|world| world.id == world_id) {
            if source == "user" {
                world.user_tags.push(name);
            } else {
                world.api_tags.push(name);
            }
        }
    }
    Ok(())
}

pub fn note_visit(connection: &Connection, id: &str, at: &str) -> Result<bool, String> {
    let changed = connection
        .execute(
            "UPDATE worlds SET last_visited_at = ?2
             WHERE id = ?1 AND (last_visited_at IS NULL OR last_visited_at < ?2)",
            params![id, at],
        )
        .map_err(|error| error.to_string())?;
    Ok(changed > 0)
}

pub fn log_offsets(connection: &Connection) -> Result<std::collections::HashMap<String, i64>, String> {
    let mut statement = connection
        .prepare("SELECT path, position FROM log_offsets")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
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
        init(&connection).unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
    }

    #[test]
    fn ensure_stub_adds_placeholder_and_never_overwrites() {
        let connection = open_memory().unwrap();
        ensure_stub(&connection, "wrld_stub", "  Stub World  ", "2026-11-26T00:00:00Z").unwrap();
        let loaded = load_world(&connection, "wrld_stub").unwrap().unwrap();
        assert_eq!(loaded.name, "Stub World");
        assert!(loaded.fetch_error.is_some());
        assert!(world_exists(&connection, "wrld_stub").unwrap());

        // A second auto-add for the same world must not clobber the first row.
        ensure_stub(&connection, "wrld_stub", "Other Name", "2026-11-27T00:00:00Z").unwrap();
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
                author_id: String::new(),
                author_name: String::new(),
                sort: "visits".into(),
            },
        )
        .unwrap();
        assert_eq!(quest.len(), 1);
        assert_eq!(quest[0].name, "Quiet Room");

        let favorites = search(
            &connection,
            &SearchQuery {
                query: String::new(),
                tags: vec![],
                platforms: vec![],
                release_statuses: vec![],
                favorited_only: true,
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
                author_id: String::new(),
                author_name: String::new(),
                sort: "added".into(),
            },
        )
        .is_err());
    }

    #[test]
    fn tag_counts_and_saved_filters_roundtrip() {
        let connection = open_memory().unwrap();
        let forge = sample();
        save_mapped(&connection, &forge, None, "2026-11-26T01:00:00Z").unwrap();
        replace_api_tags(&connection, &forge.id, &forge.api_tags).unwrap();
        set_user_tags(&connection, &forge.id, &["filming".into(), "chill".into()]).unwrap();
        let counts = tag_summary(&connection).unwrap();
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
        let grouped = tag_summary(&connection).unwrap();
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
        assert_eq!(listed[0].author_id, "usr_1");
        assert_eq!(listed[0].author_name, "Someone");
        delete_saved_filter(&connection, saved.id).unwrap();
        assert!(list_saved_filters(&connection).unwrap().is_empty());
    }
}
