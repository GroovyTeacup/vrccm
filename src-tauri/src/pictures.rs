use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::worlds;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "jfif", "webp", "gif", "bmp", "tif", "tiff"];
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const PUBLISH_INTERVAL: Duration = Duration::from_millis(500);
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picture {
    pub path: String,
    pub file_name: String,
    pub taken_at: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub world_id: String,
    pub world_name: String,
    pub author_id: String,
    pub author_name: String,
    /// Absolute path of the cached tile, when one has been made. The grid draws
    /// this instead of the original, which is the whole point of the pipeline.
    pub thumb: Option<String>,
    /// Local flag. The indexer never writes it, so a refresh leaves it set.
    pub favorited: bool,
}

/// The join that decides whether a cached tile belongs to the picture on the
/// row: same path, same size, same modification time. A replaced file matches
/// nothing and is re-rendered on its next request.
const THUMB_JOIN: &str = "LEFT JOIN picture_thumbs t ON t.path = p.path
                          AND t.file_size = p.file_size
                          AND t.modified_at = p.modified_at";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldPictures {
    pub total: usize,
    pub pictures: Vec<Picture>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MonthCount {
    pub month: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PicturePlayer {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PictureDetail {
    pub path: String,
    pub file_name: String,
    pub file_size: i64,
    pub taken_at: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub world_id: String,
    pub world_name: String,
    pub author_id: String,
    pub author_name: String,
    pub instance_id: String,
    pub note: String,
    pub players: Vec<PicturePlayer>,
    pub favorited: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexReport {
    pub added: u32,
    pub updated: u32,
    pub unchanged: u32,
    pub removed: u32,
    pub failed: u32,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexProgress {
    pub done: u32,
    pub total: u32,
    pub published: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Shot {
    world_id: String,
    world_name: String,
    author_id: String,
    author_name: String,
    instance_id: String,
    note: String,
    application: String,
    players: Vec<(String, String)>,
}

impl Shot {
    fn empty() -> Self {
        Self {
            world_id: String::new(),
            world_name: String::new(),
            author_id: String::new(),
            author_name: String::new(),
            instance_id: String::new(),
            note: String::new(),
            application: String::new(),
            players: Vec::new(),
        }
    }
}

struct FileStamp {
    taken_at: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
    world_id: Option<String>,
}

pub fn get(connection: &Connection, path: &str) -> Result<Option<PictureDetail>, String> {
    connection
        .query_row(
            "SELECT path, file_name, file_size, taken_at, width, height,
                    world_id, world_name, author_id, author_name, instance_id, note, players,
                    favorited
             FROM pictures WHERE path = ?1",
            params![path],
            read_detail,
        )
        .optional()
        .map_err(|error| error.to_string())
}

pub fn set_favorite(connection: &Connection, path: &str, favorited: bool) -> Result<(), String> {
    let changed = connection
        .execute(
            "UPDATE pictures SET favorited = ?2 WHERE path = ?1",
            params![path, if favorited { 1 } else { 0 }],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err("That picture is not in the library.".into());
    }
    Ok(())
}

pub fn for_world(
    connection: &Connection,
    world_id: &str,
    limit: usize,
) -> Result<WorldPictures, String> {
    let total: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pictures WHERE world_id = ?1",
            params![world_id],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let mut statement = connection
        .prepare(&format!(
            "SELECT p.path, p.file_name, p.taken_at, p.width, p.height, p.world_id, p.world_name,
                    p.author_id, p.author_name, t.thumb_file, p.favorited
             FROM pictures p {THUMB_JOIN}
             WHERE p.world_id = ?1
             ORDER BY p.taken_at IS NULL, p.taken_at DESC, p.path ASC
             LIMIT ?2"
        ))
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![world_id, limit as i64], read_picture)
        .map_err(|error| error.to_string())?;
    let pictures = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(WorldPictures {
        total: total as usize,
        pictures,
    })
}

const METADATA_FLAG: &str = "CASE WHEN world_id != '' OR world_name != '' OR author_id != '' OR author_name != ''
                              OR instance_id != '' OR note != '' OR players NOT IN ('', '[]')
                         THEN 1 ELSE 0 END";

fn filter_sql(query: &str, world_id: &str, months: &[String], favorited_only: bool) -> (String, Vec<String>) {
    let mut sql = String::new();
    let mut values: Vec<String> = Vec::new();
    if favorited_only {
        sql.push_str(" AND favorited = 1");
    }
    for word in query.split_whitespace() {
        sql.push_str(" AND search_text LIKE ? ESCAPE '\\'");
        values.push(like_pattern(&word.to_lowercase()));
    }
    if !world_id.is_empty() {
        sql.push_str(" AND world_id = ?");
        values.push(world_id.to_string());
    }
    let months: Vec<&str> = months
        .iter()
        .map(|month| month.trim())
        .filter(|month| !month.is_empty())
        .collect();
    if !months.is_empty() {
        let placeholders = vec!["?"; months.len()].join(", ");
        sql.push_str(&format!(" AND substr(taken_at, 1, 7) IN ({placeholders})"));
        for month in months {
            values.push(month.to_string());
        }
    }
    (sql, values)
}

/// Month buckets for the filter chips. Takes the same filters the gallery is
/// using (minus the months themselves) and applies the identical row predicate,
/// so a chip's count is exactly what clicking it will show.
pub fn months(
    connection: &Connection,
    query: &str,
    world_id: &str,
    include_without_metadata: bool,
    include_stickers: bool,
    favorited_only: bool,
) -> Result<Vec<MonthCount>, String> {
    let (filters, values) = filter_sql(query, world_id, &[], favorited_only);
    let sql = format!(
        "SELECT substr(taken_at, 1, 7) AS month, file_name, {METADATA_FLAG}
         FROM pictures WHERE taken_at IS NOT NULL AND taken_at != ''{filters}"
    );
    let mut statement = connection.prepare(&sql).map_err(|error| error.to_string())?;
    let mapped = statement
        .query_map(rusqlite::params_from_iter(values.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? != 0,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut counts: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for row in mapped {
        let (month, file_name, has_metadata) = row.map_err(|error| error.to_string())?;
        if !is_visible(&file_name, has_metadata, include_without_metadata, include_stickers) {
            continue;
        }
        *counts.entry(month).or_insert(0) += 1;
    }
    Ok(counts
        .into_iter()
        .rev()
        .map(|(month, count)| MonthCount { month, count })
        .collect())
}

fn is_visible(
    file_name: &str,
    has_metadata: bool,
    include_without_metadata: bool,
    include_stickers: bool,
) -> bool {
    if is_sticker_name(file_name) {
        include_stickers
    } else {
        has_metadata || include_without_metadata
    }
}

pub fn search(
    connection: &Connection,
    query: &str,
    sort: &str,
    world_id: &str,
    months: &[String],
    include_without_metadata: bool,
    include_stickers: bool,
    favorited_only: bool,
) -> Result<Vec<Picture>, String> {
    let (filters, values) = filter_sql(query, world_id, months, favorited_only);
    let mut sql = format!(
        "SELECT p.path, p.file_name, p.taken_at, p.width, p.height, p.world_id, p.world_name,
                p.author_id, p.author_name, t.thumb_file, p.favorited, {METADATA_FLAG}
         FROM pictures p {THUMB_JOIN}
         WHERE 1 = 1{filters}"
    );
    sql.push(' ');
    sql.push_str(order_clause(sort));
    let mut statement = connection.prepare(&sql).map_err(|error| error.to_string())?;
    let mapped = statement
        .query_map(rusqlite::params_from_iter(values.iter()), |row| {
            Ok((read_picture(row)?, row.get::<_, i64>(11)? != 0))
        })
        .map_err(|error| error.to_string())?;
    let rows = mapped
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .filter(|(picture, has_metadata)| {
            is_visible(
                &picture.file_name,
                *has_metadata,
                include_without_metadata,
                include_stickers,
            )
        })
        .map(|(picture, _)| picture)
        .collect())
}

pub fn reindex(
    connection: &Connection,
    folders: &[String],
    mut on_progress: impl FnMut(IndexProgress),
) -> Result<IndexReport, String> {
    let mut report = IndexReport {
        added: 0,
        updated: 0,
        unchanged: 0,
        removed: 0,
        failed: 0,
        messages: Vec::new(),
    };
    let roots: Vec<(PathBuf, bool)> = folders
        .iter()
        .map(|folder| {
            let path = PathBuf::from(folder);
            let readable = path.is_dir();
            if !readable {
                push_message(
                    &mut report.messages,
                    format!("Could not read {folder}. Pictures already indexed there were left in place."),
                );
            }
            (path, readable)
        })
        .collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut found: Vec<PathBuf> = Vec::new();
    for (root, readable) in &roots {
        if *readable {
            walk_images(root, &mut found);
        }
    }
    found.sort_by_cached_key(index_rank);

    let existing = load_existing(connection)?;
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(|error| error.to_string())?;
    let mut scan = IndexScan::new(found.len() as u32, &mut on_progress);
    scan.emit();
    let indexed = (|| -> Result<Vec<PathBuf>, String> {
        // Tile files whose rows were dropped. They are removed only after the
        // transaction commits, so a rollback cannot delete a file whose row
        // survives.
        let mut stale_tiles: Vec<PathBuf> = Vec::new();
        for path in &found {
            let key = path_key(path);
            if !seen.insert(key.clone()) {
                scan.finish_file();
                continue;
            }
            let indexed_path = path.to_string_lossy().to_string();
            let metadata = match std::fs::metadata(path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    report.failed += 1;
                    push_message(&mut report.messages, format!("{indexed_path}: {error}"));
                    scan.finish_file();
                    continue;
                }
            };
            let size = metadata.len() as i64;
            let modified = unix_millis(metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH));
            if existing.get(&key).is_some_and(|(stored_size, stored_modified)| {
                *stored_size == size && *stored_modified == modified
            }) {
                report.unchanged += 1;
                scan.finish_file();
                continue;
            }
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let stamp = filename_stamp(&file_name);
            let png = if is_png(path) { read_png(path) } else { PngBits::default() };
            let mut shot = shot_from_texts(&png.texts);
            if shot.world_id.is_empty() {
                if let Some(world_id) = stamp.world_id.clone() {
                    shot.world_id = world_id;
                }
            }
            let taken_at = stamp.taken_at.clone().or_else(|| {
                metadata
                    .created()
                    .ok()
                    .or_else(|| metadata.modified().ok())
                    .map(format_time)
            });
            let width = stamp.width.or(png.width);
            let height = stamp.height.or(png.height);
            let players = serde_json::to_string(
                &shot
                    .players
                    .iter()
                    .map(|(id, name)| serde_json::json!({ "id": id, "displayName": name }))
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|_| "[]".to_string());
            let search_text = search_blob(&shot, &file_name, &indexed_path);
            let now = format_time(SystemTime::now());
            let updated = existing.contains_key(&key);
            if updated {
                // The file changed, so its tile no longer describes it. The row
                // goes now and the file goes after the commit.
                stale_tiles.extend(crate::thumbs::forget(
                    connection,
                    std::slice::from_ref(&indexed_path),
                )?);
            }
            connection
                .execute(
                    "INSERT INTO pictures (
                        path, file_name, file_size, modified_at, taken_at, width, height,
                        world_id, world_name, author_id, author_name, instance_id, note,
                        players, search_text, indexed_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                    ON CONFLICT(path) DO UPDATE SET
                        file_name = excluded.file_name,
                        file_size = excluded.file_size,
                        modified_at = excluded.modified_at,
                        taken_at = excluded.taken_at,
                        width = excluded.width,
                        height = excluded.height,
                        world_id = excluded.world_id,
                        world_name = excluded.world_name,
                        author_id = excluded.author_id,
                        author_name = excluded.author_name,
                        instance_id = excluded.instance_id,
                        note = excluded.note,
                        players = excluded.players,
                        search_text = excluded.search_text,
                        indexed_at = excluded.indexed_at",
                    params![
                        indexed_path,
                        file_name,
                        size,
                        modified,
                        taken_at,
                        width,
                        height,
                        shot.world_id,
                        shot.world_name,
                        shot.author_id,
                        shot.author_name,
                        shot.instance_id,
                        shot.note,
                        players,
                        search_text,
                        now,
                    ],
                )
                .map_err(|error| error.to_string())?;
            if updated {
                report.updated += 1;
            } else {
                report.added += 1;
            }
            scan.pending = true;
            scan.publish(connection)?;
            scan.finish_file();
        }

        let mut drop_paths = Vec::new();
        let mut statement = connection
            .prepare("SELECT path FROM pictures")
            .map_err(|error| error.to_string())?;
        let stored = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        drop(statement);
        for stored_path in stored {
            if !should_keep(&stored_path, &roots, &seen) {
                drop_paths.push(stored_path);
            }
        }
        let mut tile_files = Vec::new();
        for stored_path in &drop_paths {
            connection
                .execute("DELETE FROM pictures WHERE path = ?1", params![stored_path])
                .map_err(|error| error.to_string())?;
            tile_files.extend(crate::thumbs::forget(connection, std::slice::from_ref(stored_path))?);
        }
        tile_files.extend(stale_tiles);
        report.removed = drop_paths.len() as u32;
        scan.pending = scan.pending || report.removed > 0;
        Ok(tile_files)
    })();
    let tile_files = match indexed {
        Ok(files) => files,
        Err(error) => {
            let _ = connection.execute_batch("ROLLBACK");
            return Err(error);
        }
    };
    let publish_tail = scan.pending;
    connection
        .execute_batch("COMMIT")
        .map_err(|error| error.to_string())?;
    for file in tile_files {
        let _ = std::fs::remove_file(file);
    }
    if publish_tail {
        scan.published += 1;
        scan.pending = false;
    }
    scan.emit();
    Ok(report)
}

pub fn in_folders(path: &Path, folders: &[String]) -> bool {
    folders.iter().any(|folder| is_under(Path::new(folder), path))
}

pub fn resolve_screenshot_path(logged: &Path) -> Option<PathBuf> {
    if let (Some(parent), Some(stem), Some(ext)) = (
        logged.parent(),
        logged.file_stem().and_then(|value| value.to_str()),
        logged.extension().and_then(|value| value.to_str()),
    ) {
        let prefix = format!("{}_", stem.to_ascii_lowercase());
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let candidate = entry.path();
                if !candidate.is_file() {
                    continue;
                }
                let matches_ext = candidate
                    .extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.eq_ignore_ascii_case(ext));
                if !matches_ext {
                    continue;
                }
                let matches_stem = candidate
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.to_ascii_lowercase().starts_with(&prefix));
                if matches_stem {
                    return Some(candidate);
                }
            }
        }
    }
    if logged.is_file() {
        Some(logged.to_path_buf())
    } else {
        None
    }
}

