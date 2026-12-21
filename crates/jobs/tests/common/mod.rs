#![allow(dead_code, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use fanfarr_db::Database;
use fanfarr_db::repo_acquisition::{self, ProviderInput};
use fanfarr_jobs::clients::Acquisition;
use fanfarr_jobs::runner::Lane;
use fanfarr_jobs::{Context, EventBus, Queue, runner};
use fanfarr_metadata::{MusicBrainz, MusicBrainzConfig};
use serde_json::json;
use tokio::sync::watch;

pub(crate) struct Harness {
    pub(crate) ctx: Arc<Context>,
    pub(crate) fakes: String,
    pub(crate) dir: tempfile::TempDir,
    _shutdown: watch::Sender<bool>,
}

pub(crate) async fn harness(lanes: &[Lane]) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::connect(&format!("sqlite://{}", dir.path().join("t.db").display()))
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let fakes = fake_providers::spawn().await;
    let mut config = MusicBrainzConfig::new(Some(&fakes), "test", "test");
    config.min_interval = Duration::ZERO;
    config.coverart_url = format!("{fakes}/coverart");
    let ytdlp = fake_providers::ytdlp::install(&dir.path().join("bin")).unwrap();
    let mut acquisition =
        Acquisition::new("fanfarr-test", ytdlp, dir.path().join("downloads")).unwrap();
    acquisition.fpcalc = fake_providers::fpcalc::install(&dir.path().join("bin")).unwrap();
    acquisition.acoustid_url = Some(format!("{fakes}/acoustid"));
    acquisition.config_dir = dir.path().join("config");
    acquisition.ytdlp_update_url = Some(format!("{fakes}/ytdlp/release"));
    let ctx = Arc::new(Context {
        musicbrainz: MusicBrainz::new(db.clone(), config).unwrap(),
        queue: Queue::new(db.clone()),
        events: EventBus::default(),
        acquisition,
        db,
    });
    let (tx, rx) = watch::channel(false);
    runner::spawn(Arc::clone(&ctx), lanes, rx)
        .await
        .detach_all();
    Harness {
        ctx,
        fakes,
        dir,
        _shutdown: tx,
    }
}

impl Harness {
    pub(crate) async fn add_provider(
        &self,
        kind: &str,
        name: &str,
        settings: serde_json::Value,
    ) -> i64 {
        let implementation = settings["implementation"].as_str().unwrap().to_owned();
        repo_acquisition::insert_provider(
            &self.ctx.db,
            &ProviderInput {
                kind,
                implementation: &implementation,
                name,
                enabled: true,
                priority: 25,
                settings: &settings.to_string(),
            },
        )
        .await
        .unwrap()
    }

    pub(crate) async fn add_torznab(&self) -> i64 {
        self.add_provider("indexer", "fake torznab", json!({"implementation": "torznab", "url": format!("{}/torznab", self.fakes), "api_key": "k"}))
            .await
    }

    pub(crate) async fn add_youtube(&self) -> i64 {
        self.add_provider("indexer", "YouTube", json!({"implementation": "youtube"}))
            .await
    }

    /// Add `<tmp>/music` as the library root and return its path.
    pub(crate) async fn add_root(&self) -> std::path::PathBuf {
        let root = self.dir.path().join("music");
        std::fs::create_dir_all(&root).unwrap();
        fanfarr_db::repo_library::add_root_folder(&self.ctx.db, &root.to_string_lossy())
            .await
            .unwrap();
        root
    }

    pub(crate) async fn add_qbittorrent(&self) -> i64 {
        let save = self.dir.path().join("torrents");
        self.add_provider(
            "download_client",
            "fake qbittorrent",
            json!({"implementation": "qbittorrent", "url": format!("{}/qbittorrent", self.fakes), "username": "admin", "password": "secret", "save_path": save}),
        )
        .await
    }
}

/// Poll `check` until it returns `Some`, or panic after ~10 s.
pub(crate) async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    for _ in 0..200 {
        if let Some(value) = check().await {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}
