use std::sync::atomic::Ordering;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::api::{self, Cookies};
use crate::db::{self, SearchQuery, WorldDto};
use crate::logging;
use crate::pictures;
use crate::settings::{self, Config, TagMap};
use crate::vrcx;
use crate::worlds::{self, MappedWorld};
use crate::{Account, AppState};

#[cfg(feature = "vr")]
use crate::vr;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddOutcome {
    pub world: WorldDto,
    pub ok: bool,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub ok: bool,
    pub code: String,
    pub message: String,
    pub name: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdate {
    pub auth_cookie: String,
    pub two_factor_cookie: String,
    #[serde(default)]
    pub tag_maps: Vec<TagMap>,
    #[serde(default)]
    pub picture_folders: Vec<String>,
    #[serde(default)]
    pub auto_add_worlds: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    pub auth_cookie: String,
    pub two_factor_cookie: String,
    pub tag_maps: Vec<TagMap>,
    pub picture_folders: Vec<String>,
    pub auto_add_worlds: bool,
    pub load_error: Option<String>,
}

fn lock_db(state: &AppState) -> Result<std::sync::MutexGuard<'_, rusqlite::Connection>, String> {
    state
        .db
        .lock()
        .map_err(|_| "The database lock was poisoned.".to_string())
}

fn lock_config(state: &AppState) -> Result<std::sync::MutexGuard<'_, Config>, String> {
    state
        .config
        .lock()
        .map_err(|_| "The settings lock was poisoned.".to_string())
}

fn cookies_from(config: &Config) -> Cookies {
    Cookies {
        auth: config.auth_cookie.clone(),
        two_factor: config.two_factor_cookie.clone(),
    }
}

fn missing_cookie_message() -> String {
    "Sign in to VRChat in Settings first.".into()
}

#[tauri::command]
pub fn worlds_search(state: State<AppState>, query: SearchQuery) -> Result<Vec<WorldDto>, String> {
    let connection = lock_db(&state)?;
    db::search(&connection, &query)
}

