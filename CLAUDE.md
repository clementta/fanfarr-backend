# CLAUDE.md — fanfarr-backend

Rust backend for fanfarr. Public repo, GPL-3.0-or-later. Keep private context out of it.

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings   # clippy::pedantic is on
cargo test --workspace                                  # SQLite
FANFARR_TEST_DATABASE_URL=postgres://… cargo test -p fanfarr-db
UPDATE_OPENAPI=1 cargo test -p fanfarr-api --test openapi
cargo deny check && cargo machete
```

Toolchain is pinned in `rust-toolchain.toml`; MSRV is `rust-version` in `Cargo.toml`.

## Architecture rules

- Workspace crates depend downward only:
  `domain` → `db` → `metadata` / `providers` / `library` → `jobs` → `api` → `fanfarr`.
- `domain`: pure logic, no IO, no async. Put rules (state machines, scoring, matching, naming)
  here and unit-test them.
- `db`: `Database` enum (SQLite writer+reader pools, or Postgres). Build SQL with `sea-query`,
  render per backend, bind via `bind::to_arguments`. One repository struct per table.
- Schema is portable: i64 ids, unix-ms i64 timestamps, TEXT enums + CHECK, TEXT JSON; no JSONB,
  triggers or procedures. Every migration exists in both `migrations/sqlite` and
  `migrations/postgres`.
- `api`: every handler has `#[utoipa::path]`; regenerate and commit `openapi.json` on changes.
  `info.version` is the API version (`v1`), not the app version.
- App version comes from `FANFARR_VERSION` at build time (`0.0.0-dev` locally); Cargo versions
  stay `0.0.0`.
- Errors: `thiserror` in libraries; no `unwrap()` outside tests.
- Logging: `tracing` with structured fields.

## Conventions

- Conventional Commits with DCO sign-off (`git commit -s`).
- Tests never hit the network: use `crates/fake-providers`.
