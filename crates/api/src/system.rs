use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

use crate::{API_VERSION, AppState};

/// Database backend in use.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DatabaseBackend {
    Sqlite,
    Postgres,
}

/// Static information about the running server.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SystemStatus {
    /// Application version (semantic versioning).
    version: String,
    /// HTTP API version, e.g. `v1`.
    api_version: String,
    database: DatabaseBackend,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HealthState {
    Ok,
    Unavailable,
}

/// Liveness and dependency health.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Health {
    status: HealthState,
}

/// Server version, API version and database backend.
#[utoipa::path(
    get,
    path = "/system/status",
    tag = "system",
    operation_id = "getSystemStatus",
    responses((status = OK, body = SystemStatus))
)]
pub(crate) async fn status(State(state): State<AppState>) -> Json<SystemStatus> {
    let database = match state.db().backend() {
        fanfarr_db::Backend::Sqlite => DatabaseBackend::Sqlite,
        fanfarr_db::Backend::Postgres => DatabaseBackend::Postgres,
    };
    Json(SystemStatus {
        version: state.version().to_owned(),
        api_version: API_VERSION.to_owned(),
        database,
    })
}

/// Health check used by the container `HEALTHCHECK` and reverse proxies.
#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    operation_id = "getHealth",
    responses(
        (status = OK, body = Health),
        (status = SERVICE_UNAVAILABLE, body = Health)
    )
)]
pub(crate) async fn health(State(state): State<AppState>) -> (StatusCode, Json<Health>) {
    match state.db().ping().await {
        Ok(()) => (
            StatusCode::OK,
            Json(Health {
                status: HealthState::Ok,
            }),
        ),
        Err(error) => {
            tracing::warn!(%error, "health check: database unavailable");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: HealthState::Unavailable,
                }),
            )
        }
    }
}
