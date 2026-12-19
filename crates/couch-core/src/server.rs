//! Couch Cue Axum HTTP server: same-origin React hosting, catalog proxy,
//! durable selection inbox, integration settings, and embedded `librqbit` downloads.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, ETAG, HOST,
    IF_NONE_MATCH, ORIGIN, REFERRER_POLICY, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::routing::any;
use bytes::Bytes;
use chrono::Utc;
use flate2::Compression;
use flate2::write::GzEncoder;
use parking_lot::Mutex;
use rand::RngExt;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_util::sync::CancellationToken;
use url::{Url, form_urlencoded};

use crate::device_auth::{DeviceAuthStore, DeviceRecord, valid_id};
use crate::embedded_dist::{get_embedded_asset, has_embedded_dist};
use crate::errors::{ApiFailure, IntegrationError, TorrentError};
use crate::integration_settings::IntegrationSettings;
use crate::library_index::{LibraryIndex, Request as LibraryRequest};
use crate::magnets::tv_magnet;
use crate::media_libraries::{discover_libraries, resolve_clean_path};
use crate::prowlarr::{ProwlarrClient, ResolvedTorrentSource};
use crate::qr_encode::encode_qr_bits;
use crate::releases::{BindingKey, ReleaseBroker};
use crate::tmdb::{CatalogFilters, JsonHttpError, TMDBClient, fetch_bounded_json};
use crate::torrent_engine::{DownloadCatalogRef, DownloadOptions, EngineConfig, TorrentEngine};
use crate::yts::{YTSClient, plain_html};

fn pairing_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9]+$").unwrap())
}

fn num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9]{1,12}$").unwrap())
}

fn receipt_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9-]{1,80}$").unwrap())
}

fn request_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9-]{16,80}$").unwrap())
}

fn hex_hash_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})$").unwrap())
}

fn imdb_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^tt[0-9]{5,12}$").unwrap())
}

fn genre_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\w &'-]+$").unwrap())
}

fn year4_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}$").unwrap())
}

fn rating_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:10(?:\.0)?|[0-9](?:\.[0-9])?)$").unwrap())
}

pub fn post_body_limit(path: &str) -> Option<usize> {
    match path {
        "/api/devices/pair"
        | "/api/devices/revoke"
        | "/api/devices/forget"
        | "/api/selections"
        | "/api/inbox/remove"
        | "/api/downloads/recover-storage"
        | "/api/downloads/remove"
        | "/api/downloads/pause"
        | "/api/downloads/resume"
        | "/api/integrations/test" => Some(4096),
        "/api/integrations" => Some(16 * 1024),
        "/api/downloads/move" => Some(32 * 1024),
        "/api/downloads" | "/api/downloads/rescue" => Some(48 * 1024),
        "/api/library/match" => Some(64 * 1024),
        "/api/options" => Some(96 * 1024),
        _ => None,
    }
}

pub fn validate_pairing_code(value: &str) -> Result<&str, String> {
    if !pairing_re().is_match(value) {
        return Err(
            "Pairing code must contain one or more letters or numbers (A-Z, a-z, 0-9).".to_string(),
        );
    }
    Ok(value)
}

pub fn checked_folder(value: &str) -> Result<String, String> {
    if value.trim().is_empty() || value.len() > 2048 {
        return Err("Select an existing folder on the server PC.".to_string());
    }
    let path = Path::new(value);
    if !path.is_absolute() || !path.is_dir() {
        return Err("Select an existing absolute folder on the server PC.".to_string());
    }
    resolve_clean_path(path)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| "Select an existing absolute folder on the server PC.".to_string())
}

pub fn is_loopback_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Detects the machine's preferred LAN IPv4 address via UDP route lookup (no packet sent).
pub fn detect_phone_host(override_host: Option<&str>) -> Result<String, String> {
    if let Some(h) = override_host.filter(|s| !s.trim().is_empty()) {
        if !h.starts_with("127.") {
            return Ok(h.trim().to_string());
        }
    }
    if let Ok(env_host) = std::env::var("COUCH_PHONE_HOST") {
        let trimmed = env_host.trim();
        if !trimmed.is_empty() && !trimmed.starts_with("127.") {
            return Ok(trimmed.to_string());
        }
    }
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.0.2.1:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                if let IpAddr::V4(v4) = local.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        return Ok(v4.to_string());
                    }
                }
            }
        }
    }
    Err("Connect the computer to Wi-Fi or Ethernet, then restart Couch Cue.".to_string())
}

pub fn local_hostname() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.trim().is_empty() {
            return name;
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        if !name.trim().is_empty() {
            return name;
        }
    }
    "Couch Cue".to_string()
}

struct CachedStaticAsset {
    stamp: Option<(Option<SystemTime>, u64)>,
    content_type: String,
    etag: String,
    raw: Bytes,
    gz: Option<Bytes>,
}

struct RemoteJsonCache {
    entries: HashMap<String, (Instant, Value)>,
    order: Vec<String>,
    inflight: HashMap<String, (u64, broadcast::Sender<Result<Value, JsonHttpError>>)>,
}

struct PosterCache {
    entries: HashMap<String, (Instant, String, Bytes)>,
    order: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ServerOptions {
    pub root: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub dist_dir: Option<PathBuf>,
    pub bind_host: String,
    pub port: u16,
    pub pairing_code: Option<String>,
    pub phone_host: Option<String>,
    pub start_torrent_engine: bool,
    pub isolated_torrent_engine: bool,
    pub discover_media_libraries: bool,
}

impl ServerOptions {
    pub fn for_root(root: PathBuf) -> Self {
        let port = std::env::var("PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&p| p >= 1)
            .unwrap_or(8765);
        let pairing_code = std::env::var("PAIRING_CODE")
            .ok()
            .filter(|s| !s.is_empty());
        Self {
            root,
            data_dir: None,
            dist_dir: crate::paths::env_path("COUCH_DIST_DIR"),
            bind_host: "0.0.0.0".to_string(),
            port,
            pairing_code,
            phone_host: None,
            start_torrent_engine: true,
            isolated_torrent_engine: false,
            discover_media_libraries: !cfg!(test),
        }
    }
}

pub struct AppBackend {
    library_index: Arc<parking_lot::Mutex<LibraryIndex>>,
    pub root: PathBuf,
    pub data_dir: PathBuf,
    dist_dir: Option<PathBuf>,
    pub inbox_db_path: PathBuf,
    pub pairing_code: String,
    devices: Arc<DeviceAuthStore>,
    pairing_digest: [u8; 32],
    hostname: String,
    pub integrations: Arc<IntegrationSettings>,
    pub releases: Arc<ReleaseBroker>,
    pub engine: Option<Arc<TorrentEngine>>,
    pub engine_error: String,
    pub stopping: AtomicBool,
    inbox: Arc<AsyncMutex<Connection>>,
    options: Arc<Mutex<DownloadOptions>>,
    options_lock: AsyncMutex<()>,
    failures: Mutex<HashMap<(IpAddr, bool), Vec<Instant>>>,
    dist_root: OnceLock<PathBuf>,
    static_cache: Mutex<(HashMap<PathBuf, Arc<CachedStaticAsset>>, Vec<PathBuf>)>,
    remote_cache: Mutex<RemoteJsonCache>,
    poster_cache: Mutex<PosterCache>,
}

enum AuthContext {
    PairingCode,
    Device(DeviceRecord),
}

impl AppBackend {
    pub async fn initialize(opts: &ServerOptions) -> Result<Arc<Self>, String> {
        if let Some(ref code) = opts.pairing_code {
            validate_pairing_code(code)?;
        }
        let data_dir = opts
            .data_dir
            .clone()
            .unwrap_or_else(|| opts.root.join("data"));
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Could not create data directory: {e}"))?;

        let code_file = data_dir.join("pairing-code.txt");
        let pairing_code = match opts.pairing_code.clone() {
            Some(c) => c,
            None => {
                if code_file.is_file() {
                    std::fs::read_to_string(&code_file)
                        .map_err(|e| format!("Could not read pairing code: {e}"))?
                        .trim()
                        .to_string()
                } else {
                    let n: u32 = rand::rng().random_range(0..1_000_000);
                    format!("{n:06}")
                }
            }
        };
        validate_pairing_code(&pairing_code)?;
        std::fs::write(&code_file, &pairing_code)
            .map_err(|e| format!("Could not write pairing code: {e}"))?;

        let inbox_db_path = data_dir.join("inbox.sqlite3");
        let path = inbox_db_path.clone();
        let dir = data_dir.clone();
        let (inbox, initial_options, integrations) = tokio::task::spawn_blocking(move || {
            let inbox = init_inbox_db(&path)?;
            let options = load_download_options(&inbox);
            let integrations = IntegrationSettings::new(&dir)?;
            Ok::<_, String>((inbox, options, Arc::new(integrations)))
        })
        .await
        .map_err(|e| e.to_string())??;
        let releases = Arc::new(ReleaseBroker::new(Arc::clone(&integrations)));

        let (engine, engine_error) = if opts.start_torrent_engine {
            match TorrentEngine::start_with_config(
                &data_dir,
                initial_options.clone(),
                EngineConfig {
                    isolated: opts.isolated_torrent_engine,
                    ..Default::default()
                },
            )
            .await
            {
                Ok(eng) => (Some(eng), String::new()),
                Err(err) => (None, err.0),
            }
        } else {
            (None, String::new())
        };

        let digest_bytes = Sha256::digest(pairing_code.as_bytes());
        let mut pairing_digest = [0u8; 32];
        pairing_digest.copy_from_slice(&digest_bytes);

        Ok(Arc::new(Self {
            root: opts.root.clone(),
            dist_dir: opts.dist_dir.clone(),
            devices: Arc::new(
                DeviceAuthStore::open(&data_dir, &pairing_digest)
                    .map_err(|e| format!("Could not open paired devices: {e}"))?,
            ),
            data_dir,
            inbox_db_path,
            pairing_code,
            pairing_digest,
            hostname: local_hostname(),
            integrations,
            releases,
            engine,
            engine_error,
            stopping: AtomicBool::new(false),
            inbox: Arc::new(AsyncMutex::new(inbox)),
            library_index: LibraryIndex::new(&initial_options, opts.discover_media_libraries),
            options: Arc::new(Mutex::new(initial_options)),
            options_lock: AsyncMutex::new(()),
            failures: Mutex::new(HashMap::new()),
            dist_root: OnceLock::new(),
            static_cache: Mutex::new((HashMap::new(), Vec::new())),
            remote_cache: Mutex::new(RemoteJsonCache {
                entries: HashMap::new(),
                order: Vec::new(),
                inflight: HashMap::new(),
            }),
            poster_cache: Mutex::new(PosterCache {
                entries: HashMap::new(),
                order: Vec::new(),
            }),
        }))
    }

    pub fn download_options(&self) -> DownloadOptions {
        self.options.lock().clone()
    }

    async fn with_inbox<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let mut conn = self.inbox.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || work(&mut conn))
            .await
            .map_err(|e| e.to_string())?
    }

    pub fn require_engine(&self) -> Result<&Arc<TorrentEngine>, TorrentError> {
        if self.stopping.load(Ordering::Acquire) {
            return Err(TorrentError::new(
                "Couch Cue is shutting down. Reopen it to manage downloads.",
            ));
        }
        match &self.engine {
            Some(eng) if eng.is_ready() => Ok(eng),
            Some(eng) => {
                let err = eng.error_message();
                Err(TorrentError::new(if err.is_empty() {
                    "The download engine is unavailable. Restart Couch Cue or run setup."
                        .to_string()
                } else {
                    err
                }))
            }
            None => Err(TorrentError::new(if self.engine_error.is_empty() {
                "The download engine is unavailable. Restart Couch Cue or run setup.".to_string()
            } else {
                self.engine_error.clone()
            })),
        }
    }

