//! qBittorrent Web API v2 client (ADR 0004). fanfarr never deletes torrent data itself.

use serde::Deserialize;
use tokio::sync::Mutex;

use crate::ProviderError;

const SERVICE: &str = "qbittorrent";

/// Download state as fanfarr understands it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorrentState {
    Downloading,
    Paused,
    /// Fully downloaded (may still be seeding).
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TorrentInfo {
    pub hash: String,
    pub name: String,
    pub progress: f64,
    pub state: String,
    #[serde(default)]
    pub content_path: String,
    #[serde(default)]
    pub save_path: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub tags: String,
}

impl TorrentInfo {
    pub fn status(&self) -> TorrentState {
        match self.state.as_str() {
            "error" | "missingFiles" => TorrentState::Failed,
            "pausedDL" | "stoppedDL" => TorrentState::Paused,
            "uploading" | "stalledUP" | "queuedUP" | "forcedUP" | "pausedUP" | "stoppedUP"
            | "checkingUP" => TorrentState::Completed,
            _ if self.progress >= 1.0 => TorrentState::Completed,
            _ => TorrentState::Downloading,
        }
    }

    /// Whole percent, 0–100.
    pub fn percent(&self) -> u8 {
        // Clamped to 0–100 first, so the cast cannot truncate.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let percent = (self.progress.clamp(0.0, 1.0) * 100.0).floor() as u8;
        percent
    }
}

pub struct Qbittorrent {
    http: reqwest::Client,
    base: String,
    username: String,
    password: String,
    category: String,
    save_path: String,
    logged_in: Mutex<bool>,
}

impl Qbittorrent {
    /// # Errors
    ///
    /// If the HTTP client cannot be built.
    pub fn new(
        user_agent: &str,
        url: &str,
        username: &str,
        password: &str,
        category: &str,
        save_path: &str,
    ) -> Result<Self, ProviderError> {
        let http = reqwest::Client::builder()
            .user_agent(user_agent)
            .cookie_store(true)
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            base: url.trim_end_matches('/').to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            category: category.to_owned(),
            save_path: save_path.to_owned(),
            logged_in: Mutex::new(false),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v2/{path}", self.base)
    }

    async fn login(&self) -> Result<(), ProviderError> {
        let mut logged_in = self.logged_in.lock().await;
        if self.username.is_empty() {
            *logged_in = true;
            return Ok(());
        }
        let response = self
            .http
            .post(self.url("auth/login"))
            .header(reqwest::header::REFERER, &self.base)
            .form(&[
                ("username", self.username.as_str()),
                ("password", self.password.as_str()),
            ])
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if status == reqwest::StatusCode::FORBIDDEN || body.trim() == "Fails." {
            return Err(ProviderError::Unauthorized { service: SERVICE });
        }
        if !status.is_success() {
            return Err(ProviderError::Status {
                service: SERVICE,
                status: status.as_u16(),
            });
        }
        *logged_in = true;
        Ok(())
    }

