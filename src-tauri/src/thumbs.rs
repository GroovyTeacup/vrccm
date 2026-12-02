//! Picture thumbnail tiles.
//!
//! The gallery grid must never decode a full-size screenshot. Rust renders a
//! small JPEG per picture instead and caches it on disk, so a card is a cheap
//! image load and a scroll costs nothing. Each tile also carries the picture's
//! average colour, which the grid paints as a block until the tile exists.
//!
//! The flow is: `render` makes a tile, `ThumbQueue` decides what to render next
//! (what is on screen first, the rest of the library when idle), and a collector
//! thread batches the finished tiles into one SQLite transaction and one event
//! every ~100ms.
//!
//! A tile is only valid while its `file_size` and `modified_at` match the
//! `pictures` row. That match is the whole invalidation rule: files are never
//! hashed, and a replaced file simply stops matching.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use fast_image_resize::images::Image;
use fast_image_resize::{PixelType, Resizer};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Long edge of a tile, in pixels. Large enough for a card at the grid's zoom
/// levels on a 4K display, small enough that a screenful decodes quickly.
pub const TILE_EDGE: u32 = 480;

/// JPEG quality for the tiles. 80 is the point where VRChat screenshots stop
/// visibly improving but the file keeps growing.
const TILE_QUALITY: u8 = 80;

/// How many pictures one idle refill pulls from the database.
///
/// The buffer is shared and each worker takes one job at a time, checking for
/// visible work between jobs, so a larger buffer does not delay a scroll — it
/// only means fewer queries.
///
/// Measured: at 8 this made the fill re-query constantly. 1,636 refills served
/// only 1,922 renders, because every worker pulled the same newest-first window
/// and the rows its peers already held were discarded after the fact. That
/// filtering now happens in SQL, and 32 keeps four refills' worth of work in
/// hand so eight workers are not serialised behind one query.
const BACKFILL_BATCH: usize = 32;

/// How long the collector waits to gather a batch before writing it.
///
/// Only start a batch after this much quiet, but once a batch is open keep it
/// open until nothing new has arrived for this long. A fixed window from the
/// first arrival made a burst of finishes land as a dozen separate events,
/// which is a dozen re-renders of the grid.
const COLLECT_WINDOW: Duration = Duration::from_millis(100);

/// How many backfill tiles the collector stores between checks for visible
/// work.
///
/// The collector drains its channel between chunks, so a visible tile that
/// arrives mid-flush only waits for one chunk. Measured with the whole batch
/// flushed at once: a visible tile rendered in 81ms still reached the screen
/// p90 2657ms later, because the flush it landed behind held 59 backfill tiles
/// at p50 and up to 126, and a single slow store could hold it for 6.9s.
const BACKFILL_CHUNK: usize = 8;

/// How many visible tiles the collector stores between emits.
///
/// Small on purpose: every tile in a chunk waits for the stores before it, and
/// these are the tiles the grid is actually waiting to draw. A batch of 51
/// visible tiles took 2225ms, which is 2 seconds the tail of that batch spent
/// rendered but invisible.
const VISIBLE_CHUNK: usize = 8;

/// One picture that needs a tile, with the stamp that makes its tile valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbJob {
    pub path: String,
    pub size: i64,
    pub modified: i64,
}

/// What the frontend is told about one picture's tile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThumbHit {
    pub path: String,
    /// Absolute path of the tile file, or `None` when there is nothing to show.
    pub thumb: Option<String>,
    /// The source was decoded (or the tile gave up loading) and must not be
    /// retried until the file changes. Absent on older events, which means
    /// the tile is still outstanding.
    #[serde(default)]
    pub failed: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThumbStats {
    pub total: i64,
    pub ready: i64,
}

/// A finished tile, before it is written.
#[derive(Debug, Clone)]
struct Tile {
    file: PathBuf,
}

