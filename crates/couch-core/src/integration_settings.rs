//! Computer-side integration settings, separate from download engine options.
//!
//! Reads and writes `data/integrations.sqlite3` using the exact same schema as Python.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use url::Url;

use crate::errors::IntegrationError;
use crate::prowlarr::normalize_url;

pub const ENV_KEYS: [(&str, &str); 3] = [
    ("prowlarrUrl", "PROWLARR_URL"),
    ("prowlarrApiKey", "PROWLARR_API_KEY"),
    ("tmdbReadAccessToken", "TMDB_READ_ACCESS_TOKEN"),
];

const KNOWN_KEYS: [&str; 6] = [
    "prowlarrUrl",
    "prowlarrApiKey",
    "prowlarrIndexerIds",
    "prowlarrRedirectHosts",
    "tmdbReadAccessToken",
    "releaseProvider",
];

fn host_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$").unwrap())
}

pub fn checked_url(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Ok(String::new());
    }
    normalize_url(value)
}

pub fn checked_hosts(values: &[Value]) -> Result<Vec<String>, String> {
    if values.len() > 32 {
        return Err("Enter at most 32 permitted redirect hostnames.".to_string());
    }
    let mut result = Vec::new();
    for item in values {
        let Some(raw) = item.as_str() else {
            return Err("Enter hostnames only for permitted redirects.".to_string());
        };
        if raw.len() > 253 {
            return Err("Enter hostnames only for permitted redirects.".to_string());
        }
        let host = raw.trim().to_ascii_lowercase();
        if host.parse::<IpAddr>().is_err() && (!host_re().is_match(&host) || host.contains("..")) {
            return Err("Enter hostnames only for permitted redirects.".to_string());
        }
        if !result.contains(&host) {
            result.push(host);
        }
    }
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationConfig {
    pub prowlarr_url: String,
    pub prowlarr_api_key: String,
    pub prowlarr_indexer_ids: Vec<i64>,
    pub prowlarr_redirect_hosts: Vec<String>,
    pub tmdb_read_access_token: String,
    pub release_provider: String,
    pub effective_release_provider: String,
    pub generation: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationSnapshot {
    pub release_provider: String,
    pub effective_release_provider: String,
    pub prowlarr_configured: bool,
    pub tmdb_configured: bool,
    pub prowlarr_api_key_set: bool,
    pub tmdb_read_access_token_set: bool,
    pub environment_controlled: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prowlarr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prowlarr_indexer_ids: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prowlarr_redirect_hosts: Option<Vec<String>>,
}

type ProbeFn = Arc<dyn Fn(&str, u16) -> bool + Send + Sync>;
type EnvFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct ProbeState {
    cached: Option<((String, u16), Instant, String)>,
    inflight: HashMap<(String, u16), (u64, broadcast::Sender<String>)>,
}

type StatKey = (Option<SystemTime>, u64);

struct CachedDb {
    stat: Option<StatKey>,
    rows: HashMap<String, Value>,
}

pub struct IntegrationSettings {
    path: PathBuf,
    guard: tokio::sync::Mutex<()>,
    db_cache: Mutex<Option<CachedDb>>,
    probe_state: Mutex<ProbeState>,
    probe_fn: ProbeFn,
    env_fn: EnvFn,
}

impl IntegrationSettings {
    pub fn new(data_dir: &Path) -> Result<Self, String> {
        Self::with_hooks(
            data_dir,
            Arc::new(default_tcp_probe),
            Arc::new(|name| std::env::var(name).ok()),
        )
    }

    pub fn with_hooks(data_dir: &Path, probe_fn: ProbeFn, env_fn: EnvFn) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("Could not create data directory: {e}"))?;
        let path = data_dir.join("integrations.sqlite3");
        {
            let conn = Connection::open(&path)
                .map_err(|e| format!("Could not open integrations database: {e}"))?;
            conn.execute(
                "CREATE TABLE IF NOT EXISTS integrations (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
                [],
            )
            .map_err(|e| format!("Could not initialize integrations table: {e}"))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self {
            path,
            guard: tokio::sync::Mutex::new(()),
            db_cache: Mutex::new(None),
            probe_state: Mutex::new(ProbeState {
                cached: None,
                inflight: HashMap::new(),
            }),
            probe_fn,
            env_fn,
        })
    }

    fn stat_key(&self) -> Option<StatKey> {
        let meta = std::fs::metadata(&self.path).ok()?;
        Some((meta.modified().ok(), meta.len()))
    }

    fn saved_rows(&self) -> HashMap<String, Value> {
        let stat = self.stat_key();
        {
            let cache = self.db_cache.lock();
            if let Some(c) = cache.as_ref() {
                if stat.is_some() && c.stat == stat {
                    return c.rows.clone();
                }
            }
        }
        let mut rows = HashMap::new();
        if let Ok(conn) = Connection::open(&self.path) {
            if let Ok(mut stmt) = conn.prepare("SELECT key, value FROM integrations") {
                if let Ok(iter) = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                }) {
                    for pair in iter.flatten() {
                        if let Ok(val) = serde_json::from_str::<Value>(&pair.1) {
                            rows.insert(pair.0, val);
                        }
                    }
                }
            }
        }
        *self.db_cache.lock() = Some(CachedDb {
            stat: self.stat_key(),
            rows: rows.clone(),
        });
        rows
    }

    fn env_var(&self, name: &str) -> Option<String> {
        (self.env_fn)(name)
    }

    pub fn clear_probe_cache(&self) {
        self.probe_state.lock().cached = None;
    }

    async fn effective_provider(&self, release_provider: &str, url: &str, api_key: &str) -> String {
        if release_provider != "auto" {
            return release_provider.to_string();
        }
        if url.is_empty() || api_key.is_empty() {
            return "yts".to_string();
        }
        let Ok(clean) = checked_url(url) else {
            return "yts".to_string();
        };
        let Ok(parsed) = Url::parse(&clean) else {
            return "yts".to_string();
        };
        let Some(host) = parsed.host_str() else {
            return "yts".to_string();
        };
        let host_bare = host.trim_start_matches('[').trim_end_matches(']').to_string();
        let port = parsed
            .port()
            .unwrap_or(if parsed.scheme() == "https" { 443 } else { 80 });
        let addr_key = (host_bare.clone(), port);

        let (token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut st = self.probe_state.lock();
                if let Some((cached_addr, expires, prov)) = &st.cached {
                    if cached_addr == &addr_key && *expires > Instant::now() {
                        return prov.clone();
                    }
                }
                if let Some((_, tx)) = st.inflight.get(&addr_key) {
                    rx_opt = Some(tx.subscribe());
                    None
                } else {
                    let token = crate::next_inflight_token();
                    let (tx, _) = broadcast::channel(4);
                    st.inflight.insert(addr_key.clone(), (token, tx.clone()));
                    Some((token, tx))
                }
            };

            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(prov) => return prov,
                    Err(broadcast::error::RecvError::Closed) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => return "yts".to_string(),
                }
            }
            if let Some(pair) = leader {
                break pair;
            }
        };

        let guard_key = addr_key.clone();
        let guard = crate::ScopeGuard::new(move || {
            let mut st = self.probe_state.lock();
            if st
                .inflight
                .get(&guard_key)
                .is_some_and(|(id, _)| *id == token)
            {
                st.inflight.remove(&guard_key);
            }
        });

        let probe_fn = Arc::clone(&self.probe_fn);
        let h = host_bare.clone();
        let reachable = tokio::task::spawn_blocking(move || (probe_fn)(&h, port))
            .await
            .unwrap_or(false);
        let provider = if reachable { "prowlarr" } else { "yts" }.to_string();

        {
            let mut st = self.probe_state.lock();
            st.cached = Some((
                addr_key.clone(),
                Instant::now() + Duration::from_secs(10),
                provider.clone(),
            ));
            if st.inflight.get(&addr_key).is_some_and(|(id, _)| *id == token) {
                st.inflight.remove(&addr_key);
            }
        }
        guard.disarm();
        let _ = tx.send(provider.clone());
        provider
    }

    async fn build_config_unlocked(&self) -> IntegrationConfig {
        let saved = self.saved_rows();
        let get_str = |k: &str, default: &str| -> String {
            saved
                .get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| default.to_string())
        };
        let mut prowlarr_url = get_str("prowlarrUrl", "");
        let mut prowlarr_api_key = get_str("prowlarrApiKey", "");
        let mut tmdb_read_access_token = get_str("tmdbReadAccessToken", "");
        let release_provider = get_str("releaseProvider", "auto");
        let prowlarr_indexer_ids: Vec<i64> = saved
            .get("prowlarrIndexerIds")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let prowlarr_redirect_hosts: Vec<String> = saved
            .get("prowlarrRedirectHosts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        if let Some(v) = self.env_var("PROWLARR_URL") {
            prowlarr_url = v;
        }
        if let Some(v) = self.env_var("PROWLARR_API_KEY") {
            prowlarr_api_key = v;
        }
        if let Some(v) = self.env_var("TMDB_READ_ACCESS_TOKEN") {
            tmdb_read_access_token = v;
        }

        let effective = self
            .effective_provider(&release_provider, &prowlarr_url, &prowlarr_api_key)
            .await;

        let mut canonical: BTreeMap<&str, Value> = BTreeMap::new();
        canonical.insert("effectiveReleaseProvider", Value::String(effective.clone()));
        canonical.insert("prowlarrApiKey", Value::String(prowlarr_api_key.clone()));
        canonical.insert(
            "prowlarrIndexerIds",
            serde_json::to_value(&prowlarr_indexer_ids).unwrap(),
        );
        canonical.insert(
            "prowlarrRedirectHosts",
            serde_json::to_value(&prowlarr_redirect_hosts).unwrap(),
        );
        canonical.insert("prowlarrUrl", Value::String(prowlarr_url.clone()));
        canonical.insert("releaseProvider", Value::String(release_provider.clone()));
        canonical.insert(
            "tmdbReadAccessToken",
            Value::String(tmdb_read_access_token.clone()),
        );
        let canonical_json = serde_json::to_string(&canonical).unwrap_or_default();
        let generation = hex::encode(Sha256::digest(canonical_json.as_bytes()));

        IntegrationConfig {
            prowlarr_url,
            prowlarr_api_key,
            prowlarr_indexer_ids,
            prowlarr_redirect_hosts,
            tmdb_read_access_token,
            release_provider,
            effective_release_provider: effective,
            generation,
        }
    }

    pub async fn config(&self) -> IntegrationConfig {
        let _lock = self.guard.lock().await;
        self.build_config_unlocked().await
    }

    pub async fn snapshot(&self, local: bool) -> IntegrationSnapshot {
        let cfg = self.config().await;
        self.snapshot_from_config(&cfg, local)
    }

    fn snapshot_from_config(&self, cfg: &IntegrationConfig, local: bool) -> IntegrationSnapshot {
        let env_controlled: Vec<String> = ENV_KEYS
            .iter()
            .filter_map(|(k, env)| self.env_var(env).map(|_| (*k).to_string()))
            .collect();
        let (prowlarr_url, prowlarr_indexer_ids, prowlarr_redirect_hosts) = if local {
            let safe_url = checked_url(&cfg.prowlarr_url).unwrap_or_default();
            (
                Some(safe_url),
                Some(cfg.prowlarr_indexer_ids.clone()),
                Some(cfg.prowlarr_redirect_hosts.clone()),
            )
        } else {
            (None, None, None)
        };
        IntegrationSnapshot {
            release_provider: cfg.release_provider.clone(),
            effective_release_provider: cfg.effective_release_provider.clone(),
            prowlarr_configured: !cfg.prowlarr_url.is_empty() && !cfg.prowlarr_api_key.is_empty(),
            tmdb_configured: !cfg.tmdb_read_access_token.is_empty(),
            prowlarr_api_key_set: !cfg.prowlarr_api_key.is_empty(),
            tmdb_read_access_token_set: !cfg.tmdb_read_access_token.is_empty(),
            environment_controlled: env_controlled,
            prowlarr_url,
            prowlarr_indexer_ids,
            prowlarr_redirect_hosts,
        }
    }

    pub async fn save(&self, payload: &Map<String, Value>) -> Result<IntegrationSnapshot, String> {
        for key in payload.keys() {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                return Err("Unknown integration setting.".to_string());
            }
        }

        let mut updates: Vec<(String, Value)> = Vec::new();
        for (key, value) in payload {
            if let Some((_, env_name)) = ENV_KEYS.iter().find(|(k, _)| *k == key.as_str()) {
                if self.env_var(env_name).is_some() {
                    return Err(format!(
                        "{key} is controlled by an environment variable. Edit it on the PC and restart."
                    ));
                }
            }
            match key.as_str() {
                "prowlarrApiKey" | "tmdbReadAccessToken" => {
                    let Some(obj) = value.as_object() else {
                        return Err("Choose keep, replace, or clear for credentials.".to_string());
                    };
                    if obj.keys().any(|k| k != "action" && k != "value") {
                        return Err("Choose keep, replace, or clear for credentials.".to_string());
                    }
                    let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
                    match action {
                        "keep" => {}
                        "clear" => updates.push((key.clone(), Value::String(String::new()))),
                        "replace" => {
                            let max_len = if key == "prowlarrApiKey" { 1024 } else { 4096 };
                            let Some(secret) = obj.get("value").and_then(Value::as_str) else {
                                return Err(
                                    "Enter a credential without spaces or control characters."
                                        .to_string(),
                                );
                            };
                            if secret.trim().is_empty()
                                || secret.len() > max_len
                                || secret.chars().any(|c| (c as u32) < 33 || (c as u32) == 127)
                            {
                                return Err(
                                    "Enter a credential without spaces or control characters."
                                        .to_string(),
                                );
                            }
                            updates.push((key.clone(), Value::String(secret.to_string())));
                        }
                        _ => {
                            return Err("Choose keep, replace, or clear for credentials.".to_string());
                        }
                    }
                }
                "prowlarrUrl" => {
                    let Some(s) = value.as_str() else {
                        return Err("Enter a valid Prowlarr HTTP(S) URL.".to_string());
                    };
                    let clean = checked_url(s)?;
                    updates.push((key.clone(), Value::String(clean)));
                }
                "releaseProvider" => {
                    let Some(s) = value.as_str() else {
                        return Err("Choose Automatic, YTS, or Prowlarr.".to_string());
                    };
                    if !matches!(s, "auto" | "yts" | "prowlarr") {
                        return Err("Choose Automatic, YTS, or Prowlarr.".to_string());
                    }
                    updates.push((key.clone(), Value::String(s.to_string())));
                }
                "prowlarrIndexerIds" => {
                    let Some(arr) = value.as_array() else {
                        return Err("Choose valid torrent indexer IDs.".to_string());
                    };
                    if arr.len() > 100 {
                        return Err("Choose valid torrent indexer IDs.".to_string());
                    }
                    let mut deduped = Vec::new();
                    let mut seen = HashSet::new();
                    for item in arr {
                        let Some(id) = item.as_i64().filter(|&v| v > 0) else {
                            return Err("Choose valid torrent indexer IDs.".to_string());
                        };
                        if seen.insert(id) {
                            deduped.push(id);
                        }
                    }
                    updates.push((key.clone(), serde_json::to_value(deduped).unwrap()));
                }
                "prowlarrRedirectHosts" => {
                    let Some(arr) = value.as_array() else {
                        return Err("Enter at most 32 permitted redirect hostnames.".to_string());
                    };
                    let hosts = checked_hosts(arr)?;
                    updates.push((key.clone(), serde_json::to_value(hosts).unwrap()));
                }
                _ => return Err("Unknown integration setting.".to_string()),
            }
        }

        let _lock = self.guard.lock().await;
        {
            let mut conn = Connection::open(&self.path)
                .map_err(|e| format!("Could not open integrations database: {e}"))?;
            let tx = conn
                .transaction()
                .map_err(|e| format!("Could not save integrations: {e}"))?;
            for (k, v) in &updates {
                let encoded = serde_json::to_string(v).unwrap();
                tx.execute(
                    "INSERT OR REPLACE INTO integrations (key, value) VALUES (?1, ?2)",
                    rusqlite::params![k, encoded],
                )
                .map_err(|e| format!("Could not write integration setting: {e}"))?;
            }
            tx.commit()
                .map_err(|e| format!("Could not commit integration settings: {e}"))?;
            *self.db_cache.lock() = None;
        }
        let cfg = self.build_config_unlocked().await;
        Ok(self.snapshot_from_config(&cfg, true))
    }

    /// Acquires the settings guard and ensures `generation` still matches.
    pub async fn lock_generation(
        &self,
        expected_generation: &str,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, IntegrationError> {
        let guard = self.guard.lock().await;
        let current = self.build_config_unlocked().await;
        if current.generation != expected_generation {
            return Err(IntegrationError::new(
                "Settings changed. Find releases again.",
                "expired_release",
                409,
            ));
        }
        Ok(guard)
    }
}

fn default_tcp_probe(host: &str, port: u16) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
            return true;
        }
    }
    false
}
