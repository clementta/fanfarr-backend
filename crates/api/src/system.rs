use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

use fanfarr_jobs::maintenance;

use crate::error::ApiResult;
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

/// A queued, running or finished background job.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Job {
    id: i64,
    kind: String,
    status: String,
    attempts: i64,
    last_error: Option<String>,
    run_at: i64,
    updated_at: i64,
}

/// The 100 most recent background jobs.
#[utoipa::path(get, path = "/system/jobs", tag = "system", operation_id = "listJobs",
    responses((status = OK, body = Vec<Job>)))]
pub(crate) async fn jobs(State(state): State<AppState>) -> ApiResult<Json<Vec<Job>>> {
    let rows = fanfarr_db::repo_jobs::list_recent(state.db(), 100).await?;
    Ok(Json(
        rows.into_iter()
            .map(|j| Job {
                id: j.id,
                kind: j.kind,
                status: j.status,
                attempts: j.attempts,
                last_error: j.last_error,
                run_at: j.run_at,
                updated_at: j.updated_at,
            })
            .collect(),
    ))
}

// ------------------------------------------------------------------ health issues, tasks, backups

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IssueSeverity {
    Warning,
    Error,
}

/// A failed health check.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HealthIssue {
    /// `root_folder`, `disk_space`, `hardlinks`, `indexer`, `download_client`, `notifier`,
    /// `ytdlp` or `musicbrainz`.
    source: String,
    severity: IssueSeverity,
    message: String,
}

/// Results of the latest health check (empty: all good). Checks run every 15 minutes.
#[utoipa::path(get, path = "/system/health", tag = "system", operation_id = "listHealthIssues",
    responses((status = OK, body = Vec<HealthIssue>)))]
pub(crate) async fn health_issues(State(state): State<AppState>) -> Json<Vec<HealthIssue>> {
    Json(
        maintenance::health(state.ctx())
            .into_iter()
            .map(|i| HealthIssue {
                source: i.source,
                severity: match i.severity {
                    maintenance::Severity::Warning => IssueSeverity::Warning,
                    maintenance::Severity::Error => IssueSeverity::Error,
                },
                message: i.message,
            })
            .collect(),
    )
}

/// A periodic task.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Task {
    /// Job kind, also the id used to run it now.
    name: String,
    interval_ms: i64,
    /// Unix ms of the last scheduled run; absent if never.
    last_run_at: Option<i64>,
}

#[utoipa::path(get, path = "/system/tasks", tag = "system", operation_id = "listTasks",
    responses((status = OK, body = Vec<Task>)))]
pub(crate) async fn tasks(State(state): State<AppState>) -> ApiResult<Json<Vec<Task>>> {
    let mut out = Vec::new();
    for (name, interval) in maintenance::SCHEDULE {
        let last = state
            .db()
            .settings()
            .get(&format!("schedule.last.{name}"))
            .await?
            .and_then(|v| v.as_i64());
        out.push(Task {
            name: (*name).to_owned(),
            interval_ms: *interval,
            last_run_at: last,
        });
    }
    Ok(Json(out))
}

/// Run a periodic task now.
#[utoipa::path(post, path = "/system/tasks/{name}", tag = "system", operation_id = "runTask",
    params(("name" = String, Path, description = "Task name from `GET /system/tasks`")),
    responses((status = ACCEPTED), (status = NOT_FOUND, body = crate::error::Problem)))]
pub(crate) async fn run_task(
    State(state): State<AppState>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> ApiResult<StatusCode> {
    let Some((kind, _)) = maintenance::SCHEDULE.iter().find(|(k, _)| *k == name) else {
        return Err(crate::error::ApiError::not_found());
    };
    state
        .ctx()
        .queue
        .schedule(kind, &maintenance::Periodic {}, fanfarr_db::now_ms())
        .await?;
    Ok(StatusCode::ACCEPTED)
}

/// A database backup in `<config>/backups`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Backup {
    name: String,
    size_bytes: u64,
}

#[utoipa::path(get, path = "/system/backups", tag = "system", operation_id = "listBackups",
    responses((status = OK, body = Vec<Backup>)))]
pub(crate) async fn backups(State(state): State<AppState>) -> Json<Vec<Backup>> {
    Json(
        maintenance::backups(state.ctx())
            .into_iter()
            .map(|(name, size_bytes)| Backup { name, size_bytes })
            .collect(),
    )
}
