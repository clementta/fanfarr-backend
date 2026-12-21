//! A POSIX `sh` stand-in for `yt-dlp`: answers `ytsearch` queries for the fictional catalog
//! and "downloads" video ids `fx1`–`fx4` by copying tiny FLAC fixtures.
//! Set `FAKE_YTDLP_STEP_SECONDS` to slow downloads down (four progress steps).

use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::audio::flac;
use crate::musicbrainz::ids;

const SCRIPT: &str = r#"#!/bin/sh
# fanfarr fake yt-dlp (test fixture)
FIXTURES='@FIXTURES@'
for a in "$@"; do [ "$a" = "--version" ] && { echo 2026.12.01; exit 0; }; done
search=""
for a in "$@"; do case "$a" in ytsearch*) search="$a";; esac; done
if [ -n "$search" ]; then
  q=$(printf '%s' "$search" | tr 'A-Z' 'a-z')
  case "$q" in
    *"opening groove"*) n=1;; *"middle eight"*) n=2;; *"run-out"*) n=3;; *"bonus beat"*) n=4;;
    *) echo '{"entries":[]}'; exit 0;;
  esac
  cat "$FIXTURES/search-$n.json"; exit 0
fi
out=""; prev=""; url=""
for a in "$@"; do [ "$prev" = "-o" ] && out="$a"; prev="$a"; url="$a"; done
id=${url##*v=}
dir=$(dirname "$out")
case "$id" in
  fx[1-4]) ;;
  *) echo "ERROR: [youtube] $id: Video unavailable" >&2; exit 1;;
esac
n=${id#fx}
mkdir -p "$dir"
for p in 25 50 75 100; do echo "fanfarr-progress $p 100"; sleep "${FAKE_YTDLP_STEP_SECONDS:-0}"; done
cp "$FIXTURES/$n.flac" "$dir/$id.flac"
echo "$dir/$id.flac"
"#;

/// Write the fake `yt-dlp` and its fixtures under `dir`; returns the executable's path.
///
/// # Errors
///
/// Filesystem errors.
pub fn install(dir: &Path) -> io::Result<PathBuf> {
    let fixtures = dir.join("fixtures");
    std::fs::create_dir_all(&fixtures)?;
    for i in 0..ids::TITLES.len() {
        let n = i + 1;
        std::fs::write(fixtures.join(format!("{n}.flac")), flac(ids::LENGTHS_MS[i]))?;
        let seconds = ids::LENGTHS_MS[i] / 1000;
        let title = ids::TITLES[i];
        let entries = json!({"entries": [
            {"id": format!("fx{n}lyrics"), "title": format!("The Fixtures - {title} (Lyrics)"), "duration": seconds + 1, "channel": "lyricsfan"},
            {"id": format!("fx{n}"), "title": title, "duration": seconds, "channel": "The Fixtures - Topic",
             "url": format!("https://www.youtube.com/watch?v=fx{n}")},
            {"id": format!("fx{n}live"), "title": format!("The Fixtures - {title} (Live)"), "duration": seconds + 60, "channel": "The Fixtures"},
        ]});
        std::fs::write(
            fixtures.join(format!("search-{n}.json")),
            entries.to_string(),
        )?;
    }
    let script = dir.join("yt-dlp");
    std::fs::write(
        &script,
        SCRIPT.replace("@FIXTURES@", &fixtures.to_string_lossy()),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(script)
}
