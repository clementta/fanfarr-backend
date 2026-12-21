#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{service} returned HTTP {status}")]
    Status { service: &'static str, status: u16 },
    #[error("{service} rejected the credentials")]
    Unauthorized { service: &'static str },
    #[error("invalid response from {service}: {detail}")]
    Invalid {
        service: &'static str,
        detail: String,
    },
    #[error("yt-dlp: {0}")]
    YtDlp(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid settings: {0}")]
    Settings(String),
    #[error("cancelled")]
    Cancelled,
}

impl ProviderError {
    /// Worth retrying later (network trouble, 5xx), as opposed to a configuration problem.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Http(e) => e.is_timeout() || e.is_connect() || e.is_request(),
            Self::Status { status, .. } => *status >= 500 || *status == 429,
            Self::Io(_) => true,
            Self::Unauthorized { .. }
            | Self::Invalid { .. }
            | Self::YtDlp(_)
            | Self::Settings(_)
            | Self::Cancelled => false,
        }
    }
}