/// What a worker hands the collector: the job it took and what came of it.
#[derive(Debug, Clone)]
struct Outcome {
    job: ThumbJob,
    /// True when the grid is waiting on this tile. Visible outcomes jump the
    /// queue: they are stored and emitted on their own, without waiting for the
    /// batch to close.
    visible: bool,
    /// The encoded JPEG. The worker does not write the
    /// file: the collector does, so tile writes are serialised.
    ///
    /// Measured: eight workers each writing their own tile produced 335 stores
    /// over 100ms in an 8,754-render run, 82% of them overlapping a SQLite
    /// commit, and every one of the eight threads could block for seconds at
    /// the same time (a 6.9s stall in one case, all eight resuming in the same
    /// millisecond). Store time was 30% of all worker thread-time. A benchmark
    /// of the same read+write mix with one writer instead of eight recorded no
    /// write over 100ms at all.
    result: Result<Vec<u8>, String>,
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Render a picture into a tile: decode, downscale, encode.
///
/// Returns the JPEG bytes.
pub fn render(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = read_source(path)?;
    let decoded = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?
        .decode()
        .map_err(|error| error.to_string())?;
    let rgb = decoded.to_rgb8();
    let small = downscale(&rgb)?;
    encode_jpeg(&small)
}

/// Read the source, retrying a file that is locked while VRChat is still writing it.
///
/// A missing file or a decode error is not retried: those are settled by the
/// caller. A sharing violation usually clears within a moment, and failing it
/// immediately would stamp the picture as broken until its mtime changes.
fn read_source(path: &Path) -> Result<Vec<u8>, String> {
    const ATTEMPTS: u32 = 3;
    let mut last = String::new();
    for attempt in 0..ATTEMPTS {
        match std::fs::read(path) {
            Ok(bytes) => return Ok(bytes),
            Err(error) if is_transient_read(&error) && attempt + 1 < ATTEMPTS => {
                last = error.to_string();
                std::thread::sleep(Duration::from_millis(40 * u64::from(attempt + 1)));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err(last)
}

/// Windows sharing and lock violations, plus the kinds Rust uses for a busy file.
fn is_transient_read(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::Interrupted | std::io::ErrorKind::ResourceBusy
    ) || matches!(error.raw_os_error(), Some(32) | Some(33))
}

/// Scale so the longer edge fits `TILE_EDGE`, keeping the aspect ratio. An
/// image that already fits is returned untouched rather than upscaled.
fn downscale(source: &image::RgbImage) -> Result<image::RgbImage, String> {
    let (width, height) = source.dimensions();
    if width == 0 || height == 0 {
        return Err("That picture has no pixels.".into());
    }
    let longest = width.max(height);
    if longest <= TILE_EDGE {
        return Ok(source.clone());
    }
    let scale = f64::from(TILE_EDGE) / f64::from(longest);
    let target_width = ((f64::from(width) * scale).round() as u32).max(1);
    let target_height = ((f64::from(height) * scale).round() as u32).max(1);

    // Plain RGB8 in and out. Passing the `DynamicImage` straight to the resizer
    // would need its `image` feature, and this path has no other use for it.
    let source_image = Image::from_vec_u8(width, height, source.as_raw().clone(), PixelType::U8x3)
        .map_err(|error| error.to_string())?;
    let mut target = Image::new(target_width, target_height, PixelType::U8x3);
    Resizer::new()
        .resize(&source_image, &mut target, None)
        .map_err(|error| error.to_string())?;
    image::RgbImage::from_raw(target_width, target_height, target.into_vec())
        .ok_or_else(|| "The downscaled picture came back the wrong size.".to_string())
}

fn encode_jpeg(image: &image::RgbImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, TILE_QUALITY);
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

/// The tile's file name: a hash over path, size and mtime.
///
/// The 256 subfolders keep any single directory small. Including the stamp
/// means a replaced file gets a new name instead of overwriting a tile another
/// thread may be reading.
pub fn tile_name(path: &str, size: i64, modified: i64) -> String {
    // FNV-1a: stable across runs and versions, unlike `DefaultHasher`, so a
    // tile written yesterday is still found today.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    for value in [size, modified] {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// `picture-thumbs/<first 2 hex>/<hash>.jpg`.
pub fn tile_path(tile_dir: &Path, name: &str) -> PathBuf {
    tile_dir.join(&name[..2]).join(format!("{name}.jpg"))
}

/// Write a tile through a temp file and a rename, so a half-written JPEG can
/// never be picked up by the grid.
fn store_tile(tile_dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let target = tile_path(tile_dir, name);
    let folder = target
        .parent()
        .ok_or_else(|| "The thumbnail folder is not usable.".to_string())?;
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let temporary = target.with_extension("jpg.tmp");
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    if std::fs::rename(&temporary, &target).is_err() {
        // Windows will not replace an existing file. A tile that failed to
        // load is deleted first, but a leftover from a crashed rename should
        // not make the replacement fail too.
        let _ = std::fs::remove_file(&target);
        if let Err(error) = std::fs::rename(&temporary, &target) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.to_string());
        }
    }
    Ok(target)
}

/// Delete the thumbnail rows for these paths and return the tile files they
/// pointed at.
///
/// The caller removes the files after its own transaction commits, so a
/// rolled-back delete never leaves a row pointing at nothing.
pub fn forget(connection: &Connection, paths: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in paths {
        let file: Option<String> = connection
            .query_row(
                "SELECT thumb_file FROM picture_thumbs WHERE path = ?1",
                params![path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?
            .flatten();
        if let Some(file) = file {
            files.push(PathBuf::from(file));
        }
        connection
            .execute("DELETE FROM picture_thumbs WHERE path = ?1", params![path])
            .map_err(|error| error.to_string())?;
    }
    Ok(files)
}

/// Remember that this picture's tile could not be shown, so it is not rendered again.
///
/// Used after the grid has already failed to load a tile twice. The row matches
/// the picture's stamp with a NULL file, which is what `pending_jobs` treats as settled.
pub fn record_load_failure(connection: &Connection, job: &ThumbJob, message: &str) -> Result<(), String> {
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string();
    connection
        .execute(
            "INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, error, created_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET
                 file_size = excluded.file_size,
                 modified_at = excluded.modified_at,
                 thumb_file = NULL,
                 error = excluded.error,
                 created_at = excluded.created_at",
            params![job.path, job.size, job.modified, message, now],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// The picture's current stamp, which is what a new tile has to match.
pub fn job_for(connection: &Connection, path: &str) -> Result<Option<ThumbJob>, String> {
    connection
        .query_row(
            "SELECT path, file_size, modified_at FROM pictures WHERE path = ?1",
            params![path],
            |row| {
                Ok(ThumbJob {
                    path: row.get(0)?,
                    size: row.get(1)?,
                    modified: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(|error| error.to_string())
}

/// How a stored tile path looks on disk.
enum TilePresence {
    /// A regular file. The row is still valid.
    Present,
    /// Nothing there, or the path is not a file. The row is a real miss.
    Missing,
    /// The check itself failed (permissions, a transient IO error). Keep the row:
    /// treating this as missing is what wiped the cache on startup.
    Unreadable,
}

fn classify_tile(path: &Path) -> TilePresence {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => TilePresence::Present,
        Ok(_) => TilePresence::Missing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => TilePresence::Missing,
        Err(_) => TilePresence::Unreadable,
    }
}

/// A picture still needs a tile. An error row is settled; a row with no file and
/// no error is not, so a claim we could not verify is picked up by the idle fill.
const UNSETTLED: &str = "t.thumb_file IS NULL AND t.error IS NULL";

fn delete_thumb_rows(connection: &Connection, paths: &[String]) -> usize {
    let mut removed = 0;
    for chunk in paths.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!("DELETE FROM picture_thumbs WHERE path IN ({placeholders})");
        removed += connection
            .execute(&sql, rusqlite::params_from_iter(chunk.iter()))
            .unwrap_or(0);
    }
    removed
}

/// Drop the file claim but keep the row unfinished, so backfill renders it again.
fn release_thumb_claim(connection: &Connection, path: &str) {
    let _ = connection.execute(
        "UPDATE picture_thumbs SET thumb_file = NULL, error = NULL WHERE path = ?1",
        params![path],
    );
}

/// Drop thumbnail rows whose picture is gone, and the files they pointed at.
///
/// Run once at startup: it is a single anti-join over a small table, and it
/// keeps the tile folder from growing forever after folders are removed from
/// the settings.
///
/// Rows whose tile file has gone missing are dropped too. Clearing the tile
/// folder by hand, or a disk cleaner eating it, otherwise leaves rows that
/// claim a tile that cannot load: the grid 404s on it and, because the row
/// still exists, no query ever considers the picture work to do again.
///
/// `tile_dir` is the folder a tile is written to. A row is kept when the file
/// that belongs to that picture is there, even if the stored path points
/// somewhere else. Other JPEGs in the folder do not protect a row. A file that
/// cannot be checked is released so the idle fill retries it instead of
/// treating the row as finished.
pub fn sweep(connection: &Connection, tile_dir: &Path) -> Result<usize, String> {
    // Pass one: rows whose tile file is missing. Only the row is dropped; there
    // is no file left to delete, and dropping it makes the picture a normal miss
    // so the queue renders it again. This runs before orphan cleanup so a file
    // shared by two rows cannot be deleted out from under the surviving one.
    let mut statement = connection
        .prepare(
            "SELECT path, file_size, modified_at, thumb_file
             FROM picture_thumbs WHERE thumb_file IS NOT NULL",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    drop(statement);
    let mut removed = 0;
    let mut missing: Vec<String> = Vec::new();
    let mut unreadable = 0usize;
    for (path, size, modified, file) in &rows {
        let expected = tile_path(tile_dir, &tile_name(path, *size, *modified));
        let stored = Path::new(file);
        match classify_tile(stored) {
            // The stored path loads. Leave it, even when it is not the hash name.
            TilePresence::Present => {}
            TilePresence::Unreadable => {
                release_thumb_claim(connection, path);
                unreadable += 1;
            }
            TilePresence::Missing => match classify_tile(&expected) {
                // The tile is where a render would have put it. Point the row there.
                TilePresence::Present => {
                    let _ = connection.execute(
                        "UPDATE picture_thumbs SET thumb_file = ?1 WHERE path = ?2",
                        params![expected.to_string_lossy().to_string(), path],
                    );
                }
                TilePresence::Unreadable => {
                    release_thumb_claim(connection, path);
                    unreadable += 1;
                }
                TilePresence::Missing => missing.push(path.clone()),
            },
        }
    }
    if unreadable > 0 {
        log::warn!(
            "picture tile sweep released {unreadable} rows because their files could not be checked"
        );
    }
    removed += delete_thumb_rows(connection, &missing);
    if missing.len() > 8 {
        let sample = missing.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ");
        log::info!(
            "dropped {} picture tile rows whose files are gone. sample: {sample}",
            missing.len()
        );
    }

    // Pass two: rows whose picture is gone, plus the files they pointed at.
    let mut statement = connection
        .prepare(
            "SELECT t.thumb_file FROM picture_thumbs t
             LEFT JOIN pictures p ON p.path = t.path
             WHERE p.path IS NULL",
        )
        .map_err(|error| error.to_string())?;
    let orphaned = statement
        .query_map([], |row| row.get::<_, Option<String>>(0))
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    drop(statement);
    removed += connection
        .execute(
            "DELETE FROM picture_thumbs WHERE path NOT IN (SELECT path FROM pictures)",
            [],
        )
        .map_err(|error| error.to_string())?;
    for file in orphaned.into_iter().flatten() {
        let _ = std::fs::remove_file(file);
    }
    Ok(removed)
}

/// Cached tiles for the requested paths, in the order they were asked for.
///
/// Only a row whose stamp still matches the picture counts. A failed render
/// (a NULL `thumb_file` with an `error`) is returned with `failed` set, and is
/// not requested again because the queue's own query treats that row as settled.
///
/// The tile file is also checked for existence. The database cannot know that
/// the tile folder was cleared out by hand or by a cleaner, and without this
/// check the row would keep claiming a tile that is not there: the grid would
/// 404 on it and, because the row still exists, no query ever considers the
/// picture work to do again. A dead row is deleted here, which turns it back
/// into an ordinary miss. A stat error is not treated as missing: that used to
/// drop rows for files that were still on disk.
pub fn cached_hits(connection: &Connection, paths: &[String]) -> Result<Vec<ThumbHit>, String> {
    let mut hits = Vec::new();
    let mut dead: Vec<String> = Vec::new();
    for chunk in paths.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT p.path, t.thumb_file, t.error IS NOT NULL
             FROM pictures p
             JOIN picture_thumbs t ON t.path = p.path
                                  AND t.file_size = p.file_size
                                  AND t.modified_at = p.modified_at
             WHERE (t.thumb_file IS NOT NULL OR t.error IS NOT NULL)
               AND p.path IN ({placeholders})"
        );
        let mut statement = connection.prepare(&sql).map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in rows {
            let (path, thumb, failed) = row.map_err(|error| error.to_string())?;
            // A missing file means the cache entry is a lie; treat it as a miss
            // and drop the row so the queue picks the picture up again. A stat
            // error keeps the row and still hands the path over.
            if let Some(file) = thumb.as_deref() {
                match classify_tile(Path::new(file)) {
                    TilePresence::Missing => {
                        dead.push(path);
                        continue;
                    }
                    TilePresence::Present | TilePresence::Unreadable => {
                        hits.push(ThumbHit {
                            path,
                            thumb,
                            failed: false,
                        });
                    }
                }
                continue;
            }
            if failed {
                hits.push(ThumbHit {
                    path,
                    thumb: None,
                    failed: true,
                });
            }
        }
    }
    for path in &dead {
        let _ = connection.execute("DELETE FROM picture_thumbs WHERE path = ?1", params![path]);
    }
    // The database returns rows in its own order; the caller asked in viewport
    // order and expects it back.
    let order: std::collections::HashMap<&str, usize> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.as_str(), index))
        .collect();
    hits.sort_by_key(|hit| order.get(hit.path.as_str()).copied().unwrap_or(usize::MAX));
    Ok(hits)
}

/// The pictures among `paths` that still need a tile, in the order asked.
///
/// A row that records an error is settled, so a corrupt file is not decoded on
/// every scroll. A row with no file and no error is still work.
pub fn pending_jobs(connection: &Connection, paths: &[String]) -> Result<Vec<ThumbJob>, String> {
    let mut jobs = Vec::new();
    for chunk in paths.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT p.path, p.file_size, p.modified_at
             FROM pictures p
             LEFT JOIN picture_thumbs t ON t.path = p.path
                                       AND t.file_size = p.file_size
                                       AND t.modified_at = p.modified_at
             WHERE {UNSETTLED} AND p.path IN ({placeholders})"
        );
        let mut statement = connection.prepare(&sql).map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok(ThumbJob {
                    path: row.get(0)?,
                    size: row.get(1)?,
                    modified: row.get(2)?,
                })
            })
            .map_err(|error| error.to_string())?;
        for row in rows {
            jobs.push(row.map_err(|error| error.to_string())?);
        }
    }
    let order: std::collections::HashMap<&str, usize> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.as_str(), index))
        .collect();
    jobs.sort_by_key(|job| order.get(job.path.as_str()).copied().unwrap_or(usize::MAX));
    Ok(jobs)
}

