//! YTS movie catalog and server-owned magnet release choices.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use url::Url;

use crate::errors::IntegrationError;
use crate::magnets::tv_magnet;
use crate::prowlarr::{InternalRelease, PublicRelease, ReleaseSearchOutput, ResolvedTorrentSource};
use crate::tmdb::{JsonTransport, JsonTransportFuture, fetch_bounded_json};

pub const YTS_TRACKERS: [&str; 5] = [
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://tracker.dler.org:6969/announce",
    "udp://open.stealth.si:80/announce",
    "udp://open.demonii.com:1337/announce",
];

const DEFAULT_YTS_BASE: &str = "https://movies-api.accel.li/api/v2";
const MAX_CACHE: usize = 256;
const MAX_BODY: usize = 2 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

struct ProductionYtsTransport;

impl JsonTransport for ProductionYtsTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
    ) -> JsonTransportFuture<'a> {
        Box::pin(async move { fetch_bounded_json(url, headers, HTTP_TIMEOUT, MAX_BODY).await })
    }
}

type CacheKey = (String, u64, String, String);

struct YtsCacheState {
    entries: HashMap<CacheKey, (Instant, Value)>,
    order: Vec<CacheKey>,
    inflight: HashMap<CacheKey, (u64, broadcast::Sender<Result<Value, IntegrationError>>)>,
}

fn yts_cache() -> &'static Mutex<YtsCacheState> {
    static CACHE: OnceLock<Mutex<YtsCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(YtsCacheState {
            entries: HashMap::new(),
            order: Vec::new(),
            inflight: HashMap::new(),
        })
    })
}

fn next_yts_namespace() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn num_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9]{1,12}$").unwrap())
}

fn imdb_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^tt[0-9]{1,12}$").unwrap())
}

fn hex40_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-fA-F]{40}$").unwrap())
}

fn html_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap())
}

/// Strips HTML tags and decodes common HTML entities (named + decimal/hex numeric).
pub fn plain_html(input: &str) -> String {
    let without_tags = html_tag_re().replace_all(input, "");
    unescape_html(&without_tags).trim().to_string()
}

