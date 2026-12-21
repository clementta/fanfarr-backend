//! Providers, candidates, downloads and the blocklist (ADR 0004, 0005, 0016).

use sea_query::{Expr, ExprTrait, OnConflict, Order, Query};

use crate::schema::{Blocklist, Candidates, Downloads, Providers};
use crate::{Database, DbError, now_ms};

// ---------------------------------------------------------------- providers

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ProviderRow {
    pub id: i64,
    pub kind: String,
    pub implementation: String,
    pub name: String,
    pub enabled: i64,
    pub priority: i64,
    /// JSON, secrets included: never return it from the API as is.
    pub settings: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInput<'a> {
    pub kind: &'a str,
    pub implementation: &'a str,
    pub name: &'a str,
    pub enabled: bool,
    pub priority: i64,
    pub settings: &'a str,
}

const PROVIDER_COLUMNS: [Providers; 9] = [
    Providers::Id,
    Providers::Kind,
    Providers::Implementation,
    Providers::Name,
    Providers::Enabled,
    Providers::Priority,
    Providers::Settings,
    Providers::CreatedAt,
    Providers::UpdatedAt,
];

pub async fn providers(
    db: &Database,
    kind: Option<&str>,
    enabled_only: bool,
) -> Result<Vec<ProviderRow>, DbError> {
    let mut query = Query::select();
    query
        .columns(PROVIDER_COLUMNS)
        .from(Providers::Table)
        .order_by(Providers::Priority, Order::Asc)
        .order_by(Providers::Id, Order::Asc);
    if let Some(kind) = kind {
        query.and_where(Expr::col(Providers::Kind).eq(kind));
    }
    if enabled_only {
        query.and_where(Expr::col(Providers::Enabled).eq(true));
    }
    db.fetch_all(&query).await
}

pub async fn provider(db: &Database, id: i64) -> Result<Option<ProviderRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns(PROVIDER_COLUMNS)
            .from(Providers::Table)
            .and_where(Expr::col(Providers::Id).eq(id)),
    )
    .await
}

pub async fn insert_provider(db: &Database, p: &ProviderInput<'_>) -> Result<i64, DbError> {
    let now = now_ms();
    db.insert_id(
        Query::insert()
            .into_table(Providers::Table)
            .columns([
                Providers::Kind,
                Providers::Implementation,
                Providers::Name,
                Providers::Enabled,
                Providers::Priority,
                Providers::Settings,
                Providers::CreatedAt,
                Providers::UpdatedAt,
            ])
            .values_panic([
                p.kind.into(),
                p.implementation.into(),
                p.name.into(),
                p.enabled.into(),
                p.priority.into(),
                p.settings.into(),
                now.into(),
                now.into(),
            ])
            .returning_col(Providers::Id),
    )
    .await
}

pub async fn update_provider(
    db: &Database,
    id: i64,
    p: &ProviderInput<'_>,
) -> Result<bool, DbError> {
    let changed = db
        .execute(
            Query::update()
                .table(Providers::Table)
                .values([
                    (Providers::Implementation, p.implementation.into()),
                    (Providers::Name, p.name.into()),
                    (Providers::Enabled, p.enabled.into()),
                    (Providers::Priority, p.priority.into()),
                    (Providers::Settings, p.settings.into()),
                    (Providers::UpdatedAt, now_ms().into()),
                ])
                .and_where(Expr::col(Providers::Id).eq(id))
                .and_where(Expr::col(Providers::Kind).eq(p.kind)),
        )
        .await?;
    Ok(changed > 0)
}

pub async fn delete_provider(db: &Database, id: i64) -> Result<bool, DbError> {
    Ok(db
        .execute(
            Query::delete()
                .from_table(Providers::Table)
                .and_where(Expr::col(Providers::Id).eq(id)),
        )
        .await?
        > 0)
}