/// Remove a picture, and with it its cached tile.
///
/// The row goes first and the file afterwards, so a failure to delete the file
/// leaves an orphan the startup sweep can find rather than a row pointing at
/// nothing.
pub fn remove_path(connection: &Connection, path: &Path) -> Result<bool, String> {
    let key = path.to_string_lossy().to_string();
    let files = crate::thumbs::forget(connection, std::slice::from_ref(&key))?;
    let changed = connection
        .execute("DELETE FROM pictures WHERE path = ?1", params![key])
        .map_err(|error| error.to_string())?;
    for file in files {
        let _ = std::fs::remove_file(file);
    }
    Ok(changed > 0)
}

pub fn index_path(connection: &Connection, path: &Path, folders: &[String]) -> Result<bool, String> {
    if !path.is_file() || !is_image(path) {
        return Err("That picture is not ready.".into());
    }
    if !in_folders(path, folders) {
        return Ok(false);
    }
    let indexed_path = path.to_string_lossy().to_string();
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    let size = metadata.len() as i64;
    if size == 0 {
        return Err("That picture is not ready.".into());
    }
    let modified = unix_millis(metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH));
    let existing: Option<(i64, i64)> = connection
        .query_row(
            "SELECT file_size, modified_at FROM pictures WHERE path = ?1",
            params![indexed_path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if existing.is_some_and(|(stored_size, stored_modified)| stored_size == size && stored_modified == modified) {
        return Ok(false);
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let stamp = filename_stamp(&file_name);
    let png = if is_png(path) {
        let file = File::open(path).map_err(|error| error.to_string())?;
        read_png_chunks(file)
    } else {
        PngBits::default()
    };
    let mut shot = shot_from_texts(&png.texts);
    if shot.world_id.is_empty() {
        if let Some(world_id) = stamp.world_id.clone() {
            shot.world_id = world_id;
        }
    }
    let taken_at = stamp.taken_at.clone().or_else(|| {
        metadata
            .created()
            .ok()
            .or_else(|| metadata.modified().ok())
            .map(format_time)
    });
    let width = stamp.width.or(png.width);
    let height = stamp.height.or(png.height);
    let players = serde_json::to_string(
        &shot
            .players
            .iter()
            .map(|(id, name)| serde_json::json!({ "id": id, "displayName": name }))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_string());
    let search_text = search_blob(&shot, &file_name, &indexed_path);
    let now = format_time(SystemTime::now());
    // A replaced file invalidates its tile: the stamp no longer matches, so the
    // next request would render a new one and the old file would leak.
    for file in crate::thumbs::forget(connection, std::slice::from_ref(&indexed_path))? {
        let _ = std::fs::remove_file(file);
    }
    connection
        .execute(
            "INSERT INTO pictures (
                path, file_name, file_size, modified_at, taken_at, width, height,
                world_id, world_name, author_id, author_name, instance_id, note,
                players, search_text, indexed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
            ON CONFLICT(path) DO UPDATE SET
                file_name = excluded.file_name,
                file_size = excluded.file_size,
                modified_at = excluded.modified_at,
                taken_at = excluded.taken_at,
                width = excluded.width,
                height = excluded.height,
                world_id = excluded.world_id,
                world_name = excluded.world_name,
                author_id = excluded.author_id,
                author_name = excluded.author_name,
                instance_id = excluded.instance_id,
                note = excluded.note,
                players = excluded.players,
                search_text = excluded.search_text,
                indexed_at = excluded.indexed_at",
            params![
                indexed_path,
                file_name,
                size,
                modified,
                taken_at,
                width,
                height,
                shot.world_id,
                shot.world_name,
                shot.author_id,
                shot.author_name,
                shot.instance_id,
                shot.note,
                players,
                search_text,
                now,
            ],
        )
        .map_err(|error| error.to_string())?;
    Ok(true)
}

struct IndexScan<'a, F> {
    total: u32,
    done: u32,
    published: u32,
    pending: bool,
    last_emit: Instant,
    last_publish: Instant,
    on_progress: &'a mut F,
}

impl<'a, F: FnMut(IndexProgress)> IndexScan<'a, F> {
    fn new(total: u32, on_progress: &'a mut F) -> Self {
        let now = Instant::now();
        Self {
            total,
            done: 0,
            published: 0,
            pending: false,
            last_emit: now,
            last_publish: now,
            on_progress,
        }
    }

    fn emit(&mut self) {
        self.last_emit = Instant::now();
        (self.on_progress)(IndexProgress {
            done: self.done,
            total: self.total,
            published: self.published,
        });
    }

    fn finish_file(&mut self) {
        self.done = self.done.saturating_add(1);
        if self.done == self.total || self.last_emit.elapsed() >= PROGRESS_INTERVAL {
            self.emit();
        }
    }

    fn publish(&mut self, connection: &Connection) -> Result<(), String> {
        if !self.pending || self.last_publish.elapsed() < PUBLISH_INTERVAL {
            return Ok(());
        }
        connection
            .execute_batch("COMMIT")
            .map_err(|error| error.to_string())?;
        connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(|error| error.to_string())?;
        self.pending = false;
        self.published += 1;
        self.last_publish = Instant::now();
        self.emit();
        Ok(())
    }
}

fn should_keep(path: &str, roots: &[(PathBuf, bool)], seen: &HashSet<String>) -> bool {
    let key = path_key(Path::new(path));
    if seen.contains(&key) {
        return true;
    }
    let mut under_readable = false;
    let mut under_unreadable = false;
    for (root, readable) in roots {
        if !is_under(root, Path::new(path)) {
            continue;
        }
        if *readable {
            under_readable = true;
        } else {
            under_unreadable = true;
        }
    }
    if under_unreadable && !under_readable {
        return true;
    }
    false
}

fn is_under(root: &Path, path: &Path) -> bool {
    let root = path_key(root);
    let path = path_key(path);
    path == root || path.starts_with(&format!("{root}\\"))
}

fn path_key(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('/', "\\");
    while text.ends_with('\\') && text.len() > 3 {
        text.pop();
    }
    text.to_lowercase()
}

fn load_existing(connection: &Connection) -> Result<HashMap<String, (i64, i64)>, String> {
    let mut statement = connection
        .prepare("SELECT path, file_size, modified_at FROM pictures")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(path, size, modified)| (path_key(Path::new(&path)), (size, modified)))
        .collect())
}