pub fn stats(connection: &Connection) -> Result<ThumbStats, String> {
    connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM pictures),
                    (SELECT COUNT(*) FROM pictures p
                     JOIN picture_thumbs t ON t.path = p.path
                                          AND t.file_size = p.file_size
                                          AND t.modified_at = p.modified_at
                     WHERE t.thumb_file IS NOT NULL)",
            [],
            |row| {
                Ok(ThumbStats {
                    total: row.get(0)?,
                    ready: row.get(1)?,
                })
            },
        )
        .map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------
// Queue
// ---------------------------------------------------------------------------

/// The work list, guarded by one mutex.
///
/// `visible` is replaced wholesale by every request, which is how cancellation
/// works: a job that is no longer in the list is simply not there any more. A
/// decode that already started still finishes, and its tile is still written,
/// because the work is already paid for and the cache may as well keep it.
struct Shared {
    /// The grid's viewport. Replaced wholesale by every grid request.
    visible: VecDeque<ThumbJob>,
    /// Work asked for by a surface that is not the grid: the viewer's hero and
    /// its neighbours, the world drawer's strip.
    ///
    /// Kept separate from `visible` because a grid request replaces the whole
    /// list. Measured: the viewer asked for 4 pictures while the grid had 95
    /// queued, and the replace threw those 95 away; the grid never re-asks
    /// without a scroll, so those cards stayed colour blocks for good.
    extras: VecDeque<ThumbJob>,
    /// Paths that are being decoded, or decoded but not yet written to the
    /// database. A request filters against this, so the grid re-asking every
    /// 80ms cannot queue the same picture again and again while its first
    /// decode is still running or its row is still on its way.
    inflight: HashSet<String>,
    /// Paths decoded but not yet committed by the collector.
    ///
    /// Measured: without this, 11,088 renders produced only 2,127 distinct
    /// tiles, because a finished job left `inflight` immediately while its row
    /// was still sitting in the collector's batch. Another worker then saw
    /// `t.path IS NULL`, claimed it, and rendered the same picture again. Every
    /// path stays here until its row is written.
    awaiting_write: HashSet<String>,
    /// Idle work, handed out one job at a time.
    ///
    /// Shared rather than per-worker. Measured: with each worker querying its
    /// own eight rows, all eight were handed the same newest pictures at the
    /// same moment and seven threw theirs away. 1,636 batches offered 13,088
    /// rows and claimed only 1,922 — a 14.7% yield, so almost all of the fill's
    /// time went on queries and discarded rows instead of decoding. One worker
    /// now refills this buffer with a large batch and every worker takes from
    /// it, so a query is paid once per `BACKFILL_REFILL` renders instead of
    /// eight queries per eight renders.
    backfill_buffer: VecDeque<ThumbJob>,
    /// Whether a worker is inside the refill query, so only one queries at a
    /// time and the others do not duplicate it.
    backfill_filling: bool,
    /// Whether the idle fill may run. The viewer turns it off so a decode never
    /// competes with the picture being looked at.
    backfill: bool,
    /// How many workers are inside a backfill batch right now.
    ///
    /// Measured: with a single backfill worker the queue used 1.7 of 8 threads
    /// and managed 2.8 tiles a second, so a 17k library needed hours. Every idle
    /// worker now fills, up to `max_backfill`.
    backfill_workers: usize,
    /// Workers allowed inside backfill at once. One is held back so a picture
    /// that scrolls into view never waits for a backfill render to finish.
    max_backfill: usize,
    /// Set when a backfill query came back empty: every picture has a tile.
    /// Without it an idle worker would re-query the database forever.
    backfill_done: bool,
    stop: bool,
}

impl Shared {
    /// Replace the grid's pending list. The newest viewport wins outright.
    ///
    /// Returns how many jobs the replacement threw away.
    fn replace_visible(&mut self, jobs: Vec<ThumbJob>) -> usize {
        let mut seen: HashSet<String> = HashSet::new();
        let mut next: VecDeque<ThumbJob> = VecDeque::new();
        for job in jobs {
            if self.inflight.contains(&job.path)
                || self.awaiting_write.contains(&job.path)
                || !seen.insert(job.path.clone())
            {
                continue;
            }
            next.push_back(job);
        }
        let dropped = self.visible.iter().filter(|job| !seen.contains(&job.path)).count();
        self.visible = next;
        dropped
    }