const VRCHAT_PAGE: usize = 20;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VrchatWorldHit {
    pub id: String,
    pub name: String,
    pub author_id: String,
    pub author_name: String,
    pub favorites: Option<i64>,
    pub visits: Option<i64>,
    /// Shown directly by the webview. Search results are not saved as files.
    pub thumbnail_url: String,
    pub description: String,
    pub capacity: Option<i64>,
    pub publication_date: Option<String>,
    pub platforms: Vec<String>,
    pub author_tags: Vec<String>,
    pub in_library: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VrchatSearchPage {
    pub hits: Vec<VrchatWorldHit>,
    pub offset: u32,
    pub has_more: bool,
}

fn empty_vrchat_page(offset: u32) -> VrchatSearchPage {
    VrchatSearchPage {
        hits: Vec::new(),
        offset,
        has_more: false,
    }
}

/// Public worlds matching a name. The webview loads each thumbnail from its URL.
#[tauri::command]
pub async fn worlds_vrchat_search(
    state: State<'_, AppState>,
    query: String,
    offset: u32,
) -> Result<VrchatSearchPage, String> {
    let query = query.trim().to_string();
    if query.chars().count() < 2 {
        return Ok(empty_vrchat_page(offset));
    }
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    if cookies.auth.is_empty() {
        return Err(missing_cookie_message());
    }
    let body = state
        .client
        .search_worlds(&query, offset, (VRCHAT_PAGE as u32) + 1, &cookies)
        .await
        .map_err(|error| error.message())?;
    let page = worlds::parse_world_search(&body, VRCHAT_PAGE)?;
    let present = {
        let connection = lock_db(&state)?;
        let ids: Vec<String> = page.hits.iter().map(|hit| hit.id.clone()).collect();
        db::worlds_present(&connection, &ids)?
    };
    let hits = page
        .hits
        .into_iter()
        .zip(present)
        .map(|(hit, in_library)| VrchatWorldHit {
            id: hit.id,
            name: hit.name,
            author_id: hit.author_id,
            author_name: hit.author_name,
            favorites: hit.favorites,
            visits: hit.visits,
            thumbnail_url: hit.thumbnail_url,
            description: hit.description,
            capacity: hit.capacity,
            publication_date: hit.publication_date,
            platforms: hit.platforms,
            author_tags: hit.author_tags,
            in_library,
        })
        .collect();
    Ok(VrchatSearchPage {
        hits,
        offset,
        has_more: page.has_more,
    })
}

/// The full public world, not written into the library.
#[tauri::command]
pub async fn world_preview(state: State<'_, AppState>, id: String) -> Result<WorldDto, String> {
    let id = worlds::parse_world_id(&id)?;
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    let world = state
        .client
        .fetch_world(&id, &cookies)
        .await
        .map_err(|error| error.message())?;
    let thumbnail = if !world.thumbnail_image_url.is_empty() {
        world.thumbnail_image_url.clone()
    } else {
        world.image_url.clone()
    };
    Ok(WorldDto {
        id: world.id,
        name: world.name,
        description: world.description,
        author_id: world.author_id,
        author_name: world.author_name,
        capacity: world.capacity,
        recommended_capacity: world.recommended_capacity,
        release_status: world.release_status,
        image_url: world.image_url,
        thumbnail_image_url: thumbnail,
        thumbnail_path: None,
        created_at: world.created_at,
        updated_at: world.updated_at,
        publication_date: world.publication_date,
        labs_publication_date: world.labs_publication_date,
        visits: world.visits,
        api_favorite_count: world.api_favorite_count,
        preview_youtube_id: world.preview_youtube_id,
        platforms: world.platforms,
        added_at: String::new(),
        last_refreshed_at: None,
        favorited: false,
        fetch_error: None,
        last_visited_at: None,
        note: String::new(),
        visit_count: 0,
        user_tags: Vec::new(),
        api_tags: world.api_tags,
    })
}

#[tauri::command]
pub fn world_get(state: State<AppState>, id: String) -> Result<WorldDto, String> {
    let connection = lock_db(&state)?;
    db::load_world(&connection, &id)?.ok_or_else(|| "That world is not in the library.".to_string())
}

#[tauri::command]
pub async fn world_thumbnail(state: State<'_, AppState>, id: String) -> Result<Option<String>, String> {
    let id = worlds::parse_world_id(&id)?;
    if let Some(cached) = cached_world_thumb(&state.thumbs_dir, &id) {
        return Ok(Some(cached));
    }
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    let world = match state.client.fetch_world(&id, &cookies).await {
        Ok(world) => world,
        Err(_) => return Ok(None),
    };
    let url = if !world.thumbnail_image_url.is_empty() {
        world.thumbnail_image_url.as_str()
    } else if !world.image_url.is_empty() {
        world.image_url.as_str()
    } else {
        return Ok(None);
    };
    match state
        .client
        .download_thumbnail(url, &state.thumbs_dir, &id, &cookies)
        .await
    {
        Ok(path) => Ok(Some(path.to_string_lossy().to_string())),
        Err(_) => Ok(None),
    }
}

fn cached_world_thumb(dir: &std::path::Path, id: &str) -> Option<String> {
    for extension in ["jpg", "png", "webp", "bin"] {
        let path = dir.join(format!("{id}.{extension}"));
        if path.is_file() {
            return Some(path.to_string_lossy().to_string());
        }
    }
    None
}

#[tauri::command]
pub async fn world_add(state: State<'_, AppState>, input: String) -> Result<AddOutcome, String> {
    let id = worlds::parse_world_id(&input)?;
    let exists = {
        let connection = lock_db(&state)?;
        db::world_exists(&connection, &id)?
    };
    if exists {
        return refresh_existing(&state, &id).await;
    }

    let (cookies, tag_maps) = {
        let config = lock_config(&state)?;
        (cookies_from(&config), config.tag_maps.clone())
    };
    // No cookie is required: VRChat serves public worlds anonymously. A cookie
    // only adds the fields an anonymous response zeroes out.
    let (world, thumbnail) = fetch_world_and_thumb(&state, &id, &cookies)
        .await
        .map_err(|error| error.message())?;
    store_fetched(&state, &id, &world, thumbnail.as_deref(), &tag_maps)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    pub input: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub added: u32,
    pub updated: u32,
    pub duplicates: u32,
    pub cancelled: bool,
    pub failed: Vec<ImportFailure>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportProgress {
    index: u32,
    total: u32,
    added: u32,
    updated: u32,
    id: String,
    name: String,
    code: String,
    ok: bool,
    message: String,
}

#[tauri::command]
pub async fn worlds_import(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
    tags: Vec<String>,
) -> Result<ImportReport, String> {
    let parsed = crate::import::parse_import(&text);
    if parsed.ids.is_empty() {
        return Err(if parsed.rejected.is_empty() {
            "Paste world ids, links, or a VRCX export.".into()
        } else {
            format!("No world ids found. {}", parsed.rejected[0])
        });
    }
    let (cookies, tag_maps) = {
        let config = lock_config(&state)?;
        (cookies_from(&config), config.tag_maps.clone())
    };
    let import_tags = tags
        .into_iter()
        .map(|tag| tag.trim().to_string())
        .filter(|tag| !tag.is_empty())
        .collect::<Vec<_>>();
    state.import_cancel.store(false, Ordering::Relaxed);
    let total = parsed.ids.len() as u32;
    let mut added = 0u32;
    let mut updated = 0u32;
    let mut cancelled = false;
    let mut failed: Vec<ImportFailure> = parsed
        .rejected
        .into_iter()
        .map(|line| ImportFailure {
            input: line,
            message: "Could not read a world id from that line.".into(),
        })
        .collect();

    for line in &failed {
        emit_import(
            &app,
            ImportProgress {
                index: 0,
                total,
                added,
                updated,
                id: line.input.clone(),
                name: String::new(),
                code: "failed".into(),
                ok: false,
                message: line.message.clone(),
            },
        );
    }

    for (offset, id) in parsed.ids.iter().enumerate() {
        if state.import_cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let cached = {
            let connection = lock_db(&state)?;
            db::load_world(&connection, id)?
        };
        let fresh = cached.as_ref().is_some_and(|world| {
            world.fetch_error.is_none() && world.last_refreshed_at.is_some()
        });
        let existed = cached.is_some();
        let known_name = cached
            .as_ref()
            .map(|world| world.name.clone())
            .unwrap_or_default();
        if !fresh {
            emit_import(
                &app,
                ImportProgress {
                    index: offset as u32 + 1,
                    total,
                    added,
                    updated,
                    id: id.clone(),
                    name: known_name,
                    code: "working".into(),
                    ok: true,
                    message: String::new(),
                },
            );
        }
        let outcome = if let Some(world) = cached.filter(|_| fresh) {
            Ok(AddOutcome {
                world,
                ok: true,
                code: "cached".into(),
                message: String::new(),
            })
        } else if existed {
            refresh_existing(&state, id).await
        } else {
            match fetch_world_and_thumb(&state, id, &cookies).await {
                Ok((world, thumbnail)) => {
                    store_fetched(&state, id, &world, thumbnail.as_deref(), &tag_maps)
                }
                Err(error) => Err(error.message()),
            }
        };
        let (ok, message, name, code) = match outcome {
            Ok(mut outcome) if outcome.ok => {
                let name = outcome.world.name.clone();
                if let Err(message) = attach_import_tags(&state, &mut outcome.world, &import_tags) {
                    let message = format!("Saved, but the tags were not applied. {message}");
                    failed.push(ImportFailure {
                        input: id.clone(),
                        message: message.clone(),
                    });
                    (false, message, name, "failed")
                } else if outcome.code == "cached" {
                    updated += 1;
                    (true, String::new(), name, "cached")
                } else if existed {
                    updated += 1;
                    (true, String::new(), name, "updated")
                } else {
                    added += 1;
                    (true, String::new(), name, "added")
                }
            }
            Ok(outcome) => {
                failed.push(ImportFailure {
                    input: id.clone(),
                    message: outcome.message.clone(),
                });
                (false, outcome.message, outcome.world.name, "failed")
            }
            Err(message) => {
                failed.push(ImportFailure {
                    input: id.clone(),
                    message: message.clone(),
                });
                (false, message, String::new(), "failed")
            }
        };
        emit_import(
            &app,
            ImportProgress {
                index: offset as u32 + 1,
                total,
                added,
                updated,
                id: id.clone(),
                name,
                code: code.into(),
                ok,
                message,
            },
        );
    }

    state.import_cancel.store(false, Ordering::Relaxed);
    Ok(ImportReport {
        added,
        updated,
        duplicates: parsed.duplicates,
        cancelled,
        failed,
    })
}

fn emit_import(app: &AppHandle, progress: ImportProgress) {
    let _ = app.emit("worlds-import", progress);
}

#[tauri::command]
pub fn worlds_import_cancel(state: State<'_, AppState>) {
    state.import_cancel.store(true, Ordering::Relaxed);
}

fn attach_import_tags(
    state: &State<'_, AppState>,
    world: &mut WorldDto,
    tags: &[String],
) -> Result<(), String> {
    if tags.is_empty() {
        return Ok(());
    }
    let connection = lock_db(state)?;
    let mut next = world.user_tags.clone();
    next.extend(tags.iter().cloned());
    db::set_user_tags(&connection, &world.id, &next)?;
    *world = db::load_world(&connection, &world.id)?
        .ok_or_else(|| "Saved world is missing from the library.".to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn world_refresh(state: State<'_, AppState>, id: String) -> Result<AddOutcome, String> {
    let id = worlds::parse_world_id(&id)?;
    {
        let connection = lock_db(&state)?;
        if !db::world_exists(&connection, &id)? {
            return Err("That world is not in the library.".into());
        }
    }
    refresh_existing(&state, &id).await
}

#[tauri::command]
pub fn world_set_favorite(
    state: State<AppState>,
    id: String,
    favorited: bool,
) -> Result<WorldDto, String> {
    let connection = lock_db(&state)?;
    db::set_favorite(&connection, &id, favorited)?;
    db::load_world(&connection, &id)?.ok_or_else(|| "That world is not in the library.".to_string())
}

#[tauri::command]
pub fn world_delete(state: State<AppState>, id: String) -> Result<(), String> {
    let thumbs = state.thumbs_dir.clone();
    {
        let connection = lock_db(&state)?;
        db::delete_world(&connection, &id)?;
    }
    for extension in ["jpg", "png", "webp", "bin"] {
        let _ = std::fs::remove_file(thumbs.join(format!("{id}.{extension}")));
    }
    Ok(())
}

#[tauri::command]
pub fn world_set_tags(
    state: State<AppState>,
    id: String,
    tags: Vec<String>,
) -> Result<WorldDto, String> {
    let connection = lock_db(&state)?;
    if !db::world_exists(&connection, &id)? {
        return Err("That world is not in the library.".into());
    }
    db::set_user_tags(&connection, &id, &tags)?;
    db::load_world(&connection, &id)?.ok_or_else(|| "That world is not in the library.".to_string())
}

/// Save a local note on a world. Never sent to VRChat; a refresh cannot clear
/// it because `save_mapped` does not write the column.
#[tauri::command]
pub fn world_set_note(state: State<AppState>, id: String, note: String) -> Result<WorldDto, String> {
    let connection = lock_db(&state)?;
    if !db::world_exists(&connection, &id)? {
        return Err("That world is not in the library.".into());
    }
    db::set_note(&connection, &id, &note)?;
    db::load_world(&connection, &id)?.ok_or_else(|| "That world is not in the library.".to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshFailure {
    pub id: String,
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshReport {
    pub refreshed: u32,
    pub failed: Vec<RefreshFailure>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RefreshProgress {
    index: u32,
    total: u32,
    id: String,
    name: String,
    ok: bool,
    message: String,
}

/// Add and remove tags across a selection in one transaction.
#[tauri::command]
pub fn worlds_set_tags(
    state: State<AppState>,
    ids: Vec<String>,
    add: Vec<String>,
    remove: Vec<String>,
) -> Result<usize, String> {
    let connection = lock_db(&state)?;
    db::set_user_tags_many(&connection, &ids, &add, &remove)
}

/// Remove many worlds in one transaction, then their thumbnail files.
#[tauri::command]
pub fn worlds_delete(state: State<AppState>, ids: Vec<String>) -> Result<usize, String> {
    let thumbs = state.thumbs_dir.clone();
    let deleted = {
        let connection = lock_db(&state)?;
        db::delete_worlds(&connection, &ids)?
    };
    for id in &ids {
        for extension in ["jpg", "png", "webp", "bin"] {
            let _ = std::fs::remove_file(thumbs.join(format!("{id}.{extension}")));
        }
    }
    Ok(deleted)
}

/// Refresh many worlds from the VRChat API, continuing past individual failures.
///
/// No credentials are required: public worlds are readable anonymously. Each
/// world reports its own failure rather than aborting the whole batch.
#[tauri::command]
pub async fn worlds_refresh(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<RefreshReport, String> {
    let (cookies, tag_maps) = {
        let config = lock_config(&state)?;
        (cookies_from(&config), config.tag_maps.clone())
    };

    let total = ids.len() as u32;
    let mut refreshed = 0u32;
    let mut failed: Vec<RefreshFailure> = Vec::new();

    for (offset, id) in ids.iter().enumerate() {
        let name = {
            let connection = lock_db(&state)?;
            db::load_world(&connection, id)?
                .map(|world| world.name)
                .unwrap_or_else(|| id.clone())
        };

        let outcome = match fetch_world_and_thumb(&state, id, &cookies).await {
            Ok((world, thumbnail)) => {
                store_fetched(&state, id, &world, thumbnail.as_deref(), &tag_maps).map(|_| ())
            }
            Err(error) => Err(error.message()),
        };

        let message = match outcome {
            Ok(()) => {
                refreshed += 1;
                String::new()
            }
            Err(message) => {
                failed.push(RefreshFailure {
                    id: id.clone(),
                    name: name.clone(),
                    message: message.clone(),
                });
                message
            }
        };

        let _ = app.emit(
            "worlds-refresh",
            RefreshProgress {
                index: offset as u32 + 1,
                total,
                id: id.clone(),
                name,
                ok: message.is_empty(),
                message,
            },
        );
    }

    Ok(RefreshReport { refreshed, failed })
}

#[tauri::command]
pub fn tags_list(state: State<AppState>) -> Result<Vec<String>, String> {
    let connection = lock_db(&state)?;
    db::list_user_tags(&connection)
}

#[tauri::command]
pub fn tags_summary(state: State<AppState>, query: SearchQuery) -> Result<Vec<db::TagCount>, String> {
    let connection = lock_db(&state)?;
    db::tag_summary(&connection, &query)
}

/// Rename a user tag and its subtree, merging into an existing name.
/// Returns how many worlds changed.
#[tauri::command]
pub fn tags_rename(state: State<AppState>, from: String, to: String) -> Result<usize, String> {
    let connection = lock_db(&state)?;
    db::rename_user_tag(&connection, &from, &to)
}

/// Delete a user tag and its subtree. VRChat's tags are untouched.
/// Returns how many worlds lost a tag.
#[tauri::command]
pub fn tags_delete(state: State<AppState>, name: String) -> Result<usize, String> {
    let connection = lock_db(&state)?;
    db::delete_user_tag(&connection, &name)
}

#[tauri::command]
pub fn saved_filters_list(state: State<AppState>) -> Result<Vec<db::SavedFilter>, String> {
    let connection = lock_db(&state)?;
    db::list_saved_filters(&connection)
}

#[tauri::command]
pub fn saved_filters_save(
    state: State<AppState>,
    filter: db::SavedFilter,
) -> Result<db::SavedFilter, String> {
    let connection = lock_db(&state)?;
    db::save_filter(&connection, &filter)
}

#[tauri::command]
pub fn saved_filters_delete(state: State<AppState>, id: i64) -> Result<(), String> {
    let connection = lock_db(&state)?;
    db::delete_saved_filter(&connection, id)
}

#[tauri::command]
pub fn settings_get(state: State<AppState>) -> Result<SettingsDto, String> {
    let config = lock_config(&state)?;
    let load_error = state
        .config_load_error
        .lock()
        .map_err(|_| "The settings lock was poisoned.".to_string())?
        .clone();
    Ok(SettingsDto {
        auth_cookie: config.auth_cookie.clone(),
        two_factor_cookie: config.two_factor_cookie.clone(),
        tag_maps: config.tag_maps.clone(),
        picture_folders: config.picture_folders.clone(),
        auto_add_worlds: config.auto_add_worlds,
        load_error,
    })
}

#[tauri::command]
pub fn settings_set(
    app: AppHandle,
    state: State<AppState>,
    update: SettingsUpdate,
) -> Result<SettingsDto, String> {
    let (auth_cookie, two_factor_cookie) =
        settings::normalize_cookies(&update.auth_cookie, &update.two_factor_cookie);
    let tag_maps = settings::normalize_tag_maps(update.tag_maps)?;
    let picture_folders = settings::normalize_picture_folders(update.picture_folders);
    let config = Config {
        auth_cookie,
        two_factor_cookie,
        tag_maps,
        picture_folders,
        auto_add_worlds: update.auto_add_worlds,
    };
    settings::save(&state.config_path, &config)?;
    allow_picture_folders(&app, &config.picture_folders);
    *lock_config(&state)? = config.clone();
    if let Ok(mut error) = state.config_load_error.lock() {
        *error = None;
    }
    Ok(SettingsDto {
        auth_cookie: config.auth_cookie,
        two_factor_cookie: config.two_factor_cookie,
        tag_maps: config.tag_maps,
        picture_folders: config.picture_folders,
        auto_add_worlds: config.auto_add_worlds,
        load_error: None,
    })
}

#[tauri::command]
pub async fn settings_test(
    state: State<'_, AppState>,
    world_id: String,
) -> Result<TestResult, String> {
    let id = worlds::parse_world_id(&world_id)?;
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    match state.client.fetch_world(&id, &cookies).await {
        Ok(world) => Ok(TestResult {
            ok: true,
            code: "ok".into(),
            message: if cookies.auth.is_empty() {
                "Fetched anonymously.".into()
            } else {
                "Signed in as the saved account.".into()
            },
            name: Some(world.name),
        }),
        Err(error) => Ok(TestResult {
            ok: false,
            code: error.code().into(),
            message: error.message(),
            name: None,
        }),
    }
}

async fn refresh_existing(state: &State<'_, AppState>, id: &str) -> Result<AddOutcome, String> {
    let (cookies, tag_maps) = {
        let config = lock_config(state)?;
        (cookies_from(&config), config.tag_maps.clone())
    };

    match fetch_world_and_thumb(state, id, &cookies).await {
        Ok((world, thumbnail)) => store_fetched(state, id, &world, thumbnail.as_deref(), &tag_maps),
        Err(error) => finish_with_error(state, id, error.code(), &error.message()),
    }
}

/// World data and its thumbnail. Retries and 429 waits live on the shared client.
async fn fetch_world_and_thumb(
    state: &State<'_, AppState>,
    id: &str,
    cookies: &Cookies,
) -> Result<(MappedWorld, Option<String>), api::FetchError> {
    let world = state.client.fetch_world(id, cookies).await?;
    if world.thumbnail_image_url.is_empty() {
        return Ok((world, None));
    }
    let thumbnail = match state
        .client
        .download_thumbnail(
            &world.thumbnail_image_url,
            &state.thumbs_dir,
            &world.id,
            cookies,
        )
        .await
    {
        Ok(path) => Some(path.to_string_lossy().to_string()),
        Err(_) => None,
    };
    Ok((world, thumbnail))
}

fn store_fetched(
    state: &State<'_, AppState>,
    id: &str,
    world: &MappedWorld,
    thumbnail: Option<&str>,
    tag_maps: &[crate::settings::TagMap],
) -> Result<AddOutcome, String> {
    let now = worlds::now_iso();
    let connection = lock_db(state)?;
    if world.id != id {
        db::delete_world(&connection, id)?;
    }
    let stored_id = world.id.clone();
    db::save_mapped(&connection, world, thumbnail, &now)?;
    db::replace_api_tags(&connection, &stored_id, &world.api_tags)?;
    let mut loaded = db::load_world(&connection, &stored_id)?
        .ok_or_else(|| "Saved world is missing from the library.".to_string())?;
    let mut user_tags = loaded.user_tags.clone();
    let mut added = false;
    for tag in settings::mapped_user_tags(tag_maps, &world.api_tags) {
        if user_tags
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&tag))
        {
            continue;
        }
        user_tags.push(tag);
        added = true;
    }
    if added {
        db::set_user_tags(&connection, &stored_id, &user_tags)?;
        loaded = db::load_world(&connection, &stored_id)?
            .ok_or_else(|| "Saved world is missing from the library.".to_string())?;
    }
    Ok(AddOutcome {
        world: loaded,
        ok: true,
        code: "ok".into(),
        message: String::new(),
    })
}

/// Add a world the user photographed but never added by hand. Only runs when
/// "auto-add worlds" is enabled in Settings.
///
/// With a cookie this is a normal fetch; without one, or when the fetch fails,
/// a stub row is written so the world shows up in the library and can be
/// refreshed later. Returns `true` when the library grew.
pub async fn auto_add_world(app: &AppHandle, id: &str, name: &str) -> bool {
    let state = app.state::<AppState>();
    let enabled = state
        .config
        .lock()
        .map(|config| config.auto_add_worlds)
        .unwrap_or(false);
    if !enabled || id.is_empty() {
        return false;
    }
    let exists = match lock_db(&state) {
        Ok(connection) => db::world_exists(&connection, id).unwrap_or(true),
        Err(_) => return false,
    };
    if exists {
        return false;
    }
    let (cookies, tag_maps) = {
        let Ok(config) = lock_config(&state) else {
            return false;
        };
        (cookies_from(&config), config.tag_maps.clone())
    };
    // No cookie needed: public worlds and their thumbnails are readable
    // anonymously, so this works signed out and only falls back to a stub when
    // the world itself is private or the fetch fails.
    if let Ok((world, thumbnail)) = fetch_world_and_thumb(&state, id, &cookies).await {
        if store_fetched(&state, id, &world, thumbnail.as_deref(), &tag_maps).is_ok() {
            let _ = app.emit("world-added", id);
            return true;
        }
    }
    let stored = match lock_db(&state) {
        Ok(connection) => db::ensure_stub(&connection, id, name, &worlds::now_iso()).is_ok(),
        Err(_) => false,
    };
    if stored {
        let _ = app.emit("world-added", id);
    }
    stored
}

fn finish_with_error(
    state: &State<'_, AppState>,
    id: &str,
    code: &str,
    message: &str,
) -> Result<AddOutcome, String> {
    let connection = lock_db(state)?;
    db::set_fetch_error(&connection, id, message)?;
    let world = db::load_world(&connection, id)?
        .ok_or_else(|| "That world is not in the library.".to_string())?;
    Ok(AddOutcome {
        world,
        ok: false,
        code: code.into(),
        message: message.into(),
    })
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PictureQuery {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub world_id: String,
    #[serde(default)]
    pub months: Vec<String>,
    #[serde(default)]
    pub include_without_metadata: bool,
    #[serde(default)]
    pub include_stickers: bool,
    #[serde(default)]
    pub favorited_only: bool,
}

#[tauri::command]
pub fn pictures_get(state: State<AppState>, path: String) -> Result<pictures::PictureDetail, String> {
    let connection = lock_db(&state)?;
    pictures::get(&connection, &path)?.ok_or_else(|| "That picture is not in the library.".to_string())
}

#[tauri::command]
pub fn world_pictures(state: State<AppState>, world_id: String, limit: Option<usize>) -> Result<pictures::WorldPictures, String> {
    let connection = lock_db(&state)?;
    pictures::for_world(&connection, &world_id, limit.unwrap_or(12))
}

#[tauri::command]
pub fn pictures_search(state: State<AppState>, query: PictureQuery) -> Result<Vec<pictures::Picture>, String> {
    let connection = lock_db(&state)?;
    pictures::search(
        &connection,
        &query.query,
        &query.sort,
        &query.world_id,
        &query.months,
        query.include_without_metadata,
        query.include_stickers,
        query.favorited_only,
    )
}

#[tauri::command]
pub fn pictures_months(
    state: State<AppState>,
    query: String,
    world_id: String,
    include_without_metadata: bool,
    include_stickers: bool,
    favorited_only: bool,
) -> Result<Vec<pictures::MonthCount>, String> {
    let connection = lock_db(&state)?;
    pictures::months(
        &connection,
        &query,
        &world_id,
        include_without_metadata,
        include_stickers,
        favorited_only,
    )
}

#[tauri::command]
pub fn picture_set_favorite(
    state: State<AppState>,
    path: String,
    favorited: bool,
) -> Result<pictures::PictureDetail, String> {
    let connection = lock_db(&state)?;
    pictures::set_favorite(&connection, &path, favorited)?;
    pictures::get(&connection, &path)?.ok_or_else(|| "That picture is not in the library.".to_string())
}

#[tauri::command]
pub fn pictures_count(state: State<AppState>) -> Result<i64, String> {
    picture_count(&state)
}

/// Cached tiles for these paths, and the misses handed to the queue.
///
/// Answers synchronously with whatever is already on disk, so the grid can
/// paint a scroll position without waiting. The misses become the new visible
/// list, which is also how the previous list is cancelled: the grid only ever
/// asks for what it currently has on screen.
///
/// `replace` is false for surfaces that are not the grid (the viewer's hero and
/// its neighbours). Those add to the queue instead of replacing it, because a
/// grid request is the only thing that ever cancels stale viewport work.
#[tauri::command]
pub fn thumbs_request(
    state: State<AppState>,
    paths: Vec<String>,
    replace: Option<bool>,
) -> Result<Vec<crate::thumbs::ThumbHit>, String> {
    let replace = replace.unwrap_or(true);
    let (hits, jobs) = {
        let connection = lock_db(&state)?;
        let hits = crate::thumbs::cached_hits(&connection, &paths)?;
        let jobs = crate::thumbs::pending_jobs(&connection, &paths)?;
        (hits, jobs)
    };
    if replace {
        // Replacing the list is the cancellation: whatever the grid no longer
        // has on screen is simply no longer pending.
        state.thumb_queue.request(jobs);
    } else {
        state.thumb_queue.request_extras(jobs);
    }
    Ok(hits)
}

/// Drop a tile the grid could not load, and either render it again or give up.
///
/// The first failure deletes the row and the file and queues the picture, so a
/// stale path does not stay settled. The second failure in a session writes an
/// error row instead, which the queue treats as finished.
#[tauri::command]
pub fn thumbs_invalidate(state: State<AppState>, path: String, settle: bool) -> Result<(), String> {
    let (job, files) = {
        let connection = lock_db(&state)?;
        let job = crate::thumbs::job_for(&connection, &path)?;
        let files = crate::thumbs::forget(&connection, &[path])?;
        if settle {
            if let Some(job) = &job {
                crate::thumbs::record_load_failure(
                    &connection,
                    job,
                    "The tile could not be loaded.",
                )?;
            }
        }
        (job, files)
    };
    for file in files {
        let _ = std::fs::remove_file(file);
    }
    if !settle {
        if let Some(job) = job {
            state.thumb_queue.request_extras(vec![job]);
        }
    }
    Ok(())
}

/// Let the UI pause the idle fill, for example while the viewer is open.
#[tauri::command]
pub fn thumbs_backfill(state: State<AppState>, enabled: bool) -> Result<(), String> {
    state.thumb_queue.set_backfill(enabled);
    Ok(())
}

#[tauri::command]
pub fn thumbs_stats(state: State<AppState>) -> Result<crate::thumbs::ThumbStats, String> {
    let connection = lock_db(&state)?;
    crate::thumbs::stats(&connection)
}

/// Remove VRChat's metadata from a screenshot's PNG, then re-index that one file.
///
/// The re-index matters: the cached world, author and players in the database
/// came from the chunks that were just deleted, so leaving them would show
/// details the file no longer contains.
#[tauri::command]
pub fn picture_strip_metadata(state: State<AppState>, path: String) -> Result<bool, String> {
    let file = std::path::PathBuf::from(&path);
    if !file.is_file() {
        return Err("That picture is not on disk anymore.".into());
    }
    let stripped = pictures::strip_metadata(&file)?;
    let folders = {
        let config = lock_config(&state)?;
        config.picture_folders.clone()
    };
    let connection = lock_db(&state)?;
    pictures::index_path(&connection, &file, &folders)?;
    Ok(stripped)
}

/// Upload a screenshot to the VRChat gallery.
///
/// Timestamp, world and note come from the indexed metadata, so the print lands
/// in the gallery with the same caption the screenshot carries. Returns the new
/// print id.
#[tauri::command]
pub async fn picture_upload(
    state: State<'_, AppState>,
    path: String,
) -> Result<String, String> {
    let (cookies, detail) = {
        let config = lock_config(&state)?;
        let cookies = cookies_from(&config);
        let connection = lock_db(&state)?;
        let detail = pictures::get(&connection, &path)?
            .ok_or_else(|| "That picture is not in the library.".to_string())?;
        (cookies, detail)
    };
    if cookies.auth.is_empty() {
        return Err(missing_cookie_message());
    }
    if !path.to_ascii_lowercase().ends_with(".png") {
        return Err("The VRChat gallery only accepts PNG pictures.".into());
    }

    let timestamp = detail
        .taken_at
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            // Fall back to the file's own modification time, which is what
            // VRChat itself uses when the metadata is missing.
            std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .map(|time| {
                    let local: chrono::DateTime<chrono::Local> = time.into();
                    local.format("%Y-%m-%dT%H:%M:%S").to_string()
                })
                .unwrap_or_else(|_| worlds::now_iso())
        });

    state
        .client
        .upload_print(
            std::path::Path::new(&path),
            &timestamp,
            &detail.note,
            &detail.world_id,
            &detail.world_name,
            &cookies,
        )
        .await
        .map_err(|error| error.message())
}

#[tauri::command]
pub async fn pictures_reindex(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<pictures::IndexReport, String> {
    index_pictures(&app, &state, IndexRun::Refresh).await
}

#[tauri::command]
pub async fn pictures_reindex_if_empty(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<pictures::IndexReport, String> {
    index_pictures(&app, &state, IndexRun::IfEmpty).await
}

/// The signed-in user's id, or an empty string when there is none to be had.
///
/// Non-public instance ids carry the creator's user id, so launching as invite+
/// needs this. A missing id is not an error here: the caller decides whether to
/// fall back, and `launch_url` reports the reason separately.
///
/// Order matters. The VRCCM account wins when there is one, because that is the
/// account the user chose in this app and the one whose prints and library it
/// acts for. The VRChat log is the fallback: the client prints the id it signed
/// in as, which costs nothing to read and works with no session at all, so a
/// launch still builds a valid non-public id for someone who never signed in.
/// Asking VRChat is the last resort, for the case where neither is available.
#[tauri::command]
pub async fn own_user_id(state: State<'_, AppState>) -> Result<String, String> {
    // A cached account is the VRCCM one and needs no round trip.
    let cached = state
        .account
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .map(|account| account.user_id);
    if let Some(id) = cached {
        return Ok(id);
    }
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    let vrccm_id = if cookies.auth.is_empty() {
        None
    } else {
        match state.client.fetch_own_user(&cookies).await {
            Ok((id, _)) => Some(id),
            // A dead cookie must not block the log fallback below.
            Err(api::FetchError::Unauthorized) => None,
            Err(error) => return Err(error.message()),
        }
    };
    let from_log = {
        let connection = lock_db(&state)?;
        db::meta_get(&connection, crate::watcher::LOCAL_USER_ID_KEY)
            .ok()
            .flatten()
    };
    Ok(preferred_user_id(vrccm_id, from_log))
}

/// Which id a non-public launch URL should embed.
///
/// The VRCCM account wins when there is one, because that is the account the
/// user chose in this app. The log is the fallback: it costs nothing and works
/// with no session at all, so a launch still builds a valid id for someone who
/// never signed in.
fn preferred_user_id(vrccm: Option<String>, from_log: Option<String>) -> String {
    let valid = |id: &String| id.starts_with("usr_");
    vrccm
        .filter(valid)
        .or_else(|| from_log.filter(valid))
        .unwrap_or_default()
}

/// What the sign-in flow reports back to the UI.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResult {
    /// Signed in: the account, so the UI can show who it is.
    pub account: Option<Account>,
    /// Not signed in yet: the challenges VRChat still wants, e.g. `["emailOtp"]`.
    pub requires_two_factor: Vec<String>,
    /// True when a remembered device cookie means no challenge was needed.
    pub remembered: bool,
}

impl LoginResult {
    fn signed_in(state: &AppState, account: Account, remembered: bool) -> Self {
        if let Ok(mut slot) = state.account.lock() {
            *slot = Some(account.clone());
        }
        Self {
            account: Some(account),
            requires_two_factor: Vec::new(),
            remembered,
        }
    }

    fn challenge(requires: Vec<String>) -> Self {
        Self {
            account: None,
            requires_two_factor: requires,
            remembered: false,
        }
    }
}

/// Store the cookies a successful login produced, keeping everything else.
fn save_cookies(state: &State<'_, AppState>, auth: &str, two_factor: &str) -> Result<(), String> {
    if auth.is_empty() {
        return Ok(());
    }
    let mut config = lock_config(state)?;
    config.auth_cookie = auth.to_string();
    if !two_factor.is_empty() {
        config.two_factor_cookie = two_factor.to_string();
    }
    settings::save(&state.config_path, &config)?;
    Ok(())
}

/// Sign in with a username and password.
///
/// This deliberately costs a session slot, so it runs only when the user asks.
/// The `twoFactorAuth` cookie from a previous sign-in is sent along, which is
/// what stops an account without app-based 2FA from being email-challenged on
/// every launch.
#[tauri::command]
pub async fn auth_login(
    state: State<'_, AppState>,
    username: String,
    password: String,
) -> Result<LoginResult, String> {
    let username = username.trim().to_string();
    if username.is_empty() || password.is_empty() {
        return Err("Enter your VRChat username and password.".into());
    }
    let outcome = state
        .client
        .login(&username, &password)
        .await
        .map_err(|error| error.message())?;
    finish_login(&state, outcome).await
}

/// Answer a 2FA challenge with a code, finishing the sign-in.
#[tauri::command]
pub async fn auth_two_factor(
    state: State<'_, AppState>,
    kind: String,
    code: String,
) -> Result<LoginResult, String> {
    let kind = match kind.as_str() {
        "totp" => "totp",
        "otp" => "otp",
        "emailOtp" => "emailotp",
        other => return Err(format!("Unknown two-factor method: {other}")),
    };
    let code = code.trim().to_string();
    if code.is_empty() {
        return Err("Enter the code.".into());
    }
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    let outcome = state
        .client
        .verify_two_factor(kind, &code, &cookies)
        .await
        .map_err(|error| error.message())?;
    finish_login(&state, outcome).await
}

/// Persist whatever a login produced and work out whether it is complete.
async fn finish_login(
    state: &State<'_, AppState>,
    outcome: api::LoginOutcome,
) -> Result<LoginResult, String> {
    save_cookies(state, &outcome.auth_cookie, &outcome.two_factor_cookie)?;
    if !outcome.requires_two_factor.is_empty() {
        // Keep the challenge cookie so the verify call can present it.
        return Ok(LoginResult::challenge(outcome.requires_two_factor));
    }
    let account = if outcome.user_id.is_empty() {
        // 2FA verification answers `{verified}` rather than a user, so the
        // account still has to be read once now that the cookie is live. The
        // name has to come from here too: dropping it leaves the UI with
        // nothing to show but the raw user id.
        let cookies = {
            let config = lock_config(state)?;
            cookies_from(&config)
        };
        let (user_id, display_name) = state
            .client
            .fetch_own_user(&cookies)
            .await
            .map_err(|error| error.message())?;
        Account {
            user_id,
            display_name,
        }
    } else {
        Account {
            user_id: outcome.user_id,
            display_name: outcome.display_name,
        }
    };
    Ok(LoginResult::signed_in(state, account, false))
}

/// Sign out, freeing the session slot VRChat was holding.
#[tauri::command]
pub async fn auth_logout(state: State<'_, AppState>) -> Result<(), String> {
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    if !cookies.auth.is_empty() {
        // A failure here still clears the local cookie: the user asked to sign
        // out, and leaving the token behind would be worse than a live session.
        let _ = state.client.logout(&cookies).await;
    }
    {
        let mut config = lock_config(&state)?;
        config.auth_cookie.clear();
    }
    settings::save(&state.config_path, &*lock_config(&state)?)?;
    if let Ok(mut slot) = state.account.lock() {
        *slot = None;
    }
    Ok(())
}

/// Who is signed in, checking VRChat once at startup and caching the answer.
///
/// Returns `None` when there is no cookie or VRChat no longer accepts it, which
/// is the signal for the UI to offer a sign-in.
#[tauri::command]
pub async fn auth_account(state: State<'_, AppState>) -> Result<Option<Account>, String> {
    if let Some(account) = state.account.lock().ok().and_then(|slot| slot.clone()) {
        return Ok(Some(account));
    }
    let cookies = {
        let config = lock_config(&state)?;
        cookies_from(&config)
    };
    if cookies.auth.is_empty() {
        return Ok(None);
    }
    match state.client.fetch_own_user(&cookies).await {
        Ok((user_id, display_name)) => {
            let account = Account {
                user_id,
                display_name,
            };
            if let Ok(mut slot) = state.account.lock() {
                *slot = Some(account.clone());
            }
            Ok(Some(account))
        }
        Err(api::FetchError::Unauthorized) => {
            // The cookie is dead. Clear it so the UI stops offering stale state.
            if let Ok(mut config) = lock_config(&state) {
                config.auth_cookie.clear();
                let _ = settings::save(&state.config_path, &config);
            }
            Ok(None)
        }
        Err(error) => Err(error.message()),
    }
}

#[tauri::command]
pub fn presence_get(state: State<AppState>) -> Option<crate::watcher::Presence> {    state.presence.lock().ok().and_then(|presence| presence.clone())
}

/// Take the picture the headset asked to open, if there is one.
///
/// The event is the live path; this is the one that survives the window having
/// been destroyed at the moment of the click. Taking it clears it, so reopening
/// the window later does not jump to an old picture.
#[tauri::command]
pub fn vr_take_pending_open(state: State<AppState>) -> Option<String> {
    state
        .pending_open
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

#[tauri::command]
pub fn world_visits(state: State<AppState>, id: String) -> Result<db::VisitStats, String> {
    let connection = lock_db(&state)?;
    db::visit_stats(&connection, &id)
}

#[tauri::command]
pub fn world_visit_history(
    state: State<AppState>,
    id: String,
    limit: Option<usize>,
) -> Result<Vec<db::VisitEntry>, String> {
    let connection = lock_db(&state)?;
    db::visit_history(&connection, &id, limit.unwrap_or(50).clamp(1, 500))
}

/// Where VRCX's database is, and whether importing it is possible at all.
#[tauri::command]
pub fn vrcx_status(state: State<AppState>) -> Result<vrcx::VrcxStatus, String> {
    let connection = lock_db(&state)?;
    vrcx::status(&connection)
}

/// What an import would do, without doing it.
#[tauri::command]
pub fn vrcx_preview(state: State<AppState>, path: Option<String>) -> Result<vrcx::VrcxPreview, String> {
    let connection = lock_db(&state)?;
    vrcx::preview(&connection, path.as_deref())
}

#[tauri::command]
pub fn vrcx_import(state: State<AppState>, path: Option<String>) -> Result<vrcx::VrcxReport, String> {
    let connection = lock_db(&state)?;
    vrcx::import(&connection, path.as_deref())
}

/// Undo an import, leaving the visits the log recorded.
#[tauri::command]
pub fn vrcx_clear(state: State<AppState>) -> Result<i64, String> {
    let connection = lock_db(&state)?;
    vrcx::clear_imported(&connection)
}

#[tauri::command]
pub fn visits_recent(state: State<AppState>, limit: Option<usize>) -> Result<Vec<db::RecentVisit>, String> {
    let connection = lock_db(&state)?;
    db::recent_visits(&connection, limit.unwrap_or(20).clamp(1, 200))
}

/// Render the newest screenshot through the VR receipt renderer and return the
/// PNG path.
///
/// `path` renders a specific picture instead of the newest one, which is what
/// the gallery passes when previewing a chosen shot.
///
/// With the `vr` feature the panel is rendered, written beside the database for
/// inspection, and pushed to OpenVR. The PNG is always written; `overlay` says
/// whether a headset accepted it, so the UI can tell the difference between
/// "rendered" and "showing in your headset".
///
/// A stub exists without the `vr` feature so the command is always registered:
/// the frontend should not have to know which features were compiled in, and a
/// clear error beats an opaque "command not found".
#[cfg(feature = "vr")]
#[tauri::command]
pub fn vr_receipt_preview(
    state: State<AppState>,
    path: Option<String>,
) -> Result<vr::ReceiptPreview, String> {
    // The UI only shows "Couldn't render", so every failure is logged with its
    // reason here. Without this a bad path, an unreadable PNG and a rejected
    // overlay all look identical from inside the headset.
    log::debug!("vr_receipt_preview requested for {path:?}");
    let result = vr_receipt_preview_inner(&state, path);
    if let Err(reason) = &result {
        log::error!("vr_receipt_preview failed: {reason}");
    }
    result
}

#[cfg(feature = "vr")]
fn vr_receipt_preview_inner(
    state: &AppState,
    path: Option<String>,
) -> Result<vr::ReceiptPreview, String> {
    let connection = lock_db(state)?;

    let detail = match path {
        Some(path) => pictures::get(&connection, &path)?
            .ok_or_else(|| "That picture is not in the library.".to_string())?,
        None => {
            let found = pictures::search(&connection, "", "taken", "", &[], false, false, false)?;
            found
                .into_iter()
                .next()
                .and_then(|picture| pictures::get(&connection, &picture.path).ok().flatten())
                .ok_or_else(|| "There are no pictures to preview yet.".to_string())?
        }
    };

    let in_library = db::world_exists(&connection, &detail.world_id)?;
    let receipt = vr::receipt::from_detail(&detail, in_library);
    drop(connection);

    let photo = std::path::Path::new(&detail.path);

    // A panel the user asked for does not time out: they opened it to look at
    // it, and it stays until they close it.
    //
    // `publish` hands back the pixmap it rendered, so the diagnostic PNG below
    // reuses those pixels instead of rendering the panel a second time. It is
    // only written when no headset took the panel: otherwise the frontend never
    // opens it, and encoding it cost more than the entire render.
    let rendered = vr::openvr::publish(&receipt, Some(photo), false);
    let overlay = rendered.is_some();

    // Beside the database rather than in the app bundle: this is a diagnostic
    // artefact, and it must be somewhere the user can open.
    let out = state
        .db_path
        .parent()
        .unwrap_or(&state.thumbs_dir)
        .join("vr-receipt.png");

    let png = match &rendered {
        Some(_) => {
            log::info!("receipt pushed to the overlay for {:?}", detail.path);
            // No PNG is written. The frontend only opens this file when
            // `overlay` is false, and encoding a 1024x576 PNG cost more than
            // the entire render plus decode, so it is produced only when it is
            // the only way to see the result.
            String::new()
        }
        None => {
            // Nothing is on screen, so the PNG is the only way to see it.
            log::warn!(
                "no headset accepted the receipt, writing it to {}: {:?}",
                out.display(),
                vr::openvr::status()
            );
            vr::write_preview(&receipt, Some(photo), &out)?;
            out.to_string_lossy().to_string()
        }
    };

    Ok(vr::ReceiptPreview {
        png,
        world_name: receipt.world_name,
        subtitle: receipt.subtitle,
        status: receipt.status,
        in_library,
        picture: detail.path,
        overlay,
        overlay_state: vr::openvr::status(),
    })
}

/// Show the receipt for a picture that just appeared, without going through the
/// frontend.
///
/// This is what makes the overlay a capture companion rather than a preview
/// button: the log watcher calls it the moment a screenshot is indexed, so the
/// panel is already in front of you when you lower the camera. Runs on the
/// caller's thread — rendering is the expensive part and it must not happen on
/// the VR thread.
#[cfg(feature = "vr")]
pub fn vr_show_receipt(app: &AppHandle, path: &str, transient: bool) {
    let state = app.state::<AppState>();
    let receipt = {
        let Ok(connection) = lock_db(&state) else {
            log::warn!("could not show the receipt: the database lock is poisoned");
            return;
        };
        let detail = match pictures::get(&connection, path) {
            Ok(Some(detail)) => detail,
            Ok(None) => {
                log::warn!("could not show the receipt: {path} is not indexed");
                return;
            }
            Err(reason) => {
                log::warn!("could not show the receipt: {reason}");
                return;
            }
        };
        let in_library = db::world_exists(&connection, &detail.world_id).unwrap_or(false);
        vr::receipt::from_detail(&detail, in_library)
    };

    let photo = std::path::Path::new(path);
    if vr::openvr::publish(&receipt, Some(photo), transient).is_some() {
        log::info!("receipt shown automatically for {path:?}");
    } else {
        log::debug!("no headset took the automatic receipt for {path:?}");
    }
}

#[cfg(not(feature = "vr"))]
#[tauri::command]
pub fn vr_receipt_preview(_state: State<AppState>, _path: Option<String>) -> Result<(), String> {
    Err("This build was compiled without the `vr` feature.".to_string())
}

/// Carry out a click on the panel's action pill.
///
/// The VR thread cannot touch the database or the filesystem, so it reports the
/// click and this decides what it meant. Two outcomes, chosen by the receipt's
/// own library state rather than by a second lookup, so the button can never do
/// something other than what its label said:
///
/// - **Open in App** — the world is in the library, so raise the window on the
///   picture the panel is showing.
/// - **Add world** — the world is not in the library, so add it and republish
///   the panel with the pill flipped.
///
/// The add is a full API fetch, so it needs a cookie. Without one the failure is
/// reported back onto the panel rather than swallowed: the click visibly did
/// something, and the panel says why it did not work.
#[cfg(feature = "vr")]
pub async fn vr_panel_action(app: &AppHandle) {
    let Some(current) = vr::openvr::current() else {
        log::warn!("a panel action arrived with no panel on screen");
        return;
    };

    if current.receipt.in_library {
        // The gallery already knows how to focus a path, so this is the same
        // action as clicking the picture in the desktop UI.
        let path = current.receipt.path.clone();
        // Park it first: the window may not exist yet, and `tray::show` builds
        // it after this point, so an event alone would be lost.
        if let Ok(mut slot) = app.state::<AppState>().pending_open.lock() {
            *slot = Some(path.clone());
        }
        if let Err(error) = crate::tray::show(app) {
            log::warn!("could not raise the window: {error}");
        }
        // And emit for the case where the window was already up and listening.
        if let Err(error) = app.emit("vr-open-picture", &path) {
            log::warn!("could not ask the window to open {path}: {error}");
        }
        log::info!("opened {path} in the app from the headset");
        return;
    }

    let world_id = current.receipt.world_id.clone();
    if world_id.is_empty() {
        log::warn!("the panel has no world id, so it cannot be added");
        return;
    }

    // Show that the click landed before the fetch, which can take seconds.
    let mut busy = current.receipt.clone();
    busy.action = vr::receipt::ACTION_BUSY.to_string();
    republish(&busy, current.photo.as_deref());

    let state = app.state::<AppState>();
    let outcome = world_add(state, world_id).await;

    // Re-render from whatever is true now: success flips the pill, failure puts
    // it back with a reason, and either way the status dot matches reality.
    let mut next = current.receipt.clone();
    match outcome {
        Ok(result) if result.ok => {
            next.in_library = true;
            next.status = vr::receipt::status(true).to_string();
            next.action = vr::receipt::action_label(true).to_string();
            log::info!("added {} from the headset", next.world_id);
            if let Err(error) = app.emit("world-added", ()) {
                log::warn!("could not announce the added world: {error}");
            }
        }
        Ok(result) => {
            next.action = vr::receipt::action_label(false).to_string();
            next.status = "Add failed".into();
            log::warn!("adding {} failed: {} {}", next.world_id, result.code, result.message);
        }
        Err(reason) => {
            next.action = vr::receipt::action_label(false).to_string();
            next.status = "Add failed".into();
            log::warn!("adding {} failed: {reason}", next.world_id);
        }
    }
    republish(&next, current.photo.as_deref());
}

/// Re-render the panel in place from a receipt, without re-anchoring it.
///
/// A no-op when no headset has the panel, which is the normal case: the click
/// only arrives from a headset that is showing it.
#[cfg(feature = "vr")]
fn republish(receipt: &vr::Receipt, photo: Option<&std::path::Path>) {
    if vr::openvr::republish(receipt, photo).is_none() {
        log::debug!("no headset took the updated panel");
    }
}

/// What this build can do, so the UI can hide actions that would fail.
///
/// The `vr` cargo feature is off by default, which means `vr_receipt_preview`
/// resolves to a stub that always errors. Reporting capabilities up front is
/// better than showing a button whose only outcome is "Couldn't render".
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Whether the SteamVR overlay is compiled in.
    pub vr: bool,
    /// Whether the SteamVR runtime was found on this machine. False does not
    /// stop the PNG preview from working.
    pub steamvr: bool,
}

#[tauri::command]
pub fn capabilities() -> Capabilities {
    #[cfg(feature = "vr")]
    {
        Capabilities {
            vr: true,
            steamvr: vr::openvr::runtime_available(),
        }
    }
    #[cfg(not(feature = "vr"))]
    {
        Capabilities {
            vr: false,
            steamvr: false,
        }
    }
}

/// Open the log folder, so a user can attach the log to a bug report.
#[tauri::command]
pub fn logs_open(app: AppHandle) -> Result<String, String> {
    logging::open_log_dir(app)
}

/// How the SteamVR overlay is doing, for a status line in the UI.
#[cfg(feature = "vr")]
#[tauri::command]
pub fn vr_overlay_status() -> vr::openvr::Status {
    vr::openvr::status()
}

#[cfg(not(feature = "vr"))]
#[tauri::command]
pub fn vr_overlay_status() -> String {
    "unavailable".to_string()
}

pub async fn index_pictures_startup(app: &AppHandle, state: &AppState) -> Result<pictures::IndexReport, String> {
    index_pictures(app, state, IndexRun::Startup).await
}

async fn index_pictures(app: &AppHandle, state: &AppState, run: IndexRun) -> Result<pictures::IndexReport, String> {
    let _guard = state.index_lock.lock().await;
    let skip = match run {
        IndexRun::Refresh => false,
        IndexRun::Startup => state.index_done.load(Ordering::Acquire),
        IndexRun::IfEmpty => state.index_done.load(Ordering::Acquire) || picture_count(state)? > 0,
    };
    if skip {
        return Ok(blank_index_report());
    }
    let folders = {
        let config = lock_config(state)?;
        config.picture_folders.clone()
    };
    allow_picture_folders(app, &folders);
    let db_path = state.db_path.clone();
    let app = app.clone();
    let report = tokio::task::spawn_blocking(move || {
        let connection = db::open(&db_path)?;
        pictures::reindex(&connection, &folders, |progress| {
            let _ = app.emit("pictures-index", progress);
        })
    })
    .await
    .map_err(|error| error.to_string())??;
    state.index_done.store(true, Ordering::Release);
    Ok(report)
}

enum IndexRun {
    Startup,
    IfEmpty,
    Refresh,
}

fn picture_count(state: &AppState) -> Result<i64, String> {
    let connection = lock_db(state)?;
    connection
        .query_row("SELECT COUNT(*) FROM pictures", [], |row| row.get(0))
        .map_err(|error| error.to_string())
}

fn blank_index_report() -> pictures::IndexReport {
    pictures::IndexReport {
        added: 0,
        updated: 0,
        unchanged: 0,
        removed: 0,
        failed: 0,
        messages: Vec::new(),
    }
}

fn allow_picture_folders(app: &AppHandle, folders: &[String]) {
    let scope = app.asset_protocol_scope();
    for folder in folders {
        let _ = scope.allow_directory(folder, true);
    }
}

#[cfg(test)]
mod bulk_tests {
    use super::*;

    #[test]
    fn refresh_report_serializes_in_camel_case() {
        let report = RefreshReport {
            refreshed: 2,
            failed: vec![RefreshFailure {
                id: "wrld_x".into(),
                name: "X".into(),
                message: "network down".into(),
            }],
        };
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["refreshed"], 2);
        assert_eq!(value["failed"][0]["id"], "wrld_x");
        assert_eq!(value["failed"][0]["message"], "network down");
    }

    /// The account chosen in VRCCM is the one launches should act as, so it
    /// wins over whatever the VRChat client happens to be signed in as.
    #[test]
    fn the_vrccm_account_wins_over_the_log() {
        assert_eq!(
            preferred_user_id(Some("usr_vrccm".into()), Some("usr_log".into())),
            "usr_vrccm"
        );
    }

    /// Without a VRCCM session the log still supplies a usable id, which is
    /// what keeps non-public launches working when nobody has signed in.
    #[test]
    fn the_log_is_used_when_there_is_no_vrccm_account() {
        assert_eq!(
            preferred_user_id(None, Some("usr_log".into())),
            "usr_log"
        );
        assert_eq!(preferred_user_id(None, None), "");
    }

    /// A malformed value must not be embedded in a launch URL, where VRChat
    /// would reject the whole instance id.
    #[test]
    fn a_malformed_id_is_ignored() {
        assert_eq!(
            preferred_user_id(Some("nonsense".into()), Some("usr_log".into())),
            "usr_log"
        );
        assert_eq!(preferred_user_id(Some("nonsense".into()), None), "");
    }
}
