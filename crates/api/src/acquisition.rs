//! Providers, quality profile, candidates, downloads and blocklist (milestone 2).

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use fanfarr_db::repo_acquisition::{self, CandidateRow, DownloadRow, ProviderInput, ProviderRow};
use fanfarr_db::repo_requests;
use fanfarr_domain::scoring::{QualityProfile, Rejection};
use fanfarr_jobs::acquisition::{QUALITY_PROFILE_KEY, Search, quality_profile};
use fanfarr_jobs::downloads::{self, DownloadError};
use fanfarr_jobs::{JobError, clients, kinds};
use fanfarr_providers::settings::Secrets;
use fanfarr_providers::{
    DownloadClientSettings, IndexerSettings, Notification, NotifierSettings, ProviderError,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::AppState;
use crate::error::{ApiError, ApiResult, Problem};

impl From<ProviderError> for ApiError {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::Settings(detail) => Self::bad_request(detail),
            other => Self::new(StatusCode::BAD_GATEWAY, other.to_string()),
        }
    }
}

impl From<JobError> for ApiError {
    fn from(error: JobError) -> Self {
        match error {
            JobError::Fatal(detail) => Self::new(StatusCode::UNPROCESSABLE_ENTITY, detail),
            JobError::Retry(detail) => Self::new(StatusCode::BAD_GATEWAY, detail),
        }
    }
}

impl From<DownloadError> for ApiError {
    fn from(error: DownloadError) -> Self {
        match error {
            DownloadError::NotFound => Self::not_found(),
            e @ DownloadError::InvalidState { .. } => Self::conflict(e.to_string(), None),
            DownloadError::Job(e) => e.into(),
            DownloadError::Db(e) => e.into(),
        }
    }
}

// ------------------------------------------------------------------ providers

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProviderKind {
    Indexer,
    DownloadClient,
    Notifier,
}

impl ProviderKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Indexer => "indexer",
            Self::DownloadClient => "download_client",
            Self::Notifier => "notifier",
        }
    }

    fn from_db(kind: &str) -> Self {
        match kind {
            "indexer" => Self::Indexer,
            "notifier" => Self::Notifier,
            _ => Self::DownloadClient,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Provider {
    id: i64,
    kind: ProviderKind,
    /// `torznab`, `youtube`, `qbittorrent`, `webhook`, `jellyfin`, `plex` or `navidrome`.
    implementation: String,
    name: String,
    enabled: bool,
    /// Lower runs first.
    priority: i64,
    /// Implementation settings; secrets are masked.
    #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
    settings: serde_json::Value,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ProviderBody {
    kind: ProviderKind,
    name: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default = "default_priority")]
    priority: i64,
    /// Tagged by `implementation`: `{"implementation": "torznab", "url": …, "api_key": …}`,
    /// `{"implementation": "youtube"}` or `{"implementation": "qbittorrent", "url": …, …}`.
    #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
    settings: serde_json::Value,
}

const fn yes() -> bool {
    true
}
const fn default_priority() -> i64 {
    25
}

/// Parsed and validated settings, secrets merged with what is stored.
enum Typed {
    Indexer(IndexerSettings),
    Client(DownloadClientSettings),
    Notifier(NotifierSettings),
}

impl Typed {
    fn parse(
        kind: ProviderKind,
        value: serde_json::Value,
        stored: Option<&ProviderRow>,
    ) -> ApiResult<Self> {
        let bad = |e: serde_json::Error| ApiError::bad_request(format!("invalid settings: {e}"));
        let typed = match kind {
            ProviderKind::Indexer => {
                let mut s: IndexerSettings = serde_json::from_value(value).map_err(bad)?;
                if let Some(old) =
                    stored.and_then(|r| serde_json::from_str::<IndexerSettings>(&r.settings).ok())
                {
                    s = s.merge_secrets(&old);
                }
                s.validate()?;
                Self::Indexer(s)
            }
            ProviderKind::DownloadClient => {
                let mut s: DownloadClientSettings = serde_json::from_value(value).map_err(bad)?;
                if let Some(old) = stored
                    .and_then(|r| serde_json::from_str::<DownloadClientSettings>(&r.settings).ok())
                {
                    s = s.merge_secrets(&old);
                }
                s.validate()?;
                Self::Client(s)
            }
            ProviderKind::Notifier => {
                let mut s: NotifierSettings = serde_json::from_value(value).map_err(bad)?;
                if let Some(old) =
                    stored.and_then(|r| serde_json::from_str::<NotifierSettings>(&r.settings).ok())
                {
                    s = s.merge_secrets(&old);
                }
                s.validate()?;
                Self::Notifier(s)
            }
        };
        Ok(typed)
    }

    fn implementation(&self) -> &'static str {
        match self {
            Self::Indexer(IndexerSettings::Torznab { .. }) => "torznab",
            Self::Indexer(IndexerSettings::Youtube { .. }) => "youtube",
            Self::Client(DownloadClientSettings::Qbittorrent { .. }) => "qbittorrent",
            Self::Notifier(NotifierSettings::Webhook { .. }) => "webhook",
            Self::Notifier(NotifierSettings::Jellyfin { .. }) => "jellyfin",
            Self::Notifier(NotifierSettings::Plex { .. }) => "plex",
            Self::Notifier(NotifierSettings::Navidrome { .. }) => "navidrome",
        }
    }

    fn json(&self) -> String {
        match self {
            Self::Indexer(s) => serde_json::to_string(s),
            Self::Client(s) => serde_json::to_string(s),
            Self::Notifier(s) => serde_json::to_string(s),
        }
        .unwrap_or_else(|_| "{}".into())
    }
}

