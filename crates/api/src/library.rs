//! Library: root folders, albums, unmatched files, scan, rename, naming settings, history.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use fanfarr_db::repo_library::{self, FileRow};
use fanfarr_db::{repo_catalog, repo_history};
use fanfarr_domain::naming;
use fanfarr_jobs::kinds;
use fanfarr_jobs::library::{self, LibrarySettings, Rename, Scan};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::AppState;
use crate::error::{ApiError, ApiResult, Problem};

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RootFolder {
    id: i64,
    path: String,
    /// Whether the path exists and is a directory right now.
    accessible: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct NewRootFolder {
    /// Absolute path as the fanfarr container sees it, e.g. `/data/media/music`.
    path: String,
}

#[utoipa::path(get, path = "/library/roots", tag = "library", operation_id = "listRootFolders",
    responses((status = OK, body = Vec<RootFolder>)))]
pub(crate) async fn list_roots(State(state): State<AppState>) -> ApiResult<Json<Vec<RootFolder>>> {
    let rows = repo_library::root_folders(state.db()).await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| RootFolder {
                accessible: std::path::Path::new(&r.path).is_dir(),
                id: r.id,
                path: r.path,
            })
            .collect(),
    ))
}

#[utoipa::path(post, path = "/library/roots", tag = "library", operation_id = "addRootFolder", request_body = NewRootFolder,
    responses((status = CREATED, body = RootFolder), (status = BAD_REQUEST, body = Problem), (status = CONFLICT, body = Problem)))]
pub(crate) async fn add_root(
    State(state): State<AppState>,
    Json(body): Json<NewRootFolder>,
) -> ApiResult<(StatusCode, Json<RootFolder>)> {
    let path = body.path.trim().trim_end_matches('/').to_owned();
    if !path.starts_with('/') {
        return Err(ApiError::bad_request("the path must be absolute"));
    }
    let dir = std::path::PathBuf::from(&path);
    if !dir.is_dir() {
        return Err(ApiError::bad_request(format!(
            "{path} does not exist or is not a folder"
        )));
    }
    let id = repo_library::add_root_folder(state.db(), &path)
        .await
        .map_err(|e| {
            if e.to_string().to_lowercase().contains("unique") {
                ApiError::conflict("this folder is already a root", None)
            } else {
                e.into()
            }
        })?;
    state
        .ctx()
        .queue
        .push(kinds::LIBRARY_SCAN, &Scan {})
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(RootFolder {
            id,
            path,
            accessible: true,
        }),
    ))
}

#[utoipa::path(delete, path = "/library/roots/{id}", tag = "library", operation_id = "deleteRootFolder",
    params(("id" = i64, Path)), responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem)))]
pub(crate) async fn delete_root(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    // Files stay on disk; only fanfarr forgets them.
    if repo_library::delete_root_folder(state.db(), id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LibraryAlbum {
    release_mbid: String,
    release_group_mbid: String,
    title: String,
    artist_credit: String,
    year: Option<String>,
    track_count: i64,
    file_count: i64,
    size_bytes: i64,
    cover_url: String,
}

#[utoipa::path(get, path = "/library/albums", tag = "library", operation_id = "listLibraryAlbums",
    responses((status = OK, body = Vec<LibraryAlbum>)))]
