//! Pure-Rust BitTorrent engine powered by `librqbit` with SQLite durability.
//!
//! Implements Couch Cue's download queue (`maxDownloads`), global rate limits,
//! persistent share-ratio policy (`ratio` / `unlimited` / `stop`), completion folder moves,
//! interrupted-move & interrupted-delete recovery, hybrid v1+v2 deduplication, and
//! private-tracker safeguards.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerMode,
    ListenerOptions, ManagedTorrent, Session, SessionOptions, SessionPersistenceConfig,
    TorrentStats, TorrentStatsState,
};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::errors::TorrentError;
use crate::magnets::parse_magnet_identities;
use crate::media_libraries::{normcase_path, resolve_clean_path, user_home_dir};
use crate::prowlarr::ResolvedTorrentSource;
use crate::releases::AddTorrentAck;
use crate::torrent_parse::{
    ParsedTorrentMeta, extract_torrent_from_libtorrent_resume, parse_torrent_bytes,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadOptions {
    #[serde(default)]
    pub tv_folder: String,
    #[serde(default)]
    pub movies_folder: String,
    #[serde(default = "default_download_folder")]
    pub download_folder: String,
    #[serde(default)]
    pub download_limit_ki_b: i64,
    #[serde(default)]
    pub upload_limit_ki_b: i64,
    #[serde(default = "default_max_downloads")]
    pub max_downloads: i64,
    #[serde(default = "default_seeding_mode")]
    pub seeding_mode: String,
    #[serde(default = "default_seed_ratio")]
    pub seed_ratio: f64,
}

fn default_download_folder() -> String {
    user_home_dir()
        .join("Downloads")
        .join("CouchCue")
        .to_string_lossy()
        .into_owned()
}

fn default_max_downloads() -> i64 {
    3
}

fn default_seeding_mode() -> String {
    "ratio".to_string()
}

fn default_seed_ratio() -> f64 {
    1.0
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            tv_folder: String::new(),
            movies_folder: String::new(),
            download_folder: default_download_folder(),
            download_limit_ki_b: 0,
            upload_limit_ki_b: 0,
            max_downloads: 3,
            seeding_mode: "ratio".to_string(),
            seed_ratio: 1.0,
        }
    }
}

// librqbit's bitfields are keyed only by v1 hash. Bind our snapshot to the
// actual payload too, before librqbit can create or resize any files.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct ResumeSnapshot {
    hash: String,
    path: String,
    files: Vec<(u64, Duration)>,
    pieces: String,
}

