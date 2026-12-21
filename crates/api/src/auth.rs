//! Authentication (ADR 0011): single admin with argon2id password, DB-backed session cookies,
//! API key, and optional local-network bypass or trusted forward-auth header.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::Json;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use fanfarr_db::{Database, DbError, now_ms, repo_auth};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::AppState;
use crate::error::{ApiError, ApiResult};

const COOKIE: &str = "fanfarr_session";
const SESSION_DAYS: i64 = 30;
const API_KEY_SETTING: &str = "auth.api_key";
const LOGIN_WINDOW: Duration = Duration::from_secs(300);
const LOGIN_ATTEMPTS: u32 = 10;

/// How requests are authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// Session or API key required for everything.
    #[default]
    Required,
    /// Requests from private/loopback addresses skip authentication.
    DisabledForLocalAddresses,
    /// Trust a user header set by a forward-auth proxy (Authelia, Authentik…).
    External,
}

#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    pub mode: AuthMode,
    /// Header carrying the user name in `External` mode.
    pub external_header: String,
    /// Peers allowed to set `external_header`.
    pub trusted_proxies: Vec<IpAddr>,
}

/// Who made the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Principal {
    User(String),
    ApiKey,
    Local,
    External(String),
}

#[derive(Debug, Default)]
pub(crate) struct LoginLimiter {
    attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl LoginLimiter {
    fn allow(&self, ip: IpAddr) -> bool {
        let mut map = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, (_, start)| start.elapsed() < LOGIN_WINDOW);
        let entry = map.entry(ip).or_insert((0, Instant::now()));
        entry.0 += 1;
        entry.0 <= LOGIN_ATTEMPTS
    }

    fn reset(&self, ip: IpAddr) {
        self.attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&ip);
    }
}

pub(crate) fn hash_password(password: &str) -> Result<String, ApiError> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|e| ApiError::internal(&e))
}

fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

fn random_token() -> Result<String, ApiError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal(&e))?;
    Ok(hex::encode(bytes))
}

fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Constant-time string comparison.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0_u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Create the API key on first start.
pub async fn ensure_api_key(db: &Database) -> Result<(), DbError> {
    if db.settings().get(API_KEY_SETTING).await?.is_none() {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| DbError::Bind(e.to_string()))?;
        db.settings()
            .set(
                API_KEY_SETTING,
                &serde_json::Value::String(hex::encode(bytes)),
            )
            .await?;
    }
    Ok(())
}

async fn api_key(db: &Database) -> Result<Option<String>, DbError> {
    Ok(db
        .settings()
        .get(API_KEY_SETTING)
        .await?
        .and_then(|v| v.as_str().map(str::to_owned)))
}

fn cookie_value(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| {
            pair.trim()
                .strip_prefix(&format!("{COOKIE}="))
                .map(str::to_owned)
        })
}

fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

fn peer(request: &Request) -> Option<IpAddr> {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip())
}

/// Reject cross-site mutating requests authenticated by cookie (CSRF defence in depth on top of
/// `SameSite=Lax`).
fn origin_ok(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok());
    let origin_host = origin.split("://").nth(1).unwrap_or(origin);
    host.is_some_and(|h| h == origin_host)
}

/// What authentication looks at, extracted from the request so no borrow crosses an await.
struct Seen {
    headers: HeaderMap,
    method: Method,
    peer: Option<IpAddr>,
}

impl Seen {
    fn of(request: &Request) -> Self {
        Self {
            headers: request.headers().clone(),
            method: request.method().clone(),
            peer: peer(request),
        }
    }
}