fn provider_out(row: ProviderRow) -> Provider {
    let kind = ProviderKind::from_db(&row.kind);
    let settings = match kind {
        ProviderKind::Indexer => serde_json::from_str::<IndexerSettings>(&row.settings)
            .ok()
            .map(|s| serde_json::to_value(s.masked())),
        ProviderKind::DownloadClient => {
            serde_json::from_str::<DownloadClientSettings>(&row.settings)
                .ok()
                .map(|s| serde_json::to_value(s.masked()))
        }
        ProviderKind::Notifier => serde_json::from_str::<NotifierSettings>(&row.settings)
            .ok()
            .map(|s| serde_json::to_value(s.masked())),
    }
    .and_then(Result::ok)
    .unwrap_or_else(|| serde_json::json!({}));
    Provider {
        id: row.id,
        kind,
        implementation: row.implementation,
        name: row.name,
        enabled: row.enabled != 0,
        priority: row.priority,
        settings,
    }
}

fn check_name(name: &str) -> ApiResult<()> {
    if name.trim().is_empty() || name.len() > 100 {
        return Err(ApiError::bad_request("name must be 1–100 characters"));
    }
    Ok(())
}

fn unique_name(error: fanfarr_db::DbError) -> ApiError {
    if error.to_string().to_lowercase().contains("unique") {
        ApiError::conflict("a provider with this name already exists", None)
    } else {
        error.into()
    }
}

#[utoipa::path(get, path = "/providers", tag = "providers", operation_id = "listProviders",
    responses((status = OK, body = Vec<Provider>)))]
pub(crate) async fn list_providers(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<Provider>>> {
    let rows = repo_acquisition::providers(state.db(), None, false).await?;
    Ok(Json(rows.into_iter().map(provider_out).collect()))
}

#[utoipa::path(post, path = "/providers", tag = "providers", operation_id = "createProvider", request_body = ProviderBody,
    responses((status = CREATED, body = Provider), (status = BAD_REQUEST, body = Problem), (status = CONFLICT, body = Problem)))]
pub(crate) async fn create_provider(
    State(state): State<AppState>,
    Json(body): Json<ProviderBody>,
) -> ApiResult<(StatusCode, Json<Provider>)> {
    check_name(&body.name)?;
    let typed = Typed::parse(body.kind, body.settings, None)?;
    let settings = typed.json();
    let id = repo_acquisition::insert_provider(
        state.db(),
        &ProviderInput {
            kind: body.kind.as_str(),
            implementation: typed.implementation(),
            name: body.name.trim(),
            enabled: body.enabled,
            priority: body.priority,
            settings: &settings,
        },
    )
    .await
    .map_err(unique_name)?;
    let row = repo_acquisition::provider(state.db(), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok((StatusCode::CREATED, Json(provider_out(row))))
}

#[utoipa::path(put, path = "/providers/{id}", tag = "providers", operation_id = "updateProvider", request_body = ProviderBody,
    params(("id" = i64, Path)), responses((status = OK, body = Provider), (status = NOT_FOUND, body = Problem)))]