    pub async fn save_options(&self, payload: &Map<String, Value>) -> Result<DownloadOptions, ApiFailure> {
        let known = [
            "tvFolder",
            "moviesFolder",
            "downloadFolder",
            "downloadLimitKiB",
            "uploadLimitKiB",
            "maxDownloads",
            "seedingMode",
            "seedRatio",
        ];
        if payload.keys().any(|k| !known.contains(&k.as_str())) {
            return Err(ApiFailure::BadRequest("Unknown download setting.".to_string()));
        }

        let _lock = self.options_lock.lock().await;
        let previous = self.download_options();
        let mut next = previous.clone();

        for (key, val) in payload {
            match key.as_str() {
                "tvFolder" => {
                    let s = val
                        .as_str()
                        .ok_or_else(|| ApiFailure::BadRequest("Select an existing folder on the server PC.".to_string()))?;
                    next.tv_folder = if s.is_empty() {
                        String::new()
                    } else {
                        checked_folder(s).map_err(ApiFailure::BadRequest)?
                    };
                }
                "moviesFolder" => {
                    let s = val
                        .as_str()
                        .ok_or_else(|| ApiFailure::BadRequest("Select an existing folder on the server PC.".to_string()))?;
                    next.movies_folder = if s.is_empty() {
                        String::new()
                    } else {
                        checked_folder(s).map_err(ApiFailure::BadRequest)?
                    };
                }
                "downloadFolder" => {
                    let s = val
                        .as_str()
                        .ok_or_else(|| ApiFailure::BadRequest("Select an existing folder on the server PC.".to_string()))?;
                    next.download_folder = checked_folder(s).map_err(ApiFailure::BadRequest)?;
                }
                "downloadLimitKiB" => {
                    let n = strict_int(val).filter(|&v| (0..=2_097_151).contains(&v)).ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "downloadLimitKiB must be a whole number between 0 and 2097151.".to_string(),
                        )
                    })?;
                    next.download_limit_ki_b = n;
                }
                "uploadLimitKiB" => {
                    let n = strict_int(val).filter(|&v| (0..=2_097_151).contains(&v)).ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "uploadLimitKiB must be a whole number between 0 and 2097151.".to_string(),
                        )
                    })?;
                    next.upload_limit_ki_b = n;
                }
                "maxDownloads" => {
                    let n = strict_int(val).filter(|&v| (1..=100).contains(&v)).ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "maxDownloads must be a whole number between 1 and 100.".to_string(),
                        )
                    })?;
                    next.max_downloads = n;
                }
                "seedingMode" => {
                    let s = val
                        .as_str()
                        .filter(|s| matches!(*s, "ratio" | "unlimited" | "stop"))
                        .ok_or_else(|| ApiFailure::BadRequest("Choose a valid seeding mode.".to_string()))?;
                    next.seeding_mode = s.to_string();
                }
                "seedRatio" => {
                    let r = strict_number(val)
                        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1000.0)
                        .ok_or_else(|| {
                            ApiFailure::BadRequest(
                                "Seed ratio must be greater than zero and no more than 1000.".to_string(),
                            )
                        })?;
                    next.seed_ratio = r;
                }
                _ => return Err(ApiFailure::BadRequest("Unknown download setting.".to_string())),
            }
        }

        self.persist_options(next.clone())
            .await
            .map_err(ApiFailure::Internal)?;

        if let Some(ref eng) = self.engine {
            if eng.is_ready() {
                if let Err(err) = eng.update_settings(next.clone()).await {
                    // Roll back persisted DB settings if live engine update failed.
                    self.persist_options(previous)
                        .await
                        .map_err(ApiFailure::Internal)?;
                    return Err(ApiFailure::Torrent(err));
                }
            }
        }

        self.library_index.lock().update(&next);
        Ok(next)
    }

    async fn persist_options(&self, options: DownloadOptions) -> Result<(), String> {
        let cache = self.options.clone();
        self.with_inbox(move |conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for (k, v) in [
                ("tvFolder", options.tv_folder.clone()),
                ("moviesFolder", options.movies_folder.clone()),
                ("downloadFolder", options.download_folder.clone()),
                ("downloadLimitKiB", options.download_limit_ki_b.to_string()),
                ("uploadLimitKiB", options.upload_limit_ki_b.to_string()),
                ("maxDownloads", options.max_downloads.to_string()),
                ("seedingMode", options.seeding_mode.clone()),
                ("seedRatio", options.seed_ratio.to_string()),
            ] {
                tx.execute(
                    "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                    rusqlite::params![k, v],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            // Publish each commit (including a rollback) even if the caller disconnects.
            *cache.lock() = options;
            Ok(())
        })
        .await
    }

    async fn remote_json(&self, url: &str) -> Result<Value, JsonHttpError> {
        let (token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut cache = self.remote_cache.lock();
                let now = Instant::now();
                if let Some((exp, val)) = cache.entries.get(url).cloned() {
                    if exp > now {
                        cache.order.retain(|k| k != url);
                        cache.order.push(url.to_string());
                        return Ok(val);
                    }
                }
                if let Some((_, tx)) = cache.inflight.get(url) {
                    rx_opt = Some(tx.subscribe());
                    None
                } else {
                    let token = crate::next_inflight_token();
                    let (tx, _) = broadcast::channel(4);
                    cache.inflight.insert(url.to_string(), (token, tx.clone()));
                    Some((token, tx))
                }
            };

            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(res) => return res,
                    Err(broadcast::error::RecvError::Closed) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        return Err(JsonHttpError::Other("inflight lagged".to_string()));
                    }
                }
            }
            if let Some(pair) = leader {
                break pair;
            }
        };

        let guard = crate::ScopeGuard::new(|| {
            let mut cache = self.remote_cache.lock();
            if cache.inflight.get(url).is_some_and(|(id, _)| *id == token) {
                cache.inflight.remove(url);
            }
        });

        let mut headers = HashMap::new();
        headers.insert("User-Agent".to_string(), "CouchCue/1.0".to_string());
        headers.insert("Accept".to_string(), "application/json".to_string());
        let res = fetch_bounded_json(url, headers, Duration::from_secs(12), 8 * 1024 * 1024).await;

        {
            let mut cache = self.remote_cache.lock();
            if cache.inflight.get(url).is_some_and(|(id, _)| *id == token) {
                cache.inflight.remove(url);
            }
            if let Ok(ref val) = res {
                cache.order.retain(|k| k != url);
                if cache.entries.len() >= 300 && !cache.entries.contains_key(url) {
                    if let Some(oldest) = cache.order.first().cloned() {
                        cache.order.remove(0);
                        cache.entries.remove(&oldest);
                    }
                }
                cache.order.push(url.to_string());
                cache
                    .entries
                    .insert(url.to_string(), (Instant::now() + Duration::from_secs(300), val.clone()));
            }
        }
        guard.disarm();
        let _ = tx.send(res.clone());
        res
    }

    async fn fetch_poster_image(&self, url: &str) -> Result<(String, Bytes), ApiFailure> {
        const MAX_POSTER_BYTES: usize = 2 * 1024 * 1024;
        const POSTER_CACHE_MAX: usize = 64;
        const POSTER_CACHE_TTL: Duration = Duration::from_secs(1800);

        {
            let mut cache = self.poster_cache.lock();
            let now = Instant::now();
            if let Some((exp, mime, bytes)) = cache.entries.get(url).cloned() {
                if exp > now {
                    cache.order.retain(|k| k != url);
                    cache.order.push(url.to_string());
                    return Ok((mime, bytes));
                }
                cache.entries.remove(url);
                cache.order.retain(|k| k != url);
            }
        }

        let parsed = reqwest::Url::parse(url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
            .ok_or_else(|| ApiFailure::NotFound("Poster not found.".to_string()))?;

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .map_err(|_| ApiFailure::Internal("Could not load poster.".to_string()))?;

        let mut resp = client
            .get(parsed)
            .header("User-Agent", "CouchCue/1.0")
            .header("Accept", "image/*")
            .send()
            .await
            .map_err(|_| ApiFailure::NotFound("Poster unavailable.".to_string()))?;

        if !resp.status().is_success() {
            return Err(ApiFailure::NotFound("Poster unavailable.".to_string()));
        }

        let mime = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
            .filter(|m| m.starts_with("image/"))
            .ok_or_else(|| ApiFailure::NotFound("Invalid poster response.".to_string()))?;

        if let Some(len) = resp.content_length() {
            if len > MAX_POSTER_BYTES as u64 {
                return Err(ApiFailure::NotFound("Poster image is too large.".to_string()));
            }
        }

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| ApiFailure::NotFound("Poster unavailable.".to_string()))?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_POSTER_BYTES {
                return Err(ApiFailure::NotFound("Poster image is too large.".to_string()));
            }
            buf.extend_from_slice(&chunk);
        }
        if buf.is_empty() {
            return Err(ApiFailure::NotFound("Poster unavailable.".to_string()));
        }
        let bytes = Bytes::from(buf);

        {
            let mut cache = self.poster_cache.lock();
            cache.order.retain(|k| k != url);
            if cache.entries.len() >= POSTER_CACHE_MAX && !cache.entries.contains_key(url) {
                if let Some(oldest) = cache.order.first().cloned() {
                    cache.order.remove(0);
                    cache.entries.remove(&oldest);
                }
            }
            cache.order.push(url.to_string());
            cache
                .entries
                .insert(url.to_string(), (Instant::now() + POSTER_CACHE_TTL, mime.clone(), bytes.clone()));
        }

        Ok((mime, bytes))
    }

    async fn movies(
        &self,
        query: &str,
        page: i64,
        sort: &str,
        filters: &CatalogFilters,
    ) -> Result<(Vec<Value>, bool), IntegrationError> {
        let cfg = self.integrations.config().await;
        if cfg.tmdb_read_access_token.is_empty() && cfg.effective_release_provider == "yts" {
            return YTSClient::new().movies(query, page, sort).await;
        }
        if page > 500 {
            return Ok((Vec::new(), false));
        }
        let client = TMDBClient::new(&cfg.tmdb_read_access_token);
        client
            .movies(query, page, sort, if filters.is_empty() { None } else { Some(filters) })
            .await
    }

    async fn shows(&self, query: &str, page: i64, sort: &str) -> Result<(Vec<Value>, bool), String> {
        let mut data: Vec<Value> = if !query.is_empty() {
            if page > 1 {
                return Ok((Vec::new(), false));
            }
            let url = {
                let mut ser = form_urlencoded::Serializer::new(String::new());
                ser.append_pair("q", query);
                format!("https://api.tvmaze.com/search/shows?{}", ser.finish())
            };
            let raw = self.remote_json(&url).await.map_err(|_| "tvmaze failed".to_string())?;
            raw.as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|r| r.get("show").cloned())
                .collect()
        } else {
            let url = format!("https://api.tvmaze.com/shows?page={}", page - 1);
            match self.remote_json(&url).await {
                Ok(raw) => raw.as_array().cloned().unwrap_or_default(),
                Err(JsonHttpError::HttpStatus(404)) => return Ok((Vec::new(), false)),
                Err(_) => return Err("tvmaze failed".to_string()),
            }
        };

        if sort == "rating" || query.is_empty() {
            data.sort_by(|a, b| {
                let ra = a
                    .get("rating")
                    .and_then(|r| r.get("average"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let rb = b
                    .get("rating")
                    .and_then(|r| r.get("average"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                rb.partial_cmp(&ra).unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        if sort == "newest" {
            data.sort_by(|a, b| {
                let pa = a.get("premiered").and_then(Value::as_str).unwrap_or("");
                let pb = b.get("premiered").and_then(Value::as_str).unwrap_or("");
                pb.cmp(pa)
            });
        }
        let has_more = query.is_empty() && !data.is_empty();
        let items: Vec<Value> = data.iter().map(tv_item).collect();
        Ok((items, has_more))
    }

    async fn show_seasons(&self, show_id: &str) -> Result<Vec<Value>, String> {
        let url = format!("https://api.tvmaze.com/shows/{show_id}/seasons");
        let raw = self.remote_json(&url).await.map_err(|_| "tvmaze failed".to_string())?;
        let arr = raw.as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .map(|s| {
                let id_str = match s.get("id") {
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::String(st)) => st.clone(),
                    _ => String::new(),
                };
                json!({
                    "id": id_str,
                    "number": s.get("number").cloned().unwrap_or(Value::Null),
                    "name": s.get("name").and_then(Value::as_str).unwrap_or(""),
                    "episodeCount": s.get("episodeOrder").cloned().unwrap_or(Value::Null),
                    "premiereDate": s.get("premiereDate").cloned().unwrap_or(Value::Null),
                    "endDate": s.get("endDate").cloned().unwrap_or(Value::Null),
                })
            })
            .collect())
    }

    async fn search(
        &self,
        query: &str,
        kind: &str,
        page: i64,
        sort: &str,
        filters: &CatalogFilters,
    ) -> Value {
        let mut results: Vec<Vec<Value>> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut has_more = false;
        let filter_active = !filters.is_empty();

        match kind {
            "movie" => match self.movies(query, page, sort, filters).await {
                Ok((items, more)) => {
                    let filtered = if filter_active {
                        items
                            .into_iter()
                            .filter(|i| matches_filters(i, filters))
                            .collect()
                    } else {
                        items
                    };
                    results.push(filtered);
                    has_more = more;
                }
                Err(err) => warnings.push(err.message),
            },
            "tv" => match self.shows(query, page, sort).await {
                Ok((items, more)) => {
                    let filtered = if filter_active {
                        items
                            .into_iter()
                            .filter(|i| matches_filters(i, filters))
                            .collect()
                    } else {
                        items
                    };
                    results.push(filtered);
                    has_more = more;
                }
                Err(_) => warnings.push("TV catalog is unavailable. Try again shortly.".to_string()),
            },
            _ => {
                let (m_res, t_res) = tokio::join!(
                    self.movies(query, page, sort, filters),
                    self.shows(query, page, sort),
                );
                match m_res {
                    Ok((items, more)) => {
                        let filtered = if filter_active {
                            items
                                .into_iter()
                                .filter(|i| matches_filters(i, filters))
                                .collect()
                        } else {
                            items
                        };
                        results.push(filtered);
                        has_more = has_more || more;
                    }
                    Err(err) => warnings.push(err.message),
                }
                match t_res {
                    Ok((items, more)) => {
                        let filtered = if filter_active {
                            items
                                .into_iter()
                                .filter(|i| matches_filters(i, filters))
                                .collect()
                        } else {
                            items
                        };
                        results.push(filtered);
                        has_more = has_more || more;
                    }
                    Err(_) => {
                        warnings.push("TV catalog is unavailable. Try again shortly.".to_string())
                    }
                }
            }
        }

        let mut merged = if results.len() == 1 {
            results.pop().unwrap()
        } else {
            let max_len = results.iter().map(Vec::len).max().unwrap_or(0);
            let mut out = Vec::new();
            for i in 0..max_len {
                for list in &results {
                    if i < list.len() {
                        out.push(list[i].clone());
                    }
                }
            }
            out
        };

        if sort == "rating" {
            merged.sort_by(|a, b| {
                let ra = a.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
                let rb = b.get("rating").and_then(Value::as_f64).unwrap_or(0.0);
                rb.partial_cmp(&ra).unwrap_or(std::cmp::Ordering::Equal)
            });
        } else if sort == "newest" {
            merged.sort_by(|a, b| {
                let ya = year_as_i64(a.get("year"));
                let yb = year_as_i64(b.get("year"));
                yb.cmp(&ya)
            });
        }

        let page_complete = warnings.is_empty();
        json!({
            "items": merged,
            "hasMore": has_more,
            "warnings": warnings,
            "pageComplete": page_complete,
        })
    }

    async fn title_reference(
        &self,
        payload: &Map<String, Value>,
    ) -> Result<(Value, BindingKey), String> {
        if let Some(receipt_val) = payload.get("receiptId") {
            let Some(receipt_id) = receipt_val.as_str().filter(|s| receipt_re().is_match(s)) else {
                return Err("Invalid saved selection.".to_string());
            };
            for forbidden in ["source", "kind", "id", "seasonId"] {
                if payload.contains_key(forbidden) {
                    return Err("Use either a saved selection or a catalog reference.".to_string());
                }
            }
            let id = receipt_id.to_owned();
            let row: Option<String> = self
                .with_inbox(move |conn| {
                    conn.query_row("SELECT payload FROM selections WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(|e| e.to_string())
                })
                .await?;
            let Some(json_str) = row else {
                return Err("This saved selection is no longer available.".to_string());
            };
            let item: Value =
                serde_json::from_str(&json_str).map_err(|_| "Invalid saved selection.".to_string())?;
            let k = selection_key(&item);
            return Ok((item, (k.0, k.1, k.2, k.3, receipt_id.to_string())));
        }

        let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
        let source = payload.get("source").and_then(Value::as_str).unwrap_or("");
        let valid_pair = match kind {
            "movie" => source == "tmdb" || source == "yts",
            "tv" => source == "tvmaze",
            _ => false,
        };
        if !valid_pair {
            return Err("Choose a title from the current catalog.".to_string());
        }
        let Some(item_id) = payload
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| num_re().is_match(s))
        else {
            return Err("Invalid title ID.".to_string());
        };
        let norm_id = normalize_numeric_str(item_id);

        let season_id = match payload.get("seasonId") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if kind == "tv" && num_re().is_match(s) => {
                Some(normalize_numeric_str(s))
            }
            _ => return Err("Invalid season selection.".to_string()),
        };

        let mut item = json!({
            "source": source,
            "kind": kind,
            "id": norm_id,
        });
        if let Some(ref sid) = season_id {
            item.as_object_mut()
                .unwrap()
                .insert("season".to_string(), json!({ "id": sid }));
        }
        let k = selection_key(&item);
        Ok((item, (k.0, k.1, k.2, k.3, String::new())))
    }

    async fn resolved_reference(
        &self,
        payload: &Map<String, Value>,
        for_release: bool,
    ) -> Result<(Value, Option<Value>, BindingKey), ApiFailure> {
        let (reference, binding) = self
            .title_reference(payload)
            .await
            .map_err(ApiFailure::BadRequest)?;
        let (ref source, ref kind, ref item_id, ref season_id, ref receipt_id) = binding;

        let mut item = if source == "yts" {
            let cfg = self.integrations.config().await;
            if receipt_id.is_empty() || cfg.effective_release_provider == "yts" {
                YTSClient::new().details(item_id).await?
            } else if !for_release {
                reference
            } else {
                let imdb = reference
                    .get("imdbId")
                    .and_then(Value::as_str)
                    .filter(|s| imdb_re().is_match(s))
                    .ok_or_else(|| {
                        IntegrationError::new(
                            "Find this movie in the current catalog to choose a release.",
                            "legacy_title_unmapped",
                            409,
                        )
                    })?;
                let key = imdb.to_owned();
                let mapped: Option<String> = self
                    .with_inbox(move |conn| {
                        Ok(conn
                            .query_row(
                                "SELECT tmdb FROM movie_mappings WHERE imdb = ?1",
                                [key],
                                |r| r.get(0),
                            )
                            .optional()
                            .unwrap_or(None))
                    })
                    .await
                    .map_err(ApiFailure::Internal)?;
                let tmdb = TMDBClient::new(&cfg.tmdb_read_access_token);
                let found = if let Some(tmdb_id) = mapped {
                    Some(tmdb.details(&tmdb_id).await?)
                } else {
                    tmdb.find_imdb(imdb).await?
                };
                let Some(found_movie) = found.filter(|m| m.get("imdbId").and_then(Value::as_str) == Some(imdb)) else {
                    return Err(ApiFailure::Integration(IntegrationError::new(
                        "Could not match this saved movie. Find it in the current catalog.",
                        "legacy_title_unmapped",
                        409,
                    )));
                };
                if let Some(tid) = found_movie.get("id").and_then(Value::as_str) {
                    let imdb = imdb.to_owned();
                    let tid = tid.to_owned();
                    let _ = self
                        .with_inbox(move |conn| {
                            conn.execute(
                                "INSERT OR REPLACE INTO movie_mappings (imdb, tmdb) VALUES (?1, ?2)",
                                rusqlite::params![imdb, tid],
                            )
                            .map_err(|e| e.to_string())?;
                            Ok(())
                        })
                        .await;
                }
                found_movie
            }
        } else if kind == "movie" {
            let cfg = self.integrations.config().await;
            TMDBClient::new(&cfg.tmdb_read_access_token)
                .details(item_id)
                .await?
        } else {
            let url = format!("https://api.tvmaze.com/shows/{item_id}");
            let raw = self
                .remote_json(&url)
                .await
                .map_err(|_| ApiFailure::Internal("Could not reach the catalog.".to_string()))?;
            tv_item(&raw)
        };

        let mut season_out = None;
        if !season_id.is_empty() {
            let seasons = self
                .show_seasons(item_id)
                .await
                .map_err(|_| ApiFailure::Internal("Could not reach the catalog.".to_string()))?;
            let found = seasons
                .into_iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(season_id.as_str()));
            let Some(season) = found else {
                return Err(ApiFailure::BadRequest(
                    "This season does not belong to the selected show".to_string(),
                ));
            };
            if let Some(obj) = item.as_object_mut() {
                obj.insert("season".to_string(), season.clone());
            }
            season_out = Some(season);
        }

        if for_release && kind == "tv" {
            let valid_num = season_out
                .as_ref()
                .and_then(|s| s.get("number"))
                .and_then(Value::as_i64)
                .is_some_and(|n| n >= 0);
            if !valid_num {
                return Err(ApiFailure::BadRequest(
                    "Choose a numbered TV season before finding releases.".to_string(),
                ));
            }
        }

        Ok((item, season_out, binding))
    }

    async fn selection_retry(&self, payload: &Map<String, Value>) -> Result<Option<Value>, String> {
        let payload = payload.to_owned();
        self.with_inbox(move |conn| Self::selection_retry_db(conn, &payload))
            .await
    }

    fn selection_retry_db(
        conn: &mut Connection,
        payload: &Map<String, Value>,
    ) -> Result<Option<Value>, String> {
        let Some(request_id) = payload
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| request_id_re().is_match(s))
        else {
            return Err("Invalid request ID".to_string());
        };
        let prior: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT payload, handler_status, handler_warning FROM selections WHERE id = ?1",
                [request_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((old_json, status, warning)) = prior {
            let old: Value =
                serde_json::from_str(&old_json).map_err(|_| "Corrupt selection".to_string())?;
            let mut candidate = Value::Object(payload.clone());
            if let Some(obj) = candidate.as_object_mut() {
                if !obj.contains_key("source") {
                    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
                    obj.insert(
                        "source".to_string(),
                        Value::String(if kind == "movie" { "yts" } else { "tvmaze" }.to_string()),
                    );
                }
                if let Some(sid) = obj.get("seasonId").cloned() {
                    obj.insert("season".to_string(), json!({ "id": sid }));
                }
            }
            if selection_key(&candidate) != selection_key(&old) {
                return Err("Request ID was already used for another title or season".to_string());
            }
            let mut resp = json!({
                "receiptId": request_id,
                "duplicate": true,
            });
            merge_handler_outcome(resp.as_object_mut().unwrap(), &status, warning.as_deref());
            return Ok(Some(resp));
        }
        Ok(None)
    }

    async fn receive_selection(&self, item: &Value, request_id: &str) -> Result<Value, String> {
        let item = item.to_owned();
        let request_id = request_id.to_owned();
        self.with_inbox(move |conn| Self::receive_selection_db(conn, &item, &request_id))
            .await
    }

    fn receive_selection_db(
        conn: &mut Connection,
        item: &Value,
        request_id: &str,
    ) -> Result<Value, String> {
        let now = Utc::now().to_rfc3339();
        {
            let prior: Option<(String, String, Option<String>)> = conn
                .query_row(
                    "SELECT payload, handler_status, handler_warning FROM selections WHERE id = ?1",
                    [request_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((old_json, status, warning)) = prior {
                let old: Value =
                    serde_json::from_str(&old_json).map_err(|_| "Corrupt selection".to_string())?;
                if selection_key(&old) != selection_key(item) {
                    return Err("Request ID was already used for another title or season".to_string());
                }
                let mut resp = json!({
                    "receiptId": request_id,
                    "duplicate": true,
                });
                merge_handler_outcome(resp.as_object_mut().unwrap(), &status, warning.as_deref());
                return Ok(resp);
            }
            let encoded = serde_json::to_string(item).map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO selections (id, created, payload, handler_status) VALUES (?1, ?2, ?3, 'succeeded')",
                rusqlite::params![request_id, now, encoded],
            )
            .map_err(|e| e.to_string())?;
        }
        let mut resp = json!({ "receiptId": request_id });
        merge_handler_outcome(resp.as_object_mut().unwrap(), "succeeded", None);
        Ok(resp)
    }

    fn inbox_items(conn: &mut Connection) -> Result<Vec<Value>, String> {
        let mut stmt = conn
            .prepare(
                "SELECT id, created, payload, handler_status, handler_warning \
                 FROM selections WHERE removed = 0 ORDER BY created DESC, rowid DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;

        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for row in rows.flatten() {
            let (receipt_id, created, payload_str, status, warning) = row;
            let Ok(mut item) = serde_json::from_str::<Value>(&payload_str) else {
                continue;
            };
            let key = selection_key(&item);
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(obj) = item.as_object_mut() {
                obj.remove("torrents");
                obj.remove("magnetUri");
                obj.insert("source".to_string(), Value::String(key.0));
                obj.insert("receiptId".to_string(), Value::String(receipt_id));
                obj.insert("receivedAt".to_string(), Value::String(created));
                merge_handler_outcome(obj, &status, warning.as_deref());
            }
            items.push(item);
            if items.len() == 50 {
                break;
            }
        }
        Ok(items)
    }

    async fn remove_inbox_item(&self, receipt_id: &str) -> Result<Value, String> {
        let receipt_id = receipt_id.to_owned();
        self.with_inbox(move |conn| Self::remove_inbox_item_db(conn, &receipt_id))
            .await
    }

    fn remove_inbox_item_db(conn: &mut Connection, receipt_id: &str) -> Result<Value, String> {
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT payload, removed FROM selections WHERE id = ?1",
                [receipt_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((payload_str, _)) = row {
            if let Ok(item) = serde_json::from_str::<Value>(&payload_str) {
                let target_key = selection_key(&item);
                let matching_ids: Vec<String> = {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, payload FROM selections WHERE removed = 0 ORDER BY created DESC, rowid DESC",
                        )
                        .map_err(|e| e.to_string())?;
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .filter_map(|(id, p)| {
                            let val: Value = serde_json::from_str(&p).ok()?;
                            (selection_key(&val) == target_key).then_some(id)
                        })
                        .collect()
                };
                if let Some(first) = matching_ids.first() {
                    if first != receipt_id {
                        return Ok(json!({ "removed": false, "stale": true }));
                    }
                    let tx = conn.transaction().map_err(|e| e.to_string())?;
                    for id in matching_ids {
                        tx.execute("UPDATE selections SET removed = 1 WHERE id = ?1", [id])
                            .map_err(|e| e.to_string())?;
                    }
                    tx.commit().map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(json!({ "removed": true }))
    }

    fn check_authorized(
        &self,
        headers: &HeaderMap,
        peer_ip: IpAddr,
    ) -> Result<AuthContext, Response> {
        let accepts_gz = accepts_gzip(headers);
        if let Some(origin_raw) = headers.get(ORIGIN).and_then(|v| v.to_str().ok()) {
            let origin_netloc = Url::parse(origin_raw)
                .ok()
                .and_then(|u| {
                    let h = u.host_str()?.to_string();
                    Some(match u.port() {
                        Some(p) => format!("{h}:{p}"),
                        None => h,
                    })
                })
                .unwrap_or_default();
            let host = headers.get(HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
            if origin_netloc != host {
                return Err(json_response(
                    StatusCode::FORBIDDEN,
                    &json!({ "error": "Use the app on this server to connect." }),
                    accepts_gz,
                ));
            }
        }

        let now = Instant::now();
        let is_device = headers.contains_key("x-device-token");
        let bucket = (peer_ip, is_device);
        let mut failures = self.failures.lock();
        if let Some(attempts) = failures.get_mut(&bucket) {
            attempts.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
            if attempts.len() >= 10 {
                return Err(json_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    &json!({ "error": "Too many pairing attempts. Wait one minute." }),
                    accepts_gz,
                ));
            }
        }
        let auth = if let Some(token) = headers.get("x-device-token") {
            self.devices
                .verify(token.as_bytes())
                .map(AuthContext::Device)
        } else {
            let provided = headers
                .get("x-pairing-code")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            bool::from(
                Sha256::digest(provided.as_bytes())
                    .as_slice()
                    .ct_eq(&self.pairing_digest),
            )
            .then_some(AuthContext::PairingCode)
        };
        if let Some(auth) = auth {
            failures.remove(&bucket);
            return Ok(auth);
        }
        failures.entry(bucket).or_default().push(now);
        let error = if is_device {
            json!({"error":"This device is no longer paired. Enter the connection code from your computer.", "code":"device_revoked"})
        } else {
            json!({"error":"Enter the pairing code shown on your computer."})
        };
        Err(json_response(StatusCode::UNAUTHORIZED, &error, accepts_gz))
    }

    fn load_static_asset(
        &self,
        path: &Path,
        embedded: Option<&'static [u8]>,
    ) -> Option<Arc<CachedStaticAsset>> {
        let stamp = if embedded.is_some() {
            None
        } else {
            let meta = std::fs::metadata(path).ok()?;
            Some((meta.modified().ok(), meta.len()))
        };
        {
            let cache = self.static_cache.lock();
            if let Some(asset) = cache.0.get(path) {
                if asset.stamp == stamp {
                    return Some(Arc::clone(asset));
                }
            }
        }
        let raw = match embedded {
            Some(bytes) => Bytes::from_static(bytes),
            None => Bytes::from(std::fs::read(path).ok()?),
        };
        let ctype = mime_guess::from_path(path)
            .first_or_octet_stream()
            .essence_str()
            .to_string();
        let digest = hex::encode(Sha256::digest(&raw));
        let etag = format!("\"{}\"", &digest[..16]);
        let compressible = ctype.starts_with("text/")
            || ctype == "application/javascript"
            || ctype == "application/json"
            || ctype == "image/svg+xml";
        let gz = if raw.len() >= 512 && compressible {
            compress_gzip(&raw, Compression::default()).filter(|g| g.len() < raw.len())
        } else {
            None
        };
        let asset = Arc::new(CachedStaticAsset {
            stamp,
            content_type: ctype,
            etag,
            raw,
            gz: gz.map(Bytes::from),
        });
        let mut cache = self.static_cache.lock();
        if cache.0.len() >= 128 && !cache.0.contains_key(path) {
            if let Some(oldest) = cache.1.first().cloned() {
                cache.1.remove(0);
                cache.0.remove(&oldest);
            }
        }
        cache.1.retain(|p| p != path);
        cache.1.push(path.to_path_buf());
        cache.0.insert(path.to_path_buf(), Arc::clone(&asset));
        Some(asset)
    }

    pub async fn shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(ref eng) = self.engine {
            eng.close().await;
        }
    }
}

pub struct RunningServer {
    pub port: u16,
    pub desktop_origin: String,
    pub pairing_code: String,
    pub phone_link: Option<String>,
    pub phone_qr: Option<String>,
    pub phone_error: Option<String>,
    pub torrent_engine_ready: bool,
    pub torrent_engine_error: String,
    pub backend: Arc<AppBackend>,
    cancel: CancellationToken,
    join_handle: tokio::task::JoinHandle<()>,
}

impl RunningServer {
    pub async fn start(opts: ServerOptions) -> Result<Self, String> {
        if let Some(ref code) = opts.pairing_code {
            validate_pairing_code(code)?;
        }
        let listener = bind_exclusive_listener(&opts.bind_host, opts.port)?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("Could not read bound address: {e}"))?;
        let bound_ip = local_addr.ip();
        let actual_port = local_addr.port();

        let backend = AppBackend::initialize(&opts).await?;
        let cancel = CancellationToken::new();
        let router = build_router(Arc::clone(&backend));

        let shutdown_token = cancel.clone();
        let join_handle = tokio::spawn(async move {
            let service = router.into_make_service_with_connect_info::<SocketAddr>();
            let _ = axum::serve(listener, service)
                .with_graceful_shutdown(async move {
                    shutdown_token.cancelled().await;
                })
                .await;
        });

        let desktop_origin = match bound_ip {
            IpAddr::V4(v4) if v4.is_unspecified() => format!("http://127.0.0.1:{actual_port}"),
            IpAddr::V4(v4) => format!("http://{v4}:{actual_port}"),
            IpAddr::V6(v6) if v6.is_unspecified() => format!("http://[::1]:{actual_port}"),
            IpAddr::V6(v6) => format!("http://[{v6}]:{actual_port}"),
        };
        let detected_phone = if opts.phone_host.is_some() {
            detect_phone_host(opts.phone_host.as_deref())
        } else if bound_ip.is_loopback() {
            Err("Server is bound to localhost only; bind to 0.0.0.0 or a LAN IP for phone access."
                .to_string())
        } else if !bound_ip.is_unspecified() {
            Ok(match bound_ip {
                IpAddr::V4(v4) => v4.to_string(),
                IpAddr::V6(v6) => format!("[{v6}]"),
            })
        } else {
            detect_phone_host(None)
        };
        let (phone_link, phone_qr, phone_error) = match detected_phone {
            Ok(host) => {
                let link = format!("http://{host}:{actual_port}/");
                match encode_qr_bits(&link) {
                    Ok(bits) => (Some(link), Some(bits), None),
                    Err(e) => (Some(link), None, Some(e)),
                }
            }
            Err(err) => (None, None, Some(err)),
        };

        let torrent_engine_ready = backend.engine.as_ref().is_some_and(|e| e.is_ready());
        let torrent_engine_error = backend.engine_error.clone();
        let pairing_code = backend.pairing_code.clone();

        Ok(Self {
            port: actual_port,
            desktop_origin,
            pairing_code,
            phone_link,
            phone_qr,
            phone_error,
            torrent_engine_ready,
            torrent_engine_error,
            backend,
            cancel,
            join_handle,
        })
    }

    pub async fn shutdown(self) {
        self.backend.stopping.store(true, Ordering::Release);
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.join_handle).await;
        self.backend.shutdown().await;
    }
}

/// Information emitted once the in-process backend has bound its port and initialized storage.
#[derive(Clone, Debug)]
pub struct EmbeddedStartInfo {
    pub desktop_origin: String,
    pub pairing_code: String,
    pub phone_link: Option<String>,
    pub phone_qr: Option<String>,
    pub phone_error: Option<String>,
}

/// Synchronous wrapper owning a dedicated Tokio runtime thread for embedding `RunningServer`
/// inside the Rune desktop executable without spawning any subprocesses.
pub struct EmbeddedServer {
    shutdown_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    stopped: Arc<AtomicBool>,
}

impl EmbeddedServer {
    pub fn start(
        opts: ServerOptions,
        on_result: impl FnOnce(Result<EmbeddedStartInfo, String>) + Send + 'static,
    ) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_bg = Arc::clone(&stopped);

        let handle = std::thread::Builder::new()
            .name("couch-backend".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .thread_name("couch-rt")
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        on_result(Err(format!("Could not initialize async runtime: {err}")));
                        stopped_bg.store(true, Ordering::Release);
                        return;
                    }
                };
                rt.block_on(async move {
                    match RunningServer::start(opts).await {
                        Ok(server) => {
                            let info = EmbeddedStartInfo {
                                desktop_origin: server.desktop_origin.clone(),
                                pairing_code: server.pairing_code.clone(),
                                phone_link: server.phone_link.clone(),
                                phone_qr: server.phone_qr.clone(),
                                phone_error: server.phone_error.clone(),
                            };
                            on_result(Ok(info));
                            let _ = rx.await;
                            server.shutdown().await;
                        }
                        Err(err) => {
                            on_result(Err(err));
                        }
                    }
                });
                stopped_bg.store(true, Ordering::Release);
            })
            .ok();

        Self {
            shutdown_tx: Mutex::new(Some(tx)),
            thread: Mutex::new(handle),
            stopped,
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub fn shutdown_graceful(&self, timeout: Duration) {
        if let Some(tx) = self.shutdown_tx.lock().take() {
            let _ = tx.send(());
        }
        let handle = self.thread.lock().take();
        if let Some(h) = handle {
            let start = Instant::now();
            while !h.is_finished() && start.elapsed() < timeout {
                std::thread::sleep(Duration::from_millis(25));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
        self.stopped.store(true, Ordering::Release);
    }
}

/// Binds a TCP listener with `SO_EXCLUSIVEADDRUSE` on Windows so a second Couch Cue
/// instance can never hijack the same port (matching `server.py::ThreadingHTTPServer`).
pub fn bind_exclusive_listener(host: &str, port: u16) -> Result<TcpListener, String> {
    let ip: IpAddr = host
        .parse()
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let addr = SocketAddr::new(ip, port);
    let domain = match addr {
        SocketAddr::V4(_) => Domain::IPV4,
        SocketAddr::V6(_) => Domain::IPV6,
    };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
        .map_err(|e| format!("Could not create socket: {e}"))?;

    #[cfg(windows)]
    {
        // SO_EXCLUSIVEADDRUSE prevents another process from binding the same port.
        let _ = sock.set_reuse_address(false);
        unsafe {
            use std::os::windows::io::AsRawSocket;
            const SOL_SOCKET: i32 = 0xffff;
            const SO_EXCLUSIVEADDRUSE: i32 = !0x0004; // (~SO_REUSEADDR)
            unsafe extern "system" {
                fn setsockopt(
                    s: usize,
                    level: i32,
                    optname: i32,
                    optval: *const i8,
                    optlen: i32,
                ) -> i32;
            }
            let one: i32 = 1;
            let _ = setsockopt(
                sock.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                (&one as *const i32).cast(),
                std::mem::size_of::<i32>() as i32,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = sock.set_reuse_address(true);
    }

    sock.set_nonblocking(true)
        .map_err(|e| format!("Could not configure listener: {e}"))?;
    sock.bind(&addr.into()).map_err(|_| {
        format!(
            "Could not listen on port {port}. Stop the existing Couch Cue server before starting another, or change PORT in .env."
        )
    })?;
    sock.listen(64)
        .map_err(|e| format!("Could not listen on port {port}: {e}"))?;

    let std_listener: std::net::TcpListener = sock.into();
    TcpListener::from_std(std_listener)
        .map_err(|e| format!("Could not register listener with Tokio: {e}"))
}

pub fn build_router(state: Arc<AppBackend>) -> Router {
    Router::new()
        .route("/", any(dispatch_request))
        .route("/{*path}", any(dispatch_request))
        .with_state(state)
}

async fn dispatch_request(
    State(state): State<Arc<AppBackend>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let headers = req.headers().clone();
    let accepts_gz = accepts_gzip(&headers);
    let can_manage = is_loopback_peer(peer.ip());

    if method == Method::GET {
        return handle_get(&state, peer.ip(), &path, &query, &headers, can_manage, accepts_gz).await;
    }
    if method == Method::POST {
        return handle_post(&state, peer.ip(), &path, &headers, can_manage, accepts_gz, req.into_body())
            .await;
    }
    json_response(
        StatusCode::METHOD_NOT_ALLOWED,
        &json!({ "error": "Method not allowed" }),
        accepts_gz,
    )
}

async fn handle_get(
    state: &Arc<AppBackend>,
    peer_ip: IpAddr,
    path: &str,
    query: &str,
    headers: &HeaderMap,
    can_manage: bool,
    accepts_gz: bool,
) -> Response {
    if path == "/api/health" {
        return json_response(
            StatusCode::OK,
            &json!({ "name": "Couch Cue", "online": true }),
            accepts_gz,
        );
    }

    if path.starts_with("/api/") {
        let auth = match state.check_authorized(headers, peer_ip) {
            Ok(auth) => auth,
            Err(resp) => return resp,
        };
        let args = parse_query_map(query);
        if path == "/api/downloads/poster" {
            return handle_download_poster(state, &args, accepts_gz).await;
        }
        let outcome = handle_api_get(state, path, &args, can_manage, auth).await;
        return match outcome {
            Ok(val) => json_response(StatusCode::OK, &val, accepts_gz),
            Err(err) => api_failure_response(err, accepts_gz, false),
        };
    }

    serve_static(state, path, headers, accepts_gz)
}

async fn handle_download_poster(
    state: &Arc<AppBackend>,
    args: &HashMap<String, Vec<String>>,
    accepts_gz: bool,
) -> Response {
    let torrent_id = if args.len() == 1 {
        args.get("torrentId")
            .filter(|v| v.len() == 1)
            .map(|v| v[0].as_str())
            .filter(|id| hex_hash_re().is_match(id))
    } else {
        None
    };
    let Some(torrent_id) = torrent_id else {
        return api_failure_response(
            ApiFailure::BadRequest("Select a valid torrent.".to_string()),
            accepts_gz,
            false,
        );
    };
    let eng = match state.require_engine() {
        Ok(eng) => eng,
        Err(err) => return api_failure_response(ApiFailure::Torrent(err), accepts_gz, false),
    };
    let Some(url) = eng.poster_url(torrent_id) else {
        return api_failure_response(
            ApiFailure::NotFound("Poster not found.".to_string()),
            accepts_gz,
            false,
        );
    };
    match state.fetch_poster_image(&url).await {
        Ok((mime, bytes)) => {
            let mut resp = Response::new(Body::from(bytes));
            *resp.status_mut() = StatusCode::OK;
            let hdrs = resp.headers_mut();
            if let Ok(ct) = HeaderValue::from_str(&mime) {
                hdrs.insert(CONTENT_TYPE, ct);
            }
            hdrs.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
            hdrs.insert(
                "x-content-type-options",
                HeaderValue::from_static("nosniff"),
            );
            resp
        }
        Err(err) => api_failure_response(err, accepts_gz, false),
    }
}

fn rescue_target(
    engine: &TorrentEngine,
    id: Option<&str>,
) -> Result<(String, DownloadCatalogRef), ApiFailure> {
    let tid = id
        .filter(|s| hex_hash_re().is_match(s))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let catalog = engine.rescue_reference(&tid).ok_or_else(|| {
        ApiFailure::BadRequest("This download cannot be replaced. Refresh Downloads.".into())
    })?;
    Ok((tid, catalog))
}

async fn handle_api_get(
    state: &Arc<AppBackend>,
    path: &str,
    args: &HashMap<String, Vec<String>>,
    can_manage: bool,
    auth: AuthContext,
) -> Result<Value, ApiFailure> {
    match path {
        "/api/devices" => {
            if !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Manage devices on the server PC.".into(),
                ));
            }
            Ok(json!({"items":state.devices.list()}))
        }
        "/api/library" => {
            if args
                .iter()
                .any(|(key, values)| key != "refresh" || values != &["1"])
            {
                return Err(ApiFailure::BadRequest("Invalid library query.".into()));
            }
            Ok(LibraryIndex::query(
                &state.library_index,
                args.contains_key("refresh"),
                None,
            ))
        }
        "/api/status" => {
            let (mode, current) = match auth {
                AuthContext::Device(record) => ("device", Some(record)),
                AuthContext::PairingCode => ("pairing_code", None),
            };
            let ready = state.engine.as_ref().is_some_and(|e| e.is_ready());
            let err = state
                .engine
                .as_ref()
                .map(|e| e.error_message())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| state.engine_error.clone());
            Ok(json!({
                "name": state.hostname,
                "online": true,
                "devicePairingAvailable": true,
                "authMode": mode,
                "currentDevice": current,
                "libraryIndexAvailable": true,
                "torrentEngineReady": ready,
                "torrentEngineError": err,
                "canManageFolders": can_manage,
                "torrentMoveEnabled": can_manage && ready,
            }))
        }
        "/api/options" => Ok(serde_json::to_value(state.download_options()).unwrap()),
        "/api/integrations" => {
            let snap = state.integrations.snapshot(can_manage).await;
            Ok(serde_json::to_value(snap).unwrap())
        }
        "/api/media-libraries" => {
            if !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Change folder locations in Settings on the computer running Couch Cue."
                        .to_string(),
                ));
            }
            if !state.library_index.lock().discovers_media_servers() {
                return Ok(json!({"items": [], "servers": [], "warnings": []}));
            }
            let libs = tokio::task::spawn_blocking(discover_libraries)
                .await
                .map_err(|e| ApiFailure::Internal(e.to_string()))?;
            Ok(serde_json::to_value(libs).unwrap())
        }
        "/api/releases" | "/api/details" => {
            let allowed = ["source", "kind", "id", "seasonId", "receiptId", "refresh"];
            if args.keys().any(|k| !allowed.contains(&k.as_str()))
                || args.values().any(|v| v.len() != 1)
            {
                return Err(ApiFailure::BadRequest("Invalid title reference.".to_string()));
            }
            let mut reference = Map::new();
            for (k, v) in args {
                if k != "refresh" {
                    reference.insert(k.clone(), Value::String(v[0].clone()));
                }
            }
            let for_release = path == "/api/releases";
            let (item, season, binding) = state.resolved_reference(&reference, for_release).await?;
            if !for_release {
                return Ok(item);
            }
            let refresh = first_arg(args, "refresh") == Some("1");
            let found = state
                .releases
                .search(item, season, binding, refresh)
                .await?;
            Ok(serde_json::to_value(found).unwrap())
        }
        "/api/downloads/rescue-releases" => {
            if args
                .iter()
                .any(|(k, v)| !matches!(k.as_str(), "torrentId" | "refresh") || v.len() != 1)
                || first_arg(args, "refresh").is_some_and(|v| v != "1")
            {
                return Err(ApiFailure::BadRequest("Invalid release search.".into()));
            }
            let (tid, catalog) =
                rescue_target(state.require_engine()?, first_arg(args, "torrentId"))?;
            let mut reference = if catalog.receipt_id.is_empty() {
                json!({"source":catalog.source,"kind":catalog.kind,"id":catalog.id})
            } else {
                json!({"receiptId":catalog.receipt_id})
            };
            if !catalog.season_id.is_empty() && catalog.receipt_id.is_empty() {
                reference["seasonId"] = json!(catalog.season_id);
            }
            let (item, season, binding) = state
                .resolved_reference(reference.as_object().unwrap(), true)
                .await?;
            let found = state
                .releases
                .search(item, season, binding, args.contains_key("refresh"))
                .await?;
            Ok(json!({
                "torrentId": tid,
                "title": catalog.title,
                "kind": catalog.kind,
                "seasonNumber": catalog.season_number,
                "items": state.releases.rescue_items(&found, &catalog),
                "warnings": found.warnings,
            }))
        }
        "/api/downloads" => {
            let offset_raw = first_arg(args, "offset").unwrap_or("0");
            let offset: usize = offset_raw
                .parse::<usize>()
                .ok()
                .filter(|&v| v <= 1_000_000)
                .ok_or_else(|| ApiFailure::BadRequest("Invalid torrent offset".to_string()))?;
            let eng = state.require_engine()?;
            let list = eng.list_torrents(100, offset)?;
            Ok(serde_json::to_value(list).unwrap())
        }
        "/api/seasons" => {
            let show_id = first_arg(args, "showId").unwrap_or("");
            if !num_re().is_match(show_id) {
                return Err(ApiFailure::BadRequest("Invalid show ID".to_string()));
            }
            let seasons = state
                .show_seasons(show_id)
                .await
                .map_err(|_| ApiFailure::Internal("Could not reach the catalog.".to_string()))?;
            Ok(json!({ "items": seasons }))
        }
        "/api/search" => {
            let kind = first_arg(args, "kind").unwrap_or("all");
            if !matches!(kind, "all" | "movie" | "tv") {
                return Err(ApiFailure::BadRequest("Invalid catalog".to_string()));
            }
            let page_raw = first_arg(args, "page").unwrap_or("1");
            let page: i64 = page_raw
                .parse::<i64>()
                .ok()
                .filter(|&p| (1..=1000).contains(&p))
                .ok_or_else(|| ApiFailure::BadRequest("Invalid page".to_string()))?;
            let q: String = first_arg(args, "q")
                .unwrap_or("")
                .chars()
                .take(200)
                .collect();
            let sort = first_arg(args, "sort").unwrap_or("popular");
            let filters = parse_catalog_filters(args).map_err(ApiFailure::BadRequest)?;
            Ok(state.search(&q, kind, page, sort, &filters).await)
        }
        "/api/inbox" => {
            let items = state
                .with_inbox(AppBackend::inbox_items)
                .await
                .map_err(ApiFailure::Internal)?;
            Ok(json!({ "items": items }))
        }
        _ => Err(ApiFailure::NotFound("Endpoint not found".to_string())),
    }
}

