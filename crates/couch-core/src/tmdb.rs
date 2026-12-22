//! TMDB movie catalog client; responses contain metadata only, never releases.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::Local;
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use url::Url;

use crate::errors::IntegrationError;

const TMDB_BASE: &str = "https://api.themoviedb.org/3";
const CACHE_TTL: Duration = Duration::from_secs(300);
const STATIC_TTL: Duration = Duration::from_secs(86_400);
const MAX_CACHE: usize = 256;
const MAX_BODY: usize = 2 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default)]
pub struct CatalogFilters {
    pub genre: Option<String>,
    pub year_from: Option<i32>,
    pub year_to: Option<i32>,
    pub min_rating: Option<f64>,
}

impl CatalogFilters {
    pub fn is_empty(&self) -> bool {
        self.genre.is_none()
            && self.year_from.is_none()
            && self.year_to.is_none()
            && self.min_rating.is_none()
    }
}

#[derive(Clone, Debug)]
pub enum JsonHttpError {
    HttpStatus(u16),
    Other(String),
}

pub type JsonTransportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Value, JsonHttpError>> + Send + 'a>>;

pub trait JsonTransport: Send + Sync {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
    ) -> JsonTransportFuture<'a>;
}

pub fn shared_catalog_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(6)
            .build()
            .expect("catalog reqwest client build")
    })
}

pub async fn fetch_bounded_json(
    url: &str,
    headers: HashMap<String, String>,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Value, JsonHttpError> {
    let mut req = shared_catalog_client().get(url).timeout(timeout);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let mut resp = req
        .send()
        .await
        .map_err(|e| JsonHttpError::Other(e.to_string()))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(JsonHttpError::HttpStatus(status));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(JsonHttpError::Other("response too large".to_string()));
        }
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| JsonHttpError::Other(e.to_string()))?
    {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(JsonHttpError::Other("response too large".to_string()));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|e| JsonHttpError::Other(e.to_string()))
}

struct ProductionTmdbTransport;

impl JsonTransport for ProductionTmdbTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
    ) -> JsonTransportFuture<'a> {
        Box::pin(async move { fetch_bounded_json(url, headers, HTTP_TIMEOUT, MAX_BODY).await })
    }
}

type CacheKey = (String, u64, String, String);

struct TmdbCacheState {
    entries: HashMap<CacheKey, (Instant, Value)>,
    order: Vec<CacheKey>,
    inflight: HashMap<CacheKey, (u64, broadcast::Sender<Result<Value, IntegrationError>>)>,
}

fn tmdb_cache() -> &'static Mutex<TmdbCacheState> {
    static CACHE: OnceLock<Mutex<TmdbCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(TmdbCacheState {
            entries: HashMap::new(),
            order: Vec::new(),
            inflight: HashMap::new(),
        })
    })
}

fn next_namespace_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn api_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-fA-F]{32}$").unwrap())
}

fn size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:w[0-9]+|original)$").unwrap())
}

fn image_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/[A-Za-z0-9_.-]+$").unwrap())
}

fn num_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9]{1,12}$").unwrap())
}

fn imdb_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^tt[0-9]{1,12}$").unwrap())
}

pub struct TMDBClient {
    token: String,
    fingerprint: String,
    namespace: u64,
    transport: Arc<dyn JsonTransport>,
}

impl TMDBClient {
    pub fn new(token: &str) -> Self {
        let trimmed = token.trim().to_string();
        let fingerprint = hex::encode(Sha256::digest(trimmed.as_bytes()));
        Self {
            token: trimmed,
            fingerprint,
            namespace: 0,
            transport: Arc::new(ProductionTmdbTransport),
        }
    }

    pub fn with_transport(token: &str, transport: Arc<dyn JsonTransport>) -> Self {
        let trimmed = token.trim().to_string();
        let fingerprint = hex::encode(Sha256::digest(trimmed.as_bytes()));
        Self {
            token: trimmed,
            fingerprint,
            namespace: next_namespace_id(),
            transport,
        }
    }

