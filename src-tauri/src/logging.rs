//! Application logging.
//!
//! Everything goes to `logs/vrccm.log` beside the database, so a bug report can
//! be answered with one file. `WARN` and above are also echoed to stderr, which
//! keeps `cargo tauri dev` useful without opening the file.
//!
//! This exists because a lot of the app's error paths are deliberately
//! best-effort — a failed tray update, a log line that will not parse, an
//! overlay that is not connected — and `let _ = ...` makes those invisible.
//! Anything that silently degrades should say so here.
//!
//! Levels in practice:
//!
//! - `error` — the user asked for something and it did not happen.
//! - `warn` — something degraded but the app carries on (the common case).
//! - `info` — lifecycle: startup, indexing finished, overlay connected.
//! - `debug` — per-request or per-file detail, off by default.

use std::path::Path;

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_log::{RotationStrategy, Target, TargetKind, TimezoneStrategy};

/// Where the log files live, relative to the app data directory.
pub fn log_dir(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("logs")
}

/// The app data directory, resolved without an `AppHandle`.
///
/// Needed because the logging plugin is registered on the builder, before
/// `setup` runs. Mirrors what Tauri's `app_data_dir()` returns on Windows:
/// `%APPDATA%\<identifier>`.
fn data_dir_for(identifier: &str) -> Result<std::path::PathBuf, String> {
    let base = std::env::var("APPDATA")
        .or_else(|_| std::env::var("XDG_DATA_HOME"))
        .map_err(|_| "Could not find the app data directory.".to_string())?;
    Ok(Path::new(&base).join(identifier))
}

/// Build the logging plugin.
///
/// The data directory is resolved here rather than in `setup` because the plugin
/// must be registered on the builder, before any of the app's own code runs — so
/// a failure during startup is still recorded.
pub fn plugin<R: Runtime>(identifier: &str) -> tauri::plugin::TauriPlugin<R> {
    let dir = data_dir_for(identifier)
        .map(|data| log_dir(&data))
        .unwrap_or_else(|_| std::path::PathBuf::from("logs"));

    tauri_plugin_log::Builder::new()
        .clear_targets()
        // stderr keeps `cargo tauri dev` useful; the file is the durable record.
        .target(Target::new(TargetKind::Stderr))
        .target(Target::new(TargetKind::Folder {
            path: dir,
            file_name: Some("vrccm".into()),
        }))
        // `Info` by default: enough to reconstruct what happened without
        // recording every request. The level is not user-configurable yet.
        .level(log::LevelFilter::Info)
        // Tauri and the plugins are chatty at Info and say nothing we act on.
        .level_for("tauri", log::LevelFilter::Warn)
        .level_for("tauri_plugin_log", log::LevelFilter::Warn)
        .level_for("reqwest", log::LevelFilter::Warn)
        .level_for("hyper", log::LevelFilter::Warn)
        .level_for("rustls", log::LevelFilter::Warn)
        .max_file_size(2 * 1024 * 1024)
        // Three files is about a week of normal use and a few MB on disk.
        .rotation_strategy(RotationStrategy::KeepSome(3))
        .timezone_strategy(TimezoneStrategy::UseLocal)
        .build()
}

/// Record a panic, then let the default hook run.
///
/// A panic in a background thread would otherwise leave no trace beyond stderr,
/// which a packaged app does not show.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        log::error!("panic in thread '{name}': {info}");
        previous(info);
    }));
}

/// Open the log directory in the OS file manager. Used by the UI so a user can
/// find the file without being told a path.
#[tauri::command]
pub fn open_log_dir<R: Runtime>(app: AppHandle<R>) -> Result<String, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map(|data| log_dir(&data))
        .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_sit_beside_the_database() {
        let dir = log_dir(Path::new(r"C:\Users\Tea\AppData\Roaming\app.vrccm.desktop"));
        assert_eq!(
            dir,
            Path::new(r"C:\Users\Tea\AppData\Roaming\app.vrccm.desktop\logs")
        );
    }
}
