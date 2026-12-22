use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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

/// Whether a failed request may be attempted again for a network or 5xx error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetryMode {
    /// Idempotent reads and downloads may retry transient failures.
    Transient,
    /// Calls that may create a session, print or consume a code only retry 429s.
    RateLimitOnly,
}

impl RetryMode {
    fn retries_transient(self, attempt: u32) -> bool {
        matches!(self, Self::Transient) && attempt < TRANSIENT_ATTEMPTS
    }
}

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
            }, RetryMode::Transient)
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
            }, RetryMode::Transient)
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
            }, RetryMode::Transient)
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
    /// VRChat takes `base64(urlencode(username):urlencode(password))` and sets
    /// the `auth` cookie. Without a remembered `twoFactorAuth` cookie it answers
    /// `requiresTwoFactorAuth` instead of a user; the challenge is verified with
    /// that auth cookie present.
    pub async fn login(
        &self,
        username: &str,
        password: &str,
        two_factor_cookie: &str,
    ) -> Result<LoginOutcome, FetchError> {
        let basic = basic_authorization(username, password);
        let remembered = cookie_header(&Cookies {
            auth: String::new(),
            two_factor: two_factor_cookie.to_string(),
        });
        let ready = self
            .execute(|http| {
                let mut request = http
                    .get("https://api.vrchat.cloud/api/1/auth/user")
                    .header("Accept", "application/json")
                    .header(reqwest::header::AUTHORIZATION, format!("Basic {basic}"));
                if !remembered.is_empty() {
                    request = request.header(COOKIE, remembered.as_str());
                }
                request
            }, RetryMode::RateLimitOnly)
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
            }, RetryMode::RateLimitOnly)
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
            }, RetryMode::Transient)
            .await?;
        let _ = ready.response;
        Ok(())
    }

    pub(crate) async fn download_thumbnail(
        &self,
        url: &str,
        dest_dir: &Path,
        world_id: &str,
        cookies: &Cookies,
    ) -> Result<PendingThumbnail, FetchError> {
        if !worlds::is_canonical_world_id(world_id) {
            return Err(FetchError::Other("Invalid thumbnail world ID.".into()));
        }
        if !host_allowed(url) {
            return Err(FetchError::Other("thumbnail host is not allowed".into()));
        }
        let header = if host_accepts_cookie(url) {
            cookie_header(cookies)
        } else {
            String::new()
        };
        let ready = self
            .execute(|http| {
                let mut request = http.get(url);
                if !header.is_empty() {
                    request = request.header(COOKIE, header.as_str());
                }
                request
            }, RetryMode::Transient)
            .await?;
        let mut response = ready.response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| FetchError::Other(format!("thumbnail download failed: {error}")))?
        {
            if chunk.len() > THUMBNAIL_LIMIT - bytes.len() {
                return Err(FetchError::Other("thumbnail too large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let dir = dest_dir.to_owned();
        let id = world_id.to_owned();
        tokio::task::spawn_blocking(move || stage_thumbnail(&dir, &id, &bytes))
            .await
            .map_err(|error| FetchError::Other(error.to_string()))?
            .map_err(FetchError::Other)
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
            }, RetryMode::RateLimitOnly)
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

    async fn execute<'a, F>(
        &'a self,
        build: F,
        retry: RetryMode,
    ) -> Result<ReadyResponse<'a>, FetchError>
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
                Err(_) if retry.retries_transient(attempt) => {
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
                if error.retryable() && retry.retries_transient(attempt) {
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

fn host_accepts_cookie(url: &str) -> bool {
    Url::parse(url)
        .map(|parsed| parsed.scheme() == "https" && parsed.host_str() == Some("api.vrchat.cloud"))
        .unwrap_or(false)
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

/// Only the caller holding the library lock can publish and retire extensions.
pub(crate) struct PendingThumbnail {
    temporary: PathBuf,
    path: PathBuf,
    published: bool,
}

fn validate_thumbnail(bytes: &[u8]) -> Result<&'static str, String> {
    let extension = thumbnail_envelope(Cursor::new(bytes))
        .ok_or_else(|| "thumbnail was not a complete image".to_string())?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|error| error.to_string())?;
    Ok(extension)
}

pub(crate) fn stage_thumbnail(
    dest_dir: &Path,
    world_id: &str,
    bytes: &[u8],
) -> Result<PendingThumbnail, String> {
    if !worlds::is_canonical_world_id(world_id) {
        return Err("Invalid thumbnail world ID.".into());
    }
    let extension = validate_thumbnail(bytes)?;
    std::fs::create_dir_all(dest_dir).map_err(|error| error.to_string())?;
    let path = dest_dir.join(format!("{world_id}.{extension}"));
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temporary, mut file) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = dest_dir.join(format!(".thumb-{}-{n}.tmp", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    };
    let pending = PendingThumbnail {
        temporary,
        path,
        published: false,
    };
    let written = file.write_all(bytes);
    drop(file);
    written.map_err(|error| error.to_string())?;
    Ok(pending)
}

impl PendingThumbnail {
    pub(crate) fn publish(mut self, dir: &Path, world_id: &str) -> Result<PathBuf, String> {
        if !worlds::is_canonical_world_id(world_id)
            || self.path.parent() != Some(dir)
            || self.path.file_stem().and_then(|stem| stem.to_str()) != Some(world_id)
        {
            return Err("Thumbnail does not belong to this world.".into());
        }
        // A sharing violation or missing source is not permission to unlink the old file.
        std::fs::rename(&self.temporary, &self.path).map_err(|error| error.to_string())?;
        self.published = true;
        Ok(self.path.clone())
    }
}

impl Drop for PendingThumbnail {
    fn drop(&mut self) {
        if !self.published {
            let _ = std::fs::remove_file(&self.temporary);
        }
    }
}

fn sniff_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

// Some decoders tolerate early EOF. Check the container boundaries too; this
// is also the cheap hit path for files left by earlier versions of the cache.
fn thumbnail_envelope(mut file: impl Read + Seek) -> Option<&'static str> {
    let mut head = [0; 12];
    file.read_exact(&mut head).ok()?;
    let extension = sniff_ext(&head)?;
    let len = file.seek(SeekFrom::End(0)).ok()?;
    if !(24..=THUMBNAIL_LIMIT as u64).contains(&len) {
        return None;
    }
    if extension == "webp" {
        let size = u32::from_le_bytes(head[4..8].try_into().ok()?);
        return (u64::from(size) + 8 == len).then_some(extension);
    }
    let mut tail = [0; 12];
    file.seek(SeekFrom::End(-12)).ok()?;
    file.read_exact(&mut tail).ok()?;
    match extension {
        "jpg" if tail.ends_with(&[0xff, 0xd9]) => Some(extension),
        "png" if &tail == b"\0\0\0\0IEND\xaeB`\x82" => Some(extension),
        _ => None,
    }
}

pub(crate) fn thumbnail_extension(path: &Path) -> Option<&'static str> {
    thumbnail_envelope(std::fs::File::open(path).ok()?)
}

