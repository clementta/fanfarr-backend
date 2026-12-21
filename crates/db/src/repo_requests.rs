//! Requests and their per-track state.

use sea_query::{Expr, ExprTrait, Order, Query};

use crate::schema::{RequestTracks, Requests, Tracks};
use crate::{Conn, Database, DbError, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RequestRow {
    pub id: i64,
    pub kind: String,
    pub release_group_mbid: Option<String>,
    pub recording_mbid: Option<String>,
    pub release_mbid: Option<String>,
    pub edition_locked: i64,
    pub title: String,
    pub artist_credit: String,
    pub status: String,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewRequest<'a> {
    pub kind: &'a str,
    pub release_group_mbid: Option<&'a str>,
    pub recording_mbid: Option<&'a str>,
    pub title: &'a str,
    pub artist_credit: &'a str,
}

/// A request track joined with its catalog data.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RequestTrackRow {
    pub id: i64,
    pub request_id: i64,
    pub track_mbid: String,
    pub status: String,
    pub download_id: Option<i64>,
    pub file_id: Option<i64>,
    pub last_error: Option<String>,
    pub recording_mbid: String,
    pub disc: i64,
    pub position: i64,
    pub title: String,
    pub artist_credit: String,
    pub length_ms: Option<i64>,
}

const REQUEST_COLUMNS: [Requests; 12] = [
    Requests::Id,
    Requests::Kind,
    Requests::ReleaseGroupMbid,
    Requests::RecordingMbid,
    Requests::ReleaseMbid,
    Requests::EditionLocked,
    Requests::Title,
    Requests::ArtistCredit,
    Requests::Status,
    Requests::LastError,
    Requests::CreatedAt,
    Requests::UpdatedAt,
];

pub async fn insert(db: &Database, new: &NewRequest<'_>) -> Result<i64, DbError> {
    let now = now_ms();
    db.insert_id(
        Query::insert()
            .into_table(Requests::Table)
            .columns([
                Requests::Kind,
                Requests::ReleaseGroupMbid,
                Requests::RecordingMbid,
                Requests::Title,
                Requests::ArtistCredit,
                Requests::CreatedAt,
                Requests::UpdatedAt,
            ])
            .values_panic([
                new.kind.into(),
                new.release_group_mbid.into(),
                new.recording_mbid.into(),
                new.title.into(),
                new.artist_credit.into(),
                now.into(),
                now.into(),
            ])
            .returning_col(Requests::Id),
    )
    .await
}

pub async fn get(db: &Database, id: i64) -> Result<Option<RequestRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns(REQUEST_COLUMNS)
            .from(Requests::Table)
            .and_where(Expr::col(Requests::Id).eq(id)),
    )
    .await
}

/// Newest first, optionally filtered by status.
pub async fn list(
    db: &Database,
    status: Option<&str>,
    limit: u64,
    offset: u64,
) -> Result<Vec<RequestRow>, DbError> {
    let mut query = Query::select();
    query
        .columns(REQUEST_COLUMNS)
        .from(Requests::Table)
        .order_by(Requests::Id, Order::Desc)
        .limit(limit)
        .offset(offset);
    if let Some(status) = status {
        query.and_where(Expr::col(Requests::Status).eq(status));
    }
    db.fetch_all(&query).await
}

pub async fn find_active_duplicate(
    db: &Database,
    release_group_mbid: Option<&str>,
    recording_mbid: Option<&str>,
) -> Result<Option<i64>, DbError> {
    let mut query = Query::select();
    query.column(Requests::Id).from(Requests::Table).limit(1);
    match (release_group_mbid, recording_mbid) {
        (_, Some(recording)) => query.and_where(Expr::col(Requests::RecordingMbid).eq(recording)),
        (Some(group), None) => query
            .and_where(Expr::col(Requests::ReleaseGroupMbid).eq(group))
            .and_where(Expr::col(Requests::Kind).eq("album")),
        (None, None) => return Ok(None),
    };
    db.scalar(&query).await
}

pub async fn set_status(
    db: &Database,
    id: i64,
    status: &str,
    error: Option<&str>,
) -> Result<(), DbError> {
    db.execute(
        Query::update()
            .table(Requests::Table)
            .value(Requests::Status, status)
            .value(Requests::LastError, error)
            .value(Requests::UpdatedAt, now_ms())
            .and_where(Expr::col(Requests::Id).eq(id)),
    )
    .await?;
    Ok(())
}

