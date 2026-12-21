# fanfarr — backend

On-demand music acquisition and library manager. Search MusicBrainz for an artist, album or
track, request it, and fanfarr finds it (Torznab indexers, then YouTube), downloads it
(qBittorrent or a managed `yt-dlp`), tags it from MusicBrainz, renames it and puts it in your
library.

This repository is the Rust backend (HTTP API + job engine). The web UI lives in
[`fanfarr-frontend`](https://github.com/clementta/fanfarr-frontend).

> Status: early development. Nothing user-facing works yet.

## Running

The recommended way is Docker Compose: see [`deploy/`](deploy/README.md).

From source:

```sh
cargo run -p fanfarr          # serves http://0.0.0.0:8686, SQLite in /config by default
FANFARR_CONFIG_DIR=./.dev cargo run -p fanfarr
```

## Configuration

Defaults → `$FANFARR_CONFIG_DIR/config.toml` → environment variables.

| Variable | Default | Meaning |
|---|---|---|
| `FANFARR_BIND` | `0.0.0.0:8686` | HTTP listen address |
| `FANFARR_CONFIG_DIR` | `/config` | database, cache, logs, `bin/` |
| `FANFARR_DATABASE_URL` | SQLite in config dir | `sqlite://…` or `postgres://…` |
| `FANFARR_LOG_FORMAT` | `auto` | `auto`, `json`, `pretty` |
| `FANFARR_LOG_LEVEL` | `info` | `tracing` filter, e.g. `info,fanfarr_db=debug` |
| `FANFARR_MUSICBRAINZ_URL` | public server | MusicBrainz mirror base URL |
| `FANFARR_COVERART_URL` | `https://coverartarchive.org` | Cover Art Archive base URL |
| `FANFARR_DOWNLOAD_DIR` | `/data/downloads` | yt-dlp download folder |
| `FANFARR_YTDLP_PATH` | `yt-dlp` | yt-dlp binary (a self-updated copy in `bin/` wins) |
| `FANFARR_YTDLP_UPDATE_URL` | GitHub release (Linux) | self-update source; empty disables |
| `FANFARR_FPCALC_PATH` | `fpcalc` | Chromaprint, for AcoustID matching |

## Layout

```
crates/
  domain/          pure types and rules, no IO
  db/              sea-query + sqlx (SQLite or Postgres), migrations in /migrations
  metadata/        MusicBrainz client and cache
  providers/       indexers and download clients
  library/         import, tagging, renaming, scan
  jobs/            DB-backed job queue and scheduler
  api/             axum HTTP API + OpenAPI (openapi.json)
  fanfarr/         the binary
  fake-providers/  fake Torznab / qBittorrent for tests and local dev
```

## API

REST under `/api/v1`, documented by [`openapi.json`](openapi.json) (generated from the code,
also served at `/api/v1/openapi.json`).

## Development

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
FANFARR_TEST_DATABASE_URL=postgres://… cargo test -p fanfarr-db   # Postgres suite
UPDATE_OPENAPI=1 cargo test -p fanfarr-api --test openapi        # after API changes
```

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[GPL-3.0-or-later](LICENSE).
