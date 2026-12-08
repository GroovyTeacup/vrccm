//! `vrccm://` routes from a browser, a second launch, or anything else that
//! can open a URL.
//!
//! The scheme is registered with the OS. A link opened while VRCCM is already
//! running is handed to this instance; a link opened while it is not starts
//! the app, and the same router runs on the way in. Either way the window is
//! left where it was, so an add from a headset browser does not pull the
//! desktop window forward.
//!
//! Adding an operation is a [`Route`] variant, an arm in [`identify`], and an
//! arm in [`perform`]. The route is the URL host plus its path, so
//! `vrccm://worlds/add?id=wrld_…` and `vrccm:///worlds/add?id=wrld_…` are the
//! same endpoint. Anything that does not match is logged and ignored: a page
//! that can fire the scheme must not be able to reach an operation that was
//! never registered.

use tauri::{AppHandle, Emitter, Manager};
use url::Url;

use crate::commands;

/// Scheme registered with the OS. Lowercase; URL parsers canonicalize it.
pub const SCHEME: &str = "vrccm";

/// One operation the scheme can perform.
///
/// A new operation is a variant here, an arm in [`identify`] that maps its
/// `vrccm://` route onto it, and an arm in [`perform`] that carries it out.
/// [`identify`] is pure, so the route tests never link the command layer.
/// [`perform`] is only reached from [`install`], which the app calls.
#[derive(Clone, Copy)]
enum Route {
    /// `vrccm://worlds/add?id=<world id or VRChat link>&tags=Vibe/Dark,Friends`
    /// or `vrccm://worlds/add/<world id>`. `tags` may be repeated. Each value
    /// is merged onto the world's user tags; tags it already has stay.
    WorldsAdd,
}

/// Register the scheme for this executable and start routing links.
///
/// Called once setup has created [`crate::AppState`], because `worlds/add`
/// reads it. Cold-start links are stored by the plugin before this runs, so
/// they are read back here; later links arrive through the listener.
pub fn install(app: &AppHandle) {
    use tauri_plugin_deep_link::DeepLinkExt;

    // Debug builds are not installed, so the installer never writes the
    // protocol key. Registering here points `vrccm://` at the executable
    // that is actually running. Release builds take the key from the
    // installer instead, which keeps `tauri dev` from stealing it.
    #[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
    if let Err(error) = app.deep_link().register_all() {
        log::warn!("could not register the {SCHEME}:// protocol: {error}");
    }

    let handle = app.clone();
    app.deep_link().on_open_url(move |event| {
        for url in event.urls() {
            dispatch(&handle, &url);
        }
    });

    match app.deep_link().get_current() {
        Ok(Some(urls)) => {
            for url in urls {
                dispatch(app, &url);
            }
        }
        Ok(None) => {}
        Err(error) => log::warn!("could not read the launch URL: {error}"),
    }
}

/// True when a second launch's arguments carry a `vrccm:` URL.
///
/// The deep-link plugin handles the URL itself. The single-instance callback
/// uses this only to avoid focusing the window.
pub fn argv_requests_protocol(argv: &[String]) -> bool {
    argv.iter().any(|arg| {
        Url::parse(arg)
            .ok()
            .is_some_and(|url| url.scheme().eq_ignore_ascii_case(SCHEME))
    })
}

fn dispatch(app: &AppHandle, url: &Url) {
    match identify(url) {
        Some(Identified::Route { route, rest }) => perform(app, route, url, &rest),
        Some(Identified::Unknown { route }) => log::warn!("no protocol endpoint for {route}"),
        None => {}
    }
}

fn perform(app: &AppHandle, route: Route, url: &Url, rest: &str) {
    match route {
        Route::WorldsAdd => worlds_add(app, url, rest),
    }
}

/// What a `vrccm:` URL is asking for, before any handler runs.
enum Identified {
    Route { route: Route, rest: String },
    Unknown { route: String },
}

fn identify(url: &Url) -> Option<Identified> {
    if !url.scheme().eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let key = route_key(url);
    if key.is_empty() {
        return None;
    }
    // Longest match, so a later `worlds/add/note` is not swallowed by `worlds/add`.
    let mut best: Option<(&str, Route, String)> = None;
    for (name, route) in ROUTES {
        let Some(rest) = route_rest(&key, name) else {
            continue;
        };
        let replace = best
            .as_ref()
            .is_none_or(|(current, _, _)| name.len() > current.len());
        if replace {
            best = Some((name, *route, rest));
        }
    }
    match best {
        Some((_, route, rest)) => Some(Identified::Route { route, rest }),
        None => Some(Identified::Unknown { route: key }),
    }
}

