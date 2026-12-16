use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::db;
use crate::pictures;
use crate::worlds;
use crate::AppState;

const POLL: Duration = Duration::from_secs(1);
const SHOT_DELAY: Duration = Duration::from_millis(750);
const SHOT_SETTLE: Duration = Duration::from_secs(12);
const SHOT_GIVE_UP: Duration = Duration::from_secs(120);
const RECENT_SHOT: i64 = 90;

/// How long a log can go unwritten before the session is presumed dead. VRChat
/// writes often enough that a real session never goes quiet this long; a log
/// this stale means the client was killed and will never print a leave line.
/// Generous on purpose, because closing early loses real time in the world.
const STALE_SESSION: Duration = Duration::from_secs(20 * 60);

/// `app_meta` key holding the visit in progress. Persisted rather than kept in
/// memory so a restart can still close the visit the log never closed.
const OPEN_VISIT_KEY: &str = "open_visit";
/// The account the VRChat client is signed in as, learned from its log.
pub const LOCAL_USER_ID_KEY: &str = "local_user_id";
pub const LOCAL_USER_NAME_KEY: &str = "local_user_name";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    pub world_id: String,
    pub world_name: String,
    pub location: String,
    pub in_library: bool,
}

/// The visit in progress, as carried between ticks and across restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenVisit {
    world_id: String,
    entered_at: String,
    /// The log the visit was seen in. A different newest log means that session
    /// ended, so the visit has to be closed where that file left off.
    file: String,
    /// The last stamp seen in that log. This is where the visit is closed when
    /// the session ends without a leave line, which is what a hard quit or a
    /// crash looks like.
    last_stamp: String,
}

#[derive(Clone)]
struct FileCursor {
    position: u64,
    pending_name: String,
    /// The last `Joining wrld_…` line, waiting for the confirmation that the
    /// instance was actually entered. A join request that never gets one was
    /// refused and must not become a visit.
    pending_join: Option<(String, String, String)>,
    /// Stamp of the last line read, used to close an abandoned visit.
    last_stamp: String,
}

struct Tick {
    files: HashMap<String, FileCursor>,
    presence: Option<Presence>,
    presence_changed: bool,
    visits_changed: bool,
    screenshots: Vec<PathBuf>,
}

struct PendingShot {
    logged: PathBuf,
    indexed: Option<PathBuf>,
    not_before: Instant,
    settle_until: Instant,
    give_up: Instant,
}

#[derive(Debug, PartialEq, Eq)]
enum LogEvent {
    /// A join request. Not a visit on its own: the instance can still refuse it
    /// (full, private, timed out) and the client drops back to the menu, which
    /// would otherwise be recorded as a visit that never happened.
    Joining {
        world_id: String,
        location: String,
        at: String,
    },
    /// The client is actually in the room now. This is the point a visit
    /// starts, and it is the confirmation the join request never was.
    EnteredRoom { world_name: String, at: String },
    /// Leaving the room, with the log's stamp so the visit can be timed.
    Left { at: String },
    Screenshot { path: String },
    /// The client logged in as this account. Printed once per session, and it
    /// carries both the name and the id, so the local user id is available
    /// without asking VRChat for it.
    SignedIn { user_id: String, display_name: String },
}

pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut files: HashMap<String, FileCursor> = HashMap::new();
        let mut caught_up = false;
        let mut pending: Vec<PendingShot> = Vec::new();
        loop {
            let app_for_tick = app.clone();
            let files_in = files.clone();
            let caught = caught_up;
            let joined = tauri::async_runtime::spawn_blocking(move || poll(&app_for_tick, files_in, caught)).await;
            if let Ok(Ok(tick)) = joined {
                files = tick.files;
                caught_up = true;
                if tick.presence_changed {
                    if let Err(error) = app.emit("presence", &tick.presence) {
                        log::warn!("could not emit presence: {error}");
                    }
                }
                if tick.visits_changed {
                    if let Err(error) = app.emit("world-visited", ()) {
                        log::warn!("could not emit world-visited: {error}");
                    }
                }
                let now = Instant::now();
                for path in tick.screenshots {
                    pending.push(PendingShot {
                        logged: path,
                        indexed: None,
                        not_before: now + SHOT_DELAY,
                        settle_until: now + SHOT_SETTLE,
                        give_up: now + SHOT_GIVE_UP,
                    });
                }
            }
            index_ready(&app, &mut pending).await;
            tokio::time::sleep(POLL).await;
        }
    });
}

