//! Headless Rune UI tests and live in-process Rust backend integration tests.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use couch_core::ServerOptions;
use couch_core::server::PhoneHostDetector;
use rune::{Env, Runtime};

use crate::api::{self, SecretAction, ServerStatusData, TorrentItem};
use crate::backend::{BackendEvent, BackendProcess, PhoneWatch};
use crate::state::{
    AppState, ConfirmDownloadAction, ConnectionsScope, DropdownId, OptionsScope, SettingsTab,
    ThemePreference, ViewTab, validate_open_directory,
};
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
            (440.0f32, 540.0f32, TITLEBAR_HEIGHT_COMPACT),
            (420.0f32, 500.0f32, TITLEBAR_HEIGHT_COMPACT),
        ] {
            let mut rt = Runtime::new(AppState::default_scene(), view, (w, h), Env::new(dark, 1.0));
            rt.frame(0.0);

            let header = rt.presented("header").expect("header rect").0;
            let nav = rt.presented("nav").expect("nav rect").0;
            let main = rt.presented("main-connect").expect("main-connect rect").0;
            let panel = rt.presented("connect-panel").expect("connect-panel rect").0;
            let gear = rt.presented("nav-settings").expect("nav-settings rect").0;
            assert!(
                rt.find("footer").is_none(),
                "tray footer notice should be removed for {w}x{h} (dark={dark})"
            );
            assert!(
                (header[3] - expected_header_h).abs() <= 1.0,
                "header height mismatch for {w}x{h} (dark={dark}): header={header:?}, expected={expected_header_h}"
            );
            assert!(
                panel[1] >= main[1] - 1.0 && panel[1] + panel[3] <= main[1] + main[3] + 1.0,
                "connect panel overflows {w}x{h} (dark={dark}): panel={panel:?} main={main:?}"
            );
            assert!(
                main[1] + main[3] <= h + 1.0,
                "main-connect overflows {w}x{h} (dark={dark}): main={main:?}"
            );
            let inset = if w <= 460.0 { 16.0 } else { 24.0 };
            assert!(
                (gear[0] + gear[2] + inset - w).abs() <= 1.0
                    && gear[1] >= nav[1]
                    && gear[1] + gear[3] <= nav[1] + nav[3] + 1.0,
                "settings gear should align to the right of the nav at {w}x{h}: {gear:?} {nav:?}"
            );
            assert!(rt.find("qr-image").is_some());
            assert!(rt.find("connect-code").is_some());
            assert!(rt.find("open-pc-app").is_some());
        }
    }
}

