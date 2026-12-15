//! Application state, background API requests, and headless preview scenes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rune::{
    AppHandle, FileDialogOptions, Pixels, SecretInput, TextEdit, Tray, Tx,
};

use crate::api::{
    self, IntegrationsData, MediaLibrariesData, OptionsData, OptionsErrorTab, ProwlarrIndexer,
    SecretAction,
};
use crate::backend::{BackendEvent, BackendProcess};
use crate::qr::render_qr_pixels;
use crate::win32::WindowFrameMetrics;

pub type TraySlot = Arc<Mutex<Option<Tray>>>;
pub type FrameMetricsSlot = Arc<Mutex<Option<WindowFrameMetrics>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewTab {
    Connect,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Connections,
    Folders,
    Downloads,
    Credits,
}

impl SettingsTab {
    pub const ALL: [(SettingsTab, &'static str); 4] = [
        (Self::Connections, "Connections"),
        (Self::Folders, "Folders"),
        (Self::Downloads, "Downloads"),
        (Self::Credits, "Credits"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropdownId {
    ReleaseProvider,
    ProwlarrKeyAction,
    TmdbTokenAction,
    SeedingMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderField {
    Download,
    Movies,
    Tv,
}

pub struct ConnectionsForm {
    pub snapshot: Option<IntegrationsData>,
    pub loading: bool,
    pub busy: bool,
    pub release_provider: String,
    pub prowlarr_url: TextEdit,
    pub prowlarr_indexer_ids: TextEdit,
    pub prowlarr_redirect_hosts: TextEdit,
    pub prowlarr_key_action: SecretAction,
    pub prowlarr_key_secret: SecretInput,
    pub tmdb_action: SecretAction,
    pub tmdb_secret: SecretInput,
    pub indexers: Vec<ProwlarrIndexer>,
    pub error: String,
    pub message: String,
}

impl Default for ConnectionsForm {
    fn default() -> Self {
        Self {
            snapshot: None,
            loading: false,
            busy: false,
            release_provider: "auto".to_string(),
            prowlarr_url: TextEdit::new(""),
            prowlarr_indexer_ids: TextEdit::new(""),
            prowlarr_redirect_hosts: TextEdit::new(""),
            prowlarr_key_action: SecretAction::Keep,
            prowlarr_key_secret: SecretInput::empty().single_line(),
            tmdb_action: SecretAction::Keep,
            tmdb_secret: SecretInput::empty().single_line(),
            indexers: Vec::new(),
            error: String::new(),
            message: String::new(),
        }
    }
}

impl ConnectionsForm {
    pub fn apply_snapshot(&mut self, data: IntegrationsData) {
        self.release_provider = if data.release_provider.is_empty() {
            "auto".to_string()
        } else {
            data.release_provider.clone()
        };
        self.prowlarr_url = TextEdit::new(data.prowlarr_url.clone());
        let ids = data
            .prowlarr_indexer_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        self.prowlarr_indexer_ids = TextEdit::new(ids);
        self.prowlarr_redirect_hosts = TextEdit::new(data.prowlarr_redirect_hosts.join(", "));
        self.prowlarr_key_action = SecretAction::Keep;
        self.prowlarr_key_secret.clear_and_hide();
        self.tmdb_action = SecretAction::Keep;
        self.tmdb_secret.clear_and_hide();
        self.snapshot = Some(data);
    }

    pub fn is_controlled(&self, field: &str) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.environment_controlled.iter().any(|f| f == field))
    }
}

pub struct OptionsForm {
    pub loaded: bool,
    pub loading: bool,
    pub saving: bool,
    pub finding: bool,
    pub picking: bool,
    pub download_folder: TextEdit,
    pub movies_folder: TextEdit,
    pub tv_folder: TextEdit,
    pub download_limit: TextEdit,
    pub upload_limit: TextEdit,
    pub max_downloads: TextEdit,
    pub seeding_mode: String,
    pub seed_ratio: TextEdit,
    pub libraries: Option<MediaLibrariesData>,
    pub error: String,
    pub message: String,
}

impl Default for OptionsForm {
    fn default() -> Self {
        Self {
            loaded: false,
            loading: false,
            saving: false,
            finding: false,
            picking: false,
            download_folder: TextEdit::new(""),
            movies_folder: TextEdit::new(""),
            tv_folder: TextEdit::new(""),
            download_limit: TextEdit::new("0"),
            upload_limit: TextEdit::new("0"),
            max_downloads: TextEdit::new("3"),
            seeding_mode: "ratio".to_string(),
            seed_ratio: TextEdit::new("1"),
            libraries: None,
            error: String::new(),
            message: String::new(),
        }
    }
}

impl OptionsForm {
    pub fn apply_options(&mut self, data: OptionsData) {
        self.loaded = true;
        self.download_folder = TextEdit::new(data.download_folder);
        self.movies_folder = TextEdit::new(data.movies_folder);
        self.tv_folder = TextEdit::new(data.tv_folder);
        self.download_limit = TextEdit::new(data.download_limit_ki_b.to_string());
        self.upload_limit = TextEdit::new(data.upload_limit_ki_b.to_string());
        self.max_downloads = TextEdit::new(data.max_downloads.to_string());
        self.seeding_mode = if data.seeding_mode.is_empty() {
            "ratio".to_string()
        } else {
            data.seeding_mode
        };
        let ratio_str = if data.seed_ratio.fract() == 0.0 {
            format!("{}", data.seed_ratio as i64)
        } else {
            format!("{}", data.seed_ratio)
        };
        self.seed_ratio = TextEdit::new(ratio_str);
    }

    pub fn locked(&self) -> bool {
        self.saving || self.finding || self.picking
    }
}

pub struct AppState {
    pub app_handle: Option<AppHandle<AppState>>,
    pub backend: BackendProcess,
    pub tray: TraySlot,
    pub frame_metrics: FrameMetricsSlot,

    pub ready: bool,
    pub shutting_down: bool,
    pub desktop_origin: String,
    pub code: String,
    pub phone_link: String,
    pub phone_error: String,
    pub qr_bits: String,
    pub qr_pixels: Option<Pixels>,
    pub error: String,

    pub view: ViewTab,
    pub settings_tab: SettingsTab,
    pub open_dropdown: Option<DropdownId>,
    pub toast: String,
    pub window_focused: bool,

    pub connections: ConnectionsForm,
    pub options: OptionsForm,
}

impl AppState {
    pub fn new(
        app_handle: Option<AppHandle<AppState>>,
        tray: TraySlot,
        frame_metrics: FrameMetricsSlot,
    ) -> Self {
        Self {
            app_handle,
            backend: BackendProcess::idle(),
            tray,
            frame_metrics,
            ready: false,
            shutting_down: false,
            desktop_origin: String::new(),
            code: String::new(),
            phone_link: String::new(),
            phone_error: String::new(),
            qr_bits: String::new(),
            qr_pixels: None,
            error: String::new(),
            view: ViewTab::Connect,
            settings_tab: SettingsTab::Connections,
            open_dropdown: None,
            toast: String::new(),
            window_focused: true,
            connections: ConnectionsForm::default(),
            options: OptionsForm::default(),
        }
    }

    /// Default scene constructor for headless tooling (`--snap`, `--tree`, `--script`).
    pub fn default_scene() -> Self {
        let mut s = Self::new(None, Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
        s.populate_sample_ready();
        s
    }

    pub fn set_tray_tooltip(&self, tooltip: &str) {
        if let Ok(guard) = self.tray.lock() {
            if let Some(tray) = guard.as_ref() {
                tray.set_tooltip(tooltip);
            }
        }
    }

    pub fn status_label(&self) -> &'static str {
        if self.shutting_down {
            "Stopping…"
        } else if !self.error.is_empty() {
            "Needs attention"
        } else if self.ready {
            "Running on this PC"
        } else {
            "Starting…"
        }
    }

    pub fn apply_backend_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::DesktopOrigin(origin) => {
                self.desktop_origin = origin;
            }
            BackendEvent::PhoneLink(link) => {
                self.phone_link = link;
            }
            BackendEvent::PhoneQr(bits) => {
                self.qr_pixels = render_qr_pixels(&bits);
                self.qr_bits = bits;
            }
            BackendEvent::PhoneError(err) => {
                self.phone_error = err;
            }
            BackendEvent::PairingCode(code) => {
                self.code = code;
            }
            BackendEvent::Failed(message) => {
                self.ready = false;
                self.error = message;
                self.set_tray_tooltip("Couch Cue - unavailable");
                if let Some(handle) = &self.app_handle {
                    handle.open();
                }
                return;
            }
        }

        if !self.desktop_origin.is_empty()
            && !self.code.is_empty()
            && !self.ready
            && !self.shutting_down
        {
            self.ready = true;
            self.error.clear();
            self.set_tray_tooltip("Couch Cue - running");
            if self.view == ViewTab::Settings {
                self.ensure_settings_loaded();
            }
        }
    }

    pub fn switch_view(&mut self, view: ViewTab) {
        self.view = view;
        self.toast.clear();
        self.open_dropdown = None;
        if view == ViewTab::Settings && self.ready {
            self.ensure_settings_loaded();
        }
    }

    pub fn switch_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.open_dropdown = None;
    }