async fn handle_post(
    state: &Arc<AppBackend>,
    peer_ip: IpAddr,
    path: &str,
    headers: &HeaderMap,
    can_manage: bool,
    accepts_gz: bool,
    body: Body,
) -> Response {
    let Some(limit) = post_body_limit(path) else {
        return json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": "Endpoint not found" }),
            accepts_gz,
        );
    };
    let auth = match state.check_authorized(headers, peer_ip) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };
    if state.stopping.load(Ordering::Acquire) {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({ "error": "Couch Cue is shutting down." }),
            accepts_gz,
        );
    }

    if let Some(cl_hdr) = headers.get(CONTENT_LENGTH).and_then(|v| v.to_str().ok()) {
        if let Ok(cl) = cl_hdr.parse::<usize>() {
            if cl > limit {
                return json_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &json!({ "error": "Request body is too large." }),
                    accepts_gz,
                );
            }
        }
    }

    let bytes = match axum::body::to_bytes(body, limit).await {
        Ok(b) => b,
        Err(_) => {
            return json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &json!({ "error": "Request body is too large." }),
                accepts_gz,
            );
        }
    };
    if bytes.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "Invalid request size" }),
            accepts_gz,
        );
    }
    let payload: Map<String, Value> = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => map,
        Ok(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Expected an object" }),
                accepts_gz,
            );
        }
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "Invalid JSON body" }),
                accepts_gz,
            );
        }
    };

    let outcome = handle_api_post(state, path, &payload, can_manage, auth).await;
    match outcome {
        Ok(val) => json_response(StatusCode::OK, &val, accepts_gz),
        Err(err) => api_failure_response(err, accepts_gz, path == "/api/downloads"),
    }
}

