//! Couch Cue native desktop app powered by Rune.
//!
//! Runs as a single native process with a system tray icon, zero-GPU idle when hidden,
//! single-instance enforcement, and an embedded pure-Rust HTTP + `librqbit` backend.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod backend;
mod qr;
mod state;
mod theme;
mod view;
mod win32;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::{
    App, AppHandle, AppSpec, ColorScheme, Key, KeyEvent, QuitCleanup, Titlebar, Tray, TrayEvent,
    TrayItem, TraySpec, Tx, WindowBackdrop, WindowHandle, WindowOptions,
};

use backend::{BackendProcess, resolve_app_root};
use qr::{install_app_icon, load_tray_icon};
use state::{AppState, SettingsTab, TraySlot, ViewTab};

const APP_ID: &str = "com.couchcue.desktop";
const WINDOW_SIZE: (f32, f32) = (660.0, 820.0);
const MIN_WINDOW_SIZE: (f32, f32) = (520.0, 600.0);
const TRAY_MARGIN_PX: i32 = 12;

fn main() {
    let headless = rune::is_headless();
    let start_open = std::env::args().any(|a| a == "--open");
    rune::set_app_id(APP_ID);

    if !headless && !rune::single_instance(APP_ID) {
        return;
    }

    if !headless {
        install_app_icon();
    }

    let tray_slot: TraySlot = Arc::new(Mutex::new(None));

    let spec = AppSpec::<AppState> {
        min_size: Some(MIN_WINDOW_SIZE),
        on_key: Some(on_key),
        scenes: &[
            ("connect", |s: &mut AppState| {
                s.populate_sample_ready();
                s.view = ViewTab::Connect;
            }),
            ("downloads", |s: &mut AppState| s.scene_downloads(false)),
            ("downloads-empty", |s: &mut AppState| s.scene_downloads(true)),
            ("starting", |s: &mut AppState| s.scene_starting()),
            ("error", |s: &mut AppState| s.scene_error()),
            ("settings-connections", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Connections);
            }),
            ("settings-folders", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Folders);
            }),
            ("settings-downloads", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Downloads);
            }),
            ("settings-credits", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Credits);
            }),
        ],
        ..AppSpec::new("Couch Cue", WINDOW_SIZE, AppState::default_scene, view::view)
    };

    let window_options = WindowOptions::default()
        .transparent(true)
        .windows(|w| w.skip_taskbar(true));

    let mut app = App::new(spec)
        .window_options(window_options)
        .titlebar(Titlebar::new(view::TITLEBAR_HEIGHT))
        .color_scheme(ColorScheme::System)
        .window_backdrop(WindowBackdrop::Mica)
        .keep_running()
        .release_gpu_when_closed()
        .keep_visible_during_quit_cleanup(true)
        .on_focus(|s, focused, _| s.window_focused = focused)
        .on_reopen(on_reopen)
        .on_quit_cleanup(Duration::from_secs(30), on_quit_cleanup)
        .on_quit(on_quit);

    if !headless && !start_open {
        app = app.windowless();
    }

    let app_handle = app.handle();
    let init_handle = app_handle.clone();
    let init_tray = Arc::clone(&tray_slot);

    let window_tray = Arc::clone(&tray_slot);
    let window_handle_ref = app_handle.clone();

    if !headless {
        install_tray(app_handle.clone(), Arc::clone(&tray_slot));
        position_near_tray(&app_handle, &tray_slot, 1.0);

        let backend_handle = app_handle.clone();
        let root = resolve_app_root();
        let backend = BackendProcess::start(root, move |event| {
            backend_handle.update(move |s, _| {
                s.apply_backend_event(event);
            });
        });

        app = app.init(move || {
            let mut s = AppState::new(Some(init_handle), init_tray);
            s.backend = backend;
            s
        });
    } else {
        app = app.init(AppState::default_scene);
    }

    app.on_window(move |window: &WindowHandle| {
        let scale = window.scale().unwrap_or(1.0) as f32;
        position_near_tray(&window_handle_ref, &window_tray, scale);
    })
    .run();

    drop(tray_slot.lock().unwrap_or_else(|e| e.into_inner()).take());
}

