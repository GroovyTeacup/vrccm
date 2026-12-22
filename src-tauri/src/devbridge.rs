//! A loopback HTTP bridge over the Tauri command surface, for development.
//!
//! The frontend talks to Rust exclusively through `invoke`, which only exists
//! inside a Tauri webview (`window.__TAURI_INTERNALS__`). Opening the Vite dev
//! server in an ordinary browser therefore renders a UI with no data, and
//! browser tooling cannot crawl the app.
//!
//! With the `devbridge` feature on, the same commands are also reachable over
//! `POST /invoke`, and image paths over `GET /file`, so the real frontend runs
//! in a real browser against the real database.
//!
//! This is deliberately not a general-purpose server:
//!
//! * It binds `127.0.0.1` only, so nothing off the machine can reach it.
//! * It requires a bearer token, because any local process can talk to a
//!   loopback port, and this surface can read and mutate the library and run
//!   authenticated VRChat commands. Never run it with a guessable token or
//!   enable the feature in a release build.
//! * `GET /file` is restricted to the configured picture folders and the
//!   thumbnail directory, so it cannot be used to read arbitrary files.
//!
//! Tauri's `InvokeMessage` has no public constructor, so `generate_handler!`
//! cannot be reused and the commands are dispatched by hand. The
//! `dispatch_covers_every_command` test keeps this list and the registered one
//! in sync.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::commands;
use crate::AppState;

/// Default port. 1420 is Vite and 1421 is Vite's HMR socket.
const DEFAULT_PORT: u16 = 1422;

/// Start the bridge on its own thread.
///
/// `tiny_http` blocks, so the server owns a dedicated thread rather than a Tokio
/// task; commands that are async are driven with `block_on` per request. A
/// missing token disables the bridge instead of starting it unprotected.
pub fn spawn(app: AppHandle) {
    let token = match std::env::var("VRCCM_DEV_BRIDGE_TOKEN") {
        Ok(token) if !token.trim().is_empty() => token,
        _ => {
            log::warn!(
                "devbridge: VRCCM_DEV_BRIDGE_TOKEN is not set; the bridge is disabled. \
                 Start it with `node scripts/dev-bridge.mjs`."
            );
            return;
        }
    };
    let port = std::env::var("VRCCM_DEV_BRIDGE_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_PORT);

    let spawned = std::thread::Builder::new()
        .name("vrccm-devbridge".into())
        .spawn(move || serve(app, token, port));
    if let Err(error) = spawned {
        log::error!("devbridge: could not start the server thread: {error}");
    }
}

fn serve(app: AppHandle, token: String, port: u16) {
    let server = match tiny_http::Server::http(("127.0.0.1", port)) {
        Ok(server) => server,
        Err(error) => {
            log::error!("devbridge: could not bind 127.0.0.1:{port}: {error}");
            return;
        }
    };
    log::info!("devbridge listening on http://127.0.0.1:{port}");

    let token = Arc::new(token);
    for request in server.incoming_requests() {
        if let Err(error) = handle(&app, &token, request) {
            log::warn!("devbridge: request failed: {error}");
        }
    }
}

fn handle(app: &AppHandle, token: &str, mut request: tiny_http::Request) -> std::io::Result<()> {
    // The frontend runs on the Vite origin, so every call here is cross-origin.
    // `Authorization` is not a CORS-safelisted header, so `/invoke` is always
    // preflighted.
    let allow = [
        tiny_http::Header::from_bytes("Access-Control-Allow-Origin", "*").unwrap(),
        tiny_http::Header::from_bytes(
            "Access-Control-Allow-Headers",
            "authorization, content-type",
        )
        .unwrap(),
        tiny_http::Header::from_bytes("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            .unwrap(),
    ];

    if request.method() == &tiny_http::Method::Options {
        let mut response = tiny_http::Response::empty(204);
        for header in allow {
            response.add_header(header);
        }
        return request.respond(response);
    }

    let url = request.url().to_string();
    let (path, query) = match url.split_once('?') {
        Some((path, query)) => (path, query),
        None => (url.as_str(), ""),
    };

    match (request.method(), path) {
        (tiny_http::Method::Post, "/invoke") => {
            if !authorized(request.headers(), token) {
                return respond_json(request, 401, json!({ "error": "bad token" }), &allow);
            }
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body)?;
            let payload: Value = match serde_json::from_str(&body) {
                Ok(value) => value,
                Err(error) => {
                    let message = format!("bad JSON body: {error}");
                    return respond_json(request, 400, json!({ "error": message }), &allow);
                }
            };
            let cmd = payload
                .get("cmd")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = payload.get("args").cloned().unwrap_or_else(|| json!({}));
            match dispatch(app, cmd, &args) {
                Ok(value) => respond_json(request, 200, value, &allow),
                Err(error) => respond_json(request, 400, json!({ "error": error }), &allow),
            }
        }
        (tiny_http::Method::Get, "/file") => {
            // An `<img>` cannot send an Authorization header, so this one
            // endpoint takes the token in the query string.
            let params = parse_query(query);
            if params.get("token").map(String::as_str) != Some(token) {
                return respond_json(request, 401, json!({ "error": "bad token" }), &allow);
            }
            let path = params.get("path").cloned().unwrap_or_default();
            match read_allowed_file(app, &path) {
                Ok(bytes) => {
                    let mut response =
                        tiny_http::Response::from_data(bytes).with_header(content_type(&path));
                    response.add_header(allow[0].clone());
                    request.respond(response)
                }
                Err(error) => respond_json(request, 404, json!({ "error": error }), &allow),
            }
        }
        _ => respond_json(request, 404, json!({ "error": "not found" }), &allow),
    }
}

fn respond_json(
    request: tiny_http::Request,
    status: u16,
    body: Value,
    allow: &[tiny_http::Header],
) -> std::io::Result<()> {
    let body = serde_json::to_string(&body).unwrap_or_else(|_| "{}".into());
    let mut response = tiny_http::Response::from_string(body)
        .with_status_code(status)
        .with_header(content_type("json"));
    for header in allow {
        response.add_header(header.clone());
    }
    request.respond(response)
}

fn content_type(path: &str) -> tiny_http::Header {
    let extension = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let kind = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "json" => "application/json",
        _ => "application/octet-stream",
    };
    tiny_http::Header::from_bytes("Content-Type", kind).unwrap()
}

