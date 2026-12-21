//! Notifications after imports (ADR 0016): media-server rescans and a generic webhook.

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::ProviderError;
use crate::settings::{Secrets, check_url, keep, mask};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "implementation", rename_all = "snake_case", deny_unknown_fields)]
pub enum NotifierSettings {
    /// POSTs a JSON event to any URL.
    Webhook { url: String },
    /// Triggers a library refresh.
    Jellyfin { url: String, api_key: String },
    /// Refreshes all library sections.
    Plex { url: String, token: String },
    /// Starts a scan through the Subsonic API.
    Navidrome {
        url: String,
        username: String,
        password: String,
    },
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// `imported`, `download_failed` or `test`.
    pub event: String,
    pub message: String,
    pub request_id: Option<i64>,
}

const SERVICE: &str = "notifier";

impl NotifierSettings {
    /// Deliver one notification.
    ///
    /// # Errors
    ///
    /// Network failure or a non-success response.
    pub async fn send(
        &self,
        http: &reqwest::Client,
        n: &Notification,
    ) -> Result<(), ProviderError> {
        let response = match self {
            Self::Webhook { url } => http.post(url).json(n).send().await?,
            Self::Jellyfin { url, api_key } => {
                http.post(format!("{}/Library/Refresh", url.trim_end_matches('/')))
                    .header("Authorization", format!("MediaBrowser Token=\"{api_key}\""))
                    .send()
                    .await?
            }
            Self::Plex { url, token } => {
                http.get(format!(
                    "{}/library/sections/all/refresh",
                    url.trim_end_matches('/')
                ))
                .header("X-Plex-Token", token)
                .send()
                .await?
            }
            Self::Navidrome {
                url,
                username,
                password,
            } => {
                let salt = hex::encode(salt());
                let token = hex::encode(Md5::digest(format!("{password}{salt}").as_bytes()));
                let response = http
                    .get(format!("{}/rest/startScan", url.trim_end_matches('/')))
                    .query(&[
                        ("u", username.as_str()),
                        ("t", &token),
                        ("s", &salt),
                        ("v", "1.16.1"),
                        ("c", "fanfarr"),
                        ("f", "json"),
                    ])
                    .send()
                    .await?;
                let status = response.status();
                if !status.is_success() {
                    return Err(ProviderError::Status {
                        service: SERVICE,
                        status: status.as_u16(),
                    });
                }
                let body: serde_json::Value =
                    response.json().await.map_err(|e| ProviderError::Invalid {
                        service: SERVICE,
                        detail: e.to_string(),
                    })?;
                let reply = &body["subsonic-response"];
                if reply["status"] != "ok" {
                    let message = reply["error"]["message"]
                        .as_str()
                        .unwrap_or("Subsonic error")
                        .to_owned();
                    return Err(ProviderError::Invalid {
                        service: SERVICE,
                        detail: message,
                    });
                }
                return Ok(());
            }
        };
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(ProviderError::Unauthorized { service: SERVICE });
        }
        if !status.is_success() {
            return Err(ProviderError::Status {
                service: SERVICE,
                status: status.as_u16(),
            });
        }
        Ok(())
    }
}

fn salt() -> [u8; 6] {
    // Unpredictability is not needed (the token travels with the salt); uniqueness is.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let bytes = nanos.to_le_bytes();
    [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]]
}

impl Secrets for NotifierSettings {
    fn masked(&self) -> Self {
        match self {
            Self::Webhook { .. } => self.clone(),
            Self::Jellyfin { url, api_key } => Self::Jellyfin {
                url: url.clone(),
                api_key: mask(api_key),
            },
            Self::Plex { url, token } => Self::Plex {
                url: url.clone(),
                token: mask(token),
            },
            Self::Navidrome {
                url,
                username,
                password,
            } => Self::Navidrome {
                url: url.clone(),
                username: username.clone(),
                password: mask(password),
            },
        }
    }

    fn merge_secrets(self, stored: &Self) -> Self {
        match (self, stored) {
            (Self::Jellyfin { url, api_key }, Self::Jellyfin { api_key: old, .. }) => {
                Self::Jellyfin {
                    url,
                    api_key: keep(api_key, old),
                }
            }
            (Self::Plex { url, token }, Self::Plex { token: old, .. }) => Self::Plex {
                url,
                token: keep(token, old),
            },
            (
                Self::Navidrome {
                    url,
                    username,
                    password,
                },
                Self::Navidrome { password: old, .. },
            ) => Self::Navidrome {
                url,
                username,
                password: keep(password, old),
            },
            (new, _) => new,
        }
    }

    fn validate(&self) -> Result<(), ProviderError> {
        match self {
            Self::Webhook { url }
            | Self::Jellyfin { url, .. }
            | Self::Plex { url, .. }
            | Self::Navidrome { url, .. } => check_url(url),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sends_to_every_kind_of_fake() {
        let base = fake_providers::spawn().await;
        let http = reqwest::Client::new();
        let n = Notification {
            event: "test".into(),
            message: "hello".into(),
            request_id: None,
        };
        for settings in [
            NotifierSettings::Webhook {
                url: format!("{base}/webhook"),
            },
            NotifierSettings::Jellyfin {
                url: format!("{base}/jellyfin"),
                api_key: "k".into(),
            },
            NotifierSettings::Plex {
                url: format!("{base}/plex"),
                token: "t".into(),
            },
            NotifierSettings::Navidrome {
                url: format!("{base}/navidrome"),
                username: "admin".into(),
                password: "pw".into(),
            },
        ] {
            settings
                .send(&http, &n)
                .await
                .unwrap_or_else(|e| panic!("{settings:?}: {e}"));
        }
        let calls: Vec<String> = reqwest::get(format!("{base}/_calls"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("POST /webhook") && c.contains("hello"))
        );

        let bad = NotifierSettings::Navidrome {
            url: format!("{base}/navidrome"),
            username: "admin".into(),
            password: "wrong".into(),
        };
        assert!(matches!(
            bad.send(&http, &n).await,
            Err(ProviderError::Invalid { .. })
        ));
        let plex = NotifierSettings::Plex {
            url: format!("{base}/plex"),
            token: "bad".into(),
        };
        assert!(matches!(
            plex.send(&http, &n).await,
            Err(ProviderError::Unauthorized { .. })
        ));
    }
}
