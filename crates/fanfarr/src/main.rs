//! fanfarr server entry point: load config, set up logging, connect the database, serve.
//!
//! `fanfarr healthcheck` performs a local HTTP health probe for the container `HEALTHCHECK`.

mod config;
mod healthcheck;

use std::io::IsTerminal;
use std::process::ExitCode;

use fanfarr_api::{AppState, router};
use fanfarr_db::Database;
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

    let app = router(AppState::new(db.clone(), VERSION));
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(StartupError::Bind)?;

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(StartupError::Serve)?;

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
