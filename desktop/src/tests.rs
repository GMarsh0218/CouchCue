//! Headless Rune UI tests and live in-process Rust backend integration tests.

use std::fs;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use couch_core::ServerOptions;
use rune::{Env, Runtime};

use crate::api::{self, SecretAction};
use crate::backend::BackendProcess;
use crate::state::{AppState, DropdownId, SettingsTab, ViewTab};
use crate::view::{TITLEBAR_HEIGHT, TITLEBAR_HEIGHT_COMPACT, view};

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
    for dark in [false, true] {
        for (w, h, expected_header_h) in [
            (660.0f32, 780.0f32, TITLEBAR_HEIGHT),
            (520.0f32, 560.0f32, TITLEBAR_HEIGHT_COMPACT),
        ] {
            let mut rt = Runtime::new(AppState::default_scene(), view, (w, h), Env::new(dark, 1.0));
            rt.frame(0.0);

            let header = rt.presented("header").expect("header rect").0;
            let main = rt.presented("main-connect").expect("main-connect rect").0;
            let panel = rt.presented("connect-panel").expect("connect-panel rect").0;
            let footer = rt.presented("footer").expect("footer rect").0;
            assert!(
                (header[3] - expected_header_h).abs() <= 1.0,
                "header height mismatch for {w}x{h} (dark={dark}): header={header:?}, expected={expected_header_h}"
            );
            assert!(
                panel[1] >= main[1] - 1.0 && panel[1] + panel[3] <= main[1] + main[3] + 1.0,
                "connect panel overflows {w}x{h} (dark={dark}): panel={panel:?} main={main:?}"
            );
            assert!(
                footer[1] + footer[3] <= h + 1.0,
                "footer overflows {w}x{h} (dark={dark}): footer={footer:?}"
            );
            assert!(rt.find("qr-image").is_some());
            assert!(rt.find("connect-code").is_some());
            assert!(rt.find("open-pc-app").is_some());
        }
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
fn live_embedded_rust_backend_lifecycle_settings_and_graceful_shutdown() {
    let unique = format!(
        "couch-cue-rune-embedded-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let fixture = std::env::temp_dir().join(unique);
    let chosen_dir = fixture.join("chosen-downloads");
    fs::create_dir_all(fixture.join("dist")).unwrap();
    fs::create_dir_all(&chosen_dir).unwrap();
    fs::write(fixture.join("dist").join("index.html"), "<!doctype html>").unwrap();

    let opts = ServerOptions {
        root: fixture.clone(),
        data_dir: Some(fixture.join("data")),
        bind_host: "127.0.0.1".to_string(),
        port: 0,
        pairing_code: Some("123456".to_string()),
        phone_host: Some("192.0.2.10".to_string()),
        start_torrent_engine: true,
        isolated_torrent_engine: true,
    };

    let (tx, rx) = mpsc::channel();
    let backend = BackendProcess::start_with_options(opts, move |ev| {
        let _ = tx.send(ev);
    });

    let mut state = AppState::new(
        None,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while !(state.ready && !state.phone_link.is_empty() && state.qr_pixels.is_some()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for embedded Rust backend (error={})",
            state.error
        );
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
            state.apply_backend_event(ev);
        }
    }

    assert_eq!(state.code, "123456");
    assert!(state.phone_link.starts_with("http://192.0.2.10:"));
    assert!(state.qr_pixels.is_some());

    // Fetch & save integrations through the real loopback Axum API.
    let loaded = api::fetch_integrations(&state.desktop_origin, &state.code).unwrap();
    let payload = api::build_integrations_payload(
        &loaded.environment_controlled,
        "yts",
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
    assert_eq!(saved.release_provider, "yts");
    assert!(saved.prowlarr_api_key_set);

    // Save options (real folder + simultaneous downloads = 7) and verify persistence.
    let chosen_str = chosen_dir.to_string_lossy().into_owned();
    let form_opts = api::validate_options_form(
        &chosen_str,
        "",
        "",
        "0",
        "0",
        "7",
        "ratio",
        "1.5",
    )
    .unwrap();
    let saved_opts = api::save_options(&state.desktop_origin, &state.code, &form_opts).unwrap();
    assert_eq!(saved_opts.max_downloads, 7);
    assert!((saved_opts.seed_ratio - 1.5).abs() < 1e-6);

    // Media libraries endpoint returns cleanly.
    let _libs = api::fetch_media_libraries(&state.desktop_origin, &state.code).unwrap();

    // Graceful shutdown releases the port and torrent engine cleanly.
    backend.shutdown_graceful(Duration::from_secs(10));
    assert!(backend.is_stopped());

    let _ = fs::remove_dir_all(&fixture);
}
