//! Resolve a request to a concrete edition and tracklist (ADR 0003).

use fanfarr_db::repo_catalog::{ReleaseRow, TrackRow};
use fanfarr_db::{repo_catalog, repo_history, repo_requests};
use fanfarr_domain::{EditionPreferences, ReleaseSummary, pick_edition};
use fanfarr_metadata::{Release, credit_name};
use serde_json::json;

use crate::requests::{ResolveEdition, refresh_status};
use crate::{Context, Event, JobError, kinds};

fn summary(release: &Release) -> ReleaseSummary {
    ReleaseSummary {
        mbid: release.id.clone(),
        status: release.status.clone(),
        country: release.country.clone(),
        date: release.date.clone(),
        formats: release.formats(),
        track_count: release.track_count(),
    }
}

pub(crate) fn to_rows(release: &Release, release_group_mbid: &str) -> (ReleaseRow, Vec<TrackRow>) {
    let row = ReleaseRow {
        mbid: release.id.clone(),
        release_group_mbid: release_group_mbid.to_owned(),
        title: release.title.clone(),
        artist_credit: credit_name(&release.artist_credit),
        album_artist_mbid: release.artist_credit.first().map(|c| c.artist.id.clone()),
        status: release.status.clone(),
        country: release.country.clone(),
        date: release.date.clone(),
        formats: release.formats().join(", "),
        track_count: i64::from(release.track_count()),
        disc_count: i64::try_from(release.media.len()).unwrap_or(i64::MAX),
        primary_type: release
            .release_group
            .as_ref()
            .and_then(|g| g.primary_type.clone()),
    };
    let tracks = release
        .media
        .iter()
        .flat_map(|medium| {
            medium.tracks.iter().map(move |track| TrackRow {
                mbid: track.id.clone(),
                release_mbid: release.id.clone(),
                recording_mbid: track.recording.id.clone(),
                disc: i64::from(medium.position),
                position: i64::from(track.position),
                title: track.title.clone(),
                artist_credit: credit_name(&track.artist_credit),
                length_ms: track
                    .length
                    .or(track.recording.length)
                    .and_then(|ms| i64::try_from(ms).ok()),
            })
        })
        .collect();
    (row, tracks)
}

async fn pick(ctx: &Context, release_group_mbid: &str) -> Result<String, JobError> {
    let releases = ctx
        .musicbrainz
        .release_group_releases(release_group_mbid)
        .await?;
    let summaries: Vec<ReleaseSummary> = releases.iter().map(summary).collect();
    pick_edition(&summaries, &EditionPreferences::default())
        .map(|r| r.mbid.clone())
        .ok_or_else(|| JobError::Fatal("release group has no releases".into()))
}

pub(crate) async fn run(ctx: &Context, job: ResolveEdition) -> Result<(), JobError> {
    let Some(request) = repo_requests::get(&ctx.db, job.request_id).await? else {
        return Ok(()); // deleted meanwhile
    };

    let outcome = resolve(ctx, &request, job.release_mbid.as_deref()).await;
    match outcome {
        Ok(()) => Ok(()),
        Err(JobError::Fatal(message)) => {
            repo_requests::set_status(&ctx.db, request.id, "failed", Some(&message)).await?;
            repo_history::record(
                &ctx.db,
                Some(request.id),
                "resolve_failed",
                &message,
                &json!({}),
            )
            .await?;
            ctx.events.publish(Event::RequestUpdated {
                request_id: request.id,
                status: "failed".into(),
            });
            Ok(())
        }
        Err(retry) => Err(retry),
    }
}

async fn resolve(
    ctx: &Context,
    request: &repo_requests::RequestRow,
    forced_release: Option<&str>,
) -> Result<(), JobError> {
    let locked = forced_release.is_some();
    let (release, release_group_mbid, wanted_recording) = match request.kind.as_str() {
        "album" => {
            let group = request
                .release_group_mbid
                .clone()
                .ok_or_else(|| JobError::Fatal("album request without release group".into()))?;
            let release_mbid = match forced_release {
                Some(mbid) => mbid.to_owned(),
                None => pick(ctx, &group).await?,
            };
            (ctx.musicbrainz.release(&release_mbid).await?, group, None)
        }
        "track" => {
            let recording_mbid = request
                .recording_mbid
                .clone()
                .ok_or_else(|| JobError::Fatal("track request without recording".into()))?;
            let recording = ctx.musicbrainz.recording(&recording_mbid).await?;
            let group = recording
                .releases
                .iter()
                .filter_map(|r| r.release_group.as_ref())
                .find(|g| g.primary_type.as_deref() == Some("Album"))
                .or_else(|| {
                    recording
                        .releases
                        .iter()
                        .find_map(|r| r.release_group.as_ref())
                })
                .map(|g| g.id.clone())
                .ok_or_else(|| JobError::Fatal("recording is not on any release".into()))?;
            let mut release = match forced_release {
                Some(mbid) => ctx.musicbrainz.release(mbid).await?,
                None => ctx.musicbrainz.release(&pick(ctx, &group).await?).await?,
            };
            let contains = |r: &Release| {
                r.media
                    .iter()
                    .flat_map(|m| &m.tracks)
                    .any(|t| t.recording.id == recording_mbid)
            };
            if !contains(&release) {
                // The preferred edition lacks this recording: use one the recording is on.
                let fallback = recording
                    .releases
                    .iter()
                    .find(|r| r.release_group.as_ref().is_some_and(|g| g.id == group))
                    .or_else(|| recording.releases.first())
                    .ok_or_else(|| JobError::Fatal("recording is not on any release".into()))?;
                release = ctx.musicbrainz.release(&fallback.id).await?;
            }
            (release, group, Some(recording_mbid))
        }
        other => return Err(JobError::Fatal(format!("unknown request kind {other:?}"))),
    };

    let (release_row, track_rows) = to_rows(&release, &release_group_mbid);
    let wanted: Vec<String> = track_rows
        .iter()
        .filter(|t| {
            wanted_recording
                .as_ref()
                .is_none_or(|r| *r == t.recording_mbid)
        })
        .map(|t| t.mbid.clone())
        .collect();
    if wanted.is_empty() {
        return Err(JobError::Fatal("edition has no matching tracks".into()));
    }

    let mut tx = ctx.db.begin().await?;
    repo_catalog::upsert_release(&mut tx.conn(), &release_row, &track_rows).await?;
    repo_requests::set_edition(
        &mut tx.conn(),
        request.id,
        &release_group_mbid,
        &release.id,
        locked,
        &wanted,
    )
    .await?;
    tx.commit().await?;

    repo_history::record(
        &ctx.db,
        Some(request.id),
        "edition_resolved",
        &format!(
            "Edition {} ({}, {} tracks wanted)",
            release.title,
            release_row.formats,
            wanted.len()
        ),
        &json!({ "release_mbid": release.id, "locked": locked }),
    )
    .await?;
    refresh_status(ctx, request.id).await?;
    ctx.queue
        .push(kinds::SEARCH, &json!({ "request_id": request.id }))
        .await?;
    Ok(())
}
