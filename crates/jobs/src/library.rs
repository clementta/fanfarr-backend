//! Import, library scan and rename (ADR 0006, 0019).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use fanfarr_db::repo_acquisition::{self, DownloadRow, DownloadUpdate};
use fanfarr_db::repo_catalog::{self, ReleaseRow, TrackRow};
use fanfarr_db::repo_library::{self, FileRow, NewFile, RootFolderRow};
use fanfarr_db::{DbError, repo_history, repo_requests};
use fanfarr_domain::matching::{self, FileFacts, TrackFacts};
use fanfarr_domain::naming::{self, DEFAULT_TEMPLATE, NamingData};
use fanfarr_library::acoustid::AcoustId;
use fanfarr_library::place::{self, Mode};
use fanfarr_library::tags::{self, AudioInfo, TrackTags};
use fanfarr_library::{LibraryError, audio_files};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::acquisition::{Search, publish_download};
use crate::downloads::DownloadJob;
use crate::{Context, Event, JobError, kinds, requests};

pub const NAMING_TEMPLATE_KEY: &str = "naming.template";
pub const RETAG_KEY: &str = "import.retag";
pub const ACOUSTID_KEY: &str = "acoustid.api_key";

/// Library settings stored in the `settings` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySettings {
    pub template: String,
    /// Rewrite tags from MusicBrainz on import. Torrent files are then copied, not
    /// hardlinked, so seeding data is never modified (ADR 0019).
    pub retag: bool,
    /// Empty disables the fingerprint fallback.
    pub acoustid_api_key: String,
}

/// # Errors
///
/// Database failure.
pub async fn settings(ctx: &Context) -> Result<LibrarySettings, DbError> {
    let s = ctx.db.settings();
    Ok(LibrarySettings {
        template: s
            .get(NAMING_TEMPLATE_KEY)
            .await?
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| DEFAULT_TEMPLATE.into()),
        retag: s
            .get(RETAG_KEY)
            .await?
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        acoustid_api_key: s
            .get(ACOUSTID_KEY)
            .await?
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
    })
}

/// # Errors
///
/// Database failure.
pub async fn save_settings(ctx: &Context, settings: &LibrarySettings) -> Result<(), DbError> {
    let s = ctx.db.settings();
    s.set(NAMING_TEMPLATE_KEY, &json!(settings.template))
        .await?;
    s.set(RETAG_KEY, &json!(settings.retag)).await?;
    s.set(ACOUSTID_KEY, &json!(settings.acoustid_api_key))
        .await?;
    Ok(())
}

impl From<LibraryError> for JobError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::Io(_) => Self::Retry(error.to_string()),
            _ => Self::Fatal(error.to_string()),
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, LibraryError> + Send + 'static,
) -> Result<T, JobError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| JobError::Retry(format!("task failed: {e}")))?
        .map_err(JobError::from)
}

fn year(release: &ReleaseRow) -> Option<&str> {
    release.date.as_deref().and_then(|d| d.get(..4))
}

#[allow(clippy::cast_sign_loss)]
fn track_facts(t: &TrackRow) -> TrackFacts {
    TrackFacts {
        mbid: t.mbid.clone(),
        recording_mbid: t.recording_mbid.clone(),
        disc: u32::try_from(t.disc).unwrap_or(1),
        position: u32::try_from(t.position).unwrap_or(0),
        title: t.title.clone(),
        length_ms: t.length_ms.map(|ms| ms.max(0) as u64),
    }
}

/// Library-relative path for a track.
fn target_path(
    template: &str,
    release: &ReleaseRow,
    track: &TrackRow,
    ext: &str,
) -> Result<String, JobError> {
    naming::render(
        template,
        &NamingData {
            album_artist: &release.artist_credit,
            artist: &track.artist_credit,
            album: &release.title,
            year: year(release),
            title: &track.title,
            track: u32::try_from(track.position).unwrap_or(0),
            disc: u32::try_from(track.disc).unwrap_or(1),
            disc_count: u32::try_from(release.disc_count).unwrap_or(1),
            release_type: release.primary_type.as_deref(),
            ext,
        },
    )
    .map_err(|e| JobError::Fatal(format!("naming template: {e}")))
}