pub(crate) async fn update_provider(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<ProviderBody>,
) -> ApiResult<Json<Provider>> {
    check_name(&body.name)?;
    let stored = repo_acquisition::provider(state.db(), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if stored.kind != body.kind.as_str() {
        return Err(ApiError::bad_request("a provider's kind cannot change"));
    }
    let typed = Typed::parse(body.kind, body.settings, Some(&stored))?;
    let settings = typed.json();
    repo_acquisition::update_provider(
        state.db(),
        id,
        &ProviderInput {
            kind: body.kind.as_str(),
            implementation: typed.implementation(),
            name: body.name.trim(),
            enabled: body.enabled,
            priority: body.priority,
            settings: &settings,
        },
    )
    .await
    .map_err(unique_name)?;
    let row = repo_acquisition::provider(state.db(), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(provider_out(row)))
}

#[utoipa::path(delete, path = "/providers/{id}", tag = "providers", operation_id = "deleteProvider",
    params(("id" = i64, Path)), responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem)))]
pub(crate) async fn delete_provider(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    if repo_acquisition::delete_provider(state.db(), id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct TestBody {
    /// When testing an existing provider, its id: masked secrets are taken from storage.
    id: Option<i64>,
    kind: ProviderKind,
    #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
    settings: serde_json::Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TestResult {
    message: String,
}

#[utoipa::path(post, path = "/providers/test", tag = "providers", operation_id = "testProvider", request_body = TestBody,
    responses((status = OK, body = TestResult), (status = BAD_GATEWAY, body = Problem), (status = BAD_REQUEST, body = Problem)))]
pub(crate) async fn test_provider(
    State(state): State<AppState>,
    Json(body): Json<TestBody>,
) -> ApiResult<Json<TestResult>> {
    let stored = match body.id {
        Some(id) => repo_acquisition::provider(state.db(), id).await?,
        None => None,
    };
    let typed = Typed::parse(body.kind, body.settings, stored.as_ref())?;
    let acq = &state.ctx().acquisition;
    let row = ProviderRow {
        id: 0,
        kind: body.kind.as_str().into(),
        implementation: typed.implementation().into(),
        name: String::new(),
        enabled: 1,
        priority: 0,
        settings: typed.json(),
        created_at: 0,
        updated_at: 0,
    };
    let message = match typed {
        Typed::Indexer(IndexerSettings::Torznab { .. }) => {
            let clients::Indexer::Torznab(client) = clients::indexer(acq, &row)? else {
                unreachable!("torznab settings")
            };
            client.test().await?;
            "Torznab endpoint answered".to_owned()
        }
        Typed::Indexer(IndexerSettings::Youtube { .. }) => {
            format!("yt-dlp {}", acq.ytdlp.version().await?)
        }
        Typed::Notifier(n) => {
            let test = Notification {
                event: "test".into(),
                message: "Test notification from fanfarr".into(),
                request_id: None,
            };
            n.send(&acq.http, &test).await?;
            "Notification delivered".to_owned()
        }
        Typed::Client(_) => format!(
            "qBittorrent {}",
            clients::qbittorrent(acq, &row)?.version().await?
        ),
    };
    Ok(Json(TestResult { message }))
}

// ------------------------------------------------------------------ quality profile

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AudioFormat {
    #[serde(rename = "flac_24")]
    Flac24,
    Flac,
    Alac,
    #[serde(rename = "mp3_v0")]
    Mp3V0,
    #[serde(rename = "mp3_320")]
    Mp3320,
    Mp3,
    Aac,
    Opus,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct QualityProfileBody {
    /// Acceptable formats, best first; anything else is rejected.
    formats: Vec<AudioFormat>,
    /// Fall back to YouTube for tracks torrents cannot provide.
    allow_youtube: bool,
    min_seeders: u32,
    /// Candidates scoring at least this (0–100) are grabbed without review.
    auto_grab_threshold: u32,
}

fn to_body(profile: &QualityProfile) -> ApiResult<QualityProfileBody> {
    serde_json::to_value(profile)
        .and_then(serde_json::from_value)
        .map_err(|e| ApiError::internal(&e))
}

#[utoipa::path(get, path = "/settings/quality", tag = "settings", operation_id = "getQualityProfile",
    responses((status = OK, body = QualityProfileBody)))]
pub(crate) async fn get_quality(
    State(state): State<AppState>,
) -> ApiResult<Json<QualityProfileBody>> {
    Ok(Json(to_body(&quality_profile(state.ctx()).await?)?))
}

#[utoipa::path(put, path = "/settings/quality", tag = "settings", operation_id = "putQualityProfile", request_body = QualityProfileBody,
    responses((status = OK, body = QualityProfileBody), (status = BAD_REQUEST, body = Problem)))]
