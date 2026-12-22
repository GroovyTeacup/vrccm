use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TagMap {
    #[serde(default)]
    pub author_tag: String,
    #[serde(default)]
    pub user_tag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub auth_cookie: String,
    #[serde(default)]
    pub two_factor_cookie: String,
    #[serde(default)]
    pub tag_maps: Vec<TagMap>,
    #[serde(default = "default_picture_folders")]
    pub picture_folders: Vec<String>,
    /// Add the world in the current instance to the library when a screenshot
    /// is indexed there, even if it was never added by hand.
    #[serde(default)]
    pub auto_add_worlds: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auth_cookie: String::new(),
            two_factor_cookie: String::new(),
            tag_maps: Vec::new(),
            picture_folders: default_picture_folders(),
            auto_add_worlds: false,
        }
    }
}

pub fn default_picture_folders() -> Vec<String> {
    let Ok(profile) = std::env::var("USERPROFILE") else {
        return Vec::new();
    };
    if profile.trim().is_empty() {
        return Vec::new();
    }
    vec![Path::new(profile.trim())
        .join("Pictures")
        .join("VRChat")
        .to_string_lossy()
        .to_string()]
}

pub fn normalize_picture_folders(folders: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    for folder in folders {
        let folder = folder.trim();
        if folder.is_empty() {
            continue;
        }
        let key = folder_key(folder);
        if normalized.iter().any(|existing: &String| folder_key(existing) == key) {
            continue;
        }
        normalized.push(folder.to_string());
    }
    normalized
}

fn folder_key(path: &str) -> String {
    path.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn load(path: &Path) -> Result<Config, String> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut config: Config = serde_json::from_str(&text)
        .map_err(|_| "Settings file could not be read. Saving replaces it.".to_string())?;
    let (auth, two_factor) = normalize_cookies(&config.auth_cookie, &config.two_factor_cookie);
    config.auth_cookie = auth;
    config.two_factor_cookie = two_factor;
    config.tag_maps = normalize_tag_maps(config.tag_maps)?;
    config.picture_folders = normalize_picture_folders(config.picture_folders);
    Ok(config)
}

pub(crate) fn temporary_path(path: &Path) -> PathBuf {
    path.with_extension("json.tmp")
}

pub fn save(path: &Path, config: &Config) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    let temporary = temporary_path(path);
    let result = std::fs::write(&temporary, text).and_then(|_| std::fs::rename(&temporary, path));
    if result.is_err() {
        // A failed replacement must not leave a second copy of the cookies.
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|error| error.to_string())
}

/// Accept either a raw cookie value or a `auth=...; twoFactorAuth=...` fragment.
pub fn normalize_cookies(auth_field: &str, two_field: &str) -> (String, String) {
    let auth_field = auth_field.trim();
    let two_field = two_field.trim();
    if !auth_field.contains("auth=") && !two_field.contains("twoFactorAuth=") {
        return (auth_field.to_string(), two_field.to_string());
    }
    let mut auth = String::new();
    let mut two = String::new();
    for field in [auth_field, two_field] {
        if !(field.contains("auth=") || field.contains("twoFactorAuth=")) {
            continue;
        }
        for part in field.split(';') {
            let part = part.trim();
            if let Some(value) = part.strip_prefix("auth=") {
                auth = value.trim().to_string();
            } else if let Some(value) = part.strip_prefix("twoFactorAuth=") {
                two = value.trim().to_string();
            }
        }
    }
    if auth.is_empty() && !auth_field.contains('=') {
        auth = auth_field.to_string();
    }
    if two.is_empty() && !two_field.contains('=') {
        two = two_field.to_string();
    }
    (auth, two)
}

/// Apply only the cookies supplied by the manual settings form. A pasted
/// Cookie header can supply both; an explicitly empty value clears one.
pub fn cookie_patch(
    auth: Option<&str>,
    two_factor: Option<&str>,
) -> (Option<String>, Option<String>) {
    fn parse(field: Option<&str>, is_auth: bool) -> (Option<&str>, Option<&str>) {
        let Some(field) = field else {
            return (None, None);
        };
        let mut pair = (None, None);
        for part in field.split(';').map(str::trim) {
            if let Some(value) = part.strip_prefix("auth=") {
                pair.0 = Some(value.trim());
            } else if let Some(value) = part.strip_prefix("twoFactorAuth=") {
                pair.1 = Some(value.trim());
            }
        }
        match pair {
            (None, None) if is_auth => (Some(field.trim()), None),
            (None, None) => (None, Some(field.trim())),
            other => other,
        }
    }

    let from_auth = parse(auth, true);
    let from_device = parse(two_factor, false);
    (
        from_auth.0.or(from_device.0).map(str::to_owned),
        from_device.1.or(from_auth.1).map(str::to_owned),
    )
}

/// Merge cookies from a login or verify response. A response normally carries
/// only one of them: login sets auth, verification sets twoFactorAuth. Empty
/// fields mean "not sent" and leave the saved value alone.
pub fn merge_cookies(
    auth: &mut String,
    two_factor: &mut String,
    incoming_auth: &str,
    incoming_two_factor: &str,
) -> bool {
    let mut changed = false;
    if !incoming_auth.is_empty() && *auth != incoming_auth {
        *auth = incoming_auth.to_string();
        changed = true;
    }
    if !incoming_two_factor.is_empty() && *two_factor != incoming_two_factor {
        *two_factor = incoming_two_factor.to_string();
        changed = true;
    }
    changed
}