async fn handle_api_post(
    state: &Arc<AppBackend>,
    path: &str,
    payload: &Map<String, Value>,
    can_manage: bool,
    auth: AuthContext,
) -> Result<Value, ApiFailure> {
    match path {
        "/api/devices/pair" => {
            if !matches!(auth, AuthContext::PairingCode) {
                return Err(ApiFailure::Forbidden(
                    "Use the connection code to pair a device.".into(),
                ));
            }
            let label = match payload.get("label") {
                None if payload.is_empty() => String::new(),
                Some(Value::String(label)) if payload.len() == 1 => label.clone(),
                _ => return Err(ApiFailure::BadRequest("Invalid device name.".into())),
            };
            let store = state.devices.clone();
            let (record, token) = tokio::task::spawn_blocking(move || store.pair(&label))
                .await
                .map_err(|e| ApiFailure::Internal(e.to_string()))?
                .map_err(ApiFailure::BadRequest)?;
            let mut response = json!(record);
            response["token"] = Value::String(token);
            Ok(response)
        }
        "/api/devices/revoke" | "/api/devices/forget" => {
            let forget = path == "/api/devices/forget";
            let id = if forget {
                if !payload.is_empty() {
                    return Err(ApiFailure::BadRequest("Expected an empty object.".into()));
                }
                match auth {
                    AuthContext::Device(device) => device.device_id,
                    AuthContext::PairingCode => return Ok(json!({"forgotten":true})),
                }
            } else {
                if !can_manage {
                    return Err(ApiFailure::Forbidden(
                        "Manage devices on the server PC.".into(),
                    ));
                }
                payload
                    .get("deviceId")
                    .and_then(Value::as_str)
                    .filter(|id| payload.len() == 1 && valid_id(id))
                    .ok_or_else(|| ApiFailure::BadRequest("Invalid device ID.".into()))?
                    .to_owned()
            };
            let store = state.devices.clone();
            let target = id.clone();
            tokio::task::spawn_blocking(move || store.revoke(&target))
                .await
                .map_err(|e| ApiFailure::Internal(e.to_string()))?
                .map_err(|_| ApiFailure::Internal("Could not revoke device.".into()))?;
            Ok(if forget {
                json!({"forgotten":true})
            } else {
                json!({"revoked":true,"deviceId":id})
            })
        }
        "/api/library/match" => {
            let request: LibraryRequest = serde_json::from_value(Value::Object(payload.clone()))
                .map_err(|_| ApiFailure::BadRequest("Invalid library request.".into()))?;
            if !request.valid() {
                return Err(ApiFailure::BadRequest(
                    "Check up to 100 valid library items.".into(),
                ));
            }
            Ok(LibraryIndex::query(
                &state.library_index,
                request.refresh,
                Some(request.items),
            ))
        }
        "/api/options" => {
            let touches_folders = ["tvFolder", "moviesFolder", "downloadFolder"]
                .iter()
                .any(|k| payload.contains_key(*k));
            if touches_folders && !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Change folder locations in Settings on the computer running Couch Cue."
                        .to_string(),
                ));
            }
            let saved = state.save_options(payload).await?;
            Ok(serde_json::to_value(saved).unwrap())
        }
        "/api/integrations" => {
            if !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Configure connections in Settings on the PC running Couch Cue.".to_string(),
                ));
            }
            let saved = state
                .integrations
                .save(payload)
                .await
                .map_err(ApiFailure::BadRequest)?;
            Ok(serde_json::to_value(saved).unwrap())
        }
        "/api/integrations/test" => {
            if !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Configure connections in Settings on the PC running Couch Cue.".to_string(),
                ));
            }
            if payload.len() != 1 {
                return Err(ApiFailure::BadRequest("Choose a connection to test.".to_string()));
            }
            let provider = payload
                .get("provider")
                .and_then(Value::as_str)
                .filter(|p| *p == "prowlarr" || *p == "tmdb")
                .ok_or_else(|| ApiFailure::BadRequest("Choose a connection to test.".to_string()))?;
            let cfg = state.integrations.config().await;
            if provider == "prowlarr" {
                let client = ProwlarrClient::new(
                    &cfg.prowlarr_url,
                    &cfg.prowlarr_api_key,
                    &cfg.prowlarr_indexer_ids,
                    &cfg.prowlarr_redirect_hosts,
                )?;
                let res = client.test_connection().await?;
                Ok(serde_json::to_value(res).unwrap())
            } else {
                TMDBClient::new(&cfg.tmdb_read_access_token)
                    .movies("", 1, "popular", None)
                    .await?;
                Ok(json!({ "ok": true }))
            }
        }
        "/api/inbox/remove" => {
            let receipt_id = payload
                .get("receiptId")
                .and_then(Value::as_str)
                .filter(|s| payload.len() == 1 && receipt_re().is_match(s))
                .ok_or_else(|| {
                    ApiFailure::BadRequest(
                        "Select a saved entry; only receiptId is accepted.".to_string(),
                    )
                })?;
            state
                .remove_inbox_item(receipt_id)
                .await
                .map_err(ApiFailure::Internal)
        }
        "/api/downloads/rescue" => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Rescue {
                torrent_id: String,
                release_id: String,
                delete_files: bool,
            }
            let request: Rescue =
                serde_json::from_value(Value::Object(payload.clone())).map_err(|_| {
                    ApiFailure::BadRequest(
                        "Choose a download, release and whether to delete files.".into(),
                    )
                })?;
            let engine = state.require_engine()?;
            let (tid, old) = rescue_target(engine, Some(&request.torrent_id))?;
            let binding = (old.source, old.kind, old.id, old.season_id, old.receipt_id);
            let next = state.releases.catalog(&request.release_id, &binding)?;
            let eng = Arc::clone(engine);
            let target = tid.clone();
            let ack = state
                .releases
                .submit_rescue(&request.release_id, binding, move |torrent| async move {
                    eng.replace(&target, torrent, next, request.delete_files)
                        .await
                        .map_err(|e| ApiFailure::BadRequest(e.0))
                })
                .await?;
            let message = if request.delete_files {
                "Download replaced. Incomplete files deleted."
            } else {
                "Download replaced. Incomplete files kept."
            };
            Ok(json!({
                "replacedTorrentId": tid,
                "torrentId": ack.torrent_id,
                "duplicate": ack.duplicate,
                "deletedOldFiles": request.delete_files,
                "message": message,
            }))
        }
        "/api/downloads/pause" | "/api/downloads/resume" => {
            let torrent_id = payload
                .get("torrentId")
                .and_then(Value::as_str)
                .filter(|s| payload.len() == 1 && hex_hash_re().is_match(s))
                .ok_or_else(|| {
                    ApiFailure::BadRequest(
                        "Select a valid torrent; only torrentId is accepted.".to_string(),
                    )
                })?;
            let eng = state.require_engine()?;
            let msg = if path.ends_with("/pause") {
                eng.pause(torrent_id).await?
            } else {
                eng.resume(torrent_id).await?
            };
            Ok(serde_json::to_value(msg).unwrap())
        }
        "/api/downloads/recover-storage" => {
            if !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Change folder locations in Settings on the computer running Couch Cue."
                        .to_string(),
                ));
            }
            let torrent_id = payload
                .get("torrentId")
                .and_then(Value::as_str)
                .filter(|s| hex_hash_re().is_match(s));
            let choice = payload
                .get("choice")
                .and_then(Value::as_str)
                .filter(|c| *c == "source" || *c == "destination");
            if payload.len() != 2 || torrent_id.is_none() || choice.is_none() {
                return Err(ApiFailure::BadRequest(
                    "Select a valid torrent and recovery location.".to_string(),
                ));
            }
            let eng = state.require_engine()?;
            let msg = eng
                .recover_storage(torrent_id.unwrap(), choice.unwrap())
                .await?;
            Ok(serde_json::to_value(msg).unwrap())
        }
        "/api/downloads/remove" => {
            let torrent_id = payload
                .get("torrentId")
                .and_then(Value::as_str)
                .filter(|s| hex_hash_re().is_match(s))
                .ok_or_else(|| ApiFailure::BadRequest("Select a valid torrent.".to_string()))?;
            if payload
                .keys()
                .any(|k| k != "torrentId" && k != "deleteFiles")
            {
                return Err(ApiFailure::BadRequest(
                    "Only torrentId and a boolean deleteFiles are accepted.".to_string(),
                ));
            }
            let delete_files = match payload.get("deleteFiles") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(ApiFailure::BadRequest(
                        "Only torrentId and a boolean deleteFiles are accepted.".to_string(),
                    ));
                }
            };
            let eng = state.require_engine()?;
            let msg = eng.remove(torrent_id, delete_files).await?;
            Ok(serde_json::to_value(msg).unwrap())
        }
        "/api/downloads/move" => {
            if !can_manage {
                return Err(ApiFailure::Forbidden(
                    "Change folder locations in Settings on the computer running Couch Cue."
                        .to_string(),
                ));
            }
            let torrent_id = payload
                .get("torrentId")
                .and_then(Value::as_str)
                .filter(|s| hex_hash_re().is_match(s))
                .ok_or_else(|| ApiFailure::BadRequest("Select a valid torrent.".to_string()))?;
            let folder_key = payload
                .get("folder")
                .and_then(Value::as_str)
                .filter(|k| matches!(*k, "tvFolder" | "moviesFolder" | "custom"))
                .ok_or_else(|| ApiFailure::BadRequest("Select a destination folder.".to_string()))?;
            let raw_dest = if folder_key == "custom" {
                payload
                    .get("destination")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            } else {
                let opts = state.download_options();
                if folder_key == "tvFolder" {
                    opts.tv_folder
                } else {
                    opts.movies_folder
                }
            };
            let destination = checked_folder(&raw_dest).map_err(ApiFailure::BadRequest)?;
            let eng = state.require_engine()?;
            let msg = eng.relocate(torrent_id, &destination).await?;
            Ok(serde_json::to_value(msg).unwrap())
        }
        "/api/downloads" => {
            let allowed = [
                "source",
                "kind",
                "id",
                "seasonId",
                "receiptId",
                "releaseId",
                "magnetUri",
            ];
            if payload.keys().any(|k| !allowed.contains(&k.as_str())) {
                return Err(ApiFailure::BadRequest(
                    "Choose a current release or a manual TV magnet.".to_string(),
                ));
            }
            let has_release = payload.contains_key("releaseId");
            let has_magnet = payload.contains_key("magnetUri");
            if has_release == has_magnet {
                return Err(ApiFailure::BadRequest(
                    "Choose one release or one manual TV magnet.".to_string(),
                ));
            }
            let eng = Arc::clone(state.require_engine()?);
            if has_magnet {
                if payload.get("kind").and_then(Value::as_str) != Some("tv")
                    || payload.contains_key("receiptId")
                {
                    return Err(ApiFailure::BadRequest(
                        "Manual magnets are available for TV selections.".to_string(),
                    ));
                }
                let raw_magnet = payload
                    .get("magnetUri")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "Paste a valid magnet link (up to 3500 characters).".to_string(),
                        )
                    })?;
                let validated =
                    tv_magnet(raw_magnet, "TV selection").map_err(ApiFailure::BadRequest)?;
                let (item, season, binding) = state.resolved_reference(payload, false).await?;
                let base_title = crate::releases::display_title(
                    item.get("title").and_then(Value::as_str).unwrap_or("TV"),
                );
                let title = if let Some(num) = season
                    .as_ref()
                    .and_then(|s| s.get("number"))
                    .and_then(Value::as_i64)
                {
                    format!("{base_title} - Season {num}")
                } else {
                    base_title.to_string()
                };
                let poster = crate::releases::extract_poster_url(&item);
                let catalog = DownloadCatalogRef {
                    source: binding.0,
                    kind: binding.1,
                    id: binding.2,
                    season_id: binding.3,
                    title: base_title.into(),
                    season_number: season.as_ref().and_then(|s| s["number"].as_i64()),
                    ..Default::default()
                };
                let ack = eng
                    .add_with_catalog(
                        ResolvedTorrentSource {
                            magnet_uri: Some(validated.magnet_uri),
                            torrent_bytes: None,
                            expected_hashes: HashMap::new(),
                            hash: Some(validated.hash),
                            title: Some(title),
                            poster,
                        },
                        "tv",
                        None,
                        Some(catalog),
                    )
                    .await?;
                return Ok(serde_json::to_value(ack).unwrap());
            }

            let release_id = payload
                .get("releaseId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let (_, binding) = state
                .title_reference(payload)
                .await
                .map_err(ApiFailure::BadRequest)?;
            let kind = binding.1.clone();
            let catalog = state.releases.catalog(release_id, &binding)?;
            let ack = state
                .releases
                .submit(release_id, binding, move |torrent| async move {
                    eng.add_with_catalog(torrent, &kind, None, Some(catalog))
                        .await
                        .map_err(ApiFailure::Torrent)
                })
                .await?;
            Ok(serde_json::to_value(ack).unwrap())
        }
        "/api/selections" => {
            let allowed = ["source", "kind", "id", "requestId", "seasonId"];
            if payload.keys().any(|k| !allowed.contains(&k.as_str())) {
                return Err(ApiFailure::BadRequest("Invalid selection fields.".to_string()));
            }
            let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
            let id_ok = payload
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| num_re().is_match(s));
            if !matches!(kind, "movie" | "tv") || !id_ok {
                return Err(ApiFailure::BadRequest("Invalid title".to_string()));
            }
            if let Some(sid_val) = payload.get("seasonId") {
                let sid_ok = kind == "tv"
                    && sid_val
                        .as_str()
                        .is_some_and(|s| num_re().is_match(s));
                if !sid_ok {
                    return Err(ApiFailure::BadRequest("Invalid season selection".to_string()));
                }
            }
            if let Some(retry) = state
                .selection_retry(payload)
                .await
                .map_err(ApiFailure::BadRequest)?
            {
                return Ok(retry);
            }
            let request_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let (item, _, _) = state.resolved_reference(payload, false).await?;
            state
                .receive_selection(&item, request_id)
                .await
                .map_err(ApiFailure::BadRequest)
        }
        _ => Err(ApiFailure::NotFound("Endpoint not found".to_string())),
    }
}