    pub fn toggle_dropdown(&mut self, id: DropdownId) {
        if self.open_dropdown == Some(id) {
            self.open_dropdown = None;
        } else {
            self.open_dropdown = Some(id);
        }
    }

    pub fn ensure_settings_loaded(&mut self) {
        if !self.ready || self.shutting_down {
            return;
        }
        if self.connections.snapshot.is_none() && !self.connections.loading {
            self.load_connections();
        }
        if !self.options.loaded && !self.options.loading {
            self.load_options();
        }
    }

    pub fn load_connections(&mut self) {
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        if !self.ready || self.shutting_down {
            return;
        }
        self.connections.loading = true;
        self.connections.error.clear();
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("load integrations", move || {
            let result = api::fetch_integrations(&origin, &code);
            handle.update(move |s, _| {
                s.connections.loading = false;
                match result {
                    Ok(data) => s.connections.apply_snapshot(data),
                    Err(err) => s.connections.error = err,
                }
            });
        });
    }

    pub fn load_options(&mut self) {
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        if !self.ready || self.shutting_down {
            return;
        }
        self.options.loading = true;
        self.options.error.clear();
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("load options", move || {
            let result = api::fetch_options(&origin, &code);
            handle.update(move |s, _| {
                s.options.loading = false;
                match result {
                    Ok(data) => s.options.apply_options(data),
                    Err(err) => s.options.error = err,
                }
            });
        });
    }