// A malformed or obsolete cache must never make a registry row unreadable.
fn read_snapshot<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ResumeSnapshot>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn payload_stamp(path: &str, meta: &ParsedTorrentMeta) -> Option<Vec<(u64, Duration)>> {
    meta.relative_files
        .iter()
        .map(|rel| {
            let file = std::fs::metadata(Path::new(path).join(rel)).ok()?;
            let modified = file
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            file.is_file().then_some((file.len(), modified))
        })
        .collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DownloadCatalogRef {
    pub source: String,
    pub kind: String,
    pub id: String,
    pub season_id: String,
    pub season_number: Option<i64>,
    pub receipt_id: String,
    pub title: String,
    pub release_title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tried_hashes: Vec<String>,
    pub tried_release_titles: Vec<String>,
}

impl DownloadCatalogRef {
    fn valid(&self) -> bool {
        let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        numeric(&self.id)
            && match (self.source.as_str(), self.kind.as_str()) {
                ("tmdb" | "yts", "movie") => self.season_id.is_empty(),
                ("tvmaze", "tv") => {
                    numeric(&self.season_id) && self.season_number.is_some_and(|n| n >= 0)
                }
                _ => false,
            }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TorrentRow {
    #[serde(default)]
    catalog_ref: Option<DownloadCatalogRef>,
    #[serde(
        default,
        deserialize_with = "read_snapshot",
        skip_serializing_if = "Option::is_none"
    )]
    fastresume: Option<ResumeSnapshot>,
    #[serde(default)]
    magnet: Option<String>,
    #[serde(default)]
    hashes: HashMap<String, String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    destination: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    pause_reason: String,
    #[serde(default)]
    ratio_override: bool,
    #[serde(default)]
    downloaded: u64,
    #[serde(default)]
    uploaded: u64,
    #[serde(default)]
    moving_to: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    storage_error: String,
    #[serde(default)]
    recovery_paths: Vec<String>,
    #[serde(default)]
    recovery_recheck: bool,
    #[serde(default)]
    metadata_error: String,
    #[serde(default)]
    deletion_pending: bool,
    #[serde(default)]
    deletion_failed: bool,
    #[serde(default)]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    poster: String,
    #[serde(default)]
    total_wanted: u64,
}

impl TorrentRow {
    fn rescuable(&self, finished: bool, down_rate: u64) -> bool {
        !finished
            && down_rate == 0
            && self.pause_reason.is_empty()
            && !self.deletion_pending
            && self.moving_to.is_empty()
            && self.storage_error.is_empty()
            && self
                .catalog_ref
                .as_ref()
                .is_some_and(DownloadCatalogRef::valid)
    }

    fn active(&self) -> bool {
        self.pause_reason.is_empty()
            && self.error.is_empty()
            && self.storage_error.is_empty()
            && !self.deletion_pending
            && self.moving_to.is_empty()
    }

    fn seeding_pause(&self, settings: &DownloadOptions) -> Option<&'static str> {
        if self.ratio_override {
            return None;
        }
        let ratio = self.uploaded as f64 / self.downloaded.max(self.total_wanted).max(1) as f64;
        match settings.seeding_mode.as_str() {
            "stop" => Some("seeding_stopped"),
            "ratio" if ratio >= settings.seed_ratio => Some("ratio"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TorrentItemView {
    pub stalled: bool,
    pub stalled_seconds: u64,
    pub can_rescue: bool,
    pub catalog_ref: Option<DownloadCatalogRef>,
    pub torrent_id: String,
    pub name: String,
    pub action: Option<String>,
    pub state: String,
    pub progress: f64,
    pub download_payload_rate: u64,
    pub upload_payload_rate: u64,
    pub eta: Option<u64>,
    pub total_wanted: u64,
    pub total_done: u64,
    pub num_peers: u32,
    pub num_seeds: u32,
    pub is_finished: bool,
    pub deletion_pending: bool,
    pub moving: bool,
    pub moving_to: String,
    pub download_location: String,
    pub move_completed: bool,
    pub move_completed_path: String,
    pub pause_reason: String,
    pub error: String,
    pub recovery_paths: Vec<String>,
    pub recovery_metadata_fetching: bool,
    pub recovery_metadata_error: String,
    pub ratio: f64,
    pub total_payload_download: u64,
    pub total_payload_upload: u64,
    pub kind: String,
    pub poster: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TorrentListResponse {
    pub items: Vec<TorrentItemView>,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionMessage {
    pub message: String,
}

struct LiveHandleEntry {
    rqbit_id: usize,
    handle: Arc<ManagedTorrent>,
    last_down: u64,
    last_up: u64,
    /// True when paused solely by Couch Cue's `maxDownloads` queue limit.
    queued: bool,
}

impl LiveHandleEntry {
    fn sync_counters(&mut self, row: Option<&mut TorrentRow>) -> TorrentStats {
        let stats = self.handle.stats();
        let is_live = matches!(stats.state, TorrentStatsState::Live) && stats.live.is_some();
        let live_down = stats.live.as_ref().map(|l| l.snapshot.fetched_bytes);
        let live_up = is_live.then_some(stats.uploaded_bytes);
        if let Some(row) = row {
            accumulate_counter_delta(&mut row.downloaded, &mut self.last_down, live_down);
            accumulate_counter_delta(&mut row.uploaded, &mut self.last_up, live_up);
            if stats.total_bytes > 0 {
                row.total_wanted = stats.total_bytes;
            }
            if stats.finished && row.recovery_recheck {
                row.recovery_recheck = false;
            }
            if let TorrentStatsState::Error = stats.state {
                if row.error.is_empty() {
                    row.error = generic_engine_error();
                }
            }
        } else if !is_live {
            self.last_down = 0;
            self.last_up = 0;
        }
        stats
    }
}

#[derive(Default)]
struct StallState {
    since: Option<Instant>,
    bytes: u64,
}

impl StallState {
    fn sample(&mut self, active: bool, bytes: u64, rate: u64, grace: Duration) -> (bool, u64) {
        let now = Instant::now();
        let changed = bytes != self.bytes;
        self.bytes = bytes;
        if !active || rate > 0 {
            self.since = None;
            return (false, 0);
        }
        if changed {
            self.since = Some(now);
            return (false, 0);
        }
        let elapsed = now.duration_since(*self.since.get_or_insert(now));
        if elapsed >= grace {
            (true, elapsed.as_secs())
        } else {
            (false, 0)
        }
    }
}

struct EngineState {
    stalls: HashMap<String, StallState>,
    stall_grace: Duration,
    settings: DownloadOptions,
    rows: HashMap<String, TorrentRow>,
    order: Vec<String>,
    sources: HashMap<String, Bytes>,
    pending_sources: HashSet<String>,
    parsed_meta: HashMap<String, ParsedTorrentMeta>,
    handles: HashMap<String, LiveHandleEntry>,
    resolving: HashMap<String, CancellationToken>,
    recovery_fetches: HashMap<String, CancellationToken>,
    moving_tasks: HashSet<String>,
}

/// Optional configuration for tests (isolated loopback mode with no DHT/LSD/UPnP).
#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub isolated: bool,
    pub stall_grace: Duration,
}

#[cfg(test)]
impl EngineConfig {
    pub(crate) fn isolated() -> Self {
        Self {
            isolated: true,
            ..Self::default()
        }
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            isolated: false,
            stall_grace: Duration::from_secs(120),
        }
    }
}

pub struct TorrentEngine {
    data_dir: PathBuf,
    db: Arc<AsyncMutex<Connection>>,
    ready: AtomicBool,
    closing: AtomicBool,
    error: Mutex<String>,
    lock_file: Mutex<Option<File>>,
    session: Arc<Session>,
    session_dir: tempfile::TempDir,
    state: Arc<Mutex<EngineState>>,
    op_lock: Arc<AsyncMutex<()>>,
    cancel: CancellationToken,
    policy_notify: tokio::sync::Notify,
    bg_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Runs once on the blocking thread before the next move's disk checks.
    #[cfg(test)]
    move_check_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn rate_limit_bps(kib: i64) -> Option<NonZeroU32> {
    if kib <= 0 {
        return None;
    }
    let bps = (kib as u64).saturating_mul(1024).min(u32::MAX as u64) as u32;
    NonZeroU32::new(bps)
}

fn limits_from_options(opts: &DownloadOptions) -> LimitsConfig {
    LimitsConfig {
        download_bps: rate_limit_bps(opts.download_limit_ki_b),
        upload_bps: rate_limit_bps(opts.upload_limit_ki_b),
    }
}

fn safe_error_msg(err: &TorrentError) -> String {
    err.0.clone()
}

fn generic_engine_error() -> String {
    "Torrent engine operation failed. Check folder access and available disk space.".to_string()
}

impl TorrentEngine {
    pub async fn start(
        data_dir: &Path,
        settings: DownloadOptions,
    ) -> Result<Arc<Self>, TorrentError> {
        Self::start_with_config(data_dir, settings, EngineConfig::default()).await
    }

    pub async fn start_with_config(
        data_dir: &Path,
        settings: DownloadOptions,
        config: EngineConfig,
    ) -> Result<Arc<Self>, TorrentError> {
        std::fs::create_dir_all(data_dir)
            .map_err(|_| TorrentError::new("Could not create Couch Cue torrent data directory."))?;
        let data_dir = resolve_clean_path(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());

        // Acquire exclusive advisory lock on `torrents.lock` (matching torrent_engine.py).
        let lock_path = data_dir.join("torrents.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|_| {
                TorrentError::new("Another Couch Cue process owns this torrent data directory.")
            })?;
        lock_file.try_lock().map_err(|_| {
            TorrentError::new("Another Couch Cue process owns this torrent data directory.")
        })?;

        // Ensure default Downloads/CouchCue folder exists if configured to default.
        let default_folder = user_home_dir().join("Downloads").join("CouchCue");
        if !settings.download_folder.is_empty()
            && normcase_path(&settings.download_folder)
                == normcase_path(&default_folder.to_string_lossy())
        {
            let _ = std::fs::create_dir_all(&default_folder);
        }

        let db_path = data_dir.join("torrents.sqlite3");
        let (db, loaded_rows) = tokio::task::spawn_blocking(move || init_torrents_db(&db_path))
            .await
            .map_err(|_| TorrentError::new(generic_engine_error()))??;

        let staging_default = if settings.download_folder.is_empty() {
            data_dir.join("downloads")
        } else {
            PathBuf::from(&settings.download_folder)
        };
        let _ = std::fs::create_dir_all(&staging_default);

        let cancel = CancellationToken::new();
        let mut session_opts = if config.isolated {
            SessionOptions {
                dht: None,
                disable_trackers: false,
                listen: Some(ListenerOptions {
                    mode: ListenerMode::TcpOnly,
                    listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                    enable_upnp_port_forwarding: false,
                    ..Default::default()
                }),
                cancellation_token: Some(cancel.child_token()),
                ratelimits: limits_from_options(&settings),
                disable_local_service_discovery: true,
                ipv4_only: true,
                client_name_and_version: Some("CouchCue 1.0".to_string()),
                ..Default::default()
            }
        } else {
            SessionOptions {
                dht: Some(DhtSessionConfig {
                    persistence: None,
                    ..Default::default()
                }),
                disable_trackers: false,
                listen: Some(ListenerOptions {
                    mode: ListenerMode::TcpAndUtp,
                    listen_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
                    enable_upnp_port_forwarding: true,
                    ..Default::default()
                }),
                cancellation_token: Some(cancel.child_token()),
                ratelimits: limits_from_options(&settings),
                disable_local_service_discovery: false,
                client_name_and_version: Some("CouchCue 1.0".to_string()),
                ..Default::default()
            }
        };

        // 9.1 couples BitVFactory to session persistence and auto-adds every
        // session.json entry. Never open an old registry, even after a crash.
        let session_dir = tempfile::Builder::new()
            .prefix("rqbit-")
            .tempdir_in(&data_dir)
            .map_err(|_| TorrentError::new(generic_engine_error()))?;
        session_opts.fastresume = true;
        session_opts.persistence = Some(SessionPersistenceConfig::Json {
            folder: Some(session_dir.path().to_owned()),
        });
        let session = Session::new_with_opts(staging_default, session_opts)
            .await
            .map_err(|_| TorrentError::new(generic_engine_error()))?;

        let engine = Arc::new(Self {
            data_dir,
            db: Arc::new(AsyncMutex::new(db)),
            ready: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            error: Mutex::new(String::new()),
            lock_file: Mutex::new(Some(lock_file)),
            session,
            session_dir,
            state: Arc::new(Mutex::new(EngineState {
                stalls: HashMap::new(),
                stall_grace: config.stall_grace,
                settings,
                rows: HashMap::new(),
                order: Vec::new(),
                sources: HashMap::new(),
                pending_sources: HashSet::new(),
                parsed_meta: HashMap::new(),
                handles: HashMap::new(),
                resolving: HashMap::new(),
                recovery_fetches: HashMap::new(),
                moving_tasks: HashSet::new(),
            })),
            op_lock: Arc::new(AsyncMutex::new(())),
            cancel,
            policy_notify: tokio::sync::Notify::new(),
            bg_handle: Mutex::new(None),
            #[cfg(test)]
            move_check_hook: Mutex::new(None),
        });

        // Serialize attachment with magnet callbacks (JSON IDs use max + 1).
        let startup = engine.op_lock.lock().await;
        // Restore all persisted torrents from SQLite (migrating cached metadata from
        // legacy libtorrent `resume` blobs when `source` is absent).
        for (tid, record_json, resume_opt, source_opt) in loaded_rows {
            let Ok(mut row) = serde_json::from_str::<TorrentRow>(&record_json) else {
                continue;
            };
            if row.deletion_pending {
                row.deletion_pending = false;
                row.deletion_failed = true;
                row.pause_reason = "manual".to_string();
                row.error =
                    "Deletion was interrupted. Files may remain; review them and retry removal."
                        .to_string();
            }
            // Restarting retries everything else, so a past failure such as a missing
            // drive must not outlive it. Restoring sets a new error if it fails again.
            if !row.deletion_failed
                && row.storage_error.is_empty()
                && row.pause_reason != "storage_error"
            {
                row.error.clear();
            }
            let needs_migration = source_opt.is_none();
            let effective_source = source_opt.or_else(|| {
                let bytes = resume_opt
                    .as_deref()
                    .and_then(extract_torrent_from_libtorrent_resume)?;
                let meta = parse_torrent_bytes(&bytes).ok()?;
                if !meta.hashes.values().any(|h| h == &tid) {
                    return None;
                }
                for (k, v) in &meta.hashes {
                    if let Some(prev) = row.hashes.get(k) {
                        if prev != v {
                            return None;
                        }
                    }
                }
                Some(bytes)
            });
            {
                let mut st = engine.state.lock();
                st.order.push(tid.clone());
                st.rows.insert(tid.clone(), row);
                if let Some(bytes) = effective_source {
                    if needs_migration {
                        st.pending_sources.insert(tid.clone());
                    }
                    st.sources.insert(tid.clone(), Bytes::from(bytes));
                }
            }
            if let Err(err) = engine.restore_torrent(&tid, None).await {
                let mut st = engine.state.lock();
                if let Some(r) = st.rows.get_mut(&tid) {
                    r.error = format!("Recovery failed: {}", safe_error_msg(&err));
                }
            }
        }
        // Commit migrations, recovery decisions and consumed snapshots together.
        engine.checkpoint_all().await?;
        let mut active = engine.enforce_policy().await;
        drop(startup);
        engine.ready.store(true, Ordering::Release);

        // Idle engines only need the checkpoint deadline or a policy notification.
        let bg_engine = Arc::clone(&engine);
        let handle = tokio::spawn(async move {
            let mut last_checkpoint = Instant::now();
            let checkpoint = Duration::from_secs(30);
            loop {
                let mut delay = checkpoint.saturating_sub(last_checkpoint.elapsed());
                if active {
                    delay = delay.min(Duration::from_millis(200));
                }
                tokio::select! {
                    _ = bg_engine.cancel.cancelled() => break,
                    _ = bg_engine.policy_notify.notified() => {}
                    _ = tokio::time::sleep(delay) => {}
                }
                // Serialize policy changes and checkpoints with user actions. A stale
                // checkpoint must never reinsert a torrent after removal.
                let _op = bg_engine.op_lock.lock().await;
                if bg_engine.closing.load(Ordering::Acquire) {
                    break;
                }
                active = bg_engine.enforce_policy().await;
                if last_checkpoint.elapsed() >= checkpoint {
                    let _ = bg_engine.checkpoint_all().await;
                    last_checkpoint = Instant::now();
                }
            }
        });
        *engine.bg_handle.lock() = Some(handle);

        Ok(engine)
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire) && !self.closing.load(Ordering::Acquire)
    }

    pub fn error_message(&self) -> String {
        self.error.lock().clone()
    }

    pub fn poster_url(&self, torrent_id: &str) -> Option<String> {
        let st = self.state.lock();
        st.rows
            .get(torrent_id)
            .map(|row| row.poster.trim().to_string())
            .filter(|url| !url.is_empty())
    }

    pub fn listen_port(&self) -> Option<u16> {
        self.session.listen_addr().map(|a| a.port())
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    #[cfg(test)]
    pub(crate) fn session_dir(&self) -> &Path {
        self.session_dir.path()
    }

    #[cfg(test)]
    pub(crate) fn on_next_move_check(&self, hook: impl FnOnce() + Send + 'static) {
        *self.move_check_hook.lock() = Some(Box::new(hook));
    }

    fn ensure_running(&self) -> Result<(), TorrentError> {
        if !self.is_ready() {
            let msg = self.error.lock().clone();
            return Err(TorrentError::new(if msg.is_empty() {
                "Torrent engine is not running.".to_string()
            } else {
                msg
            }));
        }
        Ok(())
    }

    async fn with_db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, TorrentError> {
        // Queue asynchronously before dispatch so contending requests don't occupy
        // blocking threads and a cancelled waiter cannot overtake a pending write.
        let mut db = self.db.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || work(&mut db))
            .await
            .map_err(|_| TorrentError::new(generic_engine_error()))?
            .map_err(|_| TorrentError::new(generic_engine_error()))
    }

    async fn save_row(&self, tid: &str) -> Result<(), TorrentError> {
        let state = self.state.clone();
        let tid = tid.to_owned();
        self.with_db(move |db| {
            let snapshot = {
                let st = state.lock();
                let Some(row) = st.rows.get(&tid) else {
                    return Ok(());
                };
                let source = st.pending_source(&tid);
                (tid, row.clone(), source)
            };
            write_records(db, std::slice::from_ref(&snapshot), false)?;
            if let (tid, _, Some(_)) = snapshot {
                state.lock().pending_sources.remove(&tid);
            }
            Ok(())
        })
        .await
    }

    async fn checkpoint_all(&self) -> Result<(), TorrentError> {
        self.checkpoint_with_pauses(None).await
    }

    async fn checkpoint_with_pauses(
        &self,
        changes: Option<&HashMap<String, &'static str>>,
    ) -> Result<(), TorrentError> {
        // Settings changes must exercise the write even when no pause reason changed.
        let skip_unchanged = changes.is_none();
        let changes = changes.cloned().unwrap_or_default();
        let state = self.state.clone();
        self.with_db(move |db| {
            let snapshot = {
                let mut st = state.lock();
                Self::sync_counters_locked(&mut st);
                let mut rows = Vec::with_capacity(st.order.len());
                for tid in &st.order {
                    if let Some(mut row) = st.rows.get(tid).cloned() {
                        if let Some(reason) = changes.get(tid) {
                            row.pause_reason = reason.to_string();
                        }
                        rows.push((tid.clone(), row, st.pending_source(tid)));
                    }
                }
                rows
            };
            if snapshot.is_empty() {
                return Ok(());
            }
            let tx = db.transaction()?;
            write_records(&tx, &snapshot, skip_unchanged)?;
            tx.commit()?;
            // Failed metadata writes stay pending for the next checkpoint.
            let mut st = state.lock();
            for (tid, _, source) in snapshot {
                if source.is_some() {
                    st.pending_sources.remove(&tid);
                }
            }
            Ok(())
        })
        .await
    }

    fn snapshot(&self, id: usize, path: &str, meta: &ParsedTorrentMeta) -> Option<ResumeSnapshot> {
        // The disk flusher is asynchronous and session.delete removes its file.
        let (bits, _) = librqbit::Api::new(self.session.clone(), None)
            .api_dump_haves(TorrentIdOrHash::Id(id))
            .ok()?;
        Some(ResumeSnapshot {
            hash: meta.hashes.get("v1")?.clone(),
            path: path.to_owned(),
            files: payload_stamp(path, meta)?,
            pieces: hex::encode(bits.as_raw_slice()),
        })
    }

    async fn restore_torrent(
        self: &Arc<Self>,
        tid: &str,
        initial_peers: Option<Vec<SocketAddr>>,
    ) -> Result<(), TorrentError> {
        let (row_snapshot, source_opt) = {
            let st = self.state.lock();
            let Some(row) = st.rows.get(tid).cloned() else {
                return Err(TorrentError::new("Torrent is no longer tracked."));
            };
            (row, st.sources.get(tid).cloned())
        };

        let mut row = row_snapshot;
        let resume = row.fastresume.take();
        let parsed_opt = if let Some(ref bytes) = source_opt {
            let meta = parse_torrent_bytes(bytes)?;
            if !meta.hashes.values().any(|h| h == tid) {
                return Err(TorrentError::new(
                    "Stored torrent identity does not match its source.",
                ));
            }
            for (k, v) in &meta.hashes {
                if let Some(prev) = row.hashes.get(k) {
                    if prev != v {
                        return Err(TorrentError::new(
                            "Stored torrent identity does not match its source.",
                        ));
                    }
                }
            }
            row.hashes.extend(meta.hashes.clone());
            if meta.total_size > 0 {
                row.total_wanted = meta.total_size;
            }
            if !meta.name.is_empty() && (row.name.is_empty() || row.name == tid) {
                row.name = meta.name.clone();
            }
            Some(meta)
        } else if let Some(ref magnet) = row.magnet {
            let mh = parse_magnet_identities(magnet, 16384)
                .map_err(|_| TorrentError::new("Invalid torrent source."))?;
            let m = mh.to_map();
            if !m.values().any(|h| h == tid) {
                return Err(TorrentError::new(
                    "Stored torrent identity does not match its source.",
                ));
            }
            row.hashes.extend(m);
            None
        } else {
            return Err(TorrentError::new("Invalid torrent source."));
        };

        // Handle interrupted move recovery on startup.
        if !row.storage_error.is_empty()
            && row.recovery_paths.is_empty()
            && !row.destination.is_empty()
        {
            row.recovery_paths = vec![row.path.clone(), row.destination.clone()];
        }
        if !row.moving_to.is_empty() {
            row.recovery_recheck = true;
            let destination = row.moving_to.clone();
            let (source_files, target_files) = if let Some(ref meta) = parsed_opt {
                let s = meta
                    .relative_files
                    .iter()
                    .any(|rel| Path::new(&row.path).join(rel).is_file());
                let t = meta
                    .relative_files
                    .iter()
                    .any(|rel| Path::new(&destination).join(rel).is_file());
                (s, t)
            } else {
                // Without metadata we cannot distinguish target files from unrelated media.
                (true, true)
            };
            if target_files && !source_files {
                row.path = destination;
            } else if target_files && source_files {
                let err_msg = format!(
                    "Interrupted move left files in both {} and {}. Keep both folders and resolve the move before resuming.",
                    row.path, destination
                );
                row.error = err_msg.clone();
                row.storage_error = err_msg;
                row.pause_reason = "storage_error".to_string();
                row.recovery_paths = vec![row.path.clone(), destination];
            }
            row.moving_to.clear();
        }

        // Write updated row & parsed meta back to memory.
        {
            let mut st = self.state.lock();
            st.rows.insert(tid.to_string(), row.clone());
            if let Some(ref meta) = parsed_opt {
                st.parsed_meta.insert(tid.to_string(), meta.clone());
            }
        }

        // Even paused handles create and resize files. Keep the manifest for
        // recovery, but leave storage untouched until the user chooses a folder
        // or resolves a failed deletion.
        if row.deletion_pending
            || row.deletion_failed
            || !row.storage_error.is_empty()
            || row.pause_reason == "storage_error"
        {
            return Ok(());
        }
        let should_pause = !row.pause_reason.is_empty();
        if let (Some(bytes), Some(meta)) = (source_opt, parsed_opt) {
            let Some(hash) = meta.hashes.get("v1") else {
                return Err(TorrentError::new(
                    "This torrent only has a v2 info hash; v1 or hybrid torrents are required.",
                ));
            };
            // JSON deletion is best-effort. Fail closed if a previous attachment
            // left a bitmap we cannot invalidate (including remove and re-add).
            let bitv = self.session_dir.path().join(format!("{hash}.bitv"));
            match std::fs::remove_file(&bitv) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(TorrentError::new(generic_engine_error())),
            }
            if !row.recovery_recheck
                && let Some(cache) = resume
                && cache.hash == *hash
                && cache.path == row.path
                && payload_stamp(&row.path, &meta).as_ref() == Some(&cache.files)
                && let Ok(bits) = hex::decode(cache.pieces)
            {
                std::fs::write(bitv, bits)
                    .map_err(|_| TorrentError::new(generic_engine_error()))?;
            }
            let out_dir = meta.rqbit_output_folder(Path::new(&row.path));
            let _ = std::fs::create_dir_all(&out_dir);
            let opts = AddTorrentOptions {
                paused: should_pause,
                overwrite: true,
                output_folder: Some(out_dir.to_string_lossy().into_owned()),
                initial_peers,
                ..Default::default()
            };
            let resp = self
                .session
                .add_torrent(AddTorrent::from_bytes(bytes), Some(opts))
                .await
                .map_err(|_| TorrentError::new(generic_engine_error()))?;
            let (rqbit_id, handle) = match resp {
                AddTorrentResponse::Added(id, h) | AddTorrentResponse::AlreadyManaged(id, h) => {
                    (id, h)
                }
                AddTorrentResponse::ListOnly(_) => {
                    return Err(TorrentError::new(generic_engine_error()));
                }
            };
            let mut st = self.state.lock();
            st.handles.insert(
                tid.to_string(),
                LiveHandleEntry {
                    rqbit_id,
                    handle,
                    last_down: 0,
                    last_up: 0,
                    queued: false,
                },
            );
        } else if let Some(magnet) = row.magnet.clone() {
            if !should_pause {
                self.spawn_magnet_resolver(tid.to_string(), magnet, initial_peers);
            }
        }

        Ok(())
    }

    fn spawn_magnet_resolver(
        self: &Arc<Self>,
        tid: String,
        magnet: String,
        initial_peers: Option<Vec<SocketAddr>>,
    ) {
        let token = self.cancel.child_token();
        {
            let mut st = self.state.lock();
            if let Some(prev) = st.resolving.insert(tid.clone(), token.clone()) {
                prev.cancel();
            }
        }
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let opts = AddTorrentOptions {
                list_only: true,
                initial_peers,
                ..Default::default()
            };
            let resolved = tokio::select! {
                _ = token.cancelled() => return,
                res = engine.session.add_torrent(AddTorrent::from_url(magnet), Some(opts)) => res,
            };
            let _op = engine.op_lock.lock().await;
            if token.is_cancelled() || engine.closing.load(Ordering::Acquire) {
                return;
            }
            {
                let mut st = engine.state.lock();
                st.resolving.remove(&tid);
            }
            match resolved {
                Ok(AddTorrentResponse::ListOnly(list)) => {
                    let bytes = list.torrent_bytes.to_vec();
                    let peers = if list.seen_peers.is_empty() {
                        None
                    } else {
                        Some(list.seen_peers)
                    };
                    let still_tracked = {
                        let mut st = engine.state.lock();
                        let parsed = parse_torrent_bytes(&bytes).ok();
                        let tracked = if let Some(row) = st.rows.get_mut(&tid) {
                            if let Some(ref meta) = parsed {
                                row.hashes.extend(meta.hashes.clone());
                                if !meta.name.is_empty() {
                                    row.name = meta.name.clone();
                                }
                                if meta.total_size > 0 {
                                    row.total_wanted = meta.total_size;
                                }
                            }
                            !row.deletion_pending && row.storage_error.is_empty()
                        } else {
                            false
                        };
                        if tracked {
                            if let Some(meta) = parsed {
                                st.parsed_meta.insert(tid.clone(), meta);
                            }
                            st.pending_sources.insert(tid.clone());
                            st.sources.insert(tid.clone(), Bytes::from(bytes));
                        }
                        tracked
                    };
                    if still_tracked {
                        if let Err(err) = engine.save_row(&tid).await {
                            let mut st = engine.state.lock();
                            if let Some(row) = st.rows.get_mut(&tid) {
                                row.error = safe_error_msg(&err);
                            }
                            return;
                        }
                        if let Err(err) = engine.restore_torrent(&tid, peers).await {
                            let mut st = engine.state.lock();
                            if let Some(row) = st.rows.get_mut(&tid) {
                                row.error = safe_error_msg(&err);
                            }
                        }
                        if let Err(err) = engine.save_row(&tid).await {
                            let mut st = engine.state.lock();
                            if let Some(row) = st.rows.get_mut(&tid) {
                                if row.error.is_empty() {
                                    row.error = safe_error_msg(&err);
                                }
                            }
                        }
                        engine.policy_notify.notify_one();
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    {
                        let mut st = engine.state.lock();
                        if let Some(row) = st.rows.get_mut(&tid) {
                            if row.pause_reason.is_empty() && !row.deletion_pending {
                                row.error = generic_engine_error();
                            }
                        }
                    }
                    let _ = engine.save_row(&tid).await;
                }
            }
        });
    }

    pub async fn add(
        self: &Arc<Self>,
        torrent: ResolvedTorrentSource,
        kind: &str,
    ) -> Result<AddTorrentAck, TorrentError> {
        self.add_with_peers(torrent, kind, None).await
    }

    pub async fn add_with_peers(
        self: &Arc<Self>,
        torrent: ResolvedTorrentSource,
        kind: &str,
        initial_peers: Option<Vec<SocketAddr>>,
    ) -> Result<AddTorrentAck, TorrentError> {
        self.add_with_catalog(torrent, kind, initial_peers, None)
            .await
    }

    pub async fn add_with_catalog(
        self: &Arc<Self>,
        torrent: ResolvedTorrentSource,
        kind: &str,
        initial_peers: Option<Vec<SocketAddr>>,
        catalog_ref: Option<DownloadCatalogRef>,
    ) -> Result<AddTorrentAck, TorrentError> {
        let _op = self.op_lock.lock().await;
        self.add_locked(torrent, kind, initial_peers, catalog_ref, false)
            .await
    }

    // Resolve remotely before locking. Serialize the local swap with all other
    // mutations so two requests cannot both replace the same original.
    pub(crate) async fn replace(
        self: &Arc<Self>,
        tid: &str,
        torrent: ResolvedTorrentSource,
        mut next: DownloadCatalogRef,
        delete_files: bool,
    ) -> Result<AddTorrentAck, TorrentError> {
        let _op = self.op_lock.lock().await;
        let old = self.rescue_reference(tid).ok_or_else(|| {
            TorrentError::new("Download changed. Refresh Downloads and try again.")
        })?;
        if old.source != next.source
            || old.kind != next.kind
            || old.id != next.id
            || old.season_id != next.season_id
            || old.receipt_id != next.receipt_id
        {
            return Err(TorrentError::new("Choose a release for this download."));
        }
        next.tried_hashes = old.tried_hashes;
        next.tried_release_titles = old.tried_release_titles;
        let added = self
            .add_locked(torrent, &old.kind, None, Some(next), true)
            .await?;
        if added.torrent_id == tid {
            return Err(TorrentError::new("Choose a different torrent."));
        }
        // The transfer itself can still finish during the add.
        if self.rescue_reference(tid).is_none()
            || self.remove_locked(tid, delete_files).await.is_err()
        {
            return Err(TorrentError::new(
                "Replacement added. Could not remove the original download. Refresh Downloads and check its files.",
            ));
        }
        Ok(added)
    }

    async fn add_locked(
        self: &Arc<Self>,
        torrent: ResolvedTorrentSource,
        kind: &str,
        initial_peers: Option<Vec<SocketAddr>>,
        mut catalog_ref: Option<DownloadCatalogRef>,
        reject_duplicate: bool,
    ) -> Result<AddTorrentAck, TorrentError> {
        self.ensure_running()?;
        if kind != "movie" && kind != "tv" {
            return Err(TorrentError::new("Torrent kind must be movie or tv."));
        }
        let has_magnet = torrent.magnet_uri.is_some();
        let has_bytes = torrent.torrent_bytes.is_some();
        if has_magnet == has_bytes {
            return Err(TorrentError::new("Provide exactly one torrent source."));
        }

        let (hashes, parsed_meta, magnet_opt, source_opt) = if let Some(bytes) =
            torrent.torrent_bytes
        {
            if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
                return Err(TorrentError::new("Invalid torrent file."));
            }
            let meta = parse_torrent_bytes(&bytes)?;
            (meta.hashes.clone(), Some(meta), None, Some(bytes))
        } else {
            let magnet = torrent.magnet_uri.unwrap();
            if magnet.is_empty() || magnet.len() > 16384 || magnet.chars().any(|c| (c as u32) < 32)
            {
                return Err(TorrentError::new("Invalid magnet link."));
            }
            let mh = parse_magnet_identities(&magnet, 16384)
                .map_err(|_| TorrentError::new("Invalid magnet link."))?;
            (mh.to_map(), None, Some(magnet), None)
        };

        if let Some(ref supplied) = torrent.hash {
            let lower = supplied.to_ascii_lowercase();
            if !hashes.values().any(|v| v == &lower) {
                return Err(TorrentError::new(
                    "Advertised info hash does not match the torrent.",
                ));
            }
        }
        for (k, v) in &torrent.expected_hashes {
            if (k != "v1" && k != "v2")
                || hashes.get(k).map(String::as_str) != Some(v.to_ascii_lowercase().as_str())
            {
                return Err(TorrentError::new(
                    "Advertised info hash does not match the torrent.",
                ));
            }
        }

        let tid = hashes
            .get("v1")
            .or_else(|| hashes.get("v2"))
            .cloned()
            .ok_or_else(|| TorrentError::new("Torrent has no supported info hash."))?;

        let poster = torrent
            .poster
            .as_deref()
            .map(str::trim)
            .filter(|url| {
                !url.is_empty()
                    && url.len() <= 2048
                    && (url.starts_with("https://") || url.starts_with("http://"))
            })
            .unwrap_or("")
            .to_string();

        if let Some(catalog) = &mut catalog_ref {
            if hashes
                .values()
                .any(|hash| catalog.tried_hashes.contains(hash))
            {
                return Err(TorrentError::new(
                    "Already tried this torrent. Choose another release.",
                ));
            }
            catalog.tried_hashes.extend(hashes.values().cloned());
            if !catalog.release_title.is_empty() {
                catalog
                    .tried_release_titles
                    .push(catalog.release_title.clone());
            }
        }
        // Check duplicate across both v1 and v2 hashes!
        let duplicate = {
            let mut st = self.state.lock();
            let dup_id = st.rows.iter().find_map(|(existing_id, existing)| {
                let matches = hashes.values().any(|v| v == existing_id)
                    || hashes
                        .iter()
                        .any(|(k, v)| existing.hashes.get(k) == Some(v));
                matches.then(|| existing_id.clone())
            });
            if let Some(existing_id) = dup_id {
                if reject_duplicate {
                    return Err(TorrentError::new(
                        "That release is already in Downloads. Choose a different release.",
                    ));
                }
                let existing = st.rows.get(&existing_id).unwrap();
                if existing.deletion_pending {
                    return Err(TorrentError::new(
                        "Deletion is still pending. Wait for it to finish before adding this torrent.",
                    ));
                }
                let is_active = st.handles.contains_key(&existing_id)
                    || st.resolving.contains_key(&existing_id)
                    || !existing.pause_reason.is_empty();
                if !is_active {
                    let msg = if existing.error.is_empty() {
                        "Torrent recovery failed. Resume it to retry.".to_string()
                    } else {
                        existing.error.clone()
                    };
                    return Err(TorrentError::new(msg));
                }
                let prev_catalog = existing.catalog_ref.clone();
                let (prev_hashes, prev_poster) = st
                    .rows
                    .get(&existing_id)
                    .map(|r| (r.hashes.clone(), r.poster.clone()))
                    .unwrap_or_default();
                if let Some(row) = st.rows.get_mut(&existing_id) {
                    row.hashes.extend(hashes.clone());
                    if let Some(mut next) = catalog_ref.clone() {
                        if let Some(prev) = &prev_catalog {
                            next.tried_hashes.extend(prev.tried_hashes.clone());
                            next.tried_release_titles
                                .extend(prev.tried_release_titles.clone());
                            next.tried_hashes.sort();
                            next.tried_hashes.dedup();
                            next.tried_release_titles.sort();
                            next.tried_release_titles.dedup();
                        }
                        row.catalog_ref = Some(next);
                    }
                    if row.poster.is_empty() && !poster.is_empty() {
                        row.poster = poster.clone();
                    }
                }
                Some((existing_id, prev_hashes, prev_poster, prev_catalog))
            } else {
                None
            }
        };
        if let Some((existing_id, prev_hashes, prev_poster, prev_catalog)) = duplicate {
            if let Err(err) = self.save_row(&existing_id).await {
                let mut st = self.state.lock();
                if let Some(row) = st.rows.get_mut(&existing_id) {
                    row.hashes = prev_hashes;
                    row.poster = prev_poster;
                    row.catalog_ref = prev_catalog;
                }
                return Err(err);
            }
            return Ok(AddTorrentAck {
                torrent_id: existing_id,
                duplicate: true,
            });
        }

        if hashes.get("v1").is_none() {
            return Err(TorrentError::new(
                "This magnet only contains a BitTorrent v2 info hash. Use a v1 or hybrid torrent.",
            ));
        }

        let settings = self.state.lock().settings.clone();
        let root_raw = if settings.download_folder.is_empty() {
            self.data_dir.join("downloads")
        } else {
            PathBuf::from(&settings.download_folder)
        };
        let root = resolve_clean_path(&root_raw).unwrap_or(root_raw);
        let staging = root.join(".couchcue-staging").join(&tid);
        std::fs::create_dir_all(&staging).map_err(|_| TorrentError::new(generic_engine_error()))?;
        let staging_str = resolve_clean_path(&staging)
            .unwrap_or(staging)
            .to_string_lossy()
            .into_owned();

        let dest_raw = if kind == "movie" {
            &settings.movies_folder
        } else {
            &settings.tv_folder
        };
        let destination = if dest_raw.is_empty() {
            staging_str.clone()
        } else {
            resolve_clean_path(Path::new(dest_raw))
                .unwrap_or_else(|_| PathBuf::from(dest_raw))
                .to_string_lossy()
                .into_owned()
        };

        let kept_path = self.lookup_kept_path(&hashes).await;
        let name = torrent
            .title
            .filter(|t| !t.is_empty())
            .or_else(|| {
                parsed_meta
                    .as_ref()
                    .map(|m| m.name.clone())
                    .filter(|n| !n.is_empty())
            })
            .unwrap_or_else(|| tid.clone());
        let total_wanted = parsed_meta.as_ref().map(|m| m.total_size).unwrap_or(0);

        let row = TorrentRow {
            catalog_ref,
            magnet: magnet_opt,
            hashes,
            kind: kind.to_string(),
            destination,
            path: kept_path.unwrap_or(staging_str),
            name,
            poster,
            total_wanted,
            ..Default::default()
        };

        // Persist registry & source before adding to librqbit.
        {
            let mut st = self.state.lock();
            st.order.push(tid.clone());
            st.rows.insert(tid.clone(), row);
            if let Some(bytes) = source_opt {
                st.pending_sources.insert(tid.clone());
                st.sources.insert(tid.clone(), Bytes::from(bytes));
            }
            if let Some(meta) = parsed_meta {
                st.parsed_meta.insert(tid.clone(), meta);
            }
        }
        if let Err(err) = self.save_row(&tid).await {
            let mut st = self.state.lock();
            st.order.retain(|id| id != &tid);
            st.stalls.remove(&tid);
            st.rows.remove(&tid);
            st.pending_sources.remove(&tid);
            st.sources.remove(&tid);
            st.parsed_meta.remove(&tid);
            return Err(err);
        }

        if let Err(err) = self.restore_torrent(&tid, initial_peers).await {
            let msg = format!("Add failed: {}", safe_error_msg(&err));
            {
                let mut st = self.state.lock();
                if let Some(r) = st.rows.get_mut(&tid) {
                    r.error = msg.clone();
                }
            }
            let _ = self.save_row(&tid).await;
            return Err(TorrentError::new(msg));
        }

        self.policy_notify.notify_one();
        self.enforce_policy().await;
        Ok(AddTorrentAck {
            torrent_id: tid,
            duplicate: false,
        })
    }

    async fn lookup_kept_path(&self, hashes: &HashMap<String, String>) -> Option<String> {
        let hashes = hashes.clone();
        self.with_db(move |conn| {
            for value in hashes.values() {
                if let Ok(Some(path)) = conn
                    .query_row(
                        "SELECT path FROM kept_torrent_paths WHERE hash = ?1",
                        [value],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                {
                    if Path::new(&path).is_dir() {
                        return Ok(Some(path));
                    }
                }
            }
            Ok(None)
        })
        .await
        .ok()
        .flatten()
    }

    pub async fn pause(self: &Arc<Self>, torrent_id: &str) -> Result<ActionMessage, TorrentError> {
        self.ensure_running()?;
        let tid = torrent_id.to_ascii_lowercase();
        let _op = self.op_lock.lock().await;

        let (prev_reason, handle_opt) = {
            let mut st = self.state.lock();
            Self::sync_counters_locked(&mut st);
            let Some(row) = st.rows.get_mut(&tid) else {
                return Err(TorrentError::new(
                    "This torrent is no longer tracked. Refresh the list.",
                ));
            };
            if row.deletion_pending {
                return Err(TorrentError::new("Deletion is still pending."));
            }
            if !row.storage_error.is_empty() || row.pause_reason == "storage_error" {
                return Ok(ActionMessage {
                    message: "Torrent remains paused until storage is recovered.".to_string(),
                });
            }
            let prev_reason = std::mem::replace(&mut row.pause_reason, "manual".to_string());
            let handle = st.handles.get(&tid).map(|e| Arc::clone(&e.handle));
            (prev_reason, handle)
        };

        if let Err(err) = self.save_row(&tid).await {
            let mut st = self.state.lock();
            if let Some(row) = st.rows.get_mut(&tid) {
                row.pause_reason = prev_reason;
            }
            return Err(err);
        }
        {
            let mut st = self.state.lock();
            if let Some(tok) = st.resolving.remove(&tid) {
                tok.cancel();
            }
            if let Some(entry) = st.handles.get_mut(&tid) {
                entry.queued = false;
            }
        }
        if let Some(handle) = handle_opt {
            let _ = self.session.pause(&handle).await;
            let mut st = self.state.lock();
            if let Some(entry) = st.handles.get_mut(&tid) {
                entry.last_down = 0;
                entry.last_up = 0;
            }
        }
        self.enforce_policy().await;
        Ok(ActionMessage {
            message: "Torrent paused.".to_string(),
        })
    }

    pub async fn resume(self: &Arc<Self>, torrent_id: &str) -> Result<ActionMessage, TorrentError> {
        self.ensure_running()?;
        let tid = torrent_id.to_ascii_lowercase();
        let _op = self.op_lock.lock().await;

        let (previous, handle) = {
            let mut st = self.state.lock();
            st.stalls.remove(&tid);
            let Some(row) = st.rows.get_mut(&tid) else {
                return Err(TorrentError::new(
                    "This torrent is no longer tracked. Refresh the list.",
                ));
            };
            if row.deletion_pending {
                return Err(TorrentError::new("Deletion is still pending."));
            }
            if !row.moving_to.is_empty() {
                return Err(TorrentError::new("Wait for the file move to finish."));
            }
            if !row.storage_error.is_empty() || row.pause_reason == "storage_error" {
                let msg = if !row.storage_error.is_empty() {
                    row.storage_error.clone()
                } else {
                    row.error.clone()
                };
                return Err(TorrentError::new(msg));
            }
            let previous = row.clone();
            if row.pause_reason == "ratio" || row.pause_reason == "seeding_stopped" {
                row.ratio_override = true;
            }
            row.pause_reason.clear();
            row.error.clear();
            row.deletion_failed = false;
            let handle = st.handles.get(&tid).map(|e| Arc::clone(&e.handle));
            (previous, handle)
        };

        if let Err(err) = self.save_row(&tid).await {
            self.state.lock().rows.insert(tid, previous);
            return Err(err);
        }
        let result = match handle {
            // Retrying a move error can leave a live handle that needs no unpause.
            Some(handle) if handle.live().is_some() => Ok(()),
            Some(handle) => self
                .session
                .unpause(&handle)
                .await
                .map_err(|_| TorrentError::new(generic_engine_error())),
            None => self.restore_torrent(&tid, None).await,
        };
        if let Err(err) = result {
            // Keep the previous pause/deletion intent and expose Retry again.
            let mut failed = previous;
            failed.error = safe_error_msg(&err);
            self.state.lock().rows.insert(tid.clone(), failed);
            self.save_row(&tid).await?;
            return Err(err);
        }
        if let Some(entry) = self.state.lock().handles.get_mut(&tid) {
            entry.queued = false;
        }
        self.policy_notify.notify_one();
        self.enforce_policy().await;
        Ok(ActionMessage {
            message: "Torrent resumed.".to_string(),
        })
    }

    pub fn rescue_reference(&self, tid: &str) -> Option<DownloadCatalogRef> {
        let st = self.state.lock();
        let row = st.rows.get(tid)?;
        let stats = st.handles.get(tid).map(|e| e.handle.stats());
        let finished = stats.as_ref().is_some_and(|s| s.finished);
        let down_rate = stats
            .as_ref()
            .and_then(|s| s.live.as_ref())
            .map(|l| l.download_speed.as_bytes())
            .unwrap_or(0);
        if !row.rescuable(finished, down_rate) {
            return None;
        }
        let mut catalog = row.catalog_ref.clone()?;
        for hash in row.hashes.values() {
            if !catalog.tried_hashes.contains(hash) {
                catalog.tried_hashes.push(hash.clone());
            }
        }
        Some(catalog)
    }

    pub async fn remove(
        self: &Arc<Self>,
        torrent_id: &str,
        delete_files: bool,
    ) -> Result<ActionMessage, TorrentError> {
        let _op = self.op_lock.lock().await;
        self.remove_locked(torrent_id, delete_files).await
    }

    async fn remove_locked(
        self: &Arc<Self>,
        torrent_id: &str,
        delete_files: bool,
    ) -> Result<ActionMessage, TorrentError> {
        self.ensure_running()?;
        let tid = torrent_id.to_ascii_lowercase();
        let (row, rqbit_id_opt, meta_opt) = {
            let st = self.state.lock();
            let Some(row) = st.rows.get(&tid).cloned() else {
                return Err(TorrentError::new(
                    "This torrent is no longer tracked. Refresh the list.",
                ));
            };
            if !row.moving_to.is_empty() {
                return Err(TorrentError::new(
                    "Wait for the file move to finish before removing this torrent.",
                ));
            }
            if row.deletion_pending {
                return Err(TorrentError::new("Deletion is still pending."));
            }
            let rq_id = st.handles.get(&tid).map(|e| e.rqbit_id);
            let meta = st.parsed_meta.get(&tid).cloned();
            (row, rq_id, meta)
        };

        if !delete_files {
            self.forget_torrent(&tid, true).await?;
            if let Some(rq_id) = rqbit_id_opt {
                let _ = self.session.delete(TorrentIdOrHash::Id(rq_id), false).await;
            }
            self.enforce_policy().await;
            return Ok(ActionMessage {
                message: "Torrent removed. Downloaded files were kept.".to_string(),
            });
        }

        let path = Path::new(&row.path);
        if meta_opt.is_none()
            && row.magnet.is_some()
            && rqbit_id_opt.is_none()
            && path.ends_with(Path::new(".couchcue-staging").join(&tid))
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && !m.is_symlink())
            && std::fs::remove_dir(path).is_ok()
        {
            self.forget_torrent(&tid, false).await?;
            self.enforce_policy().await;
            return Ok(ActionMessage {
                message: "Removed download and empty staging folder.".into(),
            });
        }

        // An unresolved magnet can point to files kept from an earlier download.
        // Never forget their location or guess what to delete without a manifest.
        let rel_files = meta_opt
            .map(|m| m.relative_files)
            .filter(|files| !files.is_empty())
            .ok_or_else(|| {
                TorrentError::new(
                    "File list unavailable. Resume and wait for metadata before deleting data, or remove the torrent and keep its files.",
                )
            })?;

        // Persist deletion intent before detaching handles or deleting any files on disk.
        let (prev_deletion_failed, prev_error) = {
            let mut st = self.state.lock();
            let Some(r) = st.rows.get_mut(&tid) else {
                return Err(TorrentError::new(
                    "This torrent is no longer tracked. Refresh the list.",
                ));
            };
            let prev_failed = r.deletion_failed;
            let prev_err = r.error.clone();
            r.deletion_pending = true;
            r.deletion_failed = false;
            r.error.clear();
            (prev_failed, prev_err)
        };
        if let Err(err) = self.save_row(&tid).await {
            let mut st = self.state.lock();
            if let Some(r) = st.rows.get_mut(&tid) {
                r.deletion_pending = false;
                r.deletion_failed = prev_deletion_failed;
                r.error = prev_error;
            }
            return Err(err);
        }
        {
            let mut st = self.state.lock();
            if let Some(tok) = st.recovery_fetches.remove(&tid) {
                tok.cancel();
            }
            if let Some(tok) = st.resolving.remove(&tid) {
                tok.cancel();
            }
            st.handles.remove(&tid);
        }

        if let Some(rq_id) = rqbit_id_opt {
            if let Err(_) = self.session.delete(TorrentIdOrHash::Id(rq_id), false).await {
                // Continue to attempt file removal or mark deletion_failed if files remain.
            }
        }

        let base_path = PathBuf::from(&row.path);
        let is_staging = base_path
            .components()
            .any(|c| c.as_os_str() == ".couchcue-staging");

        let delete_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut dirs_to_prune: HashSet<PathBuf> = HashSet::new();
            for rel in &rel_files {
                let full = base_path.join(rel);
                if let Err(err) = std::fs::remove_file(&full) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        return Err(err.to_string());
                    }
                }
                let mut cur = full.parent();
                while let Some(dir) = cur {
                    if dir == base_path {
                        break;
                    }
                    dirs_to_prune.insert(dir.to_path_buf());
                    cur = dir.parent();
                }
            }
            let mut sorted_dirs: Vec<PathBuf> = dirs_to_prune.into_iter().collect();
            sorted_dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
            for dir in sorted_dirs {
                let _ = std::fs::remove_dir(&dir);
            }
            if is_staging {
                let _ = std::fs::remove_dir(&base_path);
            }
            Ok(())
        })
        .await
        .map_err(|_| TorrentError::new(generic_engine_error()))?;

        match delete_res {
            Ok(()) => {
                if let Err(err) = self.forget_torrent(&tid, false).await {
                    let mut st = self.state.lock();
                    if let Some(r) = st.rows.get_mut(&tid) {
                        r.deletion_pending = false;
                        r.deletion_failed = true;
                        r.pause_reason = "manual".to_string();
                        r.error = safe_error_msg(&err);
                    }
                    return Err(err);
                }
                self.enforce_policy().await;
                Ok(ActionMessage {
                    message: "Torrent and downloaded files removed.".to_string(),
                })
            }
            Err(_) => {
                {
                    let mut st = self.state.lock();
                    if let Some(r) = st.rows.get_mut(&tid) {
                        r.deletion_pending = false;
                        r.deletion_failed = true;
                        r.pause_reason = "manual".to_string();
                        r.error =
                            "File deletion failed. Files may remain; resume to recover or retry removal."
                                .to_string();
                    }
                }
                self.save_row(&tid).await?;
                Err(TorrentError::new(
                    "File deletion failed. Files may remain. Check folder access and retry removal.",
                ))
            }
        }
    }

    async fn forget_torrent(&self, tid: &str, keep_files: bool) -> Result<(), TorrentError> {
        let row_opt = { self.state.lock().rows.get(tid).cloned() };
        if let Some(row) = row_opt {
            let id = tid.to_owned();
            self.with_db(move |conn| {
                let tx = conn.transaction()?;
                for value in row.hashes.values() {
                    if keep_files {
                        tx.execute(
                            "INSERT OR REPLACE INTO kept_torrent_paths(hash, path) VALUES (?1, ?2)",
                            rusqlite::params![value, row.path],
                        )?;
                    } else {
                        tx.execute("DELETE FROM kept_torrent_paths WHERE hash = ?1", [value])?;
                    }
                }
                tx.execute("DELETE FROM torrents WHERE id = ?1", [id])?;
                tx.commit()
            })
            .await?;
        }
        let mut st = self.state.lock();
        st.handles.remove(tid);
        if let Some(tok) = st.resolving.remove(tid) {
            tok.cancel();
        }
        if let Some(tok) = st.recovery_fetches.remove(tid) {
            tok.cancel();
        }
        st.pending_sources.remove(tid);
        st.sources.remove(tid);
        st.parsed_meta.remove(tid);
        st.order.retain(|id| id != tid);
        st.stalls.remove(tid);
        st.rows.remove(tid);
        Ok(())
    }

    pub async fn update_settings(
        self: &Arc<Self>,
        settings: DownloadOptions,
    ) -> Result<(), TorrentError> {
        self.ensure_running()?;
        let _op = self.op_lock.lock().await;

        // Stage policy changes in SQLite first. A failed checkpoint must leave
        // folders, rate limits, queue slots and paused handles untouched.
        let changes = {
            let st = self.state.lock();
            let mut changes = HashMap::new();
            for (tid, row) in &st.rows {
                if matches!(row.pause_reason.as_str(), "ratio" | "seeding_stopped") {
                    let reason = row.seeding_pause(&settings).unwrap_or_default();
                    if reason != row.pause_reason {
                        changes.insert(tid.clone(), reason);
                    }
                }
            }
            changes
        };
        self.checkpoint_with_pauses(Some(&changes)).await?;

        self.session
            .ratelimits
            .set_download_bps(rate_limit_bps(settings.download_limit_ki_b));
        self.session
            .ratelimits
            .set_upload_bps(rate_limit_bps(settings.upload_limit_ki_b));

        let to_unpause: Vec<Arc<ManagedTorrent>> = {
            let mut st = self.state.lock();
            st.settings = settings;
            let mut handles = Vec::new();
            for (tid, reason) in changes {
                if let Some(row) = st.rows.get_mut(&tid) {
                    row.pause_reason = reason.to_string();
                    if reason.is_empty() {
                        if let Some(entry) = st.handles.get(&tid) {
                            handles.push(Arc::clone(&entry.handle));
                        }
                    }
                }
            }
            handles
        };

        for h in to_unpause {
            let _ = self.session.unpause(&h).await;
        }
        self.policy_notify.notify_one();
        self.enforce_policy().await;
        Ok(())
    }

    pub async fn relocate(
        self: &Arc<Self>,
        torrent_id: &str,
        destination: &str,
    ) -> Result<ActionMessage, TorrentError> {
        self.ensure_running()?;
        let tid = torrent_id.to_ascii_lowercase();
        if destination.trim().is_empty() || !Path::new(destination).is_absolute() {
            return Err(TorrentError::new("Choose an absolute destination folder."));
        }
        let dest_resolved = resolve_clean_path(Path::new(destination))
            .unwrap_or_else(|_| PathBuf::from(destination))
            .to_string_lossy()
            .into_owned();

        let _op = self.op_lock.lock().await;
        let (is_finished, already_there) = {
            let st = self.state.lock();
            let Some(row) = st.rows.get(&tid) else {
                return Err(TorrentError::new(
                    "This torrent is no longer tracked. Refresh the list.",
                ));
            };
            if !row.storage_error.is_empty() {
                return Err(TorrentError::new(row.storage_error.clone()));
            }
            if !row.moving_to.is_empty() {
                return Err(TorrentError::new("A move is already in progress."));
            }
            let finished = match st.handles.get(&tid) {
                Some(entry) => entry.handle.stats().finished,
                None if st.resolving.contains_key(&tid) => false,
                None => {
                    return Err(TorrentError::new(
                        "Torrent recovery failed. Resume the torrent before moving it.",
                    ));
                }
            };
            let same = normcase_path(&row.path) == normcase_path(&dest_resolved);
            (finished, same)
        };

        if !is_finished {
            let prev_dest = {
                let mut st = self.state.lock();
                let prev = st
                    .rows
                    .get(&tid)
                    .map(|r| r.destination.clone())
                    .unwrap_or_default();
                if let Some(row) = st.rows.get_mut(&tid) {
                    row.destination = dest_resolved;
                }
                prev
            };
            if let Err(err) = self.save_row(&tid).await {
                let mut st = self.state.lock();
                if let Some(row) = st.rows.get_mut(&tid) {
                    row.destination = prev_dest;
                }
                return Err(err);
            }
            return Ok(ActionMessage {
                message: "Folder saved. Couch Cue will move the files when the download finishes."
                    .to_string(),
            });
        }

        if already_there {
            let prev_dest = {
                let mut st = self.state.lock();
                let prev = st
                    .rows
                    .get(&tid)
                    .map(|r| r.destination.clone())
                    .unwrap_or_default();
                if let Some(row) = st.rows.get_mut(&tid) {
                    row.destination = dest_resolved;
                }
                prev
            };
            if let Err(err) = self.save_row(&tid).await {
                let mut st = self.state.lock();
                if let Some(row) = st.rows.get_mut(&tid) {
                    row.destination = prev_dest;
                }
                return Err(err);
            }
            return Ok(ActionMessage {
                message: "Already in this folder.".to_string(),
            });
        }

        self.start_move(&tid, &dest_resolved).await?;
        self.policy_notify.notify_one();
        Ok(ActionMessage {
            message: "Move requested. Couch Cue is moving the files.".to_string(),
        })
    }

    async fn start_move(
        self: &Arc<Self>,
        tid: &str,
        destination: &str,
    ) -> Result<(), TorrentError> {
        let same_path = {
            let mut st = self.state.lock();
            if st.moving_tasks.contains(tid) {
                return Ok(());
            }
            let Some(row) = st.rows.get(tid) else {
                return Err(TorrentError::new("This torrent is no longer tracked."));
            };
            if normcase_path(&row.path) == normcase_path(destination) {
                let prev_dest = row.destination.clone();
                if let Some(r) = st.rows.get_mut(tid) {
                    r.destination = destination.to_string();
                }
                Some(prev_dest)
            } else {
                None
            }
        };
        if let Some(prev_dest) = same_path {
            if let Err(err) = self.save_row(tid).await {
                if let Some(r) = self.state.lock().rows.get_mut(tid) {
                    r.destination = prev_dest;
                }
                return Err(err);
            }
            return Ok(());
        }
        let (checked_path, meta) = {
            let st = self.state.lock();
            let row = st
                .rows
                .get(tid)
                .ok_or_else(|| TorrentError::new("This torrent is no longer tracked."))?;
            let Some(meta) = st.parsed_meta.get(tid).cloned() else {
                return Err(TorrentError::new("Torrent metadata is not available yet."));
            };
            (row.path.clone(), meta)
        };

        // A sleeping or network drive can take seconds to answer. Check it with
        // no state lock held so Downloads stays responsive.
        let target_root = PathBuf::from(destination);
        let files = meta.relative_files.clone();
        #[cfg(test)]
        let hook = self.move_check_hook.lock().take();
        tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(hook) = hook {
                hook();
            }
            check_move_destination(&target_root, &files)
        })
        .await
        .map_err(|_| TorrentError::new(generic_engine_error()))??;

        let (old_path, prev_dest, prev_moving_to, prev_error) = {
            let mut st = self.state.lock();
            let row = st
                .rows
                .get(tid)
                .ok_or_else(|| TorrentError::new("This torrent is no longer tracked."))?;
            let checked_files = st.parsed_meta.get(tid).map(|m| &m.relative_files);
            if row.path != checked_path || checked_files != Some(&meta.relative_files) {
                return Err(TorrentError::new(
                    "Download changed. Refresh Downloads and try again.",
                ));
            }
            if st.moving_tasks.contains(tid) || !row.moving_to.is_empty() {
                return Err(TorrentError::new("A move is already in progress."));
            }
            if row.deletion_pending {
                return Err(TorrentError::new("Deletion is still pending."));
            }
            let old_path = row.path.clone();
            let prev_dest = row.destination.clone();
            let prev_moving_to = row.moving_to.clone();
            let prev_error = row.error.clone();
            if let Some(r) = st.rows.get_mut(tid) {
                r.destination = destination.to_string();
                r.moving_to = destination.to_string();
                r.error.clear();
            }
            st.moving_tasks.insert(tid.to_string());
            (old_path, prev_dest, prev_moving_to, prev_error)
        };
        if let Err(err) = self.save_row(tid).await {
            let mut st = self.state.lock();
            if let Some(r) = st.rows.get_mut(tid) {
                r.destination = prev_dest;
                r.moving_to = prev_moving_to;
                r.error = prev_error;
            }
            st.moving_tasks.remove(tid);
            return Err(err);
        }
        let rqbit_id_opt = {
            let mut st = self.state.lock();
            Self::sync_counters_locked(&mut st);
            st.handles.remove(tid).map(|e| e.rqbit_id)
        };

        // Detach from librqbit first so file handles are closed on Windows before moving.
        let resume = rqbit_id_opt.and_then(|id| self.snapshot(id, &old_path, &meta));
        if let Some(rq_id) = rqbit_id_opt {
            let _ = self.session.delete(TorrentIdOrHash::Id(rq_id), false).await;
        }

        let engine = Arc::clone(self);
        let tid_owned = tid.to_string();
        let dest_owned = destination.to_string();

        tokio::spawn(async move {
            let src_dir = PathBuf::from(&old_path);
            let dst_dir = PathBuf::from(&dest_owned);
            let files = meta.relative_files.clone();
            let move_res =
                tokio::task::spawn_blocking(move || move_files_safely(&src_dir, &dst_dir, &files))
                    .await
                    .unwrap_or_else(|_| Err("Move worker panicked".to_string()));

            // Don't let removal race the gap between clearing moving_to and
            // attaching the handle at its new location.
            let _op = engine.op_lock.lock().await;
            if engine.closing.load(Ordering::Acquire) {
                return;
            }
            match move_res {
                Ok(renamed) => {
                    {
                        let mut st = engine.state.lock();
                        if let Some(r) = st.rows.get_mut(&tid_owned) {
                            r.path = dest_owned.clone();
                            // Only direct renames preserve the verified files.
                            // Copies, skipped files and interrupted moves rehash.
                            if renamed {
                                r.fastresume = resume.map(|mut cache| {
                                    cache.path = dest_owned.clone();
                                    cache
                                });
                            }
                            r.moving_to.clear();
                            r.error.clear();
                        }
                        st.moving_tasks.remove(&tid_owned);
                    }
                    if let Err(err) = engine.save_row(&tid_owned).await {
                        let mut st = engine.state.lock();
                        if let Some(r) = st.rows.get_mut(&tid_owned) {
                            r.error = safe_error_msg(&err);
                        }
                    }
                    if let Err(err) = engine.restore_torrent(&tid_owned, None).await {
                        {
                            let mut st = engine.state.lock();
                            if let Some(r) = st.rows.get_mut(&tid_owned) {
                                r.error = safe_error_msg(&err);
                            }
                        }
                        let _ = engine.save_row(&tid_owned).await;
                    }
                }
                Err(_) => {
                    let src_has = meta
                        .relative_files
                        .iter()
                        .any(|rel| Path::new(&old_path).join(rel).is_file());
                    let dst_has = meta
                        .relative_files
                        .iter()
                        .any(|rel| Path::new(&dest_owned).join(rel).is_file());
                    {
                        let mut st = engine.state.lock();
                        if let Some(r) = st.rows.get_mut(&tid_owned) {
                            r.moving_to.clear();
                            if src_has && dst_has {
                                let msg = format!(
                                    "Interrupted move left files in both {} and {}. Keep both folders and resolve the move before resuming.",
                                    old_path, dest_owned
                                );
                                r.error = msg.clone();
                                r.storage_error = msg;
                                r.pause_reason = "storage_error".to_string();
                                r.recovery_paths = vec![old_path.clone(), dest_owned.clone()];
                            } else {
                                r.error = format!("File move failed: {}", generic_engine_error());
                            }
                        }
                        st.moving_tasks.remove(&tid_owned);
                    }
                    let _ = engine.save_row(&tid_owned).await;
                    let _ = engine.restore_torrent(&tid_owned, None).await;
                }
            }
            engine.policy_notify.notify_one();
        });

        Ok(())
    }

    pub async fn recover_storage(
        self: &Arc<Self>,
        torrent_id: &str,
        choice: &str,
    ) -> Result<ActionMessage, TorrentError> {
        self.ensure_running()?;
        let tid = torrent_id.to_ascii_lowercase();
        if choice != "source" && choice != "destination" {
            return Err(TorrentError::new(
                "No interrupted move is available for that choice.",
            ));
        }
        let _op = self.op_lock.lock().await;

        let (row, meta_opt, rqbit_id_opt) = {
            let st = self.state.lock();
            let Some(row) = st.rows.get(&tid).cloned() else {
                return Err(TorrentError::new(
                    "This torrent is no longer tracked. Refresh the list.",
                ));
            };
            if row.deletion_pending {
                return Err(TorrentError::new("Deletion is still pending."));
            }
            if row.storage_error.is_empty() || row.recovery_paths.len() < 2 {
                return Err(TorrentError::new(
                    "No interrupted move is available for that choice.",
                ));
            }
            let meta = st.parsed_meta.get(&tid).cloned();
            let rq_id = st.handles.get(&tid).map(|e| e.rqbit_id);
            (row, meta, rq_id)
        };

        let selected = if choice == "source" {
            row.recovery_paths[0].clone()
        } else {
            row.recovery_paths[1].clone()
        };
        if !Path::new(&selected).is_dir() {
            return Err(TorrentError::new(
                "The selected folder or torrent is unavailable.",
            ));
        }

        let Some(meta) = meta_opt else {
            // Fetch metadata purely in memory via list_only: true (zero writes to either folder!).
            let Some(magnet) = row.magnet.clone() else {
                return Err(TorrentError::new(
                    "Torrent metadata is unavailable. Check the original torrent source.",
                ));
            };
            self.start_recovery_metadata_fetch(tid, magnet).await;
            return Ok(ActionMessage {
                message: "Fetching torrent metadata without downloading files. When it is ready, choose the folder again."
                    .to_string(),
            });
        };

        if meta.relative_files.is_empty()
            || !meta
                .relative_files
                .iter()
                .any(|rel| Path::new(&selected).join(rel).is_file())
        {
            return Err(TorrentError::new(
                "The selected folder does not contain torrent files.",
            ));
        }

        let original_row = row.clone();
        {
            let mut st = self.state.lock();
            if let Some(r) = st.rows.get_mut(&tid) {
                r.path = selected.clone();
                r.destination = selected;
                r.pause_reason = "manual".to_string();
                r.error.clear();
                r.storage_error.clear();
                r.recovery_paths.clear();
                r.recovery_recheck = true;
            }
        }
        if let Err(err) = self.save_row(&tid).await {
            let mut st = self.state.lock();
            st.rows.insert(tid.clone(), original_row);
            return Err(err);
        }

        if let Some(rq_id) = rqbit_id_opt {
            self.session
                .delete(TorrentIdOrHash::Id(rq_id), false)
                .await
                .map_err(|_| TorrentError::new(generic_engine_error()))?;
        }
        self.state.lock().handles.remove(&tid);

        if let Err(err) = self.restore_torrent(&tid, None).await {
            {
                let mut st = self.state.lock();
                st.rows.insert(tid.clone(), original_row);
            }
            let _ = self.save_row(&tid).await;
            return Err(err);
        }
        self.policy_notify.notify_one();
        self.save_row(&tid).await?;
        Ok(ActionMessage {
            message: "Folder selected. Files will be rechecked; resume when ready.".to_string(),
        })
    }

    async fn start_recovery_metadata_fetch(self: &Arc<Self>, tid: String, magnet: String) {
        let token = self.cancel.child_token();
        {
            let mut st = self.state.lock();
            if st.recovery_fetches.contains_key(&tid) {
                return;
            }
            if let Some(r) = st.rows.get_mut(&tid) {
                r.metadata_error.clear();
            }
            st.recovery_fetches.insert(tid.clone(), token.clone());
            self.policy_notify.notify_one();
        }
        let _ = self.save_row(&tid).await;

        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let opts = AddTorrentOptions {
                list_only: true,
                ..Default::default()
            };
            let fetched = tokio::select! {
                _ = token.cancelled() => return,
                res = tokio::time::timeout(
                    Duration::from_secs(90),
                    engine.session.add_torrent(AddTorrent::from_url(magnet), Some(opts)),
                ) => res,
            };
            let _op = engine.op_lock.lock().await;
            if token.is_cancelled() {
                return;
            }
            engine.state.lock().recovery_fetches.remove(&tid);
            match fetched {
                Ok(Ok(AddTorrentResponse::ListOnly(list))) => {
                    let bytes = list.torrent_bytes.to_vec();
                    if let Ok(meta) = parse_torrent_bytes(&bytes) {
                        let mut st = engine.state.lock();
                        if let Some(r) = st.rows.get_mut(&tid) {
                            r.hashes.extend(meta.hashes.clone());
                            if !meta.name.is_empty() {
                                r.name = meta.name.clone();
                            }
                            r.total_wanted = meta.total_size;
                            r.metadata_error.clear();
                        }
                        st.pending_sources.insert(tid.clone());
                        st.sources.insert(tid.clone(), Bytes::from(bytes));
                        st.parsed_meta.insert(tid.clone(), meta);
                    }
                    let _ = engine.save_row(&tid).await;
                }
                _ => {
                    {
                        let mut st = engine.state.lock();
                        if let Some(r) = st.rows.get_mut(&tid) {
                            r.metadata_error =
                                "Could not fetch torrent metadata. Check tracker or peer availability, then try again."
                                    .to_string();
                        }
                    }
                    let _ = engine.save_row(&tid).await;
                }
            }
        });
    }

    fn sync_counters_locked(st: &mut EngineState) {
        for (tid, entry) in st.handles.iter_mut() {
            entry.sync_counters(st.rows.get_mut(tid));
        }
    }

    /// Returns whether the background loop should keep polling between checkpoints.
    async fn enforce_policy(self: &Arc<Self>) -> bool {
        let mut active;
        let mut moves_to_trigger: Vec<(String, String)> = Vec::new();
        let mut to_pause_ratio: Vec<(String, Arc<ManagedTorrent>)> = Vec::new();
        let mut to_pause_queue: Vec<(String, Arc<ManagedTorrent>)> = Vec::new();
        let mut to_unpause_queue: Vec<(String, Arc<ManagedTorrent>)> = Vec::new();

        {
            let mut st = self.state.lock();
            let st = &mut *st;
            active = !st.resolving.is_empty()
                || !st.moving_tasks.is_empty()
                || !st.recovery_fetches.is_empty();
            let max_downloads = st.settings.max_downloads.max(1) as usize;

            let mut active_dl_count = 0usize;

            for tid in &st.order {
                let Some(row) = st.rows.get_mut(tid) else {
                    continue;
                };
                let Some(entry) = st.handles.get_mut(tid) else {
                    st.stalls.entry(tid.clone()).or_default().sample(
                        row.active() && st.resolving.contains_key(tid),
                        0,
                        0,
                        st.stall_grace,
                    );
                    if !row.deletion_pending
                        && row.storage_error.is_empty()
                        && st.resolving.contains_key(tid)
                        && row.pause_reason.is_empty()
                    {
                        active_dl_count += 1;
                    }
                    continue;
                };
                let stats = entry.sync_counters(Some(row));
                st.stalls.entry(tid.clone()).or_default().sample(
                    row.active()
                        && !entry.queued
                        && !stats.finished
                        && matches!(stats.state, TorrentStatsState::Live),
                    stats.progress_bytes,
                    stats
                        .live
                        .as_ref()
                        .map_or(0, |l| l.download_speed.as_bytes()),
                    st.stall_grace,
                );
                // Even paused torrents can still be checking files.
                active |= matches!(
                    stats.state,
                    TorrentStatsState::Live | TorrentStatsState::Initializing { .. }
                );
                if row.deletion_pending || !row.storage_error.is_empty() {
                    continue;
                }
                let handle_arc = &entry.handle;
                let entry_queued = entry.queued;

                // 1. Trigger move-on-complete if finished and destination differs from current path.
                if stats.finished
                    && row.moving_to.is_empty()
                    && row.error.is_empty()
                    && !st.moving_tasks.contains(tid)
                    && normcase_path(&row.path) != normcase_path(&row.destination)
                {
                    moves_to_trigger.push((tid.clone(), row.destination.clone()));
                }

                // 2. Enforce seeding mode & share ratio cutoff on finished torrents.
                if stats.finished && row.pause_reason.is_empty() {
                    if let Some(reason) = row.seeding_pause(&st.settings) {
                        row.pause_reason = reason.to_string();
                        to_pause_ratio.push((tid.clone(), Arc::clone(handle_arc)));
                        continue;
                    }
                }

                // 3. Enforce maxDownloads queue slots for incomplete, non-paused torrents.
                if !stats.finished && row.pause_reason.is_empty() && row.error.is_empty() {
                    if active_dl_count < max_downloads {
                        active_dl_count += 1;
                        if entry_queued || handle_arc.is_paused() {
                            to_unpause_queue.push((tid.clone(), Arc::clone(handle_arc)));
                        }
                    } else if !entry_queued || !handle_arc.is_paused() {
                        to_pause_queue.push((tid.clone(), Arc::clone(handle_arc)));
                    }
                }
            }
        }

        for (tid, h) in to_pause_ratio {
            // Stop sharing before any fallible disk I/O. Never resume just
            // because SQLite is unavailable. The next checkpoint retries it.
            if self.session.pause(&h).await.is_err() && !h.is_paused() {
                let mut st = self.state.lock();
                if let Some(r) = st.rows.get_mut(&tid) {
                    r.pause_reason.clear();
                    r.error = generic_engine_error();
                }
                continue;
            }
            if let Some(entry) = self.state.lock().handles.get_mut(&tid) {
                entry.queued = false;
                entry.last_down = 0;
                entry.last_up = 0;
            }
            if let Err(err) = self.save_row(&tid).await {
                tracing::warn!(%err, "Could not save automatic seeding pause");
            }
        }
        for (tid, h) in to_pause_queue {
            let _ = self.session.pause(&h).await;
            if let Some(entry) = self.state.lock().handles.get_mut(&tid) {
                entry.queued = true;
                entry.last_down = 0;
                entry.last_up = 0;
            }
        }
        active |= !to_unpause_queue.is_empty() || !moves_to_trigger.is_empty();
        for (tid, h) in to_unpause_queue {
            let _ = self.session.unpause(&h).await;
            if let Some(entry) = self.state.lock().handles.get_mut(&tid) {
                entry.queued = false;
            }
        }
        for (tid, dest) in moves_to_trigger {
            if let Err(err) = self.start_move(&tid, &dest).await {
                {
                    let mut st = self.state.lock();
                    if let Some(r) = st.rows.get_mut(&tid) {
                        r.error = safe_error_msg(&err);
                    }
                }
                let _ = self.save_row(&tid).await;
            }
        }
        active
    }

    pub fn list_torrents(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<TorrentListResponse, TorrentError> {
        self.ensure_running()?;
        let limit = limit.clamp(1, 500);
        let mut st = self.state.lock();
        let st = &mut *st;
        let total = st.order.len();
        let page = offset..offset.saturating_add(limit).min(total);
        let mut items = Vec::with_capacity(page.len());
        for (index, tid) in st.order.iter().enumerate() {
            let Some(row) = st.rows.get_mut(tid) else {
                continue;
            };
            // Keep off-page counters current without retaining per-file snapshots.
            let mut entry = st.handles.get_mut(tid);
            let stats = entry.as_deref_mut().map(|e| e.sync_counters(Some(row)));
            if !page.contains(&index) {
                continue;
            }
            let is_resolving = st.resolving.contains_key(tid);
            let is_recovery_fetching = st.recovery_fetches.contains_key(tid);

            let reason = &row.pause_reason;
            let error = &row.error;
            let complete = stats.as_ref().is_some_and(|s| s.finished);
            let queued = entry.as_ref().is_some_and(|e| e.queued);
            let is_checking = stats
                .as_ref()
                .is_some_and(|s| matches!(s.state, TorrentStatsState::Initializing { .. }));

            let state = if row.deletion_pending {
                "Deleting"
            } else if !error.is_empty() {
                "Error"
            } else if !reason.is_empty() {
                "Paused"
            } else if queued {
                "Queued"
            } else if is_resolving {
                "Downloading metadata"
            } else if is_checking {
                "Checking files"
            } else if complete {
                "Seeding"
            } else {
                "Downloading"
            };

            let action = if row.deletion_pending
                || !row.storage_error.is_empty()
                || reason == "storage_error"
            {
                None
            } else if !error.is_empty() {
                Some("retry".to_string())
            } else if !reason.is_empty() {
                Some("resume".to_string())
            } else {
                Some("pause".to_string())
            };

            let done = stats.as_ref().map(|s| s.progress_bytes).unwrap_or(0);
            let wanted = stats
                .as_ref()
                .map(|s| s.total_bytes)
                .filter(|&b| b > 0)
                .unwrap_or(row.total_wanted);
            let down_rate = stats
                .as_ref()
                .and_then(|s| s.live.as_ref())
                .map(|l| l.download_speed.as_bytes())
                .unwrap_or(0);
            let up_rate = stats
                .as_ref()
                .and_then(|s| s.live.as_ref())
                .map(|l| l.upload_speed.as_bytes())
                .unwrap_or(0);
            let eta = if down_rate > 0 && wanted > done {
                Some((wanted - done) / down_rate)
            } else {
                None
            };
            let (num_peers, num_seeds) = stats
                .as_ref()
                .and_then(|s| s.live.as_ref())
                .map(|l| {
                    (
                        l.snapshot.peer_stats.live,
                        l.snapshot.peer_stats.live_seeders,
                    )
                })
                .unwrap_or((0, 0));

            let progress = if wanted > 0 {
                ((done as f64 / wanted as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };

            let display_name = entry
                .as_ref()
                .and_then(|e| e.handle.name())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| row.name.clone());

            let denom = row.downloaded.max(wanted).max(1) as f64;
            let ratio = row.uploaded as f64 / denom;

            let (stalled, stalled_seconds) = st.stalls.entry(tid.clone()).or_default().sample(
                row.active()
                    && !complete
                    && !queued
                    && !is_checking
                    && (is_resolving
                        || stats
                            .as_ref()
                            .is_some_and(|s| matches!(s.state, TorrentStatsState::Live))),
                done,
                down_rate,
                st.stall_grace,
            );
            items.push(TorrentItemView {
                stalled,
                stalled_seconds,
                can_rescue: row.rescuable(complete, down_rate),
                catalog_ref: row.catalog_ref.clone().map(|mut catalog| {
                    // Release matching stays server-side.
                    catalog.tried_hashes.clear();
                    catalog
                }),
                torrent_id: tid.clone(),
                name: display_name,
                action,
                state: state.to_string(),
                progress,
                download_payload_rate: down_rate,
                upload_payload_rate: up_rate,
                eta,
                total_wanted: wanted,
                total_done: done,
                num_peers,
                num_seeds,
                is_finished: complete,
                deletion_pending: row.deletion_pending,
                moving: !row.moving_to.is_empty(),
                moving_to: row.moving_to.clone(),
                download_location: row.path.clone(),
                move_completed: true,
                move_completed_path: row.destination.clone(),
                pause_reason: reason.clone(),
                error: error.clone(),
                recovery_paths: row.recovery_paths.clone(),
                recovery_metadata_fetching: is_recovery_fetching,
                recovery_metadata_error: row.metadata_error.clone(),
                ratio,
                total_payload_download: row.downloaded,
                total_payload_upload: row.uploaded,
                kind: row.kind.clone(),
                poster: row.poster.clone(),
            });
        }

        Ok(TorrentListResponse {
            items,
            total,
            limit,
            offset,
        })
    }

    /// Gracefully stops background loops, checkpoints SQLite, pauses/stops `librqbit::Session`,
    /// and releases the directory lock.
    pub async fn close(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.ready.store(false, Ordering::Release);
        self.cancel.cancel();

        let bg = self.bg_handle.lock().take();
        if let Some(h) = bg {
            let _ = h.await;
        }

        let _op = self.op_lock.lock().await;
        {
            let mut st = self.state.lock();
            Self::sync_counters_locked(&mut st);
            let EngineState {
                handles,
                parsed_meta,
                rows,
                ..
            } = &mut *st;
            for (tid, entry) in handles {
                if let (Some(row), Some(meta)) = (rows.get_mut(tid), parsed_meta.get(tid))
                    && !row.recovery_recheck
                    && row.moving_to.is_empty()
                {
                    row.fastresume = self.snapshot(entry.rqbit_id, &row.path, meta);
                }
            }
        }
        let _ = self.checkpoint_all().await;
        self.session.stop().await;

        {
            let mut st = self.state.lock();
            st.handles.clear();
            st.resolving.clear();
            st.recovery_fetches.clear();
        }
        // Drop lock file last after session is stopped.
        drop(self.lock_file.lock().take());
    }
}

pub(crate) fn accumulate_counter_delta(
    total: &mut u64,
    last_observed: &mut u64,
    current_live: Option<u64>,
) {
    let Some(cur) = current_live else {
        *last_observed = 0;
        return;
    };
    let delta = if cur < *last_observed {
        cur
    } else {
        cur - *last_observed
    };
    *total = total.saturating_add(delta);
    *last_observed = cur;
}

impl EngineState {
    fn pending_source(&self, tid: &str) -> Option<Bytes> {
        if self.pending_sources.contains(tid) {
            self.sources.get(tid).cloned()
        } else {
            None
        }
    }
}

fn write_records(
    db: &Connection,
    rows: &[(String, TorrentRow, Option<Bytes>)],
    skip_unchanged: bool,
) -> rusqlite::Result<()> {
    let mut update = db.prepare(
        "INSERT INTO torrents(id, record) VALUES (?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET record=excluded.record \
         WHERE NOT ?3 OR torrents.record IS NOT excluded.record",
    )?;
    for (tid, row, source) in rows {
        let json = serde_json::to_string(row)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        if let Some(bytes) = source {
            db.execute(
                "INSERT INTO torrents(id, record, source) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(id) DO UPDATE SET record=excluded.record, source=excluded.source",
                rusqlite::params![tid, json, bytes.as_ref()],
            )?;
        } else {
            update.execute(rusqlite::params![tid, json, skip_unchanged])?;
        }
    }
    Ok(())
}

type LoadedTorrentRow = (String, String, Option<Vec<u8>>, Option<Vec<u8>>);

fn init_torrents_db(path: &Path) -> Result<(Connection, Vec<LoadedTorrentRow>), TorrentError> {
    let conn = Connection::open(path).map_err(|_| TorrentError::new(generic_engine_error()))?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|_| TorrentError::new(generic_engine_error()))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA synchronous=NORMAL;\
         CREATE TABLE IF NOT EXISTS torrents (id TEXT PRIMARY KEY, record TEXT NOT NULL, resume BLOB, source BLOB);\
         CREATE TABLE IF NOT EXISTS kept_torrent_paths (hash TEXT PRIMARY KEY, path TEXT NOT NULL);",
    )
    .map_err(|_| TorrentError::new(generic_engine_error()))?;

    // Migrate existing Python-created torrents.sqlite3 if `source` or `resume` column was absent.
    let mut has_source = false;
    let mut has_resume = false;
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(torrents)")
            .map_err(|_| TorrentError::new(generic_engine_error()))?;
        let cols = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|_| TorrentError::new(generic_engine_error()))?;
        for col in cols.flatten() {
            if col == "source" {
                has_source = true;
            } else if col == "resume" {
                has_resume = true;
            }
        }
    }
    if !has_source {
        conn.execute("ALTER TABLE torrents ADD COLUMN source BLOB", [])
            .map_err(|_| TorrentError::new(generic_engine_error()))?;
    }
    if !has_resume {
        conn.execute("ALTER TABLE torrents ADD COLUMN resume BLOB", [])
            .map_err(|_| TorrentError::new(generic_engine_error()))?;
    }

    let mut stmt = conn
        .prepare("SELECT id, record, resume, source FROM torrents ORDER BY rowid ASC")
        .map_err(|_| TorrentError::new(generic_engine_error()))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<Vec<u8>>>(2)?,
                r.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })
        .map_err(|_| TorrentError::new(generic_engine_error()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| TorrentError::new(generic_engine_error()))?;
    drop(stmt);
    Ok((conn, rows))
}

