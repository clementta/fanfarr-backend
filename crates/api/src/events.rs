//! Server-Sent Events stream (ADR 0008).

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures_util::Stream;
use futures_util::stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::AppState;

/// Live updates. Each message's `event` is the payload's `type`; on `lagged` the client should
/// refetch everything it shows.
#[utoipa::path(get, path = "/events", tag = "system", operation_id = "streamEvents",
    responses((status = OK, description = "text/event-stream of Event messages",
               content_type = "text/event-stream", body = fanfarr_jobs::Event)))]
pub(crate) async fn stream(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let events = BroadcastStream::new(state.ctx().events.subscribe()).map(|item| {
        Ok(match item {
            Ok(event) => SseEvent::default()
                .event(event.name())
                .json_data(&event)
                .unwrap_or_else(|_| SseEvent::default().event("error")),
            Err(BroadcastStreamRecvError::Lagged(_)) => {
                SseEvent::default().event("lagged").data("{}")
            }
        })
    });
    Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