pub(crate) async fn albums(State(state): State<AppState>) -> ApiResult<Json<Vec<LibraryAlbum>>> {
    let rows = repo_library::library_albums(state.db()).await?;
    Ok(Json(
        rows.into_iter()
            .map(|a| LibraryAlbum {
                cover_url: state
                    .ctx()
                    .musicbrainz
                    .release_group_cover_url(&a.release_group_mbid, 250),
                year: a
                    .date
                    .as_deref()
                    .and_then(|d| d.get(..4))
                    .map(str::to_owned),
                release_mbid: a.mbid,
                release_group_mbid: a.release_group_mbid,
                title: a.title,
                artist_credit: a.artist_credit,
                track_count: a.track_count,
                file_count: a.file_count,
                size_bytes: a.size_bytes,
            })
            .collect(),
    ))
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LibraryTrack {
    track_mbid: String,
    disc: i64,
    position: i64,
    title: String,
    artist_credit: String,
    length_ms: Option<i64>,
    file: Option<LibraryFile>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LibraryFile {
    id: i64,
    /// Absolute path as the backend sees it.
    path: String,
    /// Path inside its library root folder.
    relative_path: String,
    format: String,
    size_bytes: i64,
    duration_ms: Option<i64>,
}

impl LibraryFile {
    fn new(f: FileRow, roots: &std::collections::HashMap<i64, String>) -> Self {
        let relative_path = roots
            .get(&f.root_id)
            .and_then(|root| std::path::Path::new(&f.path).strip_prefix(root).ok())
            .map_or_else(|| f.path.clone(), |p| p.to_string_lossy().into_owned());
        Self {
            id: f.id,
            relative_path,
            path: f.path,
            format: f.format,
            size_bytes: f.size_bytes,
            duration_ms: f.duration_ms,
        }
    }
}

async fn root_paths(state: &AppState) -> ApiResult<std::collections::HashMap<i64, String>> {
    Ok(repo_library::root_folders(state.db())
        .await?
        .into_iter()
        .map(|r| (r.id, r.path))
        .collect())
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LibraryAlbumDetail {
    release_mbid: String,
    title: String,
    artist_credit: String,
    date: Option<String>,
    formats: String,
    cover_url: String,
    tracks: Vec<LibraryTrack>,
}

#[utoipa::path(get, path = "/library/albums/{mbid}", tag = "library", operation_id = "getLibraryAlbum",
    params(("mbid" = String, Path, description = "Release MBID")),
    responses((status = OK, body = LibraryAlbumDetail), (status = NOT_FOUND, body = Problem)))]
pub(crate) async fn album(
    State(state): State<AppState>,
    Path(mbid): Path<String>,
) -> ApiResult<Json<LibraryAlbumDetail>> {
    let release = repo_catalog::get_release(state.db(), &mbid)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let roots = root_paths(&state).await?;
    let mut files: std::collections::HashMap<String, FileRow> =
        repo_library::files_of_release(state.db(), &mbid)
            .await?
            .into_iter()
            .filter_map(|f| f.track_mbid.clone().map(|m| (m, f)))
            .collect();
    let tracks = repo_catalog::release_tracks(state.db(), &mbid)
        .await?
        .into_iter()
        .map(|t| LibraryTrack {
            file: files.remove(&t.mbid).map(|f| LibraryFile::new(f, &roots)),
            track_mbid: t.mbid,
            disc: t.disc,
            position: t.position,
            title: t.title,
            artist_credit: t.artist_credit,
            length_ms: t.length_ms,
        })
        .collect();
    Ok(Json(LibraryAlbumDetail {
        cover_url: state
            .ctx()
            .musicbrainz
            .release_group_cover_url(&release.release_group_mbid, 500),
        release_mbid: release.mbid,
        title: release.title,
        artist_credit: release.artist_credit,
        date: release.date,
        formats: release.formats,
        tracks,
    }))
}

#[utoipa::path(get, path = "/library/unmatched", tag = "library", operation_id = "listUnmatchedFiles",
    responses((status = OK, body = Vec<LibraryFile>)))]
pub(crate) async fn unmatched(State(state): State<AppState>) -> ApiResult<Json<Vec<LibraryFile>>> {
    let roots = root_paths(&state).await?;
    Ok(Json(
        repo_library::unmatched_files(state.db(), 1000)
            .await?
            .into_iter()
            .map(|f| LibraryFile::new(f, &roots))
            .collect(),
    ))
}

#[utoipa::path(post, path = "/library/scan", tag = "library", operation_id = "scanLibrary",
    responses((status = ACCEPTED)))]
pub(crate) async fn scan(State(state): State<AppState>) -> ApiResult<StatusCode> {
    state
        .ctx()
        .queue
        .push(kinds::LIBRARY_SCAN, &Scan {})
        .await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RenameItem {
    file_id: i64,
    from: String,
    to: String,
}

#[utoipa::path(get, path = "/library/rename", tag = "library", operation_id = "previewRename",
    responses((status = OK, body = Vec<RenameItem>, description = "Files whose path differs from the naming template")))]