fn walk_images(dir: &Path, found: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk_images(&path, found);
        } else if kind.is_file() && is_image(&path) {
            found.push(path);
        }
    }
}

fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| IMAGE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

fn is_png(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
}

#[derive(Eq, PartialEq)]
struct IndexRank {
    dated: bool,
    time: String,
    path: String,
}

impl PartialOrd for IndexRank {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for IndexRank {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.dated
            .cmp(&other.dated)
            .reverse()
            .then_with(|| self.time.cmp(&other.time).reverse())
            .then_with(|| self.path.cmp(&other.path))
    }
}

fn index_rank(path: &PathBuf) -> IndexRank {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(taken) = filename_stamp(&file_name).taken_at {
        return IndexRank {
            dated: true,
            time: taken,
            path: path_key(path),
        };
    }
    let time = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.created().ok().or_else(|| metadata.modified().ok()))
        .map(format_time)
        .unwrap_or_default();
    IndexRank {
        dated: !time.is_empty(),
        time,
        path: path_key(path),
    }
}

fn push_message(messages: &mut Vec<String>, message: String) {
    if messages.len() < 8 {
        messages.push(message);
    }
}

fn order_clause(sort: &str) -> &'static str {
    // Columns are qualified because the search query joins `picture_thumbs`,
    // which also has a `path`.
    match sort {
        "world" => "ORDER BY p.world_name COLLATE NOCASE ASC, p.taken_at IS NULL, p.taken_at DESC, p.path ASC",
        "author" => "ORDER BY p.author_name COLLATE NOCASE ASC, p.taken_at IS NULL, p.taken_at DESC, p.path ASC",
        "file" => "ORDER BY p.file_name COLLATE NOCASE ASC, p.path ASC",
        _ => "ORDER BY p.taken_at IS NULL, p.taken_at DESC, p.path ASC",
    }
}