async fn principal(state: &AppState, seen: &Seen) -> Result<Option<Principal>, DbError> {
    let headers = &seen.headers;
    let config = state.auth_config();
    let peer = seen.peer;

    if config.mode == AuthMode::External
        && peer.is_some_and(|p| config.trusted_proxies.contains(&p))
        && let Some(user) = headers
            .get(config.external_header.as_str())
            .and_then(|v| v.to_str().ok())
        && !user.is_empty()
    {
        return Ok(Some(Principal::External(user.to_owned())));
    }
    if let Some(key) = headers.get("x-api-key").and_then(|v| v.to_str().ok())
        && api_key(state.db())
            .await?
            .is_some_and(|stored| same(&stored, key))
    {
        return Ok(Some(Principal::ApiKey));
    }
    if let Some(token) = cookie_value(headers)
        && let Some(user) = repo_auth::session_user(state.db(), &sha256_hex(&token)).await?
    {
        let mutating = !matches!(seen.method, Method::GET | Method::HEAD | Method::OPTIONS);
        if mutating && !origin_ok(headers) {
            return Ok(None);
        }
        return Ok(Some(Principal::User(user.username)));
    }
    if config.mode == AuthMode::DisabledForLocalAddresses && peer.is_some_and(is_local) {
        return Ok(Some(Principal::Local));
    }
    Ok(None)
}

/// Middleware guarding every non-public route.
pub(crate) async fn require_auth(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let seen = Seen::of(&request);
    match principal(&state, &seen).await {
        Ok(Some(principal)) => {
            request.extensions_mut().insert(principal);
            next.run(request).await
        }
        Ok(None) => ApiError::unauthorized().into_response(),
        Err(error) => ApiError::internal(&error).into_response(),
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AuthStatus {
    /// No admin exists yet: show the setup wizard.
    setup_required: bool,
    authenticated: bool,
    username: Option<String>,
    mode: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct Credentials {
    username: String,
    password: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ApiKey {
    api_key: String,
}

/// Whether setup is needed and who is signed in.
#[utoipa::path(get, path = "/auth/status", tag = "auth", operation_id = "getAuthStatus",
    responses((status = OK, body = AuthStatus)))]
pub(crate) async fn status(
    State(state): State<AppState>,
    request: Request,
) -> ApiResult<Json<AuthStatus>> {
    let seen = Seen::of(&request);
    drop(request);
    let setup_required = repo_auth::user_count(state.db()).await? == 0;
    let who = principal(&state, &seen).await?;
    let username = match &who {
        Some(Principal::User(name) | Principal::External(name)) => Some(name.clone()),
        _ => None,
    };
    let mode = serde_json::to_value(state.auth_config().mode)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    Ok(Json(AuthStatus {
        setup_required,
        authenticated: who.is_some(),
        username,
        mode,
    }))
}

fn validate(credentials: &Credentials) -> ApiResult<()> {
    if credentials.username.trim().is_empty() {
        return Err(ApiError::bad_request("username is required"));
    }
    if credentials.password.chars().count() < 8 {
        return Err(ApiError::bad_request(
            "password must be at least 8 characters",
        ));
    }
    Ok(())
}

fn session_cookie(token: &str, headers: &HeaderMap, max_age: i64) -> ApiResult<HeaderValue> {
    let secure = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        == Some("https");
    let value = format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{}",
        if secure { "; Secure" } else { "" }
    );
    HeaderValue::from_str(&value).map_err(|e| ApiError::internal(&e))
}

async fn start_session(state: &AppState, user_id: i64, headers: &HeaderMap) -> ApiResult<Response> {
    let token = random_token()?;
    let max_age = SESSION_DAYS * 86_400;
    repo_auth::create_session(
        state.db(),
        user_id,
        &sha256_hex(&token),
        now_ms() + max_age * 1000,
    )
    .await?;
    let cookie = session_cookie(&token, headers, max_age)?;
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

/// Create the admin account. Only allowed while no user exists.
#[utoipa::path(post, path = "/auth/setup", tag = "auth", operation_id = "setupAdmin", request_body = Credentials,
    responses((status = NO_CONTENT, description = "Admin created and signed in"), (status = CONFLICT, body = crate::error::Problem)))]