fn authorized(headers: &[tiny_http::Header], token: &str) -> bool {
    headers.iter().any(|header| {
        header.field.equiv("Authorization")
            && header
                .value
                .as_str()
                .strip_prefix("Bearer ")
                .is_some_and(|value| value == token)
    })
}

fn parse_query(query: &str) -> std::collections::HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (percent_decode(key), percent_decode(value)))
        .collect()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Read a file, but only from a folder the library already reads from.
fn read_allowed_file(app: &AppHandle, requested: &str) -> Result<Vec<u8>, String> {
    if requested.is_empty() {
        return Err("missing path".into());
    }
    let canonical = PathBuf::from(requested)
        .canonicalize()
        .map_err(|error| format!("{requested}: {error}"))?;
    if !canonical.is_file() {
        return Err(format!("{requested}: not a file"));
    }

    if app.asset_protocol_scope().is_forbidden(&canonical) {
        return Err("file is not available through the bridge".into());
    }

    let state = app.state::<AppState>();
    let mut roots: Vec<PathBuf> = vec![state.thumbs_dir.clone(), state.picture_thumbs_dir.clone()];
    if let Ok(config) = state.config.lock() {
        roots.extend(config.picture_folders.iter().map(PathBuf::from));
    }
    let allowed = roots.iter().any(|root| {
        root.canonicalize()
            .map(|root| canonical.starts_with(&root))
            .unwrap_or(false)
    });
    if !allowed {
        return Err(format!("{requested}: outside the picture folders"));
    }
    std::fs::read(&canonical).map_err(|error| format!("{requested}: {error}"))
}

/// Pull a required argument out of the JSON object, naming it on failure.
macro_rules! arg {
    ($args:expr, $name:literal) => {
        serde_json::from_value(
            $args
                .get($name)
                .cloned()
                .ok_or_else(|| format!("missing argument `{}`", $name))?,
        )
        .map_err(|error| format!("argument `{}`: {error}", $name))?
    };
}