/// Route string to variant. The string is the host plus path of a `vrccm://` URL.
const ROUTES: &[(&str, Route)] = &[("worlds/add", Route::WorldsAdd)];

/// `worlds` + `/add/wrld_…` becomes `worlds/add/wrld_…`. An empty host
/// (`vrccm:///worlds/add`) leaves just the path, so both spellings match.
fn route_key(url: &Url) -> String {
    let host = url.host_str().unwrap_or("").trim_matches('/');
    let path = url.path().trim_matches('/');
    match (host, path) {
        ("", path) => path.to_string(),
        (host, "") => host.to_string(),
        (host, path) => format!("{host}/{path}"),
    }
}

/// Remainder after a route, when the key is that route or a `/`-bounded
/// extension of it (`worlds/add/wrld_…`). A longer name that only shares a
/// prefix (`worlds/add-later`) does not match.
fn route_rest(key: &str, route: &str) -> Option<String> {
    if key.eq_ignore_ascii_case(route) {
        return Some(String::new());
    }
    let prefix = format!("{route}/");
    if key.len() >= prefix.len() && key[..prefix.len()].eq_ignore_ascii_case(&prefix) {
        return Some(key[prefix.len()..].to_string());
    }
    None
}

fn worlds_add(app: &AppHandle, url: &Url, rest: &str) {
    let Some(input) = worlds_add_input(url, rest) else {
        log::warn!("{SCHEME}://worlds/add needs a world id");
        return;
    };
    let tags = worlds_add_tags(url);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<crate::AppState>();
        match commands::world_add(state, input).await {
            Ok(mut outcome) => {
                if !tags.is_empty() {
                    let state = app.state::<crate::AppState>();
                    if let Err(error) =
                        commands::attach_import_tags(&state, &mut outcome.world, &tags)
                    {
                        log::warn!("protocol worlds/add tags: {error}");
                    }
                }
                if outcome.ok {
                    let name = if outcome.world.name.is_empty() {
                        outcome.world.id.as_str()
                    } else {
                        outcome.world.name.as_str()
                    };
                    log::info!("protocol added {name}");
                } else {
                    log::warn!("protocol worlds/add: {}", outcome.message);
                }
                let _ = app.emit("world-added", &outcome.world.id);
            }
            Err(error) => log::warn!("protocol worlds/add: {error}"),
        }
    });
}

/// `id` or `input` query first, then the path tail (`vrccm://worlds/add/wrld_…`).
/// A full VRChat link belongs in the query, percent-encoded; the tail is for a bare id.
fn worlds_add_input(url: &Url, rest: &str) -> Option<String> {
    first_query(url, &["id", "input"]).or_else(|| {
        let rest = rest.trim();
        if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        }
    })
}

/// `tags=Vibe/Dark,Friends` and a repeated `tags=Queue` are the same list.
/// Blank pieces are dropped. The names are merged onto the world as user tags.
fn worlds_add_tags(url: &Url) -> Vec<String> {
    let mut tags = Vec::new();
    for (key, value) in url.query_pairs() {
        if !key.eq_ignore_ascii_case("tags") {
            continue;
        }
        for part in value.split(',') {
            let part = part.trim();
            if !part.is_empty() {
                tags.push(part.to_string());
            }
        }
    }
    tags
}

