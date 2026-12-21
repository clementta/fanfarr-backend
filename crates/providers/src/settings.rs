//! Typed provider settings, stored as JSON in `providers.settings` (ADR 0004, 0011).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::ProviderError;

/// What the API returns instead of a stored secret.
pub const SECRET_MASK: &str = "••••••••";

/// Indexer settings, tagged by implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "implementation", rename_all = "snake_case", deny_unknown_fields)]
pub enum IndexerSettings {
    /// A Torznab endpoint, usually Prowlarr or Jackett.
    Torznab {
        /// Base URL, e.g. `http://prowlarr:9696/1/` (the `/api` suffix is added).
        url: String,
        #[serde(default)]
        api_key: String,
        /// Torznab categories; defaults to Audio (3000).
        #[serde(default = "default_categories")]
        categories: Vec<u32>,
    },
    /// YouTube search through `yt-dlp`.
    Youtube {
        /// Results to consider per track.
        #[serde(default = "default_youtube_results")]
        max_results: u32,
    },
}

/// Download client settings, tagged by implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "implementation", rename_all = "snake_case", deny_unknown_fields)]
pub enum DownloadClientSettings {
    Qbittorrent {
        /// Web UI URL, e.g. `http://qbittorrent:8080`.
        url: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        /// qBittorrent category for fanfarr's torrents.
        #[serde(default = "default_category")]
        category: String,
        /// Save path as qBittorrent sees it; empty uses the category default.
        #[serde(default)]
        save_path: String,
    },
}

fn default_categories() -> Vec<u32> {
    vec![3000]
}
const fn default_youtube_results() -> u32 {
    8
}
fn default_category() -> String {
    "fanfarr".into()
}

/// Secrets are write-only: mask them on the way out, keep the stored value when the mask
/// comes back unchanged.
pub trait Secrets: Sized {
    #[must_use]
    fn masked(&self) -> Self;
    #[must_use]
    fn merge_secrets(self, stored: &Self) -> Self;
    /// Static validation before saving.
    ///
    /// # Errors
    ///
    /// When a field is missing or malformed.
    fn validate(&self) -> Result<(), ProviderError>;
}

pub(crate) fn mask(value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        SECRET_MASK.into()
    }
}

pub(crate) fn keep(new: String, old: &str) -> String {
    if new == SECRET_MASK {
        old.to_owned()
    } else {
        new
    }
}

pub(crate) fn check_url(url: &str) -> Result<(), ProviderError> {
    if url.starts_with("http://") || url.starts_with("https://") {
        Ok(())
    } else {
        Err(ProviderError::Settings(
            "url must start with http:// or https://".into(),
        ))
    }
}

impl Secrets for IndexerSettings {
    fn masked(&self) -> Self {
        match self {
            Self::Torznab {
                url,
                api_key,
                categories,
            } => Self::Torznab {
                url: url.clone(),
                api_key: mask(api_key),
                categories: categories.clone(),
            },
            Self::Youtube { .. } => self.clone(),
        }
    }

    fn merge_secrets(self, stored: &Self) -> Self {
        match (self, stored) {
            (
                Self::Torznab {
                    url,
                    api_key,
                    categories,
                },
                Self::Torznab { api_key: old, .. },
            ) => Self::Torznab {
                url,
                api_key: keep(api_key, old),
                categories,
            },
            (new, _) => new,
        }
    }

    fn validate(&self) -> Result<(), ProviderError> {
        match self {
            Self::Torznab { url, .. } => check_url(url),
            Self::Youtube { max_results } if *max_results == 0 || *max_results > 50 => {
                Err(ProviderError::Settings("max_results must be 1–50".into()))
            }
            Self::Youtube { .. } => Ok(()),
        }
    }
}

impl Secrets for DownloadClientSettings {
    fn masked(&self) -> Self {
        let Self::Qbittorrent {
            url,
            username,
            password,
            category,
            save_path,
        } = self;
        Self::Qbittorrent {
            url: url.clone(),
            username: username.clone(),
            password: mask(password),
            category: category.clone(),
            save_path: save_path.clone(),
        }
    }

    fn merge_secrets(self, stored: &Self) -> Self {
        let Self::Qbittorrent {
            url,
            username,
            password,
            category,
            save_path,
        } = self;
        let Self::Qbittorrent { password: old, .. } = stored;
        Self::Qbittorrent {
            url,
            username,
            password: keep(password, old),
            category,
            save_path,
        }
    }

    fn validate(&self) -> Result<(), ProviderError> {
        let Self::Qbittorrent { url, category, .. } = self;
        check_url(url)?;
        if category.trim().is_empty() {
            return Err(ProviderError::Settings("category must not be empty".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked_and_preserved() {
        let stored = IndexerSettings::Torznab {
            url: "http://p".into(),
            api_key: "k3y".into(),
            categories: vec![3000],
        };
        let masked = stored.masked();
        assert_eq!(
            serde_json::to_value(&masked).unwrap()["api_key"],
            SECRET_MASK
        );
        assert_eq!(masked.clone().merge_secrets(&stored), stored);
        let IndexerSettings::Torznab { api_key, .. } = IndexerSettings::Torznab {
            url: "http://p".into(),
            api_key: "new".into(),
            categories: vec![],
        }
        .merge_secrets(&stored) else {
            unreachable!()
        };
        assert_eq!(api_key, "new");
    }

    #[test]
    fn parses_tagged_json_and_validates() {
        let s: DownloadClientSettings =
            serde_json::from_str(r#"{"implementation":"qbittorrent","url":"http://qb:8080"}"#)
                .unwrap();
        assert!(s.validate().is_ok());
        let DownloadClientSettings::Qbittorrent { category, .. } = &s;
        assert_eq!(category, "fanfarr");
        let bad: IndexerSettings =
            serde_json::from_str(r#"{"implementation":"torznab","url":"prowlarr"}"#).unwrap();
        assert!(bad.validate().is_err());
        assert!(
            serde_json::from_str::<IndexerSettings>(
                r#"{"implementation":"torznab","url":"http://x","bogus":1}"#
            )
            .is_err()
        );
    }
}