/// Rejects a destination that already holds torrent files or cannot be reached.
fn check_move_destination(
    destination: &Path,
    relative_files: &[PathBuf],
) -> Result<(), TorrentError> {
    if relative_files
        .iter()
        .any(|rel| destination.join(rel).exists())
    {
        return Err(TorrentError::new(
            "Destination already contains torrent files. Choose another folder.",
        ));
    }
    if !destination.is_dir() {
        return Err(TorrentError::new(
            "Destination folder is unavailable. Reconnect its drive or choose another folder.",
        ));
    }
    Ok(())
}

fn move_files_safely(
    src_root: &Path,
    dst_root: &Path,
    relative_files: &[PathBuf],
) -> Result<bool, String> {
    let mut renamed_all = true;
    let mut dirs_to_prune: HashSet<PathBuf> = HashSet::new();
    for rel in relative_files {
        let src = src_root.join(rel);
        let dst = dst_root.join(rel);
        if !src.exists() {
            renamed_all = false;
            continue;
        }
        if dst.exists() {
            return Err("Destination already contains torrent files.".to_string());
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // Try atomic same-volume rename first; fall back to copy + rename + remove across volumes.
        if std::fs::rename(&src, &dst).is_err() {
            renamed_all = false;
            let tmp_name = format!(
                ".{}.couchcue-moving",
                dst.file_name().and_then(|n| n.to_str()).unwrap_or("part")
            );
            let tmp = dst.with_file_name(tmp_name);
            std::fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
            if let Ok(f) = File::open(&tmp) {
                let _ = f.sync_all();
            }
            if let Err(e) = std::fs::rename(&tmp, &dst) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.to_string());
            }
            std::fs::remove_file(&src).map_err(|e| e.to_string())?;
        }
        let mut cur = src.parent();
        while let Some(dir) = cur {
            if dir == src_root {
                break;
            }
            dirs_to_prune.insert(dir.to_path_buf());
            cur = dir.parent();
        }
    }

    let mut sorted_dirs: Vec<PathBuf> = dirs_to_prune.into_iter().collect();
    sorted_dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
    for dir in sorted_dirs {
        let _ = std::fs::remove_dir(&dir);
    }
    if src_root
        .components()
        .any(|c| c.as_os_str() == ".couchcue-staging")
    {
        let _ = std::fs::remove_dir(src_root);
    }
    Ok(renamed_all)
}

