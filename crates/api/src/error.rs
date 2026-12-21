use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

/// RFC 9457-style problem details returned for every error.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Problem {
    /// HTTP status code.
    status: u16,
    /// Short, stable summary.
    title: String,
    /// Human-readable explanation.
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    /// Related resource id (e.g. the existing request on a duplicate).
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
}

#[derive(Debug)]
pub(crate) struct ApiError {
    status: StatusCode,
    detail: Option<String>,
    id: Option<i64>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: Some(detail.into()),
            id: None,
        }
    }

    pub(crate) fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            detail: None,
            id: None,
        }
    }

    pub(crate) fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub(crate) fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            detail: None,
            id: None,
        }
    }

    pub(crate) fn conflict(detail: impl Into<String>, id: Option<i64>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            detail: Some(detail.into()),
            id,
        }
    }

    pub(crate) fn internal(error: &impl std::fmt::Display) -> Self {
        tracing::error!(%error, "internal error");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            detail: None,
            id: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let title = self.status.canonical_reason().unwrap_or("Error").to_owned();
        (
            self.status,
            Json(Problem {
                status: self.status.as_u16(),
                title,
                detail: self.detail,
                id: self.id,
            }),
        )
            .into_response()
    }
}

impl From<fanfarr_db::DbError> for ApiError {
    fn from(error: fanfarr_db::DbError) -> Self {
        Self::internal(&error)
    }
}

impl From<fanfarr_metadata::MetadataError> for ApiError {
    fn from(error: fanfarr_metadata::MetadataError) -> Self {
        match error {
            fanfarr_metadata::MetadataError::NotFound => Self::not_found(),
            other => Self::new(StatusCode::BAD_GATEWAY, other.to_string()),
        }
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;