pub fn unescape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let entity = &rest[..semi];
            let decoded = match entity {
                "amp" => Some("&".to_string()),
                "lt" => Some("<".to_string()),
                "gt" => Some(">".to_string()),
                "quot" => Some("\"".to_string()),
                "apos" | "#39" | "#x27" => Some("'".to_string()),
                "nbsp" => Some("\u{00a0}".to_string()),
                "ndash" => Some("\u{2013}".to_string()),
                "mdash" => Some("\u{2014}".to_string()),
                "hellip" => Some("\u{2026}".to_string()),
                "lsquo" => Some("\u{2018}".to_string()),
                "rsquo" => Some("\u{2019}".to_string()),
                "ldquo" => Some("\u{201c}".to_string()),
                "rdquo" => Some("\u{201d}".to_string()),
                s if s.starts_with("#x") || s.starts_with("#X") => u32::from_str_radix(&s[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                s if s.starts_with('#') => s[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push_str(&ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

pub struct YTSClient {
    base: String,
    namespace: u64,
    transport: Arc<dyn JsonTransport>,
}

impl Default for YTSClient {
    fn default() -> Self {
        Self::new()
    }
}

impl YTSClient {
    pub fn new() -> Self {
        let base = std::env::var("YTS_API_BASE")
            .unwrap_or_else(|_| DEFAULT_YTS_BASE.to_string())
            .trim_end_matches('/')
            .to_string();
        Self {
            base,
            namespace: 0,
            transport: Arc::new(ProductionYtsTransport),
        }
    }

    pub fn with_transport(base: Option<String>, transport: Arc<dyn JsonTransport>) -> Self {
        let base = base
            .unwrap_or_else(|| {
                std::env::var("YTS_API_BASE").unwrap_or_else(|_| DEFAULT_YTS_BASE.to_string())
            })
            .trim_end_matches('/')
            .to_string();
        Self {
            base,
            namespace: next_yts_namespace(),
            transport,
        }
    }

    async fn get(
        &self,
        endpoint: &str,
        mut params: Vec<(String, String)>,
    ) -> Result<Value, IntegrationError> {
        let unavail = || {
            IntegrationError::new(
                "YTS is unavailable. Try again later.",
                "upstream_unavailable",
                502,
            )
        };
        let parsed = Url::parse(&self.base).map_err(|_| unavail())?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(unavail());
        }

        params.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let query = {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in &params {
                ser.append_pair(k, v);
            }
            ser.finish()
        };
        let key = (
            self.base.clone(),
            self.namespace,
            endpoint.to_string(),
            query.clone(),
        );

        let (token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut cache = yts_cache().lock();
                let now = Instant::now();
                if let Some((expires, val)) = cache.entries.get(&key).cloned() {
                    if expires > now {
                        cache.order.retain(|k| k != &key);
                        cache.order.push(key.clone());
                        return Ok(val);
                    }
                }
                if let Some((_, tx)) = cache.inflight.get(&key) {
                    rx_opt = Some(tx.subscribe());
                    None
                } else {
                    let token = crate::next_inflight_token();
                    let (tx, _) = broadcast::channel(4);
                    cache.inflight.insert(key.clone(), (token, tx.clone()));
                    Some((token, tx))
                }
            };

            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(res) => return res,
                    Err(broadcast::error::RecvError::Closed) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => return Err(unavail()),
                }
            }
            if let Some(pair) = leader {
                break pair;
            }
        };

        let guard_key = key.clone();
        let guard = crate::ScopeGuard::new(move || {
            let mut cache = yts_cache().lock();
            if cache
                .inflight
                .get(&guard_key)
                .is_some_and(|(id, _)| *id == token)
            {
                cache.inflight.remove(&guard_key);
            }
        });

        let mut headers = HashMap::new();
        headers.insert("Accept".to_string(), "application/json".to_string());
        headers.insert("User-Agent".to_string(), "CouchCue/1.0".to_string());
        let full_url = format!("{}/{endpoint}?{query}", self.base);

        let result = match self.transport.get_json(&full_url, headers).await {
            Ok(resp) => {
                let ok_status = resp.get("status").and_then(Value::as_str) == Some("ok");
                let data = resp.get("data").filter(|v| v.is_object()).cloned();
                match (ok_status, data) {
                    (true, Some(d)) => Ok(d),
                    _ => Err(unavail()),
                }
            }
            Err(_) => Err(unavail()),
        };

        let ttl = if endpoint == "movie_details.json" {
            Duration::from_secs(300)
        } else {
            Duration::from_secs(180)
        };

        {
            let mut cache = yts_cache().lock();
            if cache.inflight.get(&key).is_some_and(|(id, _)| *id == token) {
                cache.inflight.remove(&key);
            }
            if let Ok(ref data) = result {
                cache.order.retain(|k| k != &key);
                if cache.entries.len() >= MAX_CACHE && !cache.entries.contains_key(&key) {
                    if let Some(oldest) = cache.order.first().cloned() {
                        cache.order.remove(0);
                        cache.entries.remove(&oldest);
                    }
                }
                cache.order.push(key.clone());
                cache
                    .entries
                    .insert(key, (Instant::now() + ttl, data.clone()));
            }
        }
        guard.disarm();
        let _ = tx.send(result.clone());
        result
    }

    pub fn normalize(movie: &Value) -> Result<Value, IntegrationError> {
        let invalid =
            || IntegrationError::new("YTS returned an invalid movie.", "invalid_response", 502);
        let obj = movie.as_object().ok_or_else(invalid)?;
        let id_str = match obj.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => return Err(invalid()),
        };
        if !num_id_re().is_match(&id_str) {
            return Err(invalid());
        }
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let image = |v: Option<&Value>| -> Value {
            match v.and_then(Value::as_str) {
                Some(s) if s.starts_with("https://") || s.starts_with("http://") => {
                    Value::String(s.to_string())
                }
                _ => Value::Null,
            }
        };
        let summary_raw = obj
            .get("description_full")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| obj.get("summary").and_then(Value::as_str))
            .unwrap_or("");
        let large = obj.get("large_cover_image");
        let med = obj.get("medium_cover_image");
        let poster = {
            let p = image(large);
            if p.is_null() { image(med) } else { p }
        };
        let thumb = {
            let t = image(med);
            if t.is_null() { image(large) } else { t }
        };
        Ok(json!({
            "id": id_str,
            "source": "yts",
            "kind": "movie",
            "title": title,
            "year": obj.get("year").cloned().unwrap_or(Value::Null),
            "rating": obj.get("rating").cloned().unwrap_or(Value::Null),
            "runtime": obj.get("runtime").cloned().unwrap_or(Value::Null),
            "genres": obj.get("genres").cloned().unwrap_or_else(|| json!([])),
            "poster": poster,
            "posterThumb": thumb,
            "backdrop": image(obj.get("background_image_original")),
            "summary": plain_html(summary_raw),
            "imdbId": obj.get("imdb_code").cloned().unwrap_or(Value::Null),
            "language": obj.get("language").cloned().unwrap_or(Value::Null),
        }))
    }

    pub async fn movies(
        &self,
        query: &str,
        page: i64,
        sort: &str,
    ) -> Result<(Vec<Value>, bool), IntegrationError> {
        let sort_by = match sort {
            "rating" => "rating",
            "newest" => "year",
            _ => "download_count",
        };
        let mut params = vec![
            ("limit".to_string(), "20".to_string()),
            ("page".to_string(), page.to_string()),
            ("sort_by".to_string(), sort_by.to_string()),
        ];
        if !query.is_empty() {
            params.push(("query_term".to_string(), query.to_string()));
        }
        let data = self.get("list_movies.json", params).await?;
        let movies = data
            .get("movies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(movies.len());
        for m in &movies {
            out.push(Self::normalize(m)?);
        }
        let count = data.get("movie_count").and_then(Value::as_i64).unwrap_or(0);
        Ok((out, page * 20 < count))
    }

    async fn fetch_movie(&self, movie_id: &str) -> Result<Value, IntegrationError> {
        if !num_id_re().is_match(movie_id) {
            return Err(IntegrationError::new(
                "Invalid YTS movie ID.",
                "invalid_request",
                400,
            ));
        }
        let data = self
            .get(
                "movie_details.json",
                vec![("movie_id".to_string(), movie_id.to_string())],
            )
            .await?;
        let movie = data.get("movie").filter(|v| v.is_object()).cloned();
        let Some(movie) = movie else {
            return Err(IntegrationError::new(
                "YTS movie was not found.",
                "invalid_response",
                502,
            ));
        };
        let got_id = match movie.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        if got_id != movie_id {
            return Err(IntegrationError::new(
                "YTS movie was not found.",
                "invalid_response",
                502,
            ));
        }
        Ok(movie)
    }

    pub async fn details(&self, movie_id: &str) -> Result<Value, IntegrationError> {
        let movie = self.fetch_movie(movie_id).await?;
        Self::normalize(&movie)
    }

    pub async fn search(&self, item: &Value) -> Result<ReleaseSearchOutput, IntegrationError> {
        if item.get("kind").and_then(Value::as_str) != Some("movie") {
            return Ok(ReleaseSearchOutput {
                items: Vec::new(),
                warnings: vec![
                    "YTS provides movies only. Choose Prowlarr in Settings or use a manual magnet for TV."
                        .to_string(),
                ],
            });
        }
        let movie = if item.get("source").and_then(Value::as_str) == Some("yts") {
            let id = item.get("id").and_then(Value::as_str).unwrap_or("");
            self.fetch_movie(id).await?
        } else {
            let imdb = item.get("imdbId").and_then(Value::as_str).unwrap_or("");
            if !imdb_id_re().is_match(imdb) {
                return Ok(ReleaseSearchOutput {
                    items: Vec::new(),
                    warnings: vec!["No IMDb match is available for this movie on YTS.".to_string()],
                });
            }
            let data = self
                .get(
                    "list_movies.json",
                    vec![
                        ("query_term".to_string(), imdb.to_string()),
                        ("limit".to_string(), "20".to_string()),
                    ],
                )
                .await?;
            let found = data
                .get("movies")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|m| m.get("imdb_code").and_then(Value::as_str) == Some(imdb))
                        .cloned()
                });
            match found {
                Some(m) => m,
                None => {
                    return Ok(ReleaseSearchOutput {
                        items: Vec::new(),
                        warnings: Vec::new(),
                    });
                }
            }
        };

        let movie_title = movie
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let movie_lang = movie
            .get("language")
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut releases = Vec::new();
        if let Some(torrents) = movie.get("torrents").and_then(Value::as_array) {
            for torrent in torrents.iter().take(200) {
                let Some(info_hash) = torrent.get("hash").and_then(Value::as_str) else {
                    continue;
                };
                if !hex40_re().is_match(info_hash) {
                    continue;
                }
                let quality = torrent
                    .get("quality")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let kind_type = torrent
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let mut title_parts = Vec::new();
                if !movie_title.is_empty() {
                    title_parts.push(movie_title.as_str());
                }
                if let Some(q) = quality.as_deref().filter(|s| !s.is_empty()) {
                    title_parts.push(q);
                }
                if let Some(t) = kind_type.as_deref().filter(|s| !s.is_empty()) {
                    title_parts.push(t);
                }
                let title = title_parts.join(" ");

                let mut ser = url::form_urlencoded::Serializer::new(String::new());
                ser.append_pair("xt", &format!("urn:btih:{info_hash}"));
                ser.append_pair("dn", &movie_title);
                for tr in YTS_TRACKERS {
                    ser.append_pair("tr", tr);
                }
                let magnet_uri = format!("magnet:?{}", ser.finish());

                let release_source =
                    kind_type
                        .as_deref()
                        .and_then(|t| match t.to_ascii_lowercase().as_str() {
                            "bluray" => Some("BluRay".to_string()),
                            "web" => Some("WEB".to_string()),
                            "" => None,
                            _ => Some(t.to_string()),
                        });

                releases.push(InternalRelease {
                    public: PublicRelease {
                        title,
                        indexer: "YTS".to_string(),
                        size_bytes: torrent.get("size_bytes").and_then(Value::as_u64),
                        seeds: torrent.get("seeds").and_then(Value::as_u64),
                        leechers: None,
                        peers: torrent.get("peers").and_then(Value::as_u64),
                        published_at: torrent
                            .get("date_uploaded")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        quality,
                        source: release_source,
                        codec: torrent
                            .get("video_codec")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        hdr: None,
                        language: movie_lang.clone(),
                        files: None,
                        indexer_flags: Vec::new(),
                    },
                    source_url: magnet_uri,
                    indexer_id: 0,
                    expected_hashes: HashMap::new(),
                    magnet_only: true,
                });
            }
        }

        Ok(ReleaseSearchOutput {
            items: releases,
            warnings: Vec::new(),
        })
    }

    pub fn resolve(release: &InternalRelease) -> Result<ResolvedTorrentSource, IntegrationError> {
        let validated = tv_magnet(&release.source_url, &release.public.title)
            .map_err(|msg| IntegrationError::new(msg, "invalid_release", 400))?;
        Ok(ResolvedTorrentSource {
            magnet_uri: Some(validated.magnet_uri),
            torrent_bytes: None,
            expected_hashes: HashMap::new(),
            hash: Some(validated.hash),
            title: Some(release.public.title.clone()),
            poster: None,
        })
    }
}