#[cfg(test)]
#[tokio::test]
async fn checkpoint_retries_metadata_once_and_preserves_persisted_source() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = DownloadOptions {
        download_folder: tmp.path().to_string_lossy().into_owned(),
        ..Default::default()
    };
    let engine = TorrentEngine::start_with_config(tmp.path(), settings, EngineConfig::isolated())
        .await
        .unwrap();
    let _op = engine.op_lock.lock().await;
    let id = "pending";
    {
        let mut state = engine.state.lock();
        state.order.push(id.into());
        state.rows.insert(id.into(), TorrentRow::default());
        state
            .sources
            .insert(id.into(), Bytes::from(vec![7; 1024 * 1024]));
        state.pending_sources.insert(id.into());
    }
    engine
        .with_db(|db| {
            assert_eq!(
                db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i32>(0))?,
                1
            );
            assert_eq!(
                db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
                "wal"
            );
            assert_eq!(
                db.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i32>(0))?,
                5000
            );
            db.execute_batch(
                "CREATE TEMP TRIGGER fail_insert BEFORE INSERT ON torrents
                 BEGIN SELECT RAISE(ABORT, 'failed insert'); END;",
            )
        })
        .await
        .unwrap();
    assert!(engine.save_row(id).await.is_err());
    engine
        .with_db(|db| db.execute_batch("DROP TRIGGER fail_insert"))
        .await
        .unwrap();
    engine.checkpoint_all().await.unwrap();
    engine
        .with_db(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER immutable BEFORE UPDATE OF source ON torrents
                 BEGIN SELECT RAISE(ABORT, 'source rewritten'); END;",
            )
        })
        .await
        .unwrap();
    engine.state.lock().rows.get_mut(id).unwrap().name = "updated".into();
    engine.save_row(id).await.unwrap();
    engine
        .checkpoint_with_pauses(Some(&HashMap::from([(id.to_owned(), "manual")])))
        .await
        .unwrap();
    engine
        .with_db(|db| {
            let (record, source): (String, Vec<u8>) = db.query_row(
                "SELECT record, source FROM torrents WHERE id='pending'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let row: TorrentRow = serde_json::from_str(&record).unwrap();
            assert_eq!(row.name, "updated");
            assert_eq!(row.pause_reason, "manual");
            assert_eq!(source, vec![7; 1024 * 1024]);
            Ok(())
        })
        .await
        .unwrap();
    drop(_op);
    engine.close().await;
}

