//! MusicBrainz search and browsing.

use axum::Json;
use axum::extract::{Path, Query, State};
use fanfarr_db::repo_requests;
use fanfarr_metadata::{ReleaseGroup, credit_name};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::AppState;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone, Copy, Default, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SearchType {
    #[default]
    All,
    Artist,
    Album,
    Track,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SearchQuery {
    /// Free text.
    q: String,
    #[serde(rename = "type")]
    #[param(inline)]
    kind: Option<SearchType>,
    /// Results per category (1–50, default 15).
    limit: Option<u8>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ArtistResult {
    mbid: String,
    name: String,
    disambiguation: Option<String>,
    country: Option<String>,
    kind: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AlbumResult {
    /// Release group MBID.
    mbid: String,
    title: String,
    artist_credit: String,
    primary_type: Option<String>,
    secondary_types: Vec<String>,
    year: Option<String>,
    cover_url: String,
    /// Existing request for this album, if any.
    request_id: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrackResult {
    /// Recording MBID.
    mbid: String,
    title: String,
    artist_credit: String,
    length_ms: Option<u64>,
    album: Option<String>,
    album_mbid: Option<String>,
    request_id: Option<i64>,
}

#[derive(Debug, Default, Serialize, ToSchema)]
pub(crate) struct SearchResults {
    artists: Vec<ArtistResult>,
    albums: Vec<AlbumResult>,
    tracks: Vec<TrackResult>,
}

async fn album(state: &AppState, group: ReleaseGroup) -> ApiResult<AlbumResult> {
    let request_id =
        repo_requests::find_active_duplicate(state.db(), Some(&group.id), None).await?;
    Ok(AlbumResult {
        cover_url: state
            .ctx()
            .musicbrainz
            .release_group_cover_url(&group.id, 250),
        artist_credit: credit_name(&group.artist_credit),
        year: group
            .first_release_date
            .as_deref()
            .map(|d| d.chars().take(4).collect()),
        mbid: group.id,
        title: group.title,
        primary_type: group.primary_type,
        secondary_types: group.secondary_types,
        request_id,
    })
}

/// Search MusicBrainz for artists, albums and tracks.
#[utoipa::path(get, path = "/search", tag = "catalog", operation_id = "search", params(SearchQuery),
    responses((status = OK, body = SearchResults), (status = BAD_GATEWAY, body = crate::error::Problem)))]
pub(crate) async fn search(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Json<SearchResults>> {
    let q = query.q.trim();
    if q.is_empty() {
        return Err(ApiError::bad_request("q is required"));
    }
    let limit = query.limit.unwrap_or(15).clamp(1, 50);
    let mb = &state.ctx().musicbrainz;
    let kind = query.kind.unwrap_or_default();
    let mut results = SearchResults::default();

    if matches!(kind, SearchType::All | SearchType::Artist) {
        results.artists = mb
            .search_artists(q, limit)
            .await?
            .into_iter()
            .map(|a| ArtistResult {
                mbid: a.id,
                name: a.name,
                disambiguation: a.disambiguation.filter(|d| !d.is_empty()),
                country: a.country,
                kind: a.kind,
            })
            .collect();
    }
    if matches!(kind, SearchType::All | SearchType::Album) {
        for group in mb.search_release_groups(q, limit).await? {
            results.albums.push(album(&state, group).await?);
        }
    }
    if matches!(kind, SearchType::All | SearchType::Track) {
        for recording in mb.search_recordings(q, limit).await? {
            let first = recording.releases.first();
            let request_id =
                repo_requests::find_active_duplicate(state.db(), None, Some(&recording.id)).await?;
            results.tracks.push(TrackResult {
                artist_credit: credit_name(&recording.artist_credit),
                album: first.map(|r| r.title.clone()),
                album_mbid: first
                    .and_then(|r| r.release_group.as_ref())
                    .map(|g| g.id.clone()),
                mbid: recording.id,
                title: recording.title,
                length_ms: recording.length,
                request_id,
            });
        }
    }
    Ok(Json(results))
}

/// An artist's albums and EPs, newest first.
#[utoipa::path(get, path = "/artists/{mbid}/albums", tag = "catalog", operation_id = "getArtistAlbums",
    params(("mbid" = String, Path, description = "Artist MBID")),
    responses((status = OK, body = Vec<AlbumResult>)))]
pub(crate) async fn artist_albums(
    State(state): State<AppState>,
    Path(mbid): Path<String>,
) -> ApiResult<Json<Vec<AlbumResult>>> {
    let mut groups = state.ctx().musicbrainz.artist_release_groups(&mbid).await?;
    groups.sort_by(|a, b| b.first_release_date.cmp(&a.first_release_date));
    let mut albums = Vec::with_capacity(groups.len());
    for group in groups {
        albums.push(album(&state, group).await?);
    }
    Ok(Json(albums))
}

/// One edition (MusicBrainz release) of an album.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Edition {
    mbid: String,
    title: String,
    status: Option<String>,
    country: Option<String>,
    date: Option<String>,
    formats: Vec<String>,
    track_count: u32,
}

/// All editions of an album, for the edition picker.
#[utoipa::path(get, path = "/albums/{mbid}/editions", tag = "catalog", operation_id = "getAlbumEditions",
    params(("mbid" = String, Path, description = "Release group MBID")),
    responses((status = OK, body = Vec<Edition>)))]
pub(crate) async fn editions(
    State(state): State<AppState>,
    Path(mbid): Path<String>,
) -> ApiResult<Json<Vec<Edition>>> {
    let releases = state
        .ctx()
        .musicbrainz
        .release_group_releases(&mbid)
        .await?;
    Ok(Json(
        releases
            .into_iter()
            .map(|r| Edition {
                formats: r.formats(),
                track_count: r.track_count(),
                mbid: r.id,
                title: r.title,
                status: r.status,
                country: r.country,
                date: r.date,
            })
            .collect(),
    ))
}
