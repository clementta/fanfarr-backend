//! Torznab (Prowlarr, Jackett) indexer client.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::{ProviderError, ReleaseCandidate, SearchQuery, SourceKind};

const SERVICE: &str = "torzna";

#[derive(Debug, Clone)]
pub struct Torznab {
    http: reqwest::Client,
    api: String,
    api_key: String,
    categories: String,
}

impl Torznab {
    pub fn new(http: reqwest::Client, url: &str, api_key: &str, categories: &[u32]) -> Self {
        let base = url.trim_end_matches('/');
        let api = if base.ends_with("/api") {
            base.to_owned()
        } else {
            format!("{base}/api")
        };
        let categories = categories
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        Self {
            http,
            api,
            api_key: api_key.to_owned(),
            categories,
        }
    }

    /// Check the endpoint answers `t=caps`.
    ///
    /// # Errors
    ///
    /// Unreachable endpoint, bad API key or a non-Torznab response.
    pub async fn test(&self) -> Result<(), ProviderError> {
        let body = self.get(&[("t", "caps")]).await?;
        if body.contains("<caps") {
            Ok(())
        } else {
            Err(invalid("not a Torznab caps document"))
        }
    }

    /// Music search, falling back to free text when the indexer has no `music` mode results.
    ///
    /// # Errors
    ///
    /// Network failures, HTTP errors or an unparseable feed.
    pub async fn search(
        &self,
        query: &SearchQuery,
    ) -> Result<Vec<ReleaseCandidate>, ProviderError> {
        let mut params = vec![
            ("t", "music"),
            ("artist", query.artist.as_str()),
            ("album", query.title.as_str()),
        ];
        if let Some(year) = &query.year {
            params.push(("year", year));
        }
        let results = parse_feed(&self.get(&params).await?)?;
        if !results.is_empty() {
            return Ok(results);
        }
        let q = format!("{} {}", query.artist, query.title);
        parse_feed(&self.get(&[("t", "search"), ("q", &q)]).await?)
    }

    async fn get(&self, params: &[(&str, &str)]) -> Result<String, ProviderError> {
        let mut request = self
            .http
            .get(&self.api)
            .query(params)
            .query(&[("cat", self.categories.as_str())]);
        if !self.api_key.is_empty() {
            request = request.query(&[("apikey", self.api_key.as_str())]);
        }
        let response = request.send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(ProviderError::Unauthorized { service: SERVICE });
        }
        if !status.is_success() {
            return Err(ProviderError::Status {
                service: SERVICE,
                status: status.as_u16(),
            });
        }
        let body = response.text().await?;
        if let Some(message) = torznab_error(&body) {
            return Err(invalid(&message));
        }
        Ok(body)
    }
}

fn invalid(detail: &str) -> ProviderError {
    ProviderError::Invalid {
        service: SERVICE,
        detail: detail.to_owned(),
    }
}