fn like_pattern(word: &str) -> String {
    let mut escaped = String::from("%");
    for ch in word.chars() {
        if ch == '%' || ch == '_' || ch == '\\' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('%');
    escaped
}

fn read_detail(row: &rusqlite::Row<'_>) -> rusqlite::Result<PictureDetail> {
    let players: String = row.get(12)?;
    Ok(PictureDetail {
        path: row.get(0)?,
        file_name: row.get(1)?,
        file_size: row.get(2)?,
        taken_at: row.get(3)?,
        width: row.get(4)?,
        height: row.get(5)?,
        world_id: row.get(6)?,
        world_name: row.get(7)?,
        author_id: row.get(8)?,
        author_name: row.get(9)?,
        instance_id: row.get(10)?,
        note: row.get(11)?,
        players: parse_players(&players),
        favorited: row.get::<_, i64>(13)? != 0,
    })
}

fn parse_players(json: &str) -> Vec<PicturePlayer> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(list) = value.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|entry| {
            let id = entry.get("id").and_then(|value| value.as_str()).unwrap_or("").trim().to_string();
            let display_name = entry
                .get("displayName")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() && display_name.is_empty() {
                None
            } else {
                Some(PicturePlayer { id, display_name })
            }
        })
        .collect()
}

fn read_picture(row: &rusqlite::Row<'_>) -> rusqlite::Result<Picture> {
    Ok(Picture {
        path: row.get(0)?,
        file_name: row.get(1)?,
        taken_at: row.get(2)?,
        width: row.get(3)?,
        height: row.get(4)?,
        world_id: row.get(5)?,
        world_name: row.get(6)?,
        author_id: row.get(7)?,
        author_name: row.get(8)?,
        thumb: row.get(9)?,
        favorited: row.get::<_, i64>(10)? != 0,
    })
}
fn search_blob(shot: &Shot, file_name: &str, path: &str) -> String {
    let mut parts = vec![
        file_name.to_string(),
        path.to_string(),
        shot.world_id.clone(),
        shot.world_name.clone(),
        shot.author_id.clone(),
        shot.author_name.clone(),
        shot.instance_id.clone(),
        shot.note.clone(),
        shot.application.clone(),
    ];
    for (id, name) in &shot.players {
        parts.push(id.clone());
        parts.push(name.clone());
    }
    parts.join("\n").to_lowercase()
}

fn filename_stamp(file_name: &str) -> FileStamp {
    let stem = file_name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(file_name);
    FileStamp {
        taken_at: taken_from_name(stem),
        width: resolution(stem).map(|(width, _)| width),
        height: resolution(stem).map(|(_, height)| height),
        world_id: worlds::parse_world_id(file_name).ok(),
    }
}

fn is_sticker_name(file_name: &str) -> bool {
    let stem = file_name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(file_name);
    let stem = stem.to_ascii_lowercase();
    let Some((head, guid)) = stem.rsplit_once("_inv_") else {
        return false;
    };
    if !is_guid(&guid) || head.len() < 25 {
        return false;
    }
    let split = head.len() - 24;
    let username = &head[..split];
    let suffix = &head[split..];
    let bytes = suffix.as_bytes();
    !username.is_empty()
        && bytes[0] == b'_'
        && bytes[11] == b'_'
        && is_ymd(&suffix[1..11])
        && is_clock(&suffix[12..24])
}

fn is_guid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let groups = [8, 4, 4, 4, 12];
    let mut index = 0;
    for (group_index, length) in groups.iter().enumerate() {
        if group_index > 0 {
            if bytes[index] != b'-' {
                return false;
            }
            index += 1;
        }
        if !bytes[index..index + length].iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        index += length;
    }
    index == bytes.len()
}

fn is_ymd(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..4].iter().chain(&bytes[5..7]).chain(&bytes[8..10]).all(u8::is_ascii_digit)
}

fn is_clock(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 12
        && bytes[2] == b'-'
        && bytes[5] == b'-'
        && bytes[8] == b'.'
        && bytes[..2].iter().chain(&bytes[3..5]).chain(&bytes[6..8]).chain(&bytes[9..12]).all(u8::is_ascii_digit)
}

fn taken_from_name(stem: &str) -> Option<String> {
    let rest = stem.strip_prefix("VRChat_")?;
    if rest.len() < 19 {
        return None;
    }
    let date = &rest[..10];
    let year: i32 = date[0..4].parse().ok()?;
    let date_sep = date.as_bytes()[4];
    if date_sep != b'.' && date_sep != b'-' {
        return None;
    }
    if date.as_bytes()[7] != date_sep {
        return None;
    }
    let month: u32 = date[5..7].parse().ok()?;
    let day: u32 = date[8..10].parse().ok()?;
    if rest.as_bytes().get(10) != Some(&b'_') {
        return None;
    }
    let time = &rest[11..];
    if time.len() < 8 || time.as_bytes()[2] != b'-' || time.as_bytes()[5] != b'-' {
        return None;
    }
    let hour: u32 = time[0..2].parse().ok()?;
    let minute: u32 = time[3..5].parse().ok()?;
    let second: u32 = time[6..8].parse().ok()?;
    let mut fraction = 0u32;
    if time.as_bytes().get(8) == Some(&b'.') {
        let digits: String = time[9..]
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .take(3)
            .collect();
        if !digits.is_empty() {
            fraction = digits.parse().unwrap_or(0);
            if digits.len() == 1 {
                fraction *= 100;
            } else if digits.len() == 2 {
                fraction *= 10;
            }
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{fraction:03}"
    ))
}

fn resolution(stem: &str) -> Option<(i64, i64)> {
    for (index, _) in stem.match_indices('_') {
        let rest = &stem[index + 1..];
        let Some(mark) = rest.find('x') else {
            continue;
        };
        if mark == 0 || !rest[..mark].bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let after = &rest[mark + 1..];
        let end = after
            .bytes()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(after.len());
        if end == 0 {
            continue;
        }
        if end != after.len() && !after[end..].starts_with('_') {
            continue;
        }
        let width: i64 = rest[..mark].parse().ok()?;
        let height: i64 = after[..end].parse().ok()?;
        if width > 0 && height > 0 && width < 100_000 && height < 100_000 {
            return Some((width, height));
        }
    }
    None
}