fn track_tags(release: &ReleaseRow, track: &TrackRow) -> TrackTags {
    TrackTags {
        title: track.title.clone(),
        artist: track.artist_credit.clone(),
        album: release.title.clone(),
        album_artist: release.artist_credit.clone(),
        date: release.date.clone(),
        track: u32::try_from(track.position).unwrap_or(0),
        track_total: 0,
        disc: u32::try_from(track.disc).unwrap_or(1),
        disc_total: u32::try_from(release.disc_count).unwrap_or(1),
        recording_mbid: track.recording_mbid.clone(),
        track_mbid: track.mbid.clone(),
        release_mbid: release.mbid.clone(),
        release_group_mbid: release.release_group_mbid.clone(),
        album_artist_mbid: release.album_artist_mbid.clone(),
        release_type: release.primary_type.clone(),
        country: release.country.clone(),
    }
}

async fn fetch_cover(ctx: &Context, release_mbid: &str) -> Option<Vec<u8>> {
    let url = ctx.musicbrainz.release_cover_url(release_mbid, 500);
    let response = ctx.acquisition.http.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response
        .bytes()
        .await
        .ok()
        .map(|b| b.to_vec())
        .filter(|b| !b.is_empty())
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

async fn first_root(ctx: &Context) -> Result<Option<RootFolderRow>, DbError> {
    Ok(repo_library::root_folders(&ctx.db)
        .await?
        .into_iter()
        .next())
}

/// Import a completed download into the library.
pub(crate) async fn import(
    ctx: &Context,
    DownloadJob { download_id }: DownloadJob,
) -> Result<(), JobError> {
    let Some(d) = repo_acquisition::download(&ctx.db, download_id).await? else {
        return Ok(());
    };
    if d.status != "completed" && d.status != "importing" {
        return Ok(());
    }
    let Some(root) = first_root(ctx).await? else {
        let message = "no library root folder configured: add one in Settings";
        repo_acquisition::update_download(
            &ctx.db,
            d.id,
            &DownloadUpdate {
                error: Some(Some(message)),
                ..Default::default()
            },
        )
        .await?;
        mark_tracks(ctx, &d, "needs_review", Some(message)).await?;
        return Ok(());
    };
    repo_acquisition::update_download(
        &ctx.db,
        d.id,
        &DownloadUpdate {
            status: Some("importing"),
            ..Default::default()
        },
    )
    .await?;
    publish_download(ctx, d.id).await?;

    let (release, tracks, infos) = load_inputs(ctx, &d).await?;
    let release_mbid = release.mbid.clone();
    let mut matched = match_files(ctx, &infos, &tracks).await;
    let settings = settings(ctx).await?;
    let mode = match (d.client.as_str(), settings.retag) {
        ("ytdlp", _) => Mode::Move,
        (_, true) => Mode::Copy,
        (_, false) => Mode::Hardlink,
    };
    let cover = if settings.retag {
        fetch_cover(ctx, &release_mbid).await
    } else {
        None
    };

    matched.sort_by_key(|(_, t)| (t.disc, t.position));
    let (imported, problems) = import_matched(
        ctx,
        &d,
        &root,
        &release,
        &matched,
        mode,
        &settings,
        cover.as_deref(),
    )
    .await?;

    let matched_ids: HashSet<&str> = matched.iter().map(|(_, t)| t.mbid.as_str()).collect();
    let missing: Vec<String> = tracks
        .iter()
        .filter(|t| !matched_ids.contains(t.mbid.as_str()))
        .map(|t| t.mbid.clone())
        .collect();
    if !missing.is_empty() {
        repo_requests::set_tracks_status(
            &ctx.db,
            d.request_id,
            Some(&missing),
            "wanted",
            None,
            Some("no matching file in the download"),
        )
        .await?;
    }

    finish_import(ctx, &d, imported, &missing, &problems).await?;
    if d.client == "ytdlp" {
        tokio::fs::remove_dir_all(ctx.acquisition.youtube_dir(d.id))
            .await
            .ok();
    }
    Ok(())
}

type Inputs = (ReleaseRow, Vec<TrackRow>, Vec<(PathBuf, AudioInfo)>);

/// The edition, the tracks this download should provide, and the audio files it contains.
async fn load_inputs(ctx: &Context, d: &DownloadRow) -> Result<Inputs, JobError> {
    let request = repo_requests::get(&ctx.db, d.request_id)
        .await?
        .ok_or_else(|| JobError::Fatal("request was deleted".into()))?;
    let release_mbid = request
        .release_mbid
        .clone()
        .ok_or_else(|| JobError::Fatal("request has no edition".into()))?;
    let release = repo_catalog::get_release(&ctx.db, &release_mbid)
        .await?
        .ok_or_else(|| JobError::Fatal("edition missing".into()))?;
    let wanted: HashSet<String> = repo_requests::tracks(&ctx.db, d.request_id)
        .await?
        .into_iter()
        .filter(|t| t.download_id == Some(d.id) && t.status != "imported")
        .map(|t| t.track_mbid)
        .collect();
    let tracks: Vec<TrackRow> = repo_catalog::release_tracks(&ctx.db, &release_mbid)
        .await?
        .into_iter()
        .filter(|t| wanted.contains(&t.mbid))
        .collect();

    let source = PathBuf::from(d.output_path.clone().unwrap_or_default());
    let infos: Vec<(PathBuf, AudioInfo)> = blocking(move || {
        audio_files(&source)?
            .into_iter()
            .map(|p| tags::read(&p).map(|info| (p, info)))
            .filter_map(Result::ok)
            .map(Ok)
            .collect()
    })
    .await?;

    Ok((release, tracks, infos))
}

/// Place, tag and record each matched file; returns (imported count, problems).
#[allow(clippy::too_many_arguments)]
async fn import_matched(
    ctx: &Context,
    d: &DownloadRow,
    root: &RootFolderRow,
    release: &ReleaseRow,
    matched: &[(&Path, &TrackRow)],
    mode: Mode,
    settings: &LibrarySettings,
    cover: Option<&[u8]>,
) -> Result<(usize, Vec<String>), JobError> {
    let mut imported = 0;
    let mut problems = Vec::new();
    for (file, track) in matched {
        match import_one(ctx, root, release, track, file, mode, settings, cover).await {
            Ok(file_id) => {
                repo_requests::mark_track_imported(&ctx.db, d.request_id, &track.mbid, file_id)
                    .await?;
                imported += 1;
            }
            Err(e) => {
                let message = e.to_string();
                repo_requests::set_tracks_status(
                    &ctx.db,
                    d.request_id,
                    Some(std::slice::from_ref(&track.mbid)),
                    "needs_review",
                    None,
                    Some(&message),
                )
                .await?;
                problems.push(format!("{}: {message}", track.title));
            }
        }
    }

    Ok((imported, problems))
}

async fn finish_import(
    ctx: &Context,
    d: &DownloadRow,
    imported: usize,
    missing: &[String],
    problems: &[String],
) -> Result<(), JobError> {
    let (status, error) = if imported == 0 {
        ("failed", Some("no file could be imported".to_owned()))
    } else if problems.is_empty() {
        ("imported", None)
    } else {
        ("imported", Some(problems.join("; ")))
    };
    repo_acquisition::update_download(
        &ctx.db,
        d.id,
        &DownloadUpdate {
            status: Some(status),
            error: Some(error.as_deref()),
            ..Default::default()
        },
    )
    .await?;
    publish_download(ctx, d.id).await?;
    repo_history::record(
        &ctx.db,
        Some(d.request_id),
        "imported",
        &format!("Imported {imported} track(s) from \"{}\"", d.title),
        &json!({ "download_id": d.id, "missing": missing.len(), "problems": problems }),
    )
    .await?;
    if imported == 0
        && let Some(hash) = candidate_key(ctx, d).await?
    {
        repo_acquisition::block(
            &ctx.db,
            "torrent",
            &hash,
            &d.title,
            "no file could be imported",
        )
        .await?;
    }
    if !missing.is_empty() || imported == 0 {
        ctx.queue
            .push(
                kinds::SEARCH,
                &Search {
                    request_id: d.request_id,
                },
            )
            .await?;
    }
    ctx.events.publish(Event::LibraryUpdated);
    requests::refresh_status(ctx, d.request_id).await?;
    if imported > 0 {
        let message = format!("Imported {imported} track(s) from \"{}\"", d.title);
        crate::maintenance::push_notification(ctx, "imported", message, Some(d.request_id)).await?;
    }
    Ok(())
}

async fn candidate_key(ctx: &Context, d: &DownloadRow) -> Result<Option<String>, DbError> {
    if d.client != "qbittorrent" {
        return Ok(None);
    }
    let Some(id) = d.candidate_id else {
        return Ok(None);
    };
    Ok(repo_acquisition::candidate(&ctx.db, id)
        .await?
        .map(|c| c.info_hash.unwrap_or(c.url)))
}

async fn mark_tracks(
    ctx: &Context,
    d: &DownloadRow,
    status: &str,
    error: Option<&str>,
) -> Result<(), DbError> {
    let mbids: Vec<String> = repo_requests::tracks(&ctx.db, d.request_id)
        .await?
        .into_iter()
        .filter(|t| t.download_id == Some(d.id) && t.status != "imported")
        .map(|t| t.track_mbid)
        .collect();
    repo_requests::set_tracks_status(&ctx.db, d.request_id, Some(&mbids), status, None, error)
        .await?;
    requests::refresh_status(ctx, d.request_id).await?;
    Ok(())
}

/// Cost matching, then AcoustID for what is left (when configured).
async fn match_files<'a>(
    ctx: &Context,
    infos: &'a [(PathBuf, AudioInfo)],
    tracks: &'a [TrackRow],
) -> Vec<(&'a Path, &'a TrackRow)> {
    let facts: Vec<FileFacts> = infos.iter().map(|(_, i)| i.facts.clone()).collect();
    let track_facts: Vec<TrackFacts> = tracks.iter().map(track_facts).collect();
    let mut out: Vec<(&Path, &TrackRow)> = matching::assign(&facts, &track_facts)
        .into_iter()
        .map(|m| (infos[m.file].0.as_path(), &tracks[m.track]))
        .collect();

    let key = settings(ctx)
        .await
        .map(|s| s.acoustid_api_key)
        .unwrap_or_default();
    if key.is_empty() || out.len() == tracks.len() {
        return out;
    }
    let client = AcoustId::new(
        ctx.acquisition.http.clone(),
        ctx.acquisition.acoustid_url.as_deref(),
        &key,
        &ctx.acquisition.fpcalc,
    );
    let used_files: HashSet<&Path> = out.iter().map(|(f, _)| *f).collect();
    let mut used_tracks: HashSet<&str> = out.iter().map(|(_, t)| t.mbid.as_str()).collect();
    for (path, _) in infos
        .iter()
        .filter(|(p, _)| !used_files.contains(p.as_path()))
    {
        let found = match client.identify(path, 0.8).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "fingerprint lookup failed");
                continue;
            }
        };
        let hit = found.iter().find_map(|id| {
            tracks.iter().find(|t| {
                t.recording_mbid == id.recording_mbid && !used_tracks.contains(t.mbid.as_str())
            })
        });
        if let Some(track) = hit {
            used_tracks.insert(&track.mbid);
            out.push((path.as_path(), track));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
async fn import_one(
    ctx: &Context,
    root: &RootFolderRow,
    release: &ReleaseRow,
    track: &TrackRow,
    file: &Path,
    mode: Mode,
    settings: &LibrarySettings,
    cover: Option<&[u8]>,
) -> Result<i64, JobError> {
    if let Some(existing) = repo_library::file_by_track(&ctx.db, &track.mbid).await? {
        // Already in the library (e.g. imported from an earlier download): keep it.
        return Ok(existing.id);
    }
    let ext = file
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let relative = target_path(&settings.template, release, track, &ext)?;
    let dst = Path::new(&root.path).join(&relative);
    let src = file.to_path_buf();
    let tags = settings.retag.then(|| track_tags(release, track));
    let cover = cover.map(<[u8]>::to_vec);
    let target = dst.clone();
    let (size, mtime) = blocking(move || {
        place::place(&src, &target, mode)?;
        if let Some(tags) = &tags {
            if let Err(e) = tags::write(&target, tags, cover.as_deref()) {
                // Never leave a half-imported file behind.
                std::fs::remove_file(&target).ok();
                return Err(e);
            }
            if let (Some(cover), Some(dir)) = (&cover, target.parent()) {
                let path = dir.join("cover.jpg");
                if !path.exists() {
                    std::fs::write(path, cover).ok();
                }
            }
        }
        let meta = std::fs::metadata(&target)?;
        Ok((
            i64::try_from(meta.len()).unwrap_or(i64::MAX),
            mtime_ms(&meta),
        ))
    })
    .await?;
    let id = repo_library::insert_file(
        &ctx.db,
        &NewFile {
            root_id: root.id,
            path: &dst.to_string_lossy(),
            size_bytes: size,
            mtime_ms: mtime,
            track_mbid: Some(&track.mbid),
            format: &ext,
            duration_ms: track.length_ms,
        },
    )
    .await?;
    Ok(id)
}

// ------------------------------------------------------------------ scan

/// Payload of `library_scan`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scan {}

/// Index files under every root folder: new files are identified from their MusicBrainz tags
/// (fetching unknown releases), missing files are forgotten.
pub(crate) async fn scan(ctx: &Context, _: Scan) -> Result<(), JobError> {
    let mut added = 0;
    let mut removed = 0;
    for root in repo_library::root_folders(&ctx.db).await? {
        let known: HashMap<String, FileRow> = repo_library::files_in_root(&ctx.db, root.id)
            .await?
            .into_iter()
            .map(|f| (f.path.clone(), f))
            .collect();
        let dir = PathBuf::from(&root.path);
        let on_disk = blocking(move || {
            if dir.is_dir() {
                audio_files(&dir)
            } else {
                Ok(Vec::new())
            }
        })
        .await?;
        let present: HashSet<String> = on_disk
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        for (path, file) in &known {
            if !present.contains(path) {
                repo_library::delete_file(&ctx.db, file.id).await?;
                removed += 1;
            }
        }
        for path in on_disk {
            let key = path.to_string_lossy().into_owned();
            if known.contains_key(&key) {
                continue;
            }
            let p = path.clone();
            let Ok((info, meta)) =
                blocking(move || Ok((tags::read(&p)?, std::fs::metadata(&p)?))).await
            else {
                continue;
            };
            let track_mbid = identify_tagged(ctx, &info).await;
            repo_library::insert_file(
                &ctx.db,
                &NewFile {
                    root_id: root.id,
                    path: &key,
                    size_bytes: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                    mtime_ms: mtime_ms(&meta),
                    track_mbid: track_mbid.as_deref(),
                    format: &info.format,
                    duration_ms: i64::try_from(info.duration_ms).ok(),
                },
            )
            .await?;
            added += 1;
        }
    }
    repo_history::record(
        &ctx.db,
        None,
        "library_scan",
        &format!("Library scan: {added} new file(s), {removed} removed"),
        &json!({}),
    )
    .await?;
    ctx.events.publish(Event::LibraryUpdated);
    Ok(())
}

/// The release track a file's MusicBrainz tags point at, adding its release to the catalog.
async fn identify_tagged(ctx: &Context, info: &AudioInfo) -> Option<String> {
    let track_mbid = info.track_mbid.clone()?;
    if repo_catalog::tracks_by_mbids(&ctx.db, std::slice::from_ref(&track_mbid))
        .await
        .ok()?
        .is_empty()
    {
        let release = ctx
            .musicbrainz
            .release(info.release_mbid.as_deref()?)
            .await
            .ok()?;
        let group = release.release_group.as_ref().map(|g| g.id.clone())?;
        let (row, tracks) = crate::resolve::to_rows(&release, &group);
        let mut tx = ctx.db.begin().await.ok()?;
        repo_catalog::upsert_release(&mut tx.conn(), &row, &tracks)
            .await
            .ok()?;
        tx.commit().await.ok()?;
    }
    Some(track_mbid)
}

// ------------------------------------------------------------------ rename

/// A file whose path differs from what the naming template says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameItem {
    pub file_id: i64,
    pub from: String,
    pub to: String,
}

