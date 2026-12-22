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

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdate {
    pub auth_cookie: Option<String>,
    pub two_factor_cookie: Option<String>,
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
    pub has_auth_cookie: bool,
    pub has_two_factor_cookie: bool,
    pub cookie_revision: u64,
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

fn lock_config(state: &AppState) -> Result<std::sync::MutexGuard<'_, Session>, String> {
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

fn cookies_differ(previous: &Config, next: &Config) -> bool {
    previous.auth_cookie != next.auth_cookie || previous.two_factor_cookie != next.two_factor_cookie
}

fn cookies_unchanged(config: &Config, cookies: &Cookies) -> bool {
    config.auth_cookie == cookies.auth && config.two_factor_cookie == cookies.two_factor
}

/// The cached account belongs to a particular saved configuration. Readers of
/// ordinary settings can borrow it, but all writes go through this lock.
pub(crate) struct Session {
    path: std::path::PathBuf,
    config: Config,
    account: Option<Account>,
    revision: u64,
    cookie_revision: u64,
}

impl std::ops::Deref for Session {
    type Target = Config;

    fn deref(&self) -> &Config {
        &self.config
    }
}

struct AuthRequest {
    cookies: Cookies,
    revision: u64,
}

impl Session {
    pub(crate) fn new(path: std::path::PathBuf, config: Config) -> Self {
        Self {
            path,
            config,
            account: None,
            revision: 0,
            cookie_revision: 0,
        }
    }

    fn snapshot(&self) -> AuthRequest {
        AuthRequest {
            cookies: cookies_from(self),
            revision: self.revision,
        }
    }

    // A second explicit auth action supersedes the first even when both
    // started with identical cookies. Passive reads never supersede a write.
    fn begin_auth(&mut self) -> AuthRequest {
        self.revision += 1;
        self.snapshot()
    }

    fn check(&self, request: &AuthRequest) -> Result<(), String> {
        if self.revision != request.revision || !cookies_unchanged(self, &request.cookies) {
            return Err("The VRChat session changed. Try again.".into());
        }
        Ok(())
    }

    fn save_settings(&mut self, next: Config) -> Result<(), String> {
        let changed = cookies_differ(self, &next);
        settings::save(&self.path, &next)
            .map_err(|error| format!("Could not save settings. Please retry: {error}"))?;
        self.config = next;
        if changed {
            self.revision += 1;
            self.cookie_revision += 1;
            self.account = None;
        }
        Ok(())
    }

    fn settings_dto(&self, load_error: Option<String>) -> SettingsDto {
        SettingsDto {
            has_auth_cookie: !self.auth_cookie.is_empty(),
            has_two_factor_cookie: !self.two_factor_cookie.is_empty(),
            cookie_revision: self.cookie_revision,
            tag_maps: self.tag_maps.clone(),
            picture_folders: self.picture_folders.clone(),
            auto_add_worlds: self.auto_add_worlds,
            load_error,
        }
    }

    fn apply_settings(&mut self, update: SettingsUpdate) -> Result<SettingsDto, String> {
        let (auth, two_factor) = settings::cookie_patch(
            update.auth_cookie.as_deref(),
            update.two_factor_cookie.as_deref(),
        );
        let next = Config {
            auth_cookie: auth.unwrap_or_else(|| self.auth_cookie.clone()),
            two_factor_cookie: two_factor.unwrap_or_else(|| self.two_factor_cookie.clone()),
            tag_maps: settings::normalize_tag_maps(update.tag_maps)?,
            picture_folders: settings::normalize_picture_folders(update.picture_folders),
            auto_add_worlds: update.auto_add_worlds,
        };
        self.save_settings(next)?;
        Ok(self.settings_dto(None))
    }

    fn save_cookies(
        &mut self,
        request: &AuthRequest,
        outcome: &api::LoginOutcome,
    ) -> Result<AuthRequest, String> {
        self.check(request)?;
        let mut next = self.config.clone();
        if settings::merge_cookies(
            &mut next.auth_cookie,
            &mut next.two_factor_cookie,
            &outcome.auth_cookie,
            &outcome.two_factor_cookie,
        ) {
            self.save_settings(next)?;
        } else {
            // Even a reused cookie may have entered a new challenge.
            self.revision += 1;
            self.account = None;
        }
        Ok(self.snapshot())
    }

    fn publish_login(
        &mut self,
        request: &AuthRequest,
        account: Account,
    ) -> Result<LoginResult, String> {
        self.check(request)?;
        self.revision += 1;
        self.account = Some(account.clone());
        Ok(LoginResult::signed_in(account, false))
    }

    fn logout(&mut self, request: &AuthRequest) -> Result<(), String> {
        self.check(request)?;
        let mut next = self.config.clone();
        next.auth_cookie.clear();
        self.save_settings(next)?;
        self.account = None;
        Ok(())
    }

    fn finish_logout(
        &self,
        signed_out: &AuthRequest,
        remote: Result<(), api::FetchError>,
    ) -> Result<(), String> {
        self.check(signed_out)?;
        match remote {
            Ok(()) | Err(api::FetchError::Unauthorized) => Ok(()),
            Err(error) => Err(format!(
                "Signed out locally, but could not confirm logout with VRChat: {}",
                error.message()
            )),
        }
    }

    fn finish_lookup(
        &mut self,
        request: &AuthRequest,
        result: Result<(String, String), api::FetchError>,
    ) -> Result<Option<Account>, String> {
        self.check(request)?;
        if self.account.is_some() {
            return Ok(self.account.clone());
        }
        match result {
            Ok((user_id, display_name)) => {
                let account = Account {
                    user_id,
                    display_name,
                };
                self.account = Some(account.clone());
                Ok(Some(account))
            }
            Err(api::FetchError::Unauthorized) => {
                self.logout(request)?;
                Ok(None)
            }
            Err(error) => Err(error.message()),
        }
    }

    fn launch_id(
        &mut self,
        request: &AuthRequest,
        fetched: Option<Result<(String, String), api::FetchError>>,
        from_log: Option<String>,
    ) -> Result<String, String> {
        self.check(request)?;
        if let Some(account) = &self.account {
            return Ok(account.user_id.clone());
        }
        // The webview cannot distinguish a log id from a confirmed account.
        // Its periodic recheck must only cost IPC after a successful lookup.
        if let Some(Ok((user_id, display_name))) = &fetched {
            self.account = Some(Account {
                user_id: user_id.clone(),
                display_name: display_name.clone(),
            });
        }
        Ok(resolve_user_id(fetched, from_log))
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
pub async fn world_thumbnail(
    state: State<'_, AppState>,
    id: String,
    repair: Option<bool>,
) -> Result<Option<String>, String> {
    let repair = repair.unwrap_or(false);
    {
        let connection = lock_db(&state)?;
        if let Some(cached) =
            resolve_world_thumb(&connection, &state.thumbs_dir, &id, None, repair)?
        {
            return Ok(Some(cached));
        }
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
    let pending = state
        .client
        .download_thumbnail(url, &state.thumbs_dir, &id, &cookies)
        .await
        .ok();
    let connection = lock_db(&state)?;
    resolve_world_thumb(&connection, &state.thumbs_dir, &id, pending, repair)
}

fn cached_world_thumb(
    dir: &std::path::Path,
    id: &str,
    saved: Option<&str>,
    repair: bool,
) -> Option<std::path::PathBuf> {
    if !worlds::is_canonical_world_id(id) {
        return None;
    }
    let mut paths = ["jpg", "png", "webp"].map(|ext| dir.join(format!("{id}.{ext}")));
    // Prefer the committed path if a failed switch left two complete files.
    if let Some(index) = paths.iter().position(|path| path.to_str() == saved) {
        paths.swap(0, index);
    }
    paths.into_iter().find(|path| {
        // After a browser error even the committed file can have an intact
        // container but undecodable pixels. Ordinary hits only check the envelope.
        let extension = if repair || saved.is_some_and(|old| path.to_str() != Some(old)) {
            api::validated_thumbnail_extension(path)
        } else {
            api::thumbnail_extension(path)
        };
        extension.is_some_and(|ext| path.extension() == Some(ext.as_ref()))
    })
}

// Recheck after awaiting a visit download: a refresh may have won the race.
// Also finish an interrupted path switch offline, without refreshing metadata.
fn resolve_world_thumb(
    connection: &rusqlite::Connection,
    dir: &std::path::Path,
    id: &str,
    pending: Option<api::PendingThumbnail>,
    repair: bool,
) -> Result<Option<String>, String> {
    if !worlds::is_canonical_world_id(id) {
        return Err("Invalid thumbnail world ID.".into());
    }
    let saved = db::world_thumbnail_path(connection, id)?;
    let cached = cached_world_thumb(dir, id, saved.as_deref(), repair);
    let hit = cached.is_some();
    let Some(path) = cached.or_else(|| pending?.publish(dir, id).ok()) else {
        return Ok(None);
    };
    let value = path.to_string_lossy().into_owned();
    if saved.as_ref().is_some_and(|old| old != &value) {
        db::set_world_thumbnail_path(connection, id, &value)?;
    } else if hit {
        return Ok(Some(value));
    }
    remove_other_thumbnails(connection, dir, id, Some(&path));
    Ok(Some(value))
}

fn remove_other_thumbnails(
    connection: &rusqlite::Connection,
    dir: &std::path::Path,
    id: &str,
    keep: Option<&std::path::Path>,
) {
    // A successful statement can still be rolled back or leave the path unchanged.
    // Cleanup is optional; never remove a file the committed row may still name.
    if !worlds::is_canonical_world_id(id) || !connection.is_autocommit() {
        return;
    }
    let Ok(saved) = db::world_thumbnail_path(connection, id) else {
        return;
    };
    if saved.is_some() && saved.as_deref() != keep.and_then(std::path::Path::to_str) {
        return;
    }
    for extension in ["jpg", "png", "webp", "bin"] {
        let path = dir.join(format!("{id}.{extension}"));
        if Some(path.as_path()) != keep {
            let _ = std::fs::remove_file(path);
        }
    }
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
    store_fetched(&state, &id, &world, thumbnail, &tag_maps)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    pub input: String,
    pub message: String,
    /// A later step (e.g. tag attachment) failed after a library write.
    pub saved: bool,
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
            saved: false,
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
        let fresh = cached
            .as_ref()
            .is_some_and(|world| world.fetch_error.is_none() && world.last_refreshed_at.is_some());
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
                Ok((world, thumbnail)) => store_fetched(&state, id, &world, thumbnail, &tag_maps),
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
                        saved: outcome.code != "cached",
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
                    // refresh_existing persisted the new fetch error.
                    saved: true,
                });
                (false, outcome.message, outcome.world.name, "failed")
            }
            Err(message) => {
                failed.push(ImportFailure {
                    input: id.clone(),
                    message: message.clone(),
                    saved: false,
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

pub(crate) fn attach_import_tags(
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
    let connection = lock_db(&state)?;
    delete_worlds_with_thumbnails(&connection, &state.thumbs_dir, &[id])?;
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
pub fn world_set_note(
    state: State<AppState>,
    id: String,
    note: String,
) -> Result<WorldDto, String> {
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
    let connection = lock_db(&state)?;
    delete_worlds_with_thumbnails(&connection, &state.thumbs_dir, &ids)
}

fn delete_worlds_with_thumbnails(
    connection: &rusqlite::Connection,
    dir: &std::path::Path,
    ids: &[String],
) -> Result<usize, String> {
    // A visit-only cache entry can exist without a library row. Remember which
    // rows we own under the same lock as the delete and post-commit cleanup.
    let present = db::worlds_present(connection, ids)?;
    let deleted = db::delete_worlds(connection, ids)?;
    for (id, existed) in ids.iter().zip(present) {
        if existed {
            remove_other_thumbnails(connection, dir, id, None);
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
                store_fetched(&state, id, &world, thumbnail, &tag_maps).map(|_| ())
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
pub fn tags_summary(
    state: State<AppState>,
    query: SearchQuery,
) -> Result<Vec<db::TagCount>, String> {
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
    Ok(config.settings_dto(load_error))
}

#[tauri::command]
pub fn settings_set(
    app: AppHandle,
    state: State<AppState>,
    update: SettingsUpdate,
) -> Result<SettingsDto, String> {
    let settings = lock_config(&state)?.apply_settings(update)?;
    allow_picture_folders(&app, &settings.picture_folders);
    if let Ok(mut error) = state.config_load_error.lock() {
        *error = None;
    }
    Ok(settings)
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
        Ok((world, thumbnail)) => store_fetched(state, id, &world, thumbnail, &tag_maps),
        Err(error) => finish_with_error(state, id, error.code(), &error.message()),
    }
}

/// World data and its thumbnail. Retries and 429 waits live on the shared client.
async fn fetch_world_and_thumb(
    state: &State<'_, AppState>,
    id: &str,
    cookies: &Cookies,
) -> Result<(MappedWorld, Option<api::PendingThumbnail>), api::FetchError> {
    let world = state.client.fetch_world(id, cookies).await?;
    if world.thumbnail_image_url.is_empty() {
        return Ok((world, None));
    }
    let thumbnail = state
        .client
        .download_thumbnail(
            &world.thumbnail_image_url,
            &state.thumbs_dir,
            &world.id,
            cookies,
        )
        .await
        .ok();
    Ok((world, thumbnail))
}

// Keep publish, the autocommitted path write and retirement under the same
// library lock. A failed rename is a thumbnail miss, not a lost world refresh.
fn save_world_with_thumb(
    connection: &rusqlite::Connection,
    dir: &std::path::Path,
    world: &MappedWorld,
    thumbnail: Option<api::PendingThumbnail>,
    now: &str,
) -> Result<(), String> {
    let path = thumbnail.and_then(|pending| pending.publish(dir, &world.id).ok());
    let value = path.as_ref().map(|path| path.to_string_lossy());
    db::save_mapped(connection, world, value.as_deref(), now)?;
    if let Some(path) = path {
        remove_other_thumbnails(connection, dir, &world.id, Some(&path));
    }
    Ok(())
}

fn store_fetched(
    state: &State<'_, AppState>,
    id: &str,
    world: &MappedWorld,
    thumbnail: Option<api::PendingThumbnail>,
    tag_maps: &[crate::settings::TagMap],
) -> Result<AddOutcome, String> {
    let now = worlds::now_iso();
    let connection = lock_db(state)?;
    if world.id != id {
        db::delete_world(&connection, id)?;
    }
    let stored_id = world.id.clone();
    save_world_with_thumb(&connection, &state.thumbs_dir, world, thumbnail, &now)?;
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

fn can_auto_add_world(enabled: bool, id: &str) -> bool {
    enabled && worlds::is_canonical_world_id(id)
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
    if !can_auto_add_world(enabled, id) {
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
        if store_fetched(&state, id, &world, thumbnail, &tag_maps).is_ok() {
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
pub fn pictures_get(
    state: State<AppState>,
    path: String,
) -> Result<pictures::PictureDetail, String> {
    let connection = lock_db(&state)?;
    pictures::get(&connection, &path)?
        .ok_or_else(|| "That picture is not in the library.".to_string())
}

#[tauri::command]
pub fn world_pictures(
    state: State<AppState>,
    world_id: String,
    limit: Option<usize>,
) -> Result<pictures::WorldPictures, String> {
    let connection = lock_db(&state)?;
    pictures::for_world(&connection, &world_id, limit.unwrap_or(12))
}

#[tauri::command]
pub fn pictures_search(
    state: State<AppState>,
    query: PictureQuery,
) -> Result<Vec<pictures::Picture>, String> {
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
    pictures::get(&connection, &path)?
        .ok_or_else(|| "That picture is not in the library.".to_string())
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
pub async fn picture_upload(state: State<'_, AppState>, path: String) -> Result<String, String> {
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
/// Only query VRChat for a saved session that has not yet been confirmed.
#[tauri::command]
pub async fn own_user_id(state: State<'_, AppState>) -> Result<String, String> {
    let request = {
        let session = lock_config(&state)?;
        if let Some(account) = &session.account {
            return Ok(account.user_id.clone());
        }
        session.snapshot()
    };
    let fetched = if request.cookies.auth.is_empty() {
        None
    } else {
        Some(state.client.fetch_own_user(&request.cookies).await)
    };
    let from_log = if matches!(fetched, Some(Ok(_))) {
        None
    } else {
        let connection = lock_db(&state)?;
        db::meta_get(&connection, crate::watcher::LOCAL_USER_ID_KEY)
            .ok()
            .flatten()
    };
    lock_config(&state)?.launch_id(&request, fetched, from_log)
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

fn resolve_user_id(
    fetched: Option<Result<(String, String), api::FetchError>>,
    from_log: Option<String>,
) -> String {
    let vrccm = match fetched {
        Some(Ok((id, _))) => Some(id),
        Some(Err(error)) => {
            // A dead, offline or rate-limited cookie must not block the log fallback.
            log::debug!(
                "Could not read the VRCCM account; using the log user id: {}",
                error.message()
            );
            None
        }
        None => None,
    };
    preferred_user_id(vrccm, from_log)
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
    fn signed_in(account: Account, remembered: bool) -> Self {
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
    let request = lock_config(&state)?.begin_auth();
    let outcome = state
        .client
        .login(&username, &password, &request.cookies.two_factor)
        .await
        .map_err(|error| error.message())?;
    finish_login(&state, request, outcome).await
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
    let request = lock_config(&state)?.begin_auth();
    let outcome = state
        .client
        .verify_two_factor(kind, &code, &request.cookies)
        .await
        .map_err(|error| error.message())?;
    finish_login(&state, request, outcome).await
}

/// Persist whatever a login produced and work out whether it is complete.
async fn finish_login(
    state: &State<'_, AppState>,
    request: AuthRequest,
    outcome: api::LoginOutcome,
) -> Result<LoginResult, String> {
    let request = lock_config(state)?.save_cookies(&request, &outcome)?;
    if !outcome.requires_two_factor.is_empty() {
        // Keep the challenge cookie so the verify call can present it.
        return Ok(LoginResult::challenge(outcome.requires_two_factor));
    }
    let account = if outcome.user_id.is_empty() {
        // 2FA verification answers `{verified}` rather than a user, so the
        // account still has to be read once now that the cookie is live. The
        // name has to come from here too: dropping it leaves the UI with
        // nothing to show but the raw user id.
        let (user_id, display_name) = state
            .client
            .fetch_own_user(&request.cookies)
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
    lock_config(state)?.publish_login(&request, account)
}

/// Sign out, freeing the session slot VRChat was holding.
#[tauri::command]
pub async fn auth_logout(state: State<'_, AppState>) -> Result<(), String> {
    // Do not revoke a session we failed to forget: the UI can retry the
    // unchanged local session. Releasing the remote slot remains best-effort.
    let (cookies, signed_out) = {
        let mut session = lock_config(&state)?;
        let request = session.begin_auth();
        session.logout(&request)?;
        (request.cookies, session.snapshot())
    };
    let remote = if cookies.auth.is_empty() {
        Ok(())
    } else {
        state.client.logout(&cookies).await
    };
    lock_config(&state)?.finish_logout(&signed_out, remote)
}

/// Who is signed in, checking VRChat once at startup and caching the answer.
///
/// Returns `None` when there is no cookie or VRChat no longer accepts it, which
/// is the signal for the UI to offer a sign-in.
#[tauri::command]
pub async fn auth_account(state: State<'_, AppState>) -> Result<Option<Account>, String> {
    let request = {
        let session = lock_config(&state)?;
        if session.account.is_some() || session.auth_cookie.is_empty() {
            return Ok(session.account.clone());
        }
        session.snapshot()
    };
    let result = state.client.fetch_own_user(&request.cookies).await;
    lock_config(&state)?.finish_lookup(&request, result)
}

#[tauri::command]
pub fn presence_get(state: State<AppState>) -> Option<crate::watcher::Presence> {
    state
        .presence
        .lock()
        .ok()
        .and_then(|presence| presence.clone())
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

#[tauri::command]
pub async fn vrcx_world_favorites(
    window: tauri::WebviewWindow,
    browse: bool,
) -> Result<Option<vrcx::WorldFavorites>, String> {
    use tauri_plugin_dialog::DialogExt;

    tokio::task::spawn_blocking(move || {
        let path = if browse {
            let Some(file) = window
                .dialog()
                .file()
                .set_parent(&window)
                .add_filter("SQLite database", &["sqlite3", "sqlite", "db"])
                .blocking_pick_file()
            else {
                return Ok(None);
            };
            Some(file.into_path().map_err(|error| error.to_string())?)
        } else {
            None
        };
        vrcx::world_favorites(path.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// What an import would do, without doing it.
#[tauri::command]
pub fn vrcx_preview(
    state: State<AppState>,
    path: Option<String>,
) -> Result<vrcx::VrcxPreview, String> {
    let connection = lock_db(&state)?;
    vrcx::preview(&connection, path.as_deref())
}

#[tauri::command]
pub fn vrcx_import(
    state: State<AppState>,
    path: Option<String>,
) -> Result<vrcx::VrcxReport, String> {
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
pub fn visits_recent(
    state: State<AppState>,
    limit: Option<usize>,
    all: Option<bool>,
) -> Result<Vec<db::RecentVisit>, String> {
    let connection = lock_db(&state)?;
    db::recent_visits(&connection, recent_visit_limit(limit, all))
}

fn recent_visit_limit(limit: Option<usize>, all: Option<bool>) -> Option<usize> {
    (!all.unwrap_or(false)).then_some(limit.unwrap_or(20))
}

#[test]
fn recent_visit_limit_requires_explicit_all() {
    assert_eq!(recent_visit_limit(None, None), Some(20));
    assert_eq!(recent_visit_limit(Some(5), Some(false)), Some(5));
    assert_eq!(recent_visit_limit(None, Some(true)), None);
    assert_eq!(recent_visit_limit(Some(5), Some(true)), None);
}

/// Render the newest screenshot through the VR receipt renderer and return the
/// PNG path.
///
/// `path` renders a specific picture instead of the newest one, which is what
/// the gallery passes when previewing a chosen shot.
///
/// The panel is rendered, written beside the database for inspection, and
/// pushed to OpenVR. The PNG is written when no headset accepts the panel;
/// `overlay` says whether one did, so the UI can tell "rendered" from "showing
/// in your headset".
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
            log::warn!(
                "adding {} failed: {} {}",
                next.world_id,
                result.code,
                result.message
            );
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
fn republish(receipt: &vr::Receipt, photo: Option<&std::path::Path>) {
    if vr::openvr::republish(receipt, photo).is_none() {
        log::debug!("no headset took the updated panel");
    }
}

/// What this build can do, so the UI can hide actions that would fail.
///
/// The overlay is always compiled in, so `vr` is always true. `steamvr` is
/// whether the runtime was found on this machine. A missing runtime still
/// leaves the PNG preview.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Always true: the SteamVR overlay is part of every build.
    pub vr: bool,
    /// Whether the SteamVR runtime was found on this machine. False does not
    /// stop the PNG preview from working.
    pub steamvr: bool,
}

#[tauri::command]
pub fn capabilities() -> Capabilities {
    Capabilities {
        vr: true,
        steamvr: vr::openvr::runtime_available(),
    }
}

/// Open the log folder, so a user can attach the log to a bug report.
#[tauri::command]
pub fn logs_open(app: AppHandle) -> Result<String, String> {
    logging::open_log_dir(app)
}

/// How the SteamVR overlay is doing, for a status line in the UI.
#[tauri::command]
pub fn vr_overlay_status() -> vr::openvr::Status {
    vr::openvr::status()
}

pub async fn index_pictures_startup(
    app: &AppHandle,
    state: &AppState,
) -> Result<pictures::IndexReport, String> {
    index_pictures(app, state, IndexRun::Startup).await
}

async fn index_pictures(
    app: &AppHandle,
    state: &AppState,
    run: IndexRun,
) -> Result<pictures::IndexReport, String> {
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
mod thumbnail_tests {
    use super::*;
    use api::thumbnail_fixture::{image_bytes, scratch};
    use image::ImageFormat::{Jpeg, Png, WebP};
    use worlds::SAMPLE_WORLD_ID as ID;

    fn world() -> MappedWorld {
        worlds::parse_api_json(&format!(r#"{{"id":"{ID}","name":"Fixture"}}"#)).unwrap()
    }

    #[test]
    fn auto_add_accepts_only_exact_canonical_keys() {
        assert!(can_auto_add_world(true, ID));
        assert!(!can_auto_add_world(false, ID));
        for bad in [
            "",
            "wrld_x",
            &format!("{ID}:42"),
            &format!("prefix/{ID}"),
            &ID.to_uppercase(),
        ] {
            assert!(!can_auto_add_world(true, bad));
        }
    }

    #[test]
    fn invalid_keys_cannot_read_or_remove_a_cache_file() {
        let dir = scratch("invalid-cache");
        let db = db::open_memory().unwrap();
        let unrelated = dir.0.join("unrelated.png");
        std::fs::write(&unrelated, image_bytes(Png, 2)).unwrap();
        assert_eq!(cached_world_thumb(&dir.0, "unrelated", None, false), None);
        assert!(resolve_world_thumb(&db, &dir.0, "unrelated", None, true).is_err());
        remove_other_thumbnails(&db, &dir.0, "unrelated", None);
        assert!(unrelated.is_file());
    }

    #[test]
    fn deleting_absent_and_malformed_keys_preserves_unrelated_files() {
        let dir = scratch("delete-keys");
        let db = db::open_memory().unwrap();
        let absent = "wrld_00000000-0000-4000-8000-000000000002";
        let visit = dir.0.join(format!("{absent}.png"));
        let unrelated = dir.0.join("unrelated.png");
        let saved = dir.0.join(format!("{ID}.png"));
        for file in [&visit, &unrelated, &saved] {
            std::fs::write(file, image_bytes(Png, 2)).unwrap();
        }
        db::save_mapped(&db, &world(), saved.to_str(), "first").unwrap();
        db::ensure_stub(&db, "unrelated", "Legacy", "first").unwrap();
        assert_eq!(
            delete_worlds_with_thumbnails(&db, &dir.0, &[absent.into()]).unwrap(),
            0
        );
        assert!(visit.is_file());
        let ids = [absent.into(), ID.into(), "unrelated".into()];
        assert_eq!(delete_worlds_with_thumbnails(&db, &dir.0, &ids).unwrap(), 2);
        assert!(!saved.exists());
        assert!(visit.is_file() && unrelated.is_file());
    }

    #[test]
    fn a_staged_thumbnail_cannot_be_published_for_a_different_key() {
        let dir = scratch("wrong-key");
        let db = db::open_memory().unwrap();
        let other = "wrld_00000000-0000-4000-8000-000000000002";
        for id in ["unrelated", other] {
            let pending = api::stage_thumbnail(&dir.0, ID, &image_bytes(Png, 2)).unwrap();
            let result = resolve_world_thumb(&db, &dir.0, id, Some(pending), false);
            assert!(result.unwrap_or(None).is_none());
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
        }
    }

    #[test]
    fn cache_skips_empty_mismatched_and_signature_only_files() {
        let dir = scratch("lookup");
        let path = dir.0.join(format!("{ID}.jpg"));
        for bad in [
            vec![],
            b"not an image".to_vec(),
            image_bytes(Png, 2),
            image_bytes(Jpeg, 2)[..12].to_vec(),
        ] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(cached_world_thumb(&dir.0, ID, None, false), None);
        }
        let valid = dir.0.join(format!("{ID}.webp"));
        std::fs::write(&valid, image_bytes(WebP, 2)).unwrap();
        assert_eq!(cached_world_thumb(&dir.0, ID, None, false), Some(valid));
    }

    #[test]
    fn failed_db_switch_preserves_the_committed_extension() {
        let dir = scratch("db-failure");
        let db = db::open_memory().unwrap();
        let world = world();
        let old = dir.0.join(format!("{ID}.jpg"));
        let bytes = image_bytes(Jpeg, 2);
        std::fs::write(&old, &bytes).unwrap();
        db::save_mapped(&db, &world, old.to_str(), "first").unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_path BEFORE UPDATE OF thumbnail_path ON worlds
            BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )
        .unwrap();
        let pending = api::stage_thumbnail(&dir.0, ID, &image_bytes(Png, 3)).unwrap();
        assert!(save_world_with_thumb(&db, &dir.0, &world, Some(pending), "next").is_err());
        assert_eq!(
            db::load_world(&db, ID)
                .unwrap()
                .unwrap()
                .thumbnail_path
                .as_deref(),
            old.to_str()
        );
        assert_eq!(std::fs::read(&old).unwrap(), bytes);
    }

    #[test]
    fn an_uncommitted_path_cannot_retire_the_previous_file() {
        let dir = scratch("rollback");
        let db = db::open_memory().unwrap();
        let old = dir.0.join(format!("{ID}.png"));
        std::fs::write(&old, image_bytes(Png, 2)).unwrap();
        db::save_mapped(&db, &world(), old.to_str(), "first").unwrap();
        let pending = api::stage_thumbnail(&dir.0, ID, &image_bytes(Jpeg, 3)).unwrap();
        let tx = db.unchecked_transaction().unwrap();
        save_world_with_thumb(&tx, &dir.0, &world(), Some(pending), "next").unwrap();
        tx.rollback().unwrap();
        assert!(old.is_file());
        let cached = resolve_world_thumb(&db, &dir.0, ID, None, false).unwrap();
        assert_eq!(cached.as_deref(), old.to_str());
    }

    #[test]
    fn cleanup_requires_the_new_path_to_have_actually_been_stored() {
        let dir = scratch("ignored");
        let db = db::open_memory().unwrap();
        let old = dir.0.join(format!("{ID}.jpg"));
        std::fs::write(&old, image_bytes(Jpeg, 2)).unwrap();
        db::save_mapped(&db, &world(), old.to_str(), "first").unwrap();
        db.execute_batch(
            "CREATE TRIGGER ignore_path BEFORE UPDATE OF thumbnail_path ON worlds
             BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        let pending = api::stage_thumbnail(&dir.0, ID, &image_bytes(Png, 3)).unwrap();
        save_world_with_thumb(&db, &dir.0, &world(), Some(pending), "next").unwrap();
        assert_eq!(
            db::world_thumbnail_path(&db, ID).unwrap().as_deref(),
            old.to_str()
        );
        assert!(old.is_file());
    }

    fn broken_png() -> Vec<u8> {
        let mut bytes = image_bytes(Png, 2);
        let data = bytes.windows(4).position(|s| s == b"IDAT").unwrap();
        bytes[data + 4] ^= 0xff;
        bytes
    }

    #[test]
    fn browser_repair_skips_corrupt_saved_pixels_and_commits_the_valid_alternate() {
        let dir = scratch("saved-pixels");
        let db = db::open_memory().unwrap();
        let saved = dir.0.join(format!("{ID}.png"));
        let alternate = dir.0.join(format!("{ID}.webp"));
        std::fs::write(&saved, broken_png()).unwrap();
        std::fs::write(&alternate, image_bytes(WebP, 2)).unwrap();
        db::save_mapped(&db, &world(), saved.to_str(), "first").unwrap();

        let ordinary = resolve_world_thumb(&db, &dir.0, ID, None, false).unwrap();
        assert_eq!(ordinary.as_deref(), saved.to_str());
        let repaired = resolve_world_thumb(&db, &dir.0, ID, None, true).unwrap();
        assert_eq!(repaired.as_deref(), alternate.to_str());
        assert_eq!(db::world_thumbnail_path(&db, ID).unwrap(), repaired);
        assert!(alternate.is_file() && !saved.exists());
    }

    #[test]
    fn browser_repair_rechecks_pixels_before_publishing_a_same_path_download() {
        let dir = scratch("repair-recheck");
        let db = db::open_memory().unwrap();
        let saved = dir.0.join(format!("{ID}.png"));
        std::fs::write(&saved, broken_png()).unwrap();
        db::save_mapped(&db, &world(), saved.to_str(), "first").unwrap();
        let bytes = image_bytes(Png, 3);
        let pending = api::stage_thumbnail(&dir.0, ID, &bytes).unwrap();
        let repaired = resolve_world_thumb(&db, &dir.0, ID, Some(pending), true).unwrap();
        assert_eq!(repaired.as_deref(), saved.to_str());
        assert_eq!(std::fs::read(saved).unwrap(), bytes);
    }

    #[test]
    fn offline_repair_does_not_promote_broken_pixels_over_a_valid_alternative() {
        let dir = scratch("repair");
        let db = db::open_memory().unwrap();
        let missing = dir.0.join(format!("{ID}.jpg"));
        db::save_mapped(&db, &world(), missing.to_str(), "first").unwrap();
        std::fs::write(dir.0.join(format!("{ID}.png")), broken_png()).unwrap();
        let valid = dir.0.join(format!("{ID}.webp"));
        std::fs::write(&valid, image_bytes(WebP, 2)).unwrap();
        let path = resolve_world_thumb(&db, &dir.0, ID, None, false).unwrap();
        assert_eq!(path.as_deref(), valid.to_str());
        assert!(valid.is_file());
    }

    #[test]
    fn a_visit_only_download_cleans_legacy_files_without_adding_a_world() {
        let dir = scratch("unsaved");
        let db = db::open_memory().unwrap();
        let legacy = dir.0.join(format!("{ID}.bin"));
        std::fs::write(&legacy, b"not an image").unwrap();
        let pending = api::stage_thumbnail(&dir.0, ID, &image_bytes(Png, 2)).unwrap();
        let path = resolve_world_thumb(&db, &dir.0, ID, Some(pending), false).unwrap();
        assert_eq!(path.as_deref(), dir.0.join(format!("{ID}.png")).to_str());
        assert!(!legacy.exists());
        assert!(!db::world_exists(&db, ID).unwrap());
    }

    #[test]
    fn offline_retry_repairs_a_missing_saved_path_from_the_cache() {
        let dir = scratch("offline");
        let db = db::open_memory().unwrap();
        let old = dir.0.join(format!("{ID}.jpg"));
        db::save_mapped(&db, &world(), old.to_str(), "first").unwrap();
        std::fs::write(&old, b"incomplete").unwrap();
        let valid = dir.0.join(format!("{ID}.png"));
        let pending = api::stage_thumbnail(&dir.0, ID, &image_bytes(Png, 3)).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_path BEFORE UPDATE OF thumbnail_path ON worlds
            BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )
        .unwrap();
        assert!(resolve_world_thumb(&db, &dir.0, ID, Some(pending), true).is_err());
        assert!(old.is_file() && valid.is_file());
        assert_eq!(
            db::world_thumbnail_path(&db, ID).unwrap().as_deref(),
            old.to_str()
        );
        db.execute_batch("DROP TRIGGER reject_path").unwrap();
        let path = resolve_world_thumb(&db, &dir.0, ID, None, false).unwrap();
        assert_eq!(path.as_deref(), valid.to_str());
        let saved = db::load_world(&db, ID).unwrap().unwrap();
        assert_eq!(saved.thumbnail_path.as_deref(), valid.to_str());
        assert_eq!(saved.last_refreshed_at.as_deref(), Some("first"));
        assert!(!old.exists());
    }

    #[test]
    fn a_late_visit_download_defers_to_a_concurrent_library_refresh() {
        let dir = scratch("visit");
        let db = db::open_memory().unwrap();
        let stale = api::stage_thumbnail(&dir.0, ID, &image_bytes(Jpeg, 2)).unwrap();
        let current = dir.0.join(format!("{ID}.png"));
        std::fs::write(&current, image_bytes(Png, 3)).unwrap();
        db::save_mapped(&db, &world(), current.to_str(), "current").unwrap();
        let resolved = resolve_world_thumb(&db, &dir.0, ID, Some(stale), true).unwrap();
        assert_eq!(resolved.as_deref(), current.to_str());
        assert!(current.is_file());
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn overlapping_downloads_cannot_commit_a_deleted_path() {
        let dir = scratch("db-overlap");
        let db = db::open_memory().unwrap();
        let world = world();
        let a = api::stage_thumbnail(&dir.0, ID, &image_bytes(Jpeg, 2)).unwrap();
        let b = api::stage_thumbnail(&dir.0, ID, &image_bytes(Png, 3)).unwrap();
        let first = dir.0.join(format!("{ID}.jpg"));
        let second = dir.0.join(format!("{ID}.png"));
        save_world_with_thumb(&db, &dir.0, &world, Some(a), "first").unwrap();
        assert!(first.is_file());
        assert_eq!(
            db::world_thumbnail_path(&db, ID).unwrap().as_deref(),
            first.to_str()
        );
        save_world_with_thumb(&db, &dir.0, &world, Some(b), "second").unwrap();
        assert!(!first.exists());
        assert!(second.is_file());
        assert_eq!(
            db::world_thumbnail_path(&db, ID).unwrap().as_deref(),
            second.to_str()
        );
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> (Scratch, Session) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "vrccm-auth-{}-{stamp}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&path).unwrap();
        let config = Config {
            auth_cookie: "first".into(),
            two_factor_cookie: "device".into(),
            picture_folders: vec![],
            tag_maps: vec![],
            auto_add_worlds: false,
        };
        let file = path.join("config.json");
        settings::save(&file, &config).unwrap();
        (Scratch(path), Session::new(file, config))
    }

    fn account() -> Account {
        Account {
            user_id: "usr_first".into(),
            display_name: "First".into(),
        }
    }

    fn edit(session: &mut Session, auth: &str) {
        let mut next = session.config.clone();
        next.auth_cookie = auth.into();
        session.save_settings(next).unwrap();
    }

    fn outcome(auth: &str, device: &str) -> api::LoginOutcome {
        api::LoginOutcome {
            user_id: String::new(),
            display_name: String::new(),
            requires_two_factor: vec![],
            auth_cookie: auth.into(),
            two_factor_cookie: device.into(),
        }
    }

    #[test]
    fn settings_ipc_returns_status_not_cookie_values() {
        let (_scratch, mut session) = fixture();
        let before = serde_json::to_value(session.settings_dto(None)).unwrap();
        assert_eq!(before["hasAuthCookie"], true);
        assert_eq!(before["hasTwoFactorCookie"], true);
        assert!(before.get("authCookie").is_none());
        assert!(before.get("twoFactorCookie").is_none());

        let patch =
            serde_json::from_value(serde_json::json!({ "authCookie": " replacement " })).unwrap();
        let after = serde_json::to_value(session.apply_settings(patch).unwrap()).unwrap();
        assert_eq!(after["hasAuthCookie"], true);
        assert_ne!(after["cookieRevision"], before["cookieRevision"]);
        assert!(after.get("authCookie").is_none());
        assert!(after.get("twoFactorCookie").is_none());
        assert_eq!(session.auth_cookie, "replacement");
        assert_eq!(session.two_factor_cookie, "device");
    }

    #[test]
    fn settings_save_without_cookie_fields_preserves_current_credentials() {
        let (_scratch, mut session) = fixture();
        let clear = serde_json::from_value(serde_json::json!({ "authCookie": "" })).unwrap();
        let signed_out = session.apply_settings(clear).unwrap();
        assert!(!signed_out.has_auth_cookie);
        let update = serde_json::from_value(serde_json::json!({ "autoAddWorlds": true })).unwrap();
        let after = session.apply_settings(update).unwrap();
        assert!(!after.has_auth_cookie);
        assert!(after.has_two_factor_cookie);
        assert_eq!(after.cookie_revision, signed_out.cookie_revision);
        let stored = settings::load(&session.path).unwrap();
        assert!(stored.auto_add_worlds);
        assert!(stored.auth_cookie.is_empty());
        assert_eq!(stored.two_factor_cookie, "device");
    }

    #[test]
    fn delayed_login_and_verification_cannot_overwrite_manual_edits() {
        for reply in [outcome("late", ""), outcome("", "late")] {
            let (_dir, mut session) = fixture();
            let request = session.begin_auth();
            edit(&mut session, "second");
            assert!(session.save_cookies(&request, &reply).is_err());
            assert_eq!(session.auth_cookie, "second");
            assert_eq!(session.two_factor_cookie, "device");
            assert_eq!(settings::load(&session.path).unwrap(), session.config);
        }
    }

    #[test]
    fn newer_auth_wins_even_before_cookies_change() {
        let (_dir, mut session) = fixture();
        let older = session.begin_auth();
        let newer = session.begin_auth();
        assert!(session.save_cookies(&older, &outcome("late", "")).is_err());
        session
            .save_cookies(&newer, &outcome("second", ""))
            .unwrap();
        assert_eq!(session.auth_cookie, "second");
    }

    #[test]
    fn a_challenge_invalidates_the_cached_account_and_preserves_other_settings() {
        let (_dir, mut session) = fixture();
        session.account = Some(account());
        let request = session.begin_auth();
        let mut next = session.config.clone();
        next.auto_add_worlds = true;
        session.save_settings(next).unwrap();
        let mut challenge = outcome("challenge", "");
        challenge.requires_two_factor.push("totp".into());
        session.save_cookies(&request, &challenge).unwrap();
        assert!(session.account.is_none());
        assert!(session.auto_add_worlds);
        assert_eq!(session.two_factor_cookie, "device");
    }

    #[test]
    fn post_verification_account_cannot_publish_after_an_edit() {
        let (_dir, mut session) = fixture();
        let request = session.begin_auth();
        let request = session
            .save_cookies(&request, &outcome("", "verified"))
            .unwrap();
        edit(&mut session, "second");
        assert!(session.publish_login(&request, account()).is_err());
        assert!(session.account.is_none());
    }

    #[test]
    fn a_delayed_logout_does_not_clear_new_credentials() {
        let (_dir, mut session) = fixture();
        let request = session.begin_auth();
        edit(&mut session, "second");
        assert!(session.logout(&request).is_err());
        assert_eq!(settings::load(&session.path).unwrap().auth_cookie, "second");
    }

    #[test]
    fn failed_remote_logout_reports_local_success_without_replaying_the_cookie() {
        let (_dir, mut session) = fixture();
        let request = session.begin_auth();
        session.logout(&request).unwrap();
        let signed_out = session.snapshot();
        let failure = Err(api::FetchError::RateLimited);
        assert!(session.finish_logout(&signed_out, failure).is_err());
        assert!(session.auth_cookie.is_empty());
        assert!(settings::load(&session.path)
            .unwrap()
            .auth_cookie
            .is_empty());
        edit(&mut session, "second");
        assert!(session.finish_logout(&signed_out, Ok(())).is_err());
        assert_eq!(session.auth_cookie, "second");
    }

    #[test]
    fn a_failed_login_write_does_not_publish_or_lose_the_previous_account() {
        let (_dir, mut session) = fixture();
        session.account = Some(account());
        let blocker = session.path.with_extension("json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        let request = session.begin_auth();
        let reply = outcome("second", "other");
        assert!(session.save_cookies(&request, &reply).is_err());
        assert_eq!(session.config, settings::load(&session.path).unwrap());
        assert_eq!(session.account.as_ref().unwrap().user_id, "usr_first");
        std::fs::remove_dir(blocker).unwrap();
        let current = session.save_cookies(&request, &reply).unwrap();
        assert!(session.account.is_none());
        assert_eq!(current.cookies.auth, "second");
        assert_eq!(current.cookies.two_factor, "other");
        let second = Account {
            user_id: "usr_second".into(),
            display_name: "Second".into(),
        };
        session.publish_login(&current, second).unwrap();
        assert_eq!(session.account.as_ref().unwrap().user_id, "usr_second");
    }

    #[test]
    fn a_failed_replace_does_not_leave_a_credential_file_behind() {
        let (dir, session) = fixture();
        let target = dir.0.join("blocked.json");
        std::fs::create_dir(&target).unwrap();
        assert!(settings::save(&target, &session.config).is_err());
        assert!(!target.with_extension("json.tmp").exists());
    }

    #[test]
    fn stale_launch_cannot_return_the_previous_account() {
        let (_dir, mut session) = fixture();
        let request = session.snapshot();
        edit(&mut session, "second");
        let old = Some(Ok(("usr_first".into(), String::new())));
        assert_ne!(
            session.launch_id(&request, old, None).unwrap_or_default(),
            "usr_first"
        );
    }

    #[test]
    fn a_lookup_cannot_publish_or_revoke_across_an_aba_edit() {
        let (_dir, mut session) = fixture();
        let request = session.snapshot();
        edit(&mut session, "second");
        edit(&mut session, "first");
        let old = Ok(("usr_first".into(), String::new()));
        let _ = session.finish_lookup(&request, old);
        assert!(session.account.is_none());
        let _ = session.finish_lookup(&request, Err(api::FetchError::Unauthorized));
        assert_eq!(session.auth_cookie, "first");
    }

    #[test]
    fn launch_lookup_caches_only_success_not_offline_fallback() {
        let (_dir, mut session) = fixture();
        let request = session.snapshot();
        let offline = Some(Err(api::FetchError::RateLimited));
        assert_eq!(
            session
                .launch_id(&request, offline, Some("usr_log".into()))
                .unwrap(),
            "usr_log"
        );
        assert!(session.account.is_none());
        let ok = Some(Ok(("usr_first".into(), "First".into())));
        assert_eq!(session.launch_id(&request, ok, None).unwrap(), "usr_first");
        assert_eq!(session.account.unwrap().display_name, "First");
    }

    #[test]
    fn logout_write_failure_is_consistent_and_retryable() {
        let (_dir, mut session) = fixture();
        session.account = Some(account());
        let blocker = session.path.with_extension("json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        let request = session.begin_auth();
        assert!(session.logout(&request).is_err());
        assert_eq!(session.config, settings::load(&session.path).unwrap());
        assert!(session.account.is_some());
        std::fs::remove_dir(blocker).unwrap();
        let retry = session.begin_auth();
        session.logout(&retry).unwrap();
        assert!(session.auth_cookie.is_empty());
        assert!(session.account.is_none());
        assert_eq!(session.two_factor_cookie, "device");
        assert_eq!(session.config, settings::load(&session.path).unwrap());
    }

    #[test]
    fn unauthorized_cleanup_reports_write_failure_and_can_retry() {
        let (_dir, mut session) = fixture();
        let blocker = session.path.with_extension("json.tmp");
        std::fs::create_dir(&blocker).unwrap();
        let request = session.snapshot();
        assert!(session
            .finish_lookup(&request, Err(api::FetchError::Unauthorized))
            .is_err());
        assert_eq!(session.auth_cookie, "first");
        std::fs::remove_dir(blocker).unwrap();
        assert!(session
            .finish_lookup(&request, Err(api::FetchError::Unauthorized))
            .unwrap()
            .is_none());
        assert!(settings::load(&session.path)
            .unwrap()
            .auth_cookie
            .is_empty());
    }
}

#[cfg(test)]
mod bulk_tests {
    use super::*;

    #[test]
    fn import_reports_a_committed_world_separately_from_success_counts() {
        let report = ImportReport {
            added: 0,
            updated: 0,
            duplicates: 0,
            cancelled: false,
            failed: vec![ImportFailure {
                input: worlds::SAMPLE_WORLD_ID.into(),
                message: "Saved, but the tags were not applied.".into(),
                saved: true,
            }],
        };
        let value = serde_json::to_value(report).unwrap();
        assert_eq!(value["failed"][0]["saved"], true);
        assert_eq!(value["added"], 0);
    }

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
        assert_eq!(preferred_user_id(None, Some("usr_log".into())), "usr_log");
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

    #[test]
    fn a_manual_cookie_edit_is_detected() {
        let old = Config::default();
        let mut next = old.clone();
        assert!(!cookies_differ(&old, &next));
        next.auth_cookie = "auth".into();
        assert!(cookies_differ(&old, &next));
        next.auth_cookie.clear();
        assert!(!cookies_differ(&old, &next));
        next.two_factor_cookie = "device".into();
        assert!(cookies_differ(&old, &next));
    }

    #[test]
    fn a_stale_account_lookup_does_not_apply_to_a_new_cookie() {
        let config = Config {
            auth_cookie: "new_cookie".into(),
            ..Config::default()
        };
        let stale = Cookies {
            auth: "old_cookie".into(),
            two_factor: String::new(),
        };
        assert!(!cookies_unchanged(&config, &stale));
        let current = cookies_from(&config);
        assert!(cookies_unchanged(&config, &current));
    }

    #[test]
    fn a_failed_account_lookup_still_uses_the_log_id() {
        let offline = Some(Err(api::FetchError::Other(
            "Could not reach VRChat: timed out".into(),
        )));
        assert_eq!(resolve_user_id(offline, Some("usr_log".into())), "usr_log");
        let signed_in = Some(Ok(("usr_vrccm".into(), "Tea".into())));
        assert_eq!(
            resolve_user_id(signed_in, Some("usr_log".into())),
            "usr_vrccm"
        );
        assert_eq!(resolve_user_id(None, Some("usr_log".into())), "usr_log");
        assert_eq!(resolve_user_id(None, None), "");
    }
}
