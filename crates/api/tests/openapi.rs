//! Fails when the committed `openapi.json` no longer matches the code (ADR 0009).
//! Regenerate with: `UPDATE_OPENAPI=1 cargo test -p fanfarr-api --test openapi`.

#![allow(clippy::unwrap_used)] // panicking is the failure mode of a test helper

use std::path::PathBuf;

#[test]
fn committed_openapi_matches_code() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../openapi.json");
    let mut generated = fanfarr_api::openapi().to_pretty_json().unwrap();
    generated.push('\n');

    if std::env::var_os("UPDATE_OPENAPI").is_some() {
        std::fs::write(&path, &generated).unwrap();
        return;
    }

    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "openapi.json is out of date: run `UPDATE_OPENAPI=1 cargo test -p fanfarr-api --test openapi` and commit the result"
    );
}