/// Files that would move under the current template.
///
/// # Errors
///
/// Database failure or an invalid template.
pub async fn rename_plan(ctx: &Context) -> Result<Vec<RenameItem>, JobError> {
    let template = settings(ctx).await?.template;
    let roots: HashMap<i64, String> = repo_library::root_folders(&ctx.db)
        .await?
        .into_iter()
        .map(|r| (r.id, r.path))
        .collect();
    let files = repo_library::all_files(&ctx.db).await?;
    let mbids: Vec<String> = files.iter().filter_map(|f| f.track_mbid.clone()).collect();
    let tracks: HashMap<String, TrackRow> = repo_catalog::tracks_by_mbids(&ctx.db, &mbids)
        .await?
        .into_iter()
        .map(|t| (t.mbid.clone(), t))
        .collect();
    let mut releases: HashMap<String, Option<ReleaseRow>> = HashMap::new();
    let mut plan = Vec::new();
    for f in files {
        let (Some(track), Some(root)) = (
            f.track_mbid.as_ref().and_then(|m| tracks.get(m)),
            roots.get(&f.root_id),
        ) else {
            continue;
        };
        if !releases.contains_key(&track.release_mbid) {
            let release = repo_catalog::get_release(&ctx.db, &track.release_mbid).await?;
            releases.insert(track.release_mbid.clone(), release);
        }
        let Some(Some(release)) = releases.get(&track.release_mbid) else {
            continue;
        };
        let ext = Path::new(&f.path)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let to = Path::new(root)
            .join(target_path(&template, release, track, &ext)?)
            .to_string_lossy()
            .into_owned();
        if to != f.path {
            plan.push(RenameItem {
                file_id: f.id,
                from: f.path,
                to,
            });
        }
    }
    Ok(plan)
}