fn poll(app: &AppHandle, mut files: HashMap<String, FileCursor>, caught_up: bool) -> Result<Tick, String> {
    let state = app.state::<AppState>();
    let logs = list_logs();
    let newest = logs.last().map(|path| path.to_string_lossy().to_string());
    if files.is_empty() {
        if let Ok(connection) = state.db.lock() {
            if let Ok(stored) = db::log_offsets(&connection) {
                for (path, position) in stored {
                    files.entry(path).or_insert(FileCursor {
                        position: position.max(0) as u64,
                        pending_name: String::new(),
                        pending_join: None,
                        last_stamp: String::new(),
                    });
                }
            }
        }
    }

    let previous = state.presence.lock().ok().and_then(|presence| presence.clone());
    let mut current = if caught_up { previous.clone() } else { None };
    let mut visits: Vec<(String, String, String, String)> = Vec::new();
    // (world_id, entered_at, closed_at). A leave line and a session's last
    // written line are both real evidence of when the visit ended.
    let mut leaves: Vec<(String, String, String)> = Vec::new();
    let mut screenshots = Vec::new();
    // Who the client is signed in as, when this tick saw the login line.
    let mut signed_in: Option<(String, String)> = None;
    // The login line is printed once, near the start of a session, so a log
    // already read past it would never surrender the account. On startup it is
    // looked for directly instead, which is what makes the launch URL's user id
    // available without a sign-in or a network round trip.
    if !caught_up {
        if let Some(path) = newest.as_deref() {
            let known = {
                let connection = state.db.lock().map_err(|_| "database lock".to_string())?;
                db::meta_get(&connection, LOCAL_USER_ID_KEY).ok().flatten()
            };
            if known.is_none() {
                signed_in = scan_login(Path::new(path));
            }
        }
    }
    // The visit in progress, restored from the database so a restart can still
    // close a visit whose leave line was never written.
    let mut open_visit = load_open_visit(&state);

    // A new log file means a new VRChat session. The previous session is over,
    // so its open visit is closed at the last line that session printed. This
    // is the case a hard quit leaves behind: no leave line, just a new file.
    if let Some(open) = open_visit.as_ref() {
        if newest.as_deref() != Some(open.file.as_str()) {
            // Prefer the file's real tail over the stamp remembered from the
            // last tick: if VRCCM was closed while VRChat kept running, the
            // remembered stamp is stale and would end the visit early.
            let closed_at = tail_stamp(Path::new(&open.file))
                .filter(|stamp| stamp.as_str() > open.last_stamp.as_str())
                .unwrap_or_else(|| open.last_stamp.clone());
            if !closed_at.is_empty() {
                // The session stopped writing while the visit was still open,
                // which means VRChat never left the world: the last line the
                // session printed is when it ended.
                leaves.push((
                    open.world_id.clone(),
                    open.entered_at.clone(),
                    closed_at,
                ));
            }
            open_visit = None;
            current = None;
        } else if log_is_stale(Path::new(&open.file), STALE_SESSION) {
            // Same log, but nothing has written to it for a long while, so
            // VRChat is not running: it was killed or crashed without leaving
            // a line. Nothing else will ever close this visit, so it is closed
            // at the last thing the session wrote, which is the last moment it
            // was known to be active.
            if let Some(closed_at) = tail_stamp(Path::new(&open.file)) {
                leaves.push((
                    open.world_id.clone(),
                    open.entered_at.clone(),
                    closed_at,
                ));
            }
            open_visit = None;
            current = None;
        }
    }

    for path in &logs {
        let key = path.to_string_lossy().to_string();
        let cursor = files.entry(key.clone()).or_insert(FileCursor {
            position: 0,
            pending_name: String::new(),
            pending_join: None,
            last_stamp: String::new(),
        });
        let length = match std::fs::metadata(path) {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                // A log can be deleted or rotated mid-session; not fatal.
                log::debug!("could not stat log {}: {error}", path.display());
                continue;
            }
        };
        if !caught_up && newest.as_ref() != Some(&key) {
            cursor.position = length;
            continue;
        }
        if cursor.position > length {
            cursor.position = 0;
            cursor.pending_name.clear();
        }
        let read_from = if !caught_up { 0 } else { cursor.position };
        let chunk = match read_from_offset(path, read_from) {
            Ok(read) => read,
            Err(error) => {
                log::warn!("could not read log {}: {error}", path.display());
                continue;
            }
        };
        let (bytes, lines) = complete_lines(&chunk);
        cursor.position = read_from + bytes as u64;
        for line in lines {
            let recent = is_recent(&line);
            // Only a line with a stamp of its own advances the log's clock; a
            // continuation line (a stack trace, a wrapped notification) has no
            // time of its own and would otherwise look like fresh output.
            if let Some(stamp) = log_stamp_opt(&line) {
                cursor.last_stamp = stamp;
            }
            match parse_line(&line, &mut cursor.pending_name) {
                Some(LogEvent::Joining {
                    world_id,
                    location,
                    at,
                }) => {
                    // Remembered, not counted. Only the confirmation line below
                    // turns it into a visit.
                    cursor.pending_join = Some((world_id, location, at));
                }
                Some(LogEvent::EnteredRoom { world_name, at }) => {
                    let Some((world_id, location, _joined_at)) = cursor.pending_join.take() else {
                        continue;
                    };
                    let world_name = if world_name.trim().is_empty() {
                        cursor.pending_name.clone()
                    } else {
                        world_name
                    };
                    // Entering somewhere new while a visit is still open means
                    // the log never printed a leave (a crash or a hard quit).
                    // The only bound is this join, and that gap includes time
                    // in the menu and loading screens, so the previous visit's
                    // length is genuinely unknown. It stays NULL rather than
                    // being filled with a number that over-counts, so the open
                    // visit is simply replaced below without recording a leave.
                    // The visit starts when the room was entered, not when the
                    // join was requested: the request can sit in a loading
                    // screen for a while, and that is not time in the world.
                    visits.push((world_id.clone(), world_name.clone(), location.clone(), at.clone()));
                    open_visit = Some(OpenVisit {
                        world_id: world_id.clone(),
                        entered_at: at.clone(),
                        file: key.clone(),
                        last_stamp: at.clone(),
                    });
                    current = Some(Presence {
                        world_id,
                        world_name,
                        location,
                        in_library: false,
                    });
                }
                Some(LogEvent::Left { at }) => {
                    cursor.pending_join = None;
                    if let Some(open) = open_visit.take() {
                        leaves.push((open.world_id, open.entered_at, at));
                    }
                    current = None;
                }
                Some(LogEvent::Screenshot { path }) if caught_up || recent => {
                    screenshots.push(PathBuf::from(path));
                }
                Some(LogEvent::SignedIn {
                    user_id,
                    display_name,
                }) => {
                    signed_in = Some((user_id, display_name));
                }
                _ => {}
            }
        }
        // Keep the open visit's closing point current as the log grows.
        if let Some(open) = open_visit.as_mut() {
            if open.file == key && !cursor.last_stamp.is_empty() {
                open.last_stamp = cursor.last_stamp.clone();
            }
        }
    }

    let connection = state.db.lock().map_err(|_| "The database lock was poisoned.".to_string())?;
    let mut visits_changed = false;
    for (id, name, location, at) in &visits {
        if db::note_visit(&connection, id, name, location, at)? {
            visits_changed = true;
        }
    }
    for (id, entered_at, left_at) in &leaves {
        // A clock change or a corrupted stamp can put the leave before the
        // join; a negative duration is worse than none, so it is skipped.
        if let Some(duration) = duration_between(entered_at, left_at) {
            db::note_leave(&connection, id, entered_at, duration)?;
        }
    }
    for (path, cursor) in &files {
        db::save_log_offset(&connection, path, cursor.position as i64)?;
    }
    db::meta_set(
        &connection,
        OPEN_VISIT_KEY,
        open_visit
            .as_ref()
            .and_then(|open| serde_json::to_string(open).ok())
            .as_deref(),
    )?;
    if let Some((user_id, display_name)) = &signed_in {
        // A misspelt login line is cheap to record and saves an /auth/user
        // round trip, which is what the launch URL needs the id for.
        db::meta_set(&connection, LOCAL_USER_ID_KEY, Some(user_id))?;
        db::meta_set(&connection, LOCAL_USER_NAME_KEY, Some(display_name))?;
    }
    if let Some(presence) = &mut current {
        presence.in_library = db::world_exists(&connection, &presence.world_id)?;
    }
    drop(connection);
    let presence_changed = current != previous;
    if presence_changed {
        if let Ok(mut slot) = state.presence.lock() {
            *slot = current.clone();
        }
    }
    Ok(Tick {
        files,
        presence: current,
        presence_changed,
        visits_changed,
        screenshots,
    })
}

