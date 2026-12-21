//! Users and sessions (ADR 0011).

use sea_query::{Expr, ExprTrait, Func, Query};

use crate::schema::{Sessions, Users};
use crate::{Database, DbError, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub role: String,
}

pub async fn user_count(db: &Database) -> Result<i64, DbError> {
    Ok(db
        .scalar(
            Query::select()
                .expr(Func::count(Expr::col(Users::Id)))
                .from(Users::Table),
        )
        .await?
        .unwrap_or(0))
}

pub async fn create_user(
    db: &Database,
    username: &str,
    password_hash: &str,
    role: &str,
) -> Result<i64, DbError> {
    db.insert_id(
        Query::insert()
            .into_table(Users::Table)
            .columns([
                Users::Username,
                Users::PasswordHash,
                Users::Role,
                Users::CreatedAt,
            ])
            .values_panic([
                username.into(),
                password_hash.into(),
                role.into(),
                now_ms().into(),
            ])
            .returning_col(Users::Id),
    )
    .await
}

pub async fn user_by_name(db: &Database, username: &str) -> Result<Option<UserRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns([Users::Id, Users::Username, Users::PasswordHash, Users::Role])
            .from(Users::Table)
            .and_where(Expr::col(Users::Username).eq(username)),
    )
    .await
}

pub async fn set_password(db: &Database, user_id: i64, password_hash: &str) -> Result<(), DbError> {
    db.execute(
        Query::update()
            .table(Users::Table)
            .value(Users::PasswordHash, password_hash)
            .and_where(Expr::col(Users::Id).eq(user_id)),
    )
    .await?;
    Ok(())
}

pub async fn create_session(
    db: &Database,
    user_id: i64,
    token_hash: &str,
    expires_at: i64,
) -> Result<(), DbError> {
    db.execute(
        Query::insert()
            .into_table(Sessions::Table)
            .columns([
                Sessions::UserId,
                Sessions::TokenHash,
                Sessions::ExpiresAt,
                Sessions::CreatedAt,
            ])
            .values_panic([
                user_id.into(),
                token_hash.into(),
                expires_at.into(),
                now_ms().into(),
            ]),
    )
    .await?;
    Ok(())
}

/// The user owning a live session.
pub async fn session_user(db: &Database, token_hash: &str) -> Result<Option<UserRow>, DbError> {
    db.fetch_optional(
        Query::select()
            .columns([
                (Users::Table, Users::Id),
                (Users::Table, Users::Username),
                (Users::Table, Users::PasswordHash),
                (Users::Table, Users::Role),
            ])
            .from(Sessions::Table)
            .inner_join(
                Users::Table,
                Expr::col((Users::Table, Users::Id)).equals((Sessions::Table, Sessions::UserId)),
            )
            .and_where(Expr::col((Sessions::Table, Sessions::TokenHash)).eq(token_hash))
            .and_where(Expr::col((Sessions::Table, Sessions::ExpiresAt)).gt(now_ms())),
    )
    .await
}

pub async fn delete_session(db: &Database, token_hash: &str) -> Result<(), DbError> {
    db.execute(
        Query::delete()
            .from_table(Sessions::Table)
            .and_where(Expr::col(Sessions::TokenHash).eq(token_hash)),
    )
    .await?;
    Ok(())
}

pub async fn prune_sessions(db: &Database) -> Result<u64, DbError> {
    db.execute(
        Query::delete()
            .from_table(Sessions::Table)
            .and_where(Expr::col(Sessions::ExpiresAt).lte(now_ms())),
    )
    .await
}
