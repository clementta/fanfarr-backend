//! The `jobs` table as a durable queue (ADR 0007).
//!
//! Claiming uses `UPDATE … WHERE id = (SELECT … LIMIT 1) RETURNING …`, which is atomic on both
//! SQLite (single writer) and Postgres.

use sea_query::{Expr, ExprTrait, Order, Query};

use crate::schema::Jobs;
use crate::{Database, DbError, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct JobRow {
    pub id: i64,
    pub kind: String,
    pub payload_json: String,
    pub status: String,
    pub attempts: i64,
    pub run_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

const COLUMNS: [Jobs; 9] = [
    Jobs::Id,
    Jobs::Kind,
    Jobs::PayloadJson,
    Jobs::Status,
    Jobs::Attempts,
    Jobs::RunAt,
    Jobs::LastError,
    Jobs::CreatedAt,
    Jobs::UpdatedAt,
];

/// Enqueue a job to run at `run_at` (Unix ms).
pub async fn enqueue(
    db: &Database,
    kind: &str,
    payload: &serde_json::Value,
    run_at: i64,
) -> Result<i64, DbError> {
    let now = now_ms();
    db.insert_id(
        Query::insert()
            .into_table(Jobs::Table)
            .columns([
                Jobs::Kind,
                Jobs::PayloadJson,
                Jobs::RunAt,
                Jobs::CreatedAt,
                Jobs::UpdatedAt,
            ])
            .values_panic([
                kind.into(),
                payload.to_string().into(),
                run_at.into(),
                now.into(),
                now.into(),
            ])
            .returning_col(Jobs::Id),
    )
    .await
}

/// Whether a pending or running job of `kind` with exactly this payload exists.
pub async fn exists_active(
    db: &Database,
    kind: &str,
    payload: &serde_json::Value,
) -> Result<bool, DbError> {
    Ok(db
        .scalar::<i64>(
            Query::select()
                .column(Jobs::Id)
                .from(Jobs::Table)
                .and_where(Expr::col(Jobs::Kind).eq(kind))
                .and_where(Expr::col(Jobs::PayloadJson).eq(payload.to_string()))
                .and_where(Expr::col(Jobs::Status).is_in(["pending", "running"]))
                .limit(1),
        )
        .await?
        .is_some())
}

/// Whether an identical job is waiting to run (running ones do not count), so a job can
/// schedule its own next run.
pub async fn exists_pending(
    db: &Database,
    kind: &str,
    payload: &serde_json::Value,
) -> Result<bool, DbError> {
    Ok(db
        .scalar::<i64>(
            Query::select()
                .column(Jobs::Id)
                .from(Jobs::Table)
                .and_where(Expr::col(Jobs::Kind).eq(kind))
                .and_where(Expr::col(Jobs::PayloadJson).eq(payload.to_string()))
                .and_where(Expr::col(Jobs::Status).eq("pending"))
                .limit(1),
        )
        .await?
        .is_some())
}

/// Claim the next due job among `kinds`, locking it for `lease_ms`.
pub async fn claim(
    db: &Database,
    kinds: &[&str],
    lease_ms: i64,
) -> Result<Option<JobRow>, DbError> {
    let now = now_ms();
    let next = Query::select()
        .column(Jobs::Id)
        .from(Jobs::Table)
        .and_where(Expr::col(Jobs::Status).eq("pending"))
        .and_where(Expr::col(Jobs::RunAt).lte(now))
        .and_where(Expr::col(Jobs::Kind).is_in(kinds.iter().copied()))
        .order_by(Jobs::RunAt, Order::Asc)
        .order_by(Jobs::Id, Order::Asc)
        .limit(1)
        .to_owned();
    let rows: Vec<JobRow> = db
        .write_fetch_all(
            Query::update()
                .table(Jobs::Table)
                .value(Jobs::Status, "running")
                .value(Jobs::Attempts, Expr::col(Jobs::Attempts).add(1))
                .value(Jobs::LockedUntil, now + lease_ms)
                .value(Jobs::UpdatedAt, now)
                .and_where(Expr::col(Jobs::Id).in_subquery(next))
                .and_where(Expr::col(Jobs::Status).eq("pending"))
                .returning(Query::returning().columns(COLUMNS)),
        )
        .await?;
    Ok(rows.into_iter().next())
}

pub async fn complete(db: &Database, id: i64) -> Result<(), DbError> {
    finish(db, id, "completed", None, None).await
}

/// Mark failed, or reschedule as pending at `retry_at`.
pub async fn fail(
    db: &Database,
    id: i64,
    error: &str,
    retry_at: Option<i64>,
) -> Result<(), DbError> {
    match retry_at {
        Some(at) => finish(db, id, "pending", Some(error), Some(at)).await,
        None => finish(db, id, "failed", Some(error), None).await,
    }
}

async fn finish(
    db: &Database,
    id: i64,
    status: &str,
    error: Option<&str>,
    run_at: Option<i64>,
) -> Result<(), DbError> {
    let mut update = Query::update();
    update
        .table(Jobs::Table)
        .value(Jobs::Status, status)
        .value(Jobs::LastError, error)
        .value(Jobs::LockedUntil, None::<i64>)
        .value(Jobs::UpdatedAt, now_ms())
        .and_where(Expr::col(Jobs::Id).eq(id));
    if let Some(at) = run_at {
        update.value(Jobs::RunAt, at);
    }
    db.execute(&update).await?;
    Ok(())
}

/// On startup: jobs left `running` by a previous process become `pending` again.
pub async fn requeue_interrupted(db: &Database) -> Result<u64, DbError> {
    db.execute(
        Query::update()
            .table(Jobs::Table)
            .value(Jobs::Status, "pending")
            .value(Jobs::LockedUntil, None::<i64>)
            .value(Jobs::UpdatedAt, now_ms())
            .and_where(Expr::col(Jobs::Status).eq("running")),
    )
    .await
}

/// Delete finished jobs older than `max_age_ms`.
pub async fn prune(db: &Database, max_age_ms: i64) -> Result<u64, DbError> {
    db.execute(
        Query::delete()
            .from_table(Jobs::Table)
            .and_where(Expr::col(Jobs::Status).is_in(["completed", "failed"]))
            .and_where(Expr::col(Jobs::UpdatedAt).lt(now_ms() - max_age_ms)),
    )
    .await
}

pub async fn list_recent(db: &Database, limit: u64) -> Result<Vec<JobRow>, DbError> {
    db.fetch_all(
        Query::select()
            .columns(COLUMNS)
            .from(Jobs::Table)
            .order_by(Jobs::Id, Order::Desc)
            .limit(limit),
    )
    .await
}