/// Pull an optional argument; absent and `null` both mean `None`.
macro_rules! opt {
    ($args:expr, $name:literal) => {
        serde_json::from_value($args.get($name).cloned().unwrap_or(Value::Null))
            .map_err(|error| format!("argument `{}`: {error}", $name))?
    };
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// Every command registered in `generate_handler!`, dispatched by name.
fn dispatch(app: &AppHandle, cmd: &str, args: &Value) -> Result<Value, String> {
    let state: State<'_, AppState> = app.state::<AppState>();
    match cmd {
        "worlds_search" => to_value(commands::worlds_search(state, arg!(args, "query"))?),
        "worlds_vrchat_search" => to_value(tauri::async_runtime::block_on(
            commands::worlds_vrchat_search(state, arg!(args, "query"), arg!(args, "offset")),
        )?),
        "world_preview" => to_value(tauri::async_runtime::block_on(commands::world_preview(
            state,
            arg!(args, "id"),
        ))?),
        "world_get" => to_value(commands::world_get(state, arg!(args, "id"))?),
        "world_thumbnail" => to_value(tauri::async_runtime::block_on(commands::world_thumbnail(
            state,
            arg!(args, "id"),
            opt!(args, "repair"),
        ))?),
        "world_add" => to_value(tauri::async_runtime::block_on(commands::world_add(
            state,
            arg!(args, "input"),
        ))?),
        "worlds_import" => to_value(tauri::async_runtime::block_on(commands::worlds_import(
            app.clone(),
            state,
            arg!(args, "text"),
            arg!(args, "tags"),
        ))?),
        "worlds_import_cancel" => {
            commands::worlds_import_cancel(state);
            Ok(Value::Null)
        }
        "world_refresh" => to_value(tauri::async_runtime::block_on(commands::world_refresh(
            state,
            arg!(args, "id"),
        ))?),
        "world_set_favorite" => to_value(commands::world_set_favorite(
            state,
            arg!(args, "id"),
            arg!(args, "favorited"),
        )?),
        "world_delete" => {
            commands::world_delete(state, arg!(args, "id"))?;
            Ok(Value::Null)
        }
        "world_set_tags" => to_value(commands::world_set_tags(
            state,
            arg!(args, "id"),
            arg!(args, "tags"),
        )?),
        "world_set_note" => to_value(commands::world_set_note(
            state,
            arg!(args, "id"),
            arg!(args, "note"),
        )?),
        "worlds_set_tags" => to_value(commands::worlds_set_tags(
            state,
            arg!(args, "ids"),
            arg!(args, "add"),
            arg!(args, "remove"),
        )?),
        "worlds_delete" => to_value(commands::worlds_delete(state, arg!(args, "ids"))?),
        "worlds_refresh" => to_value(tauri::async_runtime::block_on(commands::worlds_refresh(
            app.clone(),
            state,
            arg!(args, "ids"),
        ))?),
        "tags_list" => to_value(commands::tags_list(state)?),
        "tags_summary" => to_value(commands::tags_summary(state, arg!(args, "query"))?),
        "tags_rename" => to_value(commands::tags_rename(
            state,
            arg!(args, "from"),
            arg!(args, "to"),
        )?),
        "tags_delete" => to_value(commands::tags_delete(state, arg!(args, "name"))?),
        "saved_filters_list" => to_value(commands::saved_filters_list(state)?),
        "saved_filters_save" => {
            to_value(commands::saved_filters_save(state, arg!(args, "filter"))?)
        }
        "saved_filters_delete" => {
            commands::saved_filters_delete(state, arg!(args, "id"))?;
            Ok(Value::Null)
        }
        "settings_get" => to_value(commands::settings_get(state)?),
        "settings_set" => to_value(commands::settings_set(
            app.clone(),
            state,
            arg!(args, "update"),
        )?),
        "settings_test" => to_value(tauri::async_runtime::block_on(commands::settings_test(
            state,
            arg!(args, "worldId"),
        ))?),
        "pictures_get" => to_value(commands::pictures_get(state, arg!(args, "path"))?),
        "world_pictures" => to_value(commands::world_pictures(
            state,
            arg!(args, "worldId"),
            opt!(args, "limit"),
        )?),
        "pictures_search" => to_value(commands::pictures_search(state, arg!(args, "query"))?),
        "pictures_months" => to_value(commands::pictures_months(
            state,
            arg!(args, "query"),
            arg!(args, "worldId"),
            arg!(args, "includeWithoutMetadata"),
            arg!(args, "includeStickers"),
            arg!(args, "favoritedOnly"),
        )?),
        "picture_set_favorite" => to_value(commands::picture_set_favorite(
            state,
            arg!(args, "path"),
            arg!(args, "favorited"),
        )?),
        "pictures_count" => to_value(commands::pictures_count(state)?),
        "thumbs_request" => to_value(commands::thumbs_request(
            state,
            arg!(args, "paths"),
            opt!(args, "replace"),
        )?),
        "thumbs_invalidate" => {
            commands::thumbs_invalidate(state, arg!(args, "path"), arg!(args, "settle"))?;
            Ok(Value::Null)
        }
        "thumbs_backfill" => {
            commands::thumbs_backfill(state, arg!(args, "enabled"))?;
            Ok(Value::Null)
        }
        "thumbs_stats" => to_value(commands::thumbs_stats(state)?),
        "picture_strip_metadata" => {
            to_value(commands::picture_strip_metadata(state, arg!(args, "path"))?)
        }
        "picture_upload" => to_value(tauri::async_runtime::block_on(commands::picture_upload(
            state,
            arg!(args, "path"),
        ))?),
        "own_user_id" => to_value(tauri::async_runtime::block_on(commands::own_user_id(
            state,
        ))?),
        "auth_login" => to_value(tauri::async_runtime::block_on(commands::auth_login(
            state,
            arg!(args, "username"),
            arg!(args, "password"),
        ))?),
        "auth_two_factor" => to_value(tauri::async_runtime::block_on(commands::auth_two_factor(
            state,
            arg!(args, "kind"),
            arg!(args, "code"),
        ))?),
        "auth_account" => to_value(tauri::async_runtime::block_on(commands::auth_account(
            state,
        ))?),
        "auth_logout" => to_value(tauri::async_runtime::block_on(commands::auth_logout(
            state,
        ))?),
        "pictures_reindex" => to_value(tauri::async_runtime::block_on(
            commands::pictures_reindex(app.clone(), state),
        )?),
        "pictures_reindex_if_empty" => to_value(tauri::async_runtime::block_on(
            commands::pictures_reindex_if_empty(app.clone(), state),
        )?),
        "presence_get" => to_value(commands::presence_get(state)),
        "vr_take_pending_open" => to_value(commands::vr_take_pending_open(state)),
        "world_visits" => to_value(commands::world_visits(state, arg!(args, "id"))?),
        "world_visit_history" => to_value(commands::world_visit_history(
            state,
            arg!(args, "id"),
            opt!(args, "limit"),
        )?),
        "visits_recent" => to_value(commands::visits_recent(
            state,
            opt!(args, "limit"),
            opt!(args, "all"),
        )?),
        "vrcx_status" => to_value(commands::vrcx_status(state)?),
        // The browser bridge must not discover or open personal VRCX files.
        "vrcx_world_favorites" => Ok(serde_json::Value::Null),
        "vrcx_preview" => to_value(commands::vrcx_preview(state, opt!(args, "path"))?),
        "vrcx_import" => to_value(commands::vrcx_import(state, opt!(args, "path"))?),
        "vrcx_clear" => to_value(commands::vrcx_clear(state)?),
        "vr_receipt_preview" => to_value(commands::vr_receipt_preview(state, opt!(args, "path"))?),
        "vr_overlay_status" => to_value(commands::vr_overlay_status()),
        "capabilities" => to_value(commands::capabilities()),
        "logs_open" => to_value(commands::logs_open(app.clone())?),
        other => Err(format!("unknown command `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command list lives in two places — `generate_handler!` and
    /// `dispatch` — so make sure they name the same commands. The registry in
    /// `lib.rs` stays the source of truth.
    #[test]
    fn dispatch_covers_every_command() {
        let source = include_str!("lib.rs");
        let registry = source
            .split_once("generate_handler![")
            .expect("generate_handler! not found")
            .1
            .split_once(']')
            .expect("generate_handler! not closed")
            .0;
        let registered: Vec<&str> = registry
            .split(',')
            .filter_map(|entry| entry.trim().strip_prefix("commands::"))
            .filter(|name| !name.is_empty())
            .collect();

        let dispatch_source = include_str!("devbridge.rs")
            .split_once("fn dispatch(")
            .expect("dispatch not found")
            .1;

        assert!(
            !registered.is_empty(),
            "no commands parsed from the registry"
        );
        let missing: Vec<&&str> = registered
            .iter()
            .filter(|name| !dispatch_source.contains(&format!("\"{name}\" =>")))
            .collect();
        assert!(
            missing.is_empty(),
            "commands missing from dispatch: {missing:?}"
        );
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("a%20b%2Fc+d"), "a b/c d");
        assert_eq!(percent_decode("plain"), "plain");
    }

    #[test]
    fn only_serves_known_image_types() {
        assert_eq!(content_type("a/b.png").value.as_str(), "image/png");
        assert_eq!(content_type("a/b.JPG").value.as_str(), "image/jpeg");
        assert_eq!(
            content_type("a/b.exe").value.as_str(),
            "application/octet-stream"
        );
    }
}
