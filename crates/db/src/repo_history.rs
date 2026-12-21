//! Activity history: what happened to a request and why.

use sea_query::{Expr, ExprTrait, Order, Query};

use crate::schema::History;
use crate::{Database, DbError, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HistoryRow {
    pub id: i64,
    pub request_id: Option<i64>,
    pub event: String,
    pub message: String,
    pub data: String,
    pub created_at: i64,
}

pub async fn record(
    db: &Database,
    request_id: Option<i64>,
    event: &str,
    message: &str,
    data: &serde_json::Value,
) -> Result<(), DbError> {
    db.execute(
        Query::insert()
            .into_table(History::Table)
            .columns([
                History::RequestId,
                History::Event,
                History::Message,
                History::Data,
                History::CreatedAt,
            ])
            .values_panic([
                request_id.into(),
                event.into(),
                message.into(),
                data.to_string().into(),
                now_ms().into(),
            ]),
    )
    .await?;
    Ok(())
}

pub async fn list(
    db: &Database,
    request_id: Option<i64>,
    limit: u64,
) -> Result<Vec<HistoryRow>, DbError> {
    let mut query = Query::select();
    query
        .columns([
            History::Id,
            History::RequestId,
            History::Event,
            History::Message,
            History::Data,
            History::CreatedAt,
        ])
        .from(History::Table)
        .order_by(History::Id, Order::Desc)
        .limit(limit);
    if let Some(id) = request_id {
        query.and_where(Expr::col(History::RequestId).eq(id));
    }
    db.fetch_all(&query).await
}
