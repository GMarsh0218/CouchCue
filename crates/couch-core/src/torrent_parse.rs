//! Strict bencode parser for inspecting `.torrent` files (v1, v2, and hybrid).
//!
//! Extracts v1/v2 info hashes, exact relative file paths, multi-file flag,
//! private flag, name, trackers, and web seeds without depending on external C libs.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use sha1::{Digest as Sha1Digest, Sha1};
use sha2::{Digest as Sha2Digest, Sha256};

use crate::errors::TorrentError;

#[derive(Clone, Debug)]
pub struct ParsedTorrentMeta {
    pub hashes: HashMap<String, String>,
    pub name: String,
    pub is_multi_file: bool,
    pub private: bool,
    pub total_size: u64,
    pub relative_files: Vec<PathBuf>,
    pub trackers: Vec<String>,
    pub web_seeds: Vec<String>,
}

impl ParsedTorrentMeta {
    pub fn primary_id(&self) -> Option<&str> {
        self.hashes
            .get("v1")
            .or_else(|| self.hashes.get("v2"))
            .map(String::as_str)
    }

    /// Returns the output folder to pass to `librqbit` so multi-file torrents stay inside
    /// `<base>/<name>/...` (matching libtorrent's standard save_path layout).
    pub fn rqbit_output_folder(&self, base_dir: &Path) -> PathBuf {
        if self.is_multi_file && is_safe_single_component(&self.name) {
            base_dir.join(&self.name)
        } else {
            base_dir.to_path_buf()
        }
    }
}