/// Attach the resolved edition and (re)create the wanted tracks in one transaction.
pub async fn set_edition(
    conn: &mut Conn<'_>,
    id: i64,
    release_group_mbid: &str,
    release_mbid: &str,
    locked: bool,
    track_mbids: &[String],
) -> Result<(), DbError> {
    conn.execute(
        Query::update()
            .table(Requests::Table)
            .value(Requests::ReleaseGroupMbid, release_group_mbid)
            .value(Requests::ReleaseMbid, release_mbid)
            .value(Requests::EditionLocked, i64::from(locked))
            .value(Requests::Status, "wanted")
            .value(Requests::LastError, None::<String>)
            .value(Requests::UpdatedAt, now_ms())
            .and_where(Expr::col(Requests::Id).eq(id)),
    )
    .await?;
    conn.execute(
        Query::delete()
            .from_table(RequestTracks::Table)
            .and_where(Expr::col(RequestTracks::RequestId).eq(id))
            .and_where(Expr::col(RequestTracks::Status).ne("imported")),
    )
    .await?;
    if track_mbids.is_empty() {
        return Ok(());
    }
    let now = now_ms();
    let mut insert = Query::insert();
    insert
        .into_table(RequestTracks::Table)
        .columns([
            RequestTracks::RequestId,
            RequestTracks::TrackMbid,
            RequestTracks::UpdatedAt,
        ])
        .on_conflict(
            sea_query::OnConflict::columns([RequestTracks::RequestId, RequestTracks::TrackMbid])
                .do_nothing()
                .to_owned(),
        );
    for mbid in track_mbids {
        insert.values_panic([id.into(), mbid.as_str().into(), now.into()]);
    }
    conn.execute(&insert).await?;
    Ok(())
}

pub async fn delete(db: &Database, id: i64) -> Result<bool, DbError> {
    Ok(db
        .execute(
            Query::delete()
                .from_table(Requests::Table)
                .and_where(Expr::col(Requests::Id).eq(id)),
        )
        .await?
        > 0)
}

pub async fn tracks(db: &Database, request_id: i64) -> Result<Vec<RequestTrackRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns([
                (RequestTracks::Table, RequestTracks::Id),
                (RequestTracks::Table, RequestTracks::RequestId),
                (RequestTracks::Table, RequestTracks::TrackMbid),
                (RequestTracks::Table, RequestTracks::Status),
                (RequestTracks::Table, RequestTracks::DownloadId),
                (RequestTracks::Table, RequestTracks::FileId),
                (RequestTracks::Table, RequestTracks::LastError),
            ])
            .columns([
                (Tracks::Table, Tracks::RecordingMbid),
                (Tracks::Table, Tracks::Disc),
                (Tracks::Table, Tracks::Position),
                (Tracks::Table, Tracks::Title),
                (Tracks::Table, Tracks::ArtistCredit),
                (Tracks::Table, Tracks::LengthMs),
            ])
            .from(RequestTracks::Table)
            .inner_join(
                Tracks::Table,
                Expr::col((Tracks::Table, Tracks::Mbid))
                    .equals((RequestTracks::Table, RequestTracks::TrackMbid)),
            )
            .and_where(Expr::col((RequestTracks::Table, RequestTracks::RequestId)).eq(request_id))
            .order_by((Tracks::Table, Tracks::Disc), Order::Asc)
            .order_by((Tracks::Table, Tracks::Position), Order::Asc),
    )
    .await
}

/// Set the status of some tracks of a request (all of them when `track_mbids` is `None`).
pub async fn set_tracks_status(
    db: &Database,
    request_id: i64,
    track_mbids: Option<&[String]>,
    status: &str,
    download_id: Option<i64>,
    error: Option<&str>,
) -> Result<u64, DbError> {
    let mut update = Query::update();
    update
        .table(RequestTracks::Table)
        .value(RequestTracks::Status, status)
        .value(RequestTracks::LastError, error)
        .value(RequestTracks::UpdatedAt, now_ms())
        .and_where(Expr::col(RequestTracks::RequestId).eq(request_id))
        .and_where(Expr::col(RequestTracks::Status).ne("imported"));
    if let Some(download_id) = download_id {
        update.value(RequestTracks::DownloadId, download_id);
    }
    if let Some(mbids) = track_mbids {
        update
            .and_where(Expr::col(RequestTracks::TrackMbid).is_in(mbids.iter().map(String::as_str)));
    }
    db.execute(&update).await
}

pub async fn mark_track_imported(
    db: &Database,
    request_id: i64,
    track_mbid: &str,
    file_id: i64,
) -> Result<(), DbError> {
    db.execute(
        Query::update()
            .table(RequestTracks::Table)
            .value(RequestTracks::Status, "imported")
            .value(RequestTracks::FileId, file_id)
            .value(RequestTracks::LastError, None::<String>)
            .value(RequestTracks::UpdatedAt, now_ms())
            .and_where(Expr::col(RequestTracks::RequestId).eq(request_id))
            .and_where(Expr::col(RequestTracks::TrackMbid).eq(track_mbid)),
    )
    .await?;
    Ok(())
}
