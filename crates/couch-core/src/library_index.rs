//! Read-only, bounded snapshots of the configured film and series libraries.
use crate::{media_libraries::discover_libraries, torrent_engine::DownloadOptions};
use parking_lot::Mutex;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Clone, PartialEq, Eq)]
struct Roots {
    movies: String,
    tv: String,
    discover_media_servers: bool,
}

pub struct LibraryIndex {
    roots: Roots,
    snapshot: Option<(Instant, String, Arc<Index>)>,
    scanning: bool,
}

impl LibraryIndex {
    pub fn new(options: &DownloadOptions, discover_media_servers: bool) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            roots: Roots {
                movies: options.movies_folder.clone(),
                tv: options.tv_folder.clone(),
                discover_media_servers,
            },
            snapshot: None,
            scanning: false,
        }))
    }

    pub fn discovers_media_servers(&self) -> bool {
        self.roots.discover_media_servers
    }

    pub fn update(&mut self, options: &DownloadOptions) {
        if self.roots.movies != options.movies_folder || self.roots.tv != options.tv_folder {
            self.roots.movies.clone_from(&options.movies_folder);
            self.roots.tv.clone_from(&options.tv_folder);
            self.snapshot = None;
        }
    }

    pub fn query(cache: &Arc<Mutex<Self>>, refresh: bool, items: Option<Vec<Item>>) -> Value {
        let mut state = cache.lock();
        let ttl = Duration::from_secs(if refresh { 15 } else { 300 });
        if !state.scanning
            && state
                .snapshot
                .as_ref()
                .is_none_or(|(time, ..)| time.elapsed() >= ttl)
        {
            state.scanning = true;
            let cache = cache.clone();
            let mut roots = state.roots.clone();
            tokio::spawn(async move {
                // If settings change mid-walk, discard the obsolete result and scan the new roots.
                loop {
                    let current = roots.clone();
                    let index = tokio::task::spawn_blocking(move || scan(current))
                        .await
                        .unwrap_or_else(|_| Index {
                            incomplete: true,
                            ..Index::default()
                        });
                    let mut state = cache.lock();
                    if roots == state.roots {
                        state.snapshot = Some((
                            Instant::now(),
                            chrono::Utc::now().to_rfc3339(),
                            Arc::new(index),
                        ));
                        state.scanning = false;
                        break;
                    }
                    roots = state.roots.clone();
                }
            });
        }
        let mut result = json!({
            "ready": state.snapshot.is_some(),
            "scanning": state.scanning,
            "scannedAt": state.snapshot.as_ref().map(|(_, at, _)| at),
        });
        let index = state
            .snapshot
            .as_ref()
            .map(|(_, _, index)| index.clone())
            .unwrap_or_default();
        drop(state);
        if let Some(items) = items {
            let mut matches = json!({});
            for item in items {
                if let Some(found) = index.find(&item) {
                    matches[&item.key] = found;
                }
            }
            result["matches"] = matches;
        } else {
            result["movieCount"] = json!(index.movies);
            result["showCount"] = json!(index.entries.len() - index.movies);
            result["warnings"] = if index.incomplete {
                json!(["Some library items could not be checked. Check the folders in Settings."])
            } else {
                json!([])
            };
        }
        result
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub items: Vec<Item>,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Item {
    key: String,
    kind: String,
    title: String,
    year: Option<u32>,
    imdb_id: Option<String>,
    tmdb_id: Option<Value>,
    tvdb_id: Option<Value>,
    season_number: Option<u32>,
}

fn numeric_id(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| *n > 0)
}

impl Request {
    pub fn valid(&self) -> bool {
        let mut keys = HashSet::new();
        self.items.len() <= 100
            && self.items.iter().all(|i| {
                !i.key.trim().is_empty()
                    && i.key.len() <= 256
                    && keys.insert(&i.key)
                    && !i.title.trim().is_empty()
                    && i.title.len() <= 1024
                    && (i.kind == "tv"
                        || (i.kind == "movie" && i.season_number.is_none() && i.tvdb_id.is_none()))
                    && i.year.is_none_or(|y| (1000..=9999).contains(&y))
                    && i.imdb_id.as_deref().is_none_or(valid_imdb)
                    && [&i.tmdb_id, &i.tvdb_id]
                        .into_iter()
                        .flatten()
                        .all(|v| numeric_id(v).is_some())
            })
    }
}

fn valid_imdb(s: &str) -> bool {
    s.strip_prefix("tt")
        .is_some_and(|n| !n.is_empty() && n.len() <= 16 && n.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default, Hash, PartialEq, Eq)]