    async fn get(
        &self,
        path: &str,
        params: Vec<(String, String)>,
    ) -> Result<Value, IntegrationError> {
        if self.token.is_empty() {
            return Err(IntegrationError::new(
                "Set up TMDB on the computer to browse movies.",
                "setup_required",
                503,
            ));
        }
        let mut all_params = params;
        let mut headers = HashMap::new();
        headers.insert("Accept".to_string(), "application/json".to_string());
        if api_key_re().is_match(&self.token) {
            all_params.push(("api_key".to_string(), self.token.clone()));
        } else {
            headers.insert(
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            );
        }
        all_params.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let query = {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in &all_params {
                ser.append_pair(k, v);
            }
            ser.finish()
        };
        let key = (
            self.fingerprint.clone(),
            self.namespace,
            path.to_string(),
            query.clone(),
        );

        let (token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut cache = tmdb_cache().lock();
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
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        return Err(IntegrationError::upstream(
                            "TMDB is unavailable. Try again later.",
                        ));
                    }
                }
            }
            if let Some(pair) = leader {
                break pair;
            }
        };

        let guard_key = key.clone();
        let guard = crate::ScopeGuard::new(move || {
            let mut cache = tmdb_cache().lock();
            if cache
                .inflight
                .get(&guard_key)
                .is_some_and(|(id, _)| *id == token)
            {
                cache.inflight.remove(&guard_key);
            }
        });

        let full_url = if query.is_empty() {
            format!("{TMDB_BASE}{path}")
        } else {
            format!("{TMDB_BASE}{path}?{query}")
        };

        let result = match self.transport.get_json(&full_url, headers).await {
            Ok(data) if data.is_object() => Ok(data),
            Ok(_) => Err(IntegrationError::upstream(
                "TMDB is unavailable. Try again later.",
            )),
            Err(JsonHttpError::HttpStatus(401 | 403)) => Err(IntegrationError::new(
                "TMDB credentials were rejected.",
                "invalid_credentials",
                502,
            )),
            Err(JsonHttpError::HttpStatus(429)) => Err(IntegrationError::new(
                "TMDB rate limit reached. Try again later.",
                "rate_limited",
                429,
            )),
            Err(_) => Err(IntegrationError::upstream(
                "TMDB is unavailable. Try again later.",
            )),
        };

        let ttl = if path == "/configuration" || path == "/genre/movie/list" {
            STATIC_TTL
        } else {
            CACHE_TTL
        };

        {
            let mut cache = tmdb_cache().lock();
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

    async fn artwork(&self) -> Result<(String, String, String, String), IntegrationError> {
        let invalid = || IntegrationError::upstream("TMDB returned an invalid response.");
        let cfg = self.get("/configuration", Vec::new()).await?;
        let images = cfg
            .get("images")
            .and_then(Value::as_object)
            .ok_or_else(invalid)?;
        let base = images
            .get("secure_base_url")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let parsed = Url::parse(base).map_err(|_| invalid())?;
        if parsed.scheme() != "https"
            || parsed.host_str() != Some("image.tmdb.org")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(invalid());
        }
        let pick_size = |field: &str, preferred: &str| -> Result<String, IntegrationError> {
            let arr = images
                .get(field)
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .ok_or_else(invalid)?;
            let strings: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            if strings.len() != arr.len() {
                return Err(invalid());
            }
            let chosen = if strings.contains(&preferred) {
                preferred
            } else if strings.contains(&"w500") {
                "w500"
            } else if strings.contains(&"original") {
                "original"
            } else {
                *strings.last().ok_or_else(invalid)?
            };
            if !size_re().is_match(chosen) {
                return Err(invalid());
            }
            Ok(chosen.to_string())
        };
        let poster = pick_size("poster_sizes", "w500")?;
        let backdrop = pick_size("backdrop_sizes", "w500")?;
        let thumb = pick_size("poster_sizes", "w342")?;
        Ok((
            base.trim_end_matches('/').to_string(),
            poster,
            backdrop,
            thumb,
        ))
    }

    async fn genres(&self) -> Result<HashMap<i64, String>, IntegrationError> {
        let invalid = || IntegrationError::upstream("TMDB returned an invalid response.");
        let data = self.get("/genre/movie/list", Vec::new()).await?;
        let list = data
            .get("genres")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        let mut map = HashMap::new();
        for g in list {
            if let Some(obj) = g.as_object() {
                if let (Some(id), Some(name)) = (
                    obj.get("id").and_then(Value::as_i64),
                    obj.get("name").and_then(Value::as_str),
                ) {
                    map.insert(id, name.to_string());
                }
            }
        }
        Ok(map)
    }

    fn normalize(
        &self,
        movie: &Value,
        artwork: &(String, String, String, String),
        genre_map: &HashMap<i64, String>,
    ) -> Result<Value, IntegrationError> {
        let invalid = || IntegrationError::upstream("TMDB returned an invalid response.");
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
        let (base, poster_size, backdrop_size, thumb_size) = artwork;
        let build_image = |val: Option<&Value>, size: &str| -> Value {
            match val.and_then(Value::as_str) {
                Some(p) if image_path_re().is_match(p) => {
                    Value::String(format!("{base}/{size}{p}"))
                }
                _ => Value::Null,
            }
        };

        let names: Vec<String> =
            if let Some(genres_arr) = obj.get("genres").and_then(Value::as_array) {
                genres_arr
                    .iter()
                    .filter_map(|g| g.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect()
            } else {
                match obj.get("genre_ids") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(ids)) => ids
                        .iter()
                        .filter_map(|v| v.as_i64().and_then(|id| genre_map.get(&id)).cloned())
                        .collect(),
                    _ => return Err(invalid()),
                }
            };

        let rating = match obj.get("vote_average") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Number(n)) if n.as_f64().is_some_and(f64::is_finite) => {
                Value::Number(n.clone())
            }
            _ => return Err(invalid()),
        };
        for field in ["overview", "imdb_id", "original_language"] {
            if let Some(v) = obj.get(field) {
                if !v.is_null() && !v.is_string() {
                    return Err(invalid());
                }
            }
        }
        let runtime = match obj.get("runtime") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Number(n)) if n.as_f64().is_some_and(f64::is_finite) => {
                Value::Number(n.clone())
            }
            _ => return Err(invalid()),
        };

        let year = match obj.get("release_date").and_then(Value::as_str) {
            Some(s) if s.len() >= 4 && s.as_bytes()[..4].iter().all(u8::is_ascii_digit) => {
                Value::String(s[..4].to_string())
            }
            _ => Value::Null,
        };

        let poster_path = obj.get("poster_path");
        Ok(json!({
            "id": id_str,
            "kind": "movie",
            "source": "tmdb",
            "title": title,
            "year": year,
            "rating": rating,
            "runtime": runtime,
            "genres": names,
            "poster": build_image(poster_path, poster_size),
            "posterThumb": build_image(poster_path, thumb_size),
            "backdrop": build_image(obj.get("backdrop_path"), backdrop_size),
            "summary": obj.get("overview").and_then(Value::as_str).unwrap_or(""),
            "imdbId": obj.get("imdb_id").cloned().unwrap_or(Value::Null),
            "language": obj.get("original_language").cloned().unwrap_or(Value::Null),
        }))
    }

    pub async fn movies(
        &self,
        query: &str,
        page: i64,
        sort: &str,
        filters: Option<&CatalogFilters>,
    ) -> Result<(Vec<Value>, bool), IntegrationError> {
        if !(1..=500).contains(&page) {
            return Err(IntegrationError::new(
                "Invalid movie catalog page",
                "invalid_request",
                400,
            ));
        }
        let sort = if matches!(sort, "popular" | "rating" | "newest") {
            sort
        } else {
            "popular"
        };
        let mut params = vec![
            ("page".to_string(), page.to_string()),
            ("include_adult".to_string(), "false".to_string()),
        ];

        let endpoint = if !query.is_empty() {
            params.push(("query".to_string(), query.to_string()));
            "/search/movie"
        } else {
            let today = Local::now().format("%Y-%m-%d").to_string();
            let mut has_lte = false;
            if let Some(f) = filters {
                if let Some(ref genre_name) = f.genre {
                    let gmap = self.genres().await?;
                    let found = gmap
                        .iter()
                        .find(|(_, name)| name.to_lowercase() == genre_name.to_lowercase())
                        .map(|(&id, _)| id);
                    let Some(gid) = found else {
                        return Ok((Vec::new(), false));
                    };
                    params.push(("with_genres".to_string(), gid.to_string()));
                }
                if let Some(yf) = f.year_from {
                    params.push((
                        "primary_release_date.gte".to_string(),
                        format!("{yf}-01-01"),
                    ));
                }
                if let Some(yt) = f.year_to {
                    let upper = format!("{yt}-12-31");
                    let lte = if upper < today { upper } else { today.clone() };
                    params.push(("primary_release_date.lte".to_string(), lte));
                    has_lte = true;
                }
                if let Some(mr) = f.min_rating {
                    params.push(("vote_average.gte".to_string(), mr.to_string()));
                }
            }
            let sort_by = match sort {
                "rating" => "vote_average.desc",
                "newest" => "primary_release_date.desc",
                _ => "popularity.desc",
            };
            params.push(("sort_by".to_string(), sort_by.to_string()));
            params.push((
                "vote_count.gte".to_string(),
                if sort == "rating" { "100" } else { "10" }.to_string(),
            ));
            if !has_lte {
                params.push(("primary_release_date.lte".to_string(), today));
            }
            "/discover/movie"
        };

        let (data, artwork, genres) = if self.namespace == 0 {
            tokio::try_join!(self.get(endpoint, params), self.artwork(), self.genres())?
        } else {
            let d = self.get(endpoint, params).await?;
            let a = self.artwork().await?;
            let g = self.genres().await?;
            (d, a, g)
        };

        let invalid = || IntegrationError::upstream("TMDB returned an invalid response.");
        let results = data
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        let total_pages = data
            .get("total_pages")
            .and_then(Value::as_i64)
            .ok_or_else(invalid)?;

        let mut items = Vec::with_capacity(results.len());
        for movie in results {
            items.push(self.normalize(movie, &artwork, &genres)?);
        }

        if !query.is_empty() && (sort == "rating" || sort == "newest") {
            let field = if sort == "rating" { "rating" } else { "year" };
            items.sort_by(|a, b| {
                let va = value_as_sort_f64(a.get(field));
                let vb = value_as_sort_f64(b.get(field));
                vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
            });
        }

        Ok((items, page < total_pages.min(500)))
    }

    pub async fn details(&self, movie_id: &str) -> Result<Value, IntegrationError> {
        if !num_id_re().is_match(movie_id) {
            return Err(IntegrationError::new(
                "Invalid movie ID",
                "invalid_request",
                400,
            ));
        }
        let path = format!("/movie/{movie_id}");
        let (movie, artwork) = if self.namespace == 0 {
            tokio::try_join!(self.get(&path, Vec::new()), self.artwork())?
        } else {
            let m = self.get(&path, Vec::new()).await?;
            let a = self.artwork().await?;
            (m, a)
        };

        let got_id = match movie.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        if got_id != movie_id {
            return Err(IntegrationError::upstream(
                "TMDB returned an invalid response.",
            ));
        }
        let genres = if movie.get("genres").is_some_and(Value::is_array) {
            HashMap::new()
        } else {
            self.genres().await?
        };
        self.normalize(&movie, &artwork, &genres)
    }

    pub async fn find_imdb(&self, imdb_id: &str) -> Result<Option<Value>, IntegrationError> {
        if !imdb_id_re().is_match(imdb_id) {
            return Ok(None);
        }
        let data = self
            .get(
                &format!("/find/{imdb_id}"),
                vec![("external_source".to_string(), "imdb_id".to_string())],
            )
            .await?;
        let matches = data
            .get("movie_results")
            .and_then(Value::as_array)
            .ok_or_else(|| IntegrationError::upstream("TMDB returned an invalid response."))?;
        if matches.len() != 1 {
            return Ok(None);
        }
        let Some(first) = matches[0].as_object() else {
            return Ok(None);
        };
        let movie_id = match first.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => return Ok(None),
        };
        if !num_id_re().is_match(&movie_id) {
            return Ok(None);
        }
        let movie = self.details(&movie_id).await?;
        if movie.get("imdbId").and_then(Value::as_str) == Some(imdb_id) {
            Ok(Some(movie))
        } else {
            Ok(None)
        }
    }
}

fn value_as_sort_f64(val: Option<&Value>) -> f64 {
    match val {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}