pub(crate) fn serve_static(
    state: &Arc<AppBackend>,
    req_path: &str,
    headers: &HeaderMap,
    accepts_gz: bool,
) -> Response {
    let rel = req_path.trim_start_matches('/');
    let forbidden = || {
        json_response(StatusCode::FORBIDDEN, &json!({ "error": "Forbidden" }), accepts_gz)
    };
    let decoded = percent_encoding::percent_decode_str(rel).decode_utf8_lossy();
    if decoded.contains('\\') || decoded.split('/').any(|s| s == "..") || rel.contains(':') {
        return forbidden();
    }

    let unavailable = || {
        json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({ "error": "Run npm install and npm run build first." }),
            accepts_gz,
        )
    };
    // A build may create dist after startup. Cache only a successful resolution.
    let dist_root = if let Some(root) = state.dist_root.get() {
        Some(root)
    } else {
        let disk = state.dist_dir.clone().or_else(|| {
            let dir = state.root.join("dist");
            dir.join("index.html").is_file().then_some(dir)
        });
        if let Some(dir) = disk {
            match resolve_clean_path(&dir) {
                Ok(root) => Some(state.dist_root.get_or_init(|| root)),
                Err(_) => return unavailable(),
            }
        } else {
            None
        }
    };
    let (asset, is_fallback) = if let Some(root) = dist_root {
        let candidate = root.join(rel);
        let (target, fallback) = match resolve_clean_path(&candidate) {
            Ok(resolved) if !resolved.starts_with(root) => return forbidden(),
            Ok(resolved) if resolved.is_file() => (resolved, false),
            _ => match resolve_clean_path(&root.join("index.html")) {
                Ok(index) if index.starts_with(root) => (index, true),
                Ok(_) => return forbidden(),
                Err(_) => return unavailable(),
            },
        };
        (state.load_static_asset(&target, None), fallback)
    } else if has_embedded_dist() {
        let (name, bytes, fallback) = match get_embedded_asset(rel) {
            Some(bytes) => (rel, bytes, false),
            None => match get_embedded_asset("index.html") {
                Some(index) => ("index.html", index, true),
                None => return unavailable(),
            },
        };
        (state.load_static_asset(Path::new(name), Some(bytes)), fallback)
    } else {
        return unavailable();
    };
    let Some(asset) = asset else {
        return unavailable();
    };

    let is_immutable = !is_fallback && req_path.starts_with("/assets/");
    let cache_control = if is_immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    if let Some(inm) = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if inm.trim() == asset.etag
            || inm.split(',').any(|part| part.trim() == asset.etag)
        {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(ETAG, &asset.etag)
                .header(CACHE_CONTROL, cache_control)
                .header(VARY, "Accept-Encoding")
                .header("x-content-type-options", "nosniff")
                .header(REFERRER_POLICY, "no-referrer")
                .body(Body::empty())
                .unwrap();
        }
    }

    let (body, use_gz) = if accepts_gz {
        if let Some(ref gz) = asset.gz {
            (gz.clone(), true)
        } else {
            (asset.raw.clone(), false)
        }
    } else {
        (asset.raw.clone(), false)
    };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, &asset.content_type)
        .header(VARY, "Accept-Encoding")
        .header(ETAG, &asset.etag)
        .header(CACHE_CONTROL, cache_control)
        .header(CONTENT_LENGTH, body.len().to_string())
        .header("x-content-type-options", "nosniff")
        .header(REFERRER_POLICY, "no-referrer");
    if use_gz {
        builder = builder.header(CONTENT_ENCODING, "gzip");
    }
    builder.body(Body::from(body)).unwrap()
}