async fn index_ready(app: &AppHandle, pending: &mut Vec<PendingShot>) {
    if pending.is_empty() {
        return;
    }
    let now = Instant::now();
    pending.retain(|shot| now < shot.give_up && (shot.indexed.is_none() || now < shot.settle_until));
    let ready: Vec<(PathBuf, Option<PathBuf>)> = pending
        .iter()
        .filter(|shot| shot.not_before <= now)
        .map(|shot| (shot.logged.clone(), shot.indexed.clone()))
        .collect();
    if ready.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    let Ok(guard) = state.index_lock.try_lock() else {
        let later = Instant::now() + SHOT_GIVE_UP;
        for shot in pending.iter_mut() {
            if shot.give_up < later {
                shot.give_up = later;
            }
        }
        return;
    };
    let app_for_index = app.clone();
    let ready_for_index = ready.clone();
    let indexed = tauri::async_runtime::spawn_blocking(move || {
        let state = app_for_index.state::<AppState>();
        let folders = state
            .config
            .lock()
            .map(|config| config.picture_folders.clone())
            .unwrap_or_default();
        let Ok(connection) = state.db.lock() else {
            return (
                ready_for_index.iter().map(|_| IndexOutcome::Later).collect(),
                Vec::new(),
                None,
            );
        };
        let outcomes: Vec<IndexOutcome> = ready_for_index
            .iter()
            .map(|(logged, previous)| {
                if !pictures::in_folders(logged, &folders) {
                    return IndexOutcome::Drop;
                }
                let Some(resolved) = pictures::resolve_screenshot_path(logged) else {
                    return IndexOutcome::Later;
                };
                let mut changed = false;
                if let Some(old) = previous {
                    if old != &resolved && !old.is_file() {
                        if pictures::remove_path(&connection, old).unwrap_or(false) {
                            changed = true;
                        }
                    }
                }
                match pictures::index_path(&connection, &resolved, &folders) {
                    Ok(updated) => IndexOutcome::Indexed {
                        path: resolved,
                        changed: changed || updated,
                    },
                    Err(_) => IndexOutcome::Later,
                }
            })
            .collect();
        // Worlds seen in a freshly indexed shot, for auto-add. Collected while
        // the connection is open, acted on after the locks are released.
        let mut shot_worlds: Vec<(String, String)> = Vec::new();
        // The newest shot that actually appeared, so the receipt can be shown
        // for it. Only one panel is ever on screen, so only the last one counts.
        #[allow(unused_variables, unused_assignments)]
        let mut shot_path: Option<String> = None;
        for outcome in &outcomes {
            let IndexOutcome::Indexed {
                path,
                changed: true,
            } = outcome
            else {
                continue;
            };
            shot_path = Some(path.to_string_lossy().to_string());
            let Ok(Some(detail)) = pictures::get(&connection, &path.to_string_lossy()) else {
                continue;
            };
            if detail.world_id.is_empty()
                || shot_worlds.iter().any(|(id, _)| id == &detail.world_id)
            {
                continue;
            }
            shot_worlds.push((detail.world_id.clone(), detail.world_name.clone()));
        }
        (outcomes, shot_worlds, shot_path)
    })
    .await;
    #[allow(unused_variables)]
    let Ok((outcomes, shot_worlds, shot_path)) = indexed else {
        drop(guard);
        return;
    };
    let mut changed = false;
    let now = Instant::now();
    for ((logged, _), outcome) in ready.iter().zip(outcomes) {
        match outcome {
            IndexOutcome::Indexed { path, changed: updated } => {
                if updated {
                    changed = true;
                }
                if let Some(item) = pending.iter_mut().find(|item| item.logged == *logged) {
                    if item.indexed.is_none() {
                        item.settle_until = now + SHOT_SETTLE;
                    }
                    item.indexed = Some(path);
                }
            }
            IndexOutcome::Drop => pending.retain(|item| item.logged != *logged),
            IndexOutcome::Later => {}
        }
    }
    pending.retain(|shot| now < shot.give_up && (shot.indexed.is_none() || now < shot.settle_until));
    if changed {
        if let Err(error) = app.emit("picture-added", ()) {
            log::warn!("could not emit picture-added: {error}");
        }
    }
    drop(guard);

    // The shot just indexed is the one the receipt should show. Only when a
    // headset is attached: with none, `publish` would render a 2.3 MB panel for
    // nobody, and the preview is still available from the desktop.
    //
    // This decodes a full-resolution PNG and composites it, which is far too
    // much work for the async runtime's worker, so it gets a blocking thread.
    if let Some(path) = shot_path {
        if crate::vr::openvr::status() == crate::vr::openvr::Status::Ready {
            let handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                crate::commands::vr_show_receipt(&handle, &path, true);
            });
        }
    }

    // The index lock is released; fetching a world can talk to the API, so it
    // runs off this tick instead of delaying the next poll.
    for (world_id, world_name) in shot_worlds {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            if crate::commands::auto_add_world(&handle, &world_id, &world_name).await {
                // The presence card says "not in the library" until this runs.
                let state = handle.state::<AppState>();
                let updated = {
                    let Ok(mut slot) = state.presence.lock() else {
                        return;
                    };
                    match slot.as_mut() {
                        Some(presence) if presence.world_id == world_id => {
                            presence.in_library = true;
                            Some(presence.clone())
                        }
                        _ => None,
                    }
                };
                if let Some(presence) = updated {
                    let _ = handle.emit("presence", &presence);
                }
                let _ = handle.emit("world-visited", ());
            }
        });
    }
}

