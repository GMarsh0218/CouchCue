//! Strict allowlisted loopback HTTP client and settings models for the Couch Cue backend.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionsData {
    #[serde(default)]
    pub tv_folder: String,
    #[serde(default)]
    pub movies_folder: String,
    #[serde(default)]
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

fn default_max_downloads() -> i64 {
    3
}

fn default_seeding_mode() -> String {
    "ratio".to_string()
}

fn default_seed_ratio() -> f64 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLibraryItem {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLibrariesData {
    #[serde(default)]
    pub items: Vec<MediaLibraryItem>,
    #[serde(default)]
    pub servers: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationsData {
    #[serde(default = "default_release_provider")]
    pub release_provider: String,
    #[serde(default = "default_effective_provider")]
    pub effective_release_provider: String,
    #[serde(default)]
    pub prowlarr_url: String,
    #[serde(default)]
    pub prowlarr_indexer_ids: Vec<i64>,
    #[serde(default)]
    pub prowlarr_redirect_hosts: Vec<String>,
    #[serde(default)]
    pub environment_controlled: Vec<String>,
    #[serde(default)]
    pub prowlarr_configured: bool,
    #[serde(default)]
    pub tmdb_configured: bool,
    #[serde(default)]
    pub prowlarr_api_key_set: bool,
    #[serde(default)]
    pub tmdb_read_access_token_set: bool,
}

fn default_release_provider() -> String {
    "auto".to_string()
}

fn default_effective_provider() -> String {
    "yts".to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProwlarrIndexer {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationTestResult {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub indexers: Vec<ProwlarrIndexer>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatusData {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub torrent_engine_ready: bool,
    #[serde(default)]
    pub torrent_engine_error: String,
    #[serde(default)]
    pub can_manage_folders: bool,
    #[serde(default)]
    pub torrent_move_enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct TorrentItem {
    #[serde(default)]
    pub stalled: bool,
    #[serde(default)]
    pub stalled_seconds: u64,
    #[serde(default)]
    pub can_rescue: bool,
    #[serde(default)]
    pub torrent_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub download_payload_rate: u64,
    #[serde(default)]
    pub upload_payload_rate: u64,
    #[serde(default)]
    pub eta: Option<u64>,
    #[serde(default)]
    pub total_wanted: u64,
    #[serde(default)]
    pub total_done: u64,
    #[serde(default)]
    pub num_peers: u32,
    #[serde(default)]
    pub num_seeds: u32,
    #[serde(default)]
    pub is_finished: bool,
    #[serde(default)]
    pub deletion_pending: bool,
    #[serde(default)]
    pub moving: bool,
    #[serde(default)]
    pub moving_to: String,
    #[serde(default)]
    pub download_location: String,
    #[serde(default)]
    pub move_completed: bool,
    #[serde(default)]
    pub move_completed_path: String,
    #[serde(default)]
    pub pause_reason: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub recovery_paths: Vec<String>,
    #[serde(default)]
    pub recovery_metadata_fetching: bool,
    #[serde(default)]
    pub recovery_metadata_error: String,
    #[serde(default)]
    pub ratio: f64,
    #[serde(default)]
    pub total_payload_download: u64,
    #[serde(default)]
    pub total_payload_upload: u64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub poster: String,
}

impl TorrentItem {
    pub fn is_transferring(&self) -> bool {
        self.download_payload_rate > 0 || self.upload_payload_rate > 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct TorrentListData {
    #[serde(default)]
    pub items: Vec<TorrentItem>,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ActionMessageData {
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretAction {
    Keep,
    Replace,
    Clear,
}

impl SecretAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Replace => "replace",
            Self::Clear => "clear",
        }
    }
}

/// Validates that `origin` is strictly `http://127.0.0.1:<port>` and normalizes without trailing slash.
pub fn validate_desktop_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed.strip_prefix("http://127.0.0.1:")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = rest.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("http://127.0.0.1:{port}"))
}

fn is_valid_torrent_id(id: &str) -> bool {
    (id.len() == 40 || id.len() == 64) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Checks whether `(method, path)` is permitted by the desktop API allowlist.
pub fn is_allowed_request(method: &str, path: &str) -> bool {
    if method == "GET" {
        if let Some(offset) = path.strip_prefix("/downloads?offset=") {
            return !offset.is_empty() && offset.bytes().all(|b| b.is_ascii_digit());
        }
        if let Some(torrent_id) = path.strip_prefix("/downloads/poster?torrentId=") {
            return is_valid_torrent_id(torrent_id);
        }
    }
    matches!(
        (method, path),
        ("GET", "/status")
            | ("GET", "/downloads")
            | ("POST", "/downloads/pause")
            | ("POST", "/downloads/resume")
            | ("POST", "/downloads/move")
            | ("POST", "/downloads/remove")
            | ("POST", "/downloads/recover-storage")
            | ("GET" | "POST", "/options")
            | ("GET", "/media-libraries")
            | ("GET", "/devices")
            | ("POST", "/devices/revoke")
            | ("GET", "/invites")
            | ("POST", "/invites/revoke")
            | ("GET" | "POST", "/integrations")
            | ("POST", "/integrations/test")
    )
}

/// Executes an allowlisted JSON API request against the local Couch Cue server.
pub fn request_json(
    desktop_origin: &str,
    pairing_code: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<Value, String> {
    if !is_allowed_request(method, path) {
        return Err("Unsupported desktop request.".to_string());
    }
    let origin = validate_desktop_origin(desktop_origin)
        .ok_or_else(|| "Couch Cue is not ready.".to_string())?;
    if pairing_code.trim().is_empty() {
        return Err("Couch Cue is not ready.".to_string());
    }

    let timeout = if path == "/integrations/test" {
        Duration::from_secs(45)
    } else {
        Duration::from_secs(15)
    };
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let url = format!("{origin}/api{path}");

    let response = match method {
        "GET" => agent
            .get(&url)
            .header("Content-Type", "application/json")
            .header("X-Pairing-Code", pairing_code)
            .call()
            .map_err(|e| format!("Request failed: {e}"))?,
        "POST" => agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("X-Pairing-Code", pairing_code)
            .send(body.unwrap_or("{}"))
            .map_err(|e| format!("Request failed: {e}"))?,
        _ => return Err("Unsupported desktop request.".to_string()),
    };

    let status = response.status().as_u16();
    let text = response
        .into_body()
        .read_to_string()
        .map_err(|e| format!("Could not read response: {e}"))?;
    let data: Value =
        serde_json::from_str(&text).map_err(|_| format!("Invalid server response ({status})."))?;
    if !(200..300).contains(&status) {
        let msg = data
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("Request failed ({status})."));
        return Err(msg);
    }
    Ok(data)
}

/// Fetches a cached poster image through the allowlisted local loopback server endpoint.
pub fn fetch_download_poster(
    desktop_origin: &str,
    pairing_code: &str,
    torrent_id: &str,
) -> Result<Vec<u8>, String> {
    const MAX_POSTER_BYTES: u64 = 2 * 1024 * 1024;
    let path = format!("/downloads/poster?torrentId={torrent_id}");
    if !is_allowed_request("GET", &path) {
        return Err("Unsupported desktop request.".to_string());
    }
    let origin = validate_desktop_origin(desktop_origin)
        .ok_or_else(|| "Couch Cue is not ready.".to_string())?;
    if pairing_code.trim().is_empty() {
        return Err("Couch Cue is not ready.".to_string());
    }

    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let url = format!("{origin}/api{path}");

    let response = agent
        .get(&url)
        .header("X-Pairing-Code", pairing_code)
        .call()
        .map_err(|e| format!("Poster request failed: {e}"))?;

    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("Poster unavailable ({status})."));
    }

    let bytes = response
        .into_body()
        .with_config()
        .limit(MAX_POSTER_BYTES)
        .read_to_vec()
        .map_err(|e| format!("Could not read poster: {e}"))?;
    if bytes.is_empty() {
        return Err("Poster response was empty.".to_string());
    }
    Ok(bytes)
}

pub fn fetch_options(origin: &str, code: &str) -> Result<OptionsData, String> {
    let val = request_json(origin, code, "GET", "/options", None)?;
    serde_json::from_value(val).map_err(|e| format!("Invalid options payload: {e}"))
}

pub fn save_options(origin: &str, code: &str, payload: &Value) -> Result<OptionsData, String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/options", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid options payload: {e}"))
}

pub fn fetch_media_libraries(origin: &str, code: &str) -> Result<MediaLibrariesData, String> {
    let val = request_json(origin, code, "GET", "/media-libraries", None)?;
    serde_json::from_value(val).map_err(|e| format!("Invalid media libraries payload: {e}"))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteItem {
    #[serde(default)]
    pub invite_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_seen_at: Option<String>,
}

pub fn fetch_devices(
    origin: &str,
    code: &str,
) -> Result<Vec<couch_core::device_auth::DeviceRecord>, String> {
    let mut data = request_json(origin, code, "GET", "/devices", None)?;
    serde_json::from_value(data["items"].take())
        .map_err(|_| "Could not read paired devices.".into())
}

pub fn revoke_device(origin: &str, code: &str, id: &str) -> Result<(), String> {
    let body = json!({"deviceId":id}).to_string();
    request_json(origin, code, "POST", "/devices/revoke", Some(&body))?;
    Ok(())
}

/// Formats a server timestamp in this computer's time zone, or returns it unchanged if unreadable.
pub fn format_timestamp(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw).map_or_else(
        |_| raw.to_string(),
        |at| {
            at.with_timezone(&chrono::Local)
                .format("%b %-d, %Y, %-I:%M %p")
                .to_string()
        },
    )
}

pub fn fetch_invites(origin: &str, code: &str) -> Result<Vec<InviteItem>, String> {
    let mut data = request_json(origin, code, "GET", "/invites", None)?;
    serde_json::from_value(data["items"].take())
        .map_err(|_| "Could not read suggestion links.".into())
}

pub fn revoke_invite(origin: &str, code: &str, id: &str) -> Result<(), String> {
    let body = json!({"inviteId":id}).to_string();
    request_json(origin, code, "POST", "/invites/revoke", Some(&body))?;
    Ok(())
}

pub fn fetch_integrations(origin: &str, code: &str) -> Result<IntegrationsData, String> {
    let val = request_json(origin, code, "GET", "/integrations", None)?;
    serde_json::from_value(val).map_err(|e| format!("Invalid integrations payload: {e}"))
}

pub fn save_integrations(
    origin: &str,
    code: &str,
    payload: &Value,
) -> Result<IntegrationsData, String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/integrations", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid integrations payload: {e}"))
}