// ---------------------------------------------------------------- candidates

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CandidateRow {
    pub id: i64,
    pub request_id: i64,
    pub provider_id: Option<i64>,
    pub source: String,
    pub track_mbid: Option<String>,
    pub title: String,
    pub url: String,
    pub info_hash: Option<String>,
    pub size_bytes: Option<i64>,
    pub seeders: Option<i64>,
    pub duration_ms: Option<i64>,
    pub channel: Option<String>,
    pub format: Option<String>,
    pub score: i64,
    /// JSON array of rejections.
    pub rejections: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCandidate {
    pub request_id: i64,
    pub provider_id: Option<i64>,
    pub source: String,
    pub track_mbid: Option<String>,
    pub title: String,
    pub url: String,
    pub info_hash: Option<String>,
    pub size_bytes: Option<i64>,
    pub seeders: Option<i64>,
    pub duration_ms: Option<i64>,
    pub channel: Option<String>,
    pub format: Option<String>,
    pub score: i64,
    pub rejections: String,
}

const CANDIDATE_COLUMNS: [Candidates; 16] = [
    Candidates::Id,
    Candidates::RequestId,
    Candidates::ProviderId,
    Candidates::Source,
    Candidates::TrackMbid,
    Candidates::Title,
    Candidates::Url,
    Candidates::InfoHash,
    Candidates::SizeBytes,
    Candidates::Seeders,
    Candidates::DurationMs,
    Candidates::Channel,
    Candidates::Format,
    Candidates::Score,
    Candidates::Rejections,
    Candidates::CreatedAt,
];

/// Replace a request's candidates for one scope (`track_mbid` None = album-level).
pub async fn replace_candidates(
    db: &Database,
    request_id: i64,
    track_mbid: Option<&str>,
    candidates: &[NewCandidate],
) -> Result<Vec<i64>, DbError> {
    let mut tx = db.begin().await?;
    let mut delete = Query::delete();
    delete
        .from_table(Candidates::Table)
        .and_where(Expr::col(Candidates::RequestId).eq(request_id));
    match track_mbid {
        Some(mbid) => delete.and_where(Expr::col(Candidates::TrackMbid).eq(mbid)),
        None => delete.and_where(Expr::col(Candidates::TrackMbid).is_null()),
    };
    tx.conn().execute(&delete).await?;
    let now = now_ms();
    let mut ids = Vec::with_capacity(candidates.len());
    for c in candidates {
        let id = tx
            .conn()
            .insert_id(
                Query::insert()
                    .into_table(Candidates::Table)
                    .columns(CANDIDATE_COLUMNS.into_iter().skip(1))
                    .values_panic([
                        c.request_id.into(),
                        c.provider_id.into(),
                        c.source.clone().into(),
                        c.track_mbid.clone().into(),
                        c.title.clone().into(),
                        c.url.clone().into(),
                        c.info_hash.clone().into(),
                        c.size_bytes.into(),
                        c.seeders.into(),
                        c.duration_ms.into(),
                        c.channel.clone().into(),
                        c.format.clone().into(),
                        c.score.into(),
                        c.rejections.clone().into(),
                        now.into(),
                    ])
                    .returning_col(Candidates::Id),
            )
            .await?;
        ids.push(id);
    }
    tx.commit().await?;
    Ok(ids)
}

pub async fn candidates(db: &Database, request_id: i64) -> Result<Vec<CandidateRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns(CANDIDATE_COLUMNS)
            .from(Candidates::Table)
            .and_where(Expr::col(Candidates::RequestId).eq(request_id))
            .order_by(Candidates::TrackMbid, Order::Asc)
            .order_by(Candidates::Score, Order::Desc),
    )
    .await
}

pub async fn candidate(db: &Database, id: i64) -> Result<Option<CandidateRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns(CANDIDATE_COLUMNS)
            .from(Candidates::Table)
            .and_where(Expr::col(Candidates::Id).eq(id)),
    )
    .await
}

// ---------------------------------------------------------------- downloads

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DownloadRow {
    pub id: i64,
    pub request_id: i64,
    pub candidate_id: Option<i64>,
    pub client: String,
    pub provider_id: Option<i64>,
    pub track_mbid: Option<String>,
    pub external_id: Option<String>,
    pub title: String,
    pub status: String,
    pub progress: i64,
    pub size_bytes: Option<i64>,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDownload<'a> {
    pub request_id: i64,
    pub candidate_id: Option<i64>,
    pub client: &'a str,
    pub provider_id: Option<i64>,
    pub track_mbid: Option<&'a str>,
    pub external_id: Option<&'a str>,
    pub title: &'a str,
    pub size_bytes: Option<i64>,
}

const DOWNLOAD_COLUMNS: [Downloads; 15] = [
    Downloads::Id,
    Downloads::RequestId,
    Downloads::CandidateId,
    Downloads::Client,
    Downloads::ProviderId,
    Downloads::TrackMbid,
    Downloads::ExternalId,
    Downloads::Title,
    Downloads::Status,
    Downloads::Progress,
    Downloads::SizeBytes,
    Downloads::OutputPath,
    Downloads::Error,
    Downloads::CreatedAt,
    Downloads::UpdatedAt,
];

/// Statuses where the download still needs attention from a worker.
pub const ACTIVE_DOWNLOAD_STATUSES: [&str; 4] = ["queued", "downloading", "paused", "completed"];

pub async fn insert_download(db: &Database, d: &NewDownload<'_>) -> Result<i64, DbError> {
    let now = now_ms();
    db.insert_id(
        Query::insert()
            .into_table(Downloads::Table)
            .columns([
                Downloads::RequestId,
                Downloads::CandidateId,
                Downloads::Client,
                Downloads::ProviderId,
                Downloads::TrackMbid,
                Downloads::ExternalId,
                Downloads::Title,
                Downloads::SizeBytes,
                Downloads::CreatedAt,
                Downloads::UpdatedAt,
            ])
            .values_panic([
                d.request_id.into(),
                d.candidate_id.into(),
                d.client.into(),
                d.provider_id.into(),
                d.track_mbid.map(str::to_owned).into(),
                d.external_id.map(str::to_owned).into(),
                d.title.into(),
                d.size_bytes.into(),
                now.into(),
                now.into(),
            ])
            .returning_col(Downloads::Id),
    )
    .await
}