fn api_failure_response(err: ApiFailure, accepts_gz: bool, is_downloads_post: bool) -> Response {
    match err {
        ApiFailure::Integration(e) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY);
            json_response(
                status,
                &json!({ "error": e.message, "code": e.code }),
                accepts_gz,
            )
        }
        ApiFailure::Torrent(e) => {
            json_response(StatusCode::BAD_GATEWAY, &json!({ "error": e.0 }), accepts_gz)
        }
        ApiFailure::BadRequest(msg) => {
            json_response(StatusCode::BAD_REQUEST, &json!({ "error": msg }), accepts_gz)
        }
        ApiFailure::Forbidden(msg) => {
            json_response(StatusCode::FORBIDDEN, &json!({ "error": msg }), accepts_gz)
        }
        ApiFailure::NotFound(msg) => {
            json_response(StatusCode::NOT_FOUND, &json!({ "error": msg }), accepts_gz)
        }
        ApiFailure::Internal(_) => {
            let msg = if is_downloads_post {
                "Could not verify this title or start the download. Please retry."
            } else {
                "Could not reach the catalog. Please try again."
            };
            json_response(StatusCode::BAD_GATEWAY, &json!({ "error": msg }), accepts_gz)
        }
    }
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("gzip"))
}

fn compress_gzip(data: &[u8], level: Compression) -> Option<Vec<u8>> {
    let mut enc = GzEncoder::new(Vec::new(), level);
    enc.write_all(data).ok()?;
    enc.finish().ok()
}