// An alternate file from an interrupted switch may predate download validation.
// Only decode when adopting it as the library copy, not on ordinary cache hits.
pub(crate) fn validated_thumbnail_extension(path: &Path) -> Option<&'static str> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(THUMBNAIL_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    validate_thumbnail(&bytes).ok()
}

#[cfg(test)]
pub(crate) mod thumbnail_fixture {
    use std::path::PathBuf;

    pub struct Scratch(pub PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn scratch(label: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!(
            "vrccm-thumb-cache-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir)
    }

    pub fn image_bytes(format: image::ImageFormat, width: u32) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, 2, image::Rgb([20, 90, 160]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::thumbnail_fixture::{image_bytes, scratch};
    use super::*;
    use image::ImageFormat::{Jpeg, Png, WebP};
    use worlds::SAMPLE_WORLD_ID as ID;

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
        let only_device = cookie_header(&Cookies {
            auth: String::new(),
            two_factor: "def".into(),
        });
        assert_eq!(only_device, "twoFactorAuth=def");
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
    fn thumbnail_cookies_stay_on_the_api_host() {
        assert!(host_accepts_cookie(
            "https://api.vrchat.cloud/api/1/image/file_abc/1/256"
        ));
        assert!(!host_accepts_cookie("https://files.vrchat.cloud/file"));
        assert!(!host_accepts_cookie("https://assets.vrchat.com/thumb.png"));
        assert!(!host_accepts_cookie(
            "https://d348imysud55la.cloudfront.net/thumb.jpg"
        ));
        assert!(!host_accepts_cookie("http://api.vrchat.cloud/thumb.png"));
        assert!(!host_accepts_cookie("not a url"));
    }

    #[test]
    fn transient_retries_are_only_for_idempotent_calls() {
        assert!(RetryMode::Transient.retries_transient(1));
        assert!(RetryMode::Transient.retries_transient(2));
        assert!(!RetryMode::Transient.retries_transient(3));
        assert!(!RetryMode::RateLimitOnly.retries_transient(1));
        assert!(!RetryMode::RateLimitOnly.retries_transient(2));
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

    fn save_thumbnail_bytes(
        dir: &Path,
        id: &str,
        bytes: &[u8],
    ) -> Result<std::path::PathBuf, String> {
        stage_thumbnail(dir, id, bytes)?.publish(dir, id)
    }

    #[test]
    fn thumbnail_preparation_rejects_noncanonical_keys_before_creating_files() {
        let dir = scratch("bad-key");
        let cache = dir.0.join("cache");
        let bytes = image_bytes(Png, 2);
        for bad in [
            "unrelated",
            "wrld_x",
            &format!("{ID}/child"),
            &format!("{ID}:42"),
            &ID.to_uppercase(),
        ] {
            assert!(stage_thumbnail(&cache, bad, &bytes).is_err());
            assert!(!cache.exists());
        }
    }

    #[test]
    fn a_saved_thumbnail_must_be_a_real_image() {
        let dir = scratch("bad-image");
        for (format, ext) in [(Jpeg, "jpg"), (Png, "png"), (WebP, "webp")] {
            let original = image_bytes(format, 3);
            let path = save_thumbnail_bytes(&dir.0, ID, &original).unwrap();
            assert_eq!(path, dir.0.join(format!("{ID}.{ext}")));
            assert_eq!(thumbnail_extension(&path), Some(ext));
            for bad in [
                &b""[..],
                b"<html>not an image</html>",
                &original[..12],
                &original[..original.len() / 2],
                &original[..original.len() - 1],
            ] {
                assert!(
                    save_thumbnail_bytes(&dir.0, ID, bad).is_err(),
                    "{ext} {}",
                    bad.len()
                );
                assert_eq!(std::fs::read(&path).unwrap(), original);
            }
        }
    }

    #[test]
    fn thumbnail_rejects_broken_pixels_and_excessive_dimensions() {
        let dir = scratch("decode");
        let original = image_bytes(Png, 3);
        let path = save_thumbnail_bytes(&dir.0, ID, &original).unwrap();
        let mut broken = original.clone();
        let data = broken.windows(4).position(|s| s == b"IDAT").unwrap();
        broken[data + 4] ^= 0xff;
        for bad in [broken, image_bytes(Png, 8193)] {
            assert!(save_thumbnail_bytes(&dir.0, ID, &bad).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn thumbnail_writers_own_distinct_temporary_files() {
        let dir = scratch("overlap");
        let first = image_bytes(Png, 2);
        let second = image_bytes(Png, 3);
        let a = stage_thumbnail(&dir.0, ID, &first).unwrap();
        let b = stage_thumbnail(&dir.0, ID, &second).unwrap();
        assert_ne!(a.temporary, b.temporary);
        let path = a.publish(&dir.0, ID).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), first);
        assert_eq!(b.publish(&dir.0, ID).unwrap(), path);
        assert_eq!(std::fs::read(&path).unwrap(), second);
        drop(stage_thumbnail(&dir.0, ID, &first).unwrap());
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn thumbnail_failed_rename_never_unlinks_the_destination() {
        let dir = scratch("rename");
        let original = image_bytes(Png, 3);
        let path = save_thumbnail_bytes(&dir.0, ID, &original).unwrap();
        let pending = stage_thumbnail(&dir.0, ID, &image_bytes(Png, 4)).unwrap();
        std::fs::remove_file(&pending.temporary).unwrap();
        assert!(pending.publish(&dir.0, ID).is_err());
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
}
