//! Album and track requests.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use fanfarr_db::{repo_catalog, repo_history, repo_requests};
use fanfarr_jobs::requests::{self, RequestError, RequestTarget};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::AppState;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RequestKind {
    Album,
    Track,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct NewRequest {
    kind: RequestKind,
    /// Release group MBID (album) or recording MBID (track).
    mbid: String,
    /// Display title until MusicBrainz data is resolved.
    title: String,
    artist_credit: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Created {
    id: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RequestSummary {
    id: i64,
    kind: RequestKind,
    title: String,
    artist_credit: String,
    /// `resolving`, `wanted`, `searching`, `needs_review`, `downloading`, `importing`, `partial`,
    /// `imported` or `failed`.
    status: String,
    release_group_mbid: Option<String>,
    release_mbid: Option<String>,
    edition_locked: bool,
    cover_url: Option<String>,
    tracks_total: usize,
    tracks_imported: usize,
    last_error: Option<String>,
    created_at: i64,
    updated_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RequestTrack {
    track_mbid: String,
    recording_mbid: String,
    disc: i64,
    position: i64,
    title: String,
    artist_credit: String,
    length_ms: Option<i64>,
    status: String,
    last_error: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct EditionInfo {
    mbid: String,
    title: String,
    country: Option<String>,
    date: Option<String>,
    formats: String,
    track_count: i64,
    disc_count: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HistoryEntry {
    id: i64,
    event: String,
    message: String,
    created_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RequestDetail {
    #[serde(flatten)]
    summary: RequestSummary,
    edition: Option<EditionInfo>,
    tracks: Vec<RequestTrack>,
    history: Vec<HistoryEntry>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListQuery {
    /// Filter by status.
    status: Option<String>,
    /// Page size (default 50, max 200).
    limit: Option<u64>,
    offset: Option<u64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ChooseEdition {
    release_mbid: String,
}

async fn summary(state: &AppState, row: repo_requests::RequestRow) -> ApiResult<RequestSummary> {
    let tracks = repo_requests::tracks(state.db(), row.id).await?;
    Ok(RequestSummary {
        id: row.id,
        kind: if row.kind == "track" {
            RequestKind::Track
        } else {
            RequestKind::Album
        },
        cover_url: row
            .release_group_mbid
            .as_deref()
            .map(|g| state.ctx().musicbrainz.release_group_cover_url(g, 250)),
        tracks_total: tracks.len(),
        tracks_imported: tracks.iter().filter(|t| t.status == "imported").count(),
        title: row.title,
        artist_credit: row.artist_credit,
        status: row.status,
        release_group_mbid: row.release_group_mbid,
        release_mbid: row.release_mbid,
        edition_locked: row.edition_locked != 0,
        last_error: row.last_error,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn valid_mbid(mbid: &str) -> ApiResult<()> {
    mbid.parse::<fanfarr_domain::Mbid>()
        .map(|_| ())
        .map_err(|e| ApiError::bad_request(e.to_string()))
}

/// Request an album or a track.
#[utoipa::path(post, path = "/requests", tag = "requests", operation_id = "createRequest", request_body = NewRequest,
    responses((status = CREATED, body = Created), (status = CONFLICT, body = crate::error::Problem)))]
pub(crate) async fn create(
    State(state): State<AppState>,
    Json(body): Json<NewRequest>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    valid_mbid(&body.mbid)?;
    let target = match body.kind {
        RequestKind::Album => RequestTarget::Album {
            release_group_mbid: body.mbid,
        },
        RequestKind::Track => RequestTarget::Track {
            recording_mbid: body.mbid,
        },
    };
    match requests::create(state.ctx(), &target, &body.title, &body.artist_credit).await {
        Ok(id) => Ok((StatusCode::CREATED, Json(Created { id }))),
        Err(RequestError::Duplicate(id)) => Err(ApiError::conflict("already requested", Some(id))),
        Err(RequestError::Db(e)) => Err(e.into()),
    }
}

/// Requests, newest first.
#[utoipa::path(get, path = "/requests", tag = "requests", operation_id = "listRequests", params(ListQuery),
    responses((status = OK, body = Vec<RequestSummary>)))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<Vec<RequestSummary>>> {
    let rows = repo_requests::list(
        state.db(),
        query.status.as_deref(),
        query.limit.unwrap_or(50).min(200),
        query.offset.unwrap_or(0),
    )
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(summary(&state, row).await?);
    }
    Ok(Json(out))
}

/// A request with its edition, tracks and history.
#[utoipa::path(get, path = "/requests/{id}", tag = "requests", operation_id = "getRequest",
    params(("id" = i64, Path)), responses((status = OK, body = RequestDetail), (status = NOT_FOUND, body = crate::error::Problem)))]
pub(crate) async fn get(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<RequestDetail>> {
    let row = repo_requests::get(state.db(), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let edition = match row.release_mbid.as_deref() {
        Some(mbid) => repo_catalog::get_release(state.db(), mbid)
            .await?
            .map(|r| EditionInfo {
                mbid: r.mbid,
                title: r.title,
                country: r.country,
                date: r.date,
                formats: r.formats,
                track_count: r.track_count,
                disc_count: r.disc_count,
            }),
        None => None,
    };
    let tracks = repo_requests::tracks(state.db(), id)
        .await?
        .into_iter()
        .map(|t| RequestTrack {
            track_mbid: t.track_mbid,
            recording_mbid: t.recording_mbid,
            disc: t.disc,
            position: t.position,
            title: t.title,
            artist_credit: t.artist_credit,
            length_ms: t.length_ms,
            status: t.status,
            last_error: t.last_error,
        })
        .collect();
    let history = repo_history::list(state.db(), Some(id), 100)
        .await?
        .into_iter()
        .map(|h| HistoryEntry {
            id: h.id,
            event: h.event,
            message: h.message,
            created_at: h.created_at,
        })
        .collect();
    Ok(Json(RequestDetail {
        summary: summary(&state, row).await?,
        edition,
        tracks,
        history,
    }))
}

/// Pin a specific edition; the tracklist is re-resolved.
#[utoipa::path(put, path = "/requests/{id}/edition", tag = "requests", operation_id = "chooseEdition",
    params(("id" = i64, Path)), request_body = ChooseEdition,
    responses((status = ACCEPTED), (status = NOT_FOUND, body = crate::error::Problem)))]
pub(crate) async fn choose_edition(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<ChooseEdition>,
) -> ApiResult<StatusCode> {
    valid_mbid(&body.release_mbid)?;
    repo_requests::get(state.db(), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    requests::choose_edition(state.ctx(), id, &body.release_mbid).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Delete a request. Library files are kept.
#[utoipa::path(delete, path = "/requests/{id}", tag = "requests", operation_id = "deleteRequest",
    params(("id" = i64, Path)), responses((status = NO_CONTENT), (status = NOT_FOUND, body = crate::error::Problem)))]
pub(crate) async fn delete(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    if requests::delete(state.ctx(), id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}
