//! Prowlarr search and download proxy client. Private results must not reach clients.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use url::Url;

use crate::errors::IntegrationError;
use crate::magnets::is_valid_prowlarr_magnet;

/// Limit for each status, indexer and torrent download request.
pub const PROWLARR_TIMEOUT: Duration = Duration::from_secs(15);
/// Budget shared by all the queries of one release search. Prowlarr answers only
/// after it has queried every indexer, so searching needs longer than the rest.
pub const PROWLARR_SEARCH_TIMEOUT: Duration = Duration::from_secs(45);
pub const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TORRENT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_RESULTS: usize = 200;
pub const MAX_REDIRECTS: usize = 5;
const CONN_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProwlarrIndexerInfo {
    pub id: i64,
    pub name: String,
    pub supports_search: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProwlarrConnectionResult {
    pub version: String,
    pub indexers: Vec<ProwlarrIndexerInfo>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicRelease {
    pub title: String,
    pub indexer: String,
    pub size_bytes: Option<u64>,
    pub seeds: Option<u64>,
    pub leechers: Option<u64>,
    pub peers: Option<u64>,
    pub published_at: Option<String>,
    pub quality: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub hdr: Option<String>,
    pub language: Option<String>,
    pub files: Option<u64>,
    #[serde(default)]
    pub indexer_flags: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct InternalRelease {
    pub public: PublicRelease,
    pub source_url: String,
    pub indexer_id: i64,
    pub expected_hashes: HashMap<String, String>,
    pub magnet_only: bool,
}

#[derive(Clone, Debug)]
pub struct ReleaseSearchOutput {
    pub items: Vec<InternalRelease>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ResolvedTorrentSource {
    pub magnet_uri: Option<String>,
    pub torrent_bytes: Option<Vec<u8>>,
    pub expected_hashes: HashMap<String, String>,
    pub hash: Option<String>,
    pub title: Option<String>,
    pub poster: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HttpRawResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub type TransportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HttpRawResponse, IntegrationError>> + Send + 'a>>;

pub trait ProwlarrTransport: Send + Sync {
    fn request<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
        max_bytes: usize,
        external: bool,
        allowed_hosts: &'a HashSet<String>,
    ) -> TransportFuture<'a>;
}

/// Normalizes and strictly validates a Prowlarr base URL (matching `prowlarr.py::normalize_url`).
pub fn normalize_url(raw: &str) -> Result<String, String> {
    let err = || "Enter a valid Prowlarr HTTP(S) URL.".to_string();
    if raw.is_empty()
        || raw.len() > 2048
        || raw.chars().any(|c| (c as u32) < 33 || (c as u32) == 127)
        || raw.contains('\\')
    {
        return Err(err());
    }
    // Check raw path/netloc for `%` and dot segments before `Url::parse` normalizes them away.
    let scheme_end = raw.find("://").ok_or_else(err)?;
    let scheme = raw[..scheme_end].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(err());
    }
    let after_scheme = &raw[scheme_end + 3..];
    if after_scheme.contains('?') || after_scheme.contains('#') {
        return Err(err());
    }
    let (raw_netloc, raw_path) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };
    if raw_netloc.is_empty() || raw_netloc.contains('@') || raw_netloc.contains('%') {
        return Err(err());
    }
    if raw_path.contains('%') || raw_path.split('/').any(|part| part == "." || part == "..") {
        return Err(err());
    }

    let parsed = Url::parse(raw).map_err(|_| err())?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(err());
    }
    let host_raw = parsed.host_str().ok_or_else(err)?;
    let host_clean = if host_raw.starts_with('[') && host_raw.ends_with(']') {
        host_raw.to_ascii_lowercase()
    } else {
        let ascii = idna::domain_to_ascii(&host_raw.to_ascii_lowercase()).map_err(|_| err())?;
        if ascii.is_empty() {
            return Err(err());
        }
        if ascii.contains(':') {
            format!("[{ascii}]")
        } else {
            ascii
        }
    };
    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path_trimmed = raw_path.trim_end_matches('/');
    Ok(format!("{scheme}://{host_clean}{port_part}{path_trimmed}"))
}

fn origin_of(url_str: &str) -> Result<(String, String, u16), ()> {
    let parsed = Url::parse(url_str).map_err(|_| ())?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = parsed.host_str().ok_or(())?.to_ascii_lowercase();
    let port = parsed
        .port()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    Ok((scheme, host, port))
}

/// Checks whether an IP address is globally routable (matching Python's `ipaddress.is_global`).
pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_global_v4(mapped);
            }
            if v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
            {
                return false;
            }
            let segs = v6.segments();
            // 2001:db8::/32 documentation
            if segs[0] == 0x2001 && segs[1] == 0x0db8 {
                return false;
            }
            // 100::/64 discard-only
            if segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 {
                return false;
            }
            // ::ffff:0:0:0/96 or 64:ff9b::/96 NAT64 well-known prefix
            if segs[0] == 0x0064 && segs[1] == 0xff9b {
                return false;
            }
            // fec0::/10 deprecated site-local
            if (segs[0] & 0xffc0) == 0xfec0 {
                return false;
            }
            true
        }
    }
}

