//! Comprehensive unit and integration test suite for `couch-core`.

mod torrent_recovery;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use parking_lot::Mutex;
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::errors::{ApiFailure, IntegrationError};
use crate::integration_settings::IntegrationSettings;
use crate::media_libraries::{discover_libraries_in, resolve_clean_path};
use crate::prowlarr::{
    HttpRawResponse, InternalRelease, ProwlarrClient, ProwlarrTransport, PublicRelease,
    ResolvedTorrentSource, TransportFuture, is_global_ip, normalize_url,
};
use crate::releases::{AddTorrentAck, ReleaseBroker};
use crate::server::{
    RunningServer, ServerOptions, bind_exclusive_listener, is_loopback_peer, matches_filters,
    parse_catalog_filters, validate_pairing_code,
};
use crate::tmdb::{JsonHttpError, JsonTransport, JsonTransportFuture, TMDBClient};
use crate::torrent_engine::{
    DownloadOptions, EngineConfig, TorrentEngine, accumulate_counter_delta,
};
use crate::torrent_parse::{extract_torrent_from_libtorrent_resume, parse_torrent_bytes};
use crate::yts::{YTSClient, plain_html};

// =========================================================================
// IntegrationSettings tests
// =========================================================================

#[tokio::test]
async fn integration_settings_auto_provider_and_probe_caching() {
    let tmp = TempDir::new().unwrap();
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let reachable = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let calls_c = Arc::clone(&probe_calls);
    let reach_c = Arc::clone(&reachable);
    let settings = IntegrationSettings::with_hooks(
        tmp.path(),
        Arc::new(move |_h, _p| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            reach_c.load(Ordering::SeqCst)
        }),
        Arc::new(|_| None),
    )
    .unwrap();

    assert_eq!(settings.config().await.effective_release_provider, "yts");
    let mut payload = serde_json::Map::new();
    payload.insert("prowlarrUrl".into(), json!("http://localhost:9696"));
    payload.insert(
        "prowlarrApiKey".into(),
        json!({"action": "replace", "value": "secret-key"}),
    );
    settings.save(&payload).await.unwrap();
    assert_eq!(settings.config().await.effective_release_provider, "yts");

    settings.clear_probe_cache();
    reachable.store(true, Ordering::SeqCst);
    let before = probe_calls.load(Ordering::SeqCst);
    assert_eq!(
        settings.config().await.effective_release_provider,
        "prowlarr"
    );
    assert_eq!(
        settings.config().await.effective_release_provider,
        "prowlarr"
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), before + 1);
}

#[tokio::test]
async fn integration_settings_credentials_redaction_and_env_precedence() {
    let tmp = TempDir::new().unwrap();
    let env_map: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let env_c = Arc::clone(&env_map);

    let settings = IntegrationSettings::with_hooks(
        tmp.path(),
        Arc::new(|_, _| false),
        Arc::new(move |k| env_c.lock().get(k).cloned()),
    )
    .unwrap();

    let payload: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "prowlarrUrl": "http://localhost:9696/prefix/",
        "prowlarrApiKey": {"action": "replace", "value": "private-key"},
        "tmdbReadAccessToken": {"action": "replace", "value": "private-token"},
        "prowlarrIndexerIds": [2, 2, 3],
        "prowlarrRedirectHosts": ["tracker.example", "192.168.1.5"]
    }))
    .unwrap();
    let local = settings.save(&payload).await.unwrap();
    let remote = settings.snapshot(false).await;
    assert_eq!(
        local.prowlarr_url.as_deref(),
        Some("http://localhost:9696/prefix")
    );
    assert_eq!(local.prowlarr_indexer_ids.as_deref(), Some(&[2, 3][..]));
    assert!(remote.prowlarr_url.is_none());
    let serialized = format!(
        "{}{}",
        serde_json::to_string(&local).unwrap(),
        serde_json::to_string(&remote).unwrap()
    );
    assert!(!serialized.contains("private-key"));
    assert!(!serialized.contains("private-token"));

    let gen_before = settings.config().await.generation;
    let keep_clear: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "prowlarrApiKey": {"action": "keep"},
        "tmdbReadAccessToken": {"action": "clear"}
    }))
    .unwrap();
    settings.save(&keep_clear).await.unwrap();
    assert_eq!(settings.config().await.prowlarr_api_key, "private-key");
    assert!(!settings.snapshot(false).await.tmdb_read_access_token_set);
    assert_ne!(gen_before, settings.config().await.generation);

    // Env override takes precedence and blocks edits.
    env_map
        .lock()
        .insert("PROWLARR_API_KEY".into(), "env-secret".into());
    env_map.lock().insert(
        "PROWLARR_URL".into(),
        "http://user:sentinel-secret@localhost:9696".into(),
    );
    assert_eq!(settings.config().await.prowlarr_api_key, "env-secret");
    let snap = settings.snapshot(true).await;
    assert!(
        snap.environment_controlled
            .contains(&"prowlarrApiKey".to_string())
    );
    // Invalid env URL must never echo embedded credentials.
    assert_eq!(snap.prowlarr_url.as_deref(), Some(""));
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains("sentinel-secret")
    );

    let edit_env: serde_json::Map<String, Value> =
        serde_json::from_value(json!({"prowlarrApiKey": {"action": "clear"}})).unwrap();
    assert!(settings.save(&edit_env).await.is_err());
}

// =========================================================================
// ProwlarrClient tests
// =========================================================================

struct FakeProwlarrTransport {
    responses: Mutex<VecDeque<Result<HttpRawResponse, IntegrationError>>>,
    calls: Mutex<Vec<(String, HashMap<String, String>, bool)>>,
}

impl FakeProwlarrTransport {
    fn new(responses: Vec<Result<HttpRawResponse, IntegrationError>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses.into()),
            calls: Mutex::new(Vec::new()),
        })
    }
}

impl ProwlarrTransport for FakeProwlarrTransport {
    fn request<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
        _max_bytes: usize,
        external: bool,
        _allowed_hosts: &'a HashSet<String>,
    ) -> TransportFuture<'a> {
        self.calls.lock().push((url.to_string(), headers, external));
        let next = self
            .responses
            .lock()
            .pop_front()
            .unwrap_or_else(|| Err(IntegrationError::upstream("no response")));
        Box::pin(async move { next })
    }
}

fn json_ok(val: Value) -> Result<HttpRawResponse, IntegrationError> {
    Ok(HttpRawResponse {
        status: 200,
        headers: HashMap::new(),
        body: serde_json::to_vec(&val).unwrap(),
    })
}

fn prowlarr_setup_responses() -> Vec<Result<HttpRawResponse, IntegrationError>> {
    vec![
        json_ok(json!({"version": "2.0"})),
        json_ok(json!([
            {"id": 1, "name": "Good", "protocol": "torrent", "enable": true, "supportsSearch": true},
            {"id": 2, "name": "Disabled", "protocol": "torrent", "enable": false},
            {"id": 3, "name": "Usenet", "protocol": "usenet", "enable": true}
        ])),
        json_ok(json!([])),
    ]
}

