//! Standalone fake services for local development and frontend e2e (ADR 0013).
//! Serves on `FAKE_PROVIDERS_BIND` (default `127.0.0.1:8690`).

use std::net::SocketAddr;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let bind: SocketAddr = std::env::var("FAKE_PROVIDERS_BIND")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8690)));
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("fake-providers listening on http://{bind}");
    axum::serve(listener, fake_providers::router()).await
}
