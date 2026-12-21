//! fanfarr server entry point: load config, set up logging, connect the database, serve.
//!
//! `fanfarr healthcheck` performs a local HTTP health probe for the container `HEALTHCHECK`.

mod config;
mod healthcheck;

use std::io::IsTerminal;
use std::process::ExitCode;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use fanfarr_api::{AppState, AuthConfig, router};
use fanfarr_db::Database;
use fanfarr_jobs::clients::Acquisition;
use fanfarr_jobs::{Context, EventBus, Queue, maintenance, runner};
use fanfarr_metadata::{MusicBrainz, MusicBrainzConfig};
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

use crate::config::{Config, LogFormat};

/// Release version injected by CI (`FANFARR_VERSION`), `0.0.0-dev` for local builds.
const VERSION: &str = match option_env!("FANFARR_VERSION") {
    Some(version) => version,
    None => "0.0.0-dev",
};

#[derive(Debug, thiserror::Error)]
enum StartupError {
    #[error("invalid configuration: {0}")]
    Config(#[from] Box<figment::Error>),
    #[error("database: {0}")]
    Db(#[from] fanfarr_db::DbError),
    #[error("metadata client: {0}")]
    Metadata(#[from] fanfarr_metadata::MetadataError),
    #[error("providers: {0}")]
    Providers(#[from] fanfarr_providers::ProviderError),
    #[error("cannot create config directory: {0}")]
    ConfigDir(std::io::Error),
    #[error("cannot bind HTTP listener: {0}")]
    Bind(std::io::Error),
    #[error("HTTP server: {0}")]
    Serve(std::io::Error),
}

#[tokio::main]
async fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return healthcheck::run().await;
    }

    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("fanfarr: invalid configuration: {error}");
            return ExitCode::FAILURE;
        }
    };
    init_tracing(&config);

    match run(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "fanfarr stopped with an error");
            ExitCode::FAILURE
        }
    }
}

async fn run(config: Config) -> Result<(), StartupError> {
    tracing::info!(version = VERSION, bind = %config.bind, "starting fanfarr");

    std::fs::create_dir_all(&config.config_dir).map_err(StartupError::ConfigDir)?;
    let db = Database::connect(&config.database_url()).await?;
    db.migrate().await?;
    fanfarr_api::ensure_api_key(&db).await?;

    let mut mb_config = MusicBrainzConfig::new(
        config.musicbrainz_url.as_deref(),
        VERSION,
        &config.musicbrainz_contact,
    );
    if let Some(url) = &config.coverart_url {
        mb_config.coverart_url = url.trim_end_matches('/').to_owned();
    }
    let musicbrainz = MusicBrainz::new(db.clone(), mb_config)?;
    let mut acquisition = Acquisition::new(
        &format!("fanfarr/{VERSION}"),
        config.ytdlp(),
        config.download_dir.clone(),
    )?;
    acquisition.config_dir.clone_from(&config.config_dir);
    acquisition.fpcalc.clone_from(&config.fpcalc_path);
    acquisition.ytdlp_update_url = Some(config.ytdlp_update_url.clone()).filter(|u| !u.is_empty());
    let ctx = Arc::new(Context {
        db: db.clone(),
        musicbrainz,
        queue: Queue::new(db.clone()),
        events: EventBus::default(),
        acquisition,
    });

    let (stop_workers, workers_stopped) = watch::channel(false);
    let scheduler = maintenance::spawn_scheduler(Arc::clone(&ctx), workers_stopped.clone());
    let mut workers = runner::spawn(Arc::clone(&ctx), &runner::LANES, workers_stopped).await;

    let auth = AuthConfig {
        mode: config.auth_mode,
        external_header: config.auth_header.clone(),
        trusted_proxies: config.trusted_proxies.clone(),
    };
    let app = router(AppState::new(Arc::clone(&ctx), VERSION, auth));
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(StartupError::Bind)?;

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .map_err(StartupError::Serve)?;

    // Let workers finish their current job briefly; unfinished jobs are requeued at next start.
    let _ = stop_workers.send(true);
    scheduler.abort();
    if tokio::time::timeout(Duration::from_secs(10), async {
        while workers.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tracing::warn!("workers still busy after 10 s; their jobs will resume on next start");
        workers.abort_all();
    }

    db.close().await;
    tracing::info!("fanfarr stopped");
    Ok(())
}

fn init_tracing(config: &Config) {
    let filter = EnvFilter::try_new(&config.log_level).unwrap_or_else(|_| EnvFilter::new("info"));
    let json = match config.log_format {
        LogFormat::Json => true,
        LogFormat::Pretty => false,
        LogFormat::Auto => !std::io::stdout().is_terminal(),
    };
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if json {
        builder.json().flatten_event(true).init();
    } else {
        builder.init();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown signal received, draining connections");
}
