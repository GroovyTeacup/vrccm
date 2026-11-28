mod api;
mod commands;
mod db;
mod import;
mod pictures;
mod query;
mod settings;
mod watcher;
mod worlds;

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
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let thumbs_dir = dir.join("thumbnails");
            std::fs::create_dir_all(&thumbs_dir)?;
            let db_path = dir.join("vrccm.db");
            let conn = db::open(&db_path)?;
            let config_path = dir.join("config.json");
            let (config, config_load_error) = match settings::load(&config_path) {
                Ok(config) => (config, None),
                Err(error) => (settings::Config::default(), Some(error)),
            };
            let client = api::VrchatClient::new()?;
            let scope = app.asset_protocol_scope();
            for folder in &config.picture_folders {
                let _ = scope.allow_directory(folder, true);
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
                let _ = commands::index_pictures_startup(&handle, &state).await;
            });
            watcher::spawn(app.handle().clone());
            Ok(())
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running VRCCM");
}
