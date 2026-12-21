//! Audio fingerprint fallback (ADR 0006): `fpcalc` (Chromaprint) + the AcoustID lookup API.
//! Only used for files the cost matcher could not place, since fingerprinting is CPU-heavy.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::LibraryError;

pub const PUBLIC_API: &str = "https://api.acoustid.org";

#[derive(Debug, Clone)]
pub struct AcoustId {
    http: reqwest::Client,
    base: String,
    api_key: String,
    fpcalc: PathBuf,
}

#[derive(Debug, Deserialize)]
struct Fingerprint {
    duration: f64,
    fingerprint: String,
}

#[derive(Debug, Deserialize)]
struct LookupResponse {
    status: String,
    #[serde(default)]
    results: Vec<LookupResult>,
    #[serde(default)]
    error: Option<LookupError>,
}

#[derive(Debug, Deserialize)]
struct LookupError {
    message: String,
}

#[derive(Debug, Deserialize)]
struct LookupResult {
    score: f64,
    #[serde(default)]
    recordings: Vec<Recording>,
}

#[derive(Debug, Deserialize)]
struct Recording {
    id: String,
}

/// A recording the fingerprint matched, with AcoustID's confidence (0–1).
#[derive(Debug, Clone, PartialEq)]
pub struct Identified {
    pub recording_mbid: String,
    pub score: f64,
}

impl AcoustId {
    pub fn new(
        http: reqwest::Client,
        base: Option<&str>,
        api_key: &str,
        fpcalc: impl Into<PathBuf>,
    ) -> Self {
        Self {
            http,
            base: base.unwrap_or(PUBLIC_API).trim_end_matches('/').to_owned(),
            api_key: api_key.to_owned(),
            fpcalc: fpcalc.into(),
        }
    }

    /// Recordings for a file, best first, those scoring below `min_score` dropped.
    ///
    /// # Errors
    ///
    /// `fpcalc` failing, or the API rejecting the request.
    pub async fn identify(
        &self,
        path: &Path,
        min_score: f64,
    ) -> Result<Vec<Identified>, LibraryError> {
        let output = tokio::process::Command::new(&self.fpcalc)
            .arg("-json")
            .arg(path)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| LibraryError::Fingerprint(format!("cannot run fpcalc: {e}")))?;
        if !output.status.success() {
            return Err(LibraryError::Fingerprint(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        let fp: Fingerprint = serde_json::from_slice(&output.stdout)
            .map_err(|e| LibraryError::Fingerprint(e.to_string()))?;
        // Durations are seconds; AcoustID wants whole seconds.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let duration = fp.duration.round().max(0.0) as u64;
        let response: LookupResponse = self
            .http
            .post(format!("{}/v2/lookup", self.base))
            .form(&[
                ("client", self.api_key.as_str()),
                ("meta", "recordingids"),
                ("duration", &duration.to_string()),
                ("fingerprint", &fp.fingerprint),
            ])
            .send()
            .await
            .map_err(|e| LibraryError::AcoustId(e.to_string()))?
            .json()
            .await
            .map_err(|e| LibraryError::AcoustId(e.to_string()))?;
        if response.status != "ok" {
            return Err(LibraryError::AcoustId(
                response
                    .error
                    .map_or_else(|| response.status.clone(), |e| e.message),
            ));
        }
        let mut out: Vec<Identified> = response
            .results
            .into_iter()
            .filter(|r| r.score >= min_score)
            .flat_map(|r| {
                r.recordings.into_iter().map(move |rec| Identified {
                    recording_mbid: rec.id,
                    score: r.score,
                })
            })
            .collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn identifies_with_fakes() {
        let base = fake_providers::spawn().await;
        let dir = tempfile::tempdir().unwrap();
        let fpcalc = fake_providers::fpcalc::install(dir.path()).unwrap();
        let file = dir.path().join("mystery.flac");
        std::fs::write(&file, fake_providers::flac(180_000)).unwrap();

        let client = AcoustId::new(
            reqwest::Client::new(),
            Some(&format!("{base}/acoustid")),
            "key",
            &fpcalc,
        );
        let found = client.identify(&file, 0.5).await.unwrap();
        assert_eq!(
            found[0].recording_mbid,
            fake_providers::ids::RECORDINGS[1],
            "180 s is Middle Eight"
        );

        let bad = AcoustId::new(
            reqwest::Client::new(),
            Some(&format!("{base}/acoustid")),
            "bad",
            &fpcalc,
        );
        assert!(
            matches!(bad.identify(&file, 0.5).await, Err(LibraryError::AcoustId(m)) if m.contains("invalid API key"))
        );
    }
}