pub fn test_integration(
    origin: &str,
    code: &str,
    provider: &str,
) -> Result<IntegrationTestResult, String> {
    let body =
        serde_json::to_string(&json!({ "provider": provider })).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/integrations/test", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid test payload: {e}"))
}

pub fn fetch_status(origin: &str, code: &str) -> Result<ServerStatusData, String> {
    let val = request_json(origin, code, "GET", "/status", None)?;
    serde_json::from_value(val).map_err(|e| format!("Invalid status payload: {e}"))
}

pub fn fetch_all_downloads(origin: &str, code: &str) -> Result<Vec<TorrentItem>, String> {
    collect_downloads_pages(|offset| {
        let path = format!("/downloads?offset={offset}");
        let val = request_json(origin, code, "GET", &path, None)?;
        serde_json::from_value(val).map_err(|e| format!("Invalid downloads payload: {e}"))
    })
}

/// Collects paginated `/downloads` pages until the server's advertised `total` is reached.
/// Deduplicates by `torrent_id` keeping the latest record (matching the web UI), and returns
/// an explicit error if the server stops making progress before `total` is reached.
pub fn collect_downloads_pages(
    mut fetch_page: impl FnMut(usize) -> Result<TorrentListData, String>,
) -> Result<Vec<TorrentItem>, String> {
    const MAX_PAGES: usize = 10_000;
    let mut offset = 0usize;
    let mut all: Vec<TorrentItem> = Vec::new();
    let mut index_by_id: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    for _ in 0..MAX_PAGES {
        let page = fetch_page(offset)?;
        let count = page.items.len();
        for item in page.items {
            if let Some(&idx) = index_by_id.get(&item.torrent_id) {
                all[idx] = item;
            } else {
                let idx = all.len();
                index_by_id.insert(item.torrent_id.clone(), idx);
                all.push(item);
            }
        }
        offset = offset.saturating_add(count);
        if offset >= page.total {
            return Ok(all);
        }
        if count == 0 {
            return Err("Incomplete downloads list received from server.".to_string());
        }
    }

    Err("Too many download pages returned by server.".to_string())
}

