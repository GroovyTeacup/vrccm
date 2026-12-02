use std::path::Path;
use std::time::Duration;

use reqwest::header::{COOKIE, SET_COOKIE};
use reqwest::redirect::Policy;
use serde::Serialize;
use url::Url;

use crate::worlds::{self, MappedWorld};

const ALLOWED_HOSTS: &[&str] = &[
    "api.vrchat.cloud",
    "files.vrchat.cloud",
    "assets.vrchat.com",
    "d348imysud55la.cloudfront.net",
];

const THUMBNAIL_LIMIT: usize = 15 * 1024 * 1024;

#[derive(Clone)]
pub struct Cookies {
    pub auth: String,
    pub two_factor: String,
}

impl std::fmt::Debug for Cookies {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Cookies { redacted }")
    }
}

pub enum FetchError {
    Unauthorized,
    /// The username or password was refused outright, as opposed to a stale cookie.
    Credentials,
    /// A two-factor code was refused.
    BadCode,
    Forbidden,
    NotFound,
    RateLimited,
    Other(String),
}

impl FetchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Credentials => "credentials",
            Self::BadCode => "bad_code",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::RateLimited => "rate_limited",
            Self::Other(_) => "error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Unauthorized => "VRChat rejected the auth cookie.".into(),
            Self::Credentials => "VRChat did not accept that username and password.".into(),
            Self::BadCode => "That code was not accepted. Check it and try again.".into(),
            Self::Forbidden => "VRChat refused access to that world (403).".into(),
            Self::NotFound => "VRChat could not find that world.".into(),
            Self::RateLimited => "VRChat rate limit (429). Wait and try again.".into(),
            Self::Other(message) => message.clone(),
        }
    }

    /// Transient failures are worth another attempt. Auth and missing-world errors are not.
    pub fn retryable(&self) -> bool {
        match self {
            Self::RateLimited => true,
            Self::Other(message) => {
                message.starts_with("Could not reach VRChat")
                    || message.starts_with("Could not read the VRChat response")
                    || http_status_retryable(message)
            }
            Self::Unauthorized
            | Self::Credentials
            | Self::BadCode
            | Self::Forbidden
            | Self::NotFound => false,
        }
    }
}

/// A 401 on a credential login means the password was wrong, not that a cookie
/// expired, and the two need different wording in the UI.
fn as_credentials(error: FetchError) -> FetchError {
    match error {
        FetchError::Unauthorized => FetchError::Credentials,
        other => other,
    }
}

fn as_bad_code(error: FetchError) -> FetchError {
    match error {
        FetchError::Unauthorized => FetchError::BadCode,
        other => other,
    }
}

fn http_status_retryable(message: &str) -> bool {
    let Some(rest) = message.strip_prefix("VRChat returned HTTP ") else {
        return false;
    };
    let code = rest.trim_end_matches('.').parse::<u16>().unwrap_or(0);
    code == 408 || (500..600).contains(&code)
}

/// VRChat requires `applicationName/Version contactInfo`.
const CONTACT: &str = "vrccm@teadev.cc";

const RATE_LIMIT_ATTEMPTS: u32 = 5;
const TRANSIENT_ATTEMPTS: u32 = 3;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

pub fn user_agent() -> String {
    format!("VRCCM/{} {CONTACT}", env!("CARGO_PKG_VERSION"))
}

/// One VRChat HTTP client. Requests run one at a time. A 429 sets a shared
/// ready time so the next call, whatever it is, waits that out. Successful
/// calls are not spaced apart.
pub struct VrchatClient {
    http: reqwest::Client,
    inflight: tokio::sync::Mutex<()>,
    ready_at: tokio::sync::Mutex<std::time::Instant>,
}

