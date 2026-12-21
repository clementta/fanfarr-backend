//! Backend-agnostic execution of `sea-query` statements.
//!
//! Statements are rendered for the active dialect and bound through [`to_arguments`]. Row types
//! derive `sqlx::FromRow`, which is generic over the row type, so one struct decodes from both
//! SQLite and Postgres as long as it uses portable column types (`i64`, `String`, `Option<_>`).
//! Everything runs on a plain connection, so pools and transactions share one code path.

use sea_query::{PostgresQueryBuilder, QueryStatementWriter, SqliteQueryBuilder};
use sqlx::postgres::{PgArguments, PgConnection, PgRow};
use sqlx::sqlite::{SqliteArguments, SqliteConnection, SqliteRow};
use sqlx::{AssertSqlSafe, FromRow, Postgres, Sqlite, Transaction};

use crate::bind::to_arguments;
use crate::{Database, DbError};

/// A row type decodable from both backends.
pub trait Row: Send + Unpin + for<'r> FromRow<'r, SqliteRow> + for<'r> FromRow<'r, PgRow> {}
impl<T> Row for T where T: Send + Unpin + for<'r> FromRow<'r, SqliteRow> + for<'r> FromRow<'r, PgRow>
{}

/// A single-column value decodable from both backends.
pub trait Scalar:
    Send
    + Unpin
    + for<'r> sqlx::Decode<'r, Sqlite>
    + sqlx::Type<Sqlite>
    + for<'r> sqlx::Decode<'r, Postgres>
    + sqlx::Type<Postgres>
{
}
impl<T> Scalar for T where
    T: Send
        + Unpin
        + for<'r> sqlx::Decode<'r, Sqlite>
        + sqlx::Type<Sqlite>
        + for<'r> sqlx::Decode<'r, Postgres>
        + sqlx::Type<Postgres>
{
}

type Rendered<A> = (AssertSqlSafe<String>, A);

fn render_sqlite(stmt: &impl QueryStatementWriter) -> Result<Rendered<SqliteArguments>, DbError> {
    let (sql, values) = stmt.build(SqliteQueryBuilder);
    Ok((AssertSqlSafe(sql), to_arguments(values)?))
}

fn render_postgres(stmt: &impl QueryStatementWriter) -> Result<Rendered<PgArguments>, DbError> {
    let (sql, values) = stmt.build(PostgresQueryBuilder);
    Ok((AssertSqlSafe(sql), to_arguments(values)?))
}