pub(crate) async fn rename_preview(
    State(state): State<AppState>,
) -> ApiResult<Json<Vec<RenameItem>>> {
    let plan = library::rename_plan(state.ctx()).await?;
    Ok(Json(
        plan.into_iter()
            .map(|i| RenameItem {
                file_id: i.file_id,
                from: i.from,
                to: i.to,
            })
            .collect(),
    ))
}

#[utoipa::path(post, path = "/library/rename", tag = "library", operation_id = "applyRename",
    responses((status = ACCEPTED)))]
pub(crate) async fn rename_apply(State(state): State<AppState>) -> ApiResult<StatusCode> {
    state.ctx().queue.push(kinds::RENAME, &Rename {}).await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub(crate) struct LibrarySettingsBody {
    /// Naming template; tokens: `{album_artist}`, `{artist}`, `{album}`, `{year}`, `{title}`,
    /// `{track}`, `{track:02}`, `{disc}`, `{disc:02}`, `{disc_prefix}`, `{release_type}`.
    template: String,
    /// Rewrite tags on import (torrent files are then copied rather than hardlinked).
    retag: bool,
    /// AcoustID application key for the fingerprint fallback; masked on read, empty disables.
    acoustid_api_key: String,
    /// Example path rendered from `template` (read-only).
    #[serde(default)]
    example: String,
}

#[utoipa::path(get, path = "/settings/library", tag = "settings", operation_id = "getLibrarySettings",
    responses((status = OK, body = LibrarySettingsBody)))]
pub(crate) async fn get_settings(
    State(state): State<AppState>,
) -> ApiResult<Json<LibrarySettingsBody>> {
    let s = library::settings(state.ctx()).await?;
    Ok(Json(LibrarySettingsBody {
        example: naming::render(&s.template, &naming::sample()).unwrap_or_default(),
        acoustid_api_key: if s.acoustid_api_key.is_empty() {
            String::new()
        } else {
            fanfarr_providers::SECRET_MASK.into()
        },
        template: s.template,
        retag: s.retag,
    }))
}

#[utoipa::path(put, path = "/settings/library", tag = "settings", operation_id = "putLibrarySettings", request_body = LibrarySettingsBody,
    responses((status = OK, body = LibrarySettingsBody), (status = BAD_REQUEST, body = Problem)))]
pub(crate) async fn put_settings(
    State(state): State<AppState>,
    Json(body): Json<LibrarySettingsBody>,
) -> ApiResult<Json<LibrarySettingsBody>> {
    naming::validate(&body.template).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let current = library::settings(state.ctx()).await?;
    let key = if body.acoustid_api_key == fanfarr_providers::SECRET_MASK {
        current.acoustid_api_key
    } else {
        body.acoustid_api_key.trim().to_owned()
    };
    library::save_settings(
        state.ctx(),
        &LibrarySettings {
            template: body.template.trim().to_owned(),
            retag: body.retag,
            acoustid_api_key: key,
        },
    )
    .await?;
    get_settings(State(state)).await
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HistoryEntry {
    id: i64,
    request_id: Option<i64>,
    event: String,
    message: String,
    created_at: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct HistoryQuery {
    limit: Option<u64>,
}

#[utoipa::path(get, path = "/history", tag = "library", operation_id = "listHistory", params(HistoryQuery),
    responses((status = OK, body = Vec<HistoryEntry>)))]
pub(crate) async fn history(
    State(state): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Json<Vec<HistoryEntry>>> {
    let rows = repo_history::list(state.db(), None, q.limit.unwrap_or(100).min(500)).await?;
    Ok(Json(
        rows.into_iter()
            .map(|h| HistoryEntry {
                id: h.id,
                request_id: h.request_id,
                event: h.event,
                message: h.message,
                created_at: h.created_at,
            })
            .collect(),
    ))
}