    /// Add work from a surface that is not the grid, without disturbing it.
    ///
    /// Returns how many jobs were accepted; the rest were already queued,
    /// already in flight, or already decoded.
    fn add_extras(&mut self, jobs: Vec<ThumbJob>) -> usize {
        let mut accepted = 0;
        let mut seen: HashSet<String> = HashSet::new();
        for job in jobs {
            if self.inflight.contains(&job.path)
                || self.awaiting_write.contains(&job.path)
                || !seen.insert(job.path.clone())
                || self.visible.iter().any(|queued| queued.path == job.path)
                || self.extras.iter().any(|queued| queued.path == job.path)
            {
                continue;
            }
            self.extras.push_back(job);
            accepted += 1;
        }
        accepted
    }

    /// Claim the next job: the grid's viewport first, then the other surfaces.
    fn take(&mut self) -> Option<ThumbJob> {
        while let Some(job) = self.visible.pop_front() {
            if self.awaiting_write.contains(&job.path) {
                continue;
            }
            if self.inflight.insert(job.path.clone()) {
                return Some(job);
            }
        }
        while let Some(job) = self.extras.pop_front() {
            if self.awaiting_write.contains(&job.path) {
                continue;
            }
            if self.inflight.insert(job.path.clone()) {
                return Some(job);
            }
        }
        None
    }
}

pub struct ThumbQueue {
    shared: Mutex<Shared>,
    signal: Condvar,
    results: Sender<Outcome>,
    db_path: PathBuf,
    tile_dir: PathBuf,
}

impl ThumbQueue {
    /// Create the queue and start its threads.
    ///
    /// `emit` receives each batch of finished tiles; it is a closure rather than
    /// an `AppHandle` so the queue can be exercised without a running app.
    pub fn start(
        db_path: PathBuf,
        tile_dir: PathBuf,
        emit: impl Fn(Vec<ThumbHit>) + Send + 'static,
    ) -> Arc<Self> {
        // Half the cores: the UI and the VR overlay need to stay responsive
        // while the library fills in.
        let workers = (std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            / 2)
            .max(1);
        let (sender, receiver) = mpsc::channel();
        let queue = Arc::new(Self {
            shared: Mutex::new(Shared {
                visible: VecDeque::new(),
                extras: VecDeque::new(),
                inflight: HashSet::new(),
                awaiting_write: HashSet::new(),
                backfill_buffer: VecDeque::new(),
                backfill_filling: false,
                backfill: false,
                backfill_workers: 0,
                max_backfill: workers.saturating_sub(1).max(1),
                backfill_done: false,
                stop: false,
            }),            signal: Condvar::new(),
            results: sender,
            db_path: db_path.clone(),
            tile_dir,
        });
        let collect_tile_dir = queue.tile_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("vrccm-thumbs-collect".into())
            .spawn({
                let queue = Arc::downgrade(&queue);
                move || collect(receiver, db_path, collect_tile_dir, emit, queue)
            });
        if let Err(error) = spawned {
            log::error!("could not start the thumbnail collector: {error}");
        }
        for index in 0..workers {
            let queue = Arc::clone(&queue);
            let spawned = std::thread::Builder::new()
                .name(format!("vrccm-thumbs-{index}"))
                .spawn(move || worker(queue));
            if let Err(error) = spawned {
                log::error!("could not start thumbnail worker {index}: {error}");
            }
        }
        queue
    }

    /// Replace the grid's pending work with the pictures now on screen.
    pub fn request(&self, jobs: Vec<ThumbJob>) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.replace_visible(jobs);
            self.signal.notify_all();
        }
    }

    /// Ask for tiles from a surface other than the grid.
    ///
    /// These are added to a separate list instead of replacing the grid's, so
    /// opening the viewer (or a world's strip) cannot cancel a screenful of
    /// cards the grid will not ask about again until the user scrolls.
    pub fn request_extras(&self, jobs: Vec<ThumbJob>) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.add_extras(jobs);
            self.signal.notify_all();
        }
    }

    /// Turn the idle fill on or off.
    pub fn set_backfill(&self, enabled: bool) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.backfill = enabled;
            if enabled {
                // A fresh enable re-checks the library: a reindex may have added
                // pictures since the last pass ran dry.
                shared.backfill_done = false;
            }
            self.signal.notify_all();
        }
    }

    /// Wait for work. Returns whether the caller should keep looping.
    fn wait(&self, timeout: Duration) -> bool {
        let Ok(shared) = self.shared.lock() else {
            return false;
        };
        if shared.stop {
            return false;
        }
        let idle_fill = shared.backfill && shared.backfill_workers < shared.max_backfill && !shared.backfill_done;
        if !shared.visible.is_empty() || !shared.extras.is_empty() || idle_fill {
            return true;
        }
        let (shared, _) = match self.signal.wait_timeout(shared, timeout) {
            Ok(result) => result,
            Err(_) => return false,
        };
        !shared.stop
    }

    fn next_job(&self) -> Option<ThumbJob> {
        let mut shared = self.shared.lock().ok()?;
        shared.take()
    }

    fn has_pending(&self) -> bool {
        self.shared
            .lock()
            .map(|shared| !shared.visible.is_empty() || !shared.extras.is_empty())
            .unwrap_or(false)
    }

    /// Claim a backfill slot, if the idle fill is allowed and nothing visible is
    /// waiting.
    ///
    /// Slots, not a single flag: the measured pipeline was using 1.7 of its 8
    /// threads because only one worker could ever be filling. `max_backfill`
    /// keeps one thread free so a picture that scrolls into view is never stuck
    /// behind an idle render.
    fn begin_backfill(&self) -> bool {
        let Ok(mut shared) = self.shared.lock() else {
            return false;
        };
        if !shared.backfill
            || shared.backfill_done
            || shared.backfill_workers >= shared.max_backfill
            || !shared.visible.is_empty()
            || !shared.extras.is_empty()
        {
            return false;
        }
        shared.backfill_workers += 1;
        true
    }

    fn end_backfill(&self) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.backfill_workers = shared.backfill_workers.saturating_sub(1);
        }
        // Another worker may be waiting on the condition for a slot to free.
        self.signal.notify_all();
    }

    fn backfill_enabled(&self) -> bool {
        self.shared
            .lock()
            .map(|shared| shared.backfill && !shared.stop)
            .unwrap_or(false)
    }

    /// The paths another worker is decoding, or has decoded but not written yet.
    ///
    /// Also includes the rows sitting in the shared backfill buffer: they have
    /// not been claimed yet, but a query that returns them again is pure waste.
    fn busy_paths(&self) -> HashSet<String> {
        self.shared
            .lock()
            .map(|shared| {
                let mut set = shared.inflight.clone();
                set.extend(shared.awaiting_write.iter().cloned());
                set.extend(shared.backfill_buffer.iter().map(|job| job.path.clone()));
                set
            })
            .unwrap_or_default()
    }

    /// Take one idle job, refilling the shared buffer when it runs dry.
    ///
    /// Returns `None` when there is nothing left to fill, which is the signal
    /// to mark the fill done. A worker that finds the buffer empty while
    /// another is already querying simply waits instead of duplicating it.
    fn next_backfill(&self, connection: Option<&Connection>) -> Option<ThumbJob> {
        loop {
            let refill = {
                let Ok(mut shared) = self.shared.lock() else {
                    return None;
                };
                if !shared.backfill || shared.backfill_done || shared.stop {
                    return None;
                }
                // Hand out buffered work first, claiming it as it goes.
                while let Some(job) = shared.backfill_buffer.pop_front() {
                    if shared.awaiting_write.contains(&job.path) {
                        continue;
                    }
                    if shared.inflight.insert(job.path.clone()) {
                        return Some(job);
                    }
                }
                if shared.backfill_filling {
                    // Someone else is querying; wait for their rows.
                    false
                } else {
                    shared.backfill_filling = true;
                    true
                }
            };

            if !refill {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }

            // The query runs without the lock: it is a few milliseconds and
            // holding the mutex would stall the grid's own requests.
            let exclude = self.busy_paths();
            let queried = connection
                .map(|connection| backfill_batch(connection, &exclude))
                .transpose()
                .ok()
                .flatten();
            let (jobs, remaining) = queried.unwrap_or_default();

            let Ok(mut shared) = self.shared.lock() else {
                return None;
            };
            shared.backfill_filling = false;
            if jobs.is_empty() {
                // Nothing new to buffer. Either the library is finished, or
                // every remaining picture is already being decoded by a peer —
                // in which case re-querying immediately would spin the database
                // as fast as the CPU allows.
                //
                // Only declare the fill done when the buffer is empty too: rows
                // refilled earlier are still valid work and must not be
                // stranded by another worker's empty query.
                if !remaining && shared.backfill_buffer.is_empty() {
                    shared.backfill_done = true;
                    return None;
                }
                drop(shared);
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            shared.backfill_buffer.extend(jobs);
        }
    }

    /// A job is decoded; it stays out of the queue until its row is written.
    fn finish(&self, job: &ThumbJob) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.inflight.remove(&job.path);
            shared.awaiting_write.insert(job.path.clone());
        }
    }

    /// The collector committed these paths, so they may be queued again.
    fn written(&self, paths: &[String]) {
        if let Ok(mut shared) = self.shared.lock() {
            for path in paths {
                shared.awaiting_write.remove(path);
            }
        }
    }}