fn json_response(status: StatusCode, value: &Value, accepts_gz: bool) -> Response {
    let mut body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let mut compressed = false;
    if body.len() >= 512 && accepts_gz {
        if let Some(gz) = compress_gzip(&body, Compression::fast()) {
            if gz.len() < body.len() {
                body = gz;
                compressed = true;
            }
        }
    }
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .header(VARY, HeaderValue::from_static("Accept-Encoding"))
        .header(CONTENT_LENGTH, body.len().to_string())
        .header(CACHE_CONTROL, HeaderValue::from_static("no-store"))
        .header("x-content-type-options", HeaderValue::from_static("nosniff"));
    if compressed {
        builder = builder.header(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    builder.body(Body::from(body)).unwrap()
}

pub fn parse_catalog_filters(args: &HashMap<String, Vec<String>>) -> Result<CatalogFilters, String> {
    let mut filters = CatalogFilters::default();
    if let Some(raw_genre) = first_arg(args, "genre").map(str::trim).filter(|s| !s.is_empty()) {
        if raw_genre.len() > 50 || !genre_re().is_match(raw_genre) {
            return Err("Invalid genre".to_string());
        }
        filters.genre = Some(raw_genre.to_string());
    }
    if let Some(yf) = first_arg(args, "yearFrom").filter(|s| !s.is_empty()) {
        let y: i32 = yf
            .parse::<i32>()
            .ok()
            .filter(|&v| year4_re().is_match(yf) && (1800..=2100).contains(&v))
            .ok_or_else(|| "Invalid year".to_string())?;
        filters.year_from = Some(y);
    }
    if let Some(yt) = first_arg(args, "yearTo").filter(|s| !s.is_empty()) {
        let y: i32 = yt
            .parse::<i32>()
            .ok()
            .filter(|&v| year4_re().is_match(yt) && (1800..=2100).contains(&v))
            .ok_or_else(|| "Invalid year".to_string())?;
        filters.year_to = Some(y);
    }
    if filters.year_from.unwrap_or(1800) > filters.year_to.unwrap_or(2100) {
        return Err("Invalid year range".to_string());
    }
    if let Some(mr) = first_arg(args, "minRating").filter(|s| !s.is_empty()) {
        if !rating_re().is_match(mr) {
            return Err("Invalid rating".to_string());
        }
        let val: f64 = mr.parse().map_err(|_| "Invalid rating".to_string())?;
        filters.min_rating = Some(val);
    }
    Ok(filters)
}

pub fn matches_filters(item: &Value, filters: &CatalogFilters) -> bool {
    let genre_key = |v: &str| -> String {
        let lower = v.to_lowercase();
        match lower.as_str() {
            "sci-fi" | "science-fiction" => "science fiction".to_string(),
            _ => lower,
        }
    };
    if let Some(ref g) = filters.genre {
        let wanted = genre_key(g);
        let has = item
            .get("genres")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .any(|it| genre_key(it) == wanted)
            });
        if !has {
            return false;
        }
    }
    if filters.year_from.is_some() || filters.year_to.is_some() {
        let year_str = match item.get("year") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if !year4_re().is_match(&year_str) {
            return false;
        }
        let y: i32 = year_str.parse().unwrap_or(0);
        if let Some(yf) = filters.year_from {
            if y < yf {
                return false;
            }
        }
        if let Some(yt) = filters.year_to {
            if y > yt {
                return false;
            }
        }
    }
    if let Some(min_r) = filters.min_rating {
        let rating = item.get("rating").and_then(Value::as_f64);
        match rating {
            Some(r) if r > 0.0 && r >= min_r => {}
            _ => return false,
        }
    }
    true
}

fn tv_item(s: &Value) -> Value {
    let img = s.get("image").and_then(Value::as_object);
    let original = img
        .and_then(|i| i.get("original"))
        .cloned()
        .unwrap_or(Value::Null);
    let medium = img
        .and_then(|i| i.get("medium"))
        .cloned()
        .unwrap_or(Value::Null);
    let thumb = if medium.is_null() {
        original.clone()
    } else {
        medium
    };
    let id_str = match s.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(st)) => st.clone(),
        _ => String::new(),
    };
    let premiered = s.get("premiered").and_then(Value::as_str).unwrap_or("");
    let year = premiered.chars().take(4).collect::<String>();
    let runtime = s
        .get("averageRuntime")
        .filter(|v| !v.is_null())
        .or_else(|| s.get("runtime"))
        .cloned()
        .unwrap_or(Value::Null);
    json!({
        "id": id_str,
        "kind": "tv",
        "source": "tvmaze",
        "title": s.get("name").and_then(Value::as_str).unwrap_or(""),
        "year": year,
        "rating": s.get("rating").and_then(|r| r.get("average")).cloned().unwrap_or(Value::Null),
        "runtime": runtime,
        "genres": s.get("genres").cloned().unwrap_or_else(|| json!([])),
        "poster": original,
        "posterThumb": thumb,
        "summary": plain_html(s.get("summary").and_then(Value::as_str).unwrap_or("")),
        "tvdbId": s.get("externals").and_then(|e| e.get("thetvdb")).cloned().unwrap_or(Value::Null),
        "imdbId": s.get("externals").and_then(|e| e.get("imdb")).cloned().unwrap_or(Value::Null),
        "language": s.get("language").cloned().unwrap_or(Value::Null),
        "status": s.get("status").cloned().unwrap_or(Value::Null),
    })
}

fn normalize_numeric_str(s: &str) -> String {
    if num_re().is_match(s) {
        s.parse::<u64>()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| s.to_string())
    } else {
        s.to_string()
    }
}

fn selection_key(item: &Value) -> (String, String, String, String) {
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let source = item
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| if kind == "movie" { "yts" } else { "tvmaze" }.to_string());
    let id = match item.get("id") {
        Some(Value::String(s)) => normalize_numeric_str(s),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let season_id = match item.get("season").and_then(|s| s.get("id")) {
        Some(Value::String(s)) => normalize_numeric_str(s),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    (source, kind, id, season_id)
}

fn merge_handler_outcome(obj: &mut Map<String, Value>, status: &str, warning: Option<&str>) {
    obj.insert("handlerStatus".to_string(), Value::String(status.to_string()));
    if let Some(w) = warning.filter(|s| !s.is_empty()) {
        obj.insert("handlerWarning".to_string(), Value::String(w.to_string()));
    } else if status == "pending" {
        obj.insert(
            "handlerWarning".to_string(),
            Value::String(
                "Saved on your computer; the custom handler has not confirmed completion."
                    .to_string(),
            ),
        );
    }
}

fn parse_query_map(query: &str) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        map.entry(k.into_owned()).or_default().push(v.into_owned());
    }
    map
}

fn first_arg<'a>(args: &'a HashMap<String, Vec<String>>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.first()).map(String::as_str)
}