struct Identity {
    tv: bool,
    title: String,
    year: Option<u32>,
    ids: [Option<String>; 3],
}
#[derive(Default)]
struct Episodes {
    seasons: BTreeSet<u32>,
    unnumbered: bool,
}
#[derive(Default)]
struct Index {
    entries: HashMap<Arc<Identity>, Episodes>,
    titles: HashMap<String, Vec<Arc<Identity>>>,
    providers: [HashMap<String, Vec<Arc<Identity>>>; 3],
    movies: usize,
    incomplete: bool,
}

impl Index {
    fn find(&self, item: &Item) -> Option<Value> {
        let tv = item.kind == "tv";
        let title = normalize(&item.title);
        let ids = [
            item.imdb_id.clone(),
            item.tmdb_id
                .as_ref()
                .and_then(numeric_id)
                .map(|n| n.to_string()),
            item.tvdb_id
                .as_ref()
                .and_then(numeric_id)
                .map(|n| n.to_string()),
        ];
        let mut owned = Episodes::default();
        let mut reason = None;
        // Limit each request to candidates sharing a title or provider ID.
        let by_id = ids
            .iter()
            .zip(&self.providers)
            .filter_map(|(id, map)| map.get(id.as_ref()?));
        let candidates = by_id.chain(self.titles.get(&title)).flatten();
        for entry in candidates {
            let episodes = &self.entries[entry];
            if entry.tv != tv {
                continue;
            }
            let mut common = ids
                .iter()
                .zip(&entry.ids)
                .filter_map(|(a, b)| a.as_ref().zip(b.as_ref()))
                .peekable();
            if common.peek().is_some() {
                if common.any(|(a, b)| a != b) {
                    continue;
                }
                if reason != Some("id") {
                    owned = Episodes::default();
                }
                reason = Some("id");
            } else {
                if reason == Some("id") || title.is_empty() || entry.title != title {
                    continue;
                }
                if tv {
                    if entry.year.zip(item.year).is_some_and(|(a, b)| a != b)
                        || (entry.year.is_none() && title.chars().count() < 3)
                    {
                        continue;
                    }
                    reason = Some("title");
                } else {
                    if entry.year.is_none() || entry.year != item.year {
                        continue;
                    }
                    reason = Some("titleYear");
                }
            }
            owned.seasons.extend(&episodes.seasons);
            owned.unnumbered |= episodes.unnumbered;
        }
        Some(json!({
            "kind": item.kind,
            "inLibrary": true,
            "seasons": owned.seasons,
            "hasUnnumberedEpisodes": owned.unnumbered,
            "matchReason": reason?,
        }))
    }
}

fn normalize(s: &str) -> String {
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .replace('&', " and ")
        .replace(['\'', '’'], "")
        .replace(|c: char| !c.is_alphanumeric(), " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

static ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\[{](imdb|tmdb|tvdb)(?:id)?-(tt[0-9]+|[0-9]+)[\]}]|\((tt[0-9]+)\)").unwrap()
});
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[12][0-9]{3}\b").unwrap());
static RELEASE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._-])(?:2160p|1080[pi]|720p|480p|4k|uhd|bluray|blu-ray|web[- .]?dl|webrip|hdtv|dvdrip|[xh]\.?26[45]|hevc|av1|remux|hdr10?)\b.*|\[[^\]]*\]|\{[^}]*\}|\(tt[0-9]+\)").unwrap()
});
static SEASON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:season[ ._-]*|s)([0-9]{1,4})$").unwrap());
static EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._-])(?:s([0-9]{1,4})e|([0-9]{1,3})x)[0-9]{1,4}(?:$|[^0-9])").unwrap()
});

impl Identity {
    fn set_id(&mut self, provider: &str, value: &str) {
        match provider {
            "imdb" if valid_imdb(value) => self.ids[0] = Some(value.into()),
            "tmdb" | "tvdb" if self.tv || provider == "tmdb" => {
                if let Ok(n) = value.parse::<u64>() {
                    self.ids[if provider == "tmdb" { 1 } else { 2 }] = Some(n.to_string());
                }
            }
            _ => {}
        }
    }
    fn tags(&mut self, name: &str) {
        for cap in ID.captures_iter(name) {
            if let Some(id) = cap.get(3) {
                self.set_id("imdb", &id.as_str().to_ascii_lowercase());
            } else {
                self.set_id(&cap[1].to_ascii_lowercase(), &cap[2].to_ascii_lowercase());
            }
        }
    }
    fn named(name: &str, tv: bool) -> Self {
        let mut entry = Self {
            tv,
            ..Self::default()
        };
        entry.tags(name);
        let clean = ID.replace_all(name, " ").replace('_', " ");
        let year = YEAR
            .find_iter(&clean)
            .filter(|m| !normalize(&clean[..m.start()]).is_empty())
            .last();
        let base = if let Some(m) = year {
            entry.year = m.as_str().parse().ok();
            &clean[..m.start()]
        } else {
            &clean
        };
        entry.title = normalize(&RELEASE.replace_all(base, " "));
        entry
    }

