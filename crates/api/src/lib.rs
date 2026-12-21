//! HTTP API (`/api/v1`) with an OpenAPI 3.1 document generated from the handlers (ADR 0009).

mod acquisition;
mod auth;
mod catalog;
mod error;
mod events;
mod library;
mod requests;
mod system;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use axum::{Json, Router};
use fanfarr_db::Database;
use fanfarr_jobs::Context;
use tower_http::compression::CompressionLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub use auth::{AuthConfig, AuthMode, ensure_api_key};

/// Version string of the HTTP API surface; bumped only on breaking changes.
pub const API_VERSION: &str = "v1";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Shared state handed to every handler. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    ctx: Arc<Context>,
    version: String,
    auth: AuthConfig,
    limiter: auth::LoginLimiter,
}

impl AppState {
    pub fn new(ctx: Arc<Context>, version: impl Into<String>, auth: AuthConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                ctx,
                version: version.into(),
                auth,
                limiter: auth::LoginLimiter::default(),
            }),
        }
    }

    pub(crate) fn ctx(&self) -> &Context {
        &self.inner.ctx
    }

    pub(crate) fn db(&self) -> &Database {
        &self.inner.ctx.db
    }

    pub(crate) fn version(&self) -> &str {
        &self.inner.version
    }

    pub(crate) fn auth_config(&self) -> &AuthConfig {
        &self.inner.auth
    }

    pub(crate) fn limiter(&self) -> &auth::LoginLimiter {
        &self.inner.limiter
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "fanfarr",
        description = "On-demand music acquisition and library manager.\n\nAuthenticate with the \
                       session cookie from `/auth/login` or an `X-Api-Key` header.",
        license(name = "GPL-3.0-or-later", identifier = "GPL-3.0-or-later")
    ),
    tags(
        (name = "system", description = "Health, status, jobs and live events"),
        (name = "auth", description = "Setup, sessions and API key"),
        (name = "catalog", description = "MusicBrainz search and browsing"),
        (name = "requests", description = "Album and track requests")
    )
)]
struct ApiDoc;

fn public_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(system::health))
        .routes(routes!(auth::status))
        .routes(routes!(auth::setup))
        .routes(routes!(auth::login))
        .routes(routes!(auth::logout))
}

fn protected_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(system::status))
        .routes(routes!(system::jobs))
        .routes(routes!(system::health_issues))
        .routes(routes!(system::tasks))
        .routes(routes!(system::run_task))
        .routes(routes!(system::backups))
        .routes(routes!(events::stream))
        .routes(routes!(auth::get_api_key, auth::regenerate_api_key))
        .routes(routes!(catalog::search))
        .routes(routes!(catalog::artist_albums))
        .routes(routes!(catalog::editions))
        .routes(routes!(requests::create, requests::list))
        .routes(routes!(requests::get, requests::delete))
        .routes(routes!(requests::choose_edition))
        .routes(routes!(
            acquisition::list_providers,
            acquisition::create_provider
        ))
        .routes(routes!(
            acquisition::update_provider,
            acquisition::delete_provider
        ))
        .routes(routes!(acquisition::test_provider))
        .routes(routes!(acquisition::get_quality, acquisition::put_quality))
        .routes(routes!(acquisition::list_candidates))
        .routes(routes!(acquisition::grab_candidate))
        .routes(routes!(acquisition::search_request))
        .routes(routes!(acquisition::list_downloads))
        .routes(routes!(acquisition::pause_download))
        .routes(routes!(acquisition::resume_download))
        .routes(routes!(acquisition::remove_download))
        .routes(routes!(acquisition::list_blocklist))
        .routes(routes!(acquisition::delete_blocklist))
        .routes(routes!(library::list_roots, library::add_root))
        .routes(routes!(library::delete_root))
        .routes(routes!(library::albums))
        .routes(routes!(library::album))
        .routes(routes!(library::unmatched))
        .routes(routes!(library::scan))
        .routes(routes!(library::rename_preview, library::rename_apply))
        .routes(routes!(library::get_settings, library::put_settings))
        .routes(routes!(library::history))
}

fn split(state: Option<&AppState>) -> (Router<AppState>, utoipa::openapi::OpenApi) {
    let protected = match state {
        Some(state) => {
            protected_routes().route_layer(from_fn_with_state(state.clone(), auth::require_auth))
        }
        None => protected_routes(),
    };
    let v1 = public_routes().merge(protected);
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .nest("/api/v1", v1)
        .split_for_parts()
}

/// The OpenAPI document served at `/api/v1/openapi.json` and committed as `openapi.json`.
///
/// `info.version` is the API version, not the application version, so the committed document
/// only changes when the API does.
pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut spec = split(None).1;
    API_VERSION.clone_into(&mut spec.info.version);
    spec
}

/// Build the full application router.
pub fn router(state: AppState) -> Router {
    let (routes, _) = split(Some(&state));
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
