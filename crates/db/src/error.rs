#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("unsupported database URL: expected sqlite:// or postgres://")]
    UnsupportedUrl,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("unsupported query parameter type: {0}")]
    UnsupportedValue(&'static str),
    #[error("failed to bind query parameter: {0}")]
    Bind(String),
    #[error("invalid JSON in column: {0}")]
    Json(#[from] serde_json::Error),
}
