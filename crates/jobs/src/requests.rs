//! Request lifecycle operations shared by the API and jobs.

use fanfarr_db::{DbError, repo_history, repo_requests};
use fanfarr_domain::{RequestStatus, TrackStatus};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Context, Event, kinds};

/// Payload of [`kinds::RESOLVE_EDITION`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolveEdition {
    pub request_id: i64,
    /// Force this edition (user override) instead of auto-picking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_mbid: Option<String>,
}

/// What to request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestTarget {
    Album { release_group_mbid: String },
    Track { recording_mbid: String },
}

#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("already requested (request {0})")]
    Duplicate(i64),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Create a request and queue edition resolution. Title/artist are display hints from search
/// results; they are replaced by MusicBrainz data once resolved.
pub async fn create(
    ctx: &Context,
    target: &RequestTarget,
    title: &str,
    artist_credit: &str,
) -> Result<i64, RequestError> {
    let (kind, group, recording) = match target {
        RequestTarget::Album { release_group_mbid } => {
            ("album", Some(release_group_mbid.as_str()), None)
        }
        RequestTarget::Track { recording_mbid } => ("track", None, Some(recording_mbid.as_str())),
    };
    if let Some(existing) = repo_requests::find_active_duplicate(&ctx.db, group, recording).await? {
        return Err(RequestError::Duplicate(existing));
    }
    let id = repo_requests::insert(
        &ctx.db,
        &repo_requests::NewRequest {
            kind,
            release_group_mbid: group,
            recording_mbid: recording,
            title,
            artist_credit,
        },
    )
    .await?;
    repo_history::record(
        &ctx.db,
        Some(id),
        "requested",
        &format!("Requested {kind} \"{title}\""),
        &json!({}),
    )
    .await?;
    ctx.queue
        .push(
            kinds::RESOLVE_EDITION,
            &ResolveEdition {
                request_id: id,
                release_mbid: None,
            },
        )
        .await?;
    ctx.events.publish(Event::RequestUpdated {
        request_id: id,
        status: RequestStatus::Resolving.as_str().into(),
    });
    Ok(id)
}

/// Re-resolve a request with a user-chosen edition.
pub async fn choose_edition(
    ctx: &Context,
    request_id: i64,
    release_mbid: &str,
) -> Result<(), DbError> {
    repo_requests::set_status(&ctx.db, request_id, RequestStatus::Resolving.as_str(), None).await?;
    ctx.queue
        .push(
            kinds::RESOLVE_EDITION,
            &ResolveEdition {
                request_id,
                release_mbid: Some(release_mbid.to_owned()),
            },
        )
        .await?;
    ctx.events.publish(Event::RequestUpdated {
        request_id,
        status: RequestStatus::Resolving.as_str().into(),
    });
    Ok(())
}

pub async fn delete(ctx: &Context, request_id: i64) -> Result<bool, DbError> {
    let deleted = repo_requests::delete(&ctx.db, request_id).await?;
    if deleted {
        ctx.events.publish(Event::RequestDeleted { request_id });
    }
    Ok(deleted)
}

/// Recompute and store a request's status from its tracks; returns the new status.
pub async fn refresh_status(ctx: &Context, request_id: i64) -> Result<RequestStatus, DbError> {
    let tracks = repo_requests::tracks(&ctx.db, request_id).await?;
    let statuses: Vec<TrackStatus> = tracks
        .iter()
        .filter_map(|t| t.status.parse().ok())
        .collect();
    let status = RequestStatus::from_tracks(&statuses);
    repo_requests::set_status(&ctx.db, request_id, status.as_str(), None).await?;
    ctx.events.publish(Event::RequestUpdated {
        request_id,
        status: status.as_str().into(),
    });
    Ok(status)
}