enum IndexOutcome {
    Indexed { path: PathBuf, changed: bool },
    Drop,
    Later,
}

fn load_open_visit(state: &AppState) -> Option<OpenVisit> {
    let connection = state.db.lock().ok()?;
    let stored = db::meta_get(&connection, OPEN_VISIT_KEY).ok()??;
    serde_json::from_str(&stored).ok()
}

/// Stamp of the last line in a log, or None when it cannot be read.
///
/// Used to end a visit at the moment its session actually stopped, which is
/// more accurate than the stamp remembered from the last tick when VRCCM was
/// not running for the whole session.
fn tail_stamp(path: &Path) -> Option<String> {
    const TAIL: u64 = 16 * 1024;
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .rev()
        .find_map(|line| {
            let stamp = log_stamp_opt(line);
            stamp
        })
}

/// Whether a log has gone unwritten for long enough that its session is gone.
///
/// Uses the file's modification time rather than its last stamp so a clock
/// change cannot make a live session look stale.
fn log_is_stale(path: &Path, threshold: Duration) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    match std::time::SystemTime::now().duration_since(modified) {
        Ok(age) => age > threshold,
        // A modification time in the future means the clock moved; not stale.
        Err(_) => false,
    }
}

fn list_logs() -> Vec<PathBuf> {
    let mut dir = match std::env::var("USERPROFILE") {
        Ok(profile) if !profile.is_empty() => PathBuf::from(profile),
        _ => return Vec::new(),
    };
    dir.push("AppData");
    dir.push("LocalLow");
    dir.push("VRChat");
    dir.push("VRChat");
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = path.file_name()?.to_str()?;
                if name.starts_with("output_log_") && name.ends_with(".txt") {
                    let modified = entry.metadata().and_then(|metadata| metadata.modified()).ok()?;
                    Some((path, modified))
                } else {
                    None
                }
            })
            .collect(),
        Err(error) => {
            // Normal when VRChat is not installed: the watcher then just idles.
            log::debug!("no VRChat log directory at {}: {error}", dir.display());
            return Vec::new();
        }
    };
    files.sort_by_key(|(_, modified)| *modified);
    files.into_iter().map(|(path, _)| path).collect()
}