#[test]
fn connect_and_settings_navigation_and_dropdowns_work_headlessly() {
    let mut rt = Runtime::new(
        AppState::default_scene(),
        view,
        (660.0, 1200.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    // Click phone link to copy -> status message updates.
    tap(&mut rt, "phone-link", 0.1);
    assert_eq!(rt.state.toast, "Link copied.");

    // Switch to Settings -> Root grouped list + overview strip.
    tap(&mut rt, "nav-settings", 0.2);
    assert_eq!(rt.state.view, ViewTab::Settings);
    assert_eq!(rt.state.settings_tab, SettingsTab::Root);
    assert!(rt.find("settings-overview").is_some());
    assert!(rt.find("integration-provider").is_some());

    // Open Release source dropdown on Root and pick Prowlarr.
    tap(&mut rt, "integration-provider", 0.3);
    assert_eq!(rt.state.open_dropdown, Some(DropdownId::ReleaseProvider));
    tap(&mut rt, "integration-provider-opt-prowlarr", 0.4);
    assert_eq!(rt.state.connections.release_provider, "prowlarr");
    assert_eq!(rt.state.open_dropdown, None);

    // Theme 3-way button switches Light, Dark, and back to System.
    assert_eq!(rt.state.theme_preference, ThemePreference::System);
    tap(&mut rt, "theme-opt-dark", 0.42);
    assert_eq!(rt.state.theme_preference, ThemePreference::Dark);
    assert!(rt.state.effective_dark(false));
    tap(&mut rt, "theme-opt-light", 0.44);
    assert_eq!(rt.state.theme_preference, ThemePreference::Light);
    assert!(!rt.state.effective_dark(true));
    tap(&mut rt, "theme-opt-system", 0.46);
    assert_eq!(rt.state.theme_preference, ThemePreference::System);

    // Drill into Prowlarr via list row; test masked Replace/Clear/Undo flow when a key is saved.
    rt.update(|s, _| {
        if let Some(snap) = s.connections.snapshot.as_mut() {
            snap.prowlarr_api_key_set = true;
        }
    });
    rt.frame(0.48);
    tap(&mut rt, "settings-row-prowlarr", 0.5);
    assert_eq!(rt.state.settings_tab, SettingsTab::Prowlarr);
    assert!(rt.find("settings-overview").is_some());
    tap(&mut rt, "prowlarr-key-clear", 0.52);
    assert_eq!(
        rt.state.connections.prowlarr_key_action,
        SecretAction::Clear
    );
    tap(&mut rt, "prowlarr-key-undo", 0.54);
    assert_eq!(rt.state.connections.prowlarr_key_action, SecretAction::Keep);
    tap(&mut rt, "prowlarr-key-replace", 0.55);
    assert_eq!(
        rt.state.connections.prowlarr_key_action,
        SecretAction::Replace
    );
    assert!(rt.find("integration-prowlarrApiKey-input").is_some());

    // Saving clears the secret input and resets action to Keep.
    rt.update(|s, _| {
        s.connections.prowlarr_key_secret.replace_str("fixture-key");
        s.save_connections(ConnectionsScope::Prowlarr, true);
    });
    rt.frame(0.7);
    assert_eq!(rt.state.connections.prowlarr_key_action, SecretAction::Keep);
    assert!(rt.state.connections.prowlarr_key_secret.is_empty());
    assert!(rt.find("integration-prowlarrApiKey-input").is_none());

    // Switch directly via persistent overview tiles to Folders & Access, and via root to Downloads & Credits.
    tap(&mut rt, "overview-tile-folders", 0.8);
    assert_eq!(rt.state.settings_tab, SettingsTab::Folders);
    assert!(rt.find("downloadFolder").is_some());
    assert!(rt.find("browse-download").is_some());

    tap(&mut rt, "settings-back", 0.85);
    assert_eq!(rt.state.settings_tab, SettingsTab::Root);

    tap(&mut rt, "settings-row-downloads", 0.9);
    assert_eq!(rt.state.settings_tab, SettingsTab::Downloads);
    assert!(rt.find("maxDownloads").is_some());
    assert!(rt.find("seedingMode").is_some());

    tap(&mut rt, "settings-back", 0.95);
    tap(&mut rt, "settings-row-credits", 1.0);
    assert_eq!(rt.state.settings_tab, SettingsTab::Credits);
    assert!(rt.find("link-tmdb").is_some());
    assert!(rt.find("link-tvmaze").is_some());

    // Tapping the gear button again returns to the previous view (Connect).
    tap(&mut rt, "nav-settings", 1.1);
    assert_eq!(rt.state.view, ViewTab::Connect);

    // Switching to Downloads, opening Settings via the gear, and toggling back returns to Downloads.
    tap(&mut rt, "nav-downloads", 1.2);
    assert_eq!(rt.state.view, ViewTab::Downloads);
    tap(&mut rt, "nav-settings", 1.3);
    assert_eq!(rt.state.view, ViewTab::Settings);
    tap(&mut rt, "nav-settings", 1.4);
    assert_eq!(rt.state.view, ViewTab::Downloads);
}

#[test]
fn download_actions_fit_long_titles_in_both_themes() {
    for dark in [false, true] {
        for width in [370.0, 700.0] {
            let mut state = AppState::default_scene();
            state.scene_downloads(false);
            let item = &mut state.downloads.items[0];
            item.name = format!("{}.2024.1080p.WEB-DL", "Long".repeat(22));
            let id = item.torrent_id.clone();
            state.toggle_torrent_menu(id.clone());
            let mut rt = Runtime::new(state, view, (width, 1500.0), Env::new(dark, 1.0));
            rt.frame(0.0);
            let card = rt.presented(&format!("torrent-card-{id}")).unwrap().0;
            for action in [
                "toggle", "open", "more", "details", "move", "remove", "delete",
            ] {
                let rect = rt.presented(&format!("torrent-{action}-{id}")).unwrap().0;
                assert!(
                    rect[2] >= 35.0
                        && rect[0] >= card[0]
                        && rect[0] + rect[2] <= card[0] + card[2] + 1.0
                        && rect[0] + rect[2] <= width,
                    "{action} at {width}: {rect:?}, card {card:?}"
                );
            }
        }
    }
}

#[test]
fn downloads_tab_renders_filters_actions_move_and_confirm_headlessly() {
    // Verify large (660x820), default (440x540), and minimum (420x500) light/dark viewports
    // fit header/main/footer cleanly without overflow.
    for dark in [false, true] {
        for (w, h, expected_header_h) in [
            (370.0f32, 700.0f32, TITLEBAR_HEIGHT),
            (700.0f32, 820.0f32, TITLEBAR_HEIGHT),
            (660.0f32, 820.0f32, TITLEBAR_HEIGHT),
            (440.0f32, 540.0f32, TITLEBAR_HEIGHT_COMPACT),
            (420.0f32, 500.0f32, TITLEBAR_HEIGHT_COMPACT),
        ] {
            let mut state = AppState::default_scene();
            state.scene_downloads(false);
            let mut rt = Runtime::new(state, view, (w, h), Env::new(dark, 1.0));
            rt.frame(0.0);

            let header = rt.presented("header").expect("header rect").0;
            let nav = rt.presented("nav").expect("nav rect").0;
            let main = rt
                .presented("main-downloads")
                .expect("main-downloads rect")
                .0;
            let gear = rt.presented("nav-settings").expect("nav-settings rect").0;
            assert!(
                rt.find("footer").is_none(),
                "tray footer notice should be removed on downloads for {w}x{h} (dark={dark})"
            );
            assert!(
                (header[3] - expected_header_h).abs() <= 1.0,
                "downloads header height mismatch for {w}x{h} (dark={dark})"
            );
            assert!(
                main[1] >= header[1] + header[3] - 1.0 && main[1] + main[3] <= h + 1.0,
                "downloads main bounds invalid for {w}x{h} (dark={dark}): main={main:?}"
            );
            let inset = if w <= 460.0 { 16.0 } else { 24.0 };
            assert!(
                (gear[0] + gear[2] + inset - w).abs() <= 1.0
                    && gear[1] >= nav[1]
                    && gear[1] + gear[3] <= nav[1] + nav[3] + 1.0,
                "settings gear should align to the right of the nav at {w}x{h}: {gear:?} {nav:?}"
            );
            assert!(rt.find("downloads-summary").is_some());
            assert!(rt.find("downloads-filter").is_some());
            let filter = rt.presented("downloads-filter").unwrap().0;
            for key in ["downloads-refresh", "downloads-open-folder"] {
                let action = rt.presented(key).unwrap().0;
                assert!((action[1] - filter[1]).abs() < 10.0, "{key} wrapped at {w}");
                assert!(action[0] + action[2] <= w);
            }
            assert!(rt.find("downloads-title").is_none());
            assert!(rt.find("downloads-updated").is_none());
            assert!(rt.find("downloads-list").is_some());
        }
    }

    let mut rt = Runtime::new(
        AppState::default_scene(),
        view,
        (660.0, 960.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    // Nav tab badge is visible on Connect screen when downloads exist.
    assert!(rt.find("nav-downloads-badge").is_some());

    // Switch to Downloads tab.
    tap(&mut rt, "nav-downloads", 0.1);
    assert_eq!(rt.state.view, ViewTab::Downloads);
    let id_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let id_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let id_c = "cccccccccccccccccccccccccccccccccccccccc";
    assert!(rt.find(&format!("torrent-card-{id_a}")).is_some());
    assert!(rt.find(&format!("torrent-card-{id_b}")).is_some());
    assert!(rt.find(&format!("torrent-card-{id_c}")).is_some());
    assert!(rt.find(&format!("torrent-sleeve-{id_a}")).is_some());
    assert!(rt.find(&format!("torrent-destination-{id_a}")).is_none());
    tap(&mut rt, &format!("torrent-more-{id_a}"), 0.11);
    tap(&mut rt, &format!("torrent-details-{id_a}"), 0.12);
    assert!(rt.find(&format!("torrent-destination-{id_a}")).is_some());
    tap(&mut rt, &format!("torrent-more-{id_a}"), 0.125);

    // Raw release filename and staging folder are hidden until Show detailed torrent info is checked.
    assert!(!rt.state.downloads.show_advanced);
    assert!(rt.find(&format!("torrent-raw-{id_a}")).is_none());
    assert!(rt.find(&format!("torrent-staging-{id_a}")).is_none());
    tap(&mut rt, "nav-settings", 0.13);
    tap(&mut rt, "downloads-advanced-toggle", 0.15);
    tap(&mut rt, "nav-downloads", 0.155);
    assert!(rt.state.downloads.show_advanced);
    assert!(rt.find(&format!("torrent-raw-{id_a}")).is_some());
    assert!(rt.find(&format!("torrent-staging-{id_a}")).is_some());
    tap(&mut rt, &format!("torrent-more-{id_a}"), 0.157);
    assert!(rt.find(&format!("torrent-details-{id_a}")).is_none());
    tap(&mut rt, &format!("torrent-more-{id_a}"), 0.159);
    tap(&mut rt, "nav-settings", 0.16);
    tap(&mut rt, "downloads-advanced-toggle", 0.18);
    tap(&mut rt, "nav-downloads", 0.185);
    assert!(!rt.state.downloads.show_advanced);
    assert!(rt.find(&format!("torrent-raw-{id_a}")).is_none());

    // Filter to Seeding only.
    tap(&mut rt, "downloads-filter", 0.2);
    assert_eq!(rt.state.open_dropdown, Some(DropdownId::DownloadFilter));
    tap(&mut rt, "downloads-filter-opt-Seeding", 0.3);
    assert_eq!(rt.state.downloads.filter, "Seeding");
    assert!(rt.find(&format!("torrent-card-{id_a}")).is_none());
    assert!(rt.find(&format!("torrent-card-{id_b}")).is_some());

    // Filter to Queued (none) -> empty state + clear filter button.
    tap(&mut rt, "downloads-filter", 0.4);
    tap(&mut rt, "downloads-filter-opt-Queued", 0.5);
    assert!(rt.find("downloads-empty").is_some());
    tap(&mut rt, "downloads-clear-filter", 0.6);
    assert_eq!(rt.state.downloads.filter, "all");
    assert!(rt.find(&format!("torrent-card-{id_a}")).is_some());

    // Pause then resume active download.
    tap(&mut rt, &format!("torrent-toggle-{id_a}"), 0.7);
    assert_eq!(rt.state.downloads.items[0].state, "Paused");
    assert_eq!(rt.state.downloads.message, "Download paused.");
    tap(&mut rt, &format!("torrent-toggle-{id_a}"), 0.8);
    assert_eq!(rt.state.downloads.items[0].state, "Downloading");
    assert_eq!(rt.state.downloads.message, "Download resumed.");

    // Open folder emits a local path request via Rune Tx.
    tap(&mut rt, &format!("torrent-open-{id_a}"), 0.9);
    let path_reqs = rt.take_path_requests();
    assert_eq!(path_reqs.len(), 1);
    assert_eq!(path_reqs[0].action, rune::PathAction::Open);

    // Move flow: open move panel and submit.
    tap(&mut rt, &format!("torrent-more-{id_a}"), 0.95);
    tap(&mut rt, &format!("torrent-move-{id_a}"), 1.0);
    assert!(rt.find("move-download-panel").is_some());
    tap(&mut rt, "move-submit", 1.1);
    assert!(rt.state.downloads.moving.is_none());
    assert!(rt.state.downloads.message.contains(r"D:\Media\Movies"));

    // Remove & delete data lives under the overflow menu and requires inline confirmation.
    tap(&mut rt, &format!("torrent-more-{id_a}"), 1.15);
    tap(&mut rt, &format!("torrent-delete-{id_a}"), 1.2);
    assert!(rt.find("confirm-delete-banner").is_some());
    assert_eq!(rt.state.downloads.items.len(), 3);
    tap(&mut rt, "confirm-delete-cancel", 1.3);
    assert!(rt.find("confirm-delete-banner").is_none());
    assert_eq!(rt.state.downloads.items.len(), 3);

    tap(&mut rt, &format!("torrent-more-{id_a}"), 1.35);
    tap(&mut rt, &format!("torrent-delete-{id_a}"), 1.4);
    tap(&mut rt, "confirm-delete-proceed", 1.5);
    assert_eq!(rt.state.downloads.items.len(), 2);
    assert!(rt.find(&format!("torrent-card-{id_a}")).is_none());

    // Removing without deleting also requires confirmation and displays the folder path.
    tap(&mut rt, &format!("torrent-more-{id_b}"), 1.55);
    tap(&mut rt, &format!("torrent-remove-{id_b}"), 1.6);
    assert!(matches!(
        rt.state.downloads.confirm,
        Some(ConfirmDownloadAction::Remove {
            delete_files: false,
            ..
        })
    ));
    assert!(rt.find("confirm-delete-folder").is_some());
    tap(&mut rt, "confirm-delete-proceed", 1.65);
    assert_eq!(rt.state.downloads.items.len(), 1);
    assert!(rt.find(&format!("torrent-card-{id_b}")).is_none());
}

#[test]
fn stale_poll_does_not_overwrite_mutation_and_queues_fresh_fetch() {
    let mut state = AppState::default_scene();
    state.scene_downloads(false);
    let removed_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    // Simulate a poll starting before a removal mutation.
    let stale_gen = state.downloads.data_gen;
    state.downloads.loading = true;
    let stale_items = state.downloads.items.clone();

    // Mutation starts & removes item A locally, incrementing data_gen.
    state.downloads.invalidate_inflight_polls();
    state.downloads.items.retain(|t| t.torrent_id != removed_id);
    assert_eq!(state.downloads.items.len(), 2);

    // Stale poll completes later with the old 3 items.
    let needs_refetch = state.downloads.apply_fetch_result(
        stale_gen,
        Ok(ServerStatusData {
            online: true,
            torrent_engine_ready: true,
            torrent_move_enabled: true,
            ..Default::default()
        }),
        Some(Ok(stale_items)),
    );

    // Stale data must be discarded and a fresh fetch requested.
    assert!(needs_refetch);
    assert_eq!(state.downloads.items.len(), 2);
    assert!(
        !state
            .downloads
            .items
            .iter()
            .any(|t| t.torrent_id == removed_id)
    );

    // A fresh poll at the current generation applies cleanly and does not loop.
    let current_gen = state.downloads.data_gen;
    let fresh_items = state.downloads.items.clone();
    let needs_refetch_again = state.downloads.apply_fetch_result(
        current_gen,
        Ok(ServerStatusData {
            online: true,
            torrent_engine_ready: true,
            torrent_move_enabled: true,
            ..Default::default()
        }),
        Some(Ok(fresh_items)),
    );
    assert!(!needs_refetch_again);
}

#[test]
fn open_folder_validation_rejects_files_and_relative_paths() {
    let unique = format!(
        "couch-cue-open-dir-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let temp_dir = std::env::temp_dir().join(unique);
    let temp_file = temp_dir.join("not-a-folder.cmd");
    fs::create_dir_all(&temp_dir).unwrap();
    fs::write(&temp_file, "echo nope").unwrap();

    assert!(validate_open_directory(&temp_dir.to_string_lossy(), true).is_ok());
    assert!(validate_open_directory(&temp_file.to_string_lossy(), true).is_err());
    assert!(validate_open_directory(&temp_file.to_string_lossy(), false).is_err());
    assert!(validate_open_directory("relative/path", false).is_err());
    assert!(validate_open_directory("   ", true).is_err());
    assert!(
        validate_open_directory(&temp_dir.join("missing-folder").to_string_lossy(), true).is_err()
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn move_uses_persisted_options_respects_shared_lock_and_revalidates() {
    let mut state = AppState::default_scene();
    state.scene_downloads(false);
    let id_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string();

    // Mutate the editable Settings draft without saving.
    state.options.movies_folder = rune::TextEdit::new(r"Z:\Unsaved\Draft\Movies");

    // Opening Move must reflect persisted saved_options, not the unsaved draft.
    state.open_move_dialog(id_a.clone());
    let mv = state.downloads.moving.as_ref().expect("move open");
    assert_eq!(mv.movies_folder, r"D:\Media\Movies");

    // While another action holds busy_torrent_id, submit_move_download must be blocked.
    state.downloads.busy_torrent_id = Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string());
    state.submit_move_download();
    assert!(state.downloads.moving.is_some());
    state.downloads.busy_torrent_id = None;

    // If the target torrent becomes ineligible before submit, submit rejects & closes Move.
    state.downloads.items[0].deletion_pending = true;
    state.submit_move_download();
    assert!(state.downloads.moving.is_none());
    assert!(state.downloads.action_error.contains("cannot be moved"));
}

#[test]
fn recovery_confirmation_invalidates_when_paths_change_and_escape_is_scoped() {
    let mut state = AppState::default_scene();
    state.scene_downloads(false);
    let rec_id = "dddddddddddddddddddddddddddddddddddddddd".to_string();
    state.downloads.items.push(TorrentItem {
        torrent_id: rec_id.clone(),
        name: "Interrupted.Move.2024".to_string(),
        action: None,
        state: "Error".to_string(),
        error: "Move was interrupted.".to_string(),
        recovery_paths: vec![
            r"C:\Downloads\staging\item".to_string(),
            r"D:\Media\Movies\item".to_string(),
        ],
        ..Default::default()
    });

    // Request recovery confirmation for source folder.
    state.request_recover_storage(
        rec_id.clone(),
        "source",
        r"C:\Downloads\staging\item".to_string(),
    );
    assert!(matches!(
        state.downloads.confirm,
        Some(ConfirmDownloadAction::RecoverStorage { .. })
    ));

    // Pressing Escape while on Settings must NOT dismiss hidden Downloads confirmation.
    state.switch_view(ViewTab::Settings);
    let mut rt = Runtime::new(state, view, (660.0, 820.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let esc = rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    };
    let mut handled_on_settings = false;
    rt.update(|s, tx| {
        handled_on_settings = crate::on_key(s, &esc, tx);
    });
    assert!(!handled_on_settings);
    assert!(rt.state.downloads.confirm.is_some());

    // Switching back to Downloads and pressing Escape DOES dismiss it.
    rt.update(|s, tx| {
        s.switch_view(ViewTab::Downloads);
        assert!(crate::on_key(s, &esc, tx));
    });
    assert!(rt.state.downloads.confirm.is_none());

    // Re-open recovery confirmation, then simulate a poll where recovery_paths changed.
    rt.update(|s, _| {
        s.request_recover_storage(
            rec_id.clone(),
            "source",
            r"C:\Downloads\staging\item".to_string(),
        );
        let mut updated_items = s.downloads.items.clone();
        updated_items
            .iter_mut()
            .find(|t| t.torrent_id == rec_id)
            .unwrap()
            .recovery_paths = vec![
            r"C:\Downloads\staging\different".to_string(),
            r"D:\Media\Movies\item".to_string(),
        ];
        let fetch_gen = s.downloads.data_gen;
        s.downloads.apply_fetch_result(
            fetch_gen,
            Ok(ServerStatusData {
                online: true,
                torrent_engine_ready: true,
                torrent_move_enabled: true,
                ..Default::default()
            }),
            Some(Ok(updated_items)),
        );
    });
    assert!(rt.state.downloads.confirm.is_none());

    // Valid recovery confirmation completes cleanly.
    rt.update(|s, _| {
        s.request_recover_storage(
            rec_id.clone(),
            "destination",
            r"D:\Media\Movies\item".to_string(),
        );
        s.confirm_pending_action();
    });
    let item = rt
        .state
        .downloads
        .items
        .iter()
        .find(|t| t.torrent_id == rec_id)
        .unwrap();
    assert!(item.recovery_paths.is_empty());
    assert_eq!(item.state, "Checking files");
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
    fs::create_dir_all(&chosen_dir).unwrap();

    let opts = ServerOptions {
        root: fixture.clone(),
        data_dir: Some(fixture.join("data")),
        dist_dir: None,
        bind_host: "127.0.0.1".to_string(),
        port: 0,
        pairing_code: Some("123456".to_string()),
        phone_host: Some("192.0.2.10".to_string()),
        phone_host_detector: None,
        start_torrent_engine: true,
        isolated_torrent_engine: true,
        discover_media_libraries: false,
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

    // A standalone install serves the compiled web UI with no adjacent dist folder.
    assert!(!fixture.join("dist").exists());
    if let Some(index) = couch_core::embedded_dist::get_embedded_asset("index.html") {
        let page = ureq::get(format!("{}/", state.desktop_origin))
            .call()
            .unwrap()
            .body_mut()
            .read_to_vec()
            .unwrap();
        assert_eq!(page, index);
    }

    assert!(
        api::fetch_devices(&state.desktop_origin, &state.code)
            .unwrap()
            .is_empty()
    );

    ureq::post(format!("{}/api/devices/pair", state.desktop_origin))
        .header("X-Pairing-Code", state.code.as_str())
        .send(r#"{"label":"Test phone"}"#)
        .unwrap();
    let devices = api::fetch_devices(&state.desktop_origin, &state.code).unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].label, "Test phone");
    api::revoke_device(&state.desktop_origin, &state.code, &devices[0].device_id).unwrap();
    assert!(
        api::fetch_devices(&state.desktop_origin, &state.code)
            .unwrap()
            .is_empty()
    );

    // Fetch & save integrations through the real loopback Axum API.
    let loaded = api::fetch_integrations(&state.desktop_origin, &state.code).unwrap();
    let payload = api::build_prowlarr_payload(
        &loaded.environment_controlled,
        "http://localhost:9696",
        "4",
        "",
        SecretAction::Replace,
        "fixture-key",
    )
    .unwrap();
    let saved = api::save_integrations(&state.desktop_origin, &state.code, &payload).unwrap();
    assert!(saved.prowlarr_api_key_set);
    // Changing only the release source keeps the saved Prowlarr settings.
    let saved = api::save_integrations(
        &state.desktop_origin,
        &state.code,
        &serde_json::json!({ "releaseProvider": "yts" }),
    )
    .unwrap();
    assert_eq!(saved.release_provider, "yts");
    assert!(saved.prowlarr_api_key_set);
    assert_eq!(saved.prowlarr_indexer_ids, vec![4]);

    // Save options (real folder + simultaneous downloads = 7) and verify persistence.
    let chosen_str = chosen_dir.to_string_lossy().into_owned();
    let folders = api::build_folders_payload(&chosen_str, "", "").unwrap();
    api::save_options(&state.desktop_origin, &state.code, &folders).unwrap();
    let limits = api::build_limits_payload("0", "0", "7", "ratio", "1.5").unwrap();
    let saved_opts = api::save_options(&state.desktop_origin, &state.code, &limits).unwrap();
    assert_eq!(saved_opts.max_downloads, 7);
    assert!((saved_opts.seed_ratio - 1.5).abs() < 1e-6);
    assert!(saved_opts.download_folder.contains("chosen-downloads"));

    // Suggestion links are listed and revoked through the allowlisted desktop API.
    assert!(
        api::fetch_invites(&state.desktop_origin, &state.code)
            .unwrap()
            .is_empty()
    );
    ureq::post(format!("{}/api/invites", state.desktop_origin))
        .header("X-Pairing-Code", state.code.as_str())
        .send(r#"{"label":"Movie night"}"#)
        .unwrap();
    let invites = api::fetch_invites(&state.desktop_origin, &state.code).unwrap();
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].label, "Movie night");
    api::revoke_invite(&state.desktop_origin, &state.code, &invites[0].invite_id).unwrap();
    assert!(
        api::fetch_invites(&state.desktop_origin, &state.code)
            .unwrap()
            .is_empty()
    );

    // Media libraries endpoint returns cleanly.
    let _libs = api::fetch_media_libraries(&state.desktop_origin, &state.code).unwrap();

    // Status and downloads endpoints work through the allowlisted desktop API.
    let status = api::fetch_status(&state.desktop_origin, &state.code).unwrap();
    assert!(status.online);
    assert!(status.torrent_engine_ready);
    assert!(status.torrent_move_enabled);
    let downloads = api::fetch_all_downloads(&state.desktop_origin, &state.code).unwrap();
    assert!(downloads.is_empty());

    // Graceful shutdown releases the port and torrent engine cleanly.
    backend.shutdown_graceful(Duration::from_secs(10));
    assert!(backend.is_stopped());

    let _ = fs::remove_dir_all(&fixture);
}

#[test]
fn download_posters_allowlist_decode_and_render_without_strips_headlessly() {
    let id_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let id_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    assert!(api::is_allowed_request(
        "GET",
        &format!("/downloads/poster?torrentId={id_a}")
    ));
    assert!(!api::is_allowed_request(
        "GET",
        "/downloads/poster?torrentId=xyz"
    ));
    assert!(!api::is_allowed_request(
        "POST",
        &format!("/downloads/poster?torrentId={id_a}")
    ));

    // Decode real PNG and JPEG poster images into Rune Pixels and reject invalid bytes.
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 3, image::Rgba([0x20, 0x3b, 0x2d, 0xff]))
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let px =
        crate::qr::decode_poster_pixels(&png_bytes.into_inner()).expect("valid PNG should decode");

    let mut jpg_bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(300, 450, image::Rgb([0x67, 0x80, 0x54]))
        .write_to(&mut jpg_bytes, image::ImageFormat::Jpeg)
        .unwrap();
    assert!(
        crate::qr::decode_poster_pixels(&jpg_bytes.into_inner()).is_some(),
        "valid JPEG should decode"
    );
    assert!(crate::qr::decode_poster_pixels(b"not-an-image").is_none());

    for (w, h, dark) in [(660.0f32, 820.0f32, false), (440.0f32, 540.0f32, true)] {
        let mut state = AppState::default_scene();
        state.scene_downloads(false);
        state.downloads.items[0].poster = "https://image.tmdb.org/t/p/w342/dune.jpg".to_string();
        state.downloads.posters.insert(
            state.downloads.items[0].poster.clone(),
            crate::state::PosterLoadState::Ready(px.clone()),
        );
        state.downloads.items[1].poster.clear();

        let mut rt = Runtime::new(state, view, (w, h), Env::new(dark, 1.0));
        rt.frame(0.0);

        // Loaded and fallback posters both omit the old strip.
        assert!(rt.find(&format!("torrent-poster-{id_a}")).is_some());
        assert!(
            rt.find(&format!("torrent-poster-fallback-{id_a}"))
                .is_none()
        );
        assert!(rt.find(&format!("torrent-strip-{id_a}")).is_none());

        assert!(rt.find(&format!("torrent-poster-{id_b}")).is_none());
        assert!(
            rt.find(&format!("torrent-poster-fallback-{id_b}"))
                .is_some()
        );
        assert!(rt.find(&format!("torrent-strip-{id_b}")).is_none());
    }
}

#[test]
fn device_requests_are_limited_to_listing_and_revocation() {
    assert!(api::is_allowed_request("GET", "/devices"));
    assert!(api::is_allowed_request("POST", "/devices/revoke"));
    assert!(api::is_allowed_request("GET", "/invites"));
    assert!(api::is_allowed_request("POST", "/invites/revoke"));
    for path in ["/devices", "/devices/pair", "/devices/forget", "/invites"] {
        assert!(!api::is_allowed_request("POST", path));
    }
    assert!(!api::is_allowed_request("GET", "/devices/revoke"));
}

#[test]
fn settings_saves_are_scoped_and_keep_other_drafts() {
    let mut state = AppState::default_scene();
    state.scene_settings(SettingsTab::Root);
    let saved = state.saved_options.clone().unwrap();

    // Changing the release source must not commit an abandoned credential change.
    state.connections.tmdb_action = SecretAction::Clear;
    state.connections.prowlarr_url = rune::TextEdit::new("http://draft:9696");
    state.connections.release_provider = "yts".to_string();
    state.save_connections(ConnectionsScope::ReleaseSource, false);
    let snapshot = state.connections.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.release_provider, "yts");
    assert_eq!(snapshot.prowlarr_url, "http://localhost:9696");
    assert_eq!(state.connections.tmdb_action, SecretAction::Clear);
    assert_eq!(state.connections.prowlarr_url.text, "http://draft:9696");

    // Saving limits must not commit a folder draft, and an invalid limit must not block folders.
    state.options.movies_folder = rune::TextEdit::new(r"Z:\Draft");
    state.options.max_downloads = rune::TextEdit::new("7");
    state.save_options(OptionsScope::Limits);
    let after = state.saved_options.clone().unwrap();
    assert_eq!(after.max_downloads, 7);
    assert_eq!(after.movies_folder, saved.movies_folder);
    assert_eq!(state.options.movies_folder.text, r"Z:\Draft");
    state.options.max_downloads = rune::TextEdit::new("0");
    state.save_options(OptionsScope::Folders);
    assert!(state.options.error.is_empty());
    assert_eq!(state.saved_options.unwrap().movies_folder, r"Z:\Draft");
}

#[test]
fn settings_load_failures_stay_visible_with_retry_on_every_screen() {
    let mut state = AppState::default_scene();
    state.scene_settings(SettingsTab::Root);
    state.connections.snapshot = None;
    state.connections.error = "Could not reach Couch Cue.".to_string();
    state.options.loaded = false;
    state.saved_options = None;
    state.options.error = "Could not reach Couch Cue.".to_string();
    let mut rt = Runtime::new(state, view, (660.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("connections-retry").is_some());
    assert!(rt.find("options-reload").is_some());

    tap(&mut rt, "overview-tile-prowlarr", 0.1);
    assert!(rt.find("connections-retry").is_some());
    tap(&mut rt, "overview-tile-folders", 0.2);
    assert!(rt.find("options-reload").is_some());
}

#[test]
fn prowlarr_advanced_options_collapse_even_with_saved_values() {
    let mut state = AppState::default_scene();
    state.scene_settings(SettingsTab::Prowlarr);
    let mut snapshot = state.connections.snapshot.clone().unwrap();
    snapshot.prowlarr_indexer_ids = vec![4];
    state.connections.apply_snapshot(snapshot);
    let mut rt = Runtime::new(state, view, (660.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("integration-indexers").is_some());
    tap(&mut rt, "prowlarr-advanced-toggle", 0.1);
    assert!(rt.find("integration-indexers").is_none());
}

#[test]
fn suggestion_links_can_be_listed_kept_and_revoked() {
    let mut state = AppState::default_scene();
    state.scene_settings(SettingsTab::Root);
    let mut rt = Runtime::new(state, view, (660.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "overview-tile-access", 0.1);

    // Asking to revoke only opens a confirmation, which can be declined by button or Escape.
    tap(&mut rt, "revoke-invite-sample-family", 0.2);
    assert_eq!(rt.state.invites.len(), 2);
    tap(&mut rt, "confirm-invite-cancel", 0.3);
    assert!(rt.find("confirm-invite-banner").is_none());
    assert_eq!(rt.state.invites.len(), 2);
    tap(&mut rt, "revoke-invite-sample-family", 0.4);
    rt.update(|s, tx| {
        let esc = rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        };
        assert!(crate::on_key(s, &esc, tx));
    });
    rt.frame(0.5);
    assert!(rt.find("confirm-invite-banner").is_none());

    // Confirming removes just that link and says so.
    tap(&mut rt, "revoke-invite-sample-family", 0.6);
    tap(&mut rt, "confirm-invite-revoke", 0.7);
    assert_eq!(rt.state.invites.len(), 1);
    assert_eq!(rt.state.invites[0].label, "Movie night");
    assert!(rt.find("invites-status").is_some());

    // Leaving the screen discards the message and any pending confirmation.
    tap(&mut rt, "revoke-invite-sample-movie-night", 0.8);
    tap(&mut rt, "settings-back", 0.9);
    assert!(rt.state.confirm_invite.is_none());
    assert!(rt.state.invites_message.is_empty());
}

#[test]
fn paired_devices_revoke_requires_confirmation() {
    let mut state = AppState::default_scene();
    state.scene_settings(SettingsTab::Root);
    state.devices = vec![
        couch_core::device_auth::DeviceRecord {
            device_id: "dev-phone".to_string(),
            label: "Living room iPhone with an unusually long device label that must wrap cleanly at narrow widths".to_string(),
            created_at: "2026-12-18T19:30:00.000Z".to_string(),
            last_seen_at: "2026-12-20T01:15:00.000Z".to_string(),
        },
        couch_core::device_auth::DeviceRecord {
            device_id: "dev-tablet".to_string(),
            label: "Kitchen iPad".to_string(),
            created_at: "2026-12-19T12:00:00.000Z".to_string(),
            last_seen_at: "2026-12-20T02:00:00.000Z".to_string(),
        },
    ];
    let mut rt = Runtime::new(state, view, (420.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "overview-tile-access", 0.1);

    // Tapping Revoke access opens inline confirmation without revoking yet.
    tap(&mut rt, "revoke-dev-phone", 0.2);
    assert!(
        rt.find("confirm-device-banner").is_some(),
        "tapping Revoke access should open inline confirmation"
    );
    assert_eq!(rt.state.devices.len(), 2);

    // Both confirmation buttons remain reachable inside the 420x500 viewport.
    let revoke_btn = rt
        .presented("confirm-device-revoke")
        .expect("confirm button")
        .0;
    let cancel_btn = rt
        .presented("confirm-device-cancel")
        .expect("cancel button")
        .0;
    assert!(revoke_btn[0] + revoke_btn[2] <= 420.0);
    assert!(cancel_btn[0] + cancel_btn[2] <= 420.0);

    // Cancel dismisses without revoking.
    tap(&mut rt, "confirm-device-cancel", 0.3);
    assert!(rt.find("confirm-device-banner").is_none());
    assert_eq!(rt.state.devices.len(), 2);

    // Escape dismisses when on Settings.
    tap(&mut rt, "revoke-dev-phone", 0.4);
    assert!(rt.find("confirm-device-banner").is_some());
    rt.update(|s, tx| {
        let esc = rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        };
        assert!(crate::on_key(s, &esc, tx));
    });
    rt.frame(0.5);
    assert!(rt.find("confirm-device-banner").is_none());

    // Confirming revokes only that device.
    tap(&mut rt, "revoke-dev-phone", 0.6);
    tap(&mut rt, "confirm-device-revoke", 0.7);
    assert!(rt.find("confirm-device-banner").is_none());
    assert_eq!(rt.state.devices.len(), 1);
    assert_eq!(rt.state.devices[0].device_id, "dev-tablet");

    // Leaving the Access screen clears any pending device confirmation.
    tap(&mut rt, "revoke-dev-tablet", 0.8);
    assert!(rt.find("confirm-device-banner").is_some());
    tap(&mut rt, "settings-back", 0.9);
    assert!(rt.find("confirm-device-banner").is_none());
    tap(&mut rt, "overview-tile-access", 1.0);
    assert!(rt.find("confirm-device-banner").is_none());

    // Switching top-level views also clears any pending device confirmation.
    tap(&mut rt, "revoke-dev-tablet", 1.1);
    assert!(rt.find("confirm-device-banner").is_some());
    rt.update(|s, _| s.switch_view(ViewTab::Downloads));
    rt.frame(1.2);
    rt.update(|s, _| s.switch_view(ViewTab::Settings));
    rt.frame(1.3);
    assert!(rt.find("confirm-device-banner").is_none());

    // Only one of device or invite confirmation can be open at a time.
    tap(&mut rt, "revoke-dev-tablet", 1.4);
    assert!(rt.find("confirm-device-banner").is_some());
    assert!(rt.find("confirm-invite-banner").is_none());
    tap(&mut rt, "revoke-invite-sample-family", 1.5);
    assert!(rt.find("confirm-device-banner").is_none());
    assert!(rt.find("confirm-invite-banner").is_some());
    tap(&mut rt, "revoke-dev-tablet", 1.6);
    assert!(rt.find("confirm-device-banner").is_some());
    assert!(rt.find("confirm-invite-banner").is_none());

    // Refreshing devices keeps confirmation if the device remains, and clears it if gone.
    let kept = rt.state.devices.clone();
    rt.update(|s, _| s.apply_devices(kept));
    rt.frame(1.7);
    assert!(rt.find("confirm-device-banner").is_some());
    rt.update(|s, _| s.apply_devices(Vec::new()));
    rt.frame(1.8);
    assert!(rt.find("confirm-device-banner").is_none());

    // Clicking while devices_busy must not lose or misapply the confirmation.
    rt.update(|s, _| {
        s.devices = vec![couch_core::device_auth::DeviceRecord {
            device_id: "dev-busy".to_string(),
            label: "Busy Phone".to_string(),
            created_at: "2026-12-18T19:30:00.000Z".to_string(),
            last_seen_at: "2026-12-20T01:15:00.000Z".to_string(),
        }];
        s.confirm_device = Some("dev-busy".to_string());
        s.devices_busy = true;
    });
    rt.frame(1.9);
    tap(&mut rt, "confirm-device-revoke", 2.0);
    tap(&mut rt, "confirm-device-cancel", 2.1);
    rt.update(|s, _| s.update_devices(Some("dev-busy".to_string())));
    assert_eq!(rt.state.confirm_device.as_deref(), Some("dev-busy"));
    assert_eq!(rt.state.devices.len(), 1);
}

#[test]
fn download_poster_retries_after_cooldown_and_skips_loading_or_ready() {
    use std::time::{Duration, Instant};

    let mut state = AppState::default_scene();
    state.scene_downloads(false);
    let url_failed = "https://image.tmdb.org/t/p/w342/failed.jpg";
    let url_loading = "https://image.tmdb.org/t/p/w342/loading.jpg";
    let url_ready = "https://image.tmdb.org/t/p/w342/ready.jpg";

    state.downloads.items[0].poster = format!("  {url_failed}  ");
    state.downloads.items[1].poster = url_loading.to_string();
    let mut item2 = state.downloads.items[0].clone();
    item2.torrent_id = "cccccccccccccccccccccccccccccccccccccccc".to_string();
    item2.poster = url_ready.to_string();
    let mut item3 = state.downloads.items[0].clone();
    item3.torrent_id = "dddddddddddddddddddddddddddddddddddddddd".to_string();
    item3.poster = url_failed.to_string();
    state.downloads.items.push(item2);
    state.downloads.items.push(item3);

    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 3, image::Rgba([0x20, 0x3b, 0x2d, 0xff]))
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let px = crate::qr::decode_poster_pixels(&png_bytes.into_inner()).unwrap();

    let t0 = Instant::now();
    state.downloads.posters.insert(
        url_failed.to_string(),
        crate::state::PosterLoadState::Failed(t0),
    );
    state.downloads.posters.insert(
        url_loading.to_string(),
        crate::state::PosterLoadState::Loading,
    );
    state.downloads.posters.insert(
        url_ready.to_string(),
        crate::state::PosterLoadState::Ready(px),
    );

    // Fallback artwork remains shown for failed and loading posters; ready poster renders.
    assert!(
        state
            .downloads
            .poster_pixels(&state.downloads.items[0].poster)
            .is_none()
    );
    assert!(state.downloads.poster_pixels(url_loading).is_none());
    assert!(state.downloads.poster_pixels(url_ready).is_some());

    // During cooldown, failed poster is skipped; loading and ready are also skipped.
    let during_cooldown = t0 + crate::state::POSTER_RETRY_COOLDOWN - Duration::from_secs(1);
    assert!(
        state
            .downloads
            .pending_poster_urls(during_cooldown)
            .is_empty()
    );

    // After cooldown, only the failed URL is eligible, and only once even with two items sharing it.
    let after_cooldown = t0 + crate::state::POSTER_RETRY_COOLDOWN;
    let pending = state.downloads.pending_poster_urls(after_cooldown);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].1, url_failed);

    // Loading and ready posters remain ineligible after cooldown.
    assert!(
        !state
            .downloads
            .should_request_poster(url_loading, after_cooldown)
    );
    assert!(
        !state
            .downloads
            .should_request_poster(url_ready, after_cooldown)
    );

    // Over-64 cache cleanup trims item URLs the same way loading does.
    for i in 0..70 {
        state.downloads.posters.insert(
            format!("https://image.tmdb.org/t/p/w342/stale-{i}.jpg"),
            crate::state::PosterLoadState::Failed(t0),
        );
    }
    state.ensure_download_posters_at(during_cooldown);
    assert!(state.downloads.posters.contains_key(url_failed));
    assert!(state.downloads.posters.contains_key(url_loading));
    assert!(state.downloads.posters.contains_key(url_ready));
    assert_eq!(state.downloads.posters.len(), 3);
}

#[test]
fn timestamps_are_readable_and_tolerate_bad_values() {
    let shown = api::format_timestamp("2026-12-15T12:00:00.000Z");
    assert!(
        shown.starts_with("Dec 1") && shown.contains("2026"),
        "{shown}"
    );
    assert_eq!(api::format_timestamp("unknown"), "unknown");
}

#[test]
fn phone_watch_updates_the_connect_screen_only_when_the_address_changes() {
    let found = Arc::new(Mutex::new(Err::<String, String>("No network".to_string())));
    let (probed_tx, probed) = mpsc::channel();
    let (events_tx, events) = mpsc::channel();
    let current = Arc::clone(&found);
    let watch = PhoneWatch::spawn(
        Duration::from_secs(3600),
        move || {
            let value = current.lock().unwrap().clone();
            let _ = probed_tx.send(());
            Some(value)
        },
        move |event| {
            let _ = events_tx.send(event);
        },
    );
    let mut state = AppState::new(None, Default::default(), Default::default());
    state.apply_backend_event(BackendEvent::Phone {
        link: String::new(),
        qr: String::new(),
        error: "No network".to_string(),
    });
    watch.started(Err("No network".to_string()));

    // Each check is followed by a second one, so the first is fully handled.
    let mut check = |value: Result<&str, &str>| {
        *found.lock().unwrap() = value.map(str::to_string).map_err(str::to_string);
        for _ in 0..2 {
            watch.check();
            probed.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let changes: Vec<_> = events.try_iter().collect();
        assert!(changes.len() <= 1);
        let changed = !changes.is_empty();
        for event in changes {
            state.apply_backend_event(event);
        }
        (
            changed,
            state.phone_link.clone(),
            state.qr_bits.clone(),
            state.phone_error.clone(),
        )
    };

    assert!(!check(Err("No network")).0);
    let (changed, link, first_qr, error) = check(Ok("http://192.0.2.10:8765/"));
    assert!(changed && !first_qr.is_empty() && error.is_empty());
    assert_eq!(link, "http://192.0.2.10:8765/");
    assert!(!check(Ok("http://192.0.2.10:8765/")).0);
    let (changed, link, second_qr, _) = check(Ok("http://192.0.2.20:8765/"));
    assert!(changed && second_qr != first_qr);
    assert_eq!(link, "http://192.0.2.20:8765/");
    let (changed, link, qr, error) = check(Err("No network"));
    assert!(changed && link.is_empty() && qr.is_empty());
    assert_eq!(error, "No network");
    assert!(state.qr_pixels.is_none());

    drop(watch);
    assert!(probed.recv_timeout(Duration::from_secs(5)).is_err());
}

#[test]
fn explicit_phone_host_is_never_re_detected() {
    let fixture = tempfile_dir("explicit-phone");
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let mut opts = ServerOptions::for_root(fixture.clone());
    opts.data_dir = Some(fixture.join("data"));
    opts.bind_host = "127.0.0.1".to_string();
    opts.port = 0;
    opts.pairing_code = Some("123456".to_string());
    opts.phone_host = Some("192.0.2.10".to_string());
    opts.phone_host_detector = Some(PhoneHostDetector::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some("192.0.2.99".to_string())
    }));
    opts.start_torrent_engine = false;
    opts.discover_media_libraries = false;

    let (tx, rx) = mpsc::channel();
    let backend = BackendProcess::start_with_options(opts, move |event| {
        let _ = tx.send(event);
    });
    let link = loop {
        match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
            BackendEvent::Phone { link, .. } => break link,
            _ => continue,
        }
    };
    assert!(link.starts_with("http://192.0.2.10:"));
    backend.refresh_phone();
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    backend.shutdown_graceful(Duration::from_secs(10));
    let _ = fs::remove_dir_all(&fixture);
}

fn tempfile_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("couch-cue-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}
