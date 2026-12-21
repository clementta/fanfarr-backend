#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot read tags of {path}: {detail}")]
    Read { path: String, detail: String },
    #[error("cannot write tags to {path}: {detail}")]
    Write { path: String, detail: String },
    #[error("{0} already exists")]
    Exists(String),
    #[error("fingerprint: {0}")]
    Fingerprint(String),
    #[error("AcoustID: {0}")]
    AcoustId(String),
}
