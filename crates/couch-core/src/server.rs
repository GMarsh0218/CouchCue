//! Couch Cue Axum HTTP server: same-origin React hosting, catalog proxy,
//! durable selection inbox, integration settings, and embedded `librqbit` downloads.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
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
use crate::guest_invites::{GuestInviteRecord, GuestInviteStore};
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

const INTERNAL_ERROR: &str =
    "Something went wrong on your computer. Try again, or restart Couch Cue if it keeps happening.";
const CATALOG_UNREACHABLE: &str = "Could not reach the catalog. Please try again.";
const DOWNLOAD_UNVERIFIED: &str =
    "Could not verify this title or start the download. Please retry.";

fn catalog_unreachable() -> ApiFailure {
    IntegrationError::upstream(CATALOG_UNREACHABLE).into()
}

pub fn post_body_limit(path: &str) -> Option<usize> {
    match path {
        "/api/devices/pair"
        | "/api/devices/revoke"
        | "/api/devices/forget"
        | "/api/invites"
        | "/api/invites/revoke"
        | "/api/suggestions"
        | "/api/suggestions/approve"
        | "/api/suggestions/deny"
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

/// Finds the LAN address at runtime when there is no explicit `phone_host` override.
#[derive(Clone)]
pub struct PhoneHostDetector(Arc<dyn Fn() -> Option<String> + Send + Sync>);

impl PhoneHostDetector {
    pub fn new(detect: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(detect))
    }
}

impl std::fmt::Debug for PhoneHostDetector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhoneHostDetector")
    }
}

#[derive(Clone, Debug)]
pub struct ServerOptions {
    pub root: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub dist_dir: Option<PathBuf>,
    pub bind_host: String,
    pub port: u16,
    pub pairing_code: Option<String>,
    /// Explicit address override. It never changes while the server runs.
    pub phone_host: Option<String>,
    /// Used on each lookup when `phone_host` is None; without it the UDP route lookup is used.
    pub phone_host_detector: Option<PhoneHostDetector>,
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
        let pairing_code = std::env::var("PAIRING_CODE").ok().filter(|s| !s.is_empty());
        Self {
            root,
            data_dir: None,
            dist_dir: crate::paths::env_path("COUCH_DIST_DIR"),
            bind_host: "0.0.0.0".to_string(),
            port,
            pairing_code,
            phone_host: None,
            phone_host_detector: None,
            start_torrent_engine: true,
            isolated_torrent_engine: false,
            discover_media_libraries: !cfg!(test),
        }
    }
}

struct LanEndpointConfig {
    bound_ip: IpAddr,
    port: u16,
    phone_host: Option<String>,
    detector: Option<PhoneHostDetector>,
}

