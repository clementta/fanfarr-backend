//! Build provider clients from stored provider rows, and shared acquisition state.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use fanfarr_db::repo_acquisition::ProviderRow;
use fanfarr_providers::qbittorrent::Qbittorrent;
use fanfarr_providers::torznab::Torznab;
use fanfarr_providers::ytdlp::YtDlp;
use fanfarr_providers::{DownloadClientSettings, IndexerSettings, ProviderError};
use tokio_util::sync::CancellationToken;

/// Outbound clients, paths and running yt-dlp processes.
#[derive(Debug)]
pub struct Acquisition {
    pub http: reqwest::Client,
    pub user_agent: String,
    pub ytdlp: YtDlp,
    /// Where yt-dlp writes (`<dir>/youtube/<download id>/`).
    pub download_dir: PathBuf,
    /// Chromaprint's `fpcalc`, for the AcoustID fallback.
    pub fpcalc: PathBuf,
    /// AcoustID API base; `None` is the public service.
    pub acoustid_url: Option<String>,
    /// Where backups and the self-updated yt-dlp live (`/config`).
    pub config_dir: PathBuf,
    /// Release asset to self-update yt-dlp from; `None` disables updates.
    pub ytdlp_update_url: Option<String>,
    /// Latest health check results.
    pub health: Mutex<Vec<crate::maintenance::HealthIssue>>,
    running: Mutex<HashMap<i64, CancellationToken>>,
}

impl Acquisition {
    /// # Errors
    ///
    /// If the HTTP client cannot be built.
    pub fn new(
        user_agent: &str,
        ytdlp: PathBuf,
        download_dir: PathBuf,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            http: fanfarr_providers::http_client(user_agent)?,
            user_agent: user_agent.to_owned(),
            ytdlp: YtDlp::new(ytdlp),
            download_dir,
            fpcalc: PathBuf::from("fpcalc"),
            acoustid_url: None,
            config_dir: std::env::temp_dir(),
            ytdlp_update_url: None,
            health: Mutex::default(),
            running: Mutex::default(),
        })
    }

    fn running(&self) -> std::sync::MutexGuard<'_, HashMap<i64, CancellationToken>> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn start(&self, download_id: i64) -> CancellationToken {
        let token = CancellationToken::new();
        self.running().insert(download_id, token.clone());
        token
    }

    pub(crate) fn finish(&self, download_id: i64) {
        self.running().remove(&download_id);
    }

    /// Stop a running yt-dlp download; returns whether one was running.
    pub(crate) fn cancel(&self, download_id: i64) -> bool {
        self.running().remove(&download_id).is_some_and(|token| {
            token.cancel();
            true
        })
    }

    pub fn youtube_dir(&self, download_id: i64) -> PathBuf {
        self.download_dir
            .join("youtube")
            .join(download_id.to_string())
    }
}

/// A configured indexer.
pub enum Indexer {
    Torznab(Torznab),
    Youtube { max_results: u32 },
}

pub fn indexer(acq: &Acquisition, row: &ProviderRow) -> Result<Indexer, ProviderError> {
    let settings: IndexerSettings =
        serde_json::from_str(&row.settings).map_err(|e| ProviderError::Settings(e.to_string()))?;
    Ok(match settings {
        IndexerSettings::Torznab {
            url,
            api_key,
            categories,
        } => Indexer::Torznab(Torznab::new(acq.http.clone(), &url, &api_key, &categories)),
        IndexerSettings::Youtube { max_results } => Indexer::Youtube { max_results },
    })
}

pub fn qbittorrent(acq: &Acquisition, row: &ProviderRow) -> Result<Qbittorrent, ProviderError> {
    let settings: DownloadClientSettings =
        serde_json::from_str(&row.settings).map_err(|e| ProviderError::Settings(e.to_string()))?;
    let DownloadClientSettings::Qbittorrent {
        url,
        username,
        password,
        category,
        save_path,
    } = settings;
    Qbittorrent::new(
        &acq.user_agent,
        &url,
        &username,
        &password,
        &category,
        &save_path,
    )
}