    fn sidecar(&mut self, path: &Path) {
        const LIMIT: u64 = 128 * 1024;
        let Ok(meta) = path.symlink_metadata() else {
            return;
        };
        if !meta.is_file() || meta.len() > LIMIT {
            return;
        }
        let Ok(file) = fs::File::open(path) else {
            return;
        };
        let mut xml = String::new();
        if file.take(LIMIT + 1).read_to_string(&mut xml).is_err() || xml.len() > LIMIT as usize {
            return;
        }
        let Ok(doc) = roxmltree::Document::parse(&xml) else {
            return;
        };
        for node in doc.root_element().children().filter(|n| n.is_element()) {
            let provider = match node.tag_name().name() {
                "uniqueid" => node.attribute("type").unwrap_or(""),
                "id" => "imdb",
                name => name.trim_end_matches("id"),
            };
            self.set_id(provider, node.text().unwrap_or("").trim());
        }
    }
}

fn season(name: &str) -> Option<u32> {
    if name.eq_ignore_ascii_case("specials") {
        return Some(0);
    }
    SEASON.captures(name)?[1].parse().ok()
}

fn identify(root: &Path, file: &Path, tv: bool) -> (Identity, Option<u32>) {
    let stem = file.file_stem().unwrap().to_string_lossy();
    let parent = file.parent().unwrap();
    let folder = parent.file_name().unwrap_or_default().to_string_lossy();
    let episode = EPISODE.captures(&stem);
    let number = season(&folder).or_else(|| {
        episode
            .as_ref()
            .and_then(|c| c.get(1).or_else(|| c.get(2))?.as_str().parse().ok())
    });
    let dir = if tv && season(&folder).is_some() && parent != root {
        parent.parent().unwrap()
    } else {
        parent
    };
    let filename = if tv {
        episode
            .as_ref()
            .map_or(stem.as_ref(), |c| &stem[..c.get(0).unwrap().start()])
    } else {
        &stem
    };
    let mut entry = Identity::named(filename, tv);
    if dir != root {
        let mut named = Identity::named(&dir.file_name().unwrap_or_default().to_string_lossy(), tv);
        if tv || named.year.is_some() || named.ids.iter().any(Option::is_some) {
            named.tags(&stem);
            entry = named;
        }
        entry.sidecar(&dir.join(if tv { "tvshow.nfo" } else { "movie.nfo" }));
    }
    if !tv {
        entry.sidecar(&file.with_extension("nfo"));
    }
    (entry, number)
}

fn walk(index: &mut Index, root: &Path, dir: &Path, tv: bool, depth: usize, left: &mut usize) {
    if depth > 8 || *left == 0 {
        index.incomplete = true;
        return;
    }
    let Ok(children) = fs::read_dir(dir) else {
        index.incomplete = true;
        return;
    };
    for child in children {
        if *left == 0 {
            index.incomplete = true;
            break;
        }
        *left -= 1;
        let Ok(child) = child else {
            index.incomplete = true;
            continue;
        };
        let Ok(kind) = child.file_type() else {
            index.incomplete = true;
            continue;
        };
        // Junctions and other Windows reparse points may redirect outside the library.
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE_POINT: u32 = 0x400;
            if kind.is_dir()
                && !child
                    .metadata()
                    .is_ok_and(|meta| meta.file_attributes() & REPARSE_POINT == 0)
            {
                continue;
            }
        }
        let path = child.path();
        if kind.is_dir() {
            if !child.file_name().eq_ignore_ascii_case(".couchcue-staging") {
                walk(index, root, &path, tv, depth + 1, left);
            }
        } else if kind.is_file()
            && matches!(
                path.extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "mkv" | "mp4" | "m4v" | "avi" | "mov" | "wmv" | "ts" | "m2ts" | "webm" | "iso"
            )
        {
            let (entry, number) = identify(root, &path, tv);
            let episodes = index.entries.entry(Arc::new(entry)).or_default();
            if tv {
                if let Some(n) = number {
                    episodes.seasons.insert(n);
                } else {
                    episodes.unnumbered = true;
                }
            }
        }
    }
}

