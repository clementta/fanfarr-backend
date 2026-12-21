//! Search → score → grab (ADR 0005): torrents first for albums, then YouTube per missing track.

use fanfarr_db::repo_acquisition::{self, CandidateRow, NewCandidate, NewDownload};
use fanfarr_db::repo_catalog::{self, ReleaseRow};
use fanfarr_db::{now_ms, repo_history, repo_requests};
use fanfarr_domain::scoring::{self, Candidate, Evaluation, QualityProfile, Source, Target};
use fanfarr_providers::{ProviderError, ReleaseCandidate, SearchQuery, SourceKind};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::clients::{self, Indexer};
use crate::{Context, Event, JobError, kinds, requests};

pub const QUALITY_PROFILE_KEY: &str = "quality_profile";

/// Payload of a `search` job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    pub request_id: i64,
}

/// Payload of `poll_downloads` (none).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Poll {}

/// The stored quality profile, or the default.
///
/// # Errors
///
/// Database failure.
pub async fn quality_profile(ctx: &Context) -> Result<QualityProfile, fanfarr_db::DbError> {
    Ok(ctx
        .db
        .settings()
        .get(QUALITY_PROFILE_KEY)
        .await?
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

impl From<ProviderError> for JobError {
    fn from(error: ProviderError) -> Self {
        if error.is_transient() {
            Self::Retry(error.to_string())
        } else {
            Self::Fatal(error.to_string())
        }
    }
}

const fn to_source(kind: SourceKind) -> Source {
    match kind {
        SourceKind::Torrent => Source::Torrent,
        SourceKind::Youtube => Source::Youtube,
    }
}

const fn source_name(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Torrent => "torrent",
        SourceKind::Youtube => "youtube",
    }
}

/// Blocklist key: the info hash when known, else the URL.
fn block_key(c: &ReleaseCandidate) -> String {
    c.info_hash.clone().unwrap_or_else(|| c.url.clone())
}

fn year(release: &ReleaseRow) -> Option<String> {
    release
        .date
        .as_deref()
        .and_then(|d| d.get(..4))
        .map(str::to_owned)
}

#[allow(clippy::cast_possible_wrap)]
fn to_i64(v: u64) -> i64 {
    v.min(i64::MAX as u64) as i64
}

#[allow(clippy::cast_sign_loss)]
fn to_u64(v: i64) -> u64 {
    v.max(0) as u64
}

fn evaluate_all(
    results: Vec<(Option<i64>, ReleaseCandidate)>,
    target: &Target,
    profile: &QualityProfile,
    blocked: &std::collections::HashSet<String>,
    request_id: i64,
    track_mbid: Option<&str>,
) -> Vec<(NewCandidate, Evaluation)> {
    let mut out: Vec<(NewCandidate, Evaluation)> = results
        .into_iter()
        .map(|(provider_id, c)| {
            let evaluation = scoring::evaluate(
                &Candidate {
                    source: to_source(c.source),
                    title: c.title.clone(),
                    size_bytes: c.size_bytes,
                    seeders: c.seeders,
                    duration_ms: c.duration_ms,
                    channel: c.channel.clone(),
                },
                target,
                profile,
                blocked.contains(&block_key(&c)),
            );
            let row = NewCandidate {
                request_id,
                provider_id,
                source: source_name(c.source).into(),
                track_mbid: track_mbid.map(str::to_owned),
                title: c.title,
                url: c.url,
                info_hash: c.info_hash,
                size_bytes: c.size_bytes.map(to_i64),
                seeders: c.seeders.map(i64::from),
                duration_ms: c.duration_ms.map(to_i64),
                channel: c.channel,
                format: Some(evaluation.format.as_str().into()),
                score: i64::from(evaluation.score),
                rejections: serde_json::to_string(&evaluation.rejections)
                    .unwrap_or_else(|_| "[]".into()),
            };
            (row, evaluation)
        })
        .collect();
    // Accepted first, then by score, so the stored order is the review order.
    out.sort_by_key(|(_, e)| (std::cmp::Reverse(e.accepted()), std::cmp::Reverse(e.score)));
    out
}

/// Store candidates and return the id of the best one that clears the auto-grab threshold.
async fn store(
    ctx: &Context,
    request_id: i64,
    track_mbid: Option<&str>,
    evaluated: &[(NewCandidate, Evaluation)],
    threshold: u32,
) -> Result<Option<i64>, JobError> {
    let rows: Vec<NewCandidate> = evaluated.iter().map(|(c, _)| c.clone()).collect();
    let ids = repo_acquisition::replace_candidates(&ctx.db, request_id, track_mbid, &rows).await?;
    Ok(evaluated
        .iter()
        .zip(&ids)
        .find(|((_, e), _)| e.accepted() && e.score >= threshold)
        .map(|(_, id)| *id))
}

/// Run a search job.
pub(crate) async fn search(ctx: &Context, Search { request_id }: Search) -> Result<(), JobError> {
    let Some(request) = repo_requests::get(&ctx.db, request_id).await? else {
        return Ok(());
    };
    let Some(release_mbid) = request.release_mbid.as_deref() else {
        return Ok(());
    };
    let Some(release) = repo_catalog::get_release(&ctx.db, release_mbid).await? else {
        return Ok(());
    };
    let tracks = repo_requests::tracks(&ctx.db, request_id).await?;
    let wanted: Vec<_> = tracks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "wanted" | "needs_review" | "failed"))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    repo_requests::set_status(&ctx.db, request_id, "searching", None).await?;
    ctx.events.publish(Event::RequestUpdated {
        request_id,
        status: "searching".into(),
    });

    let profile = quality_profile(ctx).await?;
    let indexers = repo_acquisition::providers(&ctx.db, Some("indexer"), true).await?;
    let mut torznab = Vec::new();
    let mut youtube = None;
    for row in &indexers {
        match clients::indexer(&ctx.acquisition, row) {
            Ok(Indexer::Torznab(client)) => torznab.push((row.id, row.name.clone(), client)),
            Ok(Indexer::Youtube { max_results }) => {
                youtube = youtube.or(Some((row.id, max_results)));
            }
            Err(e) => {
                tracing::warn!(provider = row.name, error = %e, "skipping misconfigured indexer");
            }
        }
    }
    // Torrents are only useful with a client to send them to.
    let has_client = !repo_acquisition::providers(&ctx.db, Some("download_client"), true)
        .await?
        .is_empty();
    if !has_client && !torznab.is_empty() {
        tracing::info!(request_id, "no download client: skipping torrent indexers");
        torznab.clear();
    }
    if torznab.is_empty() && (youtube.is_none() || !profile.allow_youtube) {
        let message = if has_client || indexers.is_empty() {
            "no indexer configured: add one in Settings"
        } else {
            "no download client configured: add qBittorrent in Settings"
        };
        repo_requests::set_tracks_status(&ctx.db, request_id, None, "wanted", None, Some(message))
            .await?;
        requests::refresh_status(ctx, request_id).await?;
        return Ok(());
    }

    let mut outcome = Outcome::default();
    let wanted_mbids: Vec<String> = wanted.iter().map(|t| t.track_mbid.clone()).collect();
    if !torznab.is_empty()
        && search_torrents(
            ctx,
            &request,
            &release,
            &torznab,
            &profile,
            &wanted_mbids,
            &mut outcome,
        )
        .await?
    {
        return Ok(());
    }
    if let (Some(youtube), true) = (youtube, profile.allow_youtube) {
        search_youtube(ctx, request_id, youtube, &wanted, &profile, &mut outcome).await?;
    }
    finish_search(ctx, request_id, outcome).await
}

