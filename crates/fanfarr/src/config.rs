//! Layered configuration: defaults → `<config_dir>/config.toml` → `FANFARR_*` environment.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

const ENV_PREFIX: &str = "FANFARR_";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LogFormat {
    /// JSON when stdout is not a terminal, human-readable otherwise.
    Auto,
    Json,
    Pretty,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Config {
    /// Address the HTTP server binds to.
    pub(crate) bind: SocketAddr,
    /// Directory for the database, cache, logs and updated binaries.
    #[allow(clippy::struct_field_names, reason = "maps to FANFARR_CONFIG_DIR")]
    pub(crate) config_dir: PathBuf,
    /// `sqlite://…` or `postgres://…`; defaults to SQLite inside `config_dir`.
    pub(crate) database_url: Option<String>,
    pub(crate) log_format: LogFormat,
    /// `tracing` filter directive, e.g. `info,fanfarr_db=debug`.
    pub(crate) log_level: String,
    /// MusicBrainz base URL; set to a self-hosted mirror to lift the 1 req/s limit.
    pub(crate) musicbrainz_url: Option<String>,
    /// Cover Art Archive base URL; defaults to the public service.
    pub(crate) coverart_url: Option<String>,
    /// Contact URL or e-mail sent in the MusicBrainz `User-Agent`.
    pub(crate) musicbrainz_contact: String,
    /// `required`, `disabled_for_local_addresses` or `external`.
    pub(crate) auth_mode: fanfarr_api::AuthMode,
    /// User header trusted in `external` mode.
    pub(crate) auth_header: String,
    /// Reverse proxies allowed to set `auth_header`.
    pub(crate) trusted_proxies: Vec<IpAddr>,
    /// `yt-dlp` executable; a self-updated copy in `<config_dir>/bin` wins when present.
    pub(crate) ytdlp_path: PathBuf,
    /// Where yt-dlp downloads go before import (same filesystem as the library for moves).
    pub(crate) download_dir: PathBuf,
    /// Release asset for yt-dlp self-updates; empty disables them.
    pub(crate) ytdlp_update_url: String,
    /// Chromaprint `fpcalc` executable.
    pub(crate) fpcalc_path: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0, 0, 0, 0], 8686)),
            config_dir: PathBuf::from("/config"),
            database_url: None,
            log_format: LogFormat::Auto,
            log_level: "info".to_owned(),
            musicbrainz_url: None,
            coverart_url: None,
            musicbrainz_contact: "https://github.com/clementta/fanfarr-backend".to_owned(),
            auth_mode: fanfarr_api::AuthMode::Required,
            auth_header: "Remote-User".to_owned(),
            trusted_proxies: Vec::new(),
            ytdlp_path: PathBuf::from("yt-dlp"),
            download_dir: PathBuf::from("/data/downloads"),
            ytdlp_update_url: default_ytdlp_update_url().to_owned(),
            fpcalc_path: PathBuf::from("fpcalc"),
        }
    }
}

/// The standalone yt-dlp build for this platform (Linux images only; elsewhere use your own).
const fn default_ytdlp_update_url() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux_aarch64"
    } else {
        ""
    }
}

impl Config {
    pub(crate) fn load() -> Result<Self, Box<figment::Error>> {
        // The config dir decides where config.toml lives, so resolve it from env first.
        let config_dir = Figment::from(Serialized::defaults(Self::default()))
            .merge(Env::prefixed(ENV_PREFIX).only(&["config_dir"]))
            .extract_inner::<PathBuf>("config_dir")
            .map_err(Box::new)?;

        Figment::from(Serialized::defaults(Self::default()))
            .merge(Toml::file(config_dir.join("config.toml")))
            .merge(Env::prefixed(ENV_PREFIX))
            .extract()
            .map_err(Box::new)
    }

    pub(crate) fn database_url(&self) -> String {
        self.database_url
            .clone()
            .unwrap_or_else(|| format!("sqlite://{}", self.config_dir.join("fanfarr.db").display()))
    }

    /// The yt-dlp binary to run: an updated copy under `config_dir/bin` if one exists.
    pub(crate) fn ytdlp(&self) -> PathBuf {
        let updated = self.config_dir.join("bin").join("yt-dlp");
        if updated.is_file() {
            updated
        } else {
            self.ytdlp_path.clone()
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::result_large_err,
    reason = "figment::Jail closures must return figment::Error"
)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_defaults() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("FANFARR_CONFIG_DIR", jail.directory().display().to_string());
            jail.set_env("FANFARR_BIND", "127.0.0.1:9999");
            jail.set_env("FANFARR_LOG_FORMAT", "json");
            let config = Config::load().map_err(|e| e.to_string())?;
            assert_eq!(config.bind, SocketAddr::from(([127, 0, 0, 1], 9999)));
            assert_eq!(config.log_format, LogFormat::Json);
            assert!(config.database_url().starts_with("sqlite://"));
            Ok(())
        });
    }

    #[test]
    fn file_is_read_from_config_dir_and_env_wins() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "config.toml",
                "log_level = \"debug\"\ndatabase_url = \"postgres://file\"\n",
            )?;
            jail.set_env("FANFARR_CONFIG_DIR", jail.directory().display().to_string());
            jail.set_env("FANFARR_DATABASE_URL", "postgres://env");
            let config = Config::load().map_err(|e| e.to_string())?;
            assert_eq!(config.log_level, "debug");
            assert_eq!(config.database_url(), "postgres://env");
            Ok(())
        });
    }
}
