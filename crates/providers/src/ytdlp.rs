//! Managed `yt-dlp` subprocess: YouTube search and audio download (ADR 0004).
//!
//! Pause is cancellation (the child is killed); resume runs the same command again and
//! `--continue` picks up the `.part` file.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::{ProviderError, ReleaseCandidate, SearchQuery, SourceKind};

const PROGRESS_PREFIX: &str = "fanfarr-progress ";

/// Cheap to clone; clones share the binary path, which [`YtDlp::set_binary`] swaps after a
/// self-update.
#[derive(Debug, Clone)]
pub struct YtDlp {
    binary: std::sync::Arc<std::sync::RwLock<PathBuf>>,
}

#[derive(Debug, Deserialize)]
struct SearchResult {
    #[serde(default)]
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct Entry {
    id: String,
    title: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    uploader: Option<String>,
}

impl YtDlp {
    pub fn new(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: std::sync::Arc::new(std::sync::RwLock::new(binary.into())),
        }
    }

    pub fn binary(&self) -> PathBuf {
        self.binary
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_binary(&self, binary: PathBuf) {
        *self
            .binary
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = binary;
    }

    fn command(&self) -> Command {
        let mut command = Command::new(self.binary());
        command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// `yt-dlp --version`.
    ///
    /// # Errors
    ///
    /// Binary missing or failing.
    pub async fn version(&self) -> Result<String, ProviderError> {
        let output = self.command().arg("--version").output().await?;
        if !output.status.success() {
            return Err(ProviderError::YtDlp(last_line(&output.stderr)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Search YouTube for one track.
    ///
    /// # Errors
    ///
    /// yt-dlp failed or printed something other than the expected JSON.
    pub async fn search(
        &self,
        query: &SearchQuery,
        max_results: u32,
    ) -> Result<Vec<ReleaseCandidate>, ProviderError> {
        let term = format!("ytsearch{max_results}:{} - {}", query.artist, query.title);
        let output = self
            .command()
            .args([
                "--flat-playlist",
                "--dump-single-json",
                "--no-warnings",
                "--ignore-config",
            ])
            .arg(term)
            .output()
            .await?;
        if !output.status.success() {
            return Err(ProviderError::YtDlp(last_line(&output.stderr)));
        }
        let result: SearchResult = serde_json::from_slice(&output.stdout)
            .map_err(|e| ProviderError::YtDlp(format!("unexpected search output: {e}")))?;
        Ok(result
            .entries
            .into_iter()
            .map(|entry| ReleaseCandidate {
                source: SourceKind::Youtube,
                url: entry
                    .url
                    .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={}", entry.id)),
                title: entry.title,
                info_hash: None,
                size_bytes: None,
                seeders: None,
                // Durations are whole or fractional seconds; negative or absurd values are dropped.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                duration_ms: entry
                    .duration
                    .filter(|d| d.is_finite() && *d >= 0.0 && *d < 86_400.0)
                    .map(|d| (d * 1000.0) as u64),
                channel: entry.channel.or(entry.uploader),
            })
            .collect())
    }

    /// Download the best audio stream of `url` into `dir`, without re-encoding.
    /// Returns the final file path. `on_progress` receives whole percents.
    ///
    /// # Errors
    ///
    /// [`ProviderError::Cancelled`] when `cancel` fires (the partial file is kept),
    /// otherwise yt-dlp's last error line.
    pub async fn download(
        &self,
        url: &str,
        dir: &Path,
        cancel: &CancellationToken,
        mut on_progress: impl FnMut(u8) + Send,
    ) -> Result<PathBuf, ProviderError> {
        tokio::fs::create_dir_all(dir).await?;
        let template = dir.join("%(id)s.%(ext)s");
        let mut child = self
            .command()
            .args([
                "--ignore-config",
                "--no-playlist",
                "--continue",
                "--no-overwrites",
                "--newline",
                "--no-colors",
                "--progress",
                "-f",
                "bestaudio/best",
                "-x",
                "--progress-template",
                "download:fanfarr-progress %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s",
                "--print",
                "after_move:filepath",
                "-o",
            ])
            .arg(template)
            .arg("--")
            .arg(url)
            .spawn()?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::YtDlp("no stdout".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ProviderError::YtDlp("no stderr".into()))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Line>();
        tokio::spawn(forward(stdout, tx.clone(), false));
        tokio::spawn(forward(stderr, tx, true));

        let mut last_percent = None;
        let mut path = None;
        let mut error = String::new();
        let status = loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    child.kill().await.ok();
                    return Err(ProviderError::Cancelled);
                }
                line = rx.recv() => match line {
                    Some(Line { text, stderr }) => {
                        if let Some(percent) = parse_progress(&text) {
                            if last_percent != Some(percent) {
                                last_percent = Some(percent);
                                on_progress(percent);
                            }
                        } else if stderr {
                            if text.contains("ERROR") || error.is_empty() {
                                error = text;
                            }
                        } else if !text.trim().is_empty() {
                            path = Some(PathBuf::from(text.trim()));
                        }
                    }
                    None => break child.wait().await?,
                },
            }
        };
        if !status.success() {
            return Err(ProviderError::YtDlp(if error.is_empty() {
                format!("exited with {status}")
            } else {
                error
            }));
        }
        let path =
            path.ok_or_else(|| ProviderError::YtDlp("did not report the output file".into()))?;
        if !tokio::fs::try_exists(&path).await? {
            return Err(ProviderError::YtDlp(format!(
                "output file {} is missing",
                path.display()
            )));
        }
        on_progress(100);
        Ok(path)
    }
}

struct Line {
    text: String,
    stderr: bool,
}

async fn forward(
    stream: impl AsyncRead + Unpin,
    tx: tokio::sync::mpsc::UnboundedSender<Line>,
    stderr: bool,
) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(text)) = lines.next_line().await {
        if tx.send(Line { text, stderr }).is_err() {
            break;
        }
    }
}

fn parse_progress(line: &str) -> Option<u8> {
    let rest = line.trim().strip_prefix(PROGRESS_PREFIX.trim_end())?.trim();
    let mut parts = rest.split_whitespace();
    let done: f64 = parts.next()?.parse().ok()?;
    let total: f64 = parts.next()?.parse().ok()?;
    if total <= 0.0 {
        return None;
    }
    // Clamped to 0–99 first; 100 is only reported once the file is in place.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = ((done / total) * 100.0).clamp(0.0, 99.0) as u8;
    Some(percent)
}

fn last_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("failed")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_lines() {
        assert_eq!(parse_progress("fanfarr-progress 512 1024"), Some(50));
        assert_eq!(parse_progress("fanfarr-progress 1024 1024"), Some(99));
        assert_eq!(parse_progress("fanfarr-progress 10 NA"), None);
        assert_eq!(parse_progress("[download] 50%"), None);
    }
}