/// A borrowed connection of either backend.
#[derive(Debug)]
pub enum Conn<'a> {
    Sqlite(&'a mut SqliteConnection),
    Postgres(&'a mut PgConnection),
}

impl Conn<'_> {
    pub async fn fetch_all<T: Row>(
        &mut self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Vec<T>, DbError> {
        Ok(match self {
            Self::Sqlite(c) => {
                let (sql, args) = render_sqlite(stmt)?;
                sqlx::query_as_with(sql, args).fetch_all(&mut **c).await?
            }
            Self::Postgres(c) => {
                let (sql, args) = render_postgres(stmt)?;
                sqlx::query_as_with(sql, args).fetch_all(&mut **c).await?
            }
        })
    }

    pub async fn fetch_optional<T: Row>(
        &mut self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Option<T>, DbError> {
        Ok(match self {
            Self::Sqlite(c) => {
                let (sql, args) = render_sqlite(stmt)?;
                sqlx::query_as_with(sql, args)
                    .fetch_optional(&mut **c)
                    .await?
            }
            Self::Postgres(c) => {
                let (sql, args) = render_postgres(stmt)?;
                sqlx::query_as_with(sql, args)
                    .fetch_optional(&mut **c)
                    .await?
            }
        })
    }

    pub async fn fetch_one<T: Row>(
        &mut self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<T, DbError> {
        self.fetch_optional(stmt).await?.ok_or(DbError::NotFound)
    }

    /// First column of the first row, if any.
    pub async fn scalar<T: Scalar>(
        &mut self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Option<T>, DbError> {
        Ok(match self {
            Self::Sqlite(c) => {
                let (sql, args) = render_sqlite(stmt)?;
                sqlx::query_scalar_with(sql, args)
                    .fetch_optional(&mut **c)
                    .await?
            }
            Self::Postgres(c) => {
                let (sql, args) = render_postgres(stmt)?;
                sqlx::query_scalar_with(sql, args)
                    .fetch_optional(&mut **c)
                    .await?
            }
        })
    }

    /// Run a statement and return the number of affected rows.
    pub async fn execute(&mut self, stmt: &impl QueryStatementWriter) -> Result<u64, DbError> {
        Ok(match self {
            Self::Sqlite(c) => {
                let (sql, args) = render_sqlite(stmt)?;
                sqlx::query_with(sql, args)
                    .execute(&mut **c)
                    .await?
                    .rows_affected()
            }
            Self::Postgres(c) => {
                let (sql, args) = render_postgres(stmt)?;
                sqlx::query_with(sql, args)
                    .execute(&mut **c)
                    .await?
                    .rows_affected()
            }
        })
    }

    /// Run an `INSERT … RETURNING id` and return the id.
    pub async fn insert_id(&mut self, stmt: &impl QueryStatementWriter) -> Result<i64, DbError> {
        self.scalar(stmt).await?.ok_or(DbError::NotFound)
    }
}

/// An open transaction. Dropping it without [`Tx::commit`] rolls back.
#[derive(Debug)]
pub enum Tx {
    Sqlite(Transaction<'static, Sqlite>),
    Postgres(Transaction<'static, Postgres>),
}

impl Tx {
    pub fn conn(&mut self) -> Conn<'_> {
        match self {
            Self::Sqlite(tx) => Conn::Sqlite(&mut *tx),
            Self::Postgres(tx) => Conn::Postgres(&mut *tx),
        }
    }

    pub async fn commit(self) -> Result<(), DbError> {
        match self {
            Self::Sqlite(tx) => tx.commit().await?,
            Self::Postgres(tx) => tx.commit().await?,
        }
        Ok(())
    }
}

/// Run `$body` with a `Conn` named `$conn` from the reader (`read`) or writer (`write`) pool.
macro_rules! with_conn {
    ($db:expr, $pool:ident, |$conn:ident| $body:expr) => {
        match $db {
            Database::Sqlite { $pool: pool, .. } => {
                let mut raw = pool.acquire().await?;
                let mut $conn = Conn::Sqlite(&mut raw);
                $body
            }
            Database::Postgres(pool) => {
                let mut raw = pool.acquire().await?;
                let mut $conn = Conn::Postgres(&mut raw);
                $body
            }
        }
    };
}

impl Database {
    pub async fn begin(&self) -> Result<Tx, DbError> {
        Ok(match self {
            Self::Sqlite { writer, .. } => Tx::Sqlite(writer.begin().await?),
            Self::Postgres(pool) => Tx::Postgres(pool.begin().await?),
        })
    }

    pub async fn fetch_all<T: Row>(
        &self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Vec<T>, DbError> {
        with_conn!(self, reader, |c| c.fetch_all(stmt).await)
    }

    pub async fn fetch_optional<T: Row>(
        &self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Option<T>, DbError> {
        with_conn!(self, reader, |c| c.fetch_optional(stmt).await)
    }

    pub async fn fetch_one<T: Row>(&self, stmt: &impl QueryStatementWriter) -> Result<T, DbError> {
        with_conn!(self, reader, |c| c.fetch_one(stmt).await)
    }

    pub async fn scalar<T: Scalar>(
        &self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Option<T>, DbError> {
        with_conn!(self, reader, |c| c.scalar(stmt).await)
    }

    pub async fn execute(&self, stmt: &impl QueryStatementWriter) -> Result<u64, DbError> {
        with_conn!(self, writer, |c| c.execute(stmt).await)
    }

    pub async fn insert_id(&self, stmt: &impl QueryStatementWriter) -> Result<i64, DbError> {
        with_conn!(self, writer, |c| c.insert_id(stmt).await)
    }

    /// Like [`Database::scalar`] but on the writer, for `UPDATE … RETURNING`.
    pub async fn write_scalar<T: Scalar>(
        &self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Option<T>, DbError> {
        with_conn!(self, writer, |c| c.scalar(stmt).await)
    }

    /// `UPDATE/DELETE … RETURNING` rows, on the writer.
    pub async fn write_fetch_all<T: Row>(
        &self,
        stmt: &impl QueryStatementWriter,
    ) -> Result<Vec<T>, DbError> {
        with_conn!(self, writer, |c| c.fetch_all(stmt).await)
    }
}