impl VrchatClient {
    pub fn new() -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .user_agent(user_agent())
            .redirect(redirect_policy())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            inflight: tokio::sync::Mutex::new(()),
            ready_at: tokio::sync::Mutex::new(std::time::Instant::now()),
        })
    }

    /// GET /api/1/worlds/{id}.
    pub async fn fetch_world(
        &self,
        id: &str,
        cookies: &Cookies,
    ) -> Result<MappedWorld, FetchError> {
        let url = format!("https://api.vrchat.cloud/api/1/worlds/{id}");
        let ready = self
            .execute(|http| {
                let mut request = http.get(&url).header("Accept", "application/json");
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await?;
        let text = ready.response.text().await.map_err(|error| {
            FetchError::Other(format!("Could not read the VRChat response: {error}"))
        })?;
        worlds::parse_api_json(&text).map_err(FetchError::Other)
    }

    /// GET /api/1/worlds?search= — public worlds matching a name. Requires a cookie.
    pub async fn search_worlds(
        &self,
        query: &str,
        offset: u32,
        limit: u32,
        cookies: &Cookies,
    ) -> Result<String, FetchError> {
        let n = limit.to_string();
        let offset = offset.to_string();
        let ready = self
            .execute(|http| {
                let mut request = http
                    .get("https://api.vrchat.cloud/api/1/worlds")
                    .header("Accept", "application/json")
                    .query(&[
                        ("search", query),
                        ("n", n.as_str()),
                        ("offset", offset.as_str()),
                        ("sort", "popularity"),
                        ("order", "descending"),
                        ("releaseStatus", "public"),
                        ("fuzzy", "true"),
                    ]);
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await?;
        ready.response.text().await.map_err(|error| {
            FetchError::Other(format!("Could not read the VRChat response: {error}"))
        })
    }

    /// GET /api/1/auth/user — the signed-in user's id and name.
    pub async fn fetch_own_user(&self, cookies: &Cookies) -> Result<(String, String), FetchError> {
        let ready = self
            .execute(|http| {
                let mut request = http
                    .get("https://api.vrchat.cloud/api/1/auth/user")
                    .header("Accept", "application/json");
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await?;
        let text = ready
            .response
            .text()
            .await
            .map_err(|error| FetchError::Other(format!("Could not read the VRChat response: {error}")))?;
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| FetchError::Other("VRChat returned a response VRCCM could not read.".into()))?;
        let id = parsed
            .get("id")
            .and_then(|value| value.as_str())
            .filter(|id| id.starts_with("usr_"))
            .map(str::to_string)
            .ok_or_else(|| FetchError::Other("VRChat did not return your user id.".into()))?;
        let name = parsed
            .get("displayName")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        Ok((id, name))
    }

    /// GET /api/1/auth/user with HTTP Basic credentials.
    ///
    /// VRChat takes `base64(urlencode(username):urlencode(password))` and, on
    /// success, sets the `auth` cookie once. Without a remembered
    /// `twoFactorAuth` cookie it answers `requiresTwoFactorAuth` instead of a
    /// user, and no `auth` cookie is issued until that is satisfied.
    pub async fn login(&self, username: &str, password: &str) -> Result<LoginOutcome, FetchError> {
        let basic = basic_authorization(username, password);
        let ready = self
            .execute(|http| {
                http.get("https://api.vrchat.cloud/api/1/auth/user")
                    .header("Accept", "application/json")
                    .header(reqwest::header::AUTHORIZATION, format!("Basic {basic}"))
            })
            .await
            .map_err(as_credentials)?;
        let cookies = set_cookies(ready.response.headers());
        let text = ready
            .response
            .text()
            .await
            .map_err(|error| FetchError::Other(format!("Could not read the VRChat response: {error}")))?;
        let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            FetchError::Other("VRChat returned a response VRCCM could not read.".into())
        })?;
        Ok(login_outcome(&parsed, cookies))
    }

    /// POST /api/1/auth/twofactorauth/{kind}/verify.
    ///
    /// `kind` is one of `totp`, `otp` (a recovery code) or `emailotp`. The
    /// `twoFactorAuth` cookie VRChat sets here is what stops a later login on
    /// this machine from being challenged again, so it is worth persisting.
    pub async fn verify_two_factor(
        &self,
        kind: &str,
        code: &str,
        cookies: &Cookies,
    ) -> Result<LoginOutcome, FetchError> {
        let url = format!("https://api.vrchat.cloud/api/1/auth/twofactorauth/{kind}/verify");
        let body = serde_json::json!({ "code": code }).to_string();
        let ready = self
            .execute(|http| {
                let mut request = http
                    .post(&url)
                    .header("Accept", "application/json")
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body.clone());
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await
            .map_err(as_bad_code)?;
        let cookies = set_cookies(ready.response.headers());
        let text = ready
            .response
            .text()
            .await
            .map_err(|error| FetchError::Other(format!("Could not read the VRChat response: {error}")))?;
        let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            FetchError::Other("VRChat returned a response VRCCM could not read.".into())
        })?;
        // This endpoint answers `{verified}` rather than a user, so the caller
        // still has to read /auth/user once to learn who signed in.
        if parsed.get("verified").and_then(|value| value.as_bool()) != Some(true) {
            return Err(FetchError::BadCode);
        }
        Ok(LoginOutcome {
            user_id: String::new(),
            display_name: String::new(),
            requires_two_factor: Vec::new(),
            auth_cookie: cookies.auth,
            two_factor_cookie: cookies.two_factor,
        })
    }

    /// PUT /api/1/logout — invalidate the current session and free its slot.
    pub async fn logout(&self, cookies: &Cookies) -> Result<(), FetchError> {
        let ready = self
            .execute(|http| {
                let mut request = http
                    .put("https://api.vrchat.cloud/api/1/logout")
                    .header("Accept", "application/json");
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await?;
        let _ = ready.response;
        Ok(())
    }

    pub async fn download_thumbnail(
        &self,
        url: &str,
        dest_dir: &Path,
        world_id: &str,
        cookies: &Cookies,
    ) -> Result<std::path::PathBuf, FetchError> {
        if !host_allowed(url) {
            return Err(FetchError::Other("thumbnail host is not allowed".into()));
        }
        let ready = self
            .execute(|http| {
                let mut request = http.get(url);
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await?;
        let bytes = ready.response.bytes().await.map_err(|error| {
            FetchError::Other(format!("thumbnail download failed: {error}"))
        })?;
        if bytes.len() > THUMBNAIL_LIMIT {
            return Err(FetchError::Other("thumbnail too large".into()));
        }
        let extension = sniff_ext(&bytes);
        std::fs::create_dir_all(dest_dir)
            .map_err(|error| FetchError::Other(error.to_string()))?;
        let path = dest_dir.join(format!("{world_id}.{extension}"));
        std::fs::write(&path, &bytes).map_err(|error| FetchError::Other(error.to_string()))?;
        for other in ["jpg", "png", "webp", "bin"] {
            if other != extension {
                let _ = std::fs::remove_file(dest_dir.join(format!("{world_id}.{other}")));
            }
        }
        Ok(path)
    }

    /// POST /api/1/prints — upload a screenshot to the VRChat gallery.
    ///
    /// VRChat takes the PNG as a multipart `image` field with a required
    /// `timestamp`; `note`, `worldId` and `worldName` are optional. Returns the
    /// new print id, which is the only handle the API gives back.
    pub async fn upload_print(
        &self,
        image: &Path,
        timestamp: &str,
        note: &str,
        world_id: &str,
        world_name: &str,
        cookies: &Cookies,
    ) -> Result<String, FetchError> {
        let bytes = std::fs::read(image)
            .map_err(|error| FetchError::Other(format!("Could not read that picture: {error}")))?;
        let file_name = image
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "screenshot.png".to_string());

        let ready = self
            .execute(|http| {
                // Built per attempt, because the form owns its parts.
                let part = reqwest::multipart::Part::bytes(bytes.clone())
                    .file_name(file_name.clone())
                    .mime_str("image/png")
                    .unwrap_or_else(|_| {
                        reqwest::multipart::Part::bytes(bytes.clone()).file_name(file_name.clone())
                    });
                let mut form = reqwest::multipart::Form::new()
                    .part("image", part)
                    .text("timestamp", timestamp.to_string());
                if !note.is_empty() {
                    form = form.text("note", note.to_string());
                }
                if !world_id.is_empty() {
                    form = form.text("worldId", world_id.to_string());
                }
                if !world_name.is_empty() {
                    form = form.text("worldName", world_name.to_string());
                }
                let mut request = http
                    .post("https://api.vrchat.cloud/api/1/prints")
                    .header("Accept", "application/json")
                    .multipart(form);
                let header = cookie_header(cookies);
                if !header.is_empty() {
                    request = request.header(COOKIE, header);
                }
                request
            })
            .await?;

        let text = ready
            .response
            .text()
            .await
            .map_err(|error| FetchError::Other(format!("Could not read the VRChat response: {error}")))?;
        let parsed: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| FetchError::Other("VRChat returned a response VRCCM could not read.".into()))?;
        Ok(parsed
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string())
    }

    async fn execute<'a, F>(&'a self, build: F) -> Result<ReadyResponse<'a>, FetchError>
    where
        F: Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    {
        let permit = self.inflight.lock().await;
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            self.wait_until_ready().await;
            let sent = build(&self.http).send().await;
            let response = match sent {
                Ok(response) => response,
                Err(_) if attempt < TRANSIENT_ATTEMPTS => {
                    tokio::time::sleep(transient_delay(attempt)).await;
                    continue;
                }
                Err(error) => {
                    return Err(FetchError::Other(format!("Could not reach VRChat: {error}")));
                }
            };
            let status = response.status().as_u16();
            if status == 429 {
                let header = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let delay = with_jitter(retry_delay(attempt, header.as_deref()));
                self.defer(delay).await;
                if attempt >= RATE_LIMIT_ATTEMPTS {
                    return Err(FetchError::RateLimited);
                }
                continue;
            }
            if let Some(error) = error_from_status(status) {
                if error.retryable() && attempt < TRANSIENT_ATTEMPTS {
                    tokio::time::sleep(transient_delay(attempt)).await;
                    continue;
                }
                return Err(error);
            }
            return Ok(ReadyResponse {
                response,
                _permit: permit,
            });
        }
    }

    async fn wait_until_ready(&self) {
        loop {
            let delay = {
                let ready = self.ready_at.lock().await;
                ready.saturating_duration_since(std::time::Instant::now())
            };
            if delay.is_zero() {
                return;
            }
            tokio::time::sleep(delay).await;
        }
    }

    async fn defer(&self, delay: Duration) {
        let until = std::time::Instant::now() + delay;
        let mut ready = self.ready_at.lock().await;
        if until > *ready {
            *ready = until;
        }
    }
}

struct ReadyResponse<'a> {
    response: reqwest::Response,
    _permit: tokio::sync::MutexGuard<'a, ()>,
}