impl Drop for ThumbQueue {
    fn drop(&mut self) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.stop = true;
        }
        self.signal.notify_all();
    }
}

fn worker(queue: Arc<ThumbQueue>) {
    let mut connection: Option<Connection> = None;
    loop {
        if let Some(job) = queue.next_job() {
            run_job(&queue, &job, "visible");
            continue;
        }
        if queue.begin_backfill() {
            // Reuse one connection for every batch this thread runs; opening
            // one per batch would re-run the pragmas every few pictures.
            if connection.is_none() {
                connection = crate::db::open(&queue.db_path).ok();
            }
            loop {
                // Visible work preempts the idle fill, and the viewer can turn
                // it off mid-batch.
                if queue.has_pending() || !queue.backfill_enabled() {
                    break;
                }
                let Some(job) = queue.next_backfill(connection.as_ref()) else {
                    break;
                };
                run_job(&queue, &job, "backfill");
            }
            queue.end_backfill();
            continue;
        }
        if !queue.wait(Duration::from_millis(500)) {
            return;
        }
    }
}

/// Render one job and hand the result to the collector.
fn run_job(queue: &Arc<ThumbQueue>, job: &ThumbJob, mode: &str) {
    // The collector writes the file; this thread only decodes and encodes, so a
    // slow write cannot hold a worker.
    let result = render(Path::new(&job.path));
    // The collector owns the write; a full channel would mean the writer is
    // gone, in which case there is nobody left to tell.
    let _ = queue.results.send(Outcome {
        job: job.clone(),
        visible: mode == "visible",
        result,
    });
    queue.finish(job);
}

/// The next pictures with no valid tile, newest first.
///
/// Returns the jobs, and whether the library still has any un-tiled picture at
/// all. The caller needs that distinction: a batch whose rows are all claimed
/// by other workers is not an empty library, and treating it as "done" stops
/// the fill for the rest of the session.
///
/// `exclude` is the set another worker is decoding, or has decoded but not yet
/// committed. It is applied **in SQL**, not filtered afterwards.
///
/// Measured on a 17k library: filtering after the fact wasted most of the fill.
/// The ordering is deterministic, so every worker pulled the same newest-first
/// window and then discarded the rows its peers held. 1,636 batches offered
/// 13,088 slots and only 1,922 were claimed — 85% wasted, and 1,128 of those
/// batches claimed one job out of eight. Growing the LIMIT cannot fix that,
/// because the excluded rows are always the head of the window.
///
/// The sort is plain `taken_at DESC` on purpose. It used to be
/// `taken_at IS NULL, taken_at DESC`, which is exactly the same order (SQLite
/// sorts NULLs last under DESC) but which stops SQLite from reading
/// `idx_pictures_taken`: measured on the same library, the expression form
/// scanned the whole table plus a temp B-tree at 35.4ms per batch, while the
/// plain form walks the index at 3.9ms.
fn backfill_batch(
    connection: &Connection,
    exclude: &HashSet<String>,
) -> Result<(Vec<ThumbJob>, bool), String> {
    // `NOT IN (?, ?, ...)` needs a statement built per call, because the list
    // length varies. The set is a few dozen paths at most.
    let filter = if exclude.is_empty() {
        String::new()
    } else {
        let names = vec!["?"; exclude.len()].join(", ");
        format!(" AND p.path NOT IN ({names})")
    };
    let sql = format!(
        "SELECT p.path, p.file_size, p.modified_at
         FROM pictures p
         LEFT JOIN picture_thumbs t ON t.path = p.path
                                   AND t.file_size = p.file_size
                                   AND t.modified_at = p.modified_at
         WHERE {UNSETTLED}{filter}
         ORDER BY p.taken_at DESC, p.path ASC
         LIMIT ?"
    );
    let mut statement = connection.prepare(&sql).map_err(|error| error.to_string())?;
    let mut bound: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(exclude.len() + 1);
    for path in exclude {
        bound.push(path);
    }
    let limit = BACKFILL_BATCH as i64;
    bound.push(&limit);
    let rows = statement
        .query_map(rusqlite::params_from_iter(bound), |row| {
            Ok(ThumbJob {
                path: row.get(0)?,
                size: row.get(1)?,
                modified: row.get(2)?,
            })
        })
        .map_err(|error| error.to_string())?;
    let mut jobs = Vec::new();
    for row in rows {
        jobs.push(row.map_err(|error| error.to_string())?);
    }

    // An empty batch after excluding peers is only exhaustion if nothing at all
    // is left. This costs one index probe and only runs on the rare empty case.
    let remaining = if jobs.is_empty() {
        connection
            .query_row(
                "SELECT 1 FROM pictures p
                 LEFT JOIN picture_thumbs t ON t.path = p.path
                                           AND t.file_size = p.file_size
                                           AND t.modified_at = p.modified_at
                 WHERE {UNSETTLED}
                 LIMIT 1",
                [],
                |_| Ok(()),
            )
            .is_ok()
    } else {
        true
    };
    Ok((jobs, remaining))
}