pub fn pause_or_resume_download(
    origin: &str,
    code: &str,
    torrent_id: &str,
    resume: bool,
) -> Result<ActionMessageData, String> {
    let path = if resume {
        "/downloads/resume"
    } else {
        "/downloads/pause"
    };
    let body =
        serde_json::to_string(&json!({ "torrentId": torrent_id })).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", path, Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid download action response: {e}"))
}

pub fn remove_download(
    origin: &str,
    code: &str,
    torrent_id: &str,
    delete_files: bool,
) -> Result<ActionMessageData, String> {
    let payload = if delete_files {
        json!({ "torrentId": torrent_id, "deleteFiles": true })
    } else {
        json!({ "torrentId": torrent_id })
    };
    let body = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/downloads/remove", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid remove response: {e}"))
}

pub fn move_download(
    origin: &str,
    code: &str,
    torrent_id: &str,
    folder: &str,
    custom_destination: Option<&str>,
) -> Result<ActionMessageData, String> {
    let payload = if folder == "custom" {
        json!({
            "torrentId": torrent_id,
            "folder": "custom",
            "destination": custom_destination.unwrap_or(""),
        })
    } else {
        json!({
            "torrentId": torrent_id,
            "folder": folder,
        })
    };
    let body = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/downloads/move", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid move response: {e}"))
}