fn shot_from_texts(texts: &[(String, String)]) -> Shot {
    let mut shot = Shot::empty();
    let mut saw_xmp = false;
    for (keyword, text) in texts {
        if text.contains("<x:xmpmeta") || keyword.to_ascii_lowercase().contains("xmp") {
            apply_xmp(&mut shot, text);
            saw_xmp = true;
        }
    }
    for (keyword, text) in texts {
        let trimmed = text.trim();
        if trimmed.starts_with('{') || keyword.eq_ignore_ascii_case("Description") && trimmed.starts_with('{') {
            apply_json(&mut shot, trimmed, saw_xmp);
        }
    }
    shot
}

fn apply_xmp(shot: &mut Shot, xml: &str) {
    if let Some(tool) = xml_value(xml, "CreatorTool") {
        shot.application = tool;
    }
    let author_id = xml_value(xml, "AuthorID");
    let legacy_author = xml_value(xml, "Author");
    if let Some(id) = author_id {
        shot.author_id = id;
        if let Some(name) = legacy_author {
            shot.author_name = name;
        }
    } else if let Some(legacy) = legacy_author {
        shot.author_id = legacy;
    }
    if let Some(world_id) = xml_value(xml, "WorldID").or_else(|| xml_value(xml, "World")) {
        shot.world_id = world_id.clone();
        if shot.instance_id.is_empty() {
            shot.instance_id = world_id;
        }
    }
    if let Some(name) = xml_value(xml, "WorldDisplayName") {
        shot.world_name = name;
    }
    if let Some(note) = xml_note(xml) {
        shot.note = note;
    }
}

fn apply_json(shot: &mut Shot, text: &str, keep_xmp_world: bool) {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let application = parsed
        .get("application")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    if shot.application.is_empty() && !application.is_empty() {
        shot.application = application.to_string();
    }
    if let Some(author) = parsed.get("author") {
        let id = author.get("id").and_then(|value| value.as_str()).unwrap_or("");
        let name = author
            .get("displayName")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if shot.author_id.is_empty() && !id.is_empty() {
            shot.author_id = id.to_string();
        }
        if shot.author_name.is_empty() && !name.is_empty() {
            shot.author_name = name.to_string();
        }
    }
    if let Some(world) = parsed.get("world") {
        let id = world.get("id").and_then(|value| value.as_str()).unwrap_or("");
        let name = world.get("name").and_then(|value| value.as_str()).unwrap_or("");
        let instance = world
            .get("instanceId")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if !keep_xmp_world || shot.world_id.is_empty() {
            if !id.is_empty() {
                shot.world_id = id.to_string();
            }
            if !name.is_empty() {
                shot.world_name = name.to_string();
            }
        } else if shot.world_name.is_empty() && !name.is_empty() {
            shot.world_name = name.to_string();
        }
        if !instance.is_empty() {
            shot.instance_id = instance.to_string();
        }
    }
    if let Some(players) = parsed.get("players").and_then(|value| value.as_array()) {
        shot.players = players
            .iter()
            .filter_map(|player| {
                let id = player.get("id").and_then(|value| value.as_str()).unwrap_or("");
                let name = player
                    .get("displayName")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if id.is_empty() && name.is_empty() {
                    None
                } else {
                    Some((id.to_string(), name.to_string()))
                }
            })
            .collect();
    }
}

fn xml_value(xml: &str, local: &str) -> Option<String> {
    let suffix = format!(":{local}");
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        if rest.starts_with('/') || rest.starts_with('!') || rest.starts_with('?') {
            continue;
        }
        let end = rest.find('>')?;
        let open = &rest[..end];
        let name = open.split_whitespace().next().unwrap_or("");
        if !(name == local || name.ends_with(&suffix)) {
            continue;
        }
        if open.ends_with('/') {
            return Some(String::new());
        }
        let after = &rest[end + 1..];
        let close = format!("</{name}>");
        let close_at = after.find(&close)?;
        let value = decode_xml(after[..close_at].trim());
        if !value.is_empty() {
            return Some(value);
        }
    }
    None
}

fn xml_note(xml: &str) -> Option<String> {
    let start = xml.find("<dc:title")?;
    let after = &xml[start..];
    let end = after.find("</dc:title>")?;
    xml_value(&after[..end], "li")
}

fn decode_xml(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[derive(Default)]
struct PngBits {
    texts: Vec<(String, String)>,
    width: Option<i64>,
    height: Option<i64>,
}

fn read_png(path: &Path) -> PngBits {
    let Ok(file) = File::open(path) else {
        return PngBits::default();
    };
    read_png_chunks(file)
}

fn read_png_chunks(mut file: impl Read) -> PngBits {
    let mut signature = [0u8; 8];
    if file.read_exact(&mut signature).is_err() || signature != PNG_SIGNATURE {
        return PngBits::default();
    }
    let mut bits = PngBits::default();
    loop {
        let mut length_buf = [0u8; 4];
        if file.read_exact(&mut length_buf).is_err() {
            break;
        }
        let length = u32::from_be_bytes(length_buf) as usize;
        let mut kind = [0u8; 4];
        if file.read_exact(&mut kind).is_err() {
            break;
        }
        // World, author, and player text is written before the pixels. The image
        // bytes are the rest of the file, so stop without reading them.
        if kind == *b"IDAT" || kind == *b"IEND" {
            break;
        }
        if length > 16 * 1024 * 1024 {
            break;
        }
        let mut data = vec![0u8; length];
        if file.read_exact(&mut data).is_err() {
            break;
        }
        let mut crc = [0u8; 4];
        if file.read_exact(&mut crc).is_err() {
            break;
        }
        match &kind {
            b"IHDR" if data.len() >= 8 => {
                bits.width = Some(i64::from(u32::from_be_bytes(data[0..4].try_into().unwrap_or([0; 4]))));
                bits.height = Some(i64::from(u32::from_be_bytes(data[4..8].try_into().unwrap_or([0; 4]))));
            }
            b"iTXt" => {
                if let Some(text) = read_itxt(&data) {
                    bits.texts.push(text);
                }
            }
            b"tEXt" => {
                if let Some(text) = read_text(&data) {
                    bits.texts.push(text);
                }
            }
            b"zTXt" => {
                if let Some(text) = read_ztxt(&data) {
                    bits.texts.push(text);
                }
            }
            _ => {}
        }
    }
    bits
}

fn read_itxt(data: &[u8]) -> Option<(String, String)> {
    let key_end = data.iter().position(|byte| *byte == 0)?;
    if key_end == 0 || key_end > 79 {
        return None;
    }
    let keyword = String::from_utf8_lossy(&data[..key_end]).into_owned();
    let mut index = key_end + 1;
    if index + 1 >= data.len() {
        return None;
    }
    let compression = data[index];
    index += 2;
    let language = data[index..].iter().position(|byte| *byte == 0)?;
    index += language + 1;
    let translated = data[index..].iter().position(|byte| *byte == 0)?;
    index += translated + 1;
    let text = decode_text(compression, &data[index..])?;
    Some((keyword, text))
}

fn read_text(data: &[u8]) -> Option<(String, String)> {
    let key_end = data.iter().position(|byte| *byte == 0)?;
    let keyword = String::from_utf8_lossy(&data[..key_end]).into_owned();
    Some((keyword, String::from_utf8_lossy(&data[key_end + 1..]).into_owned()))
}

fn read_ztxt(data: &[u8]) -> Option<(String, String)> {
    let key_end = data.iter().position(|byte| *byte == 0)?;
    let keyword = String::from_utf8_lossy(&data[..key_end]).into_owned();
    let method = *data.get(key_end + 1)?;
    if method != 0 {
        return None;
    }
    let text = decode_text(1, &data[key_end + 2..])?;
    Some((keyword, text))
}

fn decode_text(compression: u8, data: &[u8]) -> Option<String> {
    match compression {
        0 => Some(String::from_utf8_lossy(data).into_owned()),
        1 => {
            let mut decoder = flate2::read::ZlibDecoder::new(data);
            let mut text = String::new();
            decoder.read_to_string(&mut text).ok()?;
            Some(text)
        }
        _ => None,
    }
}

/// Text chunks this app is allowed to remove: VRChat's own JSON description and
/// the Adobe XMP block VRCX writes. Anything else in the file belongs to another
/// tool and is left alone.
const STRIPPABLE_KEYWORDS: &[&str] = &["Description", "XML:com.adobe.xmp"];

/// Remove VRChat/VRCX metadata from a PNG, in place.
///
/// The image data is copied byte for byte; only the matching text chunks are
/// dropped, so the pixels and every other chunk survive. Returns whether
/// anything was actually removed. Non-PNG files are rejected rather than
/// guessed at.
pub fn strip_metadata(path: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let stripped = strip_png_metadata(&bytes)?;
    let Some(next) = stripped else {
        return Ok(false);
    };
    // Write beside the original and rename, so an interrupted write cannot leave
    // a half-written screenshot behind.
    let temporary = path.with_extension("png.strip");
    std::fs::write(&temporary, &next).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        error.to_string()
    })?;
    Ok(true)
}

