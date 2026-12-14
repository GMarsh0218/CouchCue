//! Validate magnet links without altering tracker or other supplied parameters.

use std::collections::HashMap;

use data_encoding::BASE32;
use serde::{Deserialize, Serialize};
use url::form_urlencoded;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedMagnet {
    pub hash: String,
    pub magnet_uri: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MagnetHashes {
    pub v1: Option<String>,
    pub v2: Option<String>,
}

impl MagnetHashes {
    pub fn primary(&self) -> Option<&str> {
        self.v1.as_deref().or(self.v2.as_deref())
    }

    pub fn to_map(&self) -> HashMap<String, String> {
        let mut m = HashMap::new();
        if let Some(v1) = &self.v1 {
            m.insert("v1".to_string(), v1.clone());
        }
        if let Some(v2) = &self.v2 {
            m.insert("v2".to_string(), v2.clone());
        }
        m
    }
}

/// Parses and strictly validates magnet URI `xt` identities (v1 hex/base32 and/or v2 btmh).
pub fn parse_magnet_identities(uri: &str, max_len: usize) -> Result<MagnetHashes, &'static str> {
    if uri.len() > max_len || uri.chars().any(|c| (c as u32) < 32 || (c as u32) == 127) {
        return Err("Invalid magnet link.");
    }
    let trimmed = uri.trim();
    // Strict scheme/netloc/path/fragment checks matching urllib.parse.urlparse.
    let colon = trimmed.find(':').ok_or("Paste a valid magnet link.")?;
    let scheme = &trimmed[..colon];
    if !scheme.eq_ignore_ascii_case("magnet") {
        return Err("Paste a valid magnet link.");
    }
    let after_colon = &trimmed[colon + 1..];
    if after_colon.starts_with("//") || after_colon.contains('#') {
        return Err("Paste a valid magnet link.");
    }
    let query = after_colon
        .strip_prefix('?')
        .ok_or("The magnet link needs a valid BitTorrent info hash.")?;

    let mut hashes = MagnetHashes::default();
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if k != "xt" {
            continue;
        }
        let lower = v.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("urn:btih:") {
            if hashes.v1.is_some() {
                return Err("The magnet link needs a valid BitTorrent info hash.");
            }
            let hex_val = if rest.len() == 32
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
            {
                let upper = rest.to_ascii_uppercase();
                let decoded = BASE32
                    .decode(upper.as_bytes())
                    .map_err(|_| "The magnet link needs a valid BitTorrent info hash.")?;
                hex::encode(decoded)
            } else if rest.len() == 40 && rest.bytes().all(|b| b.is_ascii_hexdigit()) {
                rest.to_string()
            } else {
                return Err("The magnet link needs a valid BitTorrent info hash.");
            };
            hashes.v1 = Some(hex_val);
        } else if let Some(rest) = lower.strip_prefix("urn:btmh:") {
            if hashes.v2.is_some() {
                return Err("The magnet link needs a valid BitTorrent info hash.");
            }
            let Some(sha256_hex) = rest.strip_prefix("1220") else {
                return Err("The magnet link needs a valid BitTorrent info hash.");
            };
            if sha256_hex.len() != 64 || !sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("The magnet link needs a valid BitTorrent info hash.");
            }
            hashes.v2 = Some(sha256_hex.to_string());
        }
    }

    if hashes.v1.is_none() && hashes.v2.is_none() {
        return Err("The magnet link needs a valid BitTorrent info hash.");
    }
    Ok(hashes)
}

/// Validates a manual TV magnet, retaining its original parameters and v1 compatibility.
pub fn tv_magnet(uri: &str, _display_name: &str) -> Result<ValidatedMagnet, String> {
    if uri.len() > 3500 || uri.chars().any(|c| (c as u32) < 32) {
        return Err("Paste a valid magnet link (up to 3500 characters).".to_string());
    }
    let trimmed = uri.trim();
    let hashes = parse_magnet_identities(trimmed, 3500).map_err(str::to_string)?;
    let primary = hashes
        .primary()
        .ok_or_else(|| "The magnet link needs a valid BitTorrent info hash.".to_string())?;
    Ok(ValidatedMagnet {
        hash: primary.to_ascii_uppercase(),
        magnet_uri: trimmed.to_string(),
    })
}

/// Validates a Prowlarr magnet URL (up to 16384 chars, no control or DEL chars).
pub fn is_valid_prowlarr_magnet(uri: &str) -> bool {
    parse_magnet_identities(uri, 16384).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_v1_hex_base32_and_v2_magnets() {
        let hex40 = "a".repeat(40);
        let uri = format!("magnet:?xt=urn:btih:{hex40}&dn=Show&tr=udp%3A%2F%2Ftracker.test%3A80");
        let res = tv_magnet(&uri, "Show").unwrap();
        assert_eq!(res.hash, hex40.to_ascii_uppercase());
        assert_eq!(res.magnet_uri, uri);

        let b32 = BASE32.encode(&[0xab; 20]);
        let uri_b32 = format!("magnet:?xt=urn:btih:{b32}");
        let res_b32 = tv_magnet(&uri_b32, "Show").unwrap();
        assert_eq!(res_b32.hash, "AB".repeat(20));

        let v2 = "f".repeat(64);
        let uri_v2 = format!("magnet:?xt=urn:btmh:1220{v2}");
        let res_v2 = tv_magnet(&uri_v2, "Show").unwrap();
        assert_eq!(res_v2.hash, v2.to_ascii_uppercase());
    }

    #[test]
    fn rejects_invalid_and_duplicate_identities() {
        let h1 = "a".repeat(40);
        let h2 = "b".repeat(40);
        assert!(tv_magnet(&format!("magnet:?xt=urn:btih:{h1}&xt=urn:btih:{h2}"), "").is_err());
        assert!(tv_magnet("http://example.com", "").is_err());
        assert!(tv_magnet("magnet://host/?xt=urn:btih:aaaa", "").is_err());
        assert!(tv_magnet(&format!("magnet:?xt=urn:btih:{h1}#frag"), "").is_err());
        assert!(tv_magnet("magnet:?xt=urn:btih:short", "").is_err());
    }
}