pub fn recover_storage(
    origin: &str,
    code: &str,
    torrent_id: &str,
    choice: &str,
) -> Result<ActionMessageData, String> {
    let body = serde_json::to_string(&json!({
        "torrentId": torrent_id,
        "choice": choice,
    }))
    .map_err(|e| e.to_string())?;
    let val = request_json(
        origin,
        code,
        "POST",
        "/downloads/recover-storage",
        Some(&body),
    )?;
    serde_json::from_value(val).map_err(|e| format!("Invalid recovery response: {e}"))
}

/// Formats a byte count into a compact human-readable label (`0 B`, `1.2 KB`, `45.3 MB`, `2.4 GB`).
pub fn format_bytes(value: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut n = value as f64;
    let mut unit = 0usize;
    while n >= 1024.0 && unit + 1 < UNITS.len() {
        n /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} B")
    } else {
        format!("{n:.1} {}", UNITS[unit])
    }
}

/// Formats remaining download seconds into a compact ETA string (`12 min`, `1h 24m`, `2d 3h`).
pub fn format_eta(seconds: Option<u64>) -> String {
    let Some(sec) = seconds.filter(|&s| s > 0) else {
        return "—".to_string();
    };
    let minutes = sec.div_ceil(60);
    if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 1440 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else {
        format!("{}d {}h", minutes / 1440, (minutes % 1440) / 60)
    }
}

/// Formats a torrent `pause_reason` code into a user-facing description.
pub fn format_pause_reason(reason: &str) -> Option<String> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = match trimmed {
        "manual" => "Paused by you.".to_string(),
        "ratio" | "ratio_reached" => "Target share ratio reached.".to_string(),
        "seeding_stopped" => return None,
        other => other.replace('_', " "),
    };
    if trimmed.to_ascii_lowercase().contains("ratio") {
        Some(format!(
            "{base} · Resume to continue sharing beyond the target ratio."
        ))
    } else {
        Some(base)
    }
}

fn secret_payload(action: SecretAction, value: &str) -> Value {
    match action {
        SecretAction::Replace => json!({ "action": "replace", "value": value }),
        other => json!({ "action": other.as_str() }),
    }
}

/// Builds the TMDB-only `/api/integrations` payload, leaving Prowlarr settings untouched.
pub fn build_tmdb_payload(env_controlled: &[String], action: SecretAction, value: &str) -> Value {
    if env_controlled.iter().any(|f| f == "tmdbReadAccessToken") {
        return json!({});
    }
    json!({ "tmdbReadAccessToken": secret_payload(action, value) })
}

/// Validates and builds the Prowlarr-only `/api/integrations` payload matching `FolderOptions.jsx`.
pub fn build_prowlarr_payload(
    env_controlled: &[String],
    prowlarr_url: &str,
    indexer_ids_raw: &str,
    redirect_hosts_raw: &str,
    prowlarr_key_action: SecretAction,
    prowlarr_key_value: &str,
) -> Result<Value, String> {
    let mut indexer_ids: Vec<i64> = Vec::new();
    let trimmed_ids = indexer_ids_raw.trim();
    if !trimmed_ids.is_empty() {
        for part in trimmed_ids.split(',') {
            let p = part.trim();
            if p.is_empty() || p.starts_with('0') || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Enter valid positive indexer IDs separated by commas.".to_string());
            }
            let id: i64 = p
                .parse()
                .ok()
                .filter(|&n| n >= 1 && n <= 9_007_199_254_740_991)
                .ok_or_else(|| {
                    "Enter valid positive indexer IDs separated by commas.".to_string()
                })?;
            indexer_ids.push(id);
        }
        if indexer_ids.len() > 100 {
            return Err("Enter valid positive indexer IDs separated by commas.".to_string());
        }
    }

    let redirect_hosts: Vec<String> = if redirect_hosts_raw.trim().is_empty() {
        Vec::new()
    } else {
        redirect_hosts_raw
            .split(',')
            .map(|h| h.trim().to_string())
            .collect()
    };

    let controlled = |field: &str| env_controlled.iter().any(|f| f == field);

    let mut obj = Map::new();
    obj.insert("prowlarrIndexerIds".to_string(), json!(indexer_ids));
    obj.insert("prowlarrRedirectHosts".to_string(), json!(redirect_hosts));
    if !controlled("prowlarrUrl") {
        obj.insert("prowlarrUrl".to_string(), json!(prowlarr_url.trim()));
    }
    if !controlled("prowlarrApiKey") {
        obj.insert(
            "prowlarrApiKey".to_string(),
            secret_payload(prowlarr_key_action, prowlarr_key_value),
        );
    }

    Ok(Value::Object(obj))
}