pub fn normalize_tag_maps(maps: Vec<TagMap>) -> Result<Vec<TagMap>, String> {
    let mut normalized = Vec::new();
    for map in maps {
        let author_tag = map.author_tag.trim();
        let user_tag = map.user_tag.trim();
        if author_tag.is_empty() && user_tag.is_empty() {
            continue;
        }
        if author_tag.is_empty() || user_tag.is_empty() {
            return Err("Each tag mapping needs an author tag and a user tag.".into());
        }
        let pair = TagMap {
            author_tag: author_tag.to_string(),
            user_tag: user_tag.to_string(),
        };
        if normalized.iter().any(|existing: &TagMap| {
            existing.author_tag.eq_ignore_ascii_case(&pair.author_tag)
                && existing.user_tag.eq_ignore_ascii_case(&pair.user_tag)
        }) {
            continue;
        }
        normalized.push(pair);
    }
    Ok(normalized)
}

/// User tags to add because an imported world's author tags match a saved mapping.
pub fn mapped_user_tags(maps: &[TagMap], api_tags: &[String]) -> Vec<String> {
    let mut added = Vec::new();
    for map in maps {
        let author = map.author_tag.trim();
        let user = map.user_tag.trim();
        if author.is_empty() || user.is_empty() {
            continue;
        }
        if !api_tags.iter().any(|tag| author_tag_matches(tag, author)) {
            continue;
        }
        if added.iter().any(|existing: &String| existing.eq_ignore_ascii_case(user)) {
            continue;
        }
        added.push(user.to_string());
    }
    added
}

fn author_tag_matches(api_tag: &str, rule: &str) -> bool {
    if api_tag.eq_ignore_ascii_case(rule) {
        return true;
    }
    let bare = strip_author_prefix(rule);
    if bare.is_empty() {
        return false;
    }
    let expected = format!("author_tag_{bare}");
    api_tag.eq_ignore_ascii_case(&expected)
}

fn strip_author_prefix(value: &str) -> &str {
    let prefix = "author_tag_";
    if value.len() >= prefix.len() && value[..prefix.len()].eq_ignore_ascii_case(prefix) {
        &value[prefix.len()..]
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_raw_values_and_cookie_headers() {
        assert_eq!(normalize_cookies("abc", ""), ("abc".into(), String::new()));
        assert_eq!(
            normalize_cookies("auth=abc", "twoFactorAuth=def"),
            ("abc".into(), "def".into())
        );
        assert_eq!(
            normalize_cookies("auth=abc; twoFactorAuth=def", ""),
            ("abc".into(), "def".into())
        );
    }

    #[test]
    fn manual_cookie_patch_distinguishes_header_omission_and_clear() {
        assert_eq!(cookie_patch(None, None), (None, None));
        assert_eq!(cookie_patch(Some(""), None), (Some(String::new()), None));
        assert_eq!(
            cookie_patch(None, Some("token==")),
            (None, Some("token==".into()))
        );
        assert_eq!(
            cookie_patch(Some("auth=new"), None),
            (Some("new".into()), None)
        );
        assert_eq!(
            cookie_patch(Some("auth=new; twoFactorAuth=device"), None),
            (Some("new".into()), Some("device".into())),
        );
        assert_eq!(
            cookie_patch(Some(""), Some("auth=other; twoFactorAuth=device")),
            (Some(String::new()), Some("device".into())),
        );
    }

    #[test]
    fn merged_login_cookies_keep_the_half_a_response_did_not_send() {
        let mut auth = "saved_auth".to_string();
        let mut two = String::new();
        assert!(merge_cookies(&mut auth, &mut two, "", "device"));
        assert_eq!(auth, "saved_auth");
        assert_eq!(two, "device");

        assert!(merge_cookies(&mut auth, &mut two, "new_auth", ""));
        assert_eq!(auth, "new_auth");
        assert_eq!(two, "device");

        assert!(!merge_cookies(&mut auth, &mut two, "", ""));
        assert_eq!(auth, "new_auth");
        assert_eq!(two, "device");
    }

    #[test]
    fn author_tags_map_to_user_tags() {
        let maps = vec![
            TagMap {
                author_tag: "chill".into(),
                user_tag: "Vibe/Chill".into(),
            },
            TagMap {
                author_tag: "author_tag_game".into(),
                user_tag: "Game".into(),
            },
        ];
        let api_tags = vec!["author_tag_chill".into(), "system_approved".into(), "author_tag_game".into()];
        assert_eq!(
            mapped_user_tags(&maps, &api_tags),
            vec!["Vibe/Chill".to_string(), "Game".to_string()]
        );
        assert!(mapped_user_tags(&maps, &["author_tag_chillout".into()]).is_empty());
    }

    #[test]
    fn partial_tag_maps_are_rejected() {
        let error = normalize_tag_maps(vec![TagMap {
            author_tag: "chill".into(),
            user_tag: "  ".into(),
        }]);
        assert!(error.is_err());
    }
}