fn scan(roots: Roots) -> Index {
    let mut index = Index::default();
    let mut paths = vec![(roots.movies, false), (roots.tv, true)];
    if roots.discover_media_servers {
        let servers = discover_libraries();
        index.incomplete = !servers.warnings.is_empty();
        for item in servers.items {
            paths.push((item.path, item.kind == "tvFolder"));
        }
    }
    let mut seen = HashSet::new();
    let mut left = 50_000;
    for (path, tv) in paths {
        if path.is_empty() || !seen.insert((path.clone(), tv)) {
            continue;
        }
        let path = PathBuf::from(path);
        if path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".couchcue-staging"))
            || path.is_symlink()
        {
            continue;
        }
        walk(&mut index, &path, &path, tv, 0, &mut left);
    }
    for entry in index.entries.keys() {
        index.movies += usize::from(!entry.tv);
        index
            .titles
            .entry(entry.title.clone())
            .or_default()
            .push(entry.clone());
        for (id, map) in entry.ids.iter().zip(&mut index.providers) {
            if let Some(id) = id {
                map.entry(id.clone()).or_default().push(entry.clone());
            }
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn matches_only_owned_titles_and_collects_seasons() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for file in [
            "films/Café & Tea (2020)/film.MKV",
            "films/It.mp4",
            "films/Original.1999.1080p.x264.m4v",
            "films/.couchcue-staging/Staged (2022).avi",
            "films/Empty (2000)/cover.jpg",
            "films/Other [tmdbid-42].iso",
            "films/Another (tt12345).mov",
            "shows/History (2020) {tvdb-56}/Season 01/pilot.ts",
            "shows/History (2020) {tvdb-56}/Season 1/next.m2ts",
            "shows/History (2020) {tvdb-56}/Specials/a.webm",
            "shows/History (2020) {tvdb-56}/S03/a.wmv",
            "shows/History (2020) {tvdb-56}/show.S02E01.avi",
            "shows/History (2020) {tvdb-56}/show.4x02.mp4",
            "shows/History (2020) {tvdb-56}/bonus.mkv",
            "shows/Up/Season 1/a.mp4",
        ] {
            fixture(root, file, "original");
        }
        let xml = r#"<movie><uniqueid type="imdb">tt98765</uniqueid></movie>"#;
        fixture(root, "films/Original.1999.1080p.x264.nfo", xml);
        fixture(
            root,
            "films/It.nfo",
            &format!(
                "<movie><imdbid>tt999</imdbid></movie>{}",
                " ".repeat(128 * 1024)
            ),
        );
        let index = scan(Roots {
            movies: root.join("films").display().to_string(),
            tv: root.join("shows").display().to_string(),
            discover_media_servers: false,
        });
        assert_eq!(index.movies, 5);
        let find = |mut value: Value| {
            value["key"] = json!("test");
            index.find(&serde_json::from_value(value).unwrap())
        };
        assert!(find(json!({"kind":"movie","title":"Cafe and Tea","year":2020})).is_some());
        assert!(find(json!({"kind":"movie","title":"Original","year":2001})).is_none());
        assert!(find(json!({"kind":"movie","title":"It","year":2017,"imdbId":"tt999"})).is_none());
        for id in ["tt98765", "tt12345"] {
            assert_eq!(
                find(json!({"kind":"movie","title":"Alias","imdbId":id})).unwrap()["matchReason"],
                "id"
            );
        }
        assert!(find(json!({"kind":"movie","title":"Alias","tmdbId":42})).is_some());
        assert!(find(json!({"kind":"tv","title":"Up"})).is_none());
        assert!(find(json!({"kind":"tv","title":"History","year":2019})).is_none());
        let show = find(json!({"kind":"tv","title":"Alias","tvdbId":"56"})).unwrap();
        assert_eq!(show["seasons"], json!([0, 1, 2, 3, 4]));
        assert_eq!(show["hasUnnumberedEpisodes"], true);
        assert_eq!(
            fs::read_to_string(root.join("films/Original.1999.1080p.x264.nfo")).unwrap(),
            xml
        );
        assert_eq!(
            fs::read_to_string(root.join("films/It.mp4")).unwrap(),
            "original"
        );
        assert_eq!(fs::read_dir(root.join("films")).unwrap().count(), 9);
    }

    #[tokio::test]
    async fn cold_queries_return_immediately_and_refresh_is_throttled() {
        let cache = LibraryIndex::new(&DownloadOptions::default(), false);
        for _ in 0..3 {
            let cold = LibraryIndex::query(&cache, true, None);
            assert_eq!(cold["scanning"], true);
            assert_eq!(cold["ready"], false);
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while cache.lock().scanning {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(LibraryIndex::query(&cache, true, None)["scanning"], false);
        cache.lock().snapshot.as_mut().unwrap().0 -= Duration::from_secs(16);
        assert_eq!(LibraryIndex::query(&cache, false, None)["scanning"], false);
        assert_eq!(LibraryIndex::query(&cache, true, None)["scanning"], true);
        cache.lock().update(&DownloadOptions {
            tv_folder: "changed".into(),
            ..Default::default()
        });
        assert_eq!(LibraryIndex::query(&cache, false, None)["ready"], false);
    }
}
