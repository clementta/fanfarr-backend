//! HTTP API (`/api/v1`) with an OpenAPI 3.1 document generated from the handlers (ADR 0009).

mod system;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use fanfarr_db::Database;
use tower_http::compression::CompressionLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

/// Version string of the HTTP API surface; bumped only on breaking changes.
pub const API_VERSION: &str = "v1";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Shared state handed to every handler. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    db: Database,
    version: String,
}

impl AppState {
    pub fn new(db: Database, version: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                db,
                version: version.into(),
            }),
        }
    }

    pub(crate) fn db(&self) -> &Database {
        &self.inner.db
    }

    pub(crate) fn version(&self) -> &str {
        &self.inner.version
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "fanfarr",
        description = "On-demand music acquisition and library manager.",
        license(name = "GPL-3.0-or-later", identifier = "GPL-3.0-or-later")
    ),
    tags((name = "system", description = "Health and status"))
)]
struct ApiDoc;

fn split() -> (Router<AppState>, utoipa::openapi::OpenApi) {
    let v1 = OpenApiRouter::new()
        .routes(routes!(system::status))
        .routes(routes!(system::health));

    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .nest("/api/v1", v1)
        .split_for_parts()
}

/// The OpenAPI document served at `/api/v1/openapi.json` and committed as `openapi.json`.
///
/// `info.version` is the API version, not the application version, so the committed document
/// only changes when the API does.
pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut spec = split().1;
    API_VERSION.clone_into(&mut spec.info.version);
    spec
}

/// Build the full application router.
pub fn router(state: AppState) -> Router {
    let (routes, _) = split();
    let spec = openapi();

    routes
        .route(
            "/api/v1/openapi.json",
            get(move || async move { Json(spec) }),
        )
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