fn is_global_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    if v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
    {
        return false;
    }
    // 0.0.0.0/8 "this network"
    if o[0] == 0 {
        return false;
    }
    // 100.64.0.0/10 Shared Address Space (CGNAT)
    if o[0] == 100 && (o[1] & 0xc0) == 64 {
        return false;
    }
    // 192.0.0.0/24 IETF protocol assignments
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return false;
    }
    // 198.18.0.0/15 benchmarking
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    // 240.0.0.0/4 reserved
    if o[0] >= 240 {
        return false;
    }
    true
}

fn unreachable_error() -> IntegrationError {
    IntegrationError::upstream("Could not reach Prowlarr or its indexer.")
}

fn search_timeout_error() -> IntegrationError {
    IntegrationError::upstream(
        "Prowlarr took too long to search. Try again, or check for slow indexers in Prowlarr.",
    )
}

fn map_status_error(status: u16) -> IntegrationError {
    if status == 401 || status == 403 {
        return IntegrationError::new("Prowlarr rejected its API key.", "invalid_credentials", 502);
    }
    if status == 429 {
        return IntegrationError::new(
            "Prowlarr or an indexer is rate limited. Try again later.",
            "rate_limited",
            429,
        );
    }
    if status == 404 || status == 410 {
        return IntegrationError::new(
            "This release is no longer available. Refresh releases.",
            "release_unavailable",
            410,
        );
    }
    IntegrationError::new(
        "Prowlarr could not complete the request.",
        "upstream_unavailable",
        502,
    )
}

pub fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            // Backstop only. `ProwlarrClient` applies the shorter limit for
            // each kind of request, so this must outlast the search budget.
            .timeout(PROWLARR_SEARCH_TIMEOUT + Duration::from_secs(5))
            .pool_max_idle_per_host(6)
            .build()
            .expect("reqwest client build")
    })
}

async fn read_bounded_response(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<HttpRawResponse, IntegrationError> {
    let status = response.status().as_u16();
    if let Some(len) = response.content_length() {
        if len as usize > max_bytes {
            return Err(IntegrationError::new(
                "The upstream response is too large.",
                "invalid_response",
                502,
            ));
        }
    }
    let mut headers = HashMap::new();
    for (k, v) in response.headers() {
        if let Ok(val) = v.to_str() {
            headers.insert(k.as_str().to_ascii_lowercase(), val.to_string());
        }
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| {
        IntegrationError::new(
            "Could not reach Prowlarr or its indexer.",
            "upstream_unavailable",
            502,
        )
    })? {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(IntegrationError::new(
                "The upstream response is too large.",
                "invalid_response",
                502,
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(HttpRawResponse {
        status,
        headers,
        body,
    })
}

pub struct ProductionProwlarrTransport;

impl ProwlarrTransport for ProductionProwlarrTransport {
    fn request<'a>(
        &'a self,
        url_str: &'a str,
        headers: HashMap<String, String>,
        max_bytes: usize,
        external: bool,
        allowed_hosts: &'a HashSet<String>,
    ) -> TransportFuture<'a> {
        Box::pin(async move {
            let parsed = Url::parse(url_str).map_err(|_| {
                IntegrationError::new("Invalid download destination.", "invalid_release", 502)
            })?;
            let scheme = parsed.scheme();
            let Some(host) = parsed.host_str() else {
                return Err(IntegrationError::new(
                    "Invalid download destination.",
                    "invalid_release",
                    502,
                ));
            };
            if (scheme != "http" && scheme != "https")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
            {
                return Err(IntegrationError::new(
                    "Invalid download destination.",
                    "invalid_release",
                    502,
                ));
            }

            if !external {
                let mut req = shared_http_client().get(url_str);
                for (k, v) in headers {
                    req = req.header(k, v);
                }
                let resp = req.send().await.map_err(|_| {
                    IntegrationError::new(
                        "Could not reach Prowlarr or its indexer.",
                        "upstream_unavailable",
                        502,
                    )
                })?;
                return read_bounded_response(resp, max_bytes).await;
            }

            // External redirect hop: resolve DNS, verify all IPs are global unless host is allowlisted,
            // and pin the verified SocketAddr for the TCP connect while keeping original hostname for SNI/Host.
            let port = parsed
                .port()
                .unwrap_or(if scheme == "https" { 443 } else { 80 });
            let host_bare = host.trim_start_matches('[').trim_end_matches(']');
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host_bare, port))
                .await
                .map_err(|_| {
                    IntegrationError::new(
                        "Could not reach Prowlarr or its indexer.",
                        "upstream_unavailable",
                        502,
                    )
                })?
                .collect();
            if addrs.is_empty() {
                return Err(IntegrationError::new(
                    "Could not reach Prowlarr or its indexer.",
                    "upstream_unavailable",
                    502,
                ));
            }
            let normalized_host = host_bare.to_ascii_lowercase();
            let trimmed_host = normalized_host.trim_end_matches('.');
            let is_allowed = allowed_hosts.contains(trimmed_host);
            if !is_allowed {
                for addr in &addrs {
                    if !is_global_ip(addr.ip()) {
                        return Err(IntegrationError::new(
                            "A download redirect targets a restricted network address.",
                            "blocked_redirect",
                            502,
                        ));
                    }
                }
            }
            // Keep the client scoped to this validated hop. reqwest 0.13 Resolve
            // receives only a hostname, so concurrent requests could race on a
            // shared pin. A pooled connection could also skip resolution entirely.
            let pinned = addrs[0];
            let mut builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(PROWLARR_TIMEOUT)
                .connect_timeout(Duration::from_secs(10));
            if host_bare.parse::<IpAddr>().is_err() {
                builder = builder.resolve(host_bare, pinned);
            }
            let client = builder.build().map_err(|_| {
                IntegrationError::new(
                    "Could not reach Prowlarr or its indexer.",
                    "upstream_unavailable",
                    502,
                )
            })?;
            let mut req = client
                .get(url_str)
                .header("Accept-Encoding", "identity")
                .header("Connection", "close");
            for (k, v) in headers {
                req = req.header(k, v);
            }
            let resp = req.send().await.map_err(|_| {
                IntegrationError::new(
                    "Could not reach Prowlarr or its indexer.",
                    "upstream_unavailable",
                    502,
                )
            })?;
            read_bounded_response(resp, max_bytes).await
        })
    }
}

