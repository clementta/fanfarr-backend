//! Database layer (ADR 0007).
//!
//! Queries are built once with `sea-query` and rendered for the active backend; `sqlx` executes
//! them. SQLite uses a single writer connection plus a reader pool to avoid `SQLITE_BUSY`.

mod bind;
mod error;
mod exec;
pub mod repo_acquisition;
pub mod repo_auth;
pub mod repo_catalog;
pub mod repo_history;
pub mod repo_jobs;
pub mod repo_library;
pub mod repo_requests;
pub mod schema;
mod settings;

use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};

pub use error::DbError;
pub use exec::{Conn, Row, Scalar, Tx};
pub use settings::SettingsRepo;

static SQLITE_MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/sqlite");
static POSTGRES_MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/postgres");

const SQLITE_READERS: u32 = 4;
const POSTGRES_CONNECTIONS: u32 = 10;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Which SQL dialect is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Sqlite,
    Postgres,
}

impl Backend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
        }
    }
}

/// Connection pools for the configured backend. Cheap to clone.
#[derive(Debug, Clone)]
pub enum Database {
    Sqlite {
        writer: SqlitePool,
        reader: SqlitePool,
    },
    Postgres(PgPool),
}

impl Database {
    /// Connect from a URL: `sqlite://path/to/db` or `postgres://…`.
    pub async fn connect(url: &str) -> Result<Self, DbError> {
        if url.starts_with("sqlite:") {
            Self::connect_sqlite(url).await
        } else if url.starts_with("postgres:") || url.starts_with("postgresql:") {
            let pool = PgPoolOptions::new()
                .max_connections(POSTGRES_CONNECTIONS)
                .connect(url)
                .await?;
            Ok(Self::Postgres(pool))
        } else {
            Err(DbError::UnsupportedUrl)
        }
    }

    async fn connect_sqlite(url: &str) -> Result<Self, DbError> {
        let options = SqliteConnectOptions::from_str(url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);

        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;

        // An in-memory database only exists inside its own connection: share the writer.
        let in_memory = url.contains(":memory:") || url.contains("mode=memory");
        let reader = if in_memory {
            writer.clone()
        } else {
            SqlitePoolOptions::new()
                .max_connections(SQLITE_READERS)
                .connect_with(options.read_only(true))
                .await?
        };
        Ok(Self::Sqlite { writer, reader })
    }

    pub const fn backend(&self) -> Backend {
        match self {
            Self::Sqlite { .. } => Backend::Sqlite,
            Self::Postgres(_) => Backend::Postgres,
        }
    }

    /// Apply pending migrations for the active backend.
    pub async fn migrate(&self) -> Result<(), DbError> {
        match self {
            Self::Sqlite { writer, .. } => SQLITE_MIGRATIONS.run(writer).await?,
            Self::Postgres(pool) => POSTGRES_MIGRATIONS.run(pool).await?,
        }
        tracing::info!(
            backend = self.backend().as_str(),
            "database migrations applied"
        );
        Ok(())
    }

    /// Cheap liveness check used by the health endpoint.
    pub async fn ping(&self) -> Result<(), DbError> {
        match self {
            Self::Sqlite { reader, .. } => {
                sqlx::query("SELECT 1").execute(reader).await?;
            }
            Self::Postgres(pool) => {
                sqlx::query("SELECT 1").execute(pool).await?;
            }
        }
        Ok(())
    }

    /// Write a consistent copy of the database to `path` (SQLite `VACUUM INTO`).
    ///
    /// # Errors
    ///
    /// [`DbError::Unsupported`] on Postgres (use `pg_dump`), or a database error.
    pub async fn backup_to(&self, path: &std::path::Path) -> Result<(), DbError> {
        match self {
            Self::Sqlite { writer, .. } => {
                sqlx::query("VACUUM INTO ?")
                    .bind(path.to_string_lossy().into_owned())
                    .execute(writer)
                    .await?;
                Ok(())
            }
            Self::Postgres(_) => Err(DbError::Unsupported(
                "backups of Postgres are done with pg_dump",
            )),
        }
    }

    pub fn settings(&self) -> SettingsRepo<'_> {
        SettingsRepo::new(self)
    }

    pub async fn close(&self) {
        match self {
            Self::Sqlite { writer, reader } => {
                reader.close().await;
                writer.close().await;
            }
            Self::Postgres(pool) => pool.close().await,
        }
    }
}

/// Current time as Unix milliseconds, the portable timestamp representation.
pub fn now_ms() -> i64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}
