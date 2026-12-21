//! MusicBrainz response cache and the release/track catalog.

use sea_query::{Expr, ExprTrait, OnConflict, Order, Query};

use crate::schema::{MbCache, Releases, Tracks};
use crate::{Conn, Database, DbError, now_ms};

/// Cached raw response, if fresher than `max_age_ms`.
pub async fn cache_get(
    db: &Database,
    key: &str,
    max_age_ms: i64,
) -> Result<Option<String>, DbError> {
    db.scalar(
        Query::select()
            .column(MbCache::Payload)
            .from(MbCache::Table)
            .and_where(Expr::col(MbCache::Key).eq(key))
            .and_where(Expr::col(MbCache::FetchedAt).gte(now_ms() - max_age_ms)),
    )
    .await
}

pub async fn cache_put(db: &Database, key: &str, payload: &str) -> Result<(), DbError> {
    db.execute(
        Query::insert()
            .into_table(MbCache::Table)
            .columns([MbCache::Key, MbCache::Payload, MbCache::FetchedAt])
            .values_panic([key.into(), payload.into(), now_ms().into()])
            .on_conflict(
                OnConflict::column(MbCache::Key)
                    .update_columns([MbCache::Payload, MbCache::FetchedAt])
                    .to_owned(),
            ),
    )
    .await?;
    Ok(())
}

/// Remove cache entries older than `max_age_ms`. Returns the number removed.
pub async fn cache_prune(db: &Database, max_age_ms: i64) -> Result<u64, DbError> {
    db.execute(
        Query::delete()
            .from_table(MbCache::Table)
            .and_where(Expr::col(MbCache::FetchedAt).lt(now_ms() - max_age_ms)),
    )
    .await
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ReleaseRow {
    pub mbid: String,
    pub release_group_mbid: String,
    pub title: String,
    pub artist_credit: String,
    pub album_artist_mbid: Option<String>,
    pub status: Option<String>,
    pub country: Option<String>,
    pub date: Option<String>,
    /// Comma-separated medium formats.
    pub formats: String,
    pub track_count: i64,
    pub disc_count: i64,
    pub primary_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TrackRow {
    pub mbid: String,
    pub release_mbid: String,
    pub recording_mbid: String,
    pub disc: i64,
    pub position: i64,
    pub title: String,
    pub artist_credit: String,
    pub length_ms: Option<i64>,
}

/// Insert or refresh a release and replace its tracklist.
pub async fn upsert_release(
    conn: &mut Conn<'_>,
    release: &ReleaseRow,
    tracks: &[TrackRow],
) -> Result<(), DbError> {
    conn.execute(
        Query::insert()
            .into_table(Releases::Table)
            .columns([
                Releases::Mbid,
                Releases::ReleaseGroupMbid,
                Releases::Title,
                Releases::ArtistCredit,
                Releases::AlbumArtistMbid,
                Releases::Status,
                Releases::Country,
                Releases::Date,
                Releases::Formats,
                Releases::TrackCount,
                Releases::DiscCount,
                Releases::PrimaryType,
                Releases::UpdatedAt,
            ])
            .values_panic([
                release.mbid.clone().into(),
                release.release_group_mbid.clone().into(),
                release.title.clone().into(),
                release.artist_credit.clone().into(),
                release.album_artist_mbid.clone().into(),
                release.status.clone().into(),
                release.country.clone().into(),
                release.date.clone().into(),
                release.formats.clone().into(),
                release.track_count.into(),
                release.disc_count.into(),
                release.primary_type.clone().into(),
                now_ms().into(),
            ])
            .on_conflict(
                OnConflict::column(Releases::Mbid)
                    .update_columns([
                        Releases::Title,
                        Releases::ArtistCredit,
                        Releases::AlbumArtistMbid,
                        Releases::Status,
                        Releases::Country,
                        Releases::Date,
                        Releases::Formats,
                        Releases::TrackCount,
                        Releases::DiscCount,
                        Releases::PrimaryType,
                        Releases::UpdatedAt,
                    ])
                    .to_owned(),
            ),
    )
    .await?;

    conn.execute(
        Query::delete()
            .from_table(Tracks::Table)
            .and_where(Expr::col(Tracks::ReleaseMbid).eq(release.mbid.as_str())),
    )
    .await?;

    if tracks.is_empty() {
        return Ok(());
    }
    let mut insert = Query::insert();
    insert.into_table(Tracks::Table).columns([
        Tracks::Mbid,
        Tracks::ReleaseMbid,
        Tracks::RecordingMbid,
        Tracks::Disc,
        Tracks::Position,
        Tracks::Title,
        Tracks::ArtistCredit,
        Tracks::LengthMs,
    ]);
    for track in tracks {
        insert.values_panic([
            track.mbid.clone().into(),
            track.release_mbid.clone().into(),
            track.recording_mbid.clone().into(),
            track.disc.into(),
            track.position.into(),
            track.title.clone().into(),
            track.artist_credit.clone().into(),
            track.length_ms.into(),
        ]);
    }
    conn.execute(&insert).await?;
    Ok(())
}

pub async fn get_release(db: &Database, mbid: &str) -> Result<Option<ReleaseRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns([
                Releases::Mbid,
                Releases::ReleaseGroupMbid,
                Releases::Title,
                Releases::ArtistCredit,
                Releases::AlbumArtistMbid,
                Releases::Status,
                Releases::Country,
                Releases::Date,
                Releases::Formats,
                Releases::TrackCount,
                Releases::DiscCount,
                Releases::PrimaryType,
            ])
            .from(Releases::Table)
            .and_where(Expr::col(Releases::Mbid).eq(mbid)),
    )
    .await
}

fn track_columns() -> [Tracks; 8] {
    [
        Tracks::Mbid,
        Tracks::ReleaseMbid,
        Tracks::RecordingMbid,
        Tracks::Disc,
        Tracks::Position,
        Tracks::Title,
        Tracks::ArtistCredit,
        Tracks::LengthMs,
    ]
}

pub async fn release_tracks(db: &Database, release_mbid: &str) -> Result<Vec<TrackRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns(track_columns())
            .from(Tracks::Table)
            .and_where(Expr::col(Tracks::ReleaseMbid).eq(release_mbid))
            .order_by(Tracks::Disc, Order::Asc)
            .order_by(Tracks::Position, Order::Asc),
    )
    .await
}

pub async fn tracks_by_mbids(db: &Database, mbids: &[String]) -> Result<Vec<TrackRow>, DbError> {
    if mbids.is_empty() {
        return Ok(Vec::new());
    }
    db.fetch_all(
        Query::select()
            .columns(track_columns())
            .from(Tracks::Table)
            .and_where(Expr::col(Tracks::Mbid).is_in(mbids.iter().map(String::as_str)))
            .order_by(Tracks::Disc, Order::Asc)
            .order_by(Tracks::Position, Order::Asc),
    )
    .await
}