/// Batch finished tiles into one transaction and one event.
///
/// A hundred tiles becoming a hundred writes and a hundred re-renders of the
/// grid would be worse than the work itself, so the collector waits for a short
/// window and then commits everything it has.
fn collect(
    receiver: mpsc::Receiver<Outcome>,
    db_path: PathBuf,
    tile_dir: PathBuf,
    emit: impl Fn(Vec<ThumbHit>),
    queue: Weak<ThumbQueue>,
) {
    let mut connection = crate::db::open(&db_path).ok();
    // This thread commits thumbnail rows many times a minute, and a thumbnail
    // row is a cache entry that can be rebuilt, not user data.
    //
    // Measured with the default `synchronous=FULL`: each commit cost a fixed
    // ~470ms no matter how many rows it held (a 1-8 row commit took 514ms, a
    // 40+ row commit 242ms; correlation between rows and cost was -0.26). 180
    // commits held 84.7s of the 172s run — 49% of wall time — and because the
    // fsync stalls the same volume the workers read from, 89% of reads over
    // 100ms overlapped a commit while only 2% of reads under 15ms did.
    //
    // In WAL, `NORMAL` still checkpoints on close and on the usual thresholds,
    // and a crash can lose recent transactions but cannot corrupt the file.
    if let Some(open) = connection.as_mut() {
        let _ = open.pragma_update(None, "synchronous", "NORMAL");
    }
    let mut pending: Vec<Outcome> = Vec::new();
    loop {
        let first = match receiver.recv() {
            Ok(outcome) => outcome,
            Err(_) => break,
        };
        pending.push(first);
        // Keep the batch open until the workers go quiet, not for a fixed window
        // from the first arrival. Measured before this change: 704 tiles arrived
        // as 536 events, 414 of them single-tile, so the grid re-rendered 536
        // times to draw the same pictures. A hard cap keeps a continuous stream
        // from delaying a write forever.
        let opened = Instant::now();
        loop {
            match receiver.recv_timeout(COLLECT_WINDOW) {
                Ok(outcome) => {
                    let visible = outcome.visible;
                    pending.push(outcome);
                    // A visible tile is one the grid is waiting on. Stop
                    // gathering and flush, instead of letting it sit behind
                    // the backfill tiles already in this batch.
                    //
                    // Measured: a visible tile rendered in 44ms but reached
                    // the screen p50 667ms and p90 2740ms later, because the
                    // batch it landed in held 87 tiles at p50 and up to 339,
                    // and the collector stored every one before emitting.
                    if visible || opened.elapsed() >= COLLECT_WINDOW * 8 {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if connection.is_none() {
            // The database may have been busy when this thread started.
            connection = crate::db::open(&db_path).ok();
            if let Some(open) = connection.as_mut() {
                let _ = open.pragma_update(None, "synchronous", "NORMAL");
            }
        }
        // Visible tiles first, and on their own: store them, commit them and
        // emit them before the backfill tiles in the same batch are touched, so
        // the grid never waits on work nobody is looking at.
        let (visible, mut backfill): (Vec<Outcome>, Vec<Outcome>) =
            pending.drain(..).partition(|outcome| outcome.visible);
        flush_visible(&mut connection, &db_path, &tile_dir, visible, &emit, &queue);
        // Then the backfill tiles, in chunks, draining anything visible that
        // arrived in the meantime between chunks.
        //
        // Measured with the whole batch flushed in one go: a visible tile that
        // arrived while the collector was mid-flush waited for it to finish, so
        // its emit latency stayed at p90 2657ms even though the visible flush
        // itself took 1ms. Backfill batches hold 59 tiles at p50 (max 126) and
        // can take seconds, and nothing in them is being looked at.
        while !backfill.is_empty() {
            let take = backfill.len().min(BACKFILL_CHUNK);
            let chunk: Vec<Outcome> = backfill.drain(..take).collect();
            flush(&mut connection, &db_path, &tile_dir, chunk, &emit, &queue);
            // Anything visible that turned up during that flush jumps ahead.
            let mut urgent = Vec::new();
            while let Ok(outcome) = receiver.try_recv() {
                if outcome.visible {
                    urgent.push(outcome);
                } else {
                    backfill.push(outcome);
                }
            }
            flush_visible(&mut connection, &db_path, &tile_dir, urgent, &emit, &queue);
        }
    }
}

/// Store and announce visible tiles in small chunks.
///
/// Same reasoning as `BACKFILL_CHUNK`, applied to the urgent path: a burst of
/// visible tiles must not be stored as one batch, because the tiles at the end
/// of it wait for every store before them.
///
/// Measured with an unchunked urgent flush: a burst of 51 visible tiles was
/// stored in a single 2225ms batch, and the tiles at the end of it reached the
/// screen 2164ms after they had finished rendering.
fn flush_visible(
    connection: &mut Option<Connection>,
    db_path: &Path,
    tile_dir: &Path,
    mut visible: Vec<Outcome>,
    emit: &impl Fn(Vec<ThumbHit>),
    queue: &Weak<ThumbQueue>,
) {
    while !visible.is_empty() {
        let take = visible.len().min(VISIBLE_CHUNK);
        let chunk: Vec<Outcome> = visible.drain(..take).collect();
        flush(connection, db_path, tile_dir, chunk, emit, queue);
    }
}

/// Store, commit and announce one group of outcomes.
///
/// Split out so the collector can flush visible tiles ahead of backfill ones
/// without duplicating the store/commit/emit sequence.
fn flush(
    connection: &mut Option<Connection>,
    db_path: &Path,
    tile_dir: &Path,
    pending: Vec<Outcome>,
    emit: &impl Fn(Vec<ThumbHit>),
    queue: &Weak<ThumbQueue>,
) {
    if connection.is_none() {
        // The database may have been busy when this thread started.
        *connection = crate::db::open(db_path).ok();
        if let Some(open) = connection.as_mut() {
            let _ = open.pragma_update(None, "synchronous", "NORMAL");
        }
    }
    // Write the tile files here rather than in the worker threads.
    //
    // Measured: eight workers each writing their own tile produced 335 stores
    // over 100ms in an 8,754-render run and could block all eight threads at
    // once for seconds; store time was 30% of worker thread-time. One writer
    // recorded no write over 100ms in the same benchmark.
    let stored: Vec<Result<Tile, String>> = pending
        .iter()
        .map(|outcome| match &outcome.result {
            Ok(bytes) => {
                let name = tile_name(&outcome.job.path, outcome.job.size, outcome.job.modified);
                store_tile(tile_dir, &name, bytes).map(|file| Tile { file })
            }
            Err(error) => Err(error.clone()),
        })
        .collect();
    if let Some(open) = connection.as_mut() {
        if let Err(error) = write_batch(open, &stored, &pending) {
            log::warn!("could not store thumbnails: {error}");
            // A dropped connection is worth rebuilding once; a database error
            // is not worth retrying the same batch forever.
            *connection = crate::db::open(db_path).ok();
        }
    }
    emit(
        pending
            .iter()
            .zip(stored.iter())
            .map(|(outcome, tile)| ThumbHit {
                path: outcome.job.path.clone(),
                thumb: tile
                    .as_ref()
                    .ok()
                    .map(|tile| tile.file.to_string_lossy().to_string()),
                failed: tile.is_err(),
            })
            .collect(),
    );
    // The rows are committed, so these paths may be queued again. Clearing
    // this is what stops a picture being rendered a second time while its
    // first result was still sitting in this batch.
    if let Some(queue) = queue.upgrade() {
        let paths: Vec<String> = pending.iter().map(|outcome| outcome.job.path.clone()).collect();
        queue.written(&paths);
    }
}

fn write_batch(
    connection: &mut Connection,
    tiles: &[Result<Tile, String>],
    outcomes: &[Outcome],
) -> Result<(), String> {
    let transaction = connection
        .transaction()
        .map_err(|error| error.to_string())?;
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string();
    for (outcome, tile) in outcomes.iter().zip(tiles.iter()) {
        let (file, error) = match tile {
            Ok(tile) => (Some(tile.file.to_string_lossy().to_string()), None),
            Err(message) => (None, Some(message.clone())),
        };
        transaction
            .execute(
                "INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, error, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET
                     file_size = excluded.file_size,
                     modified_at = excluded.modified_at,
                     thumb_file = excluded.thumb_file,
                     error = excluded.error,
                     created_at = excluded.created_at",
                params![
                    outcome.job.path,
                    outcome.job.size,
                    outcome.job.modified,
                    file,
                    error,
                    now,
                ],
            )
            .map_err(|error| error.to_string())?;
    }
    transaction.commit().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vrccm-thumbs-{label}-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A PNG of one solid colour.
    fn solid_png(path: &Path, width: u32, height: u32, color: [u8; 3]) {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb(color));
        image.save(path).unwrap();
    }

    #[test]
    fn render_fits_the_box() {
        let dir = scratch_dir("render");
        let source = dir.join("shot.png");
        // 4:3 at 2000x1500, so the long edge has to come down to 480.
        solid_png(&source, 2000, 1500, [200, 40, 10]);

        let jpeg = render(&source).unwrap();
        let tile = image::load_from_memory(&jpeg).unwrap();
        assert_eq!(tile.width().max(tile.height()), TILE_EDGE);
        assert_eq!((tile.width(), tile.height()), (480, 360));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_does_not_upscale_a_small_picture() {
        let dir = scratch_dir("small");
        let source = dir.join("small.png");
        solid_png(&source, 120, 90, [10, 20, 30]);

        let jpeg = render(&source).unwrap();
        let tile = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((tile.width(), tile.height()), (120, 90));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiles_are_sharded_by_the_first_hash_bytes() {
        let name = tile_name("C:/Pictures/a.png", 10, 20);
        let path = tile_path(Path::new("C:/data/picture-thumbs"), &name);
        let shard = path.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(shard, name[..2]);
        assert_eq!(path.file_name().unwrap().to_string_lossy(), format!("{name}.jpg"));
        // A different stamp is a different tile, so a replaced file never
        // serves a stale image.
        assert_ne!(name, tile_name("C:/Pictures/a.png", 10, 21));
    }

    #[test]
    fn a_replaced_visible_list_drops_the_stale_jobs() {
        let mut shared = Shared {
            visible: VecDeque::new(),
            extras: VecDeque::new(),
            inflight: HashSet::new(),
            awaiting_write: HashSet::new(),
                backfill_buffer: VecDeque::new(),
                backfill_filling: false,
            backfill: false,
            backfill_workers: 0,
            max_backfill: 1,
            backfill_done: false,
            stop: false,
        };
        let job = |path: &str| ThumbJob {
            path: path.into(),
            size: 1,
            modified: 1,
        };
        shared.replace_visible(vec![job("a"), job("b"), job("a")]);
        assert_eq!(
            shared.visible.iter().map(|job| job.path.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert_eq!(shared.take().map(|job| job.path), Some("a".into()));

        // The grid scrolled; only the new viewport survives.
        shared.replace_visible(vec![job("c")]);
        assert_eq!(
            shared.visible.iter().map(|job| job.path.as_str()).collect::<Vec<_>>(),
            vec!["c"]
        );
        assert_eq!(shared.take().map(|job| job.path), Some("c".into()));
        assert_eq!(shared.take().map(|job| job.path), None);
    }

    /// A surface that is not the grid must add work, not cancel it: the grid
    /// does not re-ask without a scroll, so anything dropped here is a card
    /// stuck as a colour block.
    #[test]
    fn extras_do_not_replace_the_grid_viewport() {
        let mut shared = Shared {
            visible: VecDeque::new(),
            extras: VecDeque::new(),
            inflight: HashSet::new(),
            awaiting_write: HashSet::new(),
                backfill_buffer: VecDeque::new(),
                backfill_filling: false,
            backfill: false,
            backfill_workers: 0,
            max_backfill: 1,
            backfill_done: false,
            stop: false,
        };
        let job = |path: &str| ThumbJob {
            path: path.into(),
            size: 1,
            modified: 1,
        };
        shared.replace_visible(vec![job("grid1"), job("grid2")]);
        assert_eq!(shared.add_extras(vec![job("hero"), job("grid1")]), 1);

        // The grid is served first, then the extra, and nothing was cancelled.
        assert_eq!(shared.take().map(|job| job.path), Some("grid1".into()));
        assert_eq!(shared.take().map(|job| job.path), Some("grid2".into()));
        assert_eq!(shared.take().map(|job| job.path), Some("hero".into()));
        assert_eq!(shared.take().map(|job| job.path), None);

        // A later grid request leaves the other surfaces' work alone.
        assert_eq!(shared.add_extras(vec![job("hero2")]), 1);
        shared.replace_visible(vec![job("grid3")]);
        assert_eq!(shared.extras.len(), 1);
    }

    #[test]
    fn a_job_already_in_flight_is_not_queued_again() {
        let mut shared = Shared {
            visible: VecDeque::new(),
            extras: VecDeque::new(),
            inflight: HashSet::from(["a".to_string()]),
            awaiting_write: HashSet::new(),
                backfill_buffer: VecDeque::new(),
                backfill_filling: false,
            backfill: false,
            backfill_workers: 0,
            max_backfill: 1,
            backfill_done: false,
            stop: false,
        };
        shared.replace_visible(vec![ThumbJob {
            path: "a".into(),
            size: 1,
            modified: 1,
        }]);
        assert!(shared.visible.is_empty());
    }

    fn insert_picture(connection: &Connection, path: &str, size: i64, modified: i64) {
        connection
            .execute(
                "INSERT INTO pictures (
                    path, file_name, file_size, modified_at, taken_at, width, height,
                    world_id, world_name, author_id, author_name, instance_id, note,
                    players, search_text, indexed_at
                ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, NULL, '', '', '', '', '', '', '[]', '', '')",
                params![path, path, size, modified],
            )
            .unwrap();
    }

    fn insert_tile_row(connection: &Connection, path: &str, size: i64, modified: i64, file: Option<&str>) {
        connection
            .execute(
                "INSERT INTO picture_thumbs (path, file_size, modified_at, thumb_file, error, created_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, '')",
                params![path, size, modified, file],
            )
            .unwrap();
    }

    /// A tile row whose file exists, which is what `cached_hits` requires.
    fn live_tile(dir: &Path, connection: &Connection, picture: &str, name: &str) {
        let file = dir.join(format!("{name}.jpg"));
        std::fs::write(&file, b"tile").unwrap();
        insert_tile_row(connection, picture, 1, 1, Some(file.to_str().unwrap()));
    }

    #[test]
    fn a_size_or_mtime_mismatch_counts_as_a_miss() {
        let dir = scratch_dir("stamp");
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/a.png", 10, 100);
        insert_picture(&connection, "C:/b.png", 10, 200);
        let a = dir.join("a.jpg");
        std::fs::write(&a, b"tile").unwrap();
        insert_tile_row(&connection, "C:/a.png", 10, 100, Some(a.to_str().unwrap()));
        // Same path, but the file changed size since the tile was made.
        insert_tile_row(&connection, "C:/b.png", 11, 200, Some("C:/tiles/b.jpg"));

        let paths = vec!["C:/a.png".to_string(), "C:/b.png".to_string()];
        let hits = cached_hits(&connection, &paths).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "C:/a.png");

        let jobs = pending_jobs(&connection, &paths).unwrap();
        assert_eq!(
            jobs,
            vec![ThumbJob {
                path: "C:/b.png".into(),
                size: 10,
                modified: 200
            }]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A row that survived while its file was deleted must not keep claiming a
    /// tile: the grid would 404 forever and never re-render it.
    #[test]
    fn a_row_whose_tile_file_is_gone_becomes_a_miss() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/gone.png", 10, 100);
        insert_tile_row(&connection, "C:/gone.png", 10, 100, Some("C:/tiles/not-there.jpg"));

        let paths = vec!["C:/gone.png".to_string()];
        assert!(cached_hits(&connection, &paths).unwrap().is_empty());
        // The dead row is deleted, so the picture is queued again.
        assert_eq!(pending_jobs(&connection, &paths).unwrap().len(), 1);
    }

    #[test]
    fn a_row_with_no_file_and_no_error_is_still_work() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/broken.png", 10, 100);
        insert_tile_row(&connection, "C:/broken.png", 10, 100, None);

        let paths = vec!["C:/broken.png".to_string()];
        assert!(cached_hits(&connection, &paths).unwrap().is_empty());
        assert_eq!(pending_jobs(&connection, &paths).unwrap().len(), 1);
    }

    #[test]
    fn a_decode_failure_is_reported_and_not_retried() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/broken.png", 10, 100);
        record_load_failure(
            &connection,
            &ThumbJob {
                path: "C:/broken.png".into(),
                size: 10,
                modified: 100,
            },
            "The image format could not be determined",
        )
        .unwrap();

        let paths = vec!["C:/broken.png".to_string()];
        assert_eq!(
            cached_hits(&connection, &paths).unwrap(),
            vec![ThumbHit {
                path: "C:/broken.png".into(),
                thumb: None,
                failed: true,
            }]
        );
        assert!(pending_jobs(&connection, &paths).unwrap().is_empty());
    }

    #[test]
    fn hits_come_back_in_the_order_they_were_asked_for() {
        let dir = scratch_dir("order");
        let connection = crate::db::open_memory().unwrap();
        for name in ["a", "b", "c"] {
            let path = format!("C:/{name}.png");
            insert_picture(&connection, &path, 1, 1);
            live_tile(&dir, &connection, &path, name);
        }
        let paths = vec![
            "C:/c.png".to_string(),
            "C:/a.png".to_string(),
            "C:/b.png".to_string(),
        ];
        let hits = cached_hits(&connection, &paths).unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.path.as_str()).collect::<Vec<_>>(),
            vec!["C:/c.png", "C:/a.png", "C:/b.png"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_count_only_pictures_with_a_live_tile() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/a.png", 1, 1);
        insert_picture(&connection, "C:/b.png", 2, 2);
        insert_picture(&connection, "C:/c.png", 3, 3);
        insert_tile_row(&connection, "C:/a.png", 1, 1, Some("C:/tiles/a.jpg"));
        insert_tile_row(&connection, "C:/b.png", 2, 2, None);
        // A stale row for c must not count.
        insert_tile_row(&connection, "C:/c.png", 3, 99, Some("C:/tiles/c.jpg"));

        let stats = stats(&connection).unwrap();
        assert_eq!(stats, ThumbStats { total: 3, ready: 1 });
    }

    #[test]
    fn sweep_removes_rows_for_pictures_that_are_gone() {
        let dir = scratch_dir("sweep");
        let kept = dir.join("kept.jpg");
        let gone = dir.join("gone.jpg");
        std::fs::write(&kept, b"tile").unwrap();
        std::fs::write(&gone, b"tile").unwrap();
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/kept.png", 1, 1);
        insert_tile_row(&connection, "C:/kept.png", 1, 1, Some(kept.to_str().unwrap()));
        insert_tile_row(&connection, "C:/gone.png", 1, 1, Some(gone.to_str().unwrap()));

        assert_eq!(sweep(&connection, &dir).unwrap(), 1);
        let remaining: i64 = connection
            .query_row("SELECT COUNT(*) FROM picture_thumbs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 1);
        // The orphaned row's file went with it; the kept one is still there.
        assert!(!gone.exists());
        assert!(kept.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clearing the tile folder by hand leaves rows that claim a file that is no
    /// longer there. Startup has to drop them so the fill re-renders instead of
    /// serving dead paths forever.
    #[test]
    fn sweep_drops_rows_whose_tile_file_is_missing() {
        let dir = scratch_dir("sweep-missing");
        let tile = dir.join("present.jpg");
        std::fs::write(&tile, b"tile").unwrap();
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/a.png", 1, 1);
        insert_picture(&connection, "C:/b.png", 1, 1);
        insert_tile_row(&connection, "C:/a.png", 1, 1, Some(tile.to_str().unwrap()));
        insert_tile_row(
            &connection,
            "C:/b.png",
            1,
            1,
            Some(dir.join("deleted.jpg").to_str().unwrap()),
        );

        assert_eq!(sweep(&connection, &dir).unwrap(), 1);
        let remaining: i64 = connection
            .query_row("SELECT COUNT(*) FROM picture_thumbs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 1);
        assert!(tile.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// JPEGs that do not belong to these pictures do not keep their rows.
    #[test]
    fn sweep_drops_rows_even_when_unrelated_tiles_remain() {
        let dir = scratch_dir("sweep-unrelated");
        let connection = crate::db::open_memory().unwrap();
        let bucket = dir.join("aa");
        std::fs::create_dir_all(&bucket).unwrap();
        std::fs::write(bucket.join("unrelated.jpg"), b"tile").unwrap();
        insert_picture(&connection, "C:/a.png", 1, 1);
        insert_tile_row(
            &connection,
            "C:/a.png",
            1,
            1,
            Some(dir.join("missing.jpg").to_str().unwrap()),
        );

        assert_eq!(sweep(&connection, &dir).unwrap(), 1);
        let remaining: i64 = connection
            .query_row("SELECT COUNT(*) FROM picture_thumbs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
        assert!(bucket.join("unrelated.jpg").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A row pointing at a gone path is repaired when the hash-named tile is there.
    #[test]
    fn sweep_points_a_row_at_the_tile_that_should_be_there() {
        let dir = scratch_dir("sweep-repair");
        let connection = crate::db::open_memory().unwrap();
        let picture = "C:/a.png";
        insert_picture(&connection, picture, 1, 1);
        let expected = tile_path(&dir, &tile_name(picture, 1, 1));
        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        std::fs::write(&expected, b"tile").unwrap();
        insert_tile_row(
            &connection,
            picture,
            1,
            1,
            Some(dir.join("stale.jpg").to_str().unwrap()),
        );

        assert_eq!(sweep(&connection, &dir).unwrap(), 0);
        let thumb: String = connection
            .query_row(
                "SELECT thumb_file FROM picture_thumbs WHERE path = ?1",
                params![picture],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(Path::new(&thumb), expected.as_path());
        let paths = vec![picture.to_string()];
        assert!(pending_jobs(&connection, &paths).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A claim that could not be checked is no longer settled, so the fill retries it.
    #[test]
    fn a_released_thumb_claim_is_pending() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/a.png", 1, 1);
        insert_tile_row(&connection, "C:/a.png", 1, 1, Some("C:/tiles/a.jpg"));
        release_thumb_claim(&connection, "C:/a.png");

        let paths = vec!["C:/a.png".to_string()];
        assert_eq!(pending_jobs(&connection, &paths).unwrap().len(), 1);
        assert!(cached_hits(&connection, &paths).unwrap().is_empty());
    }

    /// An emptied tile folder is a real miss: the rows have to go so the fill runs again.
    #[test]
    fn sweep_drops_rows_when_the_tile_folder_was_cleared() {
        let dir = scratch_dir("sweep-cleared");
        let connection = crate::db::open_memory().unwrap();
        for index in 0..40 {
            let picture = format!("C:/{index}.png");
            insert_picture(&connection, &picture, 1, 1);
            let missing = dir.join(format!("{index:02x}")).join(format!("{index}.jpg"));
            insert_tile_row(&connection, &picture, 1, 1, Some(missing.to_str().unwrap()));
        }

        assert_eq!(sweep(&connection, &dir).unwrap(), 40);
        let remaining: i64 = connection
            .query_row("SELECT COUNT(*) FROM picture_thumbs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_deletes_the_row_and_reports_the_file() {
        let connection = crate::db::open_memory().unwrap();
        insert_picture(&connection, "C:/a.png", 1, 1);
        insert_tile_row(&connection, "C:/a.png", 1, 1, Some("C:/tiles/a.jpg"));

        let files = forget(&connection, &["C:/a.png".to_string()]).unwrap();
        assert_eq!(files, vec![PathBuf::from("C:/tiles/a.jpg")]);
        let remaining: i64 = connection
            .query_row("SELECT COUNT(*) FROM picture_thumbs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
    }

    /// Not run by default: it reads a real folder and reports timings.
    ///
    /// ```text
    /// $env:VRCCM_BENCH_PICTURES = 'D:\Pictures\VRChat'
    /// cargo test --lib thumbs::tests::benchmark_a_folder -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn benchmark_a_folder() {
        let Ok(folder) = std::env::var("VRCCM_BENCH_PICTURES") else {
            return;
        };
        let mut paths = Vec::new();
        collect_pictures(Path::new(&folder), &mut paths);
        let started = Instant::now();
        let mut failed = 0;
        let mut bytes = 0usize;
        for path in &paths {
            match render(path) {
                Ok(jpeg) => bytes += jpeg.len(),
                Err(_) => failed += 1,
            }
        }
        let elapsed = started.elapsed();
        let per_file = elapsed.as_secs_f64() * 1000.0 / paths.len().max(1) as f64;
        println!(
            "{} pictures, {} failed, {:.1} ms each, {:.1} KiB per tile",
            paths.len(),
            failed,
            per_file,
            bytes as f64 / 1024.0 / paths.len().max(1) as f64
        );
    }

    fn collect_pictures(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_pictures(&path, out);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
}