fn read_from_offset(path: &Path, offset: u64) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if offset >= length {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.take(length - offset).read_to_end(&mut buf)?;
    Ok(buf)
}

fn complete_lines(bytes: &[u8]) -> (usize, Vec<String>) {
    if bytes.is_empty() {
        return (0, Vec::new());
    }
    let end = if bytes.last() == Some(&b'\n') {
        bytes.len()
    } else {
        match bytes.iter().rposition(|byte| *byte == b'\n') {
            Some(index) => index + 1,
            None => return (0, Vec::new()),
        }
    };
    let text = String::from_utf8_lossy(&bytes[..end]);
    let lines = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.is_empty())
        .collect();
    (end, lines)
}

fn parse_line(line: &str, pending_name: &mut String) -> Option<LogEvent> {
    if let Some(name) = after(line, "] Entering Room: ") {
        *pending_name = name.trim().to_string();
        return None;
    }
    // Printed once the client is actually in the instance, which makes it the
    // real start of a visit. Checked before the join request below because its
    // text starts with the same word. A join that never reaches this line was
    // refused (full, private, timed out) and must not be recorded.
    if let Some(name) = after(line, "] Joining or Creating Room: ") {
        return Some(LogEvent::EnteredRoom {
            world_name: name.trim().to_string(),
            at: log_stamp(line),
        });
    }
    if let Some(rest) = after(line, "] Joining ") {
        if rest.starts_with("friend:") {
            return None;
        }
        let location = rest.replace('/', "");
        let world_id = worlds::parse_world_id(&location).ok()?;
        // Deliberately not a visit yet: the instance can still refuse the join.
        return Some(LogEvent::Joining {
            location,
            world_id,
            at: log_stamp(line),
        });
    }
    if line.contains("] OnLeftRoom") {
        pending_name.clear();
        return Some(LogEvent::Left {
            at: log_stamp(line),
        });
    }
    // A disconnect is a leave in every way that matters for timing: the client
    // is no longer in the instance, so counting past it would bill menu time
    // to the world. The log prints this instead of `OnLeftRoom` on a network
    // drop or a client-side disconnect.
    if line.contains("] OnDisconnected:") {
        pending_name.clear();
        return Some(LogEvent::Left {
            at: log_stamp(line),
        });
    }
    // VRChat quitting from inside a world prints no leave line, so without this
    // the visit stays open and the next session's join would close it hours
    // later. This is the exact moment the client went away.
    if line.contains("VRCApplication: HandleApplicationQuit") {
        pending_name.clear();
        return Some(LogEvent::Left {
            at: log_stamp(line),
        });
    }
    if let Some(path) = after(line, "] Took screenshot to: ") {
        let path = path.trim();
        if !path.is_empty() {
            return Some(LogEvent::Screenshot { path: path.to_string() });
        }
    }
    if let Some(rest) = after(line, "Preforming post login checks for ") {
        if let Some(signed_in) = parse_post_login(rest) {
            return Some(signed_in);
        }
    }
    None
}

