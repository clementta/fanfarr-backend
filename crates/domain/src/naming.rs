//! File naming templates (ADR 0006).
//!
//! Tokens: `{album_artist}`, `{artist}`, `{album}`, `{year}`, `{title}`, `{track}`, `{track:02}`,
//! `{disc}`, `{disc:02}`, `{disc_prefix}` (`"2-"` on multi-disc releases, empty otherwise),
//! `{release_type}`, `{ext}` is appended automatically. `/` separates folders.

use std::fmt::Write as _;

pub const DEFAULT_TEMPLATE: &str =
    "{album_artist}/{album} ({year})/{disc_prefix}{track:02} - {title}";

/// Per path component, in bytes; keeps paths valid on SMB shares and Windows.
const MAX_COMPONENT_BYTES: usize = 180;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingData<'a> {
    pub album_artist: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub year: Option<&'a str>,
    pub title: &'a str,
    pub track: u32,
    pub disc: u32,
    pub disc_count: u32,
    pub release_type: Option<&'a str>,
    pub ext: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    #[error("unknown token {{{0}}}")]
    UnknownToken(String),
    #[error("unclosed '{{'")]
    Unclosed,
    #[error("the template must contain {{title}} or {{track}}")]
    NotUnique,
    #[error("the template must not be empty or absolute")]
    Invalid,
}

/// Check a template without rendering real data.
///
/// # Errors
///
/// Unknown tokens, an unclosed brace, or a template that could not tell tracks apart.
pub fn validate(template: &str) -> Result<(), TemplateError> {
    if template.trim().is_empty() || template.starts_with('/') {
        return Err(TemplateError::Invalid);
    }
    render(template, &sample())?;
    if !template.contains("{title}") && !template.contains("{track") {
        return Err(TemplateError::NotUnique);
    }
    Ok(())
}

/// Example data for previews.
pub const fn sample() -> NamingData<'static> {
    NamingData {
        album_artist: "The Fixtures",
        artist: "The Fixtures feat. Guest",
        album: "Test Pressing: Deluxe",
        year: Some("2020"),
        title: "Opening Groove / Reprise?",
        track: 1,
        disc: 1,
        disc_count: 2,
        release_type: Some("Album"),
        ext: "flac",
    }
}

/// Render a relative path (folders joined with `/`, extension included).
///
/// # Errors
///
/// Unknown tokens or an unclosed brace.
pub fn render(template: &str, d: &NamingData<'_>) -> Result<String, TemplateError> {
    let mut components = Vec::new();
    for part in template.split('/') {
        let mut out = String::new();
        let mut rest = part;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let end = rest[start..].find('}').ok_or(TemplateError::Unclosed)? + start;
            let token = &rest[start + 1..end];
            out.push_str(&sanitize(&value(token, d)?));
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        let cleaned = finish_component(&out);
        if !cleaned.is_empty() {
            components.push(cleaned);
        }
    }
    let Some(last) = components.last_mut() else {
        return Err(TemplateError::Invalid);
    };
    let ext = sanitize(d.ext);
    *last = truncate(last, MAX_COMPONENT_BYTES.saturating_sub(ext.len() + 1));
    let _ = write!(last, ".{ext}");
    Ok(components.join("/"))
}

fn value(token: &str, d: &NamingData<'_>) -> Result<String, TemplateError> {
    Ok(match token {
        "album_artist" => d.album_artist.to_owned(),
        "artist" => d.artist.to_owned(),
        "album" => d.album.to_owned(),
        "year" => d.year.unwrap_or("").to_owned(),
        "title" => d.title.to_owned(),
        "track" => d.track.to_string(),
        "track:02" => format!("{:02}", d.track),
        "disc" => d.disc.to_string(),
        "disc:02" => format!("{:02}", d.disc),
        "disc_prefix" if d.disc_count > 1 => format!("{}-", d.disc),
        "disc_prefix" => String::new(),
        "release_type" => d.release_type.unwrap_or("").to_owned(),
        other => return Err(TemplateError::UnknownToken(other.to_owned())),
    })
}

/// Replace characters that are invalid on common filesystems.
fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

/// Tidy one path component: drop empty "()" left by missing years, trim dots and spaces.
fn finish_component(component: &str) -> String {
    let mut s = component.replace("()", "").replace("[]", "");
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }
    let s = s.trim().trim_end_matches('.').trim();
    let s = s.trim_start_matches('.');
    truncate(s, MAX_COMPONENT_BYTES)
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> NamingData<'static> {
        NamingData {
            album_artist: "The Fixtures",
            artist: "The Fixtures",
            album: "Test Pressing",
            year: Some("2020"),
            title: "Opening Groove",
            track: 1,
            disc: 1,
            disc_count: 1,
            release_type: Some("Album"),
            ext: "flac",
        }
    }

    #[test]
    fn renders_default_template() {
        assert_eq!(
            render(DEFAULT_TEMPLATE, &data()).unwrap(),
            "The Fixtures/Test Pressing (2020)/01 - Opening Groove.flac"
        );
        let multi = NamingData {
            disc: 2,
            disc_count: 2,
            track: 7,
            ..data()
        };
        assert_eq!(
            render(DEFAULT_TEMPLATE, &multi).unwrap(),
            "The Fixtures/Test Pressing (2020)/2-07 - Opening Groove.flac"
        );
    }

    #[test]
    fn sanitizes_and_tidies() {
        let d = NamingData {
            album: "AC/DC: Live?",
            year: None,
            title: "...What.",
            ..data()
        };
        assert_eq!(
            render(DEFAULT_TEMPLATE, &d).unwrap(),
            "The Fixtures/AC-DC- Live_/01 - ...What.flac"
        );
        let long = "x".repeat(300);
        let d = NamingData {
            title: &long,
            ..data()
        };
        let path = render(DEFAULT_TEMPLATE, &d).unwrap();
        assert!(path.rsplit('/').next().unwrap().len() <= 180);
        assert!(
            std::path::Path::new(&path)
                .extension()
                .is_some_and(|e| e == "flac")
        );
    }

    #[test]
    fn validates_templates() {
        assert!(validate(DEFAULT_TEMPLATE).is_ok());
        assert_eq!(
            validate("{album}/{nope}"),
            Err(TemplateError::UnknownToken("nope".into()))
        );
        assert_eq!(validate("{album}/{title"), Err(TemplateError::Unclosed));
        assert_eq!(validate("{album}"), Err(TemplateError::NotUnique));
        assert_eq!(validate("/abs/{title}"), Err(TemplateError::Invalid));
    }
}