/// The pure half of `strip_metadata`, so it can be tested without touching disk.
fn strip_png_metadata(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if !bytes.starts_with(PNG_SIGNATURE) {
        return Err("Only PNG pictures can have their metadata removed.".into());
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(PNG_SIGNATURE);
    let mut offset = PNG_SIGNATURE.len();
    let mut removed = false;
    loop {
        // A chunk is length, type, data, CRC.
        if offset + 8 > bytes.len() {
            return Err("That PNG ends before its final chunk.".into());
        }
        let length = u32::from_be_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .map_err(|_| "That PNG has a broken chunk header.".to_string())?,
        ) as usize;
        let end = offset + 12 + length;
        if end > bytes.len() {
            return Err("That PNG has a chunk that runs past the end of the file.".into());
        }
        let kind = &bytes[offset + 4..offset + 8];
        let data = &bytes[offset + 8..offset + 8 + length];
        let drop = matches!(kind, b"tEXt" | b"iTXt" | b"zTXt")
            && data
                .split(|byte| *byte == 0)
                .next()
                .map(|keyword| {
                    let keyword = String::from_utf8_lossy(keyword);
                    STRIPPABLE_KEYWORDS
                        .iter()
                        .any(|known| keyword.eq_ignore_ascii_case(known))
                })
                .unwrap_or(false);
        if drop {
            removed = true;
        } else {
            out.extend_from_slice(&bytes[offset..end]);
        }
        offset = end;
        if kind == b"IEND" {
            break;
        }
    }
    Ok(if removed { Some(out) } else { None })
}