/// `User (usr_00000000-0000-4000-8000-0000000000b7)` after the marker.
/// The name is user-chosen and may itself contain parentheses, so the id is
/// taken from the last `(` rather than the first. VRChat misspells "Performing"
/// in this line, and the misspelling is what is matched.
fn parse_post_login(rest: &str) -> Option<LogEvent> {
    let rest = rest.trim();
    let open = rest.rfind('(')?;
    let close = rest[open..].find(')')? + open;
    let user_id = rest[open + 1..close].trim();
    if !user_id.starts_with("usr_") {
        return None;
    }
    Some(LogEvent::SignedIn {
        user_id: user_id.to_string(),
        display_name: rest[..open].trim().to_string(),
    })
}

/// Read a whole log looking for the login line.
///
/// Used once at startup, because the watcher's own read positions may already
/// be past it. Stops at the first hit: VRChat prints the line once per session.
fn scan_login(path: &Path) -> Option<(String, String)> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        let Some(rest) = after(line, "Preforming post login checks for ") else {
            continue;
        };
        if let Some(LogEvent::SignedIn {
            user_id,
            display_name,
        }) = parse_post_login(rest)
        {
            return Some((user_id, display_name));
        }
    }
    None
}

fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    let index = line.rfind(marker)?;
    Some(&line[index + marker.len()..])
}