pub fn is_safe_single_component(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

#[derive(Debug)]
enum BVal<'a> {
    Bytes(&'a [u8]),
    Int(i64),
    List(Vec<BVal<'a>>),
    Dict(Vec<(&'a [u8], BVal<'a>, usize, usize)>),
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn parse(&mut self) -> Result<BVal<'a>, TorrentError> {
        if self.depth > 64 {
            return Err(TorrentError::new("Invalid torrent source."));
        }
        let &b = self
            .data
            .get(self.pos)
            .ok_or_else(|| TorrentError::new("Invalid torrent source."))?;
        match b {
            b'i' => {
                self.pos += 1;
                let end = self.data[self.pos..]
                    .iter()
                    .position(|&c| c == b'e')
                    .ok_or_else(|| TorrentError::new("Invalid torrent source."))?;
                let s = std::str::from_utf8(&self.data[self.pos..self.pos + end])
                    .map_err(|_| TorrentError::new("Invalid torrent source."))?;
                let val: i64 = s
                    .parse()
                    .map_err(|_| TorrentError::new("Invalid torrent source."))?;
                self.pos += end + 1;
                Ok(BVal::Int(val))
            }
            b'l' => {
                self.pos += 1;
                self.depth += 1;
                let mut items = Vec::new();
                while self.pos < self.data.len() && self.data[self.pos] != b'e' {
                    items.push(self.parse()?);
                }
                if self.pos >= self.data.len() || self.data[self.pos] != b'e' {
                    return Err(TorrentError::new("Invalid torrent source."));
                }
                self.pos += 1;
                self.depth -= 1;
                Ok(BVal::List(items))
            }
            b'd' => {
                self.pos += 1;
                self.depth += 1;
                let mut entries = Vec::new();
                while self.pos < self.data.len() && self.data[self.pos] != b'e' {
                    let key = self.parse_bytes()?;
                    let val_start = self.pos;
                    let val = self.parse()?;
                    let val_end = self.pos;
                    entries.push((key, val, val_start, val_end));
                }
                if self.pos >= self.data.len() || self.data[self.pos] != b'e' {
                    return Err(TorrentError::new("Invalid torrent source."));
                }
                self.pos += 1;
                self.depth -= 1;
                Ok(BVal::Dict(entries))
            }
            b'0'..=b'9' => Ok(BVal::Bytes(self.parse_bytes()?)),
            _ => Err(TorrentError::new("Invalid torrent source.")),
        }
    }

    fn parse_bytes(&mut self) -> Result<&'a [u8], TorrentError> {
        let colon = self.data[self.pos..]
            .iter()
            .position(|&c| c == b':')
            .ok_or_else(|| TorrentError::new("Invalid torrent source."))?;
        let len_str = std::str::from_utf8(&self.data[self.pos..self.pos + colon])
            .map_err(|_| TorrentError::new("Invalid torrent source."))?;
        let len: usize = len_str
            .parse()
            .map_err(|_| TorrentError::new("Invalid torrent source."))?;
        self.pos += colon + 1;
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| TorrentError::new("Invalid torrent source."))?;
        if end > self.data.len() {
            return Err(TorrentError::new("Invalid torrent source."));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
}

fn dict_get<'a, 'b>(
    entries: &'b [(&'a [u8], BVal<'a>, usize, usize)],
    key: &[u8],
) -> Option<(&'b BVal<'a>, usize, usize)> {
    entries
        .iter()
        .find(|(k, _, _, _)| *k == key)
        .map(|(_, v, s, e)| (v, *s, *e))
}

fn collect_v2_files(
    prefix: &Path,
    entries: &[(&[u8], BVal<'_>, usize, usize)],
    out: &mut Vec<PathBuf>,
    total_size: &mut u64,
) -> Result<(), TorrentError> {
    for (k, v, _, _) in entries {
        if *k == b"" {
            if let BVal::Dict(meta) = v {
                if let Some((BVal::Int(len), _, _)) = dict_get(meta, b"length") {
                    if *len >= 0 {
                        *total_size = total_size.saturating_add(*len as u64);
                        out.push(prefix.to_path_buf());
                    }
                }
            }
        } else {
            let seg =
                std::str::from_utf8(k).map_err(|_| TorrentError::new("Invalid torrent source."))?;
            if !is_safe_single_component(seg) {
                return Err(TorrentError::new("Invalid torrent source."));
            }
            let next = prefix.join(seg);
            if let BVal::Dict(sub) = v {
                collect_v2_files(&next, sub, out, total_size)?;
            }
        }
    }
    Ok(())
}

/// Parses `.torrent` bencoded bytes and extracts hashes, file layout, trackers, and flags.
pub fn parse_torrent_bytes(data: &[u8]) -> Result<ParsedTorrentMeta, TorrentError> {
    if data.is_empty() || data.len() > 10 * 1024 * 1024 {
        return Err(TorrentError::new("Invalid torrent file."));
    }
    let mut parser = Parser {
        data,
        pos: 0,
        depth: 0,
    };
    let root = parser.parse()?;
    let BVal::Dict(top) = root else {
        return Err(TorrentError::new("Invalid torrent source."));
    };

    let Some((BVal::Dict(info), info_start, info_end)) = dict_get(&top, b"info") else {
        return Err(TorrentError::new("Invalid torrent source."));
    };
    let info_bytes = &data[info_start..info_end];

    let has_v1 = dict_get(info, b"pieces").is_some();
    let has_v2 = matches!(dict_get(info, b"meta version"), Some((BVal::Int(2), _, _)))
        || dict_get(info, b"file tree").is_some();

    let mut hashes = HashMap::new();
    if has_v1 || !has_v2 {
        let digest = <Sha1 as Sha1Digest>::digest(info_bytes);
        hashes.insert("v1".to_string(), hex::encode(digest));
    }
    if has_v2 {
        let digest = <Sha256 as Sha2Digest>::digest(info_bytes);
        hashes.insert("v2".to_string(), hex::encode(digest));
    }
    if hashes.is_empty() {
        return Err(TorrentError::new("Torrent has no supported info hash."));
    }

    let private = matches!(dict_get(info, b"private"), Some((BVal::Int(1), _, _)));
    let mut relative_files = Vec::new();
    let mut total_size: u64 = 0;
    let name;
    let is_multi_file;

    if hashes.contains_key("v1") {
        // Use the same encoding detection and file layout as the storage backend.
        // In particular, a legacy name/path is not necessarily UTF-8.
        let invalid = || TorrentError::new("Invalid torrent source.");
        let raw = librqbit::torrent_from_bytes(data)
            .map_err(|_| invalid())?
            .info
            .data;
        // librqbit computes piece counts from these values during validation.
        let length = match (&raw.files, raw.length) {
            (Some(files), None) => files
                .iter()
                .try_fold(0u64, |sum, file| sum.checked_add(file.length))
                .ok_or_else(invalid)?,
            (None, Some(len)) => len,
            _ => return Err(invalid()),
        };
        if raw.piece_length == 0 || length.div_ceil(raw.piece_length as u64) > u32::MAX as u64 {
            return Err(invalid());
        }
        let layout = raw.validate().map_err(|_| invalid())?;
        name = layout.name().unwrap_or_default().into_owned();
        is_multi_file = layout.info().files.is_some();
        let mut prefix = PathBuf::new();
        if is_multi_file && is_safe_single_component(&name) {
            prefix.push(&name);
        }
        for file in layout.iter_file_details() {
            if file.attrs().padding {
                continue;
            }
            let mut rel = prefix.clone();
            for segment in file.filename.iter_components() {
                if !is_safe_single_component(&segment) {
                    return Err(invalid());
                }
                rel.push(segment.as_ref());
            }
            total_size = total_size.checked_add(file.len).ok_or_else(invalid)?;
            relative_files.push(rel);
        }
    } else if let Some((BVal::Dict(tree), _, _)) = dict_get(info, b"file tree") {
        name = match dict_get(info, b"name") {
            Some((BVal::Bytes(bytes), _, _)) => std::str::from_utf8(bytes)
                .map_err(|_| TorrentError::new("Invalid torrent source."))?
                .to_string(),
            _ => String::new(),
        };
        let root_prefix = if is_safe_single_component(&name) {
            PathBuf::from(&name)
        } else {
            PathBuf::new()
        };
        collect_v2_files(&root_prefix, tree, &mut relative_files, &mut total_size)?;
        is_multi_file = relative_files.len() >= 2;
    } else {
        return Err(TorrentError::new("Invalid torrent source."));
    }

    let mut trackers = Vec::new();
    if let Some((BVal::List(tiers), _, _)) = dict_get(&top, b"announce-list") {
        for tier in tiers {
            if let BVal::List(urls) = tier {
                for u in urls {
                    if let BVal::Bytes(b) = u {
                        if let Ok(s) = std::str::from_utf8(b) {
                            if !s.is_empty() && !trackers.iter().any(|t| t == s) {
                                trackers.push(s.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some((BVal::Bytes(b), _, _)) = dict_get(&top, b"announce") {
        if let Ok(s) = std::str::from_utf8(b) {
            if !s.is_empty() && !trackers.iter().any(|t| t == s) {
                trackers.insert(0, s.to_string());
            }
        }
    }

    let mut web_seeds = Vec::new();
    for key in [b"url-list".as_slice(), b"httpseeds".as_slice()] {
        if let Some((val, _, _)) = dict_get(&top, key) {
            match val {
                BVal::Bytes(b) => {
                    if let Ok(s) = std::str::from_utf8(b) {
                        web_seeds.push(s.to_string());
                    }
                }
                BVal::List(list) => {
                    for item in list {
                        if let BVal::Bytes(b) = item {
                            if let Ok(s) = std::str::from_utf8(b) {
                                web_seeds.push(s.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Ok(ParsedTorrentMeta {
        hashes,
        name,
        is_multi_file,
        private,
        total_size,
        relative_files,
        trackers,
        web_seeds,
    })
}

/// Extracts a valid `.torrent` bencoded document from a libtorrent fastresume blob
/// created with `save_info_dict` (used when migrating existing magnet downloads from
/// the previous Python/libtorrent engine).
pub fn extract_torrent_from_libtorrent_resume(resume_bytes: &[u8]) -> Option<Vec<u8>> {
    if resume_bytes.is_empty() || resume_bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut parser = Parser {
        data: resume_bytes,
        pos: 0,
        depth: 0,
    };
    let BVal::Dict(top) = parser.parse().ok()? else {
        return None;
    };
    let (BVal::Dict(_), info_start, info_end) = dict_get(&top, b"info")? else {
        return None;
    };

    // Assemble canonical `.torrent` dict with keys in strict lexicographical order:
    // `announce-list`, `httpseeds`, `info`, `url-list`.
    let mut out = Vec::with_capacity((info_end - info_start) + 256);
    out.push(b'd');

    if let Some((BVal::List(tiers), _, _)) = dict_get(&top, b"trackers") {
        let mut encoded_tiers = Vec::new();
        for tier in tiers {
            if let BVal::List(urls) = tier {
                let mut valid_urls: Vec<&[u8]> = Vec::new();
                for u in urls {
                    if let BVal::Bytes(b) = u {
                        if !b.is_empty() {
                            valid_urls.push(b);
                        }
                    }
                }
                if !valid_urls.is_empty() {
                    encoded_tiers.push(valid_urls);
                }
            }
        }
        if !encoded_tiers.is_empty() {
            out.extend_from_slice(b"13:announce-listl");
            for tier in encoded_tiers {
                out.push(b'l');
                for u in tier {
                    out.extend_from_slice(u.len().to_string().as_bytes());
                    out.push(b':');
                    out.extend_from_slice(u);
                }
                out.push(b'e');
            }
            out.push(b'e');
        }
    }

    if let Some((val, s, e)) = dict_get(&top, b"httpseeds") {
        if matches!(val, BVal::List(_) | BVal::Bytes(_)) {
            out.extend_from_slice(b"9:httpseeds");
            out.extend_from_slice(&resume_bytes[s..e]);
        }
    }

    out.extend_from_slice(b"4:info");
    out.extend_from_slice(&resume_bytes[info_start..info_end]);

    if let Some((val, s, e)) = dict_get(&top, b"url-list") {
        if matches!(val, BVal::List(_) | BVal::Bytes(_)) {
            out.extend_from_slice(b"8:url-list");
            out.extend_from_slice(&resume_bytes[s..e]);
        }
    }

    out.push(b'e');

    // Verify the synthesized `.torrent` is structurally valid before accepting it.
    parse_torrent_bytes(&out).ok()?;
    Some(out)
}
