//! Headless Rune UI tests and live mock Python backend integration tests.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{Env, Runtime};

use crate::api::{self, SecretAction};
use crate::backend::BackendProcess;
use crate::state::{AppState, DropdownId, SettingsTab, ViewTab};
use crate::view::view;

fn tap(rt: &mut Runtime<AppState>, key: &str, t: f64) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("expected element key `{key}` to be mounted"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(t);
}

#[test]
fn connect_screen_fits_standard_and_compact_viewports_without_overflow() {
    for (w, h) in [(660.0f32, 780.0f32), (520.0f32, 560.0f32)] {
        let mut rt = Runtime::new(AppState::default_scene(), view, (w, h), Env::new(false, 1.0));
        rt.frame(0.0);

        let main = rt.presented("main-connect").expect("main-connect rect").0;
        let panel = rt.presented("connect-panel").expect("connect-panel rect").0;
        let footer = rt.presented("footer").expect("footer rect").0;
        assert!(
            panel[1] >= main[1] - 1.0 && panel[1] + panel[3] <= main[1] + main[3] + 1.0,
            "connect panel overflows {w}x{h}: panel={panel:?} main={main:?}"
        );
        assert!(
            footer[1] + footer[3] <= h + 1.0,
            "footer overflows {w}x{h}: footer={footer:?}"
        );
        assert!(rt.find("qr-image").is_some());
        assert!(rt.find("connect-code").is_some());
        assert!(rt.find("open-pc-app").is_some());
    }
}