pub(crate) async fn put_quality(
    State(state): State<AppState>,
    Json(body): Json<QualityProfileBody>,
) -> ApiResult<Json<QualityProfileBody>> {
    if body.formats.is_empty() {
        return Err(ApiError::bad_request("at least one format is required"));
    }
    if body.auto_grab_threshold > 100 {
        return Err(ApiError::bad_request("auto_grab_threshold must be 0–100"));
    }
    let value = serde_json::to_value(&body).map_err(|e| ApiError::internal(&e))?;
    let profile: QualityProfile =
        serde_json::from_value(value.clone()).map_err(|e| ApiError::bad_request(e.to_string()))?;
    state
        .db()
        .settings()
        .set(QUALITY_PROFILE_KEY, &value)
        .await?;
    Ok(Json(to_body(&profile)?))
}

// ------------------------------------------------------------------ candidates

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CandidateOut {
    id: i64,
    /// `torrent` or `youtube`.
    source: String,
    /// Set for per-track (YouTube) candidates.
    track_mbid: Option<String>,
    title: String,
    url: String,
    size_bytes: Option<i64>,
    seeders: Option<i64>,
    duration_ms: Option<i64>,
    channel: Option<String>,
    format: Option<String>,
    score: i64,
    accepted: bool,
    /// Why it was rejected, in words.
    rejections: Vec<String>,
}

fn candidate_out(c: CandidateRow) -> CandidateOut {
    let rejections: Vec<Rejection> = serde_json::from_str(&c.rejections).unwrap_or_default();
    CandidateOut {
        id: c.id,
        source: c.source,
        track_mbid: c.track_mbid,
        title: c.title,
        url: c.url,
        size_bytes: c.size_bytes,
        seeders: c.seeders,
        duration_ms: c.duration_ms,
        channel: c.channel,
        format: c.format,
        score: c.score,
        accepted: rejections.is_empty(),
        rejections: rejections.iter().map(Rejection::describe).collect(),
    }
}

#[utoipa::path(get, path = "/requests/{id}/candidates", tag = "requests", operation_id = "listCandidates",
    params(("id" = i64, Path)), responses((status = OK, body = Vec<CandidateOut>)))]
pub(crate) async fn list_candidates(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Vec<CandidateOut>>> {
    Ok(Json(
        repo_acquisition::candidates(state.db(), id)
            .await?
            .into_iter()
            .map(candidate_out)
            .collect(),
    ))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Grabbed {
    download_id: i64,
}

#[utoipa::path(post, path = "/requests/{id}/candidates/{candidate_id}/grab", tag = "requests", operation_id = "grabCandidate",
    params(("id" = i64, Path), ("candidate_id" = i64, Path)),
    responses((status = OK, body = Grabbed), (status = NOT_FOUND, body = Problem), (status = UNPROCESSABLE_ENTITY, body = Problem)))]