/// Payload of `rename`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rename {}

/// Move every file to its template path, removing folders left empty.
pub(crate) async fn rename(ctx: &Context, _: Rename) -> Result<(), JobError> {
    let plan = rename_plan(ctx).await?;
    let mut moved = 0;
    let mut failed = Vec::new();
    for item in &plan {
        let (from, to) = (PathBuf::from(&item.from), PathBuf::from(&item.to));
        let result = blocking(move || {
            place::place(&from, &to, Mode::Move)?;
            // Carry cover art along and prune emptied folders.
            if let (Some(old_dir), Some(new_dir)) = (from.parent(), to.parent()) {
                let cover = old_dir.join("cover.jpg");
                if cover.exists() && !new_dir.join("cover.jpg").exists() {
                    std::fs::copy(&cover, new_dir.join("cover.jpg")).ok();
                }
                let has_audio = std::fs::read_dir(old_dir)?
                    .filter_map(Result::ok)
                    .any(|e| fanfarr_library::is_audio(&e.path()));
                if !has_audio {
                    std::fs::remove_file(&cover).ok();
                    std::fs::remove_dir(old_dir).ok();
                    if let Some(parent) = old_dir.parent() {
                        std::fs::remove_dir(parent).ok();
                    }
                }
            }
            let meta = std::fs::metadata(&to)?;
            Ok((
                i64::try_from(meta.len()).unwrap_or(i64::MAX),
                mtime_ms(&meta),
            ))
        })
        .await;
        match result {
            Ok((size, mtime)) => {
                let file = repo_library::file(&ctx.db, item.file_id).await?;
                repo_library::update_file(
                    &ctx.db,
                    item.file_id,
                    &item.to,
                    size,
                    mtime,
                    file.and_then(|f| f.track_mbid).as_deref(),
                )
                .await?;
                moved += 1;
            }
            Err(e) => failed.push(format!("{}: {e}", item.from)),
        }
    }
    repo_history::record(
        &ctx.db,
        None,
        "rename",
        &format!("Renamed {moved} file(s), {} failed", failed.len()),
        &json!({ "failed": failed }),
    )
    .await?;
    ctx.events.publish(Event::LibraryUpdated);
    Ok(())
}