#[test]
fn prowlarr_url_normalization_and_global_ip_checks() {
    assert_eq!(
        normalize_url("http://localhost:9696/prefix/").unwrap(),
        "http://localhost:9696/prefix"
    );
    for bad in [
        "http://user:pass@host",
        "http://host/path?q=x",
        "http://host/#fragment",
        "file:///etc/passwd",
        "http://host/%2e%2e",
        "http://host/a/../b",
    ] {
        assert!(normalize_url(bad).is_err(), "expected error for {bad}");
    }

    assert!(!is_global_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(!is_global_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
    assert!(!is_global_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    assert!(!is_global_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
    assert!(!is_global_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(is_global_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
    assert!(is_global_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
}

#[tokio::test]
async fn prowlarr_search_fallback_and_redirect_security() {
    let mut responses = prowlarr_setup_responses();
    // Structured query returns wrong IMDb -> triggers fallback title query.
    responses.push(json_ok(json!([
        {"indexerId": 1, "protocol": "torrent", "title": "Wrong.2024.1080p",
         "downloadUrl": "http://localhost:9696/prefix/1/download?link=secret",
         "imdbId": 999}
    ])));
    responses.push(json_ok(json!([
        {"indexerId": 1, "protocol": "torrent", "title": "Example.2024.1080p.WEB-DL.HDR.x264",
         "downloadUrl": "http://localhost:9696/prefix/1/download?link=secret&file=x",
         "guid": "priv-guid", "infoHash": "ab".repeat(20), "size": 100,
         "seeders": 3, "leechers": 2, "files": 4,
         "indexerFlags": ["G_Freeleech", "internal"], "imdbId": 1234567}
    ])));

    let transport = FakeProwlarrTransport::new(responses);
    let client = ProwlarrClient::with_transport(
        "http://localhost:9696/prefix/",
        "topsecret",
        &[],
        &[],
        Some(transport.clone()),
    )
    .unwrap();

    let item = json!({
        "source": "tmdb", "kind": "movie", "id": "8",
        "title": "Example", "year": 2024, "imdbId": "tt1234567"
    });
    let out = client.search(&item, None).await.unwrap();
    assert_eq!(out.items.len(), 1);
    assert_eq!(out.items[0].public.peers, Some(5));
    assert_eq!(out.items[0].public.leechers, Some(2));
    assert_eq!(out.items[0].public.quality.as_deref(), Some("1080p"));
    assert_eq!(out.items[0].public.source.as_deref(), Some("WEB-DL"));
    assert_eq!(out.items[0].public.codec.as_deref(), Some("x264"));
    assert_eq!(out.items[0].public.hdr.as_deref(), Some("HDR"));
    assert_eq!(out.items[0].public.files, Some(4));
    assert_eq!(
        out.items[0].public.indexer_flags,
        vec!["Freeleech".to_string(), "Internal".to_string()]
    );
    let pub_json = serde_json::to_string(&out.items[0].public).unwrap();
    assert!(!pub_json.contains("secret"));

    // Resolve follows external redirect without X-Api-Key and verifies bencode envelope.
    let mut redir_hdr = HashMap::new();
    redir_hdr.insert("location".into(), "https://tracker.example/file".into());
    let resolve_transport = FakeProwlarrTransport::new(vec![
        Ok(HttpRawResponse {
            status: 302,
            headers: redir_hdr,
            body: Vec::new(),
        }),
        Ok(HttpRawResponse {
            status: 200,
            headers: HashMap::new(),
            body: b"d4:infodee".to_vec(),
        }),
    ]);
    let client2 = ProwlarrClient::with_transport(
        "http://localhost:9696/prefix/",
        "topsecret",
        &[],
        &[],
        Some(resolve_transport.clone()),
    )
    .unwrap();
    let resolved = client2.resolve(&out.items[0]).await.unwrap();
    assert_eq!(
        resolved.torrent_bytes.as_deref(),
        Some(b"d4:infodee".as_slice())
    );
    let calls = resolve_transport.calls.lock();
    assert_eq!(
        calls[0].1.get("X-Api-Key").map(String::as_str),
        Some("topsecret")
    );
    assert!(calls[1].1.is_empty());
    assert!(calls[1].2);

    // Redirecting back to Prowlarr after leaving must be rejected.
    let mut back_hdr1 = HashMap::new();
    back_hdr1.insert("location".into(), "https://tracker.example/a".into());
    let mut back_hdr2 = HashMap::new();
    back_hdr2.insert("location".into(), out.items[0].source_url.clone());
    let bounce_transport = FakeProwlarrTransport::new(vec![
        Ok(HttpRawResponse {
            status: 302,
            headers: back_hdr1,
            body: Vec::new(),
        }),
        Ok(HttpRawResponse {
            status: 302,
            headers: back_hdr2,
            body: Vec::new(),
        }),
    ]);
    let client3 = ProwlarrClient::with_transport(
        "http://localhost:9696/prefix/",
        "topsecret",
        &[],
        &[],
        Some(bounce_transport),
    )
    .unwrap();
    assert!(client3.resolve(&out.items[0]).await.is_err());
}

/// Fake Prowlarr that waits before answering each search. Other requests are
/// immediate unless `stall_setup` is set.
struct SlowProwlarrTransport {
    inner: Arc<FakeProwlarrTransport>,
    search_delay: Duration,
    stall_setup: bool,
    dropped: Arc<AtomicUsize>,
}

impl SlowProwlarrTransport {
    fn new(search_delay: Duration, searches: Vec<Value>) -> Self {
        let mut responses = prowlarr_setup_responses();
        responses.extend(searches.into_iter().map(json_ok));
        Self {
            inner: FakeProwlarrTransport::new(responses),
            search_delay,
            stall_setup: false,
            dropped: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn search_calls(&self) -> usize {
        let calls = self.inner.calls.lock();
        calls
            .iter()
            .filter(|c| c.0.contains("/api/v1/search"))
            .count()
    }
}

impl ProwlarrTransport for SlowProwlarrTransport {
    fn request<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
        max_bytes: usize,
        external: bool,
        allowed_hosts: &'a HashSet<String>,
    ) -> TransportFuture<'a> {
        let delay = if url.contains("/api/v1/search") {
            self.search_delay
        } else if self.stall_setup {
            Duration::from_secs(30)
        } else {
            Duration::ZERO
        };
        let response = self
            .inner
            .request(url, headers, max_bytes, external, allowed_hosts);
        let dropped = Arc::clone(&self.dropped);
        Box::pin(async move {
            let guard = crate::ScopeGuard::new(move || {
                dropped.fetch_add(1, Ordering::SeqCst);
            });
            tokio::time::sleep(delay).await;
            guard.disarm();
            response.await
        })
    }
}

fn slow_client(
    transport: &Arc<SlowProwlarrTransport>,
    request: Duration,
    search: Duration,
) -> ProwlarrClient {
    ProwlarrClient::with_transport(
        "http://localhost:9696",
        "topsecret",
        &[],
        &[],
        Some(transport.clone()),
    )
    .unwrap()
    .with_timeouts(request, search)
}

fn one_release() -> Value {
    json!([{"indexerId": 1, "protocol": "torrent", "title": "Example.2024.1080p",
            "downloadUrl": "http://localhost:9696/1/download?link=secret"}])
}

#[tokio::test]
async fn prowlarr_search_may_outlast_the_ordinary_request_limit() {
    let transport = Arc::new(SlowProwlarrTransport::new(
        Duration::from_millis(400),
        vec![one_release()],
    ));
    let client = slow_client(
        &transport,
        Duration::from_millis(100),
        Duration::from_secs(10),
    );
    let out = client
        .search(&json!({"title": "Example"}), None)
        .await
        .unwrap();
    assert_eq!(out.items.len(), 1);
}

#[tokio::test]
async fn prowlarr_search_queries_share_one_budget_and_report_a_timeout() {
    // Each query fits the budget alone, but the two together do not.
    let transport = Arc::new(SlowProwlarrTransport::new(
        Duration::from_millis(600),
        vec![json!([]), one_release()],
    ));
    let client = slow_client(&transport, Duration::from_secs(5), Duration::from_secs(1));
    let item = json!({"title": "Example", "imdbId": "tt1234567"});
    let err = client.search(&item, None).await.unwrap_err();
    assert_eq!(
        err,
        IntegrationError::upstream(
            "Prowlarr took too long to search. Try again, or check for slow indexers in Prowlarr."
        )
    );
    assert_eq!(transport.search_calls(), 2);
    assert_eq!(transport.dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn prowlarr_connection_failures_keep_their_message() {
    let unreachable = IntegrationError::upstream("Could not reach Prowlarr or its indexer.");

    // A search that fails outright is not reported as a timeout.
    let mut responses = prowlarr_setup_responses();
    responses.push(Err(unreachable.clone()));
    let client = ProwlarrClient::with_transport(
        "http://localhost:9696",
        "topsecret",
        &[],
        &[],
        Some(FakeProwlarrTransport::new(responses)),
    )
    .unwrap();
    let err = client.search(&json!({"title": "Example"}), None).await;
    assert_eq!(err.unwrap_err(), unreachable);

    // Status and indexer requests keep the ordinary limit, even before a search.
    let mut stalled = SlowProwlarrTransport::new(Duration::ZERO, Vec::new());
    stalled.stall_setup = true;
    let stalled = Arc::new(stalled);
    let client = slow_client(
        &stalled,
        Duration::from_millis(100),
        Duration::from_secs(10),
    );
    assert_eq!(client.test_connection().await.unwrap_err(), unreachable);
    let err = client.search(&json!({"title": "Example"}), None).await;
    assert_eq!(err.unwrap_err(), unreachable);
    assert_eq!(stalled.search_calls(), 0);
}

#[tokio::test]
async fn prowlarr_dropping_a_search_drops_its_request() {
    let transport = Arc::new(SlowProwlarrTransport::new(
        Duration::from_secs(30),
        vec![one_release()],
    ));
    let client = slow_client(&transport, Duration::from_secs(5), Duration::from_secs(20));
    let item = json!({"title": "Example"});
    let search = client.search(&item, None);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), search)
            .await
            .is_err()
    );
    assert_eq!(transport.search_calls(), 1);
    assert_eq!(transport.dropped.load(Ordering::SeqCst), 1);
}

// =========================================================================
// TMDB, YTS, ReleaseBroker & Catalog Filter tests
// =========================================================================

struct FakeJsonTransport {
    handler:
        Box<dyn Fn(&str, &HashMap<String, String>) -> Result<Value, JsonHttpError> + Send + Sync>,
}

impl JsonTransport for FakeJsonTransport {
    fn get_json<'a>(
        &'a self,
        url: &'a str,
        headers: HashMap<String, String>,
    ) -> JsonTransportFuture<'a> {
        let res = (self.handler)(url, &headers);
        Box::pin(async move { res })
    }
}

#[tokio::test]
async fn tmdb_artwork_validation_and_movies() {
    let transport = Arc::new(FakeJsonTransport {
        handler: Box::new(|url, headers| {
            assert_eq!(
                headers.get("Authorization").map(String::as_str),
                Some("Bearer v4-token")
            );
            if url.contains("/configuration") {
                Ok(json!({
                    "images": {
                        "secure_base_url": "https://image.tmdb.org/t/p/",
                        "poster_sizes": ["w342", "w500", "original"],
                        "backdrop_sizes": ["w500", "original"]
                    }
                }))
            } else if url.contains("/genre/movie/list") {
                Ok(json!({"genres": [{"id": 18, "name": "Drama"}]}))
            } else {
                Ok(json!({
                    "total_pages": 3,
                    "results": [{
                        "id": 42,
                        "title": "Test Film",
                        "release_date": "2024-05-01",
                        "vote_average": 8.2,
                        "genre_ids": [18],
                        "poster_path": "/poster.jpg",
                        "backdrop_path": "/bg.jpg",
                        "overview": "Great movie."
                    }]
                }))
            }
        }),
    });
    let tmdb = TMDBClient::with_transport("v4-token", transport);
    let (items, has_more) = tmdb.movies("", 1, "popular", None).await.unwrap();
    assert!(has_more);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "Test Film");
    assert_eq!(items[0]["year"], "2024");
    assert_eq!(items[0]["genres"], json!(["Drama"]));
    assert_eq!(
        items[0]["poster"],
        "https://image.tmdb.org/t/p/w500/poster.jpg"
    );
    assert_eq!(
        items[0]["posterThumb"],
        "https://image.tmdb.org/t/p/w342/poster.jpg"
    );
}

#[tokio::test]
async fn yts_catalog_and_releases() {
    assert_eq!(
        plain_html("<p>Tom &amp; Jerry&#39;s <b>Show</b></p>"),
        "Tom & Jerry's Show"
    );
    let h = "a".repeat(40);
    let h_c = h.clone();
    let transport = Arc::new(FakeJsonTransport {
        handler: Box::new(move |url, _| {
            if url.contains("movie_details.json") {
                Ok(json!({
                    "status": "ok",
                    "data": {
                        "movie": {
                            "id": 99,
                            "title": "Sample Movie",
                            "year": 2023,
                            "imdb_code": "tt1234567",
                            "language": "en",
                            "torrents": [{
                                "hash": h_c,
                                "quality": "1080p",
                                "type": "web",
                                "video_codec": "x264",
                                "size_bytes": 1_500_000_000u64,
                                "seeds": 50,
                                "peers": 60,
                                "date_uploaded": "2023-01-01"
                            }]
                        }
                    }
                }))
            } else {
                Ok(json!({
                    "status": "ok",
                    "data": {"movie_count": 25, "movies": [{"id": 99, "title": "Sample Movie"}]}
                }))
            }
        }),
    });
    let yts = YTSClient::with_transport(Some("https://yts.test/api/v2".into()), transport);
    let (movies, has_more) = yts.movies("", 1, "popular").await.unwrap();
    assert!(has_more);
    assert_eq!(movies[0]["id"], "99");

    let tv_res = yts.search(&json!({"kind": "tv", "id": "1"})).await.unwrap();
    assert!(tv_res.items.is_empty());
    assert!(!tv_res.warnings.is_empty());

    let movie_res = yts
        .search(&json!({"kind": "movie", "source": "yts", "id": "99"}))
        .await
        .unwrap();
    assert_eq!(movie_res.items.len(), 1);
    let resolved = YTSClient::resolve(&movie_res.items[0]).unwrap();
    assert!(resolved.magnet_uri.unwrap().contains(&h));
}

#[tokio::test]
async fn release_broker_expires_on_settings_change_and_checks_binding() {
    let tmp = TempDir::new().unwrap();
    let settings = Arc::new(
        IntegrationSettings::with_hooks(tmp.path(), Arc::new(|_, _| false), Arc::new(|_| None))
            .unwrap(),
    );
    let broker = ReleaseBroker::with_providers(
        Arc::clone(&settings),
        Arc::new(|_, _, _| {
            Box::pin(async {
                Ok(crate::prowlarr::ReleaseSearchOutput {
                    items: vec![InternalRelease {
                        public: PublicRelease {
                            title: "Movie 1080p".into(),
                            indexer: "YTS".into(),
                            size_bytes: Some(1024),
                            seeds: Some(10),
                            leechers: None,
                            peers: Some(12),
                            published_at: None,
                            quality: Some("1080p".into()),
                            source: None,
                            codec: None,
                            hdr: None,
                            language: None,
                            files: None,
                            indexer_flags: Vec::new(),
                        },
                        source_url: format!("magnet:?xt=urn:btih:{}", "a".repeat(40)),
                        indexer_id: 0,
                        expected_hashes: HashMap::new(),
                        magnet_only: true,
                    }],
                    warnings: Vec::new(),
                })
            })
        }),
        Arc::new(|_, rel| Box::pin(async move { YTSClient::resolve(&rel) })),
    );

    let binding = (
        "yts".into(),
        "movie".into(),
        "1".into(),
        String::new(),
        String::new(),
    );
    let found = broker
        .search(
            json!({"id": "1", "title": "Movie"}),
            None,
            binding.clone(),
            false,
        )
        .await
        .unwrap();
    assert_eq!(found.items.len(), 1);
    let rid = found.items[0].release_id.clone();

    // Wrong binding must be rejected with 409.
    let wrong_binding = (
        "yts".into(),
        "movie".into(),
        "2".into(),
        String::new(),
        String::new(),
    );
    let wrong_res = broker
        .submit(&rid, wrong_binding, |_| async {
            Ok(AddTorrentAck {
                torrent_id: "a".repeat(40),
                duplicate: false,
            })
        })
        .await;
    assert!(matches!(
        wrong_res,
        Err(ApiFailure::Integration(IntegrationError {
            status: 409,
            ..
        }))
    ));

    // Changing settings invalidates generation.
    let mut change = serde_json::Map::new();
    change.insert("releaseProvider".into(), json!("yts"));
    settings.save(&change).await.unwrap();
    let stale_res = broker
        .submit(&rid, binding, |_| async {
            Ok(AddTorrentAck {
                torrent_id: "a".repeat(40),
                duplicate: false,
            })
        })
        .await;
    assert!(matches!(
        stale_res,
        Err(ApiFailure::Integration(IntegrationError {
            status: 409,
            ..
        }))
    ));
}

#[test]
fn catalog_filters_validate_and_match() {
    let mut args = HashMap::new();
    args.insert("genre".into(), vec!["sci-fi".into()]);
    args.insert("yearFrom".into(), vec!["2020".into()]);
    args.insert("yearTo".into(), vec!["2022".into()]);
    args.insert("minRating".into(), vec!["7".into()]);
    let filters = parse_catalog_filters(&args).unwrap();

    let item = json!({"genres": ["Science Fiction"], "year": "2020", "rating": 7.0});
    assert!(matches_filters(&item, &filters));
    assert!(!matches_filters(
        &json!({"genres": [], "year": "2020", "rating": 8.0}),
        &filters
    ));
    assert!(!matches_filters(
        &json!({"genres": ["Science Fiction"], "year": "2019", "rating": 8.0}),
        &filters
    ));
    assert!(!matches_filters(
        &json!({"genres": ["Science Fiction"], "year": "2020", "rating": 6.9}),
        &filters
    ));

    let mut bad = HashMap::new();
    bad.insert("yearFrom".into(), vec!["2024".into()]);
    bad.insert("yearTo".into(), vec!["2020".into()]);
    assert!(parse_catalog_filters(&bad).is_err());
}

// =========================================================================
// Media library discovery tests
// =========================================================================

#[test]
fn discovers_jellyfin_and_plex_libraries_read_only() {
    let tmp = TempDir::new().unwrap();
    let movies_dir = tmp.path().join("Movies");
    let tv_dir = tmp.path().join("TV");
    std::fs::create_dir_all(&movies_dir).unwrap();
    std::fs::create_dir_all(&tv_dir).unwrap();

    // Jellyfin fixture
    let jf_root = tmp.path().join("jf");
    let jf_movies = jf_root.join("root").join("default").join("Films");
    std::fs::create_dir_all(&jf_movies).unwrap();
    std::fs::write(
        jf_movies.join("options.xml"),
        format!(
            "<LibraryOptions><CollectionType>movies</CollectionType>\
             <PathInfos><MediaPathInfo><Path>{}</Path></MediaPathInfo></PathInfos></LibraryOptions>",
            movies_dir.display()
        ),
    )
    .unwrap();

    // Plex fixture
    let plex_root = tmp.path().join("plex");
    let db_dir = plex_root.join("Plug-in Support").join("Databases");
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("com.plexapp.plugins.library.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE library_sections (id INTEGER PRIMARY KEY, name TEXT, section_type INTEGER);\
             CREATE TABLE section_locations (id INTEGER PRIMARY KEY, library_section_id INTEGER, root_path TEXT);",
        )
        .unwrap();
        conn.execute("INSERT INTO library_sections VALUES (1, 'Shows', 2)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO section_locations VALUES (1, 1, ?1)",
            [tv_dir.to_string_lossy().as_ref()],
        )
        .unwrap();
    }

    let found = discover_libraries_in(&[jf_root], &[plex_root]);
    assert!(found.servers.contains(&"Jellyfin".to_string()));
    assert!(found.servers.contains(&"Plex".to_string()));
    assert_eq!(found.items.len(), 2);
    assert!(
        found
            .items
            .iter()
            .any(|i| i.source == "Jellyfin" && i.kind == "moviesFolder")
    );
    assert!(
        found
            .items
            .iter()
            .any(|i| i.source == "Plex" && i.kind == "tvFolder")
    );
}

// =========================================================================
// HTTP server, auth, loopback, exclusive bind, inbox & static tests
// =========================================================================

#[test]
fn pairing_validation_and_loopback_peer_checks() {
    assert!(validate_pairing_code("AbC123").is_ok());
    assert!(validate_pairing_code("0").is_ok());
    for bad in ["", " ", "a-b", "a_b", "bad code", "é"] {
        assert!(validate_pairing_code(bad).is_err());
    }
    assert!(is_loopback_peer(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(is_loopback_peer(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(is_loopback_peer(IpAddr::V6(
        "::ffff:127.0.0.1".parse().unwrap()
    )));
    assert!(!is_loopback_peer(IpAddr::V4(Ipv4Addr::new(
        192, 168, 1, 10
    ))));
    assert!(!is_loopback_peer(IpAddr::V6(
        "::ffff:192.168.1.10".parse().unwrap()
    )));
}

#[tokio::test]
async fn exclusive_listener_rejects_second_server_on_same_port() {
    let first = bind_exclusive_listener("127.0.0.1", 0).unwrap();
    let port = first.local_addr().unwrap().port();
    assert!(bind_exclusive_listener("127.0.0.1", port).is_err());
    drop(first);
}

#[test]
fn runtime_paths_prefer_cli_then_environment_and_deduplicate_env_files() {
    use crate::paths::resolve_paths;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("portable");
    let get = |key: &str| match key {
        "COUCH_ROOT" => Some(root.clone()),
        "COUCH_DATA_DIR" => Some(root.join("storage")),
        "COUCH_DIST_DIR" => Some(root.join("web")),
        "COUCH_ENV_FILE" => Some(root.join("custom.env")),
        _ => None,
    };
    let paths = resolve_paths(None, tmp.path(), get, None, None);
    assert_eq!(paths.root, root);
    assert_eq!(paths.data_dir, root.join("storage"));
    assert_eq!(paths.dist_dir, Some(root.join("web")));
    assert_eq!(paths.env_files, [root.join("custom.env")]);

    let cli = resolve_paths(
        None,
        tmp.path(),
        get,
        Some(root.clone()),
        Some(root.join("ui")),
    );
    assert_eq!(cli.data_dir, root);
    assert_eq!(cli.dist_dir, Some(root.join("ui")));

    let explicit = |key: &str| (key == "COUCH_ROOT").then(|| root.clone());
    let paths = resolve_paths(None, tmp.path(), explicit, None, None);
    assert_eq!(paths.data_dir, root.join("data"));
    let paths = resolve_paths(None, tmp.path(), explicit, Some(root.clone()), None);
    assert_eq!(paths.env_files, [root.join(".env")]);
}

#[test]
fn runtime_paths_preserve_legacy_data_and_prefer_executable_repo() {
    use crate::paths::resolve_paths;

    let tmp = TempDir::new().unwrap();
    let cwd = tmp.path().join("cwd");
    let repo = tmp.path().join("repo");
    let exe = repo.join("bin/couch-server");
    let get = |key: &str| match key {
        "LOCALAPPDATA" | "XDG_DATA_HOME" | "HOME" => Some(tmp.path().join("user")),
        _ => None,
    };
    let resolve = || resolve_paths(Some(&exe), &cwd, get, None, None);
    let standalone = resolve();
    #[cfg(windows)]
    let expected = tmp.path().join("user/CouchCue");
    #[cfg(target_os = "macos")]
    let expected = tmp.path().join("user/Library/Application Support/CouchCue");
    #[cfg(not(any(windows, target_os = "macos")))]
    let expected = tmp.path().join("user/couch-cue");
    assert_eq!(standalone.data_dir, expected);
    assert_eq!(
        standalone.env_files,
        [expected.join(".env"), cwd.join(".env")]
    );
    assert_eq!(standalone.dist_dir, None);

    std::fs::create_dir_all(cwd.join("data")).unwrap();
    let legacy = resolve();
    assert_eq!(legacy.data_dir, cwd.join("data"));
    assert_eq!(legacy.env_files, [cwd.join(".env"), cwd.join("data/.env")]);
    std::fs::create_dir_all(repo.join("bin/data")).unwrap();
    let adjacent = resolve();
    assert_eq!(adjacent.root, repo.join("bin"));
    assert_eq!(adjacent.data_dir, repo.join("bin/data"));
    std::fs::write(tmp.path().join("package.json"), "{}").unwrap();
    assert_eq!(resolve().root, tmp.path());
    std::fs::create_dir_all(repo.join("dist")).unwrap();
    std::fs::write(repo.join("dist/index.html"), "portable").unwrap();
    assert_eq!(resolve().root, repo);
    assert_eq!(resolve().data_dir, repo.join("data"));
}

#[tokio::test]
async fn embedded_static_cache_gzip_spa_traversal_and_disk_overrides() {
    use crate::embedded_dist::{EMBEDDED_DIST, get_embedded_asset};
    use crate::server::{AppBackend, serve_static};
    use axum::body::to_bytes;
    use axum::http::HeaderMap;
    use std::io::Read;

    let tmp = TempDir::new().unwrap();
    let mut opts = ServerOptions::for_root(tmp.path().to_owned());
    opts.dist_dir = None;
    opts.pairing_code = Some("Test99".into());
    opts.start_torrent_engine = false;
    let state = AppBackend::initialize(&opts).await.unwrap();
    let get = |path| serve_static(&state, path, &HeaderMap::new(), false);
    for path in [
        "/../secret",
        "/assets/../index.html",
        "/..\\secret",
        "/%2e%2e/secret",
    ] {
        assert_eq!(get(path).status(), 403);
    }
    for path in ["/assets/missing.js", "/inbox", "/settings/folders"] {
        let page = get(path);
        if let Some(index) = get_embedded_asset("index.html") {
            assert_eq!(page.status(), 200);
            assert_eq!(page.headers()["cache-control"], "no-cache");
            assert_eq!(page.headers()["content-type"], "text/html");
            assert_eq!(to_bytes(page.into_body(), usize::MAX).await.unwrap(), index);
        } else {
            assert_eq!(page.status(), 503);
        }
    }

    if let Some(&(name, raw)) = EMBEDDED_DIST.iter().find(|(name, bytes)| {
        name.starts_with("assets/") && name.ends_with(".js") && bytes.len() > 512
    }) {
        let path = format!("/{name}");
        let response = serve_static(&state, &path, &HeaderMap::new(), true);
        let headers = response.headers();
        assert_eq!(headers["content-encoding"], "gzip");
        assert_eq!(
            headers["cache-control"],
            "public, max-age=31536000, immutable"
        );
        assert_eq!(headers["vary"], "Accept-Encoding");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        let mut conditional = HeaderMap::new();
        conditional.insert("if-none-match", headers["etag"].clone());
        let cached = serve_static(&state, &path, &conditional, false);
        assert_eq!(cached.status(), 304);
        assert_eq!(cached.headers()["etag"], headers["etag"]);
        let gz = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(&gz[..])
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, raw);
    }

    for name in ["dist", "override"] {
        let dir = tmp.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("index.html"), name).unwrap();
    }
    let disk = get("/").into_body();
    assert_eq!(to_bytes(disk, 100).await.unwrap(), "dist");
    opts.dist_dir = Some(tmp.path().join("override"));
    let explicit = AppBackend::initialize(&opts).await.unwrap();
    let page = serve_static(&explicit, "/", &HeaderMap::new(), false);
    assert_eq!(to_bytes(page.into_body(), 100).await.unwrap(), "override");
}

#[tokio::test]
async fn server_auth_rate_limit_origin_static_and_options_api() {
    let tmp = TempDir::new().unwrap();
    let dist = tmp.path().join("dist");
    let assets = dist.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let index_html = format!(
        "<!doctype html><html><body>{}</body></html>",
        "hello ".repeat(150)
    );
    std::fs::write(dist.join("index.html"), &index_html).unwrap();
    std::fs::write(assets.join("app.js"), "console.log('ok');").unwrap();

    let opts = ServerOptions {
        root: tmp.path().to_path_buf(),
        dist_dir: None,
        data_dir: Some(tmp.path().join("data")),
        bind_host: "127.0.0.1".into(),
        port: 0,
        pairing_code: Some("Test99".into()),
        phone_host: Some("192.0.2.10".into()),
        phone_host_detector: None,
        start_torrent_engine: false,
        isolated_torrent_engine: true,
        discover_media_libraries: false,
    };
    let srv = RunningServer::start(opts).await.unwrap();
    let base = srv.desktop_origin.clone();
    let client = reqwest::Client::new();

    // Unauthenticated health check succeeds.
    let health: Value = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["online"], true);

    // Cross-origin request is rejected with 403.
    let cross = client
        .get(format!("{base}/api/status"))
        .header("X-Pairing-Code", "Test99")
        .header("Origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status().as_u16(), 403);

    // Static asset serves ETag and honors If-None-Match -> 304.
    let page = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(page.status().as_u16(), 200);
    let etag = page
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(page.text().await.unwrap(), index_html);
    let not_mod = client
        .get(format!("{base}/"))
        .header("If-None-Match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(not_mod.status().as_u16(), 304);

    // Options save & reload.
    let movies = tmp.path().join("movies");
    std::fs::create_dir_all(&movies).unwrap();
    let saved_opts: Value = client
        .post(format!("{base}/api/options"))
        .header("X-Pairing-Code", "Test99")
        .json(&json!({"moviesFolder": movies.to_string_lossy(), "maxDownloads": 5}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved_opts["maxDownloads"], 5);

    std::fs::write(movies.join("Forest (2024).mkv"), b"video").unwrap();
    let library = || {
        client
            .get(format!("{base}/api/library?refresh=1"))
            .header("X-Pairing-Code", "Test99")
    };
    let status: Value = client
        .get(format!("{base}/api/status"))
        .header("X-Pairing-Code", "Test99")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["libraryIndexAvailable"], true);
    let cold: Value = library().send().await.unwrap().json().await.unwrap();
    assert_eq!(cold["scanning"], true);
    let ready = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let data: Value = library().send().await.unwrap().json().await.unwrap();
            if data["ready"] == true {
                break data;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(ready["movieCount"], 1);
    assert_eq!(ready["warnings"], json!([]));
    let lookup = |items: Value| {
        client
            .post(format!("{base}/api/library/match"))
            .header("X-Pairing-Code", "Test99")
            .json(&json!({"items":items}))
    };
    let film = json!({"key":"found","kind":"movie","title":"Forest","year":2024});
    let matches: Value =
        lookup(json!([film, {"key":"other","kind":"movie","title":"Forest","year":1990}]))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(matches["matches"]["found"]["inLibrary"], true);
    assert!(matches["matches"].get("other").is_none());
    assert_eq!(
        lookup(json!([{"invalid":true}]))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        lookup(json!(vec![film; 101]))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );

    // Folder browsing endpoint is removed and returns 404.
    let folder_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", tmp.path().to_string_lossy().as_ref())
        .finish();
    let folder_resp = client
        .get(format!("{base}/api/folders?{folder_query}"))
        .header("X-Pairing-Code", "Test99")
        .send()
        .await
        .unwrap();
    assert_eq!(folder_resp.status().as_u16(), 404);

    // Oversized POST body returns 413.
    let huge = "x".repeat(5000);
    let big_resp = client
        .post(format!("{base}/api/inbox/remove"))
        .header("X-Pairing-Code", "Test99")
        .body(huge)
        .send()
        .await
        .unwrap();
    assert_eq!(big_resp.status().as_u16(), 413);

    // 10 bad pairing attempts trigger 429 rate limit.
    for _ in 0..10 {
        let r = client
            .get(format!("{base}/api/status"))
            .header("X-Pairing-Code", "wrong")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 401);
    }
    let blocked = client
        .get(format!("{base}/api/status"))
        .header("X-Pairing-Code", "Test99")
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status().as_u16(), 429);

    srv.shutdown().await;
}

// =========================================================================
// TorrentEngine (`librqbit`) unit & real loopback transfer integration tests
// =========================================================================

#[tokio::test]
async fn torrent_engine_lock_excludes_second_owner_and_releases_on_close() {
    let tmp = TempDir::new().unwrap();
    let data = tmp.path().join("data");
    let opts = DownloadOptions {
        download_folder: tmp.path().join("downloads").to_string_lossy().into_owned(),
        ..Default::default()
    };
    let eng1 = TorrentEngine::start_with_config(&data, opts.clone(), EngineConfig::isolated())
        .await
        .unwrap();
    let err = TorrentEngine::start_with_config(&data, opts.clone(), EngineConfig::isolated())
        .await
        .err()
        .expect("second engine must fail lock");
    assert!(err.0.contains("Another Couch Cue"));
    eng1.close().await;

    let eng2 = TorrentEngine::start_with_config(&data, opts, EngineConfig::isolated())
        .await
        .unwrap();
    eng2.close().await;
}

#[tokio::test]
async fn torrent_engine_local_transfer_move_pause_restart_keep_and_delete() {
    let tmp = TempDir::new().unwrap();
    let seed_dir = tmp.path().join("seed");
    let movies_dir = tmp.path().join("movies");
    let downloads_dir = tmp.path().join("downloads");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&seed_dir).unwrap();
    std::fs::create_dir_all(&movies_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();

    // Create a synthetic 256 KiB payload and serve it from an isolated local librqbit seed.
    let payload: Vec<u8> = (0u8..=255).cycle().take(256 * 1024).collect();
    let seed_file = seed_dir.join("fixture.bin");
    std::fs::write(&seed_file, &payload).unwrap();

    let seed_session = Session::new_with_opts(
        seed_dir.clone(),
        SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            fastresume: false,
            persistence: None,
            ipv4_only: true,
            listen: Some(ListenerOptions {
                mode: ListenerMode::TcpOnly,
                listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                enable_upnp_port_forwarding: false,
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let (created, seed_handle) = seed_session
        .create_and_serve_torrent(&seed_file, CreateTorrentOptions::default())
        .await
        .unwrap();
    seed_handle.wait_until_initialized().await.unwrap();
    let torrent_bytes = created.as_bytes().unwrap().to_vec();
    let parsed = parse_torrent_bytes(&torrent_bytes).unwrap();
    let expected_v1 = parsed.hashes["v1"].clone();
    let seed_addr = seed_session.listen_addr().unwrap();

    let eng_opts = DownloadOptions {
        download_folder: downloads_dir.to_string_lossy().into_owned(),
        movies_folder: movies_dir.to_string_lossy().into_owned(),
        seeding_mode: "unlimited".to_string(),
        ..Default::default()
    };
    let engine = TorrentEngine::start_with_config(
        &data_dir,
        eng_opts.clone(),
        EngineConfig {
            isolated: true,
            stall_grace: Duration::ZERO,
        },
    )
    .await
    .unwrap();

    // Add torrent pointing directly at the local loopback seed.
    let ack = engine
        .add_with_peers(
            ResolvedTorrentSource {
                magnet_uri: None,
                torrent_bytes: Some(torrent_bytes.clone()),
                expected_hashes: HashMap::from([("v1".into(), expected_v1.clone())]),
                hash: Some(expected_v1.clone()),
                title: Some("Fixture".into()),
                poster: None,
            },
            "movie",
            Some(vec![seed_addr]),
        )
        .await
        .unwrap();
    assert!(!ack.duplicate);
    assert_eq!(ack.torrent_id, expected_v1);

    // Duplicate add returns duplicate=true.
    let dup = engine
        .add(
            ResolvedTorrentSource {
                magnet_uri: None,
                torrent_bytes: Some(torrent_bytes.clone()),
                expected_hashes: HashMap::new(),
                hash: None,
                title: None,
                poster: None,
            },
            "movie",
        )
        .await
        .unwrap();
    assert!(dup.duplicate);

    // Wait for download to finish AND automatically move into `movies_dir`.
    // The engine resolves paths, so the Windows temp directory can change casing.
    let movies_dir = resolve_clean_path(&movies_dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = engine.list_torrents(100, 0).unwrap();
        let row = &list.items[0];
        assert!(
            row.error.is_empty(),
            "unexpected torrent error: {}",
            row.error
        );
        if row.is_finished {
            assert!(!row.stalled && !row.can_rescue);
        }
        if row.is_finished && !row.moving && PathBuf::from(&row.download_location) == movies_dir {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "local transfer or move timed out: {row:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_eq!(
        std::fs::read(movies_dir.join("fixture.bin")).unwrap(),
        payload
    );

    // Conflicting move must fail without overwriting an existing file.
    let conflict_dir = tmp.path().join("conflict");
    std::fs::create_dir_all(&conflict_dir).unwrap();
    std::fs::write(conflict_dir.join("fixture.bin"), b"original").unwrap();
    assert!(
        engine
            .relocate(&expected_v1, &conflict_dir.to_string_lossy())
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(conflict_dir.join("fixture.bin")).unwrap(),
        b"original"
    );

    // Manual pause survives restart.
    engine.pause(&expected_v1).await.unwrap();
    engine.close().await;

    let restarted =
        TorrentEngine::start_with_config(&data_dir, eng_opts.clone(), EngineConfig::isolated())
            .await
            .unwrap();
    let row = &restarted.list_torrents(100, 0).unwrap().items[0];
    assert_eq!(row.pause_reason, "manual");
    assert_eq!(PathBuf::from(&row.download_location), movies_dir);
    assert!(row.total_payload_download >= payload.len() as u64);

    // Remove keeping files -> file stays on disk and kept_torrent_paths remembers location.
    restarted.remove(&expected_v1, false).await.unwrap();
    assert_eq!(restarted.list_torrents(100, 0).unwrap().total, 0);
    assert_eq!(
        std::fs::read(movies_dir.join("fixture.bin")).unwrap(),
        payload
    );

    // Re-add verifies kept files at `movies_dir` without re-downloading.
    let readded = restarted
        .add(
            ResolvedTorrentSource {
                magnet_uri: None,
                torrent_bytes: Some(torrent_bytes.clone()),
                expected_hashes: HashMap::new(),
                hash: None,
                title: None,
                poster: None,
            },
            "movie",
        )
        .await
        .unwrap();
    assert!(!readded.duplicate);

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let row = &restarted.list_torrents(100, 0).unwrap().items[0];
        assert!(row.error.is_empty(), "unexpected error: {}", row.error);
        assert_eq!(PathBuf::from(&row.download_location), movies_dir);
        if row.is_finished {
            assert_eq!(row.total_payload_download, 0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "readded torrent did not verify kept files"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Remove with delete_files=true deletes file and forgets kept path.
    restarted.remove(&expected_v1, true).await.unwrap();
    assert_eq!(restarted.list_torrents(100, 0).unwrap().total, 0);
    assert!(!movies_dir.join("fixture.bin").exists());

    restarted.close().await;
    seed_session.stop().await;
}

#[tokio::test]
async fn torrent_engine_interrupted_move_recovery_and_max_downloads_queue() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let downloads_dir = tmp.path().join("downloads");
    let recovered_dir = tmp.path().join("recovered");
    std::fs::create_dir_all(&downloads_dir).unwrap();
    std::fs::create_dir_all(&recovered_dir).unwrap();

    // Build two tiny valid v1 .torrent payloads.
    let make_torrent = |filename: &str, content: &[u8]| -> Vec<u8> {
        let dir = tmp.path().join(format!("mk-{filename}"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(filename);
        std::fs::write(&file, content).unwrap();
        let piece_hash = {
            use sha1::{Digest, Sha1};
            Sha1::digest(content)
        };
        let mut out = Vec::new();
        out.extend_from_slice(b"d4:infod6:lengthi");
        out.extend_from_slice(content.len().to_string().as_bytes());
        out.extend_from_slice(b"e4:name");
        out.extend_from_slice(filename.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(filename.as_bytes());
        out.extend_from_slice(b"12:piece lengthi16384e6:pieces20:");
        out.extend_from_slice(&piece_hash);
        out.extend_from_slice(b"ee");
        out
    };

    let t1_bytes = make_torrent("one.bin", b"first torrent payload data");
    let t2_bytes = make_torrent("two.bin", b"second torrent payload data");
    let t1_id = parse_torrent_bytes(&t1_bytes).unwrap().hashes["v1"].clone();
    let t2_id = parse_torrent_bytes(&t2_bytes).unwrap().hashes["v1"].clone();

    let opts = DownloadOptions {
        download_folder: downloads_dir.to_string_lossy().into_owned(),
        max_downloads: 1,
        ..Default::default()
    };
    let engine = TorrentEngine::start_with_config(
        &data_dir,
        opts.clone(),
        EngineConfig {
            isolated: true,
            stall_grace: Duration::ZERO,
        },
    )
    .await
    .unwrap();

    engine
        .add(
            ResolvedTorrentSource {
                magnet_uri: None,
                torrent_bytes: Some(t1_bytes.clone()),
                expected_hashes: HashMap::new(),
                hash: None,
                title: None,
                poster: None,
            },
            "movie",
        )
        .await
        .unwrap();
    engine
        .add(
            ResolvedTorrentSource {
                magnet_uri: None,
                torrent_bytes: Some(t2_bytes.clone()),
                expected_hashes: HashMap::new(),
                hash: None,
                title: None,
                poster: None,
            },
            "movie",
        )
        .await
        .unwrap();

    // With max_downloads=1, the second torrent must be Queued.
    let list = engine.list_torrents(100, 0).unwrap();
    assert_eq!(list.total, 2);
    let second = list.items.iter().find(|i| i.torrent_id == t2_id).unwrap();
    assert_eq!(second.state, "Queued");
    assert!(!second.stalled);
    engine.close().await;

    // Simulate an interrupted move leaving files in both staging and recovered_dir for t1.
    let staging_t1 = downloads_dir.join(".couchcue-staging").join(&t1_id);
    std::fs::create_dir_all(&staging_t1).unwrap();
    std::fs::write(staging_t1.join("one.bin"), b"partial").unwrap();
    std::fs::write(recovered_dir.join("one.bin"), b"first torrent payload data").unwrap();
    {
        let conn = Connection::open(data_dir.join("torrents.sqlite3")).unwrap();
        let rec: String = conn
            .query_row("SELECT record FROM torrents WHERE id = ?1", [&t1_id], |r| {
                r.get(0)
            })
            .unwrap();
        let mut val: Value = serde_json::from_str(&rec).unwrap();
        val["moving_to"] = Value::String(recovered_dir.to_string_lossy().into_owned());
        conn.execute(
            "UPDATE torrents SET record = ?1 WHERE id = ?2",
            rusqlite::params![serde_json::to_string(&val).unwrap(), t1_id],
        )
        .unwrap();
    }

    let recovered = TorrentEngine::start_with_config(&data_dir, opts, EngineConfig::isolated())
        .await
        .unwrap();
    let t1_row = recovered
        .list_torrents(100, 0)
        .unwrap()
        .items
        .into_iter()
        .find(|i| i.torrent_id == t1_id)
        .unwrap();
    assert_eq!(t1_row.pause_reason, "storage_error");
    assert!(t1_row.action.is_none());
    assert_eq!(t1_row.recovery_paths.len(), 2);
    // Resume must be blocked until storage is recovered.
    assert!(recovered.resume(&t1_id).await.is_err());

    // Choose "destination" -> rechecks and leaves paused (manual), then resume verifies complete!
    recovered
        .recover_storage(&t1_id, "destination")
        .await
        .unwrap();
    recovered.resume(&t1_id).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let row = recovered
            .list_torrents(100, 0)
            .unwrap()
            .items
            .into_iter()
            .find(|i| i.torrent_id == t1_id)
            .unwrap();
        if row.is_finished {
            assert_eq!(PathBuf::from(&row.download_location), recovered_dir);
            break;
        }
        assert!(Instant::now() < deadline, "recovered files did not verify");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    recovered.close().await;
}

#[test]
fn parses_hybrid_v1_v2_torrent_and_extracts_both_hashes() {
    // Minimal synthetic hybrid torrent dict with both `pieces` (v1) and `meta version: 2` (v2).
    let info = b"d6:lengthi4e12:meta versioni2e4:name4:a.tx12:piece lengthi16384e6:pieces20:01234567890123456789e";
    // Fix length of "a.tx" -> 4:a.tx is valid.
    let mut torrent = Vec::new();
    torrent.extend_from_slice(b"d8:announce21:http://127.0.0.1:1/a/4:info");
    torrent.extend_from_slice(info);
    torrent.push(b'e');

    let parsed = parse_torrent_bytes(&torrent).unwrap();
    assert_eq!(parsed.hashes.get("v1").map(String::len), Some(40));
    assert_eq!(parsed.hashes.get("v2").map(String::len), Some(64));
    assert_eq!(parsed.name, "a.tx");
    assert_eq!(parsed.relative_files, vec![PathBuf::from("a.tx")]);
    assert_eq!(parsed.trackers, vec!["http://127.0.0.1:1/a/"]);
}

// =========================================================================
// Regression tests
// =========================================================================

#[tokio::test]
async fn cancelled_inflight_requests_do_not_block_retries_or_waiters() {
    struct FirstCallHangs(AtomicUsize);
    impl JsonTransport for FirstCallHangs {
        fn get_json<'a>(
            &'a self,
            _url: &'a str,
            _headers: HashMap<String, String>,
        ) -> JsonTransportFuture<'a> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    std::future::pending::<()>().await;
                }
                Ok(json!({"status": "ok", "data": {"movies": []}}))
            })
        }
    }

    // 1. Sequential retry after canceled YTS catalog lookup succeeds immediately.
    let transport = Arc::new(FirstCallHangs(AtomicUsize::new(0)));
    let yts = Arc::new(YTSClient::with_transport(
        Some("http://localhost".into()),
        transport.clone(),
    ));
    let first = tokio::time::timeout(
        Duration::from_millis(30),
        yts.movies("cancel-test", 1, "popular"),
    )
    .await;
    assert!(first.is_err());

    let second = tokio::time::timeout(
        Duration::from_millis(500),
        yts.movies("cancel-test", 1, "popular"),
    )
    .await
    .expect("retry after canceled YTS lookup must not hang")
    .expect("retry should succeed");
    assert!(second.0.is_empty());
    assert_eq!(transport.0.load(Ordering::SeqCst), 2);

    // 2. Concurrent waiter recovers and promotes to leader when original leader is canceled.
    let transport2 = Arc::new(FirstCallHangs(AtomicUsize::new(0)));
    let yts2 = Arc::new(YTSClient::with_transport(
        Some("http://localhost".into()),
        transport2.clone(),
    ));
    let yts2_leader = Arc::clone(&yts2);
    let leader_task = tokio::spawn(async move {
        let _ = tokio::time::timeout(
            Duration::from_millis(40),
            yts2_leader.movies("concurrent-cancel", 1, "popular"),
        )
        .await;
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    let waiter = tokio::time::timeout(
        Duration::from_millis(500),
        yts2.movies("concurrent-cancel", 1, "popular"),
    )
    .await
    .expect("concurrent waiter must not hang when leader cancels")
    .expect("concurrent waiter should take over and succeed");
    let _ = leader_task.await;
    assert!(waiter.0.is_empty());
    assert_eq!(transport2.0.load(Ordering::SeqCst), 2);

    // 3. Canceled ReleaseBroker::search does not poison pending_searches.
    let tmp = TempDir::new().unwrap();
    let settings = Arc::new(
        IntegrationSettings::with_hooks(tmp.path(), Arc::new(|_, _| false), Arc::new(|_| None))
            .unwrap(),
    );
    let search_calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&search_calls);
    let broker = ReleaseBroker::with_providers(
        settings,
        Arc::new(move |_cfg, _item, _season| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    std::future::pending::<()>().await;
                }
                Ok(crate::prowlarr::ReleaseSearchOutput {
                    items: Vec::new(),
                    warnings: Vec::new(),
                })
            })
        }),
        Arc::new(|_, _| Box::pin(async { Err(IntegrationError::upstream("unused")) })),
    );

    let binding = (
        "movie".to_string(),
        "tmdb".to_string(),
        "123".to_string(),
        String::new(),
        String::new(),
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(30),
            broker.search(json!({"id": "123"}), None, binding.clone(), false),
        )
        .await
        .is_err()
    );
    let retry = tokio::time::timeout(
        Duration::from_millis(500),
        broker.search(json!({"id": "123"}), None, binding, false),
    )
    .await
    .expect("release search retry after cancel must not hang")
    .expect("release search retry should succeed");
    assert!(retry.items.is_empty());
    assert_eq!(search_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn sqlite_write_failures_propagate_and_rollback_in_memory_state() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let downloads_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&downloads_dir).unwrap();

    let opts = DownloadOptions {
        download_folder: downloads_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let engine =
        TorrentEngine::start_with_config(&data_dir, opts.clone(), EngineConfig::isolated())
            .await
            .unwrap();

    let torrent_bytes =
        b"d4:infod6:lengthi4e4:name7:one.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let make_src = || ResolvedTorrentSource {
        magnet_uri: None,
        torrent_bytes: Some(torrent_bytes.to_vec()),
        expected_hashes: HashMap::new(),
        hash: None,
        title: None,
        poster: None,
    };

    let db_path = data_dir.join("torrents.sqlite3");
    let db = Connection::open(&db_path).unwrap();

    // Reject INSERT -> add() must return Err and leave zero rows in memory.
    db.execute_batch(
        "CREATE TRIGGER fail_insert BEFORE INSERT ON torrents \
         BEGIN SELECT RAISE(ABORT, 'insert failed'); END;",
    )
    .unwrap();
    assert!(engine.add(make_src(), "movie").await.is_err());
    assert_eq!(engine.list_torrents(100, 0).unwrap().total, 0);
    db.execute_batch("DROP TRIGGER fail_insert;").unwrap();

    // Add normally now.
    let ack = engine.add(make_src(), "movie").await.unwrap();
    assert_eq!(engine.list_torrents(100, 0).unwrap().total, 1);

    // Reject UPDATE -> pause() and update_settings() checkpoint must return Err & roll back.
    db.execute_batch(
        "CREATE TRIGGER fail_update BEFORE UPDATE ON torrents \
         BEGIN SELECT RAISE(ABORT, 'update failed'); END;",
    )
    .unwrap();
    assert!(engine.pause(&ack.torrent_id).await.is_err());
    let row = engine.list_torrents(100, 0).unwrap().items.remove(0);
    assert!(
        row.pause_reason.is_empty(),
        "failed pause must roll back pause_reason"
    );
    assert!(engine.update_settings(opts).await.is_err());
    db.execute_batch("DROP TRIGGER fail_update;").unwrap();

    // Reject DELETE -> remove(..., false) must return Err and keep row tracked.
    db.execute_batch(
        "CREATE TRIGGER fail_delete BEFORE DELETE ON torrents \
         BEGIN SELECT RAISE(ABORT, 'delete failed'); END;",
    )
    .unwrap();
    assert!(engine.remove(&ack.torrent_id, false).await.is_err());
    assert_eq!(engine.list_torrents(100, 0).unwrap().total, 1);
    db.execute_batch("DROP TRIGGER fail_delete;").unwrap();

    // Cleanup succeeds once DB is writable again.
    engine.remove(&ack.torrent_id, true).await.unwrap();
    assert_eq!(engine.list_torrents(100, 0).unwrap().total, 0);
    engine.close().await;
}

#[tokio::test]
async fn torrent_parser_and_delete_align_with_librqbit_name_and_path_fields() {
    // Both single-file (`name` vs `name.utf-8`) and multi-file (`path` vs `path.utf-8`) must
    // prefer the standard keys that librqbit writes on disk.
    let single_bytes = b"d4:infod6:lengthi4e4:name7:raw.bin10:name.utf-87:alt.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let parsed_single = parse_torrent_bytes(single_bytes).unwrap();
    assert_eq!(parsed_single.name, "raw.bin");
    assert_eq!(parsed_single.relative_files, vec![PathBuf::from("raw.bin")]);

    let multi_bytes = b"d4:infod5:filesld6:lengthi4e4:pathl8:real.mkve10:path.utf-8l7:alt.mkveee4:name8:raw_root10:name.utf-88:alt_root12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let parsed_multi = parse_torrent_bytes(multi_bytes).unwrap();
    assert_eq!(parsed_multi.name, "raw_root");
    assert_eq!(
        parsed_multi.relative_files,
        vec![PathBuf::from("raw_root").join("real.mkv")]
    );

    // End-to-end with librqbit: file created under `raw.bin` must actually be deleted.
    let tmp = TempDir::new().unwrap();
    let downloads_dir = tmp.path().join("downloads");
    let opts = DownloadOptions {
        download_folder: downloads_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let engine = TorrentEngine::start_with_config(tmp.path(), opts, EngineConfig::isolated())
        .await
        .unwrap();
    let ack = engine
        .add(
            ResolvedTorrentSource {
                magnet_uri: None,
                torrent_bytes: Some(single_bytes.to_vec()),
                expected_hashes: HashMap::new(),
                hash: None,
                title: None,
                poster: None,
            },
            "movie",
        )
        .await
        .unwrap();

    let staging_dir = downloads_dir
        .join(".couchcue-staging")
        .join(&ack.torrent_id);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !staging_dir.join("raw.bin").exists() {
        assert!(Instant::now() < deadline, "librqbit did not create raw.bin");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    engine.remove(&ack.torrent_id, true).await.unwrap();
    assert!(
        !staging_dir.join("raw.bin").exists(),
        "raw.bin must be deleted on remove(delete_files=true)"
    );
    engine.close().await;
}

#[tokio::test]
async fn migrates_legacy_python_resume_blob_for_magnet_downloads_without_peers() {
    use sha1::{Digest as Sha1Digest, Sha1};

    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let media_dir = tmp.path().join("movies");
    let downloads_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::create_dir_all(&downloads_dir).unwrap();

    // Create a completed local file on disk and construct its real v1 info dict.
    let payload = b"already completed local movie bytes from python libtorrent!";
    std::fs::write(media_dir.join("migrated.bin"), payload).unwrap();
    let piece_hash = <Sha1 as Sha1Digest>::digest(payload);

    let mut info_dict = Vec::new();
    info_dict.extend_from_slice(
        format!(
            "d6:lengthi{}e4:name12:migrated.bin12:piece lengthi16384e6:pieces20:",
            payload.len()
        )
        .as_bytes(),
    );
    info_dict.extend_from_slice(&piece_hash);
    info_dict.push(b'e');

    let info_hash_hex = hex::encode(<Sha1 as Sha1Digest>::digest(&info_dict));

    // Build a libtorrent fastresume dict (as written by write_resume_data_buf with save_info_dict).
    let mut resume_blob = Vec::new();
    resume_blob.extend_from_slice(b"d11:file-format22:libtorrent resume file4:info");
    resume_blob.extend_from_slice(&info_dict);
    resume_blob.extend_from_slice(
        b"8:trackersll27:http://127.0.0.1:1/announceee8:url-listl22:http://127.0.0.1:1/ws/ee",
    );

    let extracted = extract_torrent_from_libtorrent_resume(&resume_blob).unwrap();
    let extracted_meta = parse_torrent_bytes(&extracted).unwrap();
    assert_eq!(
        extracted_meta.hashes.get("v1").map(String::as_str),
        Some(info_hash_hex.as_str())
    );
    assert_eq!(extracted_meta.trackers, vec!["http://127.0.0.1:1/announce"]);
    assert_eq!(extracted_meta.web_seeds, vec!["http://127.0.0.1:1/ws/"]);

    // Seed a legacy Python torrents.sqlite3 WITHOUT a `source` column (only `resume`).
    let db_path = data_dir.join("torrents.sqlite3");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE torrents (id TEXT PRIMARY KEY, record TEXT NOT NULL, resume BLOB);\
             CREATE TABLE kept_torrent_paths (hash TEXT PRIMARY KEY, path TEXT NOT NULL);",
        )
        .unwrap();
        let record = json!({
            "magnet": format!("magnet:?xt=urn:btih:{info_hash_hex}&dn=migrated.bin"),
            "hashes": { "v1": info_hash_hex },
            "kind": "movie",
            "destination": media_dir.to_string_lossy(),
            "path": media_dir.to_string_lossy(),
            "name": "migrated.bin",
            "pause_reason": "",
            "error": "",
            "moving_to": "",
            "deletion_pending": false,
            "deletion_failed": false,
            "downloaded": payload.len(),
            "uploaded": 0,
            "ratio_override": false,
            "storage_error": "",
            "recovery_paths": [],
            "recovery_recheck": false
        });
        conn.execute(
            "INSERT INTO torrents(id, record, resume) VALUES (?1, ?2, ?3)",
            rusqlite::params![info_hash_hex, record.to_string(), resume_blob],
        )
        .unwrap();
    }

    // Start the isolated Rust engine (no DHT, no peers) and verify it restores & verifies locally!
    let opts = DownloadOptions {
        download_folder: downloads_dir.to_string_lossy().into_owned(),
        movies_folder: media_dir.to_string_lossy().into_owned(),
        seeding_mode: "unlimited".to_string(),
        ..Default::default()
    };
    let engine = TorrentEngine::start_with_config(&data_dir, opts, EngineConfig::isolated())
        .await
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let row = engine
            .list_torrents(100, 0)
            .unwrap()
            .items
            .into_iter()
            .find(|i| i.torrent_id == info_hash_hex)
            .unwrap();
        if row.is_finished {
            assert_eq!(row.total_wanted, payload.len() as u64);
            assert_eq!(row.total_done, payload.len() as u64);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "migrated magnet torrent did not verify locally from legacy resume metadata (state={})",
            row.state
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Confirm `source` was persisted into SQLite for future restarts.
    {
        let conn = Connection::open(&db_path).unwrap();
        let saved_source: Option<Vec<u8>> = conn
            .query_row(
                "SELECT source FROM torrents WHERE id = ?1",
                [&info_hash_hex],
                |r| r.get(0),
            )
            .unwrap();
        assert!(saved_source.is_some());
    }

    engine.close().await;
}

#[test]
fn transfer_counters_accumulate_accurately_across_pause_and_resume() {
    let mut total = 0u64;
    let mut last = 0u64;

    // Steady live transfer.
    accumulate_counter_delta(&mut total, &mut last, Some(500));
    accumulate_counter_delta(&mut total, &mut last, Some(1_000));
    assert_eq!((total, last), (1_000, 1_000));

    // Observed pause resets baseline without losing accumulated total.
    accumulate_counter_delta(&mut total, &mut last, None);
    assert_eq!((total, last), (1_000, 0));

    // Resumed live transfer starts from 0 in librqbit and must count immediately.
    accumulate_counter_delta(&mut total, &mut last, Some(200));
    accumulate_counter_delta(&mut total, &mut last, Some(450));
    assert_eq!((total, last), (1_450, 450));

    // Unobserved pause+resume between ticks (live counter dropped below previous high-water mark).
    accumulate_counter_delta(&mut total, &mut last, Some(120));
    assert_eq!((total, last), (1_570, 120));
    accumulate_counter_delta(&mut total, &mut last, Some(300));
    assert_eq!((total, last), (1_750, 300));
}

#[tokio::test]
async fn loopback_bind_without_override_does_not_advertise_lan_phone_link() {
    let tmp = TempDir::new().unwrap();
    let opts = ServerOptions {
        root: tmp.path().to_path_buf(),
        data_dir: Some(tmp.path().join("data")),
        dist_dir: None,
        bind_host: "127.0.0.1".into(),
        port: 0,
        pairing_code: Some("Local123".into()),
        phone_host: None,
        phone_host_detector: None,
        start_torrent_engine: false,
        isolated_torrent_engine: true,
        discover_media_libraries: false,
    };
    let server = RunningServer::start(opts).await.unwrap();
    assert_eq!(server.phone_link, None);
    assert!(server.phone_error.is_some());
    assert!(server.desktop_origin.starts_with("http://127.0.0.1:"));
    server.shutdown().await;
}

#[tokio::test]
async fn release_broker_attaches_poster_and_engine_persists_it_across_restarts() {
    let tmp = TempDir::new().unwrap();
    let settings = Arc::new(IntegrationSettings::new(tmp.path()).unwrap());
    let broker = ReleaseBroker::with_providers(
        Arc::clone(&settings),
        Arc::new(|_, _, _| {
            Box::pin(async {
                Ok(crate::prowlarr::ReleaseSearchOutput {
                    items: vec![InternalRelease {
                        public: PublicRelease {
                            title: "Dune.Part.Two.2024.2160p.WEB-DL".into(),
                            indexer: "YTS".into(),
                            size_bytes: Some(1024),
                            seeds: Some(10),
                            leechers: None,
                            peers: Some(12),
                            published_at: None,
                            quality: Some("2160p".into()),
                            source: Some("WEB-DL".into()),
                            codec: None,
                            hdr: None,
                            language: None,
                            files: None,
                            indexer_flags: Vec::new(),
                        },
                        source_url: format!("magnet:?xt=urn:btih:{}", "a".repeat(40)),
                        indexer_id: 0,
                        expected_hashes: HashMap::new(),
                        magnet_only: true,
                    }],
                    warnings: Vec::new(),
                })
            })
        }),
        Arc::new(|_, rel| Box::pin(async move { YTSClient::resolve(&rel) })),
    );

    let binding = (
        "tmdb".to_string(),
        "movie".to_string(),
        "693134".to_string(),
        String::new(),
        String::new(),
    );
    let found = broker
        .search(
            json!({
                "title": "Dune: Part Two",
                "poster": "https://image.tmdb.org/t/p/w500/dune.jpg",
                "posterThumb": "https://image.tmdb.org/t/p/w342/dune.jpg",
            }),
            None,
            binding.clone(),
            false,
        )
        .await
        .unwrap();
    let release_id = found.items[0].release_id.clone();

    let captured_poster = Arc::new(std::sync::Mutex::new(None));
    let cap_clone = Arc::clone(&captured_poster);
    let ack = broker
        .submit(&release_id, binding, move |torrent| async move {
            *cap_clone.lock().unwrap() = torrent.poster;
            Ok(crate::releases::AddTorrentAck {
                torrent_id: "a".repeat(40),
                duplicate: false,
            })
        })
        .await
        .unwrap();
    assert_eq!(ack.torrent_id, "a".repeat(40));
    assert_eq!(
        captured_poster.lock().unwrap().as_deref(),
        Some("https://image.tmdb.org/t/p/w342/dune.jpg")
    );

    // Falls back to valid poster when posterThumb is empty/invalid, and rejects non-http(s) URLs.
    assert_eq!(
        crate::releases::extract_poster_url(&json!({
            "posterThumb": "",
            "poster": "https://image.tmdb.org/t/p/w500/fallback.jpg"
        })),
        Some("https://image.tmdb.org/t/p/w500/fallback.jpg".to_string())
    );
    assert_eq!(
        crate::releases::extract_poster_url(&json!({
            "posterThumb": "javascript:alert(1)",
            "poster": "file:///etc/passwd"
        })),
        None
    );

    // Persist poster across TorrentEngine restarts and backfill on duplicate add.
    let data_dir = tmp.path().join("engine");
    let downloads_dir = tmp.path().join("downloads");
    let opts = DownloadOptions {
        download_folder: downloads_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let torrent_bytes =
        b"d4:infod6:lengthi4e4:name7:one.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let engine =
        TorrentEngine::start_with_config(&data_dir, opts.clone(), EngineConfig::isolated())
            .await
            .unwrap();
    engine
        .add(
            ResolvedTorrentSource {
                torrent_bytes: Some(torrent_bytes.to_vec()),
                ..Default::default()
            },
            "movie",
        )
        .await
        .unwrap();
    assert_eq!(engine.list_torrents(10, 0).unwrap().items[0].poster, "");

    // Duplicate add backfills missing poster.
    let dup = engine
        .add(
            ResolvedTorrentSource {
                torrent_bytes: Some(torrent_bytes.to_vec()),
                poster: Some("https://image.tmdb.org/t/p/w342/dune.jpg".into()),
                ..Default::default()
            },
            "movie",
        )
        .await
        .unwrap();
    assert!(dup.duplicate);
    assert_eq!(
        engine.list_torrents(10, 0).unwrap().items[0].poster,
        "https://image.tmdb.org/t/p/w342/dune.jpg"
    );
    engine.close().await;

    let restarted = TorrentEngine::start_with_config(&data_dir, opts, EngineConfig::isolated())
        .await
        .unwrap();
    assert_eq!(
        restarted.list_torrents(10, 0).unwrap().items[0].poster,
        "https://image.tmdb.org/t/p/w342/dune.jpg"
    );
    restarted.close().await;
}

#[tokio::test]
async fn download_poster_endpoint_proxies_stored_poster_and_validates_id() {
    use axum::{Router, routing::get};

    // Tiny valid 1x1 PNG.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60,
        0x00, 0x02, 0x00, 0x00, 0x05, 0x00, 0x01, 0xE2, 0x26, 0x05, 0x9B, 0x00, 0x00, 0x00, 0x00,
        0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let img_addr = listener.local_addr().unwrap();
    let img_app = Router::new().route(
        "/poster.png",
        get(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "image/png")],
                TINY_PNG.to_vec(),
            )
        }),
    );
    let img_task = tokio::spawn(async move {
        let _ = axum::serve(listener, img_app).await;
    });

    let tmp = TempDir::new().unwrap();
    let opts = ServerOptions {
        root: tmp.path().to_path_buf(),
        data_dir: Some(tmp.path().join("data")),
        dist_dir: None,
        bind_host: "127.0.0.1".into(),
        port: 0,
        pairing_code: Some("Poster123".into()),
        phone_host: None,
        phone_host_detector: None,
        start_torrent_engine: true,
        isolated_torrent_engine: true,
        discover_media_libraries: false,
    };
    let server = RunningServer::start(opts).await.unwrap();
    let torrent_bytes =
        b"d4:infod6:lengthi4e4:name7:one.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let ack = server
        .backend
        .engine
        .as_ref()
        .unwrap()
        .add(
            ResolvedTorrentSource {
                torrent_bytes: Some(torrent_bytes.to_vec()),
                poster: Some(format!("http://{img_addr}/poster.png")),
                ..Default::default()
            },
            "movie",
        )
        .await
        .unwrap();

    let client = reqwest::Client::new();
    // Invalid torrentId -> 400.
    let bad = client
        .get(format!(
            "{}/api/downloads/poster?torrentId=not-hex",
            server.desktop_origin
        ))
        .header("X-Pairing-Code", "Poster123")
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    // Unknown torrentId -> 404.
    let missing = client
        .get(format!(
            "{}/api/downloads/poster?torrentId={}",
            server.desktop_origin,
            "f".repeat(40)
        ))
        .header("X-Pairing-Code", "Poster123")
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    // Valid torrentId -> 200 image/png with exact bytes.
    let ok = client
        .get(format!(
            "{}/api/downloads/poster?torrentId={}",
            server.desktop_origin, ack.torrent_id
        ))
        .header("X-Pairing-Code", "Poster123")
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(
        ok.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        ok.headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(ok.bytes().await.unwrap().as_ref(), TINY_PNG);

    server.shutdown().await;
    img_task.abort();
}
