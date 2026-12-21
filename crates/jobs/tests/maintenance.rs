#![allow(clippy::unwrap_used)]

mod common;

use common::{eventually, harness};
use fake_providers::ids;
use fanfarr_db::repo_jobs;
use fanfarr_jobs::maintenance::{self, Periodic, Severity};
use fanfarr_jobs::requests::{self, RequestTarget};
use fanfarr_jobs::{kinds, runner};
use serde_json::json;

#[tokio::test]
async fn backup_writes_a_database_copy_and_keeps_seven() {
    let h = harness(&runner::LANES).await;
    for round in 1..=9 {
        h.ctx.queue.push(kinds::BACKUP, &Periodic {}).await.unwrap();
        eventually("backup job", || async {
            let done = repo_jobs::list_recent(&h.ctx.db, 50)
                .await
                .unwrap()
                .iter()
                .filter(|j| j.kind == "backup" && j.status == "completed")
                .count();
            (done == round).then_some(())
        })
        .await;
    }
    let backups = maintenance::backups(&h.ctx);
    assert_eq!(backups.len(), 7);
    let newest = h
        .ctx
        .acquisition
        .config_dir
        .join("backups")
        .join(&backups[0].0);
    let copy = fanfarr_db::Database::connect(&format!("sqlite://{}", newest.display()))
        .await
        .unwrap();
    copy.ping().await.unwrap();
}

#[tokio::test]
async fn health_check_reports_missing_root_and_unreachable_client() {
    let h = harness(&runner::LANES).await;
    h.add_provider("download_client", "Broken qB", json!({"implementation": "qbittorrent", "url": "http://127.0.0.1:9", "username": "a", "password": "b"}))
        .await;
    h.ctx
        .queue
        .push(kinds::HEALTH_CHECK, &Periodic {})
        .await
        .unwrap();
    let issues = eventually("health issues", || async {
        let i = maintenance::health(&h.ctx);
        (!i.is_empty()).then_some(i)
    })
    .await;
    let sources: Vec<&str> = issues.iter().map(|i| i.source.as_str()).collect();
    assert!(sources.contains(&"root_folder"), "{issues:?}");
    assert!(issues.iter().any(|i| i.source == "download_client"
        && i.severity == Severity::Error
        && i.message.starts_with("Broken qB")));
    assert!(
        !sources.contains(&"ytdlp") && !sources.contains(&"musicbrainz"),
        "{issues:?}"
    );

    h.add_root().await;
    h.ctx
        .queue
        .push(kinds::HEALTH_CHECK, &Periodic {})
        .await
        .unwrap();
    eventually("root issue cleared", || async {
        (!maintenance::health(&h.ctx)
            .iter()
            .any(|i| i.source == "root_folder"))
        .then_some(())
    })
    .await;
}

#[tokio::test]
async fn ytdlp_self_update_switches_binary() {
    let h = harness(&runner::LANES).await;
    h.ctx
        .queue
        .push(kinds::YTDLP_UPDATE, &Periodic {})
        .await
        .unwrap();
    let target = h.ctx.acquisition.config_dir.join("bin/yt-dlp");
    eventually("updated binary", || async {
        (h.ctx.acquisition.ytdlp.binary() == target).then_some(())
    })
    .await;
    assert_eq!(
        h.ctx.acquisition.ytdlp.version().await.unwrap(),
        "2099.01.01"
    );
}

#[tokio::test]
async fn import_notifies_and_scheduler_enqueues_periodic_jobs() {
    let h = harness(&runner::LANES).await;
    h.add_root().await;
    h.add_youtube().await;
    h.add_provider(
        "notifier",
        "Hook",
        json!({"implementation": "webhook", "url": format!("{}/webhook", h.fakes)}),
    )
    .await;
    requests::create(
        &h.ctx,
        &RequestTarget::Album {
            release_group_mbid: ids::RELEASE_GROUP.into(),
        },
        "Test Pressing",
        "The Fixtures",
    )
    .await
    .unwrap();
    let calls = eventually("webhook call", || async {
        let calls: Vec<String> = reqwest::get(format!("{}/_calls", h.fakes))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        (!calls.is_empty()).then_some(calls)
    })
    .await;
    assert!(calls[0].contains("\"event\":\"imported\""), "{calls:?}");

    maintenance::tick(&h.ctx).await.unwrap();
    let kinds_seen: Vec<String> = repo_jobs::list_recent(&h.ctx.db, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.kind)
        .collect();
    for (kind, _) in maintenance::SCHEDULE {
        assert!(kinds_seen.iter().any(|k| k == kind), "{kind} not scheduled");
    }
    // A second tick within the interval schedules nothing new.
    let before = repo_jobs::list_recent(&h.ctx.db, 500).await.unwrap().len();
    maintenance::tick(&h.ctx).await.unwrap();
    assert_eq!(
        repo_jobs::list_recent(&h.ctx.db, 500).await.unwrap().len(),
        before
    );
}