fn resolve_lan_host(
    bound_ip: IpAddr,
    phone_host: Option<&str>,
    detector: Option<&PhoneHostDetector>,
) -> Result<String, String> {
    if phone_host.is_some() {
        detect_phone_host(phone_host)
    } else if bound_ip.is_loopback() {
        Err(
            "Server is bound to localhost only; bind to 0.0.0.0 or a LAN IP for phone access."
                .to_string(),
        )
    } else if !bound_ip.is_unspecified() {
        Ok(match bound_ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        })
    } else if let Some(detector) = detector {
        (detector.0)().ok_or_else(|| {
            "Connect the computer to Wi-Fi or Ethernet. This screen updates on its own.".to_string()
        })
    } else {
        detect_phone_host(None)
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
    guest_invites: Arc<GuestInviteStore>,
    lan_config: OnceLock<LanEndpointConfig>,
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
    suggestion_submissions: Mutex<HashMap<String, Vec<Instant>>>,
    failures: Mutex<HashMap<(IpAddr, AuthKind), Vec<Instant>>>,
    dist_root: OnceLock<PathBuf>,
    static_cache: Mutex<(HashMap<PathBuf, Arc<CachedStaticAsset>>, Vec<PathBuf>)>,
    remote_cache: Mutex<RemoteJsonCache>,
    poster_cache: Mutex<PosterCache>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum AuthKind {
    PairingCode,
    Device,
    Guest,
}

enum AuthContext {
    PairingCode,
    Device(DeviceRecord),
    Guest(GuestInviteRecord),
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
            guest_invites: Arc::new(
                GuestInviteStore::open(&data_dir, &pairing_digest)
                    .map_err(|e| format!("Could not open suggestion links: {e}"))?,
            ),
            lan_config: OnceLock::new(),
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
            suggestion_submissions: Mutex::new(HashMap::new()),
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

    pub async fn save_options(
        &self,
        payload: &Map<String, Value>,
    ) -> Result<DownloadOptions, ApiFailure> {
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
            return Err(ApiFailure::BadRequest(
                "Unknown download setting.".to_string(),
            ));
        }

        let _lock = self.options_lock.lock().await;
        let previous = self.download_options();
        let mut next = previous.clone();

        for (key, val) in payload {
            match key.as_str() {
                "tvFolder" => {
                    let s = val.as_str().ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "Select an existing folder on the server PC.".to_string(),
                        )
                    })?;
                    next.tv_folder = if s.is_empty() {
                        String::new()
                    } else {
                        checked_folder(s).map_err(ApiFailure::BadRequest)?
                    };
                }
                "moviesFolder" => {
                    let s = val.as_str().ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "Select an existing folder on the server PC.".to_string(),
                        )
                    })?;
                    next.movies_folder = if s.is_empty() {
                        String::new()
                    } else {
                        checked_folder(s).map_err(ApiFailure::BadRequest)?
                    };
                }
                "downloadFolder" => {
                    let s = val.as_str().ok_or_else(|| {
                        ApiFailure::BadRequest(
                            "Select an existing folder on the server PC.".to_string(),
                        )
                    })?;
                    next.download_folder = checked_folder(s).map_err(ApiFailure::BadRequest)?;
                }
                "downloadLimitKiB" => {
                    let n = strict_int(val)
                        .filter(|&v| (0..=2_097_151).contains(&v))
                        .ok_or_else(|| {
                            ApiFailure::BadRequest(
                                "downloadLimitKiB must be a whole number between 0 and 2097151."
                                    .to_string(),
                            )
                        })?;
                    next.download_limit_ki_b = n;
                }
                "uploadLimitKiB" => {
                    let n = strict_int(val)
                        .filter(|&v| (0..=2_097_151).contains(&v))
                        .ok_or_else(|| {
                            ApiFailure::BadRequest(
                                "uploadLimitKiB must be a whole number between 0 and 2097151."
                                    .to_string(),
                            )
                        })?;
                    next.upload_limit_ki_b = n;
                }
                "maxDownloads" => {
                    let n = strict_int(val)
                        .filter(|&v| (1..=100).contains(&v))
                        .ok_or_else(|| {
                            ApiFailure::BadRequest(
                                "maxDownloads must be a whole number between 1 and 100."
                                    .to_string(),
                            )
                        })?;
                    next.max_downloads = n;
                }
                "seedingMode" => {
                    let s = val
                        .as_str()
                        .filter(|s| matches!(*s, "ratio" | "unlimited" | "stop"))
                        .ok_or_else(|| {
                            ApiFailure::BadRequest("Choose a valid seeding mode.".to_string())
                        })?;
                    next.seeding_mode = s.to_string();
                }
                "seedRatio" => {
                    let r = strict_number(val)
                        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1000.0)
                        .ok_or_else(|| {
                            ApiFailure::BadRequest(
                                "Seed ratio must be greater than zero and no more than 1000."
                                    .to_string(),
                            )
                        })?;
                    next.seed_ratio = r;
                }
                _ => {
                    return Err(ApiFailure::BadRequest(
                        "Unknown download setting.".to_string(),
                    ));
                }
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
                cache.entries.insert(
                    url.to_string(),
                    (Instant::now() + Duration::from_secs(300), val.clone()),
                );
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
            .map(|s| {
                s.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
            })
            .filter(|m| m.starts_with("image/"))
            .ok_or_else(|| ApiFailure::NotFound("Invalid poster response.".to_string()))?;

        if let Some(len) = resp.content_length() {
            if len > MAX_POSTER_BYTES as u64 {
                return Err(ApiFailure::NotFound(
                    "Poster image is too large.".to_string(),
                ));
            }
        }

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| ApiFailure::NotFound("Poster unavailable.".to_string()))?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_POSTER_BYTES {
                return Err(ApiFailure::NotFound(
                    "Poster image is too large.".to_string(),
                ));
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
            cache.entries.insert(
                url.to_string(),
                (
                    Instant::now() + POSTER_CACHE_TTL,
                    mime.clone(),
                    bytes.clone(),
                ),
            );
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
            .movies(
                query,
                page,
                sort,
                if filters.is_empty() {
                    None
                } else {
                    Some(filters)
                },
            )
            .await
    }

    async fn shows(
        &self,
        query: &str,
        page: i64,
        sort: &str,
    ) -> Result<(Vec<Value>, bool), String> {
        let mut data: Vec<Value> = if !query.is_empty() {
            if page > 1 {
                return Ok((Vec::new(), false));
            }
            let url = {
                let mut ser = form_urlencoded::Serializer::new(String::new());
                ser.append_pair("q", query);
                format!("https://api.tvmaze.com/search/shows?{}", ser.finish())
            };
            let raw = self
                .remote_json(&url)
                .await
                .map_err(|_| "tvmaze failed".to_string())?;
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
        let raw = self
            .remote_json(&url)
            .await
            .map_err(|_| "tvmaze failed".to_string())?;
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
                Err(_) => {
                    warnings.push("TV catalog is unavailable. Try again shortly.".to_string())
                }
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
    ) -> Result<(Value, BindingKey), ApiFailure> {
        let invalid = |message: &str| ApiFailure::BadRequest(message.to_string());
        if let Some(receipt_val) = payload.get("receiptId") {
            let Some(receipt_id) = receipt_val.as_str().filter(|s| receipt_re().is_match(s)) else {
                return Err(invalid("Invalid saved selection."));
            };
            for forbidden in ["source", "kind", "id", "seasonId"] {
                if payload.contains_key(forbidden) {
                    return Err(invalid(
                        "Use either a saved selection or a catalog reference.",
                    ));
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
                .await
                .map_err(ApiFailure::Internal)?;
            let Some(json_str) = row else {
                return Err(invalid("This saved selection is no longer available."));
            };
            let item: Value =
                serde_json::from_str(&json_str).map_err(|_| invalid("Invalid saved selection."))?;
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
            return Err(invalid("Choose a title from the current catalog."));
        }
        let Some(item_id) = payload
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| num_re().is_match(s))
        else {
            return Err(invalid("Invalid title ID."));
        };
        let norm_id = normalize_numeric_str(item_id);

        let season_id = match payload.get("seasonId") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if kind == "tv" && num_re().is_match(s) => {
                Some(normalize_numeric_str(s))
            }
            _ => return Err(invalid("Invalid season selection.")),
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
        let (reference, binding) = self.title_reference(payload).await?;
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
                let Some(found_movie) =
                    found.filter(|m| m.get("imdbId").and_then(Value::as_str) == Some(imdb))
                else {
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
                .map_err(|_| catalog_unreachable())?;
            tv_item(&raw)
        };

        let mut season_out = None;
        if !season_id.is_empty() {
            let season = self.validated_season(item_id, &season_id).await?;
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

    fn lan_endpoint(&self) -> (Option<String>, Option<String>) {
        let Some(cfg) = self.lan_config.get() else {
            return (None, None);
        };
        match resolve_lan_host(
            cfg.bound_ip,
            cfg.phone_host.as_deref(),
            cfg.detector.as_ref(),
        ) {
            Ok(host) => (Some(format!("http://{host}:{}", cfg.port)), None),
            Err(err) if cfg.bound_ip.is_loopback() => (None, Some(err)),
            Err(_) => (
                None,
                Some(
                    "Connect the computer to Wi-Fi or Ethernet and refresh to share links on your home network."
                        .to_string(),
                ),
            ),
        }
    }

    async fn validated_season(&self, show_id: &str, season_id: &str) -> Result<Value, ApiFailure> {
        self.show_seasons(show_id)
            .await
            .map_err(|_| catalog_unreachable())?
            .into_iter()
            .find(|s| s["id"] == season_id)
            .ok_or_else(|| {
                ApiFailure::BadRequest("This season does not belong to the selected show".into())
            })
    }

    async fn receive_suggestion(
        &self,
        payload: &Map<String, Value>,
        invite_id: String,
    ) -> Result<Value, ApiFailure> {
        let mut catalog = payload.clone();
        let name: String = catalog
            .remove("suggestedBy")
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let suggested_by = name.trim().to_owned();
        if !(1..=40).contains(&suggested_by.chars().count()) {
            return Err(ApiFailure::BadRequest(
                "Enter your name to send a suggestion.".into(),
            ));
        }
        let request_id = catalog
            .remove("requestId")
            .as_ref()
            .and_then(Value::as_str)
            .filter(|s| request_id_re().is_match(s))
            .ok_or_else(|| ApiFailure::BadRequest("Invalid request ID".into()))?
            .to_owned();
        if catalog
            .keys()
            .any(|k| !matches!(k.as_str(), "source" | "kind" | "id" | "seasonId"))
            || catalog.get("seasonId").is_some_and(Value::is_null)
        {
            return Err(ApiFailure::BadRequest("Invalid suggestion fields.".into()));
        }
        // Validate and normalize the catalog reference without fetching it on a retry.
        let (reference, _) = self.title_reference(&catalog).await?;
        let id = request_id.clone();
        let invite = invite_id.clone();
        if let Some(retry) = self
            .with_inbox(move |conn| suggestion_retry(conn, &id, &invite, &reference))
            .await
            .map_err(ApiFailure::Internal)?
        {
            return retry.response();
        }

        {
            let mut submissions = self.suggestion_submissions.lock();
            let now = Instant::now();
            submissions.retain(|_, times| {
                times.retain(|time| now.duration_since(*time) < Duration::from_secs(60));
                !times.is_empty()
            });
            let times = submissions.entry(invite_id.clone()).or_default();
            if times.len() >= 20 {
                return Err(IntegrationError::new(
                    "Too many suggestions sent. Wait a minute and try again.",
                    "suggestion_rate_limited",
                    429,
                )
                .into());
            }
            times.push(now);
        }
        let invite = invite_id.clone();
        if let Some(limit) = self
            .with_inbox(move |conn| suggestion_limit(conn, &invite))
            .await
            .map_err(ApiFailure::Internal)?
        {
            return limit.response();
        }
        let (mut item, _, _) = self.resolved_reference(&catalog, false).await?;
        strip_release_fields(&mut item);
        self.with_inbox(move |conn| {
            // Catalog resolution yielded the inbox lock. Check again before inserting.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            if let Some(retry) = suggestion_retry(&tx, &request_id, &invite_id, &item)? {
                return Ok(retry);
            }
            let key = selection_key(&item);
            let pending = pending_suggestions(&tx)?;
            if let Some(existing) = pending.iter().find(|entry| selection_key(entry) == key) {
                return Ok(SuggestionOutcome::Pending(existing["suggestionId"].clone()));
            }
            if let Some(limit) = suggestion_limit(&tx, &invite_id)? {
                return Ok(limit);
            }
            tx.execute(
                "INSERT INTO suggestions (id,invite_id,suggested_by,created_at,payload)
                 VALUES (?1,?2,?3,?4,?5)",
                rusqlite::params![
                    request_id,
                    invite_id,
                    suggested_by,
                    Utc::now().to_rfc3339(),
                    item.to_string()
                ],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(SuggestionOutcome::Created(request_id))
        })
        .await
        .map_err(ApiFailure::Internal)?
        .response()
    }

    async fn selection_retry(
        &self,
        payload: &Map<String, Value>,
    ) -> Result<Option<Value>, ApiFailure> {
        let payload = payload.to_owned();
        self.with_inbox(move |conn| Self::selection_retry_db(conn, &payload))
            .await
            .map_err(ApiFailure::Internal)?
    }

    fn selection_retry_db(
        conn: &mut Connection,
        payload: &Map<String, Value>,
    ) -> Result<Result<Option<Value>, ApiFailure>, String> {
        let Some(request_id) = payload
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| request_id_re().is_match(s))
        else {
            return Ok(Err(ApiFailure::BadRequest("Invalid request ID".into())));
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
            let Ok(old) = serde_json::from_str::<Value>(&old_json) else {
                return Ok(Err(ApiFailure::BadRequest("Corrupt selection".into())));
            };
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
                return Ok(Err(request_id_reused()));
            }
            let mut resp = json!({
                "receiptId": request_id,
                "duplicate": true,
            });
            merge_handler_outcome(resp.as_object_mut().unwrap(), &status, warning.as_deref());
            return Ok(Ok(Some(resp)));
        }
        Ok(Ok(None))
    }

    async fn receive_selection(&self, item: &Value, request_id: &str) -> Result<Value, ApiFailure> {
        let item = item.to_owned();
        let request_id = request_id.to_owned();
        self.with_inbox(move |conn| Self::receive_selection_db(conn, &item, &request_id))
            .await
            .map_err(ApiFailure::Internal)?
    }

    fn receive_selection_db(
        conn: &mut Connection,
        item: &Value,
        request_id: &str,
    ) -> Result<Result<Value, ApiFailure>, String> {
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
                let Ok(old) = serde_json::from_str::<Value>(&old_json) else {
                    return Ok(Err(ApiFailure::BadRequest("Corrupt selection".into())));
                };
                if selection_key(&old) != selection_key(item) {
                    return Ok(Err(request_id_reused()));
                }
                let mut resp = json!({
                    "receiptId": request_id,
                    "duplicate": true,
                });
                merge_handler_outcome(resp.as_object_mut().unwrap(), &status, warning.as_deref());
                return Ok(Ok(resp));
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
        Ok(Ok(resp))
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
        if headers.contains_key("x-guest-token")
            && (headers.contains_key("x-device-token") || headers.contains_key("x-pairing-code"))
        {
            return Err(json_response(
                StatusCode::BAD_REQUEST,
                &json!({"error":"Send only one authentication credential."}),
                accepts_gz,
            ));
        }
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
            let host = headers
                .get(HOST)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if origin_netloc != host {
                return Err(json_response(
                    StatusCode::FORBIDDEN,
                    &json!({ "error": "Use the app on this server to connect." }),
                    accepts_gz,
                ));
            }
        }

        let now = Instant::now();
        let kind = if headers.contains_key("x-device-token") {
            AuthKind::Device
        } else if headers.contains_key("x-guest-token") {
            AuthKind::Guest
        } else {
            AuthKind::PairingCode
        };
        let bucket = (peer_ip, kind);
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
        let auth = match kind {
            AuthKind::Device => self
                .devices
                .verify(headers["x-device-token"].as_bytes())
                .map(AuthContext::Device),
            AuthKind::Guest => self
                .guest_invites
                .verify(headers["x-guest-token"].as_bytes())
                .map(AuthContext::Guest),
            AuthKind::PairingCode => {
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
            }
        };
        if let Some(auth) = auth {
            failures.remove(&bucket);
            return Ok(auth);
        }
        failures.entry(bucket).or_default().push(now);
        let error = match kind {
            AuthKind::Device => {
                json!({"error":"This device is no longer paired. Enter the connection code from your computer.", "code":"device_revoked"})
            }
            AuthKind::Guest => {
                json!({"error":"This suggestion link is no longer active. Ask the host for a new link.", "code":"guest_revoked"})
            }
            AuthKind::PairingCode => {
                json!({"error":"Enter the pairing code shown on your computer."})
            }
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
        let desktop_origin = match bound_ip {
            IpAddr::V4(v4) if v4.is_unspecified() => format!("http://127.0.0.1:{actual_port}"),
            IpAddr::V4(v4) => format!("http://{v4}:{actual_port}"),
            IpAddr::V6(v6) if v6.is_unspecified() => format!("http://[::1]:{actual_port}"),
            IpAddr::V6(v6) => format!("http://[{v6}]:{actual_port}"),
        };
        let detected_phone = resolve_lan_host(
            bound_ip,
            opts.phone_host.as_deref(),
            opts.phone_host_detector.as_ref(),
        );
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

        let _ = backend.lan_config.set(LanEndpointConfig {
            bound_ip,
            port: actual_port,
            phone_host: opts.phone_host.clone(),
            detector: opts.phone_host_detector.clone(),
        });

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

/// Looks up the running server's current phone link from outside its runtime.
#[derive(Clone, Default)]
pub struct PhoneProbe(Arc<OnceLock<Weak<AppBackend>>>);

impl PhoneProbe {
    /// Resolved the same way as new suggestion links. `None` before startup and after shutdown.
    /// Runs address detection, so keep it off the UI thread.
    pub fn link(&self) -> Option<Result<String, String>> {
        let backend = self.0.get()?.upgrade()?;
        let cfg = backend.lan_config.get()?;
        Some(
            resolve_lan_host(
                cfg.bound_ip,
                cfg.phone_host.as_deref(),
                cfg.detector.as_ref(),
            )
            .map(|host| format!("http://{host}:{}/", cfg.port)),
        )
    }
}

/// Synchronous wrapper owning a dedicated Tokio runtime thread for embedding `RunningServer`
/// inside the Rune desktop executable without spawning any subprocesses.
pub struct EmbeddedServer {
    shutdown_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    stopped: Arc<AtomicBool>,
    phone: PhoneProbe,
}

impl EmbeddedServer {
    pub fn start(
        opts: ServerOptions,
        on_result: impl FnOnce(Result<EmbeddedStartInfo, String>) + Send + 'static,
    ) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_bg = Arc::clone(&stopped);
        let phone = PhoneProbe::default();
        let phone_bg = phone.clone();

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
                            let _ = phone_bg.0.set(Arc::downgrade(&server.backend));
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
            phone,
        }
    }

    pub fn phone_probe(&self) -> PhoneProbe {
        self.phone.clone()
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
    let ip: IpAddr = host.parse().unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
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
        return handle_get(
            &state,
            peer.ip(),
            &path,
            &query,
            &headers,
            can_manage,
            accepts_gz,
        )
        .await;
    }
    if method == Method::POST {
        return handle_post(
            &state,
            peer.ip(),
            &path,
            &headers,
            can_manage,
            accepts_gz,
            req.into_body(),
        )
        .await;
    }
    json_response(
        StatusCode::METHOD_NOT_ALLOWED,
        &json!({ "error": "Method not allowed" }),
        accepts_gz,
    )
}

const GUEST_FORBIDDEN: &str = "This action is not available with a suggestion link.";

fn guest_allowed(method: &Method, path: &str) -> bool {
    match *method {
        Method::GET => matches!(
            path,
            "/api/status" | "/api/search" | "/api/details" | "/api/seasons"
        ),
        Method::POST => matches!(path, "/api/library/match" | "/api/suggestions"),
        _ => false,
    }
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
    let health = || {
        json_response(
            StatusCode::OK,
            &json!({ "name": "Couch Cue", "online": true }),
            accepts_gz,
        )
    };
    if path == "/api/health" && !headers.contains_key("x-guest-token") {
        return health();
    }

    if path.starts_with("/api/") {
        let auth = match state.check_authorized(headers, peer_ip) {
            Ok(auth) => auth,
            Err(resp) => return resp,
        };
        let can_manage = can_manage && !matches!(auth, AuthContext::Guest(_));
        if matches!(auth, AuthContext::Guest(_)) && !guest_allowed(&Method::GET, path) {
            return api_failure_response(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()), accepts_gz);
        }
        let args = parse_query_map(query);
        if path == "/api/downloads/poster" {
            return handle_download_poster(state, &args, accepts_gz).await;
        }
        let outcome = handle_api_get(state, path, &args, can_manage, auth).await;
        return match outcome {
            Ok(val) => json_response(StatusCode::OK, &val, accepts_gz),
            Err(err) => api_failure_response(err, accepts_gz),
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
        );
    };
    let eng = match state.require_engine() {
        Ok(eng) => eng,
        Err(err) => return api_failure_response(ApiFailure::Torrent(err), accepts_gz),
    };
    let Some(url) = eng.poster_url(torrent_id) else {
        return api_failure_response(
            ApiFailure::NotFound("Poster not found.".to_string()),
            accepts_gz,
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
            hdrs.insert(
                CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=3600"),
            );
            hdrs.insert(
                "x-content-type-options",
                HeaderValue::from_static("nosniff"),
            );
            resp
        }
        Err(err) => api_failure_response(err, accepts_gz),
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
        "/api/invites" => {
            if matches!(auth, AuthContext::Guest(_)) {
                return Err(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()));
            }
            let (lan_base_url, lan_error) = state.lan_endpoint();
            Ok(json!({
                "items": state.guest_invites.list(),
                "lanBaseUrl": lan_base_url,
                "lanError": lan_error,
            }))
        }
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
                AuthContext::Guest(invite) => {
                    return Ok(json!({
                        "name": state.hostname,
                        "online": true,
                        "role": "guest",
                        "guestLabel": invite.label,
                        "libraryIndexAvailable": true,
                    }));
                }
            };
            let pending_count = state
                .with_inbox(|conn| {
                    conn.query_row(
                        "SELECT count(*) FROM suggestions WHERE status='pending'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())
                })
                .await
                .map_err(ApiFailure::Internal)?;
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
                "role": "owner",
                "guestInvitesAvailable": true,
                "pendingSuggestionsCount": pending_count,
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
            if matches!(auth, AuthContext::Guest(_)) && args.contains_key("receiptId") {
                return Err(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()));
            }
            let allowed = ["source", "kind", "id", "seasonId", "receiptId", "refresh"];
            if args.keys().any(|k| !allowed.contains(&k.as_str()))
                || args.values().any(|v| v.len() != 1)
            {
                return Err(ApiFailure::BadRequest(
                    "Invalid title reference.".to_string(),
                ));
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
                .map_err(|_| catalog_unreachable())?;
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
        "/api/inbox" => state
            .with_inbox(|conn| {
                let items = AppBackend::inbox_items(conn)?;
                let suggestions = pending_suggestions(conn)?;
                Ok(json!({ "items": items, "suggestions": suggestions }))
            })
            .await
            .map_err(ApiFailure::Internal),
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
    let auth = match state.check_authorized(headers, peer_ip) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };
    let can_manage = can_manage && !matches!(auth, AuthContext::Guest(_));
    if matches!(auth, AuthContext::Guest(_)) && !guest_allowed(&Method::POST, path) {
        return api_failure_response(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()), accepts_gz);
    }
    let Some(limit) = post_body_limit(path) else {
        return json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": "Endpoint not found" }),
            accepts_gz,
        );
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

    // Hyper drops this future when the client disconnects. Finish accepted changes in
    // their own task so a closed tab or timeout can't leave one half done.
    let task = {
        let state = Arc::clone(state);
        let path = path.to_owned();
        tokio::spawn(
            async move { handle_api_post(&state, &path, &payload, can_manage, auth).await },
        )
    };
    let outcome = task
        .await
        .unwrap_or_else(|e| Err(ApiFailure::Internal(e.to_string())));
    match outcome {
        Ok(val) => json_response(StatusCode::OK, &val, accepts_gz),
        Err(err) => api_failure_response(err, accepts_gz),
    }
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