/// Builds the folder-only `/api/options` payload, leaving transfer settings untouched.
pub fn build_folders_payload(
    download_folder: &str,
    movies_folder: &str,
    tv_folder: &str,
) -> Result<Value, String> {
    if download_folder.trim().is_empty() {
        return Err("Choose a download folder.".to_string());
    }
    Ok(json!({
        "downloadFolder": download_folder,
        "moviesFolder": movies_folder,
        "tvFolder": tv_folder,
    }))
}

/// Validates the transfer fields and builds a payload that leaves folder locations untouched.
pub fn build_limits_payload(
    download_limit_raw: &str,
    upload_limit_raw: &str,
    max_downloads_raw: &str,
    seeding_mode: &str,
    seed_ratio_raw: &str,
) -> Result<Value, String> {
    let parse_int = |raw: &str, min: i64, max: i64| -> Result<i64, String> {
        raw.trim()
            .parse::<i64>()
            .ok()
            .filter(|v| (min..=max).contains(v))
            .ok_or_else(|| "Enter whole numbers: speed limits must be between 0 and 2,097,151 KiB/s, and simultaneous downloads between 1 and 100.".to_string())
    };
    let download_limit = parse_int(download_limit_raw, 0, 2_097_151)?;
    let upload_limit = parse_int(upload_limit_raw, 0, 2_097_151)?;
    let max_downloads = parse_int(max_downloads_raw, 1, 100)?;
    let seed_ratio = seed_ratio_raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1000.0)
        .ok_or_else(|| {
            "The share ratio must be greater than zero and no more than 1,000.".to_string()
        })?;
    Ok(json!({
        "downloadLimitKiB": download_limit,
        "uploadLimitKiB": upload_limit,
        "maxDownloads": max_downloads,
        "seedingMode": seeding_mode,
        "seedRatio": seed_ratio,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Movie,
    Tv,
    Media,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedRelease {
    pub title: String,
    pub raw: String,
    pub has_raw_release: bool,
    pub media_kind: MediaKind,
    pub quality: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferDestination {
    pub primary: String,
    pub staging: String,
}

fn clean_release_token(tok: &str) -> &str {
    tok.trim_start_matches(['[', '('])
        .trim_end_matches([']', ')'])
}

fn is_year_token(tok: &str) -> bool {
    tok.len() == 4
        && tok.bytes().all(|b| b.is_ascii_digit())
        && (tok.starts_with("19") || tok.starts_with("20"))
}

fn is_release_tag(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "2160p"
            | "1080p"
            | "1080i"
            | "720p"
            | "576p"
            | "480p"
            | "4k"
            | "uhd"
            | "bluray"
            | "blu-ray"
            | "bdrip"
            | "brrip"
            | "web-dl"
            | "webdl"
            | "webrip"
            | "web"
            | "hdtv"
            | "dvdrip"
            | "remux"
            | "hdr10"
            | "hdr10+"
            | "hdr"
            | "dv"
            | "dovi"
            | "sdr"
            | "x264"
            | "x265"
            | "h264"
            | "h265"
            | "hevc"
            | "avc"
            | "av1"
            | "xvid"
            | "ac3"
            | "eac3"
            | "dts"
            | "dts-hd"
            | "truehd"
            | "atmos"
            | "flac"
            | "mp3"
            | "10bit"
            | "8bit"
            | "proper"
            | "repack"
            | "internal"
            | "extended"
            | "unrated"
            | "directors"
            | "theatrical"
            | "imax"
            | "complete"
            | "nf"
            | "amzn"
            | "atvp"
            | "dsnp"
            | "hmax"
            | "pcok"
            | "hulu"
            | "yify"
            | "yts"
            | "rarbg"
            | "eztv"
            | "ettv"
            | "tgx"
            | "qxr"
            | "sparks"
            | "ntb"
            | "flux"
            | "rovers"
    ) {
        return true;
    }
    for prefix in ["aac", "ddp", "dd"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && rest.bytes().any(|b| b.is_ascii_digit())
            {
                return true;
            }
        }
    }
    false
}

fn parse_season_at(tokens: &[&str], idx: usize) -> Option<String> {
    let tok = clean_release_token(*tokens.get(idx)?);
    let lower = tok.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('s') {
        if let Some((s_part, e_part)) = rest.split_once('e') {
            if (1..=2).contains(&s_part.len())
                && s_part.bytes().all(|b| b.is_ascii_digit())
                && !e_part.is_empty()
                && e_part
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'-' || b == b'e')
            {
                return Some(tok.to_ascii_uppercase());
            }
        } else if (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = rest.parse::<u32>() {
                return Some(format!("Season {n}"));
            }
        }
    }
    if lower == "season" {
        if let Some(next) = tokens.get(idx + 1).map(|t| clean_release_token(t)) {
            if (1..=2).contains(&next.len()) && next.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(n) = next.parse::<u32>() {
                    return Some(format!("Season {n}"));
                }
            }
        }
    }
    None
}

