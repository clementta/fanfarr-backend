# Contributing

Thanks for helping. A few rules keep the project healthy.

## Before you start

Open an issue for anything bigger than a small fix so we can agree on the approach.

## Commits

- [Conventional Commits](https://www.conventionalcommits.org/): `feat:`, `fix:`, `docs:`,
  `refactor:`, `test:`, `chore:`, `ci:`. Releases and the changelog are generated from them.
- Every commit must carry a DCO sign-off (`git commit -s`), certifying the
  [Developer Certificate of Origin](https://developercertificate.org/). CI enforces it.

## Checks

A pull request must pass:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI also runs the tests on Postgres, `cargo deny`, `cargo machete`, the MSRV build, the OpenAPI
drift check and a Docker build.

## Code guidelines

- Dependencies between crates point downward only (`domain` ← `db` ← … ← `api` ← `fanfarr`).
  `domain` performs no IO.
- SQL goes through `sea-query` and must work on SQLite and Postgres. New tables follow the
  portable schema rules in `crates/db` (i64 ids, unix-ms timestamps, TEXT enums with CHECK).
  Add a migration to both `migrations/sqlite` and `migrations/postgres`.
- API changes: regenerate `openapi.json` and commit it.
- Tests never reach the real internet; use `fake-providers`.

## AI-assisted contributions

You are responsible for every line you submit. Review and understand AI-generated code before
opening a pull request, and write the description yourself.