    pub fn save_or_test_connections(&mut self, test_provider: Option<&'static str>) {
        if self.connections.busy || !self.ready || self.shutting_down {
            return;
        }
        self.open_dropdown = None;
        self.connections.error.clear();
        self.connections.message.clear();

        let env_controlled = self
            .connections
            .snapshot
            .as_ref()
            .map(|s| s.environment_controlled.clone())
            .unwrap_or_default();

        let payload_res = self.connections.prowlarr_key_secret.expose_secret(|pk| {
            self.connections.tmdb_secret.expose_secret(|tk| {
                api::build_integrations_payload(
                    &env_controlled,
                    &self.connections.release_provider,
                    &self.connections.prowlarr_url.text,
                    &self.connections.prowlarr_indexer_ids.text,
                    &self.connections.prowlarr_redirect_hosts.text,
                    self.connections.prowlarr_key_action,
                    pk,
                    self.connections.tmdb_action,
                    tk,
                )
            })
        });

        let payload = match payload_res {
            Ok(p) => p,
            Err(err) => {
                self.connections.error = err;
                return;
            }
        };

        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode without a live server.
            self.connections.prowlarr_key_action = SecretAction::Keep;
            self.connections.prowlarr_key_secret.clear_and_hide();
            self.connections.tmdb_action = SecretAction::Keep;
            self.connections.tmdb_secret.clear_and_hide();
            self.connections.message = match test_provider {
                Some("prowlarr") => "Prowlarr connection succeeded.".to_string(),
                Some("tmdb") => "TMDB connection succeeded.".to_string(),
                _ => "Connection settings saved.".to_string(),
            };
            return;
        };

        self.connections.busy = true;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();