fn is_tag_at(tokens: &[&str], idx: usize) -> bool {
    let Some(raw) = tokens.get(idx) else {
        return false;
    };
    let tok = clean_release_token(raw);
    if is_release_tag(tok) {
        return true;
    }
    if tok.eq_ignore_ascii_case("h") {
        if let Some(next) = tokens.get(idx + 1).map(|t| clean_release_token(t)) {
            if next == "264" || next == "265" {
                return true;
            }
        }
    }
    false
}

fn detect_quality(tokens: &[&str]) -> Option<&'static str> {
    for raw in tokens {
        for part in clean_release_token(raw).split('-') {
            let p = clean_release_token(part).to_ascii_lowercase();
            match p.as_str() {
                "2160p" | "4k" | "uhd" => return Some("4K"),
                "1080p" | "1080i" => return Some("1080p"),
                "720p" => return Some("720p"),
                "480p" | "576p" => return Some("SD"),
                _ => {}
            }
        }
    }
    None
}

pub fn parse_release_name(raw_name: &str, kind: &str) -> ParsedRelease {
    let raw = raw_name.trim();
    let explicit_kind = match kind {
        "movie" => Some(MediaKind::Movie),
        "tv" => Some(MediaKind::Tv),
        _ => None,
    };
    if raw.is_empty() {
        return ParsedRelease {
            title: "Waiting for metadata…".to_string(),
            raw: String::new(),
            has_raw_release: false,
            media_kind: explicit_kind.unwrap_or(MediaKind::Media),
            quality: None,
        };
    }

    let has_delimiters = raw.contains('.') || raw.contains('_');
    let tokens: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_')
        .filter(|s| !s.is_empty())
        .collect();
    let quality = detect_quality(&tokens);

    let mut cut = tokens.len();
    let mut season_label: Option<String> = None;
    let mut year: Option<String> = None;

    for i in 0..tokens.len() {
        if let Some(season) = parse_season_at(&tokens, i) {
            season_label = Some(season);
            cut = i;
            break;
        }
        if i > 0 && is_tag_at(&tokens, i) {
            cut = i;
            break;
        }
        let tok = clean_release_token(tokens[i]);
        if i > 0 && is_year_token(tok) {
            let next_is_signal = if i == tokens.len() - 1 {
                has_delimiters
            } else {
                is_tag_at(&tokens, i + 1)
                    || parse_season_at(&tokens, i + 1).is_some()
                    || tokens[i].starts_with('(')
                    || tokens[i].starts_with('[')
            };
            if next_is_signal {
                year = Some(tok.to_string());
                cut = i;
                break;
            }
        }
    }

    let prefix = tokens[..cut]
        .join(" ")
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | ':' | '(' | '['))
        .trim()
        .to_string();

    let title = if let Some(season) = &season_label {
        if prefix.is_empty() {
            season.clone()
        } else {
            format!("{prefix} — {season}")
        }
    } else if let Some(yr) = &year {
        if prefix.is_empty() {
            yr.clone()
        } else {
            format!("{prefix} ({yr})")
        }
    } else if cut < tokens.len() && !prefix.is_empty() {
        prefix
    } else if has_delimiters {
        let joined = tokens.join(" ");
        if joined.is_empty() {
            raw.to_string()
        } else {
            joined
        }
    } else {
        raw.to_string()
    };

    let media_kind = explicit_kind.unwrap_or_else(|| {
        if season_label.is_some() {
            MediaKind::Tv
        } else if year.is_some() || quality.is_some() {
            MediaKind::Movie
        } else {
            MediaKind::Media
        }
    });
    let has_raw_release = title != raw;

    ParsedRelease {
        title,
        raw: raw.to_string(),
        has_raw_release,
        media_kind,
        quality,
    }
}