/// `<error code="100" description="Invalid API Key"/>`
fn torznab_error(body: &str) -> Option<String> {
    let mut reader = Reader::from_str(body);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.name().0 == "error" => {
                return Some(attr(&e, "description").unwrap_or_else(|| "indexer error".into()));
            }
            Ok(Event::Start(e)) if e.name().0 == "rss" => return None,
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

fn attr(element: &BytesStart<'_>, name: &str) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|a| a.key.0 == name)
        .and_then(|a| {
            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(std::borrow::Cow::into_owned)
        })
}

#[derive(Default)]
struct Item {
    title: String,
    link: Option<String>,
    enclosure: Option<String>,
    magnet: Option<String>,
    info_hash: Option<String>,
    size: Option<u64>,
    seeders: Option<u32>,
}

/// Parse a Torznab RSS feed into candidates. Items without a downloadable URL are skipped.
///
/// # Errors
///
/// Malformed XML.
pub fn parse_feed(xml: &str) -> Result<Vec<ReleaseCandidate>, ProviderError> {
    let mut reader = Reader::from_str(xml);
    let mut items = Vec::new();
    let mut current: Option<Item> = None;
    // Element name and accumulated text of the current child of <item>.
    let mut field: Option<(String, String)> = None;

    loop {
        match reader.read_event().map_err(|e| invalid(&e.to_string()))? {
            Event::Start(e) if e.name().0 == "item" => current = Some(Item::default()),
            Event::End(e) if e.name().0 == "item" => {
                if let Some(item) = current.take() {
                    items.push(item);
                }
            }
            Event::Start(e) if current.is_some() => {
                field = Some((e.name().0.to_owned(), String::new()));
            }
            Event::End(_) => {
                if let (Some(item), Some((name, text))) = (current.as_mut(), field.take()) {
                    let text = text.trim().to_owned();
                    match name.as_str() {
                        "title" => item.title = text,
                        "link" => item.link = Some(text),
                        "size" => item.size = text.parse().ok(),
                        _ => {}
                    }
                }
            }
            Event::Empty(e) => {
                let Some(item) = current.as_mut() else {
                    continue;
                };
                match e.name().0 {
                    "enclosure" => item.enclosure = attr(&e, "url"),
                    "torznab:attr" | "attr" => {
                        let (Some(name), Some(value)) = (attr(&e, "name"), attr(&e, "value"))
                        else {
                            continue;
                        };
                        match name.as_str() {
                            "seeders" => item.seeders = value.parse().ok(),
                            "infohash" => item.info_hash = Some(value.to_ascii_lowercase()),
                            "magneturl" => item.magnet = Some(value),
                            "size" if item.size.is_none() => item.size = value.parse().ok(),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                if let Some((_, buffer)) = field.as_mut() {
                    buffer.push_str(&text.xml10_content());
                }
            }
            Event::CData(data) => {
                if let Some((_, buffer)) = field.as_mut() {
                    buffer.push_str(&data.xml10_content());
                }
            }
            Event::GeneralRef(reference) => {
                if let Some((_, buffer)) = field.as_mut() {
                    if let Ok(Some(c)) = reference.resolve_char_ref() {
                        buffer.push(c);
                    } else if let Some(entity) =
                        quick_xml::escape::resolve_predefined_entity(&reference.xml10_content())
                    {
                        buffer.push_str(entity);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(items
        .into_iter()
        .filter_map(|item| {
            let url = item.magnet.or(item.enclosure).or(item.link)?;
            Some(ReleaseCandidate {
                source: SourceKind::Torrent,
                title: item.title,
                url,
                info_hash: item.info_hash,
                size_bytes: item.size,
                seeders: item.seeders,
                duration_ms: None,
                channel: None,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed">
<channel><title>x</title>
<item>
  <title>The Fixtures - Test Pressing (2020) [FLAC]</title>
  <link>http://idx/dl/1.torrent</link>
  <size>61000000</size>
  <enclosure url="http://idx/dl/1.torrent" length="61000000" type="application/x-bittorrent"/>
  <torznab:attr name="seeders" value="12"/>
  <torznab:attr name="infohash" value="ABCDEF"/>
  <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:ABCDEF&amp;dn=x"/>
</item>
<item><title><![CDATA[Other & Co]]></title><link>http://idx/dl/2.torrent</link></item>
<item><title>no link</title></item>
</channel></rss>"#;

    #[test]
    fn parses_items_preferring_magnets() {
        let items = parse_feed(FEED).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url, "magnet:?xt=urn:btih:ABCDEF&dn=x");
        assert_eq!(items[0].info_hash.as_deref(), Some("abcdef"));
        assert_eq!(
            (items[0].size_bytes, items[0].seeders),
            (Some(61_000_000), Some(12))
        );
        assert_eq!(items[1].title, "Other & Co");
        assert_eq!(items[1].url, "http://idx/dl/2.torrent");
    }

    #[test]
    fn detects_error_documents() {
        assert_eq!(
            torznab_error(
                r#"<?xml version="1.0"?><error code="100" description="Invalid API Key"/>"#
            )
            .as_deref(),
            Some("Invalid API Key")
        );
        assert_eq!(torznab_error(FEED), None);
    }
}