fn first_query(url: &Url, names: &[&str]) -> Option<String> {
    for name in names {
        for (key, value) in url.query_pairs() {
            if key.eq_ignore_ascii_case(name) {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worlds::SAMPLE_WORLD_ID;

    fn identified(raw: &str) -> Identified {
        identify(&Url::parse(raw).unwrap()).unwrap()
    }

    #[test]
    fn worlds_add_reads_a_query_id() {
        let raw = format!("{SCHEME}://worlds/add?id={SAMPLE_WORLD_ID}");
        let url = Url::parse(&raw).unwrap();
        match identified(&raw) {
            Identified::Route {
                route: Route::WorldsAdd,
                rest,
            } => {
                assert_eq!(
                    worlds_add_input(&url, &rest).as_deref(),
                    Some(SAMPLE_WORLD_ID)
                );
            }
            Identified::Unknown { route } => panic!("unknown route {route}"),
        }
    }

    #[test]
    fn worlds_add_accepts_a_vrchat_link_and_a_path_id() {
        let link = format!("https://vrchat.com/home/world/{SAMPLE_WORLD_ID}");
        let encoded = format!("{SCHEME}://worlds/add?input={}", urlencoding_of(&link));
        let url = Url::parse(&encoded).unwrap();
        let Identified::Route {
            route: Route::WorldsAdd,
            rest,
        } = identified(&encoded)
        else {
            panic!("link query was not worlds/add");
        };
        assert_eq!(
            worlds_add_input(&url, &rest).as_deref(),
            Some(link.as_str())
        );

        let path = format!("{SCHEME}://worlds/add/{SAMPLE_WORLD_ID}");
        let url = Url::parse(&path).unwrap();
        let Identified::Route {
            route: Route::WorldsAdd,
            rest,
        } = identified(&path)
        else {
            panic!("path id was not worlds/add");
        };
        assert_eq!(
            worlds_add_input(&url, &rest).as_deref(),
            Some(SAMPLE_WORLD_ID)
        );
    }

    #[test]
    fn empty_host_and_any_case_still_match() {
        let raw = format!("{SCHEME}:///worlds/add?id={SAMPLE_WORLD_ID}");
        assert!(matches!(
            identified(&raw),
            Identified::Route {
                route: Route::WorldsAdd,
                ..
            }
        ));
        let raw = format!("VRCCM://Worlds/Add?id={SAMPLE_WORLD_ID}");
        assert!(matches!(
            identified(&raw),
            Identified::Route {
                route: Route::WorldsAdd,
                ..
            }
        ));
    }

    #[test]
    fn unknown_routes_and_lookalikes_do_not_match_worlds_add() {
        let raw = format!("{SCHEME}://worlds/refresh?id={SAMPLE_WORLD_ID}");
        assert!(matches!(identified(&raw), Identified::Unknown { .. }));
        // `add-later` shares a prefix with `add` but is a different segment.
        let raw = format!("{SCHEME}://worlds/add-later?id={SAMPLE_WORLD_ID}");
        assert!(matches!(identified(&raw), Identified::Unknown { .. }));
        assert!(identify(&Url::parse("https://vrccm.example/worlds/add").unwrap()).is_none());
        assert!(identify(&Url::parse("vrccm://").unwrap()).is_none());
    }

    #[test]
    fn a_query_id_wins_over_the_path_and_a_blank_id_is_missing() {
        let raw = format!("{SCHEME}://worlds/add/not-an-id?id={SAMPLE_WORLD_ID}");
        let url = Url::parse(&raw).unwrap();
        let Identified::Route {
            route: Route::WorldsAdd,
            rest,
        } = identified(&raw)
        else {
            panic!("expected worlds/add");
        };
        assert_eq!(
            worlds_add_input(&url, &rest).as_deref(),
            Some(SAMPLE_WORLD_ID)
        );

        let raw = format!("{SCHEME}://worlds/add?id=");
        let url = Url::parse(&raw).unwrap();
        let Identified::Route {
            route: Route::WorldsAdd,
            rest,
        } = identified(&raw)
        else {
            panic!("expected worlds/add");
        };
        assert!(worlds_add_input(&url, &rest).is_none());
    }

    #[test]
    fn worlds_add_tags_split_commas_and_repeated_keys() {
        let raw = format!(
            "{SCHEME}://worlds/add?id={SAMPLE_WORLD_ID}&tags=Vibe/Dark,Friends&tags=Queue"
        );
        let url = Url::parse(&raw).unwrap();
        assert_eq!(
            worlds_add_tags(&url),
            vec!["Vibe/Dark", "Friends", "Queue"]
        );

        let spaced = format!("{SCHEME}://worlds/add?id={SAMPLE_WORLD_ID}&tags=Late%20Night,%20");
        let url = Url::parse(&spaced).unwrap();
        assert_eq!(worlds_add_tags(&url), vec!["Late Night"]);

        let bare = format!("{SCHEME}://worlds/add?id={SAMPLE_WORLD_ID}");
        assert!(worlds_add_tags(&Url::parse(&bare).unwrap()).is_empty());
    }

    #[test]
    fn argv_detection_only_flags_our_scheme() {
        assert!(argv_requests_protocol(&[
            r"C:\VRCCM\vrccm.exe".into(),
            format!("{SCHEME}://worlds/add?id={SAMPLE_WORLD_ID}"),
        ]));
        assert!(!argv_requests_protocol(&[r"C:\VRCCM\vrccm.exe".into()]));
        assert!(!argv_requests_protocol(&[
            r"C:\VRCCM\vrccm.exe".into(),
            "https://vrchat.com/home/world/wrld_x".into(),
        ]));
    }

    fn urlencoding_of(value: &str) -> String {
        let mut out = String::new();
        for byte in value.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(byte as char);
                }
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }
}
