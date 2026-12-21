//! Root folders and library files (ADR 0006).

use sea_query::{Expr, ExprTrait, Func, Order, Query};

use crate::schema::{Files, Releases, RootFolders, Tracks};
use crate::{Database, DbError, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RootFolderRow {
    pub id: i64,
    pub path: String,
    pub created_at: i64,
}

pub async fn root_folders(db: &Database) -> Result<Vec<RootFolderRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns([RootFolders::Id, RootFolders::Path, RootFolders::CreatedAt])
            .from(RootFolders::Table)
            .order_by(RootFolders::Id, Order::Asc),
    )
    .await
}

pub async fn add_root_folder(db: &Database, path: &str) -> Result<i64, DbError> {
    db.insert_id(
        Query::insert()
            .into_table(RootFolders::Table)
            .columns([RootFolders::Path, RootFolders::CreatedAt])
            .values_panic([path.into(), now_ms().into()])
            .returning_col(RootFolders::Id),
    )
    .await
}

pub async fn delete_root_folder(db: &Database, id: i64) -> Result<bool, DbError> {
    Ok(db
        .execute(
            Query::delete()
                .from_table(RootFolders::Table)
                .and_where(Expr::col(RootFolders::Id).eq(id)),
        )
        .await?
        > 0)
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct FileRow {
    pub id: i64,
    pub root_id: i64,
    pub path: String,
    pub size_bytes: i64,
    pub mtime_ms: i64,
    pub track_mbid: Option<String>,
    pub format: String,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFile<'a> {
    pub root_id: i64,
    pub path: &'a str,
    pub size_bytes: i64,
    pub mtime_ms: i64,
    pub track_mbid: Option<&'a str>,
    pub format: &'a str,
    pub duration_ms: Option<i64>,
}

const FILE_COLUMNS: [Files; 10] = [
    Files::Id,
    Files::RootId,
    Files::Path,
    Files::SizeBytes,
    Files::MtimeMs,
    Files::TrackMbid,
    Files::Format,
    Files::DurationMs,
    Files::CreatedAt,
    Files::UpdatedAt,
];

pub async fn insert_file(db: &Database, f: &NewFile<'_>) -> Result<i64, DbError> {
    let now = now_ms();
    db.insert_id(
        Query::insert()
            .into_table(Files::Table)
            .columns(FILE_COLUMNS.into_iter().skip(1))
            .values_panic([
                f.root_id.into(),
                f.path.into(),
                f.size_bytes.into(),
                f.mtime_ms.into(),
                f.track_mbid.map(str::to_owned).into(),
                f.format.into(),
                f.duration_ms.into(),
                now.into(),
                now.into(),
            ])
            .returning_col(Files::Id),
    )
    .await
}

fn select_files() -> sea_query::SelectStatement {
    let mut q = Query::select();
    q.columns(FILE_COLUMNS.map(|c| (Files::Table, c)))
        .from(Files::Table);
    q
}

pub async fn file(db: &Database, id: i64) -> Result<Option<FileRow>, DbError> {
    db.fetch_optional(select_files().and_where(Expr::col((Files::Table, Files::Id)).eq(id)))
        .await
}

pub async fn file_by_track(db: &Database, track_mbid: &str) -> Result<Option<FileRow>, DbError> {
    db.fetch_optional(
        select_files()
            .and_where(Expr::col((Files::Table, Files::TrackMbid)).eq(track_mbid))
            .limit(1),
    )
    .await
}

pub async fn files_in_root(db: &Database, root_id: i64) -> Result<Vec<FileRow>, DbError> {
    db.fetch_all(select_files().and_where(Expr::col((Files::Table, Files::RootId)).eq(root_id)))
        .await
}

pub async fn all_files(db: &Database) -> Result<Vec<FileRow>, DbError> {
    db.fetch_all(select_files().order_by((Files::Table, Files::Path), Order::Asc))
        .await
}

pub async fn unmatched_files(db: &Database, limit: u64) -> Result<Vec<FileRow>, DbError> {
    db.fetch_all(
        select_files()
            .and_where(Expr::col((Files::Table, Files::TrackMbid)).is_null())
            .order_by((Files::Table, Files::Path), Order::Asc)
            .limit(limit),
    )
    .await
}

/// Files of one release, joined through its tracks.
pub async fn files_of_release(db: &Database, release_mbid: &str) -> Result<Vec<FileRow>, DbError> {
    db.fetch_all(
        select_files()
            .inner_join(
                Tracks::Table,
                Expr::col((Tracks::Table, Tracks::Mbid)).equals((Files::Table, Files::TrackMbid)),
            )
            .and_where(Expr::col((Tracks::Table, Tracks::ReleaseMbid)).eq(release_mbid))
            .order_by((Tracks::Table, Tracks::Disc), Order::Asc)
            .order_by((Tracks::Table, Tracks::Position), Order::Asc),
    )
    .await
}

pub async fn update_file(
    db: &Database,
    id: i64,
    path: &str,
    size_bytes: i64,
    mtime_ms: i64,
    track_mbid: Option<&str>,
) -> Result<(), DbError> {
    db.execute(
        Query::update()
            .table(Files::Table)
            .values([
                (Files::Path, path.into()),
                (Files::SizeBytes, size_bytes.into()),
                (Files::MtimeMs, mtime_ms.into()),
                (Files::TrackMbid, track_mbid.map(str::to_owned).into()),
                (Files::UpdatedAt, now_ms().into()),
            ])
            .and_where(Expr::col(Files::Id).eq(id)),
    )
    .await?;
    Ok(())
}

pub async fn delete_file(db: &Database, id: i64) -> Result<(), DbError> {
    db.execute(
        Query::delete()
            .from_table(Files::Table)
            .and_where(Expr::col(Files::Id).eq(id)),
    )
    .await?;
    Ok(())
}

/// A release with at least one file in the library.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LibraryAlbumRow {
    pub mbid: String,
    pub release_group_mbid: String,
    pub title: String,
    pub artist_credit: String,
    pub date: Option<String>,
    pub track_count: i64,
    pub file_count: i64,
    pub size_bytes: i64,
}

