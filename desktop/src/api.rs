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

/// Checks whether `(method, path)` is permitted by the desktop settings allowlist.
pub fn is_allowed_request(method: &str, path: &str) -> bool {
    matches!(
        (method, path),
        ("GET" | "POST", "/options")
            | ("GET", "/media-libraries")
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
    let data: Value = serde_json::from_str(&text)
        .map_err(|_| format!("Invalid server response ({status})."))?;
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

pub fn fetch_options(origin: &str, code: &str) -> Result<OptionsData, String> {
    let val = request_json(origin, code, "GET", "/options", None)?;
    serde_json::from_value(val).map_err(|e| format!("Invalid options payload: {e}"))
}

pub fn save_options(origin: &str, code: &str, payload: &OptionsData) -> Result<OptionsData, String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/options", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid options payload: {e}"))
}

pub fn fetch_media_libraries(origin: &str, code: &str) -> Result<MediaLibrariesData, String> {
    let val = request_json(origin, code, "GET", "/media-libraries", None)?;
    serde_json::from_value(val).map_err(|e| format!("Invalid media libraries payload: {e}"))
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
    let body = serde_json::to_string(&json!({ "provider": provider })).map_err(|e| e.to_string())?;
    let val = request_json(origin, code, "POST", "/integrations/test", Some(&body))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid test payload: {e}"))
}

/// Validates and constructs the `/api/integrations` POST payload matching `IntegrationSettings.jsx`.
pub fn build_integrations_payload(
    env_controlled: &[String],
    release_provider: &str,
    prowlarr_url: &str,
    indexer_ids_raw: &str,
    redirect_hosts_raw: &str,
    prowlarr_key_action: SecretAction,
    prowlarr_key_value: &str,
    tmdb_action: SecretAction,
    tmdb_value: &str,
) -> Result<Value, String> {
    let mut indexer_ids: Vec<i64> = Vec::new();
    let trimmed_ids = indexer_ids_raw.trim();
    if !trimmed_ids.is_empty() {
        for part in trimmed_ids.split(',') {
            let p = part.trim();
            if p.is_empty()
                || p.starts_with('0')
                || !p.bytes().all(|b| b.is_ascii_digit())
            {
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
    obj.insert("releaseProvider".to_string(), json!(release_provider));
    if !controlled("prowlarrUrl") {
        obj.insert("prowlarrUrl".to_string(), json!(prowlarr_url.trim()));
    }
    if !controlled("prowlarrApiKey") {
        let secret = match prowlarr_key_action {
            SecretAction::Replace => {
                json!({ "action": "replace", "value": prowlarr_key_value })
            }
            other => json!({ "action": other.as_str() }),
        };
        obj.insert("prowlarrApiKey".to_string(), secret);
    }
    if !controlled("tmdbReadAccessToken") {
        let secret = match tmdb_action {
            SecretAction::Replace => {
                json!({ "action": "replace", "value": tmdb_value })
            }
            other => json!({ "action": other.as_str() }),
        };
        obj.insert("tmdbReadAccessToken".to_string(), secret);
    }

    Ok(Value::Object(obj))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionsErrorTab {
    Folders,
    Downloads,
}

/// Validates Folder & Download fields matching `FolderOptions.jsx`.
pub fn validate_options_form(
    download_folder: &str,
    movies_folder: &str,
    tv_folder: &str,
    download_limit_raw: &str,
    upload_limit_raw: &str,
    max_downloads_raw: &str,
    seeding_mode: &str,
    seed_ratio_raw: &str,
) -> Result<OptionsData, (OptionsErrorTab, String)> {
    let parse_int = |raw: &str, min: i64, max: i64| -> Result<i64, (OptionsErrorTab, String)> {
        let t = raw.trim();
        let val = t.parse::<i64>().ok().filter(|&v| v >= min && v <= max);
        val.ok_or_else(|| {
            (
                OptionsErrorTab::Downloads,
                "Enter whole numbers: speed limits must be between 0 and 2,097,151 KiB/s, and simultaneous downloads between 1 and 100.".to_string(),
            )
        })
    };

    let download_limit_ki_b = parse_int(download_limit_raw, 0, 2_097_151)?;
    let upload_limit_ki_b = parse_int(upload_limit_raw, 0, 2_097_151)?;
    let max_downloads = parse_int(max_downloads_raw, 1, 100)?;

    let seed_ratio: f64 = seed_ratio_raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1000.0)
        .ok_or_else(|| {
            (
                OptionsErrorTab::Downloads,
                "The share ratio must be greater than zero and no more than 1,000.".to_string(),
            )
        })?;

    if download_folder.trim().is_empty() {
        return Err((
            OptionsErrorTab::Folders,
            "Choose a download folder.".to_string(),
        ));
    }

    Ok(OptionsData {
        tv_folder: tv_folder.to_string(),
        movies_folder: movies_folder.to_string(),
        download_folder: download_folder.to_string(),
        download_limit_ki_b,
        upload_limit_ki_b,
        max_downloads,
        seeding_mode: seeding_mode.to_string(),
        seed_ratio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_rejects_disallowed_endpoints_and_methods() {
        assert!(is_allowed_request("GET", "/options"));
        assert!(is_allowed_request("POST", "/options"));
        assert!(is_allowed_request("GET", "/media-libraries"));
        assert!(is_allowed_request("GET", "/integrations"));
        assert!(is_allowed_request("POST", "/integrations"));
        assert!(is_allowed_request("POST", "/integrations/test"));

        for (path, method) in [
            ("/downloads/remove", "POST"),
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
    fn validates_integrations_payload_and_respects_env_controlled() {
        let val = build_integrations_payload(
            &["prowlarrUrl".to_string()],
            "prowlarr",
            "http://localhost:9696",
            "4, 12",
            "",
            SecretAction::Replace,
            "fixture-key",
            SecretAction::Keep,
            "",
        )
        .expect("valid payload");
        assert!(val.get("prowlarrUrl").is_none());
        assert_eq!(val["releaseProvider"], "prowlarr");
        assert_eq!(val["prowlarrIndexerIds"], json!([4, 12]));
        assert_eq!(
            val["prowlarrApiKey"],
            json!({ "action": "replace", "value": "fixture-key" })
        );
        assert_eq!(val["tmdbReadAccessToken"], json!({ "action": "keep" }));

        assert!(
            build_integrations_payload(
                &[],
                "auto",
                "",
                "0, 5",
                "",
                SecretAction::Keep,
                "",
                SecretAction::Keep,
                "",
            )
            .is_err()
        );
    }

    #[test]
    fn validates_options_form_ranges_and_required_folder() {
        assert!(
            validate_options_form(
                "C:\\Downloads",
                "",
                "",
                "0",
                "0",
                "7",
                "ratio",
                "1.5",
            )
            .is_ok()
        );
        let (tab, _) =
            validate_options_form("", "", "", "0", "0", "3", "ratio", "1").unwrap_err();
        assert_eq!(tab, OptionsErrorTab::Folders);

        let (tab, _) = validate_options_form(
            "C:\\Downloads",
            "",
            "",
            "0",
            "0",
            "0",
            "ratio",
            "1",
        )
        .unwrap_err();
        assert_eq!(tab, OptionsErrorTab::Downloads);
    }
}
