use std::fmt;
use std::str::FromStr;

/// A MusicBrainz identifier: a lowercase, hyphenated UUID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mbid(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid MusicBrainz id: {0:?}")]
pub struct MbidError(String);

impl Mbid {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Mbid {
    type Err = MbidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
        let lower = s.trim().to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('-').collect();
        let valid = parts.len() == GROUPS.len()
            && parts.iter().zip(GROUPS).all(|(part, len)| {
                part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit())
            });
        if valid {
            Ok(Self(lower))
        } else {
            Err(MbidError(s.to_owned()))
        }
    }
}

impl fmt::Display for Mbid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalises_case() {
        let id: Mbid = "A74B1B7F-71A5-4011-9441-D0B5E4122711".parse().unwrap();
        assert_eq!(id.as_str(), "a74b1b7f-71a5-4011-9441-d0b5e4122711");
    }

    #[test]
    fn rejects_malformed_ids() {
        for bad in [
            "",
            "not-a-uuid",
            "a74b1b7f71a540119441d0b5e4122711",
            "g74b1b7f-71a5-4011-9441-d0b5e4122711",
        ] {
            assert!(bad.parse::<Mbid>().is_err(), "{bad} should be rejected");
        }
    }
}