fn log_stamp(line: &str) -> String {
    line.get(..19)
        .and_then(|prefix| NaiveDateTime::parse_from_str(prefix, "%Y.%m.%d %H:%M:%S").ok())
        .map(|time| time.format("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// The line's own stamp, or None when it has none.
///
/// Separate from `log_stamp` because that one falls back to the current time,
/// which is right for "when did we see this event" but wrong for tracking the
/// last moment a log actually wrote something: a continuation line with no
/// stamp would otherwise be mistaken for fresh output.
fn log_stamp_opt(line: &str) -> Option<String> {
    line.get(..19)
        .and_then(|prefix| NaiveDateTime::parse_from_str(prefix, "%Y.%m.%d %H:%M:%S").ok())
        .map(|time| time.format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// Milliseconds between two local stamps, or None when they do not parse or
/// the second is not after the first.
///
/// Both stamps come from the same log, so they are already comparable as naive
/// local times; parsing them back avoids doing arithmetic on strings and keeps
/// a clock change from producing a negative duration.
fn duration_between(entered_at: &str, left_at: &str) -> Option<i64> {
    let parse = |value: &str| NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S").ok();
    let entered = parse(entered_at)?;
    let left = parse(left_at)?;
    let duration = left.signed_duration_since(entered).num_milliseconds();
    (duration > 0).then_some(duration)
}

fn is_recent(line: &str) -> bool {
    let Some(prefix) = line.get(..19) else {
        return false;
    };
    let Ok(time) = NaiveDateTime::parse_from_str(prefix, "%Y.%m.%d %H:%M:%S") else {
        return false;
    };
    let age = chrono::Local::now().naive_local().signed_duration_since(time);
    (-60..RECENT_SHOT).contains(&age.num_seconds())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joining_uses_the_room_name_and_world_id() {
        let mut name = String::new();
        parse_line(
            "2021.06.23 12:02:56 Log        -  [Behaviour] Entering Room: VRChat Home",
            &mut name,
        );
        assert_eq!(name, "VRChat Home");
        let event = parse_line(
            "2020.10.31 23:36:31 Log        -  [RoomManager] Joining wrld_00000000-0000-4000-8000-000000000004:67646~private(usr_00000000-0000-4000-8000-0000000000b7)~nonce(D9298A536FEEEDDBB61633661A4BDAA09717C5178DEF865C4C09372FE12E09A6)",
            &mut name,
        );
        assert_eq!(
            event,
            Some(LogEvent::Joining {
                world_id: "wrld_00000000-0000-4000-8000-000000000004".into(),
                location: "wrld_00000000-0000-4000-8000-000000000004:67646~private(usr_00000000-0000-4000-8000-0000000000b7)~nonce(D9298A536FEEEDDBB61633661A4BDAA09717C5178DEF865C4C09372FE12E09A6)".into(),
                at: "2020-10-31T23:36:31".into(),
            })
        );
    }

    #[test]
    fn obfuscated_class_names_still_match() {
        let mut name = String::new();
        parse_line(
            "2021.02.03 10:18:58 Log        -  [ǄǄǅ] Entering Room: Sample World",
            &mut name,
        );
        assert_eq!(name, "Sample World");
        assert!(parse_line(
            "2022.08.13 18:57:00 Log        -  [Behaviour] OnLeftRoom",
            &mut name,
        )
        .is_some_and(|event| event == LogEvent::Left { at: "2022-08-13T18:57:00".into() }));
        assert!(name.is_empty());
    }

    #[test]
    fn ignores_other_joining_lines() {
        let mut name = String::new();
        assert!(parse_line(
            "2020.10.31 23:36:31 Log        -  [Behaviour] Joining friend: usr_00000000-0000-4000-8000-0000000000b7",
            &mut name,
        )
        .is_none());
    }

    /// "Joining or Creating Room" is the confirmation the instance was entered,
    /// so it is the event that starts a visit. A join request that never gets
    /// one was refused.
    #[test]
    fn entering_the_room_confirms_the_join() {
        let mut name = String::new();
        parse_line(
            "2020.10.31 23:36:31 Log        -  [Behaviour] Entering Room: VRChat Home",
            &mut name,
        );
        let event = parse_line(
            "2020.10.31 23:36:35 Log        -  [Behaviour] Joining or Creating Room: VRChat Home",
            &mut name,
        );
        assert_eq!(
            event,
            Some(LogEvent::EnteredRoom {
                world_name: "VRChat Home".into(),
                at: "2020-10-31T23:36:35".into(),
            })
        );
    }

    /// The login line is the one place the log names the signed-in account, so
    /// it is what the launch URL takes its user id from.
    #[test]
    fn the_login_line_yields_the_signed_in_account() {
        let mut name = String::new();
        assert_eq!(
            parse_line(
                "2026.11.29 00:11:58 Debug      -  [Authentication - abc] Preforming post login checks for User (usr_00000000-0000-4000-8000-0000000000b7)",
                &mut name,
            ),
            Some(LogEvent::SignedIn {
                user_id: "usr_00000000-0000-4000-8000-0000000000b7".into(),
                display_name: "User".into(),
            })
        );
    }

    /// A display name may itself contain parentheses, so the id is taken from
    /// the last one rather than the first.
    #[test]
    fn a_display_name_with_parentheses_still_parses() {
        let mut name = String::new();
        assert_eq!(
            parse_line(
                "2026.11.29 00:11:58 Debug      -  [Authentication] Preforming post login checks for Tea (cat) (usr_00000000-0000-4000-8000-0000000000b7)",
                &mut name,
            ),
            Some(LogEvent::SignedIn {
                user_id: "usr_00000000-0000-4000-8000-0000000000b7".into(),
                display_name: "Tea (cat)".into(),
            })
        );
    }

    /// A disconnect ends the visit even though no leave line is printed.
    #[test]
    fn a_disconnect_counts_as_leaving() {
        let mut name = String::new();
        assert_eq!(
            parse_line(
                "2026.11.28 22:00:51 Debug      -  [Behaviour] OnDisconnected: DisconnectByClientLogic",
                &mut name,
            ),
            Some(LogEvent::Left {
                at: "2026-11-28T22:00:51".into()
            })
        );
    }

    /// Quitting VRChat from inside a world prints no leave line, so the quit
    /// marker has to close the visit or it stays open into the next session.
    #[test]
    fn quitting_the_app_counts_as_leaving() {
        let mut name = String::new();
        assert_eq!(
            parse_line(
                "2026.11.28 18:52:54 Debug      -  VRCApplication: HandleApplicationQuit at 16.24228",
                &mut name,
            ),
            Some(LogEvent::Left {
                at: "2026-11-28T18:52:54".into()
            })
        );
    }

    /// A line with no stamp of its own must not be mistaken for fresh output,
    /// which would end a visit at the wrong moment.
    #[test]
    fn only_a_stamped_line_advances_the_clock() {
        assert_eq!(
            log_stamp_opt("2026.11.28 22:10:42 Debug      -  something"),
            Some("2026-11-28T22:10:42".into())
        );
        assert_eq!(log_stamp_opt("  at Foo.OnDestroy () [0x00000]"), None);
    }

    /// The crash path closes a visit at the last stamped line, skipping any
    /// trailing lines that have no time of their own. A crash can leave a
    /// half-written stack trace at the end, and taking that line's "time"
    /// would be meaningless.
    #[test]
    fn the_tail_stamp_is_the_last_line_with_a_time() {
        let path = std::env::temp_dir().join("vrccm-tail-stamp-test.txt");
        std::fs::write(
            &path,
            "2026.11.28 22:00:00 Debug      -  [Behaviour] Entering Room: A\n\
             2026.11.28 22:10:42 Debug      -  still alive\n\
             NullReferenceException\n\
               at Foo.OnDestroy () [0x00000] in <0000>\n",
        )
        .unwrap();
        assert_eq!(tail_stamp(&path), Some("2026-11-28T22:10:42".into()));
        let _ = std::fs::remove_file(&path);
    }

    /// A log that stopped being written a while ago is a dead session; one
    /// still being appended to is not.
    #[test]
    fn staleness_follows_the_files_own_mtime() {
        let path = std::env::temp_dir().join("vrccm-stale-test.txt");
        std::fs::write(&path, "2026.11.28 22:00:00 Debug      -  alive\n").unwrap();
        assert!(
            !log_is_stale(&path, Duration::from_secs(20 * 60)),
            "a freshly written log is not stale"
        );
        let _ = std::fs::remove_file(&path);
        assert!(
            !log_is_stale(&path, Duration::from_secs(20 * 60)),
            "a missing log must not be reported as stale"
        );
    }

    #[test]
    fn screenshot_keeps_the_path() {
        let mut name = String::new();
        let event = parse_line(
            r"2023.02.08 12:31:35 Log        -  [VRC Camera] Took screenshot to: C:\Users\Tea\Pictures\VRChat\2023-02\VRChat_2023-02-08_12-31-35.104_1920x1080.png",
            &mut name,
        );
        assert_eq!(
            event,
            Some(LogEvent::Screenshot {
                path: r"C:\Users\Tea\Pictures\VRChat\2023-02\VRChat_2023-02-08_12-31-35.104_1920x1080.png".into(),
            })
        );
    }

    #[test]
    fn partial_trailing_line_is_kept_for_the_next_read() {
        let (size, lines) = complete_lines(b"2024.01.01 00:00:00 Log        -  [Behaviour] OnLeftRoom\n2024.01.01 00:00:01 Log");
        assert_eq!(lines.len(), 1);
        assert!(size < b"2024.01.01 00:00:00 Log        -  [Behaviour] OnLeftRoom\n2024.01.01 00:00:01 Log".len());
    }
}