pub async fn download(db: &Database, id: i64) -> Result<Option<DownloadRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns(DOWNLOAD_COLUMNS)
            .from(Downloads::Table)
            .and_where(Expr::col(Downloads::Id).eq(id)),
    )
    .await
}

/// Newest first. `statuses` empty = all.
pub async fn downloads(
    db: &Database,
    statuses: &[&str],
    request_id: Option<i64>,
    limit: u64,
) -> Result<Vec<DownloadRow>, DbError> {
    let mut query = Query::select();
    query
        .columns(DOWNLOAD_COLUMNS)
        .from(Downloads::Table)
        .order_by(Downloads::Id, Order::Desc)
        .limit(limit);
    if !statuses.is_empty() {
        query.and_where(Expr::col(Downloads::Status).is_in(statuses.iter().copied()));
    }
    if let Some(id) = request_id {
        query.and_where(Expr::col(Downloads::RequestId).eq(id));
    }
    db.fetch_all(&query).await
}

/// Partial update; `None` leaves a column unchanged.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DownloadUpdate<'a> {
    pub status: Option<&'a str>,
    pub progress: Option<i64>,
    pub external_id: Option<&'a str>,
    pub output_path: Option<&'a str>,
    /// `Some(None)` clears the error.
    pub error: Option<Option<&'a str>>,
}

pub async fn update_download(
    db: &Database,
    id: i64,
    u: &DownloadUpdate<'_>,
) -> Result<(), DbError> {
    let mut query = Query::update();
    query
        .table(Downloads::Table)
        .value(Downloads::UpdatedAt, now_ms())
        .and_where(Expr::col(Downloads::Id).eq(id));
    if let Some(status) = u.status {
        query.value(Downloads::Status, status);
    }
    if let Some(progress) = u.progress {
        query.value(Downloads::Progress, progress);
    }
    if let Some(external_id) = u.external_id {
        query.value(Downloads::ExternalId, external_id);
    }
    if let Some(path) = u.output_path {
        query.value(Downloads::OutputPath, path);
    }
    if let Some(error) = u.error {
        query.value(Downloads::Error, error.map(str::to_owned));
    }
    db.execute(&query).await?;
    Ok(())
}

// ---------------------------------------------------------------- blocklist

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BlocklistRow {
    pub id: i64,
    pub source: String,
    pub key: String,
    pub title: String,
    pub reason: String,
    pub created_at: i64,
}

pub async fn block(
    db: &Database,
    source: &str,
    key: &str,
    title: &str,
    reason: &str,
) -> Result<(), DbError> {
    db.execute(
        Query::insert()
            .into_table(Blocklist::Table)
            .columns([
                Blocklist::Source,
                Blocklist::Key,
                Blocklist::Title,
                Blocklist::Reason,
                Blocklist::CreatedAt,
            ])
            .values_panic([
                source.into(),
                key.into(),
                title.into(),
                reason.into(),
                now_ms().into(),
            ])
            .on_conflict(
                OnConflict::columns([Blocklist::Source, Blocklist::Key])
                    .update_columns([Blocklist::Reason])
                    .to_owned(),
            ),
    )
    .await?;
    Ok(())
}

/// Blocked keys for a source, for checking many candidates at once.
pub async fn blocked_keys(
    db: &Database,
    source: &str,
) -> Result<std::collections::HashSet<String>, DbError> {
    let rows: Vec<(String,)> = db
        .fetch_all(
            Query::select()
                .column(Blocklist::Key)
                .from(Blocklist::Table)
                .and_where(Expr::col(Blocklist::Source).eq(source)),
        )
        .await?;
    Ok(rows.into_iter().map(|(k,)| k).collect())
}

pub async fn blocklist(db: &Database, limit: u64) -> Result<Vec<BlocklistRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns([
                Blocklist::Id,
                Blocklist::Source,
                Blocklist::Key,
                Blocklist::Title,
                Blocklist::Reason,
                Blocklist::CreatedAt,
            ])
            .from(Blocklist::Table)
            .order_by(Blocklist::Id, Order::Desc)
            .limit(limit),
    )
    .await
}

pub async fn unblock(db: &Database, id: i64) -> Result<bool, DbError> {
    Ok(db
        .execute(
            Query::delete()
                .from_table(Blocklist::Table)
                .and_where(Expr::col(Blocklist::Id).eq(id)),
        )
        .await?
        > 0)
}