type ConnCacheKey = (String, String, Vec<i64>);
type ConnCacheEntry = (Instant, ProwlarrConnectionResult);

struct ConnCacheState {
    entries: HashMap<ConnCacheKey, ConnCacheEntry>,
    order: Vec<ConnCacheKey>,
    inflight: HashMap<
        ConnCacheKey,
        (
            u64,
            broadcast::Sender<Result<ProwlarrConnectionResult, IntegrationError>>,
        ),
    >,
}

fn conn_cache() -> &'static Mutex<ConnCacheState> {
    static CACHE: OnceLock<Mutex<ConnCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ConnCacheState {
            entries: HashMap::new(),
            order: Vec::new(),
            inflight: HashMap::new(),
        })
    })
}

fn clean_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[{}\x00-\x1f]").unwrap())
}

fn imdb_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^tt\d{5,12}$").unwrap())
}

fn hex40_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-fA-F0-9]{40}$").unwrap())
}

fn hex64_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-fA-F0-9]{64}$").unwrap())
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn has_token(lower: &str, token: &str) -> bool {
    let bytes = lower.as_bytes();
    let tlen = token.len();
    let mut start = 0;
    while let Some(pos) = lower[start..].find(token) {
        let idx = start + pos;
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let after_idx = idx + tlen;
        let after_ok = after_idx >= bytes.len() || !bytes[after_idx].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn parse_release_source(lower: &str) -> Option<String> {
    if has_token(lower, "remux") {
        Some("REMUX".to_string())
    } else if has_token(lower, "bluray")
        || has_token(lower, "blu-ray")
        || has_token(lower, "bdrip")
        || has_token(lower, "brrip")
    {
        Some("BluRay".to_string())
    } else if has_token(lower, "web-dl") || has_token(lower, "webdl") {
        Some("WEB-DL".to_string())
    } else if has_token(lower, "webrip") || has_token(lower, "web-rip") {
        Some("WEBRip".to_string())
    } else if has_token(lower, "hdtv") {
        Some("HDTV".to_string())
    } else if has_token(lower, "hdrip") {
        Some("HDRip".to_string())
    } else if has_token(lower, "dvdrip") {
        Some("DVDRip".to_string())
    } else {
        None
    }
}

fn parse_release_hdr(lower: &str) -> Option<String> {
    if has_token(lower, "dovi")
        || has_token(lower, "dv")
        || lower.contains("dolby vision")
        || lower.contains("dolby.vision")
    {
        Some("DV".to_string())
    } else if lower.contains("hdr10+") || has_token(lower, "hdr10plus") {
        Some("HDR10+".to_string())
    } else if has_token(lower, "hdr10") || has_token(lower, "hdr") {
        Some("HDR".to_string())
    } else {
        None
    }
}

fn format_indexer_flag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("G_")
        .or_else(|| trimmed.strip_prefix("g_"))
        .unwrap_or(trimmed);
    let compact: String = stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let label = match compact.as_str() {
        "freeleech" => "Freeleech".to_string(),
        "halfleech" => "Halfleech".to_string(),
        "doubleupload" => "Double upload".to_string(),
        "internal" => "Internal".to_string(),
        "scene" => "Scene".to_string(),
        "nuked" => "Nuked".to_string(),
        "freeleech75" => "75% freeleech".to_string(),
        "freeleech25" => "25% freeleech".to_string(),
        _ => truncate_chars(&stripped.replace('_', " "), 40),
    };
    (!label.is_empty()).then_some(label)
}

pub struct ProwlarrClient {
    pub url: String,
    api_key: String,
    indexer_ids: HashSet<i64>,
    allowed_redirect_hosts: HashSet<String>,
    custom_transport: bool,
    transport: Arc<dyn ProwlarrTransport>,
    request_timeout: Duration,
    search_timeout: Duration,
}

impl ProwlarrClient {
    pub fn new(
        url: &str,
        api_key: &str,
        indexer_ids: &[i64],
        allowed_redirect_hosts: &[String],
    ) -> Result<Self, IntegrationError> {
        Self::with_transport(url, api_key, indexer_ids, allowed_redirect_hosts, None)
    }

    pub fn with_transport(
        url: &str,
        api_key: &str,
        indexer_ids: &[i64],
        allowed_redirect_hosts: &[String],
        transport: Option<Arc<dyn ProwlarrTransport>>,
    ) -> Result<Self, IntegrationError> {
        if url.is_empty() || api_key.is_empty() {
            return Err(IntegrationError::new(
                "Set up Prowlarr in Settings on the computer.",
                "setup_required",
                503,
            ));
        }
        let normalized =
            normalize_url(url).map_err(|msg| IntegrationError::new(msg, "invalid_config", 400))?;
        if api_key.len() > 1024
            || api_key
                .chars()
                .any(|c| (c as u32) < 33 || (c as u32) == 127)
        {
            return Err(IntegrationError::new(
                "Enter a valid Prowlarr API key.",
                "invalid_config",
                400,
            ));
        }
        if indexer_ids.iter().any(|&id| id <= 0) {
            return Err(IntegrationError::new(
                "Invalid Prowlarr indexer selection.",
                "invalid_config",
                400,
            ));
        }
        let custom_transport = transport.is_some();
        let transport = transport.unwrap_or_else(|| Arc::new(ProductionProwlarrTransport));
        Ok(Self {
            url: normalized,
            api_key: api_key.to_string(),
            indexer_ids: indexer_ids.iter().copied().collect(),
            allowed_redirect_hosts: allowed_redirect_hosts
                .iter()
                .map(|h| h.to_ascii_lowercase().trim_end_matches('.').to_string())
                .collect(),
            custom_transport,
            transport,
            request_timeout: PROWLARR_TIMEOUT,
            search_timeout: PROWLARR_SEARCH_TIMEOUT,
        })
    }

    /// Shortens the limits so tests can reach them quickly.
    #[cfg(test)]
    pub(crate) fn with_timeouts(mut self, request: Duration, search: Duration) -> Self {
        self.request_timeout = request;
        self.search_timeout = search;
        self
    }

    fn cache_key(&self) -> ConnCacheKey {
        let mut ids: Vec<i64> = self.indexer_ids.iter().copied().collect();
        ids.sort_unstable();
        let digest = hex::encode(Sha256::digest(self.api_key.as_bytes()));
        (self.url.clone(), digest, ids)
    }

    async fn request_raw(
        &self,
        url: &str,
        external: bool,
        max_bytes: usize,
    ) -> Result<HttpRawResponse, IntegrationError> {
        let mut headers = HashMap::new();
        if !external {
            headers.insert("X-Api-Key".to_string(), self.api_key.clone());
        }
        let resp = self
            .transport
            .request(
                url,
                headers,
                max_bytes,
                external,
                &self.allowed_redirect_hosts,
            )
            .await?;
        if resp.body.len() > max_bytes
            || resp.headers.len() > 100
            || resp.headers.iter().any(|(k, v)| k.len() + v.len() > 16384)
        {
            return Err(IntegrationError::new(
                "Prowlarr returned an invalid response.",
                "invalid_response",
                502,
            ));
        }
        Ok(resp)
    }

    /// Fetches JSON within the ordinary request limit.
    async fn get_json(
        &self,
        path: &str,
        params: &[(String, String)],
    ) -> Result<Value, IntegrationError> {
        tokio::time::timeout(self.request_timeout, self.fetch_json(path, params))
            .await
            .map_err(|_| unreachable_error())?
    }

    /// Sets no time limit of its own: every caller must apply one.
    async fn fetch_json(
        &self,
        path: &str,
        params: &[(String, String)],
    ) -> Result<Value, IntegrationError> {
        let mut url = format!("{}{path}", self.url);
        if !params.is_empty() {
            let query = {
                let mut ser = url::form_urlencoded::Serializer::new(String::new());
                for (k, v) in params {
                    ser.append_pair(k, v);
                }
                ser.finish()
            };
            url.push('?');
            url.push_str(&query);
        }
        let resp = self.request_raw(&url, false, MAX_JSON_BYTES).await?;
        if resp.status != 200 {
            return Err(map_status_error(resp.status));
        }
        serde_json::from_slice(&resp.body).map_err(|_| {
            IntegrationError::new(
                "Prowlarr returned an invalid response.",
                "invalid_response",
                502,
            )
        })
    }

    pub async fn test_connection(&self) -> Result<ProwlarrConnectionResult, IntegrationError> {
        let (status, resources, health) = if self.custom_transport {
            let s = self.get_json("/api/v1/system/status", &[]).await?;
            let r = self.get_json("/api/v1/indexer", &[]).await?;
            let h = self.get_json("/api/v1/indexerstatus", &[]).await?;
            (s, r, h)
        } else {
            tokio::try_join!(
                self.get_json("/api/v1/system/status", &[]),
                self.get_json("/api/v1/indexer", &[]),
                self.get_json("/api/v1/indexerstatus", &[]),
            )?
        };

        let (Some(status_obj), Some(resources_arr), Some(health_arr)) =
            (status.as_object(), resources.as_array(), health.as_array())
        else {
            return Err(IntegrationError::new(
                "Prowlarr returned an invalid response.",
                "invalid_response",
                502,
            ));
        };

        let mut disabled_ids = HashSet::new();
        for row in health_arr.iter().take(1000) {
            if let Some(obj) = row.as_object() {
                if let Some(id) = obj.get("indexerId").and_then(Value::as_i64) {
                    let has_disabled = obj.get("disabledTill").is_some_and(|v| match v {
                        Value::Null => false,
                        Value::String(s) => !s.is_empty(),
                        Value::Bool(b) => *b,
                        _ => true,
                    });
                    if has_disabled {
                        disabled_ids.insert(id);
                    }
                }
            }
        }

        let mut indexers = Vec::new();
        for raw in resources_arr.iter().take(1000) {
            let Some(obj) = raw.as_object() else { continue };
            let Some(id) = obj.get("id").and_then(Value::as_i64).filter(|&i| i > 0) else {
                continue;
            };
            let protocol_ok = obj
                .get("protocol")
                .and_then(Value::as_str)
                .is_some_and(|p| p.eq_ignore_ascii_case("torrent"));
            let enabled = obj.get("enable").and_then(Value::as_bool) == Some(true);
            let supports_search = obj.get("supportsSearch").and_then(Value::as_bool) != Some(false);
            if !protocol_ok || !enabled || !supports_search {
                continue;
            }
            if !self.indexer_ids.is_empty() && !self.indexer_ids.contains(&id) {
                continue;
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(|s| truncate_chars(s, 200))
                .unwrap_or_default();
            indexers.push(ProwlarrIndexerInfo {
                id,
                name,
                supports_search,
                disabled: disabled_ids.contains(&id),
            });
        }

        let mut warnings = Vec::new();
        if indexers.iter().any(|i| i.disabled) {
            warnings.push("One or more indexers may be temporarily unavailable.".to_string());
        }
        if indexers.is_empty() {
            warnings.push(
                "No enabled torrent indexers are available for interactive search.".to_string(),
            );
        }

        let version = status_obj
            .get("version")
            .and_then(Value::as_str)
            .map(|s| truncate_chars(s, 80))
            .unwrap_or_default();
        let result = ProwlarrConnectionResult {
            version,
            indexers,
            warnings,
        };

        if !self.custom_transport {
            let key = self.cache_key();
            let mut cache = conn_cache().lock();
            if cache.entries.len() >= 32 && !cache.entries.contains_key(&key) {
                if let Some(oldest) = cache.order.first().cloned() {
                    cache.order.remove(0);
                    cache.entries.remove(&oldest);
                }
            }
            cache.order.retain(|k| k != &key);
            cache.order.push(key.clone());
            cache
                .entries
                .insert(key, (Instant::now() + CONN_CACHE_TTL, result.clone()));
        }

        Ok(result)
    }

    async fn cached_connection(&self) -> Result<ProwlarrConnectionResult, IntegrationError> {
        if self.custom_transport {
            return self.test_connection().await;
        }
        let key = self.cache_key();
        let (token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut cache = conn_cache().lock();
                let now = Instant::now();
                if let Some((expires, val)) = cache.entries.get(&key) {
                    if *expires > now {
                        return Ok(val.clone());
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
                            "Could not reach Prowlarr or its indexer.",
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
            let mut cache = conn_cache().lock();
            if cache
                .inflight
                .get(&guard_key)
                .is_some_and(|(id, _)| *id == token)
            {
                cache.inflight.remove(&guard_key);
            }
        });

        let res = self.test_connection().await;
        {
            let mut cache = conn_cache().lock();
            if cache.inflight.get(&key).is_some_and(|(id, _)| *id == token) {
                cache.inflight.remove(&key);
            }
        }
        guard.disarm();
        let _ = tx.send(res.clone());
        res
    }

    fn proxy_valid(&self, value: &str, indexer_id: i64) -> bool {
        if is_valid_prowlarr_magnet(value) {
            return true;
        }
        let Ok(parsed) = Url::parse(value) else {
            return false;
        };
        let (Ok(o1), Ok(o2)) = (origin_of(value), origin_of(&self.url)) else {
            return false;
        };
        if o1 != o2
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.fragment().is_some()
        {
            return false;
        }
        let Ok(base) = Url::parse(&self.url) else {
            return false;
        };
        let prefix = base.path().trim_end_matches('/');
        let p1 = format!("{prefix}/{indexer_id}/download");
        let p2 = format!("{prefix}/api/v1/indexer/{indexer_id}/download");
        let path = parsed.path();
        (path == p1 || path == p2) && parsed.query().is_some_and(|q| !q.is_empty())
    }

    pub async fn search(
        &self,
        item: &Value,
        season: Option<&Value>,
    ) -> Result<ReleaseSearchOutput, IntegrationError> {
        let Some(title_raw) = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            return Err(IntegrationError::new(
                "A valid catalog title is required.",
                "invalid_request",
                400,
            ));
        };
        let is_tv = item.get("kind").and_then(Value::as_str) == Some("tv")
            || item.get("source").and_then(Value::as_str) == Some("tvmaze");
        let season_num = if is_tv {
            let num = season
                .and_then(|s| s.get("number"))
                .and_then(Value::as_i64)
                .filter(|&n| n >= 0);
            let Some(n) = num else {
                return Err(IntegrationError::new(
                    "Select a numbered season.",
                    "invalid_request",
                    400,
                ));
            };
            Some(n)
        } else {
            None
        };

        let connection = self.cached_connection().await?;
        let indexes: HashMap<i64, String> = connection
            .indexers
            .iter()
            .map(|x| (x.id, x.name.clone()))
            .collect();
        if indexes.is_empty() {
            return Ok(ReleaseSearchOutput {
                items: Vec::new(),
                warnings: connection.warnings,
            });
        }

        let title = truncate_chars(clean_title_re().replace_all(title_raw, " ").trim(), 200);
        let imdb = item
            .get("imdbId")
            .or_else(|| item.get("imdb_code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let structured = if imdb_re().is_match(imdb) {
            let mut q = format!("{{imdbId:{}}}", imdb.to_ascii_lowercase());
            if let Some(n) = season_num {
                q.push_str(&format!("{{season:{n}}}"));
            }
            Some(q)
        } else {
            None
        };

        let year_str = match item.get("year") {
            Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                Some(s.clone())
            }
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        };
        let fallback = if let Some(n) = season_num {
            format!("{title} S{n:02}")
        } else if let Some(y) = year_str {
            format!("{title} {y}")
        } else {
            title
        };

        let mut base_params: Vec<(String, String)> = vec![
            (
                "type".to_string(),
                if is_tv { "tvsearch" } else { "movie" }.to_string(),
            ),
            (
                "categories".to_string(),
                if is_tv { "5000" } else { "2000" }.to_string(),
            ),
            ("limit".to_string(), MAX_RESULTS.to_string()),
        ];
        for idx in &connection.indexers {
            base_params.push(("indexerIds".to_string(), idx.id.to_string()));
        }

        let mut queries = Vec::new();
        if let Some(s) = structured {
            queries.push(s);
        }
        queries.push(fallback);

        let item_source = item.get("source").and_then(Value::as_str).unwrap_or("");
        let item_id = item.get("id").and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        let imdb_norm = imdb
            .to_ascii_lowercase()
            .trim_start_matches("tt")
            .trim_start_matches('0')
            .to_string();

        let mut results = Vec::new();
        let mut seen: HashSet<(i64, String)> = HashSet::new();

        // One deadline for both queries. The connection check above stays outside
        // it: it has its own limit and is usually cached, and a slow check should
        // neither shorten the search nor be reported as slow indexers.
        let deadline = tokio::time::Instant::now() + self.search_timeout;
        for q in queries {
            let mut params = base_params.clone();
            params.push(("query".to_string(), q));
            let raw = tokio::time::timeout_at(deadline, self.fetch_json("/api/v1/search", &params))
                .await
                .map_err(|_| search_timeout_error())??;
            let Some(rows) = raw.as_array() else {
                return Err(IntegrationError::new(
                    "Prowlarr returned an invalid search response.",
                    "invalid_response",
                    502,
                ));
            };

            for row in rows.iter().take(MAX_RESULTS) {
                let Some(obj) = row.as_object() else { continue };
                if !obj
                    .get("protocol")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.eq_ignore_ascii_case("torrent"))
                {
                    continue;
                }
                let Some(indexer) = obj.get("indexerId").and_then(Value::as_i64) else {
                    continue;
                };
                let Some(indexer_name) = indexes.get(&indexer) else {
                    continue;
                };
                let name = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|s| truncate_chars(s, 500).trim().to_string())
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let source = ["downloadUrl", "magnetUrl"]
                    .iter()
                    .filter_map(|k| obj.get(*k).and_then(Value::as_str))
                    .find(|v| self.proxy_valid(v, indexer));
                let Some(source) = source else { continue };

                if !imdb.is_empty() {
                    if let Some(raw_imdb) = obj.get("imdbId").and_then(|v| match v {
                        Value::String(s) if !s.is_empty() => Some(s.clone()),
                        Value::Number(n) if n.as_i64() != Some(0) => Some(n.to_string()),
                        _ => None,
                    }) {
                        let raw_norm = raw_imdb
                            .to_ascii_lowercase()
                            .trim_start_matches("tt")
                            .trim_start_matches('0')
                            .to_string();
                        if raw_norm != imdb_norm {
                            continue;
                        }
                    }
                }

                let expected_source = if is_tv { "tvmaze" } else { "tmdb" };
                let provider_field = if is_tv { "tvMazeId" } else { "tmdbId" };
                if item_source == expected_source {
                    if let (Some(iid), Some(raw_pid)) = (
                        item_id.as_deref(),
                        obj.get(provider_field).and_then(|v| match v {
                            Value::String(s) if !s.is_empty() => Some(s.clone()),
                            Value::Number(n) if n.as_i64() != Some(0) => Some(n.to_string()),
                            _ => None,
                        }),
                    ) {
                        if raw_pid != iid {
                            continue;
                        }
                    }
                }

                let guid = obj
                    .get("guid")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(source)
                    .to_string();
                if !seen.insert((indexer, guid)) {
                    continue;
                }

                let lower = name.to_ascii_lowercase();
                let quality = ["2160p", "1080p", "720p", "480p"]
                    .into_iter()
                    .find(|q| lower.contains(q))
                    .map(str::to_string);
                let release_source = parse_release_source(&lower);
                let codec = ["x265", "h.265", "hevc", "x264", "h.264", "av1"]
                    .into_iter()
                    .find(|c| lower.contains(c))
                    .map(str::to_string);
                let hdr = parse_release_hdr(&lower);
                let seeds = obj.get("seeders").and_then(Value::as_u64);
                let leechers = obj.get("leechers").and_then(Value::as_u64);
                let peers = match (seeds, leechers) {
                    (Some(s), Some(l)) => Some(s.saturating_add(l)),
                    _ => None,
                };
                let size_bytes = obj.get("size").and_then(Value::as_u64).filter(|&v| v > 0);
                let files = obj.get("files").and_then(Value::as_u64).filter(|&v| v > 0);
                let indexer_flags = obj
                    .get("indexerFlags")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        let mut flags = Vec::new();
                        for val in arr.iter().take(10) {
                            if let Some(s) = val.as_str().and_then(format_indexer_flag) {
                                if !flags.contains(&s) {
                                    flags.push(s);
                                    if flags.len() >= 5 {
                                        break;
                                    }
                                }
                            }
                        }
                        flags
                    })
                    .unwrap_or_default();
                let published_at = obj
                    .get("publishDate")
                    .and_then(Value::as_str)
                    .map(|s| truncate_chars(s, 80))
                    .filter(|s| !s.is_empty());

                let mut expected_hashes = HashMap::new();
                if let Some(ih) = obj.get("infoHash").and_then(Value::as_str) {
                    if hex40_re().is_match(ih) {
                        expected_hashes.insert("v1".to_string(), ih.to_ascii_lowercase());
                    } else if hex64_re().is_match(ih) {
                        expected_hashes.insert("v2".to_string(), ih.to_ascii_lowercase());
                    }
                }

                results.push(InternalRelease {
                    public: PublicRelease {
                        title: name,
                        indexer: indexer_name.clone(),
                        size_bytes,
                        seeds,
                        leechers,
                        peers,
                        published_at,
                        quality,
                        source: release_source,
                        codec,
                        hdr,
                        language: None,
                        files,
                        indexer_flags,
                    },
                    source_url: source.to_string(),
                    indexer_id: indexer,
                    expected_hashes,
                    magnet_only: false,
                });
            }

            if !results.is_empty() {
                break;
            }
        }

        Ok(ReleaseSearchOutput {
            items: results,
            warnings: connection.warnings,
        })
    }

    pub async fn resolve(
        &self,
        release: &InternalRelease,
    ) -> Result<ResolvedTorrentSource, IntegrationError> {
        if !self.proxy_valid(&release.source_url, release.indexer_id) {
            return Err(IntegrationError::new(
                "Invalid release selection.",
                "invalid_release",
                400,
            ));
        }
        let mut current_url = release.source_url.clone();
        let mut left_prowlarr = false;
        let base_origin = origin_of(&self.url).map_err(|_| {
            IntegrationError::new("Invalid download destination.", "invalid_release", 502)
        })?;

        let mut magnet_uri = None;
        let mut torrent_bytes = None;

        for hop in 0..=MAX_REDIRECTS {
            if is_valid_prowlarr_magnet(&current_url) {
                magnet_uri = Some(current_url);
                break;
            }
            let parsed = Url::parse(&current_url).map_err(|_| {
                IntegrationError::new("Invalid download destination.", "invalid_release", 502)
            })?;
            let scheme = parsed.scheme();
            if (scheme != "http" && scheme != "https")
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
            {
                return Err(IntegrationError::new(
                    "Invalid download destination.",
                    "invalid_release",
                    502,
                ));
            }
            let cur_origin = origin_of(&current_url).map_err(|_| {
                IntegrationError::new("Invalid download destination.", "invalid_release", 502)
            })?;
            let external = cur_origin != base_origin;
            if left_prowlarr && !external {
                return Err(IntegrationError::new(
                    "Invalid download destination.",
                    "invalid_release",
                    502,
                ));
            }
            if !external && !self.proxy_valid(&current_url, release.indexer_id) {
                return Err(IntegrationError::new(
                    "Invalid download destination.",
                    "invalid_release",
                    502,
                ));
            }
            left_prowlarr = left_prowlarr || external;

            let resp = tokio::time::timeout(
                self.request_timeout,
                self.request_raw(&current_url, external, MAX_TORRENT_BYTES),
            )
            .await
            .map_err(|_| unreachable_error())??;
            if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                let location = resp.headers.get("location");
                let Some(loc) = location else {
                    return Err(IntegrationError::new(
                        "Invalid download redirect.",
                        "invalid_response",
                        502,
                    ));
                };
                if hop == MAX_REDIRECTS || loc.chars().any(|c| (c as u32) < 32) {
                    return Err(IntegrationError::new(
                        "Invalid download redirect.",
                        "invalid_response",
                        502,
                    ));
                }
                if loc.to_ascii_lowercase().starts_with("magnet:") {
                    current_url = loc.clone();
                } else {
                    let next = parsed.join(loc).map_err(|_| {
                        IntegrationError::new("Invalid download redirect.", "invalid_response", 502)
                    })?;
                    current_url = next.to_string();
                }
                continue;
            }
            if resp.status != 200 {
                return Err(map_status_error(resp.status));
            }
            if !resp.body.starts_with(b"d") || !resp.body.ends_with(b"e") {
                return Err(IntegrationError::new(
                    "Indexer did not return a valid torrent file.",
                    "invalid_response",
                    502,
                ));
            }
            torrent_bytes = Some(resp.body);
            break;
        }

        Ok(ResolvedTorrentSource {
            magnet_uri,
            torrent_bytes,
            expected_hashes: release.expected_hashes.clone(),
            hash: None,
            title: if release.public.title.is_empty() {
                None
            } else {
                Some(release.public.title.clone())
            },
            poster: None,
        })
    }
}
