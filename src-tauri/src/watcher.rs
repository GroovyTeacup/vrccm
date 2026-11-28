use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;
use serde::Serialize;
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

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    pub world_id: String,
    pub world_name: String,
    pub location: String,
    pub in_library: bool,
}

#[derive(Clone)]
struct FileCursor {
    position: u64,
    pending_name: String,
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
    Joined {
        world_id: String,
        world_name: String,
        location: String,
        at: String,
    },
    Left,
    Screenshot { path: String },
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
                    });
                }
            }
        }
    }

    let previous = state.presence.lock().ok().and_then(|presence| presence.clone());
    let mut current = if caught_up { previous.clone() } else { None };
    let mut visits: Vec<(String, String, String, String)> = Vec::new();
    let mut screenshots = Vec::new();

    for path in &logs {
        let key = path.to_string_lossy().to_string();
        let cursor = files.entry(key.clone()).or_insert(FileCursor {
            position: 0,
            pending_name: String::new(),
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
            match parse_line(&line, &mut cursor.pending_name) {
                Some(LogEvent::Joined {
                    world_id,
                    world_name,
                    location,
                    at,
                }) => {
                    visits.push((world_id.clone(), world_name.clone(), location.clone(), at));
                    current = Some(Presence {
                        world_id,
                        world_name,
                        location,
                        in_library: false,
                    });
                }
                Some(LogEvent::Left) => current = None,
                Some(LogEvent::Screenshot { path }) if caught_up || recent => {
                    screenshots.push(PathBuf::from(path));
                }
                _ => {}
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
    for (path, cursor) in &files {
        db::save_log_offset(&connection, path, cursor.position as i64)?;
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
    #[cfg(feature = "vr")]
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
    if let Some(rest) = after(line, "] Joining ") {
        if rest.starts_with("or Creating Room:") || rest.starts_with("friend:") {
            return None;
        }
        let location = rest.replace('/', "");
        let world_id = worlds::parse_world_id(&location).ok()?;
        return Some(LogEvent::Joined {
            world_name: pending_name.clone(),
            location,
            world_id,
            at: log_stamp(line),
        });
    }
    if line.contains("] OnLeftRoom") {
        pending_name.clear();
        return Some(LogEvent::Left);
    }
    if let Some(path) = after(line, "] Took screenshot to: ") {
        let path = path.trim();
        if !path.is_empty() {
            return Some(LogEvent::Screenshot { path: path.to_string() });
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
            Some(LogEvent::Joined {
                world_id: "wrld_00000000-0000-4000-8000-000000000004".into(),
                world_name: "VRChat Home".into(),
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
        .is_some_and(|event| event == LogEvent::Left));
        assert!(name.is_empty());
    }

    #[test]
    fn ignores_other_joining_lines() {
        let mut name = String::new();
        assert!(parse_line(
            "2020.10.31 23:36:31 Log        -  [RoomManager] Joining or Creating Room: VRChat Home",
            &mut name,
        )
        .is_none());
        assert!(parse_line(
            "2020.10.31 23:36:31 Log        -  [Behaviour] Joining friend: usr_00000000-0000-4000-8000-0000000000b7",
            &mut name,
        )
        .is_none());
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