/// Mark tracks nothing was grabbed for: needs review when there were candidates, else wanted.
async fn finish_search(ctx: &Context, request_id: i64, outcome: Outcome) -> Result<(), JobError> {
    let Outcome {
        errors,
        any_candidates,
        mut reviewed,
    } = outcome;
    // 3. Nothing grabbed automatically for the remaining tracks.
    let still_wanted: Vec<String> = repo_requests::tracks(&ctx.db, request_id)
        .await?
        .into_iter()
        .filter(|t| matches!(t.status.as_str(), "wanted" | "failed"))
        .map(|t| t.track_mbid)
        .collect();
    if !still_wanted.is_empty() {
        if errors.iter().any(|(transient, _)| *transient) && !any_candidates {
            let detail = errors
                .iter()
                .map(|(_, m)| m.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            requests::refresh_status(ctx, request_id).await?;
            return Err(JobError::Retry(detail));
        }
        let (status, message) = if any_candidates {
            (
                "needs_review",
                "no candidate cleared the auto-grab threshold; pick one manually".to_owned(),
            )
        } else if errors.is_empty() {
            (
                "wanted",
                "no results from any indexer; will search again later".to_owned(),
            )
        } else {
            (
                "wanted",
                errors
                    .iter()
                    .map(|(_, m)| m.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        };
        repo_requests::set_tracks_status(
            &ctx.db,
            request_id,
            Some(&still_wanted),
            status,
            None,
            Some(&message),
        )
        .await?;
        reviewed += still_wanted.len();
    }
    if reviewed > 0 {
        repo_history::record(
            &ctx.db,
            Some(request_id),
            "search",
            &format!("{reviewed} track(s) need attention after search"),
            &json!({}),
        )
        .await?;
    }
    requests::refresh_status(ctx, request_id).await?;
    Ok(())
}

#[derive(Default)]
struct Outcome {
    /// (transient, message)
    errors: Vec<(bool, String)>,
    any_candidates: bool,
    reviewed: usize,
}

/// Album-level torrent search. Returns true when a release was grabbed.
async fn search_torrents(
    ctx: &Context,
    request: &repo_requests::RequestRow,
    release: &ReleaseRow,
    torznab: &[(i64, String, fanfarr_providers::torznab::Torznab)],
    profile: &QualityProfile,
    wanted: &[String],
    outcome: &mut Outcome,
) -> Result<bool, JobError> {
    let request_id = request.id;
    let album_ms: i64 = repo_catalog::release_tracks(&ctx.db, &release.mbid)
        .await?
        .iter()
        .filter_map(|t| t.length_ms)
        .sum();
    let query = SearchQuery {
        artist: release.artist_credit.clone(),
        title: release.title.clone(),
        year: year(release),
    };
    let mut results = Vec::new();
    for (provider_id, name, client) in torznab {
        match client.search(&query).await {
            Ok(found) => results.extend(found.into_iter().map(|c| (Some(*provider_id), c))),
            Err(e) => {
                tracing::warn!(indexer = name, error = %e, "indexer search failed");
                outcome
                    .errors
                    .push((e.is_transient(), format!("{name}: {e}")));
            }
        }
    }
    let target = Target {
        artist: release.artist_credit.clone(),
        title: release.title.clone(),
        year: year(release),
        duration_ms: (album_ms > 0).then(|| to_u64(album_ms)),
        track_count: u32::try_from(release.track_count).ok(),
    };
    let blocked = repo_acquisition::blocked_keys(&ctx.db, "torrent").await?;
    let evaluated = evaluate_all(results, &target, profile, &blocked, request_id, None);
    outcome.any_candidates |= !evaluated.is_empty();
    match store(
        ctx,
        request_id,
        None,
        &evaluated,
        profile.auto_grab_threshold,
    )
    .await?
    {
        Some(best) => {
            grab(ctx, best, wanted).await?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Per-track YouTube search for every wanted track.
async fn search_youtube(
    ctx: &Context,
    request_id: i64,
    (provider_id, max_results): (i64, u32),
    wanted: &[&repo_requests::RequestTrackRow],
    profile: &QualityProfile,
    outcome: &mut Outcome,
) -> Result<(), JobError> {
    let blocked = repo_acquisition::blocked_keys(&ctx.db, "youtube").await?;
    for track in wanted {
        let query = SearchQuery {
            artist: track.artist_credit.clone(),
            title: track.title.clone(),
            year: None,
        };
        let found = match ctx.acquisition.ytdlp.search(&query, max_results).await {
            Ok(found) => found,
            Err(e) => {
                outcome
                    .errors
                    .push((e.is_transient(), format!("YouTube: {e}")));
                continue;
            }
        };
        let target = Target {
            artist: track.artist_credit.clone(),
            title: track.title.clone(),
            year: None,
            duration_ms: track.length_ms.map(to_u64),
            track_count: None,
        };
        let results = found.into_iter().map(|c| (Some(provider_id), c)).collect();
        let evaluated = evaluate_all(
            results,
            &target,
            profile,
            &blocked,
            request_id,
            Some(&track.track_mbid),
        );
        outcome.any_candidates |= !evaluated.is_empty();
        let only = std::slice::from_ref(&track.track_mbid);
        if let Some(best) = store(
            ctx,
            request_id,
            Some(&track.track_mbid),
            &evaluated,
            profile.auto_grab_threshold,
        )
        .await?
        {
            grab(ctx, best, only).await?;
        } else if !evaluated.is_empty() {
            outcome.reviewed += 1;
            let message = review_reason(&evaluated, profile.auto_grab_threshold);
            repo_requests::set_tracks_status(
                &ctx.db,
                request_id,
                Some(only),
                "needs_review",
                None,
                Some(&message),
            )
            .await?;
        }
    }
    Ok(())
}

fn review_reason(evaluated: &[(NewCandidate, Evaluation)], threshold: u32) -> String {
    match evaluated.iter().find(|(_, e)| e.accepted()) {
        Some((_, e)) => format!(
            "best candidate scored {} (auto-grab at {threshold})",
            e.score
        ),
        None => evaluated
            .first()
            .and_then(|(_, e)| e.rejections.first())
            .map_or_else(
                || "all candidates rejected".into(),
                |r| format!("all candidates rejected, e.g. {}", r.describe()),
            ),
    }
}

/// Grab a stored candidate for the given tracks: hand torrents to qBittorrent, queue yt-dlp.
///
/// # Errors
///
/// No usable download client, or the client refused the torrent.
pub async fn grab(
    ctx: &Context,
    candidate_id: i64,
    track_mbids: &[String],
) -> Result<i64, JobError> {
    let candidate = repo_acquisition::candidate(&ctx.db, candidate_id)
        .await?
        .ok_or_else(|| JobError::Fatal(format!("candidate {candidate_id} not found")))?;
    let request_id = candidate.request_id;
    let download_id = if candidate.source == "torrent" {
        grab_torrent(ctx, &candidate).await?
    } else {
        {
            let id = repo_acquisition::insert_download(
                &ctx.db,
                &NewDownload {
                    request_id,
                    candidate_id: Some(candidate.id),
                    client: "ytdlp",
                    provider_id: candidate.provider_id,
                    track_mbid: candidate.track_mbid.as_deref(),
                    // The URL is kept on the download: candidates are replaced by later searches.
                    external_id: Some(&candidate.url),
                    title: &candidate.title,
                    size_bytes: None,
                },
            )
            .await?;
            ctx.queue
                .push(kinds::YTDLP_DOWNLOAD, &json!({ "download_id": id }))
                .await?;
            id
        }
    };
    repo_requests::set_tracks_status(
        &ctx.db,
        request_id,
        Some(track_mbids),
        "queued",
        Some(download_id),
        None,
    )
    .await?;
    repo_history::record(
        &ctx.db,
        Some(request_id),
        "grabbed",
        &format!("Grabbed \"{}\" ({}, score {})", candidate.title, candidate.source, candidate.score),
        &json!({ "candidate_id": candidate.id, "download_id": download_id, "tracks": track_mbids.len() }),
    )
    .await?;
    requests::refresh_status(ctx, request_id).await?;
    publish_download(ctx, download_id).await?;
    Ok(download_id)
}

async fn grab_torrent(ctx: &Context, candidate: &CandidateRow) -> Result<i64, JobError> {
    let client_row = repo_acquisition::providers(&ctx.db, Some("download_client"), true)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            JobError::Fatal("no download client configured: add qBittorrent in Settings".into())
        })?;
    let client = clients::qbittorrent(&ctx.acquisition, &client_row)?;
    let id = repo_acquisition::insert_download(
        &ctx.db,
        &NewDownload {
            request_id: candidate.request_id,
            candidate_id: Some(candidate.id),
            client: "qbittorrent",
            provider_id: Some(client_row.id),
            track_mbid: None,
            external_id: None,
            title: &candidate.title,
            size_bytes: candidate.size_bytes,
        },
    )
    .await?;
    // Unique even if SQLite reuses the id of a deleted download whose torrent is still in qB.
    let tag = format!("fanfarr-{id}-{:x}", now_ms());
    let added = add_or_adopt(&client, candidate, &tag).await;
    if let Err(e) = added {
        repo_acquisition::update_download(
            &ctx.db,
            id,
            &repo_acquisition::DownloadUpdate {
                status: Some("failed"),
                error: Some(Some(&e.to_string())),
                ..Default::default()
            },
        )
        .await?;
        return Err(e.into());
    }
    repo_acquisition::update_download(
        &ctx.db,
        id,
        &repo_acquisition::DownloadUpdate {
            status: Some("downloading"),
            external_id: Some(&tag),
            ..Default::default()
        },
    )
    .await?;
    ctx.queue
        .schedule(kinds::POLL_DOWNLOADS, &Poll::default(), now_ms())
        .await?;
    Ok(id)
}

/// Add the torrent, or adopt it when qBittorrent already has it (e.g. still seeding from a
/// deleted request): qBittorrent rejects duplicates, so tag the existing one by hash.
async fn add_or_adopt(
    client: &fanfarr_providers::qbittorrent::Qbittorrent,
    candidate: &CandidateRow,
    tag: &str,
) -> Result<(), fanfarr_providers::ProviderError> {
    let hash = candidate.info_hash.as_deref().map(str::to_ascii_lowercase);
    match client.add(&candidate.url, tag).await {
        Ok(()) => match &hash {
            Some(hash) => client.add_tag(hash, tag).await,
            None => Ok(()),
        },
        Err(e) => {
            let Some(hash) = hash else { return Err(e) };
            if client
                .torrents(None)
                .await?
                .iter()
                .any(|t| t.hash.eq_ignore_ascii_case(&hash))
            {
                tracing::info!(%hash, "torrent already in qBittorrent: adopting it");
                client.add_tag(&hash, tag).await
            } else {
                Err(e)
            }
        }
    }
}

pub(crate) async fn publish_download(
    ctx: &Context,
    download_id: i64,
) -> Result<(), fanfarr_db::DbError> {
    if let Some(d) = repo_acquisition::download(&ctx.db, download_id).await? {
        ctx.events.publish(Event::DownloadUpdated {
            download_id,
            request_id: d.request_id,
            status: d.status,
            progress: d.progress,
        });
    }
    Ok(())
}