fn unix_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn format_time(time: SystemTime) -> String {
    let local: chrono::DateTime<chrono::Local> = time.into();
    local.format("%Y-%m-%dT%H:%M:%S%.3f").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_chunk(buf: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
        buf.extend_from_slice(kind);
        buf.extend_from_slice(data);
        buf.extend_from_slice(&[0, 0, 0, 0]);
    }

    fn insert_picture(connection: &rusqlite::Connection, file_name: &str, world_id: &str, world_name: &str) {
        connection
            .execute(
                "INSERT INTO pictures (
                    path, file_name, file_size, modified_at, taken_at, width, height,
                    world_id, world_name, author_id, author_name, instance_id, note,
                    players, search_text, indexed_at
                ) VALUES (?1, ?2, 1, 1, NULL, NULL, NULL, ?3, ?4, '', '', '', '', '[]', ?2, '')",
                params![file_name, file_name, world_id, world_name],
            )
            .unwrap();
    }

    #[test]
    fn png_reader_stops_before_idat() {        let mut png = Vec::from(PNG_SIGNATURE);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&1u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&2u32.to_be_bytes());
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"tEXt", b"Description\0before");
        push_chunk(&mut png, b"IDAT", &[1, 2, 3, 4]);
        push_chunk(&mut png, b"tEXt", b"Note\0after");

        let bits = read_png_chunks(std::io::Cursor::new(png));
        assert_eq!(bits.width, Some(1));
        assert_eq!(bits.height, Some(2));
        assert_eq!(bits.texts, vec![("Description".to_string(), "before".to_string())]);
    }

    #[test]
    fn filenames_carry_the_shot_time_size_and_world() {
        let dotted = filename_stamp("VRChat_2021.09.20_14-45-25.832.png");
        assert_eq!(dotted.taken_at.as_deref(), Some("2021-09-20T14:45:25.832"));
        assert_eq!(dotted.width, None);

        let sized = filename_stamp("VRChat_2023-02-03_23-18-44.490_1920x1080.png");
        assert_eq!(sized.taken_at.as_deref(), Some("2023-02-03T23:18:44.490"));
        assert_eq!(sized.width, Some(1920));
        assert_eq!(sized.height, Some(1080));

        let linked = filename_stamp(
            "VRChat_2026-07-06_23-40-16.251_1920x1080_wrld_00000000-0000-4000-8000-000000000003.png",
        );
        assert_eq!(linked.taken_at.as_deref(), Some("2026-07-06T23:40:16.251"));
        assert_eq!(
            linked.world_id.as_deref(),
            Some("wrld_00000000-0000-4000-8000-000000000003")
        );
    }

    #[test]
    fn newest_filenames_are_indexed_first() {
        let mut paths = vec![
            PathBuf::from("VRChat_2021.09.20_14-45-25.832.png"),
            PathBuf::from("VRChat_2026-07-06_23-40-16.251_1920x1080_wrld_00000000-0000-4000-8000-000000000003.png"),
            PathBuf::from("VRChat_2023-02-03_23-18-44.490_1920x1080.png"),
        ];
        paths.sort_by_cached_key(index_rank);
        assert!(paths[0].to_string_lossy().contains("2026-07-06"));
        assert!(paths[1].to_string_lossy().contains("2023-02-03"));
        assert!(paths[2].to_string_lossy().contains("2021.09.20"));
    }

    #[test]
    fn xmp_world_wins_and_json_adds_players() {
        let xmp = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../sample-data/sample-screenshotMetadata-vrchat-official-alternate-data.txt"),
        )
        .unwrap();
        let json = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sample-data/sample-screenshotMetadata.json"),
        )
        .unwrap();
        let shot = shot_from_texts(&[
            ("Description".into(), json),
            ("XML:com.adobe.xmp".into(), xmp),
        ]);
        assert_eq!(shot.world_id, "wrld_00000000-0000-4000-8000-000000000001");
        assert_eq!(shot.author_id, "usr_00000000-0000-4000-8000-0000000000a1");
        assert_eq!(shot.author_name, "SampleUser");
        assert!(shot.instance_id.contains("group("));
        assert!(shot.players.iter().any(|(_, name)| name == "Player01"));
    }

    #[test]
    fn search_and_for_world_surface_the_cached_tile() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "one.png", "wrld_1", "Pool");
        insert_picture(&connection, "two.png", "wrld_1", "Pool");
        // One picture has a live tile, the other has a row from a stale file.
        connection
            .execute(
                "INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, created_at)
                 VALUES ('one.png', 1, 1, 'C:/tiles/one.jpg', '')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, created_at)
                 VALUES ('two.png', 99, 99, 'C:/tiles/two.jpg', '')",
                [],
            )
            .unwrap();

        let found = search(&connection, "", "file", "", &[], false, false, false).unwrap();
        let one = found.iter().find(|picture| picture.file_name == "one.png").unwrap();
        assert_eq!(one.thumb.as_deref(), Some("C:/tiles/one.jpg"));
        // The stale stamp means no tile: the file changed since it was made.
        let two = found.iter().find(|picture| picture.file_name == "two.png").unwrap();
        assert_eq!(two.thumb, None);

        let strip = for_world(&connection, "wrld_1", 10).unwrap();
        assert!(strip
            .pictures
            .iter()
            .any(|picture| picture.thumb.as_deref() == Some("C:/tiles/one.jpg")));
    }

    #[test]
    fn search_matches_a_player_name() {
        let connection = crate::db::open_memory().unwrap();
        let shot = Shot {
            world_id: "wrld_00000000-0000-4000-8000-000000000001".into(),
            world_name: "Sample World".into(),
            author_id: "usr_1".into(),
            author_name: "SampleUser".into(),
            instance_id: String::new(),
            note: String::new(),
            application: "VRChat".into(),
            players: vec![("usr_2".into(), "Player01".into())],
        };
        connection
            .execute(
                "INSERT INTO pictures (
                    path, file_name, file_size, modified_at, taken_at, width, height,
                    world_id, world_name, author_id, author_name, instance_id, note,
                    players, search_text, indexed_at
                ) VALUES (?1, ?2, 1, 1, ?3, NULL, NULL, ?4, ?5, ?6, ?7, '', '', '[]', ?8, ?3)",
                params![
                    "C:/Pictures/one.png",
                    "one.png",
                    "2026-07-06T23:40:16.251",
                    shot.world_id,
                    shot.world_name,
                    shot.author_id,
                    shot.author_name,
                    search_blob(&shot, "one.png", "C:/Pictures/one.png"),
                ],
            )
            .unwrap();
        let found = search(&connection, "player01", "taken", "", &[], false, false, false).unwrap();
        assert_eq!(found.len(), 1);
        assert!(search(&connection, "missing-person", "taken", "", &[], false, false, false).unwrap().is_empty());
        assert_eq!(search(&connection, "wrld_00000000", "world", "", &[], false, false, false).unwrap().len(), 1);
        assert_eq!(
            search(&connection, "", "taken", "wrld_00000000-0000-4000-8000-000000000001", &[], false, false, false)
                .unwrap()
                .len(),
            1
        );
        assert!(search(&connection, "", "taken", "wrld_other", &[], false, false, false).unwrap().is_empty());
    }

    #[test]
    fn month_filter_keeps_only_matching_rows() {
        let connection = crate::db::open_memory().unwrap();
        for (path, taken) in [
            ("C:/Pictures/nov.png", "2026-11-21T22:10:39.000"),
            ("C:/Pictures/oct.png", "2026-10-02T08:00:00.000"),
            ("C:/Pictures/undated.png", ""),
        ] {
            connection
                .execute(
                    "INSERT INTO pictures (
                        path, file_name, file_size, modified_at, taken_at, width, height,
                        world_id, world_name, author_id, author_name, instance_id, note,
                        players, search_text, indexed_at
                    ) VALUES (?1, ?2, 1, 1, ?3, NULL, NULL, 'wrld_1', 'Pool', '', '', '', '', '[]', ?2, '')",
                    params![path, path.rsplit('/').next().unwrap(), taken],
                )
                .unwrap();
        }
        let names = |months: &[String]| {
            search(&connection, "", "taken", "", months, false, false, false)
                .unwrap()
                .into_iter()
                .map(|picture| picture.file_name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&["2026-11".to_string()]),
            vec!["nov.png".to_string()]
        );
        assert_eq!(
            names(&["2026-11".to_string(), "2026-10".to_string()]).len(),
            2
        );
        assert!(names(&["2025-01".to_string()]).is_empty());
        assert_eq!(names(&[]).len(), 3);
        assert_eq!(
            months(&connection, "", "", false, false, false).unwrap(),
            vec![
                MonthCount {
                    month: "2026-11".into(),
                    count: 1
                },
                MonthCount {
                    month: "2026-10".into(),
                    count: 1
                }
            ]
        );
    }

    #[test]
    fn month_counts_respect_the_visibility_toggles() {
        let connection = crate::db::open_memory().unwrap();
        // A pre-metadata shot (no world, no author) and a sticker.
        for (path, file_name, taken) in [
            ("C:/Pictures/2022/VRChat_2022-03-04_10-00-00.000_1920x1080.png", "VRChat_2022-03-04_10-00-00.000_1920x1080.png", "2022-03-04T10:00:00.000"),
            ("C:/Pictures/-Susanoo-_2022-03-05_10-00-00.787_inv_499093de-a76d-4fa0-88ba-1102b63b84c3.png", "-Susanoo-_2022-03-05_10-00-00.787_inv_499093de-a76d-4fa0-88ba-1102b63b84c3.png", "2022-03-05T10:00:00.000"),
        ] {
            connection
                .execute(
                    "INSERT INTO pictures (
                        path, file_name, file_size, modified_at, taken_at, width, height,
                        world_id, world_name, author_id, author_name, instance_id, note,
                        players, search_text, indexed_at
                    ) VALUES (?1, ?2, 1, 1, ?3, NULL, NULL, '', '', '', '', '', '', '[]', '', '')",
                    params![path, file_name, taken],
                )
                .unwrap();
        }
        // Hidden by default: neither has metadata and the second is a sticker.
        assert!(months(&connection, "", "", false, false, false).unwrap().is_empty());
        // "No metadata" alone reveals the pre-metadata shot but not the sticker.
        assert_eq!(
            months(&connection, "", "", true, false, false).unwrap(),
            vec![MonthCount {
                month: "2022-03".into(),
                count: 1
            }]
        );
        // "Stickers" alone reveals only the sticker.
        assert_eq!(
            months(&connection, "", "", false, true, false).unwrap(),
            vec![MonthCount {
                month: "2022-03".into(),
                count: 1
            }]
        );
        // Both toggles reveal both.
        assert_eq!(
            months(&connection, "", "", true, true, false).unwrap(),
            vec![MonthCount {
                month: "2022-03".into(),
                count: 2
            }]
        );
        // The counts agree with what the gallery actually returns.
        assert_eq!(
            search(&connection, "", "taken", "", &[], true, true, false).unwrap().len(),
            2
        );
        assert!(search(&connection, "", "taken", "", &[], false, false, false).unwrap().is_empty());
    }

    #[test]
    fn picture_detail_includes_players_note_and_size() {
        let connection = crate::db::open_memory().unwrap();
        connection
            .execute(
                "INSERT INTO pictures (
                    path, file_name, file_size, modified_at, taken_at, width, height,
                    world_id, world_name, author_id, author_name, instance_id, note,
                    players, search_text, indexed_at
                ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, '', ?4)",
                params![
                    "C:/Pictures/one.png",
                    "one.png",
                    1_331_200_i64,
                    "2026-11-21T22:10:39.000",
                    1920_i64,
                    1080_i64,
                    "wrld_00000000-0000-4000-8000-000000000001",
                    "Sample World",
                    "usr_1",
                    "SampleUser",
                    "12345~group(grp_1)~region(us)",
                    "meet at the gate",
                    r#"[{"id":"usr_2","displayName":"Player01"}]"#,
                ],
            )
            .unwrap();
        let detail = get(&connection, "C:/Pictures/one.png").unwrap().unwrap();
        assert_eq!(detail.file_size, 1_331_200);
        assert_eq!(detail.world_name, "Sample World");
        assert_eq!(detail.author_name, "SampleUser");
        assert_eq!(detail.note, "meet at the gate");
        assert_eq!(detail.instance_id, "12345~group(grp_1)~region(us)");
        assert_eq!(
            detail.players,
            vec![PicturePlayer {
                id: "usr_2".into(),
                display_name: "Player01".into(),
            }]
        );
        assert!(get(&connection, "C:/Pictures/missing.png").unwrap().is_none());
    }

    #[test]
    fn sticker_names_match_username_time_and_inventory_id() {
        assert!(is_sticker_name(
            "-Susanoo-_2025-03-20_03-36-42.787_inv_499093de-a76d-4fa0-88ba-1102b63b84c3.png"
        ));
        assert!(!is_sticker_name("VRChat_2023-02-03_23-18-44.490_1920x1080.png"));
        assert!(!is_sticker_name(
            "VRChat_2026-07-06_23-40-16.251_1920x1080_wrld_00000000-0000-4000-8000-000000000003.png"
        ));
    }

    #[test]
    fn plain_files_and_stickers_are_hidden_until_asked() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "shot.png", "wrld_1", "Pool");
        insert_picture(&connection, "scan.jpg", "", "");
        insert_picture(
            &connection,
            "-Susanoo-_2025-03-20_03-36-42.787_inv_499093de-a76d-4fa0-88ba-1102b63b84c3.png",
            "",
            "",
        );

        let names = |plain, stickers| {
            search(&connection, "", "file", "", &[], plain, stickers, false)
                .unwrap()
                .into_iter()
                .map(|picture| picture.file_name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(false, false), vec!["shot.png".to_string()]);
        assert_eq!(names(true, false), vec!["scan.jpg".to_string(), "shot.png".to_string()]);
        assert_eq!(
            names(false, true),
            vec![
                "-Susanoo-_2025-03-20_03-36-42.787_inv_499093de-a76d-4fa0-88ba-1102b63b84c3.png".to_string(),
                "shot.png".to_string(),
            ]
        );
    }

    #[test]
    fn resolves_vrcx_renamed_screenshot_paths() {
        let dir = std::env::temp_dir().join(format!(
            "vrccm-shot-resolve-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let logged = dir.join("VRChat_2026-11-26_22-58-17.844_1920x1080.png");
        let renamed = dir.join(
            "VRChat_2026-11-26_22-58-17.844_1920x1080_wrld_00000000-0000-4000-8000-000000000001.png",
        );

        assert_eq!(resolve_screenshot_path(&logged), None);

        std::fs::write(&logged, b"orig").unwrap();
        assert_eq!(resolve_screenshot_path(&logged), Some(logged.clone()));

        std::fs::rename(&logged, &renamed).unwrap();
        assert_eq!(resolve_screenshot_path(&logged), Some(renamed.clone()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn png_with(text_chunks: &[(&str, &str)]) -> Vec<u8> {
        let mut png = Vec::from(PNG_SIGNATURE);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&1u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&2u32.to_be_bytes());
        push_chunk(&mut png, b"IHDR", &ihdr);
        for (keyword, text) in text_chunks {
            let mut data = keyword.as_bytes().to_vec();
            data.push(0);
            data.extend_from_slice(text.as_bytes());
            push_chunk(&mut png, b"tEXt", &data);
        }
        push_chunk(&mut png, b"IDAT", &[1, 2, 3, 4]);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn strip_removes_only_vrchat_and_vrcx_chunks() {
        let png = png_with(&[
            ("Description", "{\"application\":\"VRCX\"}"),
            ("XML:com.adobe.xmp", "<x:xmpmeta/>"),
            ("Software", "GIMP"),
        ]);

        let stripped = strip_png_metadata(&png).unwrap().expect("something was removed");
        let bits = read_png_chunks(std::io::Cursor::new(stripped.clone()));
        let keywords: Vec<String> = bits.texts.iter().map(|(key, _)| key.clone()).collect();

        // The two VRChat/VRCX chunks are gone; the unrelated one survives.
        assert_eq!(keywords, vec!["Software".to_string()]);
        // The image itself is untouched.
        assert!(stripped.windows(4).any(|window| window == [1, 2, 3, 4]));
        assert_eq!(bits.width, Some(1));
        assert_eq!(bits.height, Some(2));
    }

    #[test]
    fn strip_reports_nothing_to_do_when_clean() {
        let png = png_with(&[("Software", "GIMP")]);
        assert!(strip_png_metadata(&png).unwrap().is_none());
    }

    #[test]
    fn strip_refuses_files_that_are_not_png() {
        assert!(strip_png_metadata(b"not a png at all").is_err());
    }

    #[test]
    fn favorite_survives_reindex_and_filters_search_and_months() {
        let connection = crate::db::open_memory().unwrap();
        let dir = std::env::temp_dir().join(format!("vrccm-fav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kept = dir.join("VRChat_2024-01-02_03-04-05.000_1920x1080.png");
        let other = dir.join("VRChat_2024-02-03_03-04-05.000_1920x1080.png");
        let bytes = b"\x89PNG\r\n\x1a\nnot-a-real-png";
        std::fs::write(&kept, bytes).unwrap();
        std::fs::write(&other, bytes).unwrap();
        let folder = dir.to_string_lossy().to_string();
        let folders = vec![folder];
        assert!(index_path(&connection, &kept, &folders).unwrap());
        assert!(index_path(&connection, &other, &folders).unwrap());

        let kept_key = kept.to_string_lossy().to_string();
        set_favorite(&connection, &kept_key, true).unwrap();
        // A changed file re-runs the conflict upsert. The flag is not in that
        // update, so it has to still be set afterwards.
        std::fs::write(&kept, b"\x89PNG\r\n\x1a\nnot-a-real-png-changed").unwrap();
        assert!(index_path(&connection, &kept, &folders).unwrap());

        let detail = get(&connection, &kept_key).unwrap().unwrap();
        assert!(detail.favorited);
        let only = search(&connection, "", "taken", "", &[], true, true, true).unwrap();
        assert_eq!(only.len(), 1);
        assert!(only[0].favorited);
        assert_eq!(only[0].path, kept_key);
        let counts = months(&connection, "", "", true, true, true).unwrap();
        assert_eq!(
            counts,
            vec![MonthCount {
                month: "2024-01".into(),
                count: 1
            }]
        );
        let all = months(&connection, "", "", true, true, false).unwrap();
        assert_eq!(all.iter().map(|row| row.count).sum::<i64>(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