fn strict_int(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn strict_number(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn year_as_i64(val: Option<&Value>) -> i64 {
    match val {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn init_inbox_db(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("Could not open inbox database: {e}"))?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA synchronous=NORMAL;\
         CREATE TABLE IF NOT EXISTS selections (id TEXT PRIMARY KEY, created TEXT, payload TEXT);\
         CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT);\
         CREATE TABLE IF NOT EXISTS movie_mappings (imdb TEXT PRIMARY KEY, tmdb TEXT NOT NULL);",
    )
    .map_err(|e| format!("Could not initialize inbox database: {e}"))?;

    let mut cols = HashSet::new();
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(selections)")
            .map_err(|e| e.to_string())?;
        let iter = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?;
        for col in iter.flatten() {
            cols.insert(col);
        }
    }
    if !cols.contains("handler_status") {
        conn.execute(
            "ALTER TABLE selections ADD COLUMN handler_status TEXT NOT NULL DEFAULT 'unknown'",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    if !cols.contains("handler_warning") {
        conn.execute("ALTER TABLE selections ADD COLUMN handler_warning TEXT", [])
            .map_err(|e| e.to_string())?;
    }
    if !cols.contains("removed") {
        conn.execute(
            "ALTER TABLE selections ADD COLUMN removed INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_selections_active ON selections(removed, created DESC)",
        [],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn load_download_options(conn: &Connection) -> DownloadOptions {
    let mut opts = DownloadOptions::default();
    let Ok(mut stmt) = conn.prepare("SELECT key, value FROM settings") else {
        return opts;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    }) else {
        return opts;
    };
    for (k, v) in rows.flatten() {
        match k.as_str() {
            "tvFolder" => opts.tv_folder = v,
            "moviesFolder" => opts.movies_folder = v,
            "downloadFolder" => opts.download_folder = v,
            "downloadLimitKiB" => {
                if let Ok(n) = v.parse::<i64>() {
                    opts.download_limit_ki_b = n;
                }
            }
            "uploadLimitKiB" => {
                if let Ok(n) = v.parse::<i64>() {
                    opts.upload_limit_ki_b = n;
                }
            }
            "maxDownloads" => {
                if let Ok(n) = v.parse::<i64>() {
                    opts.max_downloads = n;
                }
            }
            "seedingMode" => opts.seeding_mode = v,
            "seedRatio" => {
                if let Ok(r) = v.parse::<f64>() {
                    opts.seed_ratio = r;
                }
            }
            _ => {}
        }
    }
    opts
}

#[cfg(test)]
#[tokio::test]
async fn inbox_options_cache_tracks_successful_commits_only() {
    let tmp = tempfile::tempdir().unwrap();
    let app = AppBackend::initialize(&ServerOptions {
        start_torrent_engine: false,
        pairing_code: Some("test".into()),
        ..ServerOptions::for_root(tmp.path().to_owned())
    })
    .await
    .unwrap();
    let changes = json!({"maxDownloads": 3});
    let saved = app
        .save_options(changes.as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(saved.max_downloads, 3);
    assert_eq!(app.download_options(), saved);
    app.with_inbox(move |db| {
        assert_eq!(load_download_options(db), saved);
        assert_eq!(
            db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        assert_eq!(
            db.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            5000
        );
        db.execute_batch(
            "CREATE TEMP TRIGGER fail_settings BEFORE INSERT ON settings
            BEGIN SELECT RAISE(ABORT, 'failed save'); END;",
        )
        .unwrap();
        Ok(())
    })
    .await
    .unwrap();
    let rejected = json!({"maxDownloads": 4});
    assert!(
        app.save_options(rejected.as_object().unwrap())
            .await
            .is_err()
    );
    assert_eq!(app.download_options().max_downloads, 3);
    app.shutdown().await;
}

#[cfg(test)]
mod hot_path_tests {
    use super::*;

    async fn backend(root: &Path) -> Arc<AppBackend> {
        let mut opts = ServerOptions::for_root(root.to_owned());
        opts.dist_dir = None;
        opts.start_torrent_engine = false;
        opts.pairing_code = Some("Test99".into());
        AppBackend::initialize(&opts).await.unwrap()
    }

    async fn device_request(
        state: &Arc<AppBackend>,
        remote: bool,
        token: Option<&str>,
        path: &str,
        body: Option<Value>,
        expected: u16,
    ) -> Value {
        let peer = if remote {
            "192.0.2.1:1234"
        } else {
            "127.0.0.1:1234"
        };
        let mut req = Request::builder()
            .uri(format!("/api/{path}"))
            .header("x-pairing-code", "Test99");
        // A revoked token must win even if the code is valid.
        if let Some(token) = token {
            req = req.header("x-device-token", token);
        }
        let req = match body {
            Some(body) => req.method("POST").body(Body::from(body.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let response = dispatch_request(
            State(state.clone()),
            ConnectInfo(peer.parse().unwrap()),
            req,
        )
        .await;
        assert_eq!(response.status().as_u16(), expected, "{path}");
        serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn remembered_device_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let empty = Some(json!({}));
        let status = device_request(&state, true, None, "status", None, 200).await;
        assert_eq!(status["authMode"], "pairing_code");
        assert!(status["currentDevice"].is_null());
        device_request(
            &state,
            true,
            None,
            "devices/pair",
            Some(json!({"extra":true})),
            400,
        )
        .await;
        let paired = device_request(
            &state,
            true,
            None,
            "devices/pair",
            Some(json!({"label":"  My\nphone "})),
            200,
        )
        .await;
        let token = paired["token"].as_str();
        let db = Connection::open(state.data_dir.join("devices.sqlite3")).unwrap();
        let hash: Vec<u8> = db
            .query_row("SELECT token_hash FROM paired_devices", [], |r| r.get(0))
            .unwrap();
        assert!(hash == Sha256::digest(token.unwrap().as_bytes()).as_slice());
        drop(db);
        drop(state);
        let state = backend(tmp.path()).await;
        let status = device_request(&state, true, token, "status", None, 200).await;
        assert_eq!(status["authMode"], "device");
        assert_eq!(status["currentDevice"]["label"], "Myphone");
        device_request(&state, true, token, "devices/pair", empty.clone(), 403).await;
        device_request(&state, true, token, "devices", None, 403).await;
        let listed = device_request(&state, false, None, "devices", None, 200).await;
        assert_eq!(listed["items"][0].as_object().unwrap().len(), 4);
        assert!(!listed.to_string().contains(token.unwrap()));
        let target = Some(json!({"deviceId":paired["deviceId"]}));
        device_request(&state, true, token, "devices/revoke", target.clone(), 403).await;
        device_request(&state, false, None, "devices/revoke", target, 200).await;
        assert_eq!(
            device_request(&state, true, token, "status", None, 401).await["code"],
            "device_revoked"
        );
        let second = device_request(&state, true, None, "devices/pair", empty.clone(), 200).await;
        let token = second["token"].as_str();
        device_request(&state, true, token, "devices/forget", empty.clone(), 200).await;
        device_request(&state, true, token, "status", None, 401).await;
        let third = device_request(&state, true, None, "devices/pair", empty, 200).await;
        drop(state);
        let mut opts = ServerOptions::for_root(tmp.path().to_owned());
        opts.start_torrent_engine = false;
        opts.pairing_code = Some("Changed88".into());
        let rotated = AppBackend::initialize(&opts).await.unwrap();
        assert!(rotated.devices.list().is_empty());
        device_request(&rotated, true, third["token"].as_str(), "status", None, 401).await;
    }

    #[tokio::test]
    async fn rescue_preserves_history_and_only_removes_the_original_after_a_successful_add() {
        use crate::prowlarr::{InternalRelease, ReleaseSearchOutput};
        let temp = tempfile::tempdir().unwrap();
        let mut app = backend(temp.path()).await;
        let opts = DownloadOptions {
            download_folder: temp.path().join("downloads").to_string_lossy().into_owned(),
            ..Default::default()
        };
        let config = EngineConfig {
            isolated: true,
            stall_grace: Duration::from_millis(250),
        };
        let engine = TorrentEngine::start_with_config(temp.path(), opts.clone(), config.clone())
            .await
            .unwrap();
        let state = Arc::get_mut(&mut app).unwrap();
        state.engine = Some(engine.clone());
        state.releases = Arc::new(ReleaseBroker::with_providers(
            state.integrations.clone(),
            Arc::new(|_, _, _| {
                Box::pin(async {
                    let items = ["a", "b", "c"]
                        .into_iter()
                        .map(|letter| {
                            let hash = letter.repeat(40);
                            InternalRelease {
                                public: serde_json::from_value(
                                    json!({"title":format!("Series {letter}"),"indexer":"Fixture"}),
                                )
                                .unwrap(),
                                source_url: format!("magnet:?xt=urn:btih:{hash}"),
                                indexer_id: 0,
                                expected_hashes: HashMap::from([("v1".into(), hash)]),
                                magnet_only: true,
                            }
                        })
                        .collect();
                    Ok(ReleaseSearchOutput {
                        items,
                        warnings: vec![],
                    })
                })
            }),
            Arc::new(|_, rel| {
                Box::pin(async move {
                    Ok(ResolvedTorrentSource {
                        magnet_uri: Some(rel.source_url),
                        ..Default::default()
                    })
                })
            }),
        ));
        for (path, data) in [
            ("1", json!({"id":1,"name":"Series"})),
            ("1/seasons", json!([{"id":2,"number":1}])),
        ] {
            state.remote_cache.lock().entries.insert(
                format!("https://api.tvmaze.com/shows/{path}"),
                (Instant::now() + Duration::from_secs(120), data),
            );
        }
        let original = "a".repeat(40);
        // A loopback tracker keeps the isolated resolver waiting for metadata.
        let body = json!({
            "source": "tvmaze", "kind": "tv", "id": "1", "seasonId": "2",
            "magnetUri": format!("magnet:?xt=urn:btih:{original}&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce"),
        });
        handle_api_post(
            &app,
            "/api/downloads",
            body.as_object().unwrap(),
            true,
            AuthContext::PairingCode,
        )
        .await
        .unwrap();
        let current = || engine.list_torrents(10, 0).unwrap().items.remove(0);
        assert!(!current().stalled);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(current().stalled, "{:?}", current());
        engine.pause(&original).await.unwrap();
        assert!(!current().stalled);
        assert!(engine.rescue_reference(&original).is_none());
        engine.resume(&original).await.unwrap();
        assert!(!current().stalled);
        // Reject rescue if the replacement hash already exists in Downloads without mutating either torrent.
        let existing_hash = "d".repeat(40);
        let existing_magnet = format!(
            "magnet:?xt=urn:btih:{existing_hash}&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce"
        );
        engine
            .add(
                ResolvedTorrentSource {
                    magnet_uri: Some(existing_magnet.clone()),
                    title: Some("Other item".into()),
                    ..Default::default()
                },
                "tv",
            )
            .await
            .unwrap();
        engine.pause(&existing_hash).await.unwrap();
        let dup_ref = engine.rescue_reference(&original).unwrap();
        assert!(
            engine
                .replace(
                    &original,
                    ResolvedTorrentSource {
                        magnet_uri: Some(existing_magnet),
                        ..Default::default()
                    },
                    dup_ref,
                    true,
                )
                .await
                .is_err()
        );
        assert_eq!(engine.list_torrents(10, 0).unwrap().total, 2);
        assert!(engine.rescue_reference(&existing_hash).is_none());
        engine.remove(&existing_hash, false).await.unwrap();
        let reference = engine.rescue_reference(&original).unwrap();
        assert!(
            engine
                .replace(&original, ResolvedTorrentSource::default(), reference, true)
                .await
                .is_err()
        );
        assert_eq!(current().torrent_id, original);
        assert!(Path::new(&current().download_location).exists());
        for (id, index, delete) in [(original.clone(), 1, true), ("b".repeat(40), 2, false)] {
            let path = PathBuf::from(current().download_location);
            if !delete {
                std::fs::write(path.join("partial.bin"), b"partial").unwrap();
            }
            let args = HashMap::from([("torrentId".into(), vec![id.clone()])]);
            let found = handle_api_get(
                &app,
                "/api/downloads/rescue-releases",
                &args,
                true,
                AuthContext::PairingCode,
            )
            .await
            .unwrap();
            assert_eq!(found["items"][0]["alreadyTried"], true);
            assert_eq!(found["items"][index - 1]["alreadyTried"], true);
            assert_eq!(found["seasonNumber"], 1);
            assert_eq!(found["items"][index]["alreadyTried"], false);
            assert!(!found["items"].to_string().contains(&original));
            let invalid = json!({"torrentId":id,"releaseId":found["items"][index]["releaseId"],"deleteFiles":"false"});
            assert!(matches!(
                handle_api_post(
                    &app,
                    "/api/downloads/rescue",
                    invalid.as_object().unwrap(),
                    true,
                    AuthContext::PairingCode,
                )
                .await,
                Err(ApiFailure::BadRequest(_))
            ));
            let mut payload = json!({"torrentId":id,"releaseId":found["items"][index-1]["releaseId"],"deleteFiles":delete});
            assert!(matches!(
                handle_api_post(
                    &app,
                    "/api/downloads/rescue",
                    payload.as_object().unwrap(),
                    true,
                    AuthContext::PairingCode,
                )
                .await,
                Err(ApiFailure::BadRequest(_))
            ));
            assert_eq!(current().torrent_id, id);
            payload["releaseId"] = found["items"][index]["releaseId"].clone();
            let ack = handle_api_post(
                &app,
                "/api/downloads/rescue",
                payload.as_object().unwrap(),
                true,
                AuthContext::PairingCode,
            )
            .await
            .unwrap();
            assert_eq!(ack["deletedOldFiles"], delete);
            assert_eq!(path.exists(), !delete);
            if !delete {
                assert_eq!(std::fs::read(path.join("partial.bin")).unwrap(), b"partial");
            }
            assert_eq!(engine.list_torrents(10, 0).unwrap().total, 1);
        }
        engine.close().await;
        let restarted = TorrentEngine::start_with_config(temp.path(), opts, config)
            .await
            .unwrap();
        let catalog = restarted.rescue_reference(&"c".repeat(40)).unwrap();
        assert_eq!(catalog.tried_hashes.len(), 3);
        assert_eq!(catalog.tried_release_titles, ["Series b", "Series c"]);
        assert_eq!(catalog.season_number, Some(1));
        restarted.close().await;
    }

    #[tokio::test]
    async fn static_cache_handles_late_build_and_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let headers = HeaderMap::new();
        let page = |gzip| serve_static(&state, "/route", &headers, gzip);
        if let Some(index) = get_embedded_asset("index.html") {
            let initial = page(false);
            assert_eq!(initial.status(), StatusCode::OK);
            let body = axum::body::to_bytes(initial.into_body(), usize::MAX).await.unwrap();
            assert_eq!(body, index);
        } else {
            assert_eq!(page(false).status(), StatusCode::SERVICE_UNAVAILABLE);
        }

        let dist = tmp.path().join("dist");
        std::fs::create_dir(&dist).unwrap();
        let index = dist.join("index.html");
        std::fs::write(&index, "hello".repeat(500)).unwrap();
        let cached = state
            .load_static_asset(&resolve_clean_path(&index).unwrap(), None)
            .unwrap();
        for gzip in [false, true] {
            let response = page(gzip);
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let expected = if gzip { cached.gz.as_ref().unwrap() } else { &cached.raw };
            assert_eq!(body.as_ptr(), expected.as_ptr());
        }
        std::fs::write(&index, "new build").unwrap();
        let body = axum::body::to_bytes(page(false).into_body(), 4096).await.unwrap();
        assert_eq!(body, "new build");

        std::fs::write(tmp.path().join("outside.html"), "private").unwrap();
        let escape = serve_static(&state, "/../outside.html", &headers, false);
        assert_eq!(escape.status(), StatusCode::FORBIDDEN);
        #[cfg(unix)]
        {
            std::fs::remove_file(&index).unwrap();
            std::os::unix::fs::symlink("../outside.html", &index).unwrap();
            assert_eq!(page(false).status(), StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn valid_pairing_only_clears_the_matching_peer() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let peer = IpAddr::from([127, 0, 0, 1]);
        let other = IpAddr::from([127, 0, 0, 2]);
        let mut valid = HeaderMap::new();
        valid.insert("x-pairing-code", "Test99".parse().unwrap());
        state.check_authorized(&valid, peer).unwrap();
        assert_eq!(state.failures.lock().capacity(), 0);
        for ip in [peer, other] {
            assert!(state.check_authorized(&HeaderMap::new(), ip).is_err());
        }
        // Valid device auth from the same IP must not clear pairing-code failures.
        let (_, token) = state.devices.pair("Phone").unwrap();
        let mut device_headers = HeaderMap::new();
        device_headers.insert("x-device-token", token.parse().unwrap());
        state.check_authorized(&device_headers, peer).unwrap();
        assert_eq!(state.failures.lock()[&(peer, false)].len(), 1);
        state.check_authorized(&valid, peer).unwrap();
        let failures = state.failures.lock();
        assert!(!failures.contains_key(&(peer, false)));
        assert_eq!(failures[&(other, false)].len(), 1);
    }
}
