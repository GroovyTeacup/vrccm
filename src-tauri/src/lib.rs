mod api;
mod commands;
mod db;
mod import;
mod logging;
mod pictures;
mod query;
mod settings;
mod tray;
mod watcher;
mod worlds;

#[cfg(feature = "vr")]
mod vr;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use tauri::Manager;

pub struct AppState {
    pub db: Mutex<rusqlite::Connection>,
    pub thumbs_dir: PathBuf,
    pub config_path: PathBuf,
    pub config: Mutex<settings::Config>,
    pub config_load_error: Mutex<Option<String>>,
    pub db_path: PathBuf,
    pub client: api::VrchatClient,
    pub import_cancel: AtomicBool,
    pub index_lock: tokio::sync::Mutex<()>,
    pub index_done: AtomicBool,
    pub presence: Mutex<Option<watcher::Presence>>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    let identifier = context.config().identifier.clone();
    logging::install_panic_hook();

    tauri::Builder::default()
        // Registered first: a second launch must hand off to this instance
        // before any other plugin initializes, so two watchers never share the
        // same SQLite file.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            let _ = tray::show(app);
        }))
        .plugin(logging::plugin(&identifier))
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            log::info!("VRCCM starting; data at {}", dir.display());
            let thumbs_dir = dir.join("thumbnails");
            std::fs::create_dir_all(&thumbs_dir)?;
            let db_path = dir.join("vrccm.db");
            let conn = db::open(&db_path)?;
            let config_path = dir.join("config.json");
            let (config, config_load_error) = match settings::load(&config_path) {
                Ok(config) => (config, None),
                Err(error) => {
                    log::warn!("config could not be read, using defaults: {error}");
                    (settings::Config::default(), Some(error))
                }
            };
            let client = api::VrchatClient::new()?;
            let scope = app.asset_protocol_scope();
            for folder in &config.picture_folders {
                if let Err(error) = scope.allow_directory(folder, true) {
                    log::warn!("could not allow picture folder {folder}: {error}");
                }
            }
            app.manage(AppState {
                db: Mutex::new(conn),
                thumbs_dir,
                config_path,
                config: Mutex::new(config),
                config_load_error: Mutex::new(config_load_error),
                db_path,
                client,
                import_cancel: AtomicBool::new(false),
                index_lock: tokio::sync::Mutex::new(()),
                index_done: AtomicBool::new(false),
                presence: Mutex::new(None),
            });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                if let Err(error) = commands::index_pictures_startup(&handle, &state).await {
                    log::error!("startup picture index failed: {error}");
                }
            });
            watcher::spawn(app.handle().clone());
            #[cfg(feature = "vr")]
            vr::openvr::spawn();
            if let Err(error) = tray::init(app.handle()) {
                log::error!("tray could not be initialised: {error}");
                return Err(error.into());
            }
            tray::follow_presence(app.handle());
            tray::build(app.handle())?;
            log::info!("VRCCM ready");
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing destroys the window instead of hiding it, so no webview
            // stays resident. The Rust process keeps the log watcher alive, and
            // the tray rebuilds the window when asked.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.destroy();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::worlds_search,
            commands::world_get,
            commands::world_thumbnail,
            commands::world_add,
            commands::worlds_import,
            commands::worlds_import_cancel,
            commands::world_refresh,
            commands::world_set_favorite,
            commands::world_delete,
            commands::world_set_tags,
            commands::tags_list,
            commands::tags_summary,
            commands::saved_filters_list,
            commands::saved_filters_save,
            commands::saved_filters_delete,
            commands::settings_get,
            commands::settings_set,
            commands::settings_test,
            commands::pictures_get,
            commands::world_pictures,
            commands::pictures_search,
            commands::pictures_months,
            commands::pictures_count,
            commands::pictures_reindex,
            commands::pictures_reindex_if_empty,
            commands::presence_get,
            commands::world_visits,
            commands::visits_recent,
            commands::vr_receipt_preview,
            commands::vr_overlay_status,
            commands::capabilities,
            commands::logs_open,
        ])
        .build(context)
        .expect("error while building VRCCM")
        .run(|app, event| {
            // Destroying the last window would normally end the process. The
            // tray owns the app's lifetime instead, so the log watcher keeps
            // running with no window and no webview.
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
            let _ = app;
        });
}
