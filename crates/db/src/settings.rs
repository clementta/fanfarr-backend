//! Key/value application settings stored as JSON text.

use sea_query::{
    Expr, ExprTrait, Iden, OnConflict, PostgresQueryBuilder, Query, SqliteQueryBuilder,
};
use sqlx::AssertSqlSafe;
use sqlx::postgres::PgArguments;
use sqlx::sqlite::SqliteArguments;

use crate::bind::to_arguments;
use crate::{Database, DbError, now_ms};

#[derive(Iden)]
enum Settings {
    Table,
    Key,
    ValueJson,
    UpdatedAt,
}

/// Repository for the `settings` table.
#[derive(Debug)]
pub struct SettingsRepo<'a> {
    db: &'a Database,
}

impl<'a> SettingsRepo<'a> {
    pub(crate) const fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Read a setting, or `None` when it has never been written.
    pub async fn get(&self, key: &str) -> Result<Option<serde_json::Value>, DbError> {
        let query = Query::select()
            .column(Settings::ValueJson)
            .from(Settings::Table)
            .and_where(Expr::col(Settings::Key).eq(key))
            .to_owned();

        let raw: Option<String> = match self.db {
            Database::Sqlite { reader, .. } => {
                let (sql, values) = query.build(SqliteQueryBuilder);
                let args: SqliteArguments = to_arguments(values)?;
                sqlx::query_scalar_with(AssertSqlSafe(sql), args)
                    .fetch_optional(reader)
                    .await?
            }
            Database::Postgres(pool) => {
                let (sql, values) = query.build(PostgresQueryBuilder);
                let args: PgArguments = to_arguments(values)?;
                sqlx::query_scalar_with(AssertSqlSafe(sql), args)
                    .fetch_optional(pool)
                    .await?
            }
        };
        raw.map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(Into::into)
    }

    /// Insert or replace a setting.
    pub async fn set(&self, key: &str, value: &serde_json::Value) -> Result<(), DbError> {
        let query = Query::insert()
            .into_table(Settings::Table)
            .columns([Settings::Key, Settings::ValueJson, Settings::UpdatedAt])
            .values_panic([key.into(), value.to_string().into(), now_ms().into()])
            .on_conflict(
                OnConflict::column(Settings::Key)
                    .update_columns([Settings::ValueJson, Settings::UpdatedAt])
                    .to_owned(),
            )
            .to_owned();

        match self.db {
            Database::Sqlite { writer, .. } => {
                let (sql, values) = query.build(SqliteQueryBuilder);
                let args: SqliteArguments = to_arguments(values)?;
                sqlx::query_with(AssertSqlSafe(sql), args)
                    .execute(writer)
                    .await?;
            }
            Database::Postgres(pool) => {
                let (sql, values) = query.build(PostgresQueryBuilder);
                let args: PgArguments = to_arguments(values)?;
                sqlx::query_with(AssertSqlSafe(sql), args)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }
}
