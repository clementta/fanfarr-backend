//! In-process event bus feeding the SSE endpoint (ADR 0008).

use serde::Serialize;
use tokio::sync::broadcast;
use utoipa::ToSchema;

/// A change the UI should react to. Sent as one SSE message; `type` is the SSE event name.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// A request or its tracks changed; refetch it.
    RequestUpdated { request_id: i64, status: String },
    /// A request was removed.
    RequestDeleted { request_id: i64 },
    /// Download progress or state changed.
    DownloadUpdated {
        download_id: i64,
        request_id: i64,
        status: String,
        /// Percent (0–100).
        progress: i64,
    },
    /// Library files changed (import, scan, rename).
    LibraryUpdated,
    /// Health check results changed.
    HealthUpdated,
}

impl Event {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::RequestUpdated { .. } => "request_updated",
            Self::RequestDeleted { .. } => "request_deleted",
            Self::DownloadUpdated { .. } => "download_updated",
            Self::LibraryUpdated => "library_updated",
            Self::HealthUpdated => "health_updated",
        }
    }
}

/// Cheap-to-clone broadcast sender. Slow subscribers miss events (they refetch on lag).
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<Event>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self {
            sender: broadcast::channel(256).0,
        }
    }
}

impl EventBus {
    pub fn publish(&self, event: Event) {
        // No subscribers is fine.
        let _ = self.sender.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.sender.subscribe()
    }
}