/// What a credential login or a 2FA verification came back with.
///
/// VRChat answers `GET /auth/user` with either the signed-in user or a list of
/// the challenges it still wants satisfied, and only sets the `auth` cookie on
/// the former. Both are `200`, so the shape of the body decides, not the status.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginOutcome {
    /// The signed-in user, once every challenge is satisfied.
    pub user_id: String,
    pub display_name: String,
    /// The challenges still outstanding, e.g. `["emailOtp"]`. Empty once signed in.
    pub requires_two_factor: Vec<String>,
    pub auth_cookie: String,
    pub two_factor_cookie: String,
}

impl LoginOutcome {
    pub fn signed_in(&self) -> bool {
        !self.user_id.is_empty()
    }
}

fn login_outcome(parsed: &serde_json::Value, cookies: SetCookies) -> LoginOutcome {
    let challenges = parsed
        .get("requiresTwoFactorAuth")
        .and_then(|value| value.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    LoginOutcome {
        user_id: parsed
            .get("id")
            .and_then(|value| value.as_str())
            .filter(|id| id.starts_with("usr_"))
            .unwrap_or_default()
            .to_string(),
        display_name: parsed
            .get("displayName")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        requires_two_factor: challenges,
        auth_cookie: cookies.auth,
        two_factor_cookie: cookies.two_factor,
    }
}

/// The two cookies a login cares about, harvested from `Set-Cookie`.
#[derive(Debug, Default)]
struct SetCookies {
    auth: String,
    two_factor: String,
}

fn set_cookies(headers: &reqwest::header::HeaderMap) -> SetCookies {
    let mut cookies = SetCookies::default();
    for value in headers.get_all(SET_COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        let Some(pair) = raw.split(';').next() else {
            continue;
        };
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match name.trim() {
            "auth" => cookies.auth = value.to_string(),
            "twoFactorAuth" => cookies.two_factor = value.to_string(),
            _ => {}
        }
    }
    cookies
}

/// `base64(urlencode(username):urlencode(password))`, as VRChat specifies.
///
/// The URL encoding is applied to each half separately and the encoded halves
/// are then joined: encoding the joined pair would escape the colon too.
pub fn basic_authorization(username: &str, password: &str) -> String {
    let user = urlencoding(username);
    let pass = urlencoding(password);
    base64(format!("{user}:{pass}").as_bytes())
}

fn urlencoding(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.stop();
        }
        if host_is_allowed(attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

pub fn host_allowed(url: &str) -> bool {
    Url::parse(url)
        .map(|parsed| host_is_allowed(&parsed))
        .unwrap_or(false)
}

fn host_is_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| ALLOWED_HOSTS.contains(&host))
}