pub async fn library_albums(db: &Database) -> Result<Vec<LibraryAlbumRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns([
                (Releases::Table, Releases::Mbid),
                (Releases::Table, Releases::ReleaseGroupMbid),
                (Releases::Table, Releases::Title),
                (Releases::Table, Releases::ArtistCredit),
                (Releases::Table, Releases::Date),
                (Releases::Table, Releases::TrackCount),
            ])
            .expr_as(
                Func::count(Expr::col((Files::Table, Files::Id))),
                "file_count",
            )
            // SUM is NUMERIC on Postgres: cast so both backends decode an i64.
            .expr_as(
                Func::cast_as(
                    Func::coalesce([
                        Expr::from(Func::sum(Expr::col((Files::Table, Files::SizeBytes)))),
                        Expr::val(0_i64),
                    ]),
                    "BIGINT",
                ),
                "size_bytes",
            )
            .from(Releases::Table)
            .inner_join(
                Tracks::Table,
                Expr::col((Tracks::Table, Tracks::ReleaseMbid))
                    .equals((Releases::Table, Releases::Mbid)),
            )
            .inner_join(
                Files::Table,
                Expr::col((Files::Table, Files::TrackMbid)).equals((Tracks::Table, Tracks::Mbid)),
            )
            .group_by_columns([
                (Releases::Table, Releases::Mbid),
                (Releases::Table, Releases::ReleaseGroupMbid),
                (Releases::Table, Releases::Title),
                (Releases::Table, Releases::ArtistCredit),
                (Releases::Table, Releases::Date),
                (Releases::Table, Releases::TrackCount),
            ])
            .order_by((Releases::Table, Releases::ArtistCredit), Order::Asc)
            .order_by((Releases::Table, Releases::Date), Order::Asc),
    )
    .await
}