pub fn transfer_destination(t: &TorrentItem) -> TransferDestination {
    if t.moving {
        let dest = if t.moving_to.is_empty() {
            "selected folder"
        } else {
            t.moving_to.as_str()
        };
        return TransferDestination {
            primary: format!("Moving to {dest}…"),
            staging: String::new(),
        };
    }
    let has_move_target = t.move_completed && !t.move_completed_path.is_empty();
    if !t.is_finished && has_move_target {
        let staging =
            if !t.download_location.is_empty() && t.download_location != t.move_completed_path {
                t.download_location.clone()
            } else {
                String::new()
            };
        return TransferDestination {
            primary: format!("Transfers to {}", t.move_completed_path),
            staging,
        };
    }
    if !t.is_finished && !t.download_location.is_empty() {
        return TransferDestination {
            primary: format!("Transfers to {}", t.download_location),
            staging: String::new(),
        };
    }
    TransferDestination {
        primary: String::new(),
        staging: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_rejects_disallowed_endpoints_and_methods() {
        assert!(is_allowed_request("GET", "/status"));
        assert!(is_allowed_request("GET", "/downloads"));
        assert!(is_allowed_request("GET", "/downloads?offset=0"));
        assert!(is_allowed_request("GET", "/downloads?offset=100"));
        assert!(is_allowed_request("POST", "/downloads/pause"));
        assert!(is_allowed_request("POST", "/downloads/resume"));
        assert!(is_allowed_request("POST", "/downloads/move"));
        assert!(is_allowed_request("POST", "/downloads/remove"));
        assert!(is_allowed_request("POST", "/downloads/recover-storage"));
        assert!(is_allowed_request("GET", "/options"));
        assert!(is_allowed_request("POST", "/options"));
        assert!(is_allowed_request("GET", "/media-libraries"));
        assert!(is_allowed_request("GET", "/integrations"));
        assert!(is_allowed_request("POST", "/integrations"));
        assert!(is_allowed_request("POST", "/integrations/test"));

        for (path, method) in [
            ("/downloads", "POST"),
            ("/downloads/remove", "GET"),
            ("/downloads?offset=", "GET"),
            ("/downloads?offset=abc", "GET"),
            ("/downloads?other=1", "GET"),
            ("/selections", "POST"),
            ("/media-libraries", "POST"),
            ("/integrations/test", "GET"),
            ("/integrations", "DELETE"),
            ("/integrations?other=1", "GET"),
        ] {
            assert!(
                !is_allowed_request(method, path),
                "{method} {path} should be rejected"
            );
            assert!(request_json("http://127.0.0.1:8765", "123456", method, path, None).is_err());
        }
    }

    #[test]
    fn formats_bytes_eta_and_pause_reasons() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2_684_354_560), "2.5 GB");

        assert_eq!(format_eta(None), "—");
        assert_eq!(format_eta(Some(0)), "—");
        assert_eq!(format_eta(Some(30)), "1 min");
        assert_eq!(format_eta(Some(750)), "13 min");
        assert_eq!(format_eta(Some(5400)), "1h 30m");
        assert_eq!(format_eta(Some(90_000)), "1d 1h");

        assert_eq!(format_pause_reason(""), None);
        assert_eq!(
            format_pause_reason("manual").as_deref(),
            Some("Paused by you.")
        );
        assert_eq!(
            format_pause_reason("ratio").as_deref(),
            Some(
                "Target share ratio reached. · Resume to continue sharing beyond the target ratio."
            )
        );
        assert_eq!(format_pause_reason("seeding_stopped"), None);
    }

    #[test]
    fn pagination_prefers_latest_duplicate_and_rejects_truncation() {
        let mut calls = 0usize;
        let items = collect_downloads_pages(|offset| {
            calls += 1;
            match offset {
                0 => Ok(TorrentListData {
                    items: vec![
                        TorrentItem {
                            torrent_id: "aaa".to_string(),
                            name: "Old".to_string(),
                            progress: 10.0,
                            ..Default::default()
                        },
                        TorrentItem {
                            torrent_id: "bbb".to_string(),
                            name: "Second".to_string(),
                            progress: 50.0,
                            ..Default::default()
                        },
                    ],
                    total: 3,
                    limit: 2,
                    offset: 0,
                }),
                2 => Ok(TorrentListData {
                    items: vec![TorrentItem {
                        torrent_id: "aaa".to_string(),
                        name: "Updated".to_string(),
                        progress: 25.0,
                        ..Default::default()
                    }],
                    total: 3,
                    limit: 2,
                    offset: 2,
                }),
                other => panic!("unexpected offset {other}"),
            }
        })
        .expect("complete pagination");
        assert_eq!(calls, 2);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].torrent_id, "aaa");
        assert_eq!(items[0].name, "Updated");
        assert!((items[0].progress - 25.0).abs() < 1e-6);
        assert_eq!(items[1].torrent_id, "bbb");

        // Server advertising total > 0 but returning empty page must error instead of truncating.
        let err = collect_downloads_pages(|_| {
            Ok(TorrentListData {
                items: vec![],
                total: 5,
                limit: 100,
                offset: 0,
            })
        })
        .unwrap_err();
        assert!(err.contains("Incomplete"));
    }

    #[test]
    fn validates_desktop_origin_strictly() {
        assert_eq!(
            validate_desktop_origin("http://127.0.0.1:8765/"),
            Some("http://127.0.0.1:8765".to_string())
        );
        assert_eq!(validate_desktop_origin("http://localhost:8765"), None);
        assert_eq!(validate_desktop_origin("https://127.0.0.1:8765"), None);
        assert_eq!(validate_desktop_origin("http://192.168.1.5:8765"), None);
        assert_eq!(validate_desktop_origin("http://127.0.0.1:0"), None);
    }

    #[test]
    fn integration_payloads_are_scoped_and_respect_env_controlled() {
        let val = build_prowlarr_payload(
            &["prowlarrUrl".to_string()],
            "http://localhost:9696",
            "4, 12",
            "",
            SecretAction::Replace,
            "fixture-key",
        )
        .expect("valid payload");
        assert_eq!(
            val,
            json!({
                "prowlarrIndexerIds": [4, 12],
                "prowlarrRedirectHosts": [],
                "prowlarrApiKey": { "action": "replace", "value": "fixture-key" },
            })
        );
        assert!(build_prowlarr_payload(&[], "", "0, 5", "", SecretAction::Keep, "").is_err());

        assert_eq!(
            build_tmdb_payload(&[], SecretAction::Clear, ""),
            json!({ "tmdbReadAccessToken": { "action": "clear" } })
        );
        assert_eq!(
            build_tmdb_payload(&["tmdbReadAccessToken".to_string()], SecretAction::Keep, ""),
            json!({})
        );
    }

    #[test]
    fn options_payloads_are_scoped_and_validated() {
        assert_eq!(
            build_folders_payload("C:\\Downloads", "", "D:\\TV").unwrap(),
            json!({ "downloadFolder": "C:\\Downloads", "moviesFolder": "", "tvFolder": "D:\\TV" })
        );
        assert!(build_folders_payload(" ", "", "").is_err());

        assert_eq!(
            build_limits_payload("0", "500", "7", "ratio", "1.5").unwrap(),
            json!({
                "downloadLimitKiB": 0,
                "uploadLimitKiB": 500,
                "maxDownloads": 7,
                "seedingMode": "ratio",
                "seedRatio": 1.5,
            })
        );
        assert!(build_limits_payload("0", "0", "0", "ratio", "1").is_err());
        assert!(build_limits_payload("0", "0", "3", "ratio", "0").is_err());
    }

    #[test]
    fn parses_release_names_and_transfer_destinations() {
        let movie = parse_release_name(
            "Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.H.265",
            "movie",
        );
        assert_eq!(movie.title, "Dune Part Two (2024)");
        assert_eq!(movie.quality, Some("4K"));
        assert_eq!(movie.media_kind, MediaKind::Movie);
        assert!(movie.has_raw_release);

        let tv = parse_release_name("Severance.S02.1080p.WEB-DL.DDP5.1", "tv");
        assert_eq!(tv.title, "Severance — Season 2");
        assert_eq!(tv.quality, Some("1080p"));
        assert_eq!(tv.media_kind, MediaKind::Tv);
        assert!(tv.has_raw_release);

        let ep = parse_release_name("The.Bear.S03E04.720p.WEB-DL", "");
        assert_eq!(ep.title, "The Bear — S03E04");
        assert_eq!(ep.quality, Some("720p"));
        assert_eq!(ep.media_kind, MediaKind::Tv);

        let clean = parse_release_name("Keep this movie", "");
        assert_eq!(clean.title, "Keep this movie");
        assert_eq!(clean.quality, None);
        assert!(!clean.has_raw_release);

        let odyssey = parse_release_name("2001.A.Space.Odyssey.1968.2160p.BluRay", "movie");
        assert_eq!(odyssey.title, "2001 A Space Odyssey (1968)");
        assert_eq!(odyssey.quality, Some("4K"));

        let active = TorrentItem {
            is_finished: false,
            download_location: r"C:\Staging\aaaa".to_string(),
            move_completed: true,
            move_completed_path: r"D:\Media\Movies".to_string(),
            ..Default::default()
        };
        let dest = transfer_destination(&active);
        assert_eq!(dest.primary, r"Transfers to D:\Media\Movies");
        assert_eq!(dest.staging, r"C:\Staging\aaaa");

        let finished = TorrentItem {
            is_finished: true,
            download_location: r"D:\Media\Movies".to_string(),
            move_completed: true,
            move_completed_path: r"D:\Media\Movies".to_string(),
            ..Default::default()
        };
        let dest_done = transfer_destination(&finished);
        assert!(dest_done.primary.is_empty());
        assert!(dest_done.staging.is_empty());
    }
}