#[test]
fn connect_and_settings_navigation_and_dropdowns_work_headlessly() {
    let mut rt = Runtime::new(AppState::default_scene(), view, (660.0, 780.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Click phone link to copy -> status message updates.
    tap(&mut rt, "phone-link", 0.1);
    assert_eq!(rt.state.toast, "Phone link copied.");

    // Switch to Settings -> Connections tab.
    tap(&mut rt, "nav-settings", 0.2);
    assert_eq!(rt.state.view, ViewTab::Settings);
    assert_eq!(rt.state.settings_tab, SettingsTab::Connections);
    assert!(rt.find("integration-provider").is_some());

    // Open Release source dropdown and pick Prowlarr.
    tap(&mut rt, "integration-provider", 0.3);
    assert_eq!(rt.state.open_dropdown, Some(DropdownId::ReleaseProvider));
    tap(&mut rt, "integration-provider-opt-prowlarr", 0.4);
    assert_eq!(rt.state.connections.release_provider, "prowlarr");
    assert_eq!(rt.state.open_dropdown, None);

    // Choose Replace on Prowlarr API key -> secret input mounts.
    tap(&mut rt, "integration-prowlarrApiKey-action", 0.5);
    tap(&mut rt, "integration-prowlarrApiKey-action-opt-replace", 0.6);
    assert_eq!(rt.state.connections.prowlarr_key_action, SecretAction::Replace);
    assert!(rt.find("integration-prowlarrApiKey-input").is_some());

    // Saving clears the secret input and resets action to Keep.
    rt.update(|s, _| {
        s.connections.prowlarr_key_secret.replace_str("fixture-key");
        s.save_or_test_connections(Some("prowlarr"));
    });
    rt.frame(0.7);
    assert_eq!(rt.state.connections.prowlarr_key_action, SecretAction::Keep);
    assert!(rt.state.connections.prowlarr_key_secret.is_empty());
    assert!(rt.find("integration-prowlarrApiKey-input").is_none());

    // Switch through Folders, Downloads, and Credits tabs.
    tap(&mut rt, "settings-tab-folders", 0.8);
    assert_eq!(rt.state.settings_tab, SettingsTab::Folders);
    assert!(rt.find("downloadFolder").is_some());
    assert!(rt.find("browse-download").is_some());

    tap(&mut rt, "settings-tab-downloads", 0.9);
    assert_eq!(rt.state.settings_tab, SettingsTab::Downloads);
    assert!(rt.find("maxDownloads").is_some());
    assert!(rt.find("seedingMode").is_some());

    tap(&mut rt, "settings-tab-credits", 1.0);
    assert_eq!(rt.state.settings_tab, SettingsTab::Credits);
    assert!(rt.find("link-tmdb").is_some());
    assert!(rt.find("link-tvmaze").is_some());
}

#[test]
fn live_mock_backend_lifecycle_settings_and_graceful_shutdown() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .to_path_buf();
    let venv_python = if cfg!(windows) {
        repo_root.join(".venv").join("Scripts").join("python.exe")
    } else {
        repo_root.join(".venv").join("bin").join("python")
    };
    let python = std::env::var("COUCH_PYTHON")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| venv_python.is_file().then_some(venv_python));

    let Some(python_exe) = python else {
        // Skip only if no local Python runtime is installed.
        eprintln!("skipping live mock backend test: no local Python runtime found");
        return;
    };

    let unique = format!(
        "couch-cue-rune-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let fixture = std::env::temp_dir().join(unique);
    fs::create_dir_all(fixture.join("dist")).unwrap();
    fs::create_dir_all(fixture.join("scripts")).unwrap();
    fs::write(fixture.join("dist").join("index.html"), "<!doctype html>").unwrap();

    let mock_server = r#"
import json, sys, threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
options = dict(downloadFolder='C:\\Downloads', moviesFolder='', tvFolder='', downloadLimitKiB=0, uploadLimitKiB=0, maxDownloads=3, seedingMode='ratio', seedRatio=1)
integrations = dict(releaseProvider='auto', effectiveReleaseProvider='yts', prowlarrUrl='http://localhost:9696', prowlarrIndexerIds=[], prowlarrRedirectHosts=[], environmentControlled=['prowlarrUrl'], prowlarrConfigured=False, tmdbConfigured=False, prowlarrApiKeySet=False, tmdbReadAccessTokenSet=False)
events = []
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        assert self.headers.get('X-Pairing-Code') == '123456'
        self.send_response(200); self.end_headers()
        self.wfile.write(json.dumps(integrations if self.path == '/api/integrations' else options).encode())
    def do_POST(self):
        assert self.headers.get('X-Pairing-Code') == '123456'
        values = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        if self.path.startswith('/api/integrations'):
            events.append(dict(path=self.path, values=values))
            Path('integration-events.json').write_text(json.dumps(events))
            if self.path == '/api/integrations/test':
                self.send_response(200); self.end_headers()
                self.wfile.write(json.dumps(dict(version='2.0', indexers=[dict(id=4, name='Test indexer')], warnings=[])).encode())
                return
            for key, value in values.items():
                if key in ('prowlarrApiKey', 'tmdbReadAccessToken'):
                    if value['action'] != 'keep': integrations[key + 'Set'] = value['action'] == 'replace'
                else: integrations[key] = value
        else:
            options.update(values)
        self.do_GET()
    def log_message(self, *args): pass
server = HTTPServer(('127.0.0.1', 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
print('Pairing code: 123456', flush=True)
print(f'Desktop link: http://127.0.0.1:{server.server_port}', flush=True)
print('Phone link: http://192.0.2.10:8000/', flush=True)
print('Phone QR: ' + '1' * 441, flush=True)
for line in sys.stdin:
    if line.strip() == 'shutdown': break
server.shutdown()
Path('stopped.txt').write_text('graceful')
"#;
    fs::write(fixture.join("scripts").join("tray_server.py"), mock_server).unwrap();

    // Point COUCH_PYTHON to the resolved interpreter for this test fixture.
    unsafe {
        std::env::set_var("COUCH_PYTHON", &python_exe);
    }

    let (tx, rx) = mpsc::channel();
    let backend = BackendProcess::start(fixture.clone(), move |ev| {
        let _ = tx.send(ev);
    });

    let mut state = AppState::new(None, std::sync::Arc::new(std::sync::Mutex::new(None)));
    let deadline = Instant::now() + Duration::from_secs(15);
    while !(state.ready && !state.phone_link.is_empty() && state.qr_pixels.is_some()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for mock tray_server.py (error={})",
            state.error
        );
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
            state.apply_backend_event(ev);
        }
    }

    assert_eq!(state.code, "123456");
    assert_eq!(state.phone_link, "http://192.0.2.10:8000/");
    assert!(state.qr_pixels.is_some());

    // Fetch integrations and verify env-controlled prowlarrUrl.
    let loaded = api::fetch_integrations(&state.desktop_origin, &state.code).unwrap();
    assert_eq!(loaded.environment_controlled, vec!["prowlarrUrl"]);

    // Save + test Prowlarr integrations via the desktop API client.
    let payload = api::build_integrations_payload(
        &loaded.environment_controlled,
        "prowlarr",
        "http://localhost:9696",
        "4",
        "",
        SecretAction::Replace,
        "fixture-key",
        SecretAction::Keep,
        "",
    )
    .unwrap();
    let saved = api::save_integrations(&state.desktop_origin, &state.code, &payload).unwrap();
    assert_eq!(saved.release_provider, "prowlarr");
    assert!(saved.prowlarr_api_key_set);

    let test_res = api::test_integration(&state.desktop_origin, &state.code, "prowlarr").unwrap();
    assert_eq!(test_res.version.as_deref(), Some("2.0"));
    assert_eq!(test_res.indexers.len(), 1);
    assert_eq!(test_res.indexers[0].name, "Test indexer");
    assert_eq!(test_res.indexers[0].id, 4);

    // Save options (chosen folder + simultaneous downloads = 7).
    let opts = api::validate_options_form(
        r"C:\Chosen",
        "",
        "",
        "0",
        "0",
        "7",
        "ratio",
        "1",
    )
    .unwrap();
    let saved_opts = api::save_options(&state.desktop_origin, &state.code, &opts).unwrap();
    assert_eq!(saved_opts.download_folder, r"C:\Chosen");
    assert_eq!(saved_opts.max_downloads, 7);

    // Graceful shutdown writes `stopped.txt` with "graceful".
    backend.shutdown_graceful(Duration::from_secs(10));
    let stopped = fs::read_to_string(fixture.join("stopped.txt")).expect("stopped.txt written");
    assert_eq!(stopped, "graceful");

    let _ = fs::remove_dir_all(&fixture);
}
