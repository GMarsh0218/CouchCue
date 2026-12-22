//! Bounded server-owned release choices; upstream links never cross the API.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use parking_lot::Mutex;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::errors::{ApiFailure, IntegrationError};
use crate::integration_settings::{IntegrationConfig, IntegrationSettings};
use crate::prowlarr::{
    InternalRelease, ProwlarrClient, PublicRelease, ReleaseSearchOutput, ResolvedTorrentSource,
};
use crate::torrent_engine::DownloadCatalogRef;
use crate::yts::YTSClient;

const MAX_CHOICES: usize = 1000;
const MAX_SEARCHES: usize = 100;
const MAX_PENDING_SEARCHES: usize = 16;
const CHOICE_TTL: Duration = Duration::from_secs(600);
const SEARCH_TTL: Duration = Duration::from_secs(120);

pub type BindingKey = (String, String, String, String, String);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicReleaseItem {
    pub release_id: String,
    #[serde(flatten)]
    pub release: PublicRelease,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseSearchResponse {
    pub items: Vec<PublicReleaseItem>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddTorrentAck {
    pub torrent_id: String,
    pub duplicate: bool,
}

pub type SearchProviderFn = Arc<
    dyn Fn(
            IntegrationConfig,
            Value,
            Option<Value>,
        )
            -> Pin<Box<dyn Future<Output = Result<ReleaseSearchOutput, IntegrationError>> + Send>>
        + Send
        + Sync,
>;

pub type ResolveProviderFn = Arc<
    dyn Fn(
            IntegrationConfig,
            InternalRelease,
        )
            -> Pin<Box<dyn Future<Output = Result<ResolvedTorrentSource, IntegrationError>> + Send>>
        + Send
        + Sync,
>;

// Provider labels are public. Never use a tracker link as a display title.
pub(crate) fn display_title(title: &str) -> &str {
    let lower = title.to_ascii_lowercase();
    if ["://", "magnet:", "passkey=", "apikey="]
        .iter()
        .any(|part| lower.contains(part))
    {
        ""
    } else {
        title
    }
}

pub(crate) fn extract_poster_url(item: &Value) -> Option<String> {
    ["posterThumb", "poster"].into_iter().find_map(|key| {
        let url = item.get(key).and_then(Value::as_str)?.trim();
        (!url.is_empty()
            && url.len() <= 2048
            && (url.starts_with("https://") || url.starts_with("http://")))
        .then(|| url.to_string())
    })
}

#[derive(Clone)]
struct StoredChoice {
    title: String,
    season_number: Option<i64>,
    release: InternalRelease,
    binding: BindingKey,
    generation: String,
    config: IntegrationConfig,
    poster: Option<String>,
    expires: Instant,
}

struct BrokerState {
    choices: HashMap<String, StoredChoice>,
    choice_order: Vec<String>,
    searches: HashMap<(String, BindingKey), (Instant, ReleaseSearchResponse)>,
    search_order: Vec<(String, BindingKey)>,
    pending_searches: HashMap<
        (String, BindingKey),
        (
            u64,
            broadcast::Sender<Result<ReleaseSearchResponse, IntegrationError>>,
        ),
    >,
    pending_adds: HashMap<String, (u64, broadcast::Sender<Result<AddTorrentAck, ApiFailure>>)>,
}

pub struct ReleaseBroker {
    settings: Arc<IntegrationSettings>,
    state: Mutex<BrokerState>,
    search_fn: SearchProviderFn,
    resolve_fn: ResolveProviderFn,
}

impl ReleaseBroker {
    pub fn new(settings: Arc<IntegrationSettings>) -> Self {
        let search_fn: SearchProviderFn = Arc::new(|config, item, season| {
            Box::pin(async move {
                if config.effective_release_provider == "yts" {
                    YTSClient::new().search(&item).await
                } else {
                    let client = ProwlarrClient::new(
                        &config.prowlarr_url,
                        &config.prowlarr_api_key,
                        &config.prowlarr_indexer_ids,
                        &config.prowlarr_redirect_hosts,
                    )?;
                    client.search(&item, season.as_ref()).await
                }
            })
        });
        let resolve_fn: ResolveProviderFn = Arc::new(|config, release| {
            Box::pin(async move {
                if config.effective_release_provider == "yts" || release.magnet_only {
                    YTSClient::resolve(&release)
                } else {
                    let client = ProwlarrClient::new(
                        &config.prowlarr_url,
                        &config.prowlarr_api_key,
                        &config.prowlarr_indexer_ids,
                        &config.prowlarr_redirect_hosts,
                    )?;
                    client.resolve(&release).await
                }
            })
        });
        Self::with_providers(settings, search_fn, resolve_fn)
    }

    pub fn with_providers(
        settings: Arc<IntegrationSettings>,
        search_fn: SearchProviderFn,
        resolve_fn: ResolveProviderFn,
    ) -> Self {
        Self {
            settings,
            state: Mutex::new(BrokerState {
                choices: HashMap::new(),
                choice_order: Vec::new(),
                searches: HashMap::new(),
                search_order: Vec::new(),
                pending_searches: HashMap::new(),
                pending_adds: HashMap::new(),
            }),
            search_fn,
            resolve_fn,
        }
    }

    fn prune(st: &mut BrokerState) {
        let now = Instant::now();
        let expired_choices: Vec<String> = st
            .choices
            .iter()
            .filter(|(_, c)| c.expires <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for id in expired_choices {
            st.choices.remove(&id);
            st.pending_adds.remove(&id);
        }
        st.choice_order.retain(|id| st.choices.contains_key(id));

        let expired_searches: Vec<(String, BindingKey)> = st
            .searches
            .iter()
            .filter(|(_, (exp, _))| *exp <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired_searches {
            st.searches.remove(&k);
        }
        st.search_order.retain(|k| st.searches.contains_key(k));
    }

    pub async fn search(
        &self,
        item: Value,
        season: Option<Value>,
        binding: BindingKey,
        refresh: bool,
    ) -> Result<ReleaseSearchResponse, IntegrationError> {
        let config = self.settings.config().await;
        let key = (config.generation.clone(), binding.clone());

        let (token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut st = self.state.lock();
                Self::prune(&mut st);
                if !refresh {
                    if let Some((_, cached)) = st.searches.get(&key) {
                        if cached
                            .items
                            .iter()
                            .all(|row| st.choices.contains_key(&row.release_id))
                        {
                            return Ok(cached.clone());
                        }
                    }
                }
                if let Some((_, tx)) = st.pending_searches.get(&key) {
                    rx_opt = Some(tx.subscribe());
                    None
                } else {
                    if st.pending_searches.len() >= MAX_PENDING_SEARCHES {
                        return Err(IntegrationError::new(
                            "Too many searches. Try again shortly.",
                            "rate_limited",
                            429,
                        ));
                    }
                    let token = crate::next_inflight_token();
                    let (tx, _) = broadcast::channel(4);
                    st.pending_searches.insert(key.clone(), (token, tx.clone()));
                    Some((token, tx))
                }
            };

            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(res) => return res,
                    Err(broadcast::error::RecvError::Closed) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        return Err(IntegrationError::upstream(
                            "Could not search releases. Please try again.",
                        ));
                    }
                }
            }
            if let Some(pair) = leader {
                break pair;
            }
        };

        let guard_key = key.clone();
        let guard = crate::ScopeGuard::new(|| {
            let mut st = self.state.lock();
            if st
                .pending_searches
                .get(&guard_key)
                .is_some_and(|(id, _)| *id == token)
            {
                st.pending_searches.remove(&guard_key);
            }
        });

        let res = async {
            let poster = extract_poster_url(&item);
            let title = display_title(item["title"].as_str().unwrap_or_default()).to_owned();
            let season_number = season.as_ref().and_then(|s| s["number"].as_i64());
            let found = (self.search_fn)(config.clone(), item, season).await?;
            let _gen_guard = self.settings.lock_generation(&config.generation).await?;
            let mut st = self.state.lock();
            Self::prune(&mut st);
            let mut public_items = Vec::new();
            for mut release in found.items.into_iter().take(200) {
                if display_title(&release.public.title).is_empty() {
                    release.public.title.clear();
                }
                while st.choices.len() >= MAX_CHOICES {
                    if let Some(evicted) = st.choice_order.first().cloned() {
                        st.choice_order.remove(0);
                        st.choices.remove(&evicted);
                        st.pending_adds.remove(&evicted);
                    } else {
                        break;
                    }
                }
                let release_id = generate_release_id();
                public_items.push(PublicReleaseItem {
                    release_id: release_id.clone(),
                    release: release.public.clone(),
                });
                st.choices.insert(
                    release_id.clone(),
                    StoredChoice {
                        title: title.clone(),
                        season_number,
                        release,
                        binding: binding.clone(),
                        generation: config.generation.clone(),
                        config: config.clone(),
                        poster: poster.clone(),
                        expires: Instant::now() + CHOICE_TTL,
                    },
                );
                st.choice_order.push(release_id);
            }
            let response = ReleaseSearchResponse {
                items: public_items,
                warnings: found.warnings,
            };
            if st.searches.len() >= MAX_SEARCHES && !st.searches.contains_key(&key) {
                if let Some(oldest) = st.search_order.first().cloned() {
                    st.search_order.remove(0);
                    st.searches.remove(&oldest);
                }
            }
            st.search_order.retain(|k| k != &key);
            st.search_order.push(key.clone());
            st.searches
                .insert(key.clone(), (Instant::now() + SEARCH_TTL, response.clone()));
            Ok(response)
        }
        .await;

        {
            let mut st = self.state.lock();
            if st
                .pending_searches
                .get(&key)
                .is_some_and(|(id, _)| *id == token)
            {
                st.pending_searches.remove(&key);
            }
        }
        guard.disarm();
        let _ = tx.send(res.clone());
        res
    }

    pub(crate) fn rescue_items(
        &self,
        found: &ReleaseSearchResponse,
        catalog: &DownloadCatalogRef,
    ) -> Vec<Value> {
        let st = self.state.lock();
        found
            .items
            .iter()
            .map(|item| {
                let tried = !item.release.title.is_empty()
                    && catalog
                        .tried_release_titles
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(&item.release.title))
                    || st.choices.get(&item.release_id).is_some_and(|choice| {
                        let matches =
                            |h: &String| catalog.tried_hashes.contains(&h.to_ascii_lowercase());
                        choice.release.expected_hashes.values().any(matches)
                            || crate::magnets::parse_magnet_identities(
                                &choice.release.source_url,
                                16384,
                            )
                            .is_ok_and(|m| m.to_map().values().any(matches))
                    });
                let mut value = serde_json::to_value(item).unwrap();
                value["alreadyTried"] = Value::Bool(tried);
                value
            })
            .collect()
    }

    pub(crate) fn catalog(
        &self,
        id: &str,
        binding: &BindingKey,
    ) -> Result<DownloadCatalogRef, ApiFailure> {
        if id.is_empty() || id.len() > 100 {
            return Err(ApiFailure::BadRequest(
                "Choose a release from the current search.".into(),
            ));
        }
        let mut st = self.state.lock();
        Self::prune(&mut st);
        let choice = st
            .choices
            .get(id)
            .filter(|c| &c.binding == binding)
            .ok_or_else(|| {
                ApiFailure::Integration(IntegrationError::new(
                    "This release expired. Find releases again.",
                    "expired_release",
                    409,
                ))
            })?;
        Ok(DownloadCatalogRef {
            source: binding.0.clone(),
            kind: binding.1.clone(),
            id: binding.2.clone(),
            season_id: binding.3.clone(),
            receipt_id: binding.4.clone(),
            title: choice.title.clone(),
            season_number: choice.season_number,
            release_title: choice.release.public.title.clone(),
            ..Default::default()
        })
    }

    // A rescue must run its own callback even when the same release is being
    // submitted elsewhere. Each original has distinct history and file choices.
    pub(crate) async fn submit_rescue<F, Fut>(
        &self,
        release_id: &str,
        binding: BindingKey,
        add_fn: F,
    ) -> Result<AddTorrentAck, ApiFailure>
    where
        F: FnOnce(ResolvedTorrentSource) -> Fut,
        Fut: Future<Output = Result<AddTorrentAck, ApiFailure>>,
    {
        let choice = {
            let mut st = self.state.lock();
            Self::prune(&mut st);
            st.choices
                .get(release_id)
                .filter(|c| c.binding == binding)
                .cloned()
                .ok_or_else(|| {
                    ApiFailure::Integration(IntegrationError::new(
                        "This release expired. Find releases again.",
                        "expired_release",
                        409,
                    ))
                })?
        };
        self.resolve_and_add(choice, add_fn).await
    }

    async fn resolve_and_add<F, Fut>(
        &self,
        choice: StoredChoice,
        add_fn: F,
    ) -> Result<AddTorrentAck, ApiFailure>
    where
        F: FnOnce(ResolvedTorrentSource) -> Fut,
        Fut: Future<Output = Result<AddTorrentAck, ApiFailure>>,
    {
        if choice.generation != self.settings.config().await.generation {
            return Err(ApiFailure::Integration(IntegrationError::new(
                "Settings changed. Find releases again.",
                "expired_release",
                409,
            )));
        }
        let mut torrent = (self.resolve_fn)(choice.config.clone(), choice.release.clone())
            .await
            .map_err(ApiFailure::Integration)?;
        if torrent.poster.is_none() {
            torrent.poster = choice.poster.clone();
        }
        let _gen_guard = self
            .settings
            .lock_generation(&choice.generation)
            .await
            .map_err(ApiFailure::Integration)?;
        add_fn(torrent).await
    }

    pub async fn submit<F, Fut>(
        &self,
        release_id: &str,
        binding: BindingKey,
        add_fn: F,
    ) -> Result<AddTorrentAck, ApiFailure>
    where
        F: FnOnce(ResolvedTorrentSource) -> Fut,
        Fut: Future<Output = Result<AddTorrentAck, ApiFailure>>,
    {
        if release_id.is_empty() || release_id.len() > 100 {
            return Err(ApiFailure::BadRequest(
                "Choose a release from the current search.".to_string(),
            ));
        }
        let generation = self.settings.config().await.generation;

        let (choice, token, tx) = loop {
            let mut rx_opt = None;
            let leader = {
                let mut st = self.state.lock();
                Self::prune(&mut st);
                let Some(choice) = st.choices.get(release_id).cloned() else {
                    return Err(ApiFailure::Integration(IntegrationError::new(
                        "This release expired. Find releases again.",
                        "expired_release",
                        409,
                    )));
                };
                if choice.binding != binding {
                    return Err(ApiFailure::Integration(IntegrationError::new(
                        "This release expired. Find releases again.",
                        "expired_release",
                        409,
                    )));
                }
                if choice.generation != generation {
                    return Err(ApiFailure::Integration(IntegrationError::new(
                        "Settings changed. Find releases again.",
                        "expired_release",
                        409,
                    )));
                }
                if let Some((_, tx)) = st.pending_adds.get(release_id) {
                    rx_opt = Some(tx.subscribe());
                    None
                } else {
                    let token = crate::next_inflight_token();
                    let (tx, _) = broadcast::channel(4);
                    st.pending_adds
                        .insert(release_id.to_string(), (token, tx.clone()));
                    Some((choice, token, tx))
                }
            };

            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(res) => {
                        let mut ack = res?;
                        ack.duplicate = true;
                        return Ok(ack);
                    }
                    Err(broadcast::error::RecvError::Closed) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        return Err(ApiFailure::Integration(IntegrationError::upstream(
                            "Could not add release. Please try again.",
                        )));
                    }
                }
            }
            if let Some(triple) = leader {
                break triple;
            }
        };

        let guard = crate::ScopeGuard::new(|| {
            let mut st = self.state.lock();
            if st
                .pending_adds
                .get(release_id)
                .is_some_and(|(id, _)| *id == token)
            {
                st.pending_adds.remove(release_id);
            }
        });

        let res = self.resolve_and_add(choice, add_fn).await;

        {
            let mut st = self.state.lock();
            if st
                .pending_adds
                .get(release_id)
                .is_some_and(|(id, _)| *id == token)
            {
                st.pending_adds.remove(release_id);
            }
        }
        guard.disarm();
        let _ = tx.send(res.clone());
        res
    }
}

fn generate_release_id() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}