        let _ = rune::task::spawn("save connections", move || {
            let saved = api::save_integrations(&origin, &code, &payload);
            let test_res = match (&saved, test_provider) {
                (Ok(_), Some(provider)) => Some((provider, api::test_integration(&origin, &code, provider))),
                _ => None,
            };
            handle.update(move |s, _| {
                s.connections.busy = false;
                match saved {
                    Ok(snapshot) => {
                        s.connections.apply_snapshot(snapshot);
                        match test_res {
                            None => {
                                s.connections.message = "Connection settings saved.".to_string();
                            }
                            Some(("prowlarr", Ok(res))) => {
                                s.connections.indexers = res.indexers;
                                let ver = res
                                    .version
                                    .as_deref()
                                    .filter(|v| !v.is_empty())
                                    .map(|v| format!(" (version {v})"))
                                    .unwrap_or_default();
                                let warn = if res.warnings.is_empty() {
                                    String::new()
                                } else {
                                    format!(" {}", res.warnings.join(" "))
                                };
                                s.connections.message =
                                    format!("Prowlarr connection succeeded{ver}.{warn}");
                            }
                            Some((_, Ok(_))) => {
                                s.connections.message = "TMDB connection succeeded.".to_string();
                            }
                            Some((_, Err(err))) => {
                                s.connections.error = err;
                            }
                        }
                    }
                    Err(err) => {
                        s.connections.error = err;
                    }
                }
            });
        });
    }

    pub fn save_options(&mut self) {
        if self.options.locked() || !self.ready || self.shutting_down {
            return;
        }
        self.open_dropdown = None;
        self.options.error.clear();
        self.options.message.clear();

        let validated = api::validate_options_form(
            &self.options.download_folder.text,
            &self.options.movies_folder.text,
            &self.options.tv_folder.text,
            &self.options.download_limit.text,
            &self.options.upload_limit.text,
            &self.options.max_downloads.text,
            &self.options.seeding_mode,
            &self.options.seed_ratio.text,
        );

        let payload = match validated {
            Ok(p) => p,
            Err((tab, msg)) => {
                self.settings_tab = match tab {
                    OptionsErrorTab::Folders => SettingsTab::Folders,
                    OptionsErrorTab::Downloads => SettingsTab::Downloads,
                };
                self.options.error = msg;
                return;
            }
        };

        let Some(handle) = self.app_handle.clone() else {
            self.options.apply_options(payload);
            self.options.message =
                "Settings saved on your computer. Available to every paired device.".to_string();
            return;
        };

        self.options.saving = true;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("save options", move || {
            let result = api::save_options(&origin, &code, &payload);
            handle.update(move |s, _| {
                s.options.saving = false;
                match result {
                    Ok(data) => {
                        s.options.apply_options(data);
                        s.options.message =
                            "Settings saved on your computer. Available to every paired device."
                                .to_string();
                    }
                    Err(err) => s.options.error = err,
                }
            });
        });
    }

    pub fn find_libraries(&mut self) {
        if self.options.locked() || !self.ready || self.shutting_down {
            return;
        }
        self.open_dropdown = None;
        self.options.error.clear();
        self.options.libraries = None;

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        self.options.finding = true;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("find media libraries", move || {
            let result = api::fetch_media_libraries(&origin, &code);
            handle.update(move |s, _| {
                s.options.finding = false;
                match result {
                    Ok(data) => s.options.libraries = Some(data),
                    Err(err) => s.options.error = err,
                }
            });
        });
    }

    pub fn browse_folder(&mut self, field: FolderField, tx: &mut Tx) {
        if self.options.locked() {
            return;
        }
        self.open_dropdown = None;
        self.options.error.clear();
        self.options.picking = true;

        let current = match field {
            FolderField::Download => self.options.download_folder.text.trim(),
            FolderField::Movies => self.options.movies_folder.text.trim(),
            FolderField::Tv => self.options.tv_folder.text.trim(),
        };
        let directory = if current.is_empty() {
            None
        } else {
            let pb = PathBuf::from(current);
            pb.is_dir().then_some(pb)
        };
        let opts = FileDialogOptions {
            title: "Choose a folder on this computer".to_string(),
            directory,
            ..Default::default()
        };
        tx.open_folder(opts, move |s: &mut AppState, result, _| {
            s.options.picking = false;
            match result {
                Ok(Some(path)) => {
                    let text = path.to_string_lossy().into_owned();
                    match field {
                        FolderField::Download => s.options.download_folder = TextEdit::new(text),
                        FolderField::Movies => s.options.movies_folder = TextEdit::new(text),
                        FolderField::Tv => s.options.tv_folder = TextEdit::new(text),
                    }
                    s.options.message.clear();
                }
                Ok(None) => {}
                Err(err) => {
                    s.options.error = err.to_string();
                }
            }
        });
    }

    pub fn copy_phone_link(&mut self, tx: &mut Tx) {
        if self.phone_link.is_empty() {
            return;
        }
        tx.copy(self.phone_link.clone());
        self.toast = "Link copied.".to_string();
    }

    pub fn copy_code(&mut self, tx: &mut Tx) {
        if self.code.is_empty() {
            return;
        }
        tx.copy(self.code.clone());
        self.toast = "Connect code copied.".to_string();
    }

    pub fn open_pc_app(&mut self, tx: &mut Tx) {
        if !self.ready || self.desktop_origin.is_empty() {
            return;
        }
        let url = format!("{}/", self.desktop_origin);
        if let Err(err) = tx.open_url(&url) {
            self.toast = format!("Could not open browser: {err}");
        }
    }

    pub fn open_external_url(&mut self, url: &str, tx: &mut Tx) {
        if let Err(err) = tx.open_url(url) {
            self.toast = format!("Could not open link: {err}");
        }
    }

    // --- Headless preview & test scenes ---

    pub fn populate_sample_ready(&mut self) {
        self.ready = true;
        self.desktop_origin = "http://127.0.0.1:8765".to_string();
        self.code = "123456".to_string();
        self.phone_link = "http://192.168.1.42:8765/".to_string();
        let bits = sample_qr_bits();
        self.qr_pixels = render_qr_pixels(&bits);
        self.qr_bits = bits;

        self.connections.apply_snapshot(IntegrationsData {
            release_provider: "auto".to_string(),
            effective_release_provider: "yts".to_string(),
            prowlarr_url: "http://localhost:9696".to_string(),
            prowlarr_indexer_ids: vec![],
            prowlarr_redirect_hosts: vec![],
            environment_controlled: vec!["prowlarrUrl".to_string()],
            prowlarr_configured: false,
            tmdb_configured: true,
            prowlarr_api_key_set: false,
            tmdb_read_access_token_set: true,
        });
        self.options.apply_options(OptionsData {
            download_folder: r"C:\Users\gmars\Downloads\CouchCue".to_string(),
            movies_folder: r"D:\Media\Movies".to_string(),
            tv_folder: r"D:\Media\TV Shows".to_string(),
            download_limit_ki_b: 0,
            upload_limit_ki_b: 500,
            max_downloads: 3,
            seeding_mode: "ratio".to_string(),
            seed_ratio: 1.0,
        });
    }

    pub fn scene_starting(&mut self) {
        *self = Self::new(None, Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
        self.view = ViewTab::Connect;
    }

    pub fn scene_error(&mut self) {
        *self = Self::new(None, Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
        self.error = "Build Couch Cue first with Build-Tray.ps1.".to_string();
        self.view = ViewTab::Connect;
    }

    pub fn scene_settings(&mut self, tab: SettingsTab) {
        self.populate_sample_ready();
        self.view = ViewTab::Settings;
        self.settings_tab = tab;
        if tab == SettingsTab::Folders {
            self.options.libraries = Some(MediaLibrariesData {
                servers: vec!["Jellyfin".to_string()],
                items: vec![
                    api::MediaLibraryItem {
                        source: "Jellyfin".to_string(),
                        name: "Movies".to_string(),
                        kind: "moviesFolder".to_string(),
                        path: r"D:\Media\Movies".to_string(),
                    },
                    api::MediaLibraryItem {
                        source: "Jellyfin".to_string(),
                        name: "TV Shows".to_string(),
                        kind: "tvFolder".to_string(),
                        path: r"D:\Media\TV Shows".to_string(),
                    },
                ],
                warnings: vec![],
            });
        }
    }
}

/// Generates a deterministic 25x25 QR-like bit pattern (with 3 finder patterns) for offline previews.
fn sample_qr_bits() -> String {
    const N: usize = 25;
    let mut grid = vec![false; N * N];
    let draw_finder = |g: &mut [bool], ox: usize, oy: usize| {
        for y in 0..7 {
            for x in 0..7 {
                let border = x == 0 || x == 6 || y == 0 || y == 6;
                let center = (2..=4).contains(&x) && (2..=4).contains(&y);
                g[(oy + y) * N + (ox + x)] = border || center;
            }
        }
    };
    draw_finder(&mut grid, 0, 0);
    draw_finder(&mut grid, N - 7, 0);
    draw_finder(&mut grid, 0, N - 7);
    for y in 0..N {
        for x in 0..N {
            let in_finder = (x < 8 && y < 8)
                || (x >= N - 8 && y < 8)
                || (x < 8 && y >= N - 8);
            if !in_finder {
                grid[y * N + x] = ((x * 7 + y * 13 + (x ^ y) * 3) % 5) < 2;
            }
        }
    }
    grid.into_iter().map(|b| if b { '1' } else { '0' }).collect()
}