pub(crate) async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(credentials): Json<Credentials>,
) -> ApiResult<Response> {
    validate(&credentials)?;
    if repo_auth::user_count(state.db()).await? > 0 {
        return Err(ApiError::conflict("setup already completed", None));
    }
    let hash = hash_password(&credentials.password)?;
    // Two concurrent setups both pass the count check; the unique username decides.
    let id = repo_auth::create_user(state.db(), credentials.username.trim(), &hash, "admin")
        .await
        .map_err(|e| {
            if e.to_string().to_lowercase().contains("unique") {
                ApiError::conflict("setup already completed", None)
            } else {
                e.into()
            }
        })?;
    start_session(&state, id, &headers).await
}

/// Sign in with username and password; sets the session cookie.
#[utoipa::path(post, path = "/auth/login", tag = "auth", operation_id = "login", request_body = Credentials,
    responses((status = NO_CONTENT), (status = UNAUTHORIZED, body = crate::error::Problem),
              (status = TOO_MANY_REQUESTS, body = crate::error::Problem)))]
pub(crate) async fn login(State(state): State<AppState>, request: Request) -> ApiResult<Response> {
    let ip = peer(&request).unwrap_or(IpAddr::from([0, 0, 0, 0]));
    if !state.limiter().allow(ip) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many login attempts, wait a few minutes",
        ));
    }
    let headers = request.headers().clone();
    let bytes = axum::body::to_bytes(request.into_body(), 64 * 1024)
        .await
        .map_err(|_| ApiError::bad_request("invalid body"))?;
    let credentials: Credentials = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::bad_request("expected {username, password}"))?;
    let user = repo_auth::user_by_name(state.db(), credentials.username.trim()).await?;
    match user {
        Some(user) if verify_password(&credentials.password, &user.password_hash) => {
            state.limiter().reset(ip);
            start_session(&state, user.id, &headers).await
        }
        _ => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid username or password",
        )),
    }
}

/// End the current session.
#[utoipa::path(post, path = "/auth/logout", tag = "auth", operation_id = "logout", responses((status = NO_CONTENT)))]
pub(crate) async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if let Some(token) = cookie_value(&headers) {
        repo_auth::delete_session(state.db(), &sha256_hex(&token)).await?;
    }
    let cookie = session_cookie("", &headers, 0)?;
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

/// The API key for scripts and integrations (`X-Api-Key` header).
#[utoipa::path(get, path = "/auth/api-key", tag = "auth", operation_id = "getApiKey",
    responses((status = OK, body = ApiKey)))]
pub(crate) async fn get_api_key(State(state): State<AppState>) -> ApiResult<Json<ApiKey>> {
    let api_key = api_key(state.db()).await?.unwrap_or_default();
    Ok(Json(ApiKey { api_key }))
}

/// Replace the API key; the old one stops working immediately.
#[utoipa::path(post, path = "/auth/api-key", tag = "auth", operation_id = "regenerateApiKey",
    responses((status = OK, body = ApiKey)))]
pub(crate) async fn regenerate_api_key(State(state): State<AppState>) -> ApiResult<Json<ApiKey>> {
    let key = random_token()?[..32].to_owned();
    state
        .db()
        .settings()
        .set(API_KEY_SETTING, &serde_json::Value::String(key.clone()))
        .await?;
    Ok(Json(ApiKey { api_key: key }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_round_trip() {
        let hash = hash_password("correct horse").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("correct horse", &hash));
        assert!(!verify_password("wrong horse", &hash));
    }

    #[test]
    fn local_addresses() {
        assert!(is_local("192.168.1.10".parse().unwrap()));
        assert!(is_local("::1".parse().unwrap()));
        assert!(!is_local("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn origin_must_match_host() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("music.lan:8687"));
        assert!(origin_ok(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://music.lan:8687"),
        );
        assert!(origin_ok(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!origin_ok(&headers));
    }

    #[test]
    fn limiter_blocks_after_attempts() {
        let limiter = LoginLimiter::default();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        assert!((0..LOGIN_ATTEMPTS).all(|_| limiter.allow(ip)));
        assert!(!limiter.allow(ip));
        limiter.reset(ip);
        assert!(limiter.allow(ip));
    }
}