pub(crate) async fn grab_candidate(
    State(state): State<AppState>,
    Path((id, candidate_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Grabbed>> {
    let candidate = repo_acquisition::candidate(state.db(), candidate_id)
        .await?
        .filter(|c| c.request_id == id)
        .ok_or_else(ApiError::not_found)?;
    let tracks: Vec<String> = match candidate.track_mbid {
        Some(mbid) => vec![mbid],
        None => repo_requests::tracks(state.db(), id)
            .await?
            .into_iter()
            .filter(|t| !matches!(t.status.as_str(), "imported" | "importing"))
            .map(|t| t.track_mbid)
            .collect(),
    };
    let download_id = fanfarr_jobs::acquisition::grab(state.ctx(), candidate_id, &tracks).await?;
    Ok(Json(Grabbed { download_id }))
}

#[utoipa::path(post, path = "/requests/{id}/search", tag = "requests", operation_id = "searchRequest",
    params(("id" = i64, Path)), responses((status = ACCEPTED), (status = NOT_FOUND, body = Problem)))]
pub(crate) async fn search_request(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    repo_requests::get(state.db(), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    state
        .ctx()
        .queue
        .push(kinds::SEARCH, &Search { request_id: id })
        .await?;
    Ok(StatusCode::ACCEPTED)
}

// ------------------------------------------------------------------ downloads

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DownloadOut {
    id: i64,
    request_id: i64,
    request_title: String,
    artist_credit: String,
    /// `qbittorrent` or `ytdlp`.
    client: String,
    title: String,
    /// `queued`, `downloading`, `paused`, `completed`, `importing`, `imported` or `failed`.
    status: String,
    /// Percent.
    progress: i64,
    size_bytes: Option<i64>,
    track_mbid: Option<String>,
    error: Option<String>,
    created_at: i64,
    updated_at: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DownloadQuery {
    /// Only downloads still in progress (queued, downloading, paused, completed, importing).
    active: Option<bool>,
    request_id: Option<i64>,
    limit: Option<u64>,
}

async fn downloads_out(state: &AppState, rows: Vec<DownloadRow>) -> ApiResult<Vec<DownloadOut>> {
    let mut requests: HashMap<i64, (String, String)> = HashMap::new();
    let mut out = Vec::with_capacity(rows.len());
    for d in rows {
        if let std::collections::hash_map::Entry::Vacant(slot) = requests.entry(d.request_id) {
            let r = repo_requests::get(state.db(), d.request_id).await?;
            slot.insert(r.map(|r| (r.title, r.artist_credit)).unwrap_or_default());
        }
        let (request_title, artist_credit) = requests[&d.request_id].clone();
        out.push(DownloadOut {
            id: d.id,
            request_id: d.request_id,
            request_title,
            artist_credit,
            client: d.client,
            title: d.title,
            status: d.status,
            progress: d.progress,
            size_bytes: d.size_bytes,
            track_mbid: d.track_mbid,
            error: d.error,
            created_at: d.created_at,
            updated_at: d.updated_at,
        });
    }
    Ok(out)
}

#[utoipa::path(get, path = "/downloads", tag = "downloads", operation_id = "listDownloads", params(DownloadQuery),
    responses((status = OK, body = Vec<DownloadOut>)))]
pub(crate) async fn list_downloads(
    State(state): State<AppState>,
    Query(q): Query<DownloadQuery>,
) -> ApiResult<Json<Vec<DownloadOut>>> {
    let statuses: &[&str] = if q.active.unwrap_or(false) {
        &["queued", "downloading", "paused", "completed", "importing"]
    } else {
        &[]
    };
    let rows = repo_acquisition::downloads(
        state.db(),
        statuses,
        q.request_id,
        q.limit.unwrap_or(100).min(500),
    )
    .await?;
    Ok(Json(downloads_out(&state, rows).await?))
}

#[utoipa::path(post, path = "/downloads/{id}/pause", tag = "downloads", operation_id = "pauseDownload",
    params(("id" = i64, Path)), responses((status = NO_CONTENT), (status = CONFLICT, body = Problem)))]
pub(crate) async fn pause_download(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    downloads::pause(state.ctx(), id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/downloads/{id}/resume", tag = "downloads", operation_id = "resumeDownload",
    params(("id" = i64, Path)), responses((status = NO_CONTENT), (status = CONFLICT, body = Problem)))]
pub(crate) async fn resume_download(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    downloads::resume(state.ctx(), id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RemoveQuery {
    /// Never grab this release again, and search for another one.
    blocklist: Option<bool>,
}

#[utoipa::path(delete, path = "/downloads/{id}", tag = "downloads", operation_id = "removeDownload",
    params(("id" = i64, Path), RemoveQuery), responses((status = NO_CONTENT), (status = CONFLICT, body = Problem)))]
pub(crate) async fn remove_download(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult<StatusCode> {
    downloads::remove(state.ctx(), id, q.blocklist.unwrap_or(false)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------------ blocklist

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BlocklistEntry {
    id: i64,
    source: String,
    title: String,
    reason: String,
    created_at: i64,
}

#[utoipa::path(get, path = "/blocklist", tag = "downloads", operation_id = "listBlocklist",
    responses((status = OK, body = Vec<BlocklistEntry>)))]
pub(crate) async fn list_blocklist(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<BlocklistEntry>>> {
    let rows = repo_acquisition::blocklist(state.db(), 500).await?;
    Ok(Json(
        rows.into_iter()
            .map(|b| BlocklistEntry {
                id: b.id,
                source: b.source,
                title: b.title,
                reason: b.reason,
                created_at: b.created_at,
            })
            .collect(),
    ))
}

#[utoipa::path(delete, path = "/blocklist/{id}", tag = "downloads", operation_id = "deleteBlocklistEntry",
    params(("id" = i64, Path)), responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem)))]
pub(crate) async fn delete_blocklist(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    if repo_acquisition::unblock(state.db(), id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}
