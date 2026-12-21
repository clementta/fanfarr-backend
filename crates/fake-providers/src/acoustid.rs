//! Fake AcoustID lookup and `fpcalc`. The fake fingerprint is `fake-<seconds>`, and the
//! lookup returns the fictional recording with that duration.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use axum::extract::Form;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::musicbrainz::ids;

pub(crate) fn router() -> Router {
    Router::new().route("/acoustid/v2/lookup", post(lookup))
}

async fn lookup(Form(form): Form<HashMap<String, String>>) -> Json<Value> {
    if form.get("client").is_none_or(|k| k == "bad") {
        return Json(
            json!({"status": "error", "error": {"code": 4, "message": "invalid API key"}}),
        );
    }
    let seconds: u64 = form
        .get("fingerprint")
        .and_then(|f| f.strip_prefix("fake-"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let results: Vec<Value> = ids::LENGTHS_MS
        .iter()
        .enumerate()
        .filter(|(_, ms)| **ms / 1000 == seconds)
        .map(|(i, _)| json!({"id": format!("acoustid-{i}"), "score": 0.97, "recordings": [{"id": ids::RECORDINGS[i]}]}))
        .collect();
    Json(json!({"status": "ok", "results": results}))
}

/// Install a fake `fpcalc` under `dir`. It reads the packed STREAMINFO bytes of files made by
/// [`crate::flac`] with `od` and looks their duration up in a table written next to it.
///
/// # Errors
///
/// Filesystem errors.
pub fn install(dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    // Map each fixture's exact bytes (as hex of the sample-count field) to its duration.
    let mut table = String::new();
    for ms in ids::LENGTHS_MS {
        let bytes = crate::flac(ms);
        let mut key = String::new();
        for b in &bytes[18..26] {
            let _ = write!(key, "{b:02x}");
        }
        let _ = writeln!(table, "{key} {}", ms / 1000);
    }
    std::fs::write(dir.join("fpcalc-table"), table)?;
    let script = dir.join("fpcalc");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
# fanfarr fake fpcalc (test fixture)
file=""
for a in "$@"; do file="$a"; done
[ -f "$file" ] || {{ echo "ERROR: could not open $file" >&2; exit 2; }}
key=$(od -An -tx1 -j18 -N8 "$file" | tr -d ' \n')
secs=$(grep "^$key " '{table}' | cut -d' ' -f2)
[ -n "$secs" ] || secs=0
printf '{{"duration": %s.0, "fingerprint": "fake-%s"}}\n' "$secs" "$secs"
"#,
            table = dir.join("fpcalc-table").display()
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(script)
}