async fn handle_api_post(
    state: &Arc<AppBackend>,
    path: &str,
    payload: &Map<String, Value>,
    can_manage: bool,
    auth: AuthContext,
) -> Result<Value, ApiFailure> {
    match path {
        "/api/invites" | "/api/invites/revoke" if matches!(auth, AuthContext::Guest(_)) => {
            Err(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()))
        }
        "/api/invites" => {
            let label = match payload.get("label") {
                None if payload.is_empty() => String::new(),
                Some(Value::String(label)) if payload.len() == 1 => label.clone(),
                _ => {
                    return Err(ApiFailure::BadRequest(
                        "Invalid suggestion link name.".into(),
                    ));
                }
            };
            let prefill_name: String = label
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .chars()
                .take(40)
                .collect();
            let store = state.guest_invites.clone();
            let (record, token) = tokio::task::spawn_blocking(move || store.create(&label))
                .await
                .map_err(|e| ApiFailure::Internal(e.to_string()))?
                .map_err(ApiFailure::BadRequest)?;
            let (lan_base_url, lan_error) = state.lan_endpoint();
            let share_url = lan_base_url.as_ref().map(|base| {
                let base = base.trim_end_matches('/');
                if prefill_name.is_empty() {
                    format!("{base}/#suggest={token}")
                } else {
                    format!(
                        "{base}/#suggest={token}&name={}",
                        encode_uri_component(&prefill_name)
                    )
                }
            });
            let (qr_bits, qr_error) = match share_url.as_deref() {
                Some(url) => match encode_qr_bits(url) {
                    Ok(bits) => (Some(bits), None),
                    Err(err) => (None, Some(err)),
                },
                None => (None, None),
            };
            let mut response = json!(record);
            response["token"] = Value::String(token);
            response["lanBaseUrl"] = json!(lan_base_url);
            response["lanError"] = json!(lan_error);
            response["shareUrl"] = json!(share_url);
            response["qrBits"] = json!(qr_bits);
            response["qrError"] = json!(qr_error);
            Ok(response)
        }
        "/api/invites/revoke" => {
            let id = payload
                .get("inviteId")
                .and_then(Value::as_str)
                .filter(|id| payload.len() == 1 && valid_id(id))
                .ok_or_else(|| ApiFailure::BadRequest("Invalid suggestion link ID.".into()))?
                .to_owned();
            let store = state.guest_invites.clone();
            let target = id.clone();
            tokio::task::spawn_blocking(move || store.revoke(&target))
                .await
                .map_err(|e| ApiFailure::Internal(e.to_string()))?
                .map_err(|_| ApiFailure::Failed("Could not revoke suggestion link."))?;
            Ok(json!({"revoked":true,"inviteId":id}))
        }
        "/api/suggestions" => {
            let AuthContext::Guest(invite) = auth else {
                return Err(ApiFailure::Forbidden(
                    "Use Save to inbox to save titles for yourself.".into(),
                ));
            };
            state.receive_suggestion(payload, invite.invite_id).await
        }
        "/api/suggestions/approve" | "/api/suggestions/deny" => {
            let approve = path == "/api/suggestions/approve";
            if payload.keys().any(|key| {
                key != "suggestionId"
                    && !(approve && matches!(key.as_str(), "saveToInbox" | "seasonId"))
            }) {
                return Err(ApiFailure::BadRequest(
                    "Invalid suggestion decision.".into(),
                ));
            }
            let save = match payload.get("saveToInbox") {
                None => false,
                Some(Value::Bool(value)) => *value,
                _ => {
                    return Err(ApiFailure::BadRequest(
                        "Invalid suggestion decision.".into(),
                    ));
                }
            };
            let id = suggestion_id(payload.get("suggestionId").unwrap_or(&Value::Null))?;
            let season = match payload.get("seasonId") {
                None => SeasonUpdate::Keep,
                Some(Value::Null) => {
                    if save {
                        SeasonUpdate::Clear
                    } else {
                        SeasonUpdate::Keep
                    }
                }
                Some(Value::String(sid)) if num_re().is_match(sid) => {
                    if save {
                        let check = id.clone();
                        let (status, raw) = state
                            .with_inbox(move |conn| {
                                conn.query_row(
                                    "SELECT status,payload FROM suggestions WHERE id=?1",
                                    [check],
                                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                                )
                                .optional()
                                .map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(ApiFailure::Internal)?
                            .ok_or_else(missing_suggestion)?;
                        if status == "denied" {
                            return Err(already_decided());
                        }
                        let item: Value = serde_json::from_str(&raw)
                            .map_err(|e| ApiFailure::Internal(e.to_string()))?;
                        if item["kind"] != "tv" {
                            return Err(ApiFailure::BadRequest("Invalid season selection".into()));
                        }
                        let show_id = item["id"]
                            .as_str()
                            .ok_or_else(|| ApiFailure::BadRequest("Invalid show".into()))?;
                        let norm_sid = normalize_numeric_str(sid);
                        SeasonUpdate::Set(state.validated_season(show_id, &norm_sid).await?)
                    } else {
                        SeasonUpdate::Keep
                    }
                }
                _ => return Err(ApiFailure::BadRequest("Invalid season selection".into())),
            };
            state
                .with_inbox(move |conn| decide_suggestion(conn, &id, approve, save, season))
                .await
                .map_err(ApiFailure::Internal)?
        }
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
                    AuthContext::Guest(_) => {
                        return Err(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()));
                    }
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
                .map_err(|_| ApiFailure::Failed("Could not revoke device."))?;
            Ok(if forget {
                json!({"forgotten":true})
            } else {
                json!({"revoked":true,"deviceId":id})
            })
        }
        "/api/library/match" => {
            let request: LibraryRequest = serde_json::from_value(Value::Object(payload.clone()))
                .map_err(|_| ApiFailure::BadRequest("Invalid library request.".into()))?;
            if matches!(auth, AuthContext::Guest(_)) && request.refresh {
                return Err(ApiFailure::Forbidden(GUEST_FORBIDDEN.into()));
            }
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
                return Err(ApiFailure::BadRequest(
                    "Choose a connection to test.".to_string(),
                ));
            }
            let provider = payload
                .get("provider")
                .and_then(Value::as_str)
                .filter(|p| *p == "prowlarr" || *p == "tmdb")
                .ok_or_else(|| {
                    ApiFailure::BadRequest("Choose a connection to test.".to_string())
                })?;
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
                .ok_or_else(|| {
                    ApiFailure::BadRequest("Select a destination folder.".to_string())
                })?;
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
                "suggestionId",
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
            let suggestion = if let Some(value) = payload.get("suggestionId") {
                let id = suggestion_id(value)?;
                if payload.contains_key("receiptId") {
                    return Err(ApiFailure::BadRequest(
                        "Choose either a suggestion or a saved entry.".into(),
                    ));
                }
                let check = id.clone();
                if !state
                    .with_inbox(move |conn| {
                        conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM suggestions WHERE id=?1 AND status='pending')",
                    [check], |row| row.get::<_,bool>(0)).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(ApiFailure::Internal)?
                {
                    return Err(already_decided());
                }
                Some(id)
            } else {
                None
            };
            let eng = Arc::clone(state.require_engine()?);
            let ack = if has_magnet {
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
                let (item, season, binding) = state
                    .resolved_reference(payload, false)
                    .await
                    .map_err(|err| match err {
                        ApiFailure::Integration(e) if e.message == CATALOG_UNREACHABLE => {
                            IntegrationError::upstream(DOWNLOAD_UNVERIFIED).into()
                        }
                        other => other,
                    })?;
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
                eng.add_with_catalog(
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
                .await?
            } else {
                let release_id = payload
                    .get("releaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (_, binding) = state.title_reference(payload).await?;
                let kind = binding.1.clone();
                let catalog = state.releases.catalog(release_id, &binding)?;
                state
                    .releases
                    .submit(release_id, binding, move |torrent| async move {
                        eng.add_with_catalog(torrent, &kind, None, Some(catalog))
                            .await
                            .map_err(ApiFailure::Torrent)
                    })
                    .await?
            };
            let mut response = serde_json::to_value(ack).unwrap();
            if let Some(id) = suggestion {
                let approved = state
                    .with_inbox(move |conn| {
                        let tx = conn.transaction().map_err(|e| e.to_string())?;
                        let changed =
                            mark_reviewed(&tx, &id, "approved", &Utc::now().to_rfc3339())?;
                        tx.commit().map_err(|e| e.to_string())?;
                        Ok(changed)
                    })
                    .await
                    .map_err(ApiFailure::Internal)?;
                response["suggestionApproved"] = json!(approved);
            }
            Ok(response)
        }
        "/api/selections" => {
            let allowed = ["source", "kind", "id", "requestId", "seasonId"];
            if payload.keys().any(|k| !allowed.contains(&k.as_str())) {
                return Err(ApiFailure::BadRequest(
                    "Invalid selection fields.".to_string(),
                ));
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
                let sid_ok = kind == "tv" && sid_val.as_str().is_some_and(|s| num_re().is_match(s));
                if !sid_ok {
                    return Err(ApiFailure::BadRequest(
                        "Invalid season selection".to_string(),
                    ));
                }
            }
            if let Some(retry) = state.selection_retry(payload).await? {
                return Ok(retry);
            }
            let request_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let (item, _, _) = state.resolved_reference(payload, false).await?;
            state.receive_selection(&item, request_id).await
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
        json_response(
            StatusCode::FORBIDDEN,
            &json!({ "error": "Forbidden" }),
            accepts_gz,
        )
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
        (
            state.load_static_asset(Path::new(name), Some(bytes)),
            fallback,
        )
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
        if inm.trim() == asset.etag || inm.split(',').any(|part| part.trim() == asset.etag) {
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

fn api_failure_response(err: ApiFailure, accepts_gz: bool) -> Response {
    match err {
        ApiFailure::Integration(e) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY);
            json_response(
                status,
                &json!({ "error": e.message, "code": e.code }),
                accepts_gz,
            )
        }
        ApiFailure::Torrent(e) => json_response(
            StatusCode::BAD_GATEWAY,
            &json!({ "error": e.0 }),
            accepts_gz,
        ),
        ApiFailure::BadRequest(msg) => json_response(
            StatusCode::BAD_REQUEST,
            &json!({ "error": msg }),
            accepts_gz,
        ),
        ApiFailure::Forbidden(msg) => {
            json_response(StatusCode::FORBIDDEN, &json!({ "error": msg }), accepts_gz)
        }
        ApiFailure::NotFound(msg) => {
            json_response(StatusCode::NOT_FOUND, &json!({ "error": msg }), accepts_gz)
        }
        ApiFailure::Failed(msg) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({ "error": msg }),
            accepts_gz,
        ),
        ApiFailure::Internal(_) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &json!({ "error": INTERNAL_ERROR }),
            accepts_gz,
        ),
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
        .header(
            "x-content-type-options",
            HeaderValue::from_static("nosniff"),
        );
    if compressed {
        builder = builder.header(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    builder.body(Body::from(body)).unwrap()
}

pub fn parse_catalog_filters(
    args: &HashMap<String, Vec<String>>,
) -> Result<CatalogFilters, String> {
    let mut filters = CatalogFilters::default();
    if let Some(raw_genre) = first_arg(args, "genre")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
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

fn strip_release_fields(item: &mut Value) {
    if let Some(obj) = item.as_object_mut() {
        obj.remove("torrents");
        obj.remove("magnetUri");
    }
}

fn suggestion_limit(conn: &Connection, invite: &str) -> Result<Option<SuggestionOutcome>, String> {
    conn.query_row("SELECT count(*) FILTER (WHERE invite_id=?1), count(*) FROM suggestions WHERE status='pending'", [invite], |row| {
        Ok(if row.get::<_,i64>(0)? >= 20 {
            Some(SuggestionOutcome::InviteFull)
        } else if row.get::<_,i64>(1)? >= 50 {
            Some(SuggestionOutcome::Full)
        } else { None })
    }).map_err(|e| e.to_string())
}

enum SuggestionOutcome {
    InviteFull,
    Created(String),
    Retried(String),
    Pending(Value),
    Conflict,
    Full,
}

impl SuggestionOutcome {
    fn response(self) -> Result<Value, ApiFailure> {
        match self {
            Self::Created(id) => {
                Ok(json!({"suggestionId":id,"duplicate":false,"alreadyPending":false}))
            }
            Self::Retried(id) => Ok(json!({"suggestionId":id,"duplicate":true})),
            Self::Pending(id) => {
                Ok(json!({"suggestionId":id,"duplicate":true,"alreadyPending":true}))
            }
            Self::Conflict => Err(request_id_reused()),
            Self::InviteFull => Err(ApiFailure::BadRequest(
                "You have too many pending suggestions. Ask the host to review them first.".into(),
            )),
            Self::Full => Err(ApiFailure::BadRequest(
                "The suggestion inbox is full. Ask the host to review pending suggestions.".into(),
            )),
        }
    }
}

fn request_id_reused() -> ApiFailure {
    ApiFailure::BadRequest("Request ID was already used for another title or season".into())
}

fn suggestion_retry(
    conn: &Connection,
    id: &str,
    invite_id: &str,
    item: &Value,
) -> Result<Option<SuggestionOutcome>, String> {
    let prior: Option<(String, String)> = conn
        .query_row(
            "SELECT invite_id,payload FROM suggestions WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((prior_invite, payload)) = prior else {
        return Ok(None);
    };
    if prior_invite != invite_id {
        return Ok(Some(SuggestionOutcome::Conflict));
    }
    let old = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
    if selection_key(&old) != selection_key(item) {
        return Ok(Some(SuggestionOutcome::Conflict));
    }
    Ok(Some(SuggestionOutcome::Retried(id.to_owned())))
}

fn pending_suggestions(conn: &Connection) -> Result<Vec<Value>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id,invite_id,suggested_by,created_at,payload FROM suggestions
         WHERE status='pending' ORDER BY created_at DESC, rowid DESC LIMIT 50",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    rows.map(|row| {
        let (id, invite, name, created, payload) = row.map_err(|e| e.to_string())?;
        let mut item: Value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
        strip_release_fields(&mut item);
        let source = selection_key(&item).0;
        let obj = item.as_object_mut().ok_or("Invalid suggestion payload")?;
        obj.insert("source".into(), Value::String(source));
        obj.insert("suggestionId".into(), Value::String(id));
        obj.insert("inviteId".into(), Value::String(invite));
        obj.insert("suggestedBy".into(), Value::String(name));
        obj.insert("suggestedAt".into(), Value::String(created));
        obj.insert("status".into(), json!("pending"));
        Ok(item)
    })
    .collect()
}

fn suggestion_id(value: &Value) -> Result<String, ApiFailure> {
    value
        .as_str()
        .filter(|id| receipt_re().is_match(id))
        .map(str::to_owned)
        .ok_or_else(|| ApiFailure::BadRequest("Invalid suggestion ID.".into()))
}

fn missing_suggestion() -> ApiFailure {
    ApiFailure::NotFound("This suggestion is no longer available.".into())
}

fn already_decided() -> ApiFailure {
    IntegrationError::new(
        "This suggestion was already reviewed.",
        "suggestion_already_decided",
        409,
    )
    .into()
}

fn mark_reviewed(conn: &Connection, id: &str, decision: &str, now: &str) -> Result<bool, String> {
    let changed = conn
        .execute(
            "UPDATE suggestions SET status=?1, decided_at=?2 WHERE id=?3 AND status='pending'",
            rusqlite::params![decision, now, id],
        )
        .map_err(|e| e.to_string())?;
    if changed > 0 {
        conn.execute(
            "DELETE FROM suggestions WHERE rowid IN (
            SELECT rowid FROM suggestions WHERE status!='pending'
            ORDER BY decided_at DESC,rowid DESC LIMIT -1 OFFSET 200)",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(changed > 0)
}

enum SeasonUpdate {
    Keep,
    Clear,
    Set(Value),
}

fn decide_suggestion(
    conn: &mut Connection,
    id: &str,
    approve: bool,
    save: bool,
    season: SeasonUpdate,
) -> Result<Result<Value, ApiFailure>, String> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let decision = if approve { "approved" } else { "denied" };
    let now = Utc::now().to_rfc3339();
    let changed = mark_reviewed(&tx, id, decision, &now)?;
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT payload,decided_at,status FROM suggestions WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((mut payload, decided_at, status)) = row else {
        return Ok(Err(missing_suggestion()));
    };
    if status != decision {
        return Ok(Err(already_decided()));
    }
    match season {
        SeasonUpdate::Keep => {}
        SeasonUpdate::Clear => {
            let mut item: Value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
            if let Some(obj) = item.as_object_mut() {
                obj.remove("season");
            }
            payload = item.to_string();
        }
        SeasonUpdate::Set(season) => {
            let mut item: Value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
            item["season"] = season;
            payload = item.to_string();
        }
    }
    let saved = if approve {
        // Stable across retries, within the receipt length limit even for 80-byte request IDs.
        let digest = Sha256::digest(format!("{id}:{decided_at}").as_bytes());
        let receipt = format!("sug-{}", hex::encode(digest));
        if changed {
            if save {
                tx.execute(
                    "INSERT INTO selections (id,created,payload,handler_status,removed)
                     VALUES (?1,?2,?3,'succeeded',0) ON CONFLICT(id) DO NOTHING",
                    rusqlite::params![receipt, now, payload],
                )
                .map_err(|e| e.to_string())?;
                Some(receipt)
            } else {
                None
            }
        } else {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT payload FROM selections WHERE id=?1",
                    [&receipt],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            match (save, existing) {
                (true, Some(existing_payload)) => {
                    let old: Value =
                        serde_json::from_str(&existing_payload).map_err(|e| e.to_string())?;
                    let target: Value =
                        serde_json::from_str(&payload).map_err(|e| e.to_string())?;
                    if selection_key(&old) != selection_key(&target) {
                        return Ok(Err(already_decided()));
                    }
                    Some(receipt)
                }
                (false, None) => None,
                _ => return Ok(Err(already_decided())),
            }
        }
    } else {
        None
    };
    tx.commit().map_err(|e| e.to_string())?;
    Ok(Ok(if approve {
        json!({"approved":true,"suggestionId":id,"savedReceiptId":saved})
    } else {
        json!({"denied":true,"suggestionId":id})
    }))
}

fn merge_handler_outcome(obj: &mut Map<String, Value>, status: &str, warning: Option<&str>) {
    obj.insert(
        "handlerStatus".to_string(),
        Value::String(status.to_string()),
    );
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
         CREATE TABLE IF NOT EXISTS suggestions (
            id TEXT PRIMARY KEY,
            invite_id TEXT NOT NULL,
            suggested_by TEXT NOT NULL,
            created_at TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            decided_at TEXT,
            payload TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_suggestions_status_created ON suggestions(status, created_at DESC);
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
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    else {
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
        api_request(
            state,
            remote,
            token.map(|t| ("x-device-token", t)),
            path,
            body,
            expected,
        )
        .await
    }

    async fn api_request(
        state: &Arc<AppBackend>,
        remote: bool,
        token: Option<(&str, &str)>,
        path: &str,
        body: Option<Value>,
        expected: u16,
    ) -> Value {
        let peer = if remote {
            "192.0.2.1:1234"
        } else {
            "127.0.0.1:1234"
        };
        let mut req = Request::builder().uri(format!("/api/{path}"));
        if !matches!(token, Some(("x-guest-token", _))) {
            req = req.header("x-pairing-code", "Test99");
        }
        // A revoked token must win even if the code is valid.
        if let Some((header, token)) = token {
            req = req.header(header, token);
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

    fn cache_show(state: &AppBackend, id: u32) {
        let mut cache = state.remote_cache.lock();
        let expires = Instant::now() + Duration::from_secs(600);
        let url = format!("https://api.tvmaze.com/shows/{id}");
        let show = json!({"id":id,"name":format!("Catalog show {id}"),"status":"Running",
            "image":{"original":"https://example.org/poster.jpg"}});
        cache.entries.insert(url.clone(), (expires, show.clone()));
        cache.entries.insert(
            format!("{url}/seasons"),
            (expires, json!([{"id":10,"number":1},{"id":20,"number":2}])),
        );
        cache.entries.insert(
            "https://api.tvmaze.com/shows?page=0".into(),
            (expires, json!([show])),
        );
    }

    #[tokio::test]
    async fn detected_address_is_shared_by_the_connect_link_and_new_suggestion_links() {
        use std::sync::atomic::AtomicUsize;

        let tmp = tempfile::tempdir().unwrap();
        let address = Arc::new(Mutex::new(None::<String>));
        let calls = Arc::new(AtomicUsize::new(0));
        let detector = {
            let (address, calls) = (Arc::clone(&address), Arc::clone(&calls));
            PhoneHostDetector::new(move || {
                calls.fetch_add(1, Ordering::Relaxed);
                address.lock().clone()
            })
        };
        let start = async |name: &str, bound_ip: &str, phone_host: Option<&str>| {
            let state = backend(&tmp.path().join(name)).await;
            let _ = state.lan_config.set(LanEndpointConfig {
                bound_ip: bound_ip.parse().unwrap(),
                port: 8765,
                phone_host: phone_host.map(str::to_string),
                detector: Some(detector.clone()),
            });
            let probe = PhoneProbe::default();
            let _ = probe.0.set(Arc::downgrade(&state));
            (state, probe)
        };

        let (state, probe) = start("detected", "0.0.0.0", None).await;
        // Nothing, then found, then changed, then lost again.
        for found in [None, Some("192.0.2.10"), Some("192.0.2.20"), None] {
            *address.lock() = found.map(str::to_string);
            let link = probe.link().unwrap();
            let invite = device_request(&state, false, None, "invites", Some(json!({})), 200).await;
            match found {
                Some(host) => {
                    let base = format!("http://{host}:8765");
                    assert_eq!(link, Ok(format!("{base}/")));
                    assert_eq!(invite["lanBaseUrl"], base);
                    assert!(invite["shareUrl"].as_str().unwrap().starts_with(&base));
                }
                None => {
                    assert!(link.unwrap_err().contains("Wi-Fi or Ethernet"));
                    assert!(invite["shareUrl"].is_null());
                    assert!(invite["lanError"].as_str().is_some());
                }
            }
        }

        let used = calls.load(Ordering::Relaxed);
        *address.lock() = Some("192.0.2.30".into());
        for (name, bound_ip, phone_host, expected) in [
            (
                "explicit",
                "0.0.0.0",
                Some("192.0.2.40"),
                Some("192.0.2.40"),
            ),
            ("specific", "192.0.2.50", None, Some("192.0.2.50")),
            ("loopback", "127.0.0.1", None, None),
        ] {
            let (_state, probe) = start(name, bound_ip, phone_host).await;
            assert_eq!(
                probe.link().unwrap().ok(),
                expected.map(|host| format!("http://{host}:8765/")),
                "{name}"
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), used);

        state.shutdown().await;
        drop(state);
        assert!(probe.link().is_none());
    }

    #[tokio::test]
    async fn suggestion_links_can_be_managed_by_connected_owners_and_only_reveal_tokens_once() {
        let tmp = tempfile::tempdir().unwrap();
        let mut opts = ServerOptions::for_root(tmp.path().to_owned());
        opts.bind_host = "127.0.0.1".into();
        opts.port = 0;
        opts.phone_host = Some("192.0.2.10".into());
        opts.pairing_code = Some("Test99".into());
        opts.start_torrent_engine = false;
        let server = RunningServer::start(opts.clone()).await.unwrap();
        let state = &server.backend;
        let (_, device) = state.devices.pair("Owner").unwrap();
        let token = Some(device.as_str());
        let lan = format!("http://192.0.2.10:{}", server.port);
        for (path, body) in [
            ("invites", None),
            ("invites", Some(json!({}))),
            ("invites/revoke", Some(json!({}))),
        ] {
            let req = match body {
                Some(body) => Request::builder()
                    .method("POST")
                    .uri(format!("/api/{path}"))
                    .body(Body::from(body.to_string())),
                None => Request::builder()
                    .uri(format!("/api/{path}"))
                    .body(Body::empty()),
            }
            .unwrap();
            let resp = dispatch_request(
                State(state.clone()),
                ConnectInfo("192.0.2.9:1234".parse().unwrap()),
                req,
            )
            .await;
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{path}");
        }
        for bad in [
            json!({"label":5}),
            json!({"other":true}),
            json!({"label":"x","extra":0}),
        ] {
            device_request(state, true, token, "invites", Some(bad), 400).await;
        }
        for (remote, cred) in [(true, token), (true, None), (false, None)] {
            let link = device_request(
                state,
                remote,
                cred,
                "invites",
                Some(json!({"label":" Family Room\n "})),
                200,
            )
            .await;
            assert_eq!(link["lanBaseUrl"], lan);
            assert_eq!(link["lanError"], Value::Null);
            let guest_token = link["token"].as_str().unwrap();
            assert_eq!(
                link["shareUrl"],
                format!("{lan}/#suggest={guest_token}&name=Family%20Room")
            );
            let qr_bits = link["qrBits"].as_str().unwrap();
            let qr_side = (qr_bits.len() as f64).sqrt().round() as usize;
            assert!(qr_side >= 21 && qr_side * qr_side == qr_bits.len());
            assert!(qr_bits.bytes().all(|b| b == b'0' || b == b'1'));
            assert_eq!(link["qrError"], Value::Null);
            let guest = Some(("x-guest-token", guest_token));
            let listed = device_request(state, remote, cred, "invites", None, 200).await;
            assert_eq!(listed["lanBaseUrl"], lan);
            assert!(listed["lanError"].is_null());
            assert_eq!(listed["items"][0].as_object().unwrap().len(), 4);
            assert_eq!(listed["items"][0]["inviteId"], link["inviteId"]);
            assert_eq!(listed["items"][0]["label"], "Family Room");
            assert!(!listed.to_string().contains(guest_token));
            assert!(!listed.to_string().contains(qr_bits));
            api_request(state, true, guest, "status", None, 200).await;
            for bad in [
                json!({"inviteId":"bad"}),
                json!({"inviteId":link["inviteId"],"extra":true}),
            ] {
                device_request(state, remote, cred, "invites/revoke", Some(bad), 400).await;
            }
            let revoked = device_request(
                state,
                remote,
                cred,
                "invites/revoke",
                Some(json!({"inviteId":link["inviteId"]})),
                200,
            )
            .await;
            assert_eq!(revoked, json!({"revoked":true,"inviteId":link["inviteId"]}));
            assert_eq!(
                api_request(state, true, guest, "status", None, 401).await,
                json!({"code":"guest_revoked","error":"This suggestion link is no longer active. Ask the host for a new link."})
            );
        }
        let unnamed = device_request(state, true, token, "invites", Some(json!({})), 200).await;
        assert_eq!(
            unnamed["shareUrl"],
            format!("{lan}/#suggest={}", unnamed["token"].as_str().unwrap())
        );
        assert!(unnamed["qrBits"].as_str().is_some_and(|b| b.len() >= 441));
        server.shutdown().await;

        opts.phone_host = None;
        let server = RunningServer::start(opts).await.unwrap();
        let link = device_request(
            &server.backend,
            false,
            None,
            "invites",
            Some(json!({})),
            200,
        )
        .await;
        assert!(link["lanBaseUrl"].is_null());
        assert!(link["shareUrl"].is_null());
        assert!(link["qrBits"].is_null());
        assert_eq!(link["lanError"], json!(server.phone_error));
        assert!(link["lanError"].as_str().unwrap().contains("localhost"));
        server.shutdown().await;
    }

    #[tokio::test]
    async fn guest_permissions_are_identical_on_loopback_and_lan() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        cache_show(&state, 7);
        let (_, token) = state.guest_invites.create("Family").unwrap();
        let guest = Some(("x-guest-token", token.as_str()));
        let restricted = [
            "health",
            "devices",
            "devices/pair",
            "devices/revoke",
            "devices/forget",
            "invites",
            "invites/revoke",
            "library",
            "options",
            "integrations",
            "integrations/test",
            "media-libraries",
            "releases",
            "downloads",
            "downloads/poster",
            "downloads/rescue-releases",
            "downloads/rescue",
            "downloads/recover-storage",
            "downloads/pause",
            "downloads/resume",
            "downloads/move",
            "downloads/remove",
            "selections",
            "inbox",
            "inbox/remove",
            "suggestions/approve",
            "suggestions/deny",
            "future-endpoint",
        ];
        for remote in [true, false] {
            let status = api_request(&state, remote, guest, "status", None, 200).await;
            assert_eq!(
                status,
                json!({"name":state.hostname,"online":true,"role":"guest",
                "guestLabel":"Family","libraryIndexAvailable":true})
            );
            for path in restricted {
                for body in [None, Some(json!({}))] {
                    let denied = api_request(&state, remote, guest, path, body, 403).await;
                    assert_eq!(denied, json!({"error":GUEST_FORBIDDEN}), "{path}");
                }
            }
            for path in ["status", "search", "details", "seasons"] {
                api_request(&state, remote, guest, path, Some(json!({})), 403).await;
            }
            for path in [
                "library/match",
                "suggestions",
                "details?receiptId=abc",
                "details?receiptId=",
            ] {
                api_request(&state, remote, guest, path, None, 403).await;
            }
            for path in [
                "search?kind=tv",
                "details?source=tvmaze&kind=tv&id=7",
                "seasons?showId=7",
            ] {
                api_request(&state, remote, guest, path, None, 200).await;
            }
            for (refresh, code) in [(true, 403), (false, 200)] {
                api_request(
                    &state,
                    remote,
                    guest,
                    "library/match",
                    Some(json!({"items":[],"refresh":refresh})),
                    code,
                )
                .await;
            }
            device_request(&state, remote, None, "suggestions", Some(json!({})), 403).await;
        }
    }

    #[tokio::test]
    async fn guest_failures_and_credentials_are_separate_from_device_and_pairing_auth() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let ip = IpAddr::from([127, 0, 0, 1]);
        let (_, guest) = state.guest_invites.create("Guest").unwrap();
        let (_, device) = state.devices.pair("Device").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-pairing-code", "Test99".parse().unwrap());
        headers.insert("x-guest-token", guest.parse().unwrap());
        assert_eq!(
            state.check_authorized(&headers, ip).err().unwrap().status(),
            400
        );
        headers.insert("x-device-token", "invalid".parse().unwrap());
        assert_eq!(
            state.check_authorized(&headers, ip).err().unwrap().status(),
            400
        );
        headers.remove("x-guest-token");
        assert_eq!(
            state.check_authorized(&headers, ip).err().unwrap().status(),
            401
        );
        headers.insert("x-device-token", device.parse().unwrap());
        assert!(matches!(
            state.check_authorized(&headers, ip),
            Ok(AuthContext::Device(_))
        ));
        for _ in 0..10 {
            api_request(
                &state,
                false,
                Some(("x-guest-token", "invalid")),
                "status",
                None,
                401,
            )
            .await;
        }
        api_request(
            &state,
            false,
            Some(("x-guest-token", &guest)),
            "status",
            None,
            429,
        )
        .await;
        for token in [Some(device.as_str()), None] {
            let status = device_request(&state, false, token, "status", None, 200).await;
            assert_eq!(status["role"], "owner");
            assert_eq!(status["guestInvitesAvailable"], true);
            assert_eq!(status["pendingSuggestionsCount"], 0);
        }
    }

    fn suggestion(id: u32) -> Value {
        json!({
            "source":"tvmaze", "kind":"tv", "id":id.to_string(),
            "requestId":format!("suggestion-request-{id}"), "suggestedBy":"  Jo\nan  "
        })
    }

    #[tokio::test]
    async fn suggestions_reject_untrusted_fields_and_invalid_choices() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        cache_show(&state, 7);
        let (_, token) = state.guest_invites.create("Family").unwrap();
        let guest = Some(("x-guest-token", token.as_str()));
        for (field, value) in [
            ("source", json!("tmdb")),
            ("kind", json!("game")),
            ("id", json!(7)),
            ("id", json!("0bad")),
            ("requestId", json!("short")),
            ("seasonId", Value::Null),
            ("seasonId", json!("?")),
            ("seasonId", json!("99")),
            ("receiptId", json!("saved")),
            ("title", json!("Spoofed")),
            ("poster", json!("Spoofed")),
            ("torrents", json!([])),
            ("magnetUri", json!("invalid")),
            ("suggestedBy", Value::Null),
            ("suggestedBy", json!(" \n ")),
            ("suggestedBy", json!("x".repeat(41))),
        ] {
            let mut invalid = suggestion(7);
            invalid[field] = value;
            let error = api_request(&state, true, guest, "suggestions", Some(invalid), 400).await;
            if field == "suggestedBy" {
                assert_eq!(error["error"], "Enter your name to send a suggestion.");
            }
        }
        let mut movie = suggestion(7);
        movie["source"] = json!("yts");
        movie["kind"] = json!("movie");
        movie["seasonId"] = json!("10");
        api_request(&state, true, guest, "suggestions", Some(movie), 400).await;
        for path in ["suggestions/approve", "suggestions/deny"] {
            for bad in [
                json!({}),
                json!({"suggestionId":"bad id"}),
                json!({"suggestionId":"x","extra":true}),
                json!({"suggestionId":"x","saveToInbox":1}),
            ] {
                device_request(&state, true, None, path, Some(bad), 400).await;
            }
            let missing = device_request(
                &state,
                true,
                None,
                path,
                Some(json!({"suggestionId":"absent"})),
                404,
            )
            .await;
            assert_eq!(missing["error"], "This suggestion is no longer available.");
        }
        device_request(
            &state,
            true,
            None,
            "suggestions/deny",
            Some(json!({"suggestionId":"x","saveToInbox":false})),
            400,
        )
        .await;
    }

    #[tokio::test]
    async fn suggestions_resolve_deduplicate_and_move_to_the_owner_inbox() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        cache_show(&state, 7);
        let (invite, token) = state.guest_invites.create("Family").unwrap();
        let guest = Some(("x-guest-token", token.as_str()));
        let submit =
            |body, expected| api_request(&state, true, guest, "suggestions", Some(body), expected);
        let (_, device) = state.devices.pair("Owner").unwrap();
        let owner =
            |path, body| device_request(&state, true, Some(device.as_str()), path, body, 200);

        let mut first = suggestion(7);
        first["seasonId"] = json!("010");
        first["requestId"] = json!("a".repeat(80));
        let id = &first["requestId"];
        let (a, b) = tokio::join!(submit(first.clone(), 200), submit(first.clone(), 200));
        let (created, retry) = if a["duplicate"] == true {
            (b, a)
        } else {
            (a, b)
        };
        assert_eq!(
            created,
            json!({"suggestionId":id,"duplicate":false,"alreadyPending":false})
        );
        assert_eq!(retry, json!({"suggestionId":id,"duplicate":true}));

        let mut another = first.clone();
        another["seasonId"] = json!("20");
        assert_eq!(
            submit(another.clone(), 400).await["error"],
            "Request ID was already used for another title or season"
        );
        another["requestId"] = json!("second-request-id");
        submit(another.clone(), 200).await;
        let mut same = suggestion(7);
        same["seasonId"] = json!("10");
        same["suggestedBy"] = json!("Someone else");
        assert_eq!(
            submit(same, 200).await,
            json!({"suggestionId":id,"duplicate":true,"alreadyPending":true})
        );
        let whole = suggestion(7);
        submit(whole.clone(), 200).await;
        assert_eq!(owner("status", None).await["pendingSuggestionsCount"], 3);

        let inbox = owner("inbox", None).await;
        assert_eq!(inbox["items"], json!([]));
        let pending = inbox["suggestions"].as_array().unwrap();
        assert_eq!(pending.len(), 3);
        assert_eq!(pending[0]["suggestionId"], whole["requestId"]);
        assert_eq!(pending[1]["season"]["id"], "20");
        let item = &pending[2];
        assert_eq!(item["suggestionId"], *id);
        assert_eq!(item["title"], "Catalog show 7");
        assert_eq!(item["poster"], "https://example.org/poster.jpg");
        assert_eq!(item["source"], "tvmaze");
        assert_eq!(item["season"]["number"], 1);
        assert_eq!(item["suggestedBy"], "Joan");
        assert_eq!(item["inviteId"], invite.invite_id);
        assert_eq!(item["status"], "pending");
        assert!(item["suggestedAt"].is_string());
        assert!(item.get("torrents").is_none() && item.get("magnetUri").is_none());

        let deny = Some(json!({"suggestionId":whole["requestId"]}));
        assert_eq!(
            owner("suggestions/deny", deny.clone()).await,
            json!({"denied":true,"suggestionId":whole["requestId"]})
        );
        device_request(&state, true, None, "suggestions/approve", deny, 409).await;
        let approve = Some(json!({"suggestionId":another["requestId"],"saveToInbox":false}));
        assert_eq!(
            owner("suggestions/approve", approve.clone()).await,
            json!({"approved":true,"suggestionId":another["requestId"],"savedReceiptId":null})
        );
        assert_eq!(
            owner("suggestions/approve", approve).await,
            json!({"approved":true,"suggestionId":another["requestId"],"savedReceiptId":null})
        );
        assert_eq!(
            device_request(
                &state,
                true,
                None,
                "suggestions/approve",
                Some(json!({"suggestionId":another["requestId"],"saveToInbox":true})),
                409,
            )
            .await["code"],
            "suggestion_already_decided"
        );
        assert_eq!(owner("status", None).await["pendingSuggestionsCount"], 1);
        assert_eq!(owner("inbox", None).await["items"], json!([]));

        let invalid = Some(json!({"suggestionId":id,"saveToInbox":true,"seasonId":"99"}));
        assert_eq!(
            device_request(&state, true, None, "suggestions/approve", invalid, 400).await["error"],
            "This season does not belong to the selected show"
        );
        let save = Some(json!({"suggestionId":id,"saveToInbox":true,"seasonId":"020"}));
        let approved = owner("suggestions/approve", save.clone()).await;
        assert_eq!(approved["approved"], true);
        assert_eq!(approved["suggestionId"], *id);
        assert!(receipt_re().is_match(approved["savedReceiptId"].as_str().unwrap()));
        assert_eq!(owner("suggestions/approve", save).await, approved);
        for conflicting in [
            json!({"suggestionId":id,"saveToInbox":false}),
            json!({"suggestionId":id,"saveToInbox":true,"seasonId":"10"}),
            json!({"suggestionId":id,"saveToInbox":true,"seasonId":Value::Null}),
        ] {
            assert_eq!(
                device_request(
                    &state,
                    true,
                    None,
                    "suggestions/approve",
                    Some(conflicting),
                    409
                )
                .await["code"],
                "suggestion_already_decided"
            );
        }
        assert_eq!(submit(first.clone(), 200).await, retry);
        assert_eq!(owner("status", None).await["pendingSuggestionsCount"], 0);
        let inbox = owner("inbox", None).await;
        assert_eq!(inbox["suggestions"], json!([]));
        let saved = inbox["items"].as_array().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["receiptId"], approved["savedReceiptId"]);
        assert_eq!(saved[0]["season"]["id"], "20");
        assert_eq!(saved[0]["title"], item["title"]);
        assert!(saved[0].get("suggestedBy").is_none());
        let db = state.inbox.lock().await;
        let counts: (i64,i64,i64) = db.query_row(
            "SELECT count(decided_at), sum(status='denied'), (SELECT count(*) FROM selections WHERE handler_status='succeeded' AND removed=0) FROM suggestions",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(counts, (3, 1, 1));
    }

    #[tokio::test]
    async fn approving_tv_season_suggestion_with_null_season_saves_all_seasons() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        cache_show(&state, 7);
        let (_, token) = state.guest_invites.create("Family").unwrap();
        let mut req = suggestion(7);
        req["seasonId"] = json!("10");
        api_request(
            &state,
            true,
            Some(("x-guest-token", token.as_str())),
            "suggestions",
            Some(req.clone()),
            200,
        )
        .await;
        let save_all = json!({
            "suggestionId": req["requestId"],
            "saveToInbox": true,
            "seasonId": Value::Null,
        });
        let approved = device_request(
            &state,
            false,
            None,
            "suggestions/approve",
            Some(save_all.clone()),
            200,
        )
        .await;
        assert_eq!(
            device_request(
                &state,
                false,
                None,
                "suggestions/approve",
                Some(save_all),
                200
            )
            .await,
            approved
        );
        assert_eq!(
            device_request(
                &state,
                false,
                None,
                "suggestions/approve",
                Some(
                    json!({"suggestionId": req["requestId"], "saveToInbox": true, "seasonId": "10"})
                ),
                409,
            )
            .await["code"],
            "suggestion_already_decided"
        );
        let inbox = device_request(&state, false, None, "inbox", None, 200).await;
        let saved = inbox["items"].as_array().unwrap();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].get("season").is_none());
    }

    #[test]
    fn failed_inbox_save_rolls_back_approval() {
        let mut db = init_inbox_db(Path::new(":memory:")).unwrap();
        db.execute_batch(
            r#"INSERT INTO suggestions (id,invite_id,suggested_by,created_at,payload)
               VALUES ('request','invite','Jo','2026-01-01','{"id":"42","kind":"movie","torrents":[],"magnetUri":"invalid"}');
               CREATE TRIGGER fail_save BEFORE INSERT ON selections
               BEGIN SELECT RAISE(ABORT, 'write failed'); END;"#,
        ).unwrap();
        assert!(decide_suggestion(&mut db, "request", true, true, SeasonUpdate::Keep).is_err());
        let pending = pending_suggestions(&db).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["source"], "yts");
        assert!(pending[0].get("torrents").is_none());
        assert!(pending[0].get("magnetUri").is_none());
        assert!(AppBackend::inbox_items(&mut db).unwrap().is_empty());
    }

    #[tokio::test]
    async fn suggestion_rate_and_pending_limits_are_per_invite() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let (_, token) = state.guest_invites.create("Guest").unwrap();
        let submit = |id, expected| {
            api_request(
                &state,
                true,
                Some(("x-guest-token", token.as_str())),
                "suggestions",
                Some(suggestion(id)),
                expected,
            )
        };
        for id in 1..=20 {
            cache_show(&state, id);
            submit(id, 200).await;
        }
        assert_eq!(submit(1, 200).await["duplicate"], true);
        assert_eq!(
            submit(21, 429).await["error"],
            "Too many suggestions sent. Wait a minute and try again."
        );
        state.suggestion_submissions.lock().clear();
        assert_eq!(
            submit(21, 400).await["error"],
            "You have too many pending suggestions. Ask the host to review them first."
        );
        let (_, other) = state.guest_invites.create("Other").unwrap();
        cache_show(&state, 21);
        api_request(
            &state,
            true,
            Some(("x-guest-token", &other)),
            "suggestions",
            Some(suggestion(21)),
            200,
        )
        .await;
    }

    #[test]
    fn review_retains_only_the_latest_two_hundred_decisions() {
        let db = init_inbox_db(Path::new(":memory:")).unwrap();
        for id in 0..202 {
            db.execute("INSERT INTO suggestions(id,invite_id,suggested_by,created_at,payload) VALUES (?1,'i','a','now','{}')",[id.to_string()]).unwrap();
        }
        for id in 0..201 {
            assert!(mark_reviewed(&db, &id.to_string(), "denied", "now").unwrap());
        }
        assert_eq!(
            db.query_row(
                "SELECT count(*),sum(status='pending'),sum(id='0') FROM suggestions",
                [],
                |r| Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?
                ))
            )
            .unwrap(),
            (201, 1, 0)
        );
    }

    #[tokio::test]
    async fn downloads_require_pending_suggestions_and_approve_after_add() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = backend(tmp.path()).await;
        let opts = DownloadOptions {
            download_folder: tmp.path().join("downloads").to_string_lossy().into_owned(),
            ..Default::default()
        };
        let engine = TorrentEngine::start_with_config(
            tmp.path(),
            opts,
            EngineConfig {
                isolated: true,
                stall_grace: Duration::from_secs(60),
            },
        )
        .await
        .unwrap();
        Arc::get_mut(&mut state).unwrap().engine = Some(engine.clone());
        let (_, token) = state.guest_invites.create("Guest").unwrap();
        for id in 1..=2 {
            cache_show(&state, id);
            api_request(
                &state,
                true,
                Some(("x-guest-token", &token)),
                "suggestions",
                Some(suggestion(id)),
                200,
            )
            .await;
        }
        let deny = |id, expected| {
            device_request(
                &state,
                false,
                None,
                "suggestions/deny",
                Some(json!({"suggestionId":suggestion(id)["requestId"]})),
                expected,
            )
        };
        deny(1, 200).await;
        let download =
            |body, expected| device_request(&state, false, None, "downloads", Some(body), expected);
        let mut body = json!({"kind":"tv","source":"tvmaze","id":"1","suggestionId":suggestion(1)["requestId"],
            "magnetUri":format!("magnet:?xt=urn:btih:{}&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce","b".repeat(40))});
        let conflict = json!({"error":"This suggestion was already reviewed.","code":"suggestion_already_decided"});
        assert_eq!(download(body.clone(), 409).await, conflict);
        assert!(engine.list_torrents(10, 0).unwrap().items.is_empty());
        download(json!({"releaseId":"x","suggestionId":"bad id"}), 400).await;
        download(
            json!({"releaseId":"x","suggestionId":"x","receiptId":"y"}),
            400,
        )
        .await;
        body["id"] = json!("2");
        body["suggestionId"] = suggestion(2)["requestId"].clone();
        assert_eq!(download(body, 200).await["suggestionApproved"], true);
        assert_eq!(engine.list_torrents(10, 0).unwrap().items.len(), 1);
        assert_eq!(deny(2, 409).await, conflict);
        state.shutdown().await;
    }

    #[tokio::test]
    async fn full_suggestion_inbox_allows_retries_and_reopens_after_review() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let (_, token) = state.guest_invites.create("Guest").unwrap();
        let guest = Some(("x-guest-token", token.as_str()));
        let submit =
            |body, expected| api_request(&state, true, guest, "suggestions", Some(body), expected);
        let others = [
            state.guest_invites.create("Second").unwrap().1,
            state.guest_invites.create("Third").unwrap().1,
        ];
        for id in 1..=51 {
            cache_show(&state, id);
            if id <= 40 {
                let token = &others[((id - 1) / 20) as usize];
                api_request(
                    &state,
                    true,
                    Some(("x-guest-token", token)),
                    "suggestions",
                    Some(suggestion(id)),
                    200,
                )
                .await;
            } else if id <= 50 {
                submit(suggestion(id), 200).await;
            }
        }
        assert_eq!(
            submit(suggestion(51), 400).await["error"],
            "The suggestion inbox is full. Ask the host to review pending suggestions."
        );
        assert_eq!(submit(suggestion(41), 200).await["duplicate"], true);
        submit(suggestion(1), 400).await;
        let mut duplicate = suggestion(1);
        duplicate["requestId"] = json!("different-request-id");
        submit(duplicate, 400).await;
        let approve = Some(json!({"suggestionId":suggestion(1)["requestId"]}));
        let result = device_request(&state, false, None, "suggestions/approve", approve, 200).await;
        assert!(result["savedReceiptId"].is_null());
        submit(suggestion(51), 200).await;
        let inbox = device_request(&state, false, None, "inbox", None, 200).await;
        assert_eq!(inbox["suggestions"].as_array().unwrap().len(), 50);
        assert_eq!(inbox["suggestions"][0]["id"], "51");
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
        let existing_magnet =
            format!("magnet:?xt=urn:btih:{existing_hash}&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce");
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
            let body = axum::body::to_bytes(initial.into_body(), usize::MAX)
                .await
                .unwrap();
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
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let expected = if gzip {
                cached.gz.as_ref().unwrap()
            } else {
                &cached.raw
            };
            assert_eq!(body.as_ptr(), expected.as_ptr());
        }
        std::fs::write(&index, "new build").unwrap();
        let body = axum::body::to_bytes(page(false).into_body(), 4096)
            .await
            .unwrap();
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

    const INTERNAL: &str = "Something went wrong on your computer. Try again, or restart Couch Cue if it keeps happening.";
    const CATALOG: &str = "Could not reach the catalog. Please try again.";

    /// Answers the next fetch of `url` with a failure, without touching the network.
    async fn with_failing_catalog<T>(
        state: &AppBackend,
        url: &str,
        request: impl std::future::Future<Output = T>,
    ) -> T {
        let (tx, _) = broadcast::channel(4);
        state
            .remote_cache
            .lock()
            .inflight
            .insert(url.to_string(), (0, tx.clone()));
        let fail = async {
            while tx.receiver_count() == 0 {
                tokio::task::yield_now().await;
            }
            let _ = tx.send(Err(JsonHttpError::Other("raw upstream detail".into())));
        };
        tokio::join!(request, fail).0
    }

    #[tokio::test]
    async fn local_database_failures_are_not_blamed_on_the_catalog_or_exposed() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        state
            .with_inbox(|db| {
                db.execute_batch("DROP TABLE selections; DROP TABLE suggestions;")
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap();
        let magnet = format!("magnet:?xt=urn:btih:{}", "b".repeat(40));
        for (path, body) in [
            ("status", None),
            ("inbox", None),
            ("details?receiptId=abc", None),
            ("inbox/remove", Some(json!({"receiptId":"abc"}))),
            (
                "selections",
                Some(
                    json!({"source":"tvmaze","kind":"tv","id":"7","requestId":"selection-request-7"}),
                ),
            ),
            (
                "downloads",
                Some(json!({"suggestionId":"abc","magnetUri":magnet})),
            ),
        ] {
            let failed = device_request(&state, false, None, path, body, 500).await;
            assert_eq!(failed, json!({"error":INTERNAL}), "{path}");
        }
    }

    #[tokio::test]
    async fn failed_revokes_keep_their_message() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let (device, _) = state.devices.pair("Phone").unwrap();
        let (invite, _) = state.guest_invites.create("Guest").unwrap();
        Connection::open(state.data_dir.join("devices.sqlite3"))
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_device BEFORE DELETE ON paired_devices
                 BEGIN SELECT RAISE(ABORT, 'raw database detail'); END;
                 CREATE TRIGGER fail_invite BEFORE DELETE ON guest_invites
                 BEGIN SELECT RAISE(ABORT, 'raw database detail'); END;",
            )
            .unwrap();
        for (path, body, message) in [
            (
                "devices/revoke",
                json!({"deviceId":device.device_id}),
                "Could not revoke device.",
            ),
            (
                "invites/revoke",
                json!({"inviteId":invite.invite_id}),
                "Could not revoke suggestion link.",
            ),
        ] {
            let failed = device_request(&state, false, None, path, Some(body), 500).await;
            assert_eq!(failed, json!({"error":message}), "{path}");
        }
    }

    #[tokio::test]
    async fn catalog_failures_keep_the_catalog_message() {
        let tmp = tempfile::tempdir().unwrap();
        let state = backend(tmp.path()).await;
        let show = "https://api.tvmaze.com/shows/7";
        let seasons = "https://api.tvmaze.com/shows/7/seasons";
        let expected = json!({"error":CATALOG,"code":"upstream_unavailable"});
        for (url, path, body) in [
            (seasons, "seasons?showId=7", None),
            (show, "details?source=tvmaze&kind=tv&id=7", None),
            (
                show,
                "selections",
                Some(
                    json!({"source":"tvmaze","kind":"tv","id":"7","requestId":"selection-request-7"}),
                ),
            ),
        ] {
            let request = device_request(&state, false, None, path, body, 502);
            assert_eq!(
                with_failing_catalog(&state, url, request).await,
                expected,
                "{path}"
            );
        }
        // The season lookup that follows a successful show lookup.
        cache_show(&state, 7);
        state.remote_cache.lock().entries.remove(seasons);
        let path = "details?source=tvmaze&kind=tv&id=7&seasonId=10";
        let request = device_request(&state, false, None, path, None, 502);
        assert_eq!(
            with_failing_catalog(&state, seasons, request).await,
            expected
        );
    }

    #[tokio::test]
    async fn download_title_verification_failure_keeps_the_download_message() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = backend(tmp.path()).await;
        let opts = DownloadOptions {
            download_folder: tmp.path().join("downloads").to_string_lossy().into_owned(),
            ..Default::default()
        };
        let engine = TorrentEngine::start_with_config(
            tmp.path(),
            opts,
            EngineConfig {
                isolated: true,
                stall_grace: Duration::from_secs(60),
            },
        )
        .await
        .unwrap();
        Arc::get_mut(&mut state).unwrap().engine = Some(engine.clone());
        let body = json!({"kind":"tv","source":"tvmaze","id":"7",
            "magnetUri":format!("magnet:?xt=urn:btih:{}", "b".repeat(40))});
        let request = device_request(&state, false, None, "downloads", Some(body), 502);
        let failed = with_failing_catalog(&state, "https://api.tvmaze.com/shows/7", request).await;
        assert_eq!(
            failed,
            json!({"error":"Could not verify this title or start the download. Please retry.",
                "code":"upstream_unavailable"})
        );
        assert!(engine.list_torrents(10, 0).unwrap().items.is_empty());
        state.shutdown().await;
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
        assert_eq!(
            state.failures.lock()[&(peer, AuthKind::PairingCode)].len(),
            1
        );
        state.check_authorized(&valid, peer).unwrap();
        let failures = state.failures.lock();
        assert!(!failures.contains_key(&(peer, AuthKind::PairingCode)));
        assert_eq!(failures[&(other, AuthKind::PairingCode)].len(), 1);
    }
}