pub(crate) fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Escape if s.open_dropdown.is_some() => {
            s.open_dropdown = None;
            true
        }
        Key::Escape if s.view == ViewTab::Downloads && s.downloads.confirm.is_some() => {
            s.cancel_confirm_action();
            true
        }
        Key::Escape if s.view == ViewTab::Downloads && s.downloads.moving.is_some() => {
            s.close_move_dialog();
            true
        }
        Key::Command('w') => {
            tx.close_window();
            true
        }
        Key::Command('q') => {
            tx.request_quit();
            true
        }
        _ => false,
    }
}

fn on_reopen(s: &mut AppState, _has_visible_windows: bool, _tx: &mut Tx) -> bool {
    s.switch_view(ViewTab::Connect);
    if let Some(handle) = &s.app_handle {
        position_near_tray(handle, &s.tray, 1.0);
        handle.open();
        return true;
    }
    false
}

fn on_quit_cleanup(s: &mut AppState, cleanup: QuitCleanup, _tx: &mut Tx) {
    s.shutting_down = true;
    s.ready = false;
    s.stop_downloads_poller();
    s.set_tray_tooltip("Couch Cue - stopping");

    if s.backend.is_stopped() {
        cleanup.finish();
        return;
    }

    let backend = s.backend.clone();
    let _ = std::thread::Builder::new()
        .name("couch-shutdown".into())
        .spawn(move || {
            backend.shutdown_graceful(Duration::from_secs(30));
            cleanup.finish();
        });
}

fn on_quit(s: &mut AppState, _tx: &mut Tx) {
    s.backend.force_kill();
}

fn install_tray(app_handle: AppHandle<AppState>, tray_slot: TraySlot) {
    let menu = vec![
        TrayItem::action("connect", "Show connect code"),
        TrayItem::action("downloads", "Downloads"),
        TrayItem::action("settings", "Settings"),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit Couch Cue"),
    ];
    let spec = TraySpec::new(APP_ID, "Couch Cue", load_tray_icon())
        .tooltip("Couch Cue - starting")
        .menu(menu);

    let cb_handle = app_handle.clone();
    let cb_tray = Arc::clone(&tray_slot);

    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token } => {
            show_view(&cb_handle, &cb_tray, ViewTab::Connect, token);
        }
        TrayEvent::Menu(id) => match id.as_str() {
            "connect" => show_view(&cb_handle, &cb_tray, ViewTab::Connect, None),
            "downloads" => show_view(&cb_handle, &cb_tray, ViewTab::Downloads, None),
            "settings" => show_view(&cb_handle, &cb_tray, ViewTab::Settings, None),
            "quit" => cb_handle.request_quit(),
            _ => {}
        },
        _ => {}
    }) {
        Ok(tray) => {
            *tray_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tray);
        }
        Err(err) => {
            eprintln!("Couch Cue: system tray unavailable: {err}");
            app_handle.open();
        }
    }
}

fn show_view(
    handle: &AppHandle<AppState>,
    tray_slot: &TraySlot,
    view: ViewTab,
    token: Option<String>,
) {
    position_near_tray(handle, tray_slot, 1.0);
    handle.update(move |s, _| {
        s.switch_view(view);
    });
    if let Some(tok) = token {
        handle.activate(tok);
    } else {
        handle.open();
    }
}

fn position_near_tray(handle: &AppHandle<AppState>, tray_slot: &TraySlot, scale: f32) {
    let tray_rect = tray_slot
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|tray| tray.rect()))
        .map(|r| (r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64));

    if let Some(area) = win32::work_area_for_tray(tray_rect) {
        let s = scale.max(1.0);
        let win_w = (WINDOW_SIZE.0 * s).round() as i32;
        let win_h = (WINDOW_SIZE.1 * s).round() as i32;
        let margin = (TRAY_MARGIN_PX as f32 * s).round() as i32;
        let pos = win32::anchor_bottom_right(area, win_w, win_h, margin);
        handle.set_position(pos);
    }
}