pub fn cookie_header(cookies: &Cookies) -> String {
    let mut parts = Vec::new();
    if !cookies.auth.is_empty() {
        parts.push(format!("auth={}", cookies.auth));
    }
    if !cookies.two_factor.is_empty() {
        parts.push(format!("twoFactorAuth={}", cookies.two_factor));
    }
    parts.join("; ")
}

/// First wait is 1s, then 2s, 4s, 8s, and 16s. A `Retry-After` value replaces that
/// schedule. Zero or unreadable headers fall back to the schedule. Anything past
/// two minutes is capped so one response cannot stall the app.
pub fn retry_delay(attempt: u32, retry_after: Option<&str>) -> Duration {
    let honored = retry_after
        .and_then(parse_retry_after)
        .filter(|delay| !delay.is_zero());
    match honored {
        Some(delay) => delay.min(MAX_RETRY_AFTER),
        None => rate_limit_backoff(attempt),
    }
}

pub fn rate_limit_backoff(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.saturating_sub(1).min(4))
}

fn transient_delay(attempt: u32) -> Duration {
    Duration::from_millis(400 * u64::from(attempt))
}

fn with_jitter(delay: Duration) -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.subsec_nanos())
        .unwrap_or(0);
    delay + Duration::from_millis(u64::from(nanos % 250))
}

fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds.min(MAX_RETRY_AFTER.as_secs())));
    }
    if let Ok(seconds) = value.parse::<f64>() {
        if seconds.is_finite() && seconds > 0.0 {
            let capped = seconds.min(MAX_RETRY_AFTER.as_secs_f64());
            return Some(Duration::from_secs_f64(capped));
        }
        return None;
    }
    let when = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let wait = when.signed_duration_since(chrono::Utc::now());
    if wait.num_milliseconds() <= 0 {
        return Some(Duration::ZERO);
    }
    wait.to_std().ok()
}

pub fn error_from_status(status: u16) -> Option<FetchError> {
    match status {
        200..=299 => None,
        401 => Some(FetchError::Unauthorized),
        403 => Some(FetchError::Forbidden),
        404 => Some(FetchError::NotFound),
        429 => Some(FetchError::RateLimited),
        other => Some(FetchError::Other(format!("VRChat returned HTTP {other}."))),
    }
}


fn sniff_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "bin"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_authorization_encodes_each_half_before_joining() {
        // The colon separating the two halves must survive: encoding the joined
        // string would turn it into %3A and VRChat would see one blob.
        assert_eq!(basic_authorization("user", "pass"), "dXNlcjpwYXNz");
        // Both halves are url-encoded first, so a colon or space in either one
        // cannot be mistaken for the separator.
        assert_eq!(
            base64_decode(&basic_authorization("a:b", "c")),
            "a%3Ab:c"
        );
        assert_eq!(
            base64_decode(&basic_authorization("p@ss word", "x")),
            "p%40ss%20word:x"
        );
    }

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn set_cookie_harvests_the_two_cookies_that_matter() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append(
            SET_COOKIE,
            "auth=authcookie_abc; Expires=Tue, 01 Jan 2030 00:00:00 GMT; Path=/; HttpOnly"
                .parse()
                .unwrap(),
        );
        headers.append(
            SET_COOKIE,
            "twoFactorAuth=two.xyz; Expires=Tue, 01 Jan 2030 00:00:00 GMT; Path=/; HttpOnly"
                .parse()
                .unwrap(),
        );
        headers.append(SET_COOKIE, "age=; Path=/".parse().unwrap());
        let cookies = set_cookies(&headers);
        assert_eq!(cookies.auth, "authcookie_abc");
        assert_eq!(cookies.two_factor, "two.xyz");
    }

    #[test]
    fn a_challenge_response_is_not_signed_in() {
        let body = serde_json::json!({ "requiresTwoFactorAuth": ["emailOtp"] });
        let outcome = login_outcome(&body, SetCookies::default());
        assert!(!outcome.signed_in());
        assert_eq!(outcome.requires_two_factor, vec!["emailOtp".to_string()]);
    }

    #[test]
    fn a_user_response_is_signed_in() {
        let body = serde_json::json!({ "id": "usr_abc", "displayName": "Tea" });
        let outcome = login_outcome(&body, SetCookies::default());
        assert!(outcome.signed_in());
        assert_eq!(outcome.user_id, "usr_abc");
        assert_eq!(outcome.display_name, "Tea");
        assert!(outcome.requires_two_factor.is_empty());
    }

    /// Small decoder so the tests can assert on what actually went into the
    /// header rather than trusting the encoder's own output.
    fn base64_decode(value: &str) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bits = 0u32;
        let mut count = 0u32;
        let mut out = Vec::new();
        for byte in value.bytes().filter(|byte| *byte != b'=') {
            let Some(index) = ALPHABET.iter().position(|item| *item == byte) else {
                continue;
            };
            bits = (bits << 6) | index as u32;
            count += 6;
            if count >= 8 {
                count -= 8;
                out.push((bits >> count) as u8);
            }
        }
        String::from_utf8(out).unwrap_or_default()
    }

    #[test]
    fn user_agent_names_the_app() {
        assert_eq!(
            user_agent(),
            format!("VRCCM/{} vrccm@teadev.cc", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn cookie_header_formats_raw_tokens() {
        let header = cookie_header(&Cookies {
            auth: "abc".into(),
            two_factor: "def".into(),
        });
        assert_eq!(header, "auth=abc; twoFactorAuth=def");
        let empty = cookie_header(&Cookies {
            auth: String::new(),
            two_factor: String::new(),
        });
        assert_eq!(empty, "");
    }

    #[test]
    fn thumbnail_hosts_match_the_vrchat_allow_list() {
        assert!(host_allowed(
            "https://api.vrchat.cloud/api/1/image/file_abc/1/256"
        ));
        assert!(host_allowed("https://files.vrchat.cloud/file"));
        assert!(host_allowed("https://assets.vrchat.com/thumb.png"));
        assert!(host_allowed(
            "https://d348imysud55la.cloudfront.net/thumb.jpg"
        ));
        assert!(!host_allowed("https://evil.example/thumb.png"));
        assert!(!host_allowed("http://api.vrchat.cloud/thumb.png"));
        assert!(!host_allowed("not a url"));
    }

    #[test]
    fn status_codes_map_to_library_errors() {
        assert_eq!(error_from_status(200).map(|error| error.code()), None);
        assert_eq!(error_from_status(401).unwrap().code(), "unauthorized");
        assert_eq!(error_from_status(404).unwrap().code(), "not_found");
        assert_eq!(error_from_status(429).unwrap().code(), "rate_limited");
        assert_eq!(error_from_status(500).unwrap().code(), "error");
        assert!(error_from_status(429).unwrap().message().contains("429"));
    }

    #[test]
    fn only_transient_fetch_errors_are_retried() {
        assert!(error_from_status(429).unwrap().retryable());
        assert!(error_from_status(500).unwrap().retryable());
        assert!(error_from_status(503).unwrap().retryable());
        assert!(FetchError::Other("Could not reach VRChat: timed out".into()).retryable());
        assert!(!error_from_status(401).unwrap().retryable());
        assert!(!error_from_status(403).unwrap().retryable());
        assert!(!error_from_status(404).unwrap().retryable());
        assert!(!error_from_status(400).unwrap().retryable());
        assert_eq!(rate_limit_backoff(1), Duration::from_secs(1));
        assert_eq!(rate_limit_backoff(2), Duration::from_secs(2));
        assert_eq!(rate_limit_backoff(3), Duration::from_secs(4));
        assert_eq!(rate_limit_backoff(4), Duration::from_secs(8));
        assert_eq!(rate_limit_backoff(5), Duration::from_secs(16));
        assert_eq!(rate_limit_backoff(9), Duration::from_secs(16));
    }

    #[test]
    fn retry_after_overrides_the_backoff_schedule() {
        assert_eq!(retry_delay(1, None), Duration::from_secs(1));
        assert_eq!(retry_delay(3, Some("0")), Duration::from_secs(4));
        assert_eq!(retry_delay(1, Some("not-a-delay")), Duration::from_secs(1));
        assert_eq!(retry_delay(4, Some("5")), Duration::from_secs(5));
        assert_eq!(retry_delay(1, Some("500")), Duration::from_secs(120));
        let later = chrono::Utc::now() + chrono::Duration::seconds(30);
        let header = later.to_rfc2822();
        let delay = retry_delay(1, Some(&header));
        assert!(delay >= Duration::from_secs(20) && delay <= Duration::from_secs(40));
    }
}
