//! Manual check against real YouTube with the installed yt-dlp. Not run in CI (network):
//! `cargo test -p fanfarr-providers --test real_ytdlp -- --ignored --nocapture`
//! Set `YTDLP` to use another binary.
#![allow(clippy::unwrap_used)]

use fanfarr_providers::SearchQuery;
use fanfarr_providers::ytdlp::YtDlp;
use tokio_util::sync::CancellationToken;

fn ytdlp() -> YtDlp {
    YtDlp::new(std::env::var("YTDLP").unwrap_or_else(|_| "yt-dlp".into()))
}

#[tokio::test]
#[ignore = "hits YouTube"]
async fn search_and_download_a_public_domain_track() {
    let y = ytdlp();
    println!("yt-dlp {}", y.version().await.unwrap());
    let query = SearchQuery {
        artist: "Kevin MacLeod".into(),
        title: "Monkeys Spinning Monkeys".into(),
        year: None,
    };
    let hits = y.search(&query, 5).await.unwrap();
    for h in &hits {
        println!(
            "{:>6?} ms  {:?}  {}  {}",
            h.duration_ms, h.channel, h.title, h.url
        );
    }
    assert!(!hits.is_empty(), "no search results");
    assert!(hits.iter().all(|h| h.url.starts_with("https://")), "urls");
    assert!(
        hits.iter().any(|h| h.duration_ms.is_some()),
        "durations parsed"
    );

    let dir = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    let path = y
        .download(&hits[0].url, dir.path(), &CancellationToken::new(), |p| {
            seen.push(p);
        })
        .await
        .unwrap();
    let meta = std::fs::metadata(&path).unwrap();
    println!(
        "downloaded {} ({} bytes), progress updates: {seen:?}",
        path.display(),
        meta.len()
    );
    assert!(meta.len() > 100_000);
    assert_eq!(seen.last(), Some(&100));
}

#[tokio::test]
#[ignore = "hits YouTube"]
async fn cancel_then_resume_continues_the_part_file() {
    let y = ytdlp();
    let query = SearchQuery {
        artist: "Kevin MacLeod".into(),
        title: "Monkeys Spinning Monkeys".into(),
        year: None,
    };
    let url = y.search(&query, 1).await.unwrap().remove(0).url;
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    let first = y
        .download(&url, dir.path(), &cancel, move |p| {
            if p >= 10 {
                c.cancel();
            }
        })
        .await;
    println!("first run: {first:?}");
    assert!(first.is_err(), "cancelled");
    let path = y
        .download(&url, dir.path(), &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    println!("resumed to {}", path.display());
    assert!(path.exists());
}