    /// Send a request, logging in first and once more if the session expired.
    async fn call(
        &self,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ProviderError> {
        if !*self.logged_in.lock().await {
            self.login().await?;
        }
        let mut response = build().send().await?;
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            *self.logged_in.lock().await = false;
            self.login().await?;
            response = build().send().await?;
        }
        let status = response.status();
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(ProviderError::Unauthorized { service: SERVICE });
        }
        if !status.is_success() {
            return Err(ProviderError::Status {
                service: SERVICE,
                status: status.as_u16(),
            });
        }
        Ok(response)
    }

    /// Application version, e.g. `v5.1.0`.
    ///
    /// # Errors
    ///
    /// Unreachable, bad credentials or HTTP error.
    pub async fn version(&self) -> Result<String, ProviderError> {
        Ok(self
            .call(|| self.http.get(self.url("app/version")))
            .await?
            .text()
            .await?)
    }

    /// Add a magnet or `.torrent` URL, tagged so it can be found again.
    ///
    /// # Errors
    ///
    /// qBittorrent refused the torrent, or any HTTP failure.
    pub async fn add(&self, url: &str, tag: &str) -> Result<(), ProviderError> {
        let mut form = vec![
            ("urls", url),
            ("category", self.category.as_str()),
            ("tags", tag),
        ];
        if !self.save_path.is_empty() {
            form.push(("savepath", self.save_path.as_str()));
        }
        let body = self
            .call(|| self.http.post(self.url("torrents/add")).form(&form))
            .await?
            .text()
            .await?;
        if body.trim() == "Fails." {
            return Err(ProviderError::Invalid {
                service: SERVICE,
                detail: "torrent was rejected".into(),
            });
        }
        Ok(())
    }

    /// Torrents in fanfarr's category, optionally only one tag.
    ///
    /// # Errors
    ///
    /// HTTP failure or unexpected JSON.
    pub async fn torrents(&self, tag: Option<&str>) -> Result<Vec<TorrentInfo>, ProviderError> {
        let mut query = vec![("category", self.category.as_str())];
        if let Some(tag) = tag {
            query.push(("tag", tag));
        }
        let response = self
            .call(|| self.http.get(self.url("torrents/info")).query(&query))
            .await?;
        response.json().await.map_err(|e| ProviderError::Invalid {
            service: SERVICE,
            detail: e.to_string(),
        })
    }

    /// Pause (`stop` on qBittorrent 5, `pause` before).
    ///
    /// # Errors
    ///
    /// HTTP failure.
    pub async fn pause(&self, hash: &str) -> Result<(), ProviderError> {
        self.either("torrents/stop", "torrents/pause", hash).await
    }

    /// Add `tag` to an existing torrent. Adding a torrent qBittorrent already has is ignored
    /// (its tags stay as they were), so the caller tags it by hash afterwards.
    ///
    /// # Errors
    ///
    /// HTTP failure.
    pub async fn add_tag(&self, hash: &str, tag: &str) -> Result<(), ProviderError> {
        self.call(|| {
            self.http
                .post(self.url("torrents/addTags"))
                .form(&[("hashes", hash), ("tags", tag)])
        })
        .await?;
        Ok(())
    }

    /// Resume (`start` on qBittorrent 5, `resume` before).
    ///
    /// # Errors
    ///
    /// HTTP failure.
    pub async fn resume(&self, hash: &str) -> Result<(), ProviderError> {
        self.either("torrents/start", "torrents/resume", hash).await
    }

    /// Remove the torrent; data is kept unless `delete_files`.
    ///
    /// # Errors
    ///
    /// HTTP failure.
    pub async fn remove(&self, hash: &str, delete_files: bool) -> Result<(), ProviderError> {
        let delete = if delete_files { "true" } else { "false" };
        self.call(|| {
            self.http
                .post(self.url("torrents/delete"))
                .form(&[("hashes", hash), ("deleteFiles", delete)])
        })
        .await?;
        Ok(())
    }

    async fn either(&self, current: &str, legacy: &str, hash: &str) -> Result<(), ProviderError> {
        match self
            .call(|| self.http.post(self.url(current)).form(&[("hashes", hash)]))
            .await
        {
            Err(ProviderError::Status { status: 404, .. }) => {
                self.call(|| self.http.post(self.url(legacy)).form(&[("hashes", hash)]))
                    .await?;
                Ok(())
            }
            other => other.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(state: &str, progress: f64) -> TorrentInfo {
        TorrentInfo {
            hash: "h".into(),
            name: "n".into(),
            progress,
            state: state.into(),
            content_path: String::new(),
            save_path: String::new(),
            size: 0,
            tags: String::new(),
        }
    }

    #[test]
    fn maps_states() {
        assert_eq!(info("downloading", 0.4).status(), TorrentState::Downloading);
        assert_eq!(info("stoppedDL", 0.4).status(), TorrentState::Paused);
        assert_eq!(info("stalledUP", 1.0).status(), TorrentState::Completed);
        assert_eq!(info("missingFiles", 0.0).status(), TorrentState::Failed);
        assert_eq!(info("moving", 1.0).status(), TorrentState::Completed);
        assert_eq!(info("downloading", 0.999).percent(), 99);
    }
}