#[test]
fn stalled_requires_continuous_inactivity() {
    let mut state = StallState::default();
    let grace = Duration::from_secs(120);
    assert_eq!(state.sample(true, 0, 0, grace), (false, 0));
    state.since = Some(Instant::now() - grace);
    assert!(state.sample(true, 0, 0, grace).0);
    assert!(!state.sample(true, 1, 0, grace).0);
    state.since = Some(Instant::now() - grace);
    assert!(!state.sample(true, 1, 1, grace).0);
    assert!(!state.sample(true, 1, 0, grace).0);
    state.since = Some(Instant::now() - grace);
    assert!(!state.sample(false, 1, 0, grace).0);
    assert!(!state.sample(true, 1, 0, grace).0);
}

#[cfg(test)]
#[tokio::test]
async fn move_is_refused_when_the_download_changes_during_disk_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = DownloadOptions {
        download_folder: tmp.path().to_string_lossy().into_owned(),
        ..Default::default()
    };
    let engine = TorrentEngine::start_with_config(tmp.path(), settings, EngineConfig::isolated())
        .await
        .unwrap();
    // Keep the background policy loop away from the made-up row.
    let _op = engine.op_lock.lock().await;
    let id = "changing";
    let destination = tmp.path().to_string_lossy().into_owned();
    let changed = "Download changed. Refresh Downloads and try again.";
    let changes: [(fn(&mut EngineState), &str); 5] = [
        (|st| st.rows.clear(), "This torrent is no longer tracked."),
        (
            |st| st.rows.get_mut("changing").unwrap().path = "elsewhere".into(),
            changed,
        ),
        (|st| st.parsed_meta.clear(), changed),
        (
            |st| st.rows.get_mut("changing").unwrap().moving_to = "elsewhere".into(),
            "A move is already in progress.",
        ),
        (
            |st| st.rows.get_mut("changing").unwrap().deletion_pending = true,
            "Deletion is still pending.",
        ),
    ];
    for (change, expected) in changes {
        {
            let mut st = engine.state.lock();
            st.rows.insert(id.into(), TorrentRow::default());
            st.parsed_meta.insert(
                id.into(),
                ParsedTorrentMeta {
                    hashes: HashMap::new(),
                    name: String::new(),
                    is_multi_file: false,
                    private: false,
                    total_size: 4,
                    relative_files: vec!["absent.bin".into()],
                    trackers: Vec::new(),
                    web_seeds: Vec::new(),
                },
            );
        }
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        engine.on_next_move_check(move || {
            let _ = entered_tx.send(());
            let _ = released.recv_timeout(Duration::from_secs(10));
        });
        let task = tokio::spawn({
            let engine = Arc::clone(&engine);
            let destination = destination.clone();
            async move { engine.start_move(id, &destination).await }
        });
        entered.await.unwrap();
        change(&mut engine.state.lock());
        release.send(()).unwrap();
        assert_eq!(task.await.unwrap().unwrap_err().0, expected);
        let st = engine.state.lock();
        assert!(st.moving_tasks.is_empty());
        assert!(st.rows.get(id).is_none_or(|r| r.destination.is_empty()));
    }
    drop(_op);
    engine.close().await;
}
