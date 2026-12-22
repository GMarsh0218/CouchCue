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
    App, AppHandle, AppSpec, Key, KeyEvent, QuitCleanup, Titlebar, Tray, TrayEvent, TrayItem,
    TraySpec, Tx, WindowBackdrop, WindowHandle, WindowOptions,
};

use backend::{BackendProcess, resolve_app_root};
use qr::{install_app_icon, load_tray_icon};
use state::{AppState, FrameMetricsSlot, SettingsTab, ThemePreference, TraySlot, ViewTab};

const APP_ID: &str = "com.couchcue.desktop";
const WINDOW_SIZE: (f32, f32) = (440.0, 540.0);
const MIN_WINDOW_SIZE: (f32, f32) = (420.0, 500.0);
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
    let frame_slot: FrameMetricsSlot = Arc::new(Mutex::new(None));

    let spec = AppSpec::<AppState> {
        min_size: Some(MIN_WINDOW_SIZE),
        on_key: Some(on_key),
        scenes: &[
            ("connect", |s: &mut AppState| {
                s.populate_sample_ready();
                s.view = ViewTab::Connect;
            }),
            ("downloads", |s: &mut AppState| s.scene_downloads(false)),
            ("downloads-empty", |s: &mut AppState| {
                s.scene_downloads(true)
            }),
            ("starting", |s: &mut AppState| s.scene_starting()),
            ("error", |s: &mut AppState| s.scene_error()),
            ("settings", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Root);
            }),
            ("settings-connections", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Prowlarr);
            }),
            ("settings-tmdb", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Tmdb);
            }),
            ("settings-folders", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Folders);
            }),
            ("settings-downloads", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Downloads);
            }),
            ("settings-access", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Access);
            }),
            ("settings-credits", |s: &mut AppState| {
                s.scene_settings(SettingsTab::Credits);
            }),
        ],
        ..AppSpec::new(
            "Couch Cue",
            WINDOW_SIZE,
            AppState::default_scene,
            view::view,
        )
    };

    let window_options = WindowOptions::default()
        .transparent(true)
        .windows(|w| w.skip_taskbar(true));

    let mut app = App::new(spec)
        .window_options(window_options)
        .titlebar(Titlebar::new(view::TITLEBAR_HEIGHT))
        .color_scheme(ThemePreference::load().color_scheme())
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
    let init_frame = Arc::clone(&frame_slot);

    let window_tray = Arc::clone(&tray_slot);
    let window_frame = Arc::clone(&frame_slot);
    let window_handle_ref = app_handle.clone();
    let released_frame = Arc::clone(&frame_slot);

    if !headless {
        install_tray(
            app_handle.clone(),
            Arc::clone(&tray_slot),
            Arc::clone(&frame_slot),
        );

        let backend_handle = app_handle.clone();
        let root = resolve_app_root();
        let backend = BackendProcess::start(root, move |event| {
            backend_handle.update(move |s, _| {
                s.apply_backend_event(event);
            });
        });

        app = app.init(move || {
            let mut s = AppState::new(Some(init_handle), init_tray, init_frame);
            s.backend = backend;
            s
        });
    } else {
        app = app.init(AppState::default_scene);
    }

    app.on_window(move |window: &WindowHandle| {
        position_live_window(window, &window_handle_ref, &window_tray, &window_frame);
    })
    .on_window_released(move |window: &WindowHandle| {
        record_live_frame_metrics(window, &released_frame);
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
        Key::Escape
            if s.view == ViewTab::Settings
                && (s.confirm_invite.is_some() || s.confirm_device.is_some()) =>
        {
            s.confirm_invite = None;
            s.confirm_device = None;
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
        Key::Escape if s.view == ViewTab::Downloads && s.downloads.open_menu_id.is_some() => {
            s.close_torrent_menu();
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

fn on_reopen(s: &mut AppState, has_visible_windows: bool, _tx: &mut Tx) -> bool {
    s.switch_view(ViewTab::Connect);
    if let Some(handle) = &s.app_handle {
        if !has_visible_windows && !handle.is_visible() {
            position_near_tray(handle, &s.tray, &s.frame_metrics);
        }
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

fn install_tray(
    app_handle: AppHandle<AppState>,
    tray_slot: TraySlot,
    frame_slot: FrameMetricsSlot,
) {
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
    let cb_frame = Arc::clone(&frame_slot);

    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token } => {
            show_view(&cb_handle, &cb_tray, &cb_frame, ViewTab::Connect, token);
        }
        TrayEvent::Menu(id) => match id.as_str() {
            "connect" => show_view(&cb_handle, &cb_tray, &cb_frame, ViewTab::Connect, None),
            "downloads" => show_view(&cb_handle, &cb_tray, &cb_frame, ViewTab::Downloads, None),
            "settings" => show_view(&cb_handle, &cb_tray, &cb_frame, ViewTab::Settings, None),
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
    frame_slot: &FrameMetricsSlot,
    view: ViewTab,
    token: Option<String>,
) {
    if !handle.is_visible() {
        position_near_tray(handle, tray_slot, frame_slot);
    }
    handle.update(move |s, _| {
        s.switch_view(view);
    });
    if let Some(tok) = token {
        handle.activate(tok);
    } else {
        handle.open();
    }
}

fn tray_rect_of(tray_slot: &TraySlot) -> Option<(f64, f64, f64, f64)> {
    tray_slot
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|tray| tray.rect()))
        .map(|r| (r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64))
}

fn win32_hwnd(window: &WindowHandle) -> Option<isize> {
    window
        .with_raw_handle(|raw| match raw.as_raw() {
            rune::raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        })
        .ok()
        .flatten()
}

fn record_live_frame_metrics(
    window: &WindowHandle,
    frame_slot: &FrameMetricsSlot,
) -> Option<(isize, win32::WindowFrameMetrics)> {
    let hwnd = win32_hwnd(window)?;
    let fallback_scale = window.scale().unwrap_or(1.0) as f32;
    let metrics = win32::window_frame_metrics(hwnd, fallback_scale)?;
    if let Ok(mut guard) = frame_slot.lock() {
        *guard = Some(metrics);
    }
    Some((hwnd, metrics))
}

fn position_near_tray(
    handle: &AppHandle<AppState>,
    tray_slot: &TraySlot,
    frame_slot: &FrameMetricsSlot,
) {
    let Some(mon) = win32::work_area_for_tray(tray_rect_of(tray_slot)) else {
        return;
    };
    let saved = frame_slot.lock().ok().and_then(|guard| *guard);
    let metrics = match saved {
        Some(prev) => prev.scaled_to(mon.scale),
        None => {
            win32::WindowFrameMetrics::from_logical_client(WINDOW_SIZE.0, WINDOW_SIZE.1, mon.scale)
        }
    };
    let margin = (TRAY_MARGIN_PX as f32 * mon.scale).round() as i32;
    let pos = win32::anchor_bottom_right_with_insets(mon.area, metrics, margin);
    handle.set_position(pos);
}

fn position_live_window(
    window: &WindowHandle,
    handle: &AppHandle<AppState>,
    tray_slot: &TraySlot,
    frame_slot: &FrameMetricsSlot,
) {
    let Some((hwnd, metrics)) = record_live_frame_metrics(window, frame_slot) else {
        return;
    };
    let Some(mon) = win32::work_area_for_tray(tray_rect_of(tray_slot)) else {
        return;
    };
    let metrics = metrics.scaled_to(mon.scale);
    let margin = (TRAY_MARGIN_PX as f32 * mon.scale).round() as i32;
    let pos = win32::anchor_bottom_right_with_insets(mon.area, metrics, margin);
    // Move synchronously while the newly created window is still cloaked so it never flashes
    // before Rune drains the queued `AppHandle::set_position` update.
    win32::move_window_now(hwnd, pos);
    handle.set_position(pos);
}
