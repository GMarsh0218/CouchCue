//! Application state, background API requests, and headless preview scenes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const POSTER_RETRY_COOLDOWN: Duration = Duration::from_secs(60);

use rune::{AppHandle, FileDialogOptions, Pixels, SecretInput, TextEdit, Tray, Tx};

use crate::api::{
    self, IntegrationsData, MediaLibrariesData, OptionsData, ProwlarrIndexer, SecretAction,
    ServerStatusData, TorrentItem,
};
use crate::backend::{BackendEvent, BackendProcess};
use crate::qr::render_qr_pixels;
use crate::win32::WindowFrameMetrics;

pub type TraySlot = Arc<Mutex<Option<Tray>>>;
pub type FrameMetricsSlot = Arc<Mutex<Option<WindowFrameMetrics>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewTab {
    Connect,
    Downloads,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    /// Matches the native title bar and Mica backdrop to the chosen palette.
    pub fn color_scheme(self) -> rune::ColorScheme {
        match self {
            Self::System => rune::ColorScheme::System,
            Self::Light => rune::ColorScheme::Light,
            Self::Dark => rune::ColorScheme::Dark,
        }
    }

    pub fn load() -> Self {
        if cfg!(test) {
            return Self::System;
        }
        let Some(path) = Self::path() else {
            return Self::System;
        };
        match std::fs::read_to_string(path).ok().as_deref().map(str::trim) {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn save(self) {
        if cfg!(test) {
            return;
        }
        let Some(path) = Self::path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let val = match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        };
        let _ = std::fs::write(path, val);
    }

    fn path() -> Option<PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
            .or_else(|| std::env::var_os("HOME"))?;
        Some(
            PathBuf::from(base)
                .join("CouchCue")
                .join("desktop-theme.txt"),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Root,
    Prowlarr,
    Tmdb,
    Folders,
    Downloads,
    Access,
    Credits,
}

/// The part of the connection settings a save applies to. Drafts outside it are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionsScope {
    ReleaseSource,
    Prowlarr,
    Tmdb,
}

/// The part of the download options a save applies to. Drafts outside it are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionsScope {
    Folders,
    Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropdownId {
    ReleaseProvider,
    SeedingMode,
    DownloadFilter,
    MoveDestination,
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
    pub prowlarr_advanced_open: bool,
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
            prowlarr_advanced_open: false,
            indexers: Vec::new(),
            error: String::new(),
            message: String::new(),
        }
    }
}

impl ConnectionsForm {
    pub fn apply_snapshot(&mut self, data: IntegrationsData) {
        self.apply_prowlarr(&data);
        self.apply_tmdb();
        self.set_snapshot(data);
    }

    pub fn apply_saved(&mut self, data: IntegrationsData, scope: ConnectionsScope) {
        match scope {
            ConnectionsScope::ReleaseSource => {}
            ConnectionsScope::Prowlarr => self.apply_prowlarr(&data),
            ConnectionsScope::Tmdb => self.apply_tmdb(),
        }
        self.set_snapshot(data);
    }

    fn set_snapshot(&mut self, data: IntegrationsData) {
        self.snapshot = Some(data);
        self.reset_release_provider();
    }

    /// Shows the saved release source again, for example after a failed save.
    fn reset_release_provider(&mut self) {
        self.release_provider = self
            .snapshot
            .as_ref()
            .map(|s| s.release_provider.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "auto".to_string());
    }

    fn apply_tmdb(&mut self) {
        self.tmdb_action = SecretAction::Keep;
        self.tmdb_secret.clear_and_hide();
    }

    fn apply_prowlarr(&mut self, data: &IntegrationsData) {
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
        // Reveal saved advanced values; the toggle can still collapse them.
        self.prowlarr_advanced_open |=
            !data.prowlarr_indexer_ids.is_empty() || !data.prowlarr_redirect_hosts.is_empty();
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
        self.apply_saved(&data, OptionsScope::Folders);
        self.apply_saved(&data, OptionsScope::Limits);
    }

    pub fn apply_saved(&mut self, data: &OptionsData, scope: OptionsScope) {
        if scope == OptionsScope::Folders {
            self.download_folder = TextEdit::new(data.download_folder.clone());
            self.movies_folder = TextEdit::new(data.movies_folder.clone());
            self.tv_folder = TextEdit::new(data.tv_folder.clone());
            return;
        }
        self.download_limit = TextEdit::new(data.download_limit_ki_b.to_string());
        self.upload_limit = TextEdit::new(data.upload_limit_ki_b.to_string());
        self.max_downloads = TextEdit::new(data.max_downloads.to_string());
        self.seeding_mode = if data.seeding_mode.is_empty() {
            "ratio".to_string()
        } else {
            data.seeding_mode.clone()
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmDownloadAction {
    Remove {
        delete_files: bool,
        torrent_id: String,
        name: String,
    },
    RecoverStorage {
        torrent_id: String,
        name: String,
        choice: &'static str,
        path: String,
    },
}

pub struct MoveDownloadForm {
    pub torrent_id: String,
    pub torrent_name: String,
    pub is_finished: bool,
    pub folder_key: String,
    pub movies_folder: String,
    pub tv_folder: String,
    pub custom_path: TextEdit,
    pub loading_options: bool,
    pub busy: bool,
    pub picking: bool,
    pub error: String,
}

#[derive(Clone)]
pub enum PosterLoadState {
    Loading,
    Ready(Pixels),
    Failed(Instant),
}

pub struct DownloadsState {
    pub items: Vec<TorrentItem>,
    pub posters: HashMap<String, PosterLoadState>,
    pub loaded: bool,
    pub loading: bool,
    pub engine_ready: bool,
    pub engine_error: String,
    pub move_enabled: bool,
    pub filter: String,
    pub show_advanced: bool,
    pub open_menu_id: Option<String>,
    pub show_details: bool,
    pub busy_torrent_id: Option<String>,
    pub busy_action: Option<&'static str>,
    pub error: String,
    pub action_error: String,
    pub message: String,
    pub confirm: Option<ConfirmDownloadAction>,
    pub moving: Option<MoveDownloadForm>,
    pub data_gen: u64,
    pub pending_refresh: bool,
    pub poller_started: bool,
    pub poller_stop: Arc<AtomicBool>,
}

impl Default for DownloadsState {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            posters: HashMap::new(),
            loaded: false,
            loading: false,
            engine_ready: true,
            engine_error: String::new(),
            move_enabled: true,
            filter: "all".to_string(),
            show_advanced: false,
            open_menu_id: None,
            show_details: false,
            busy_torrent_id: None,
            busy_action: None,
            error: String::new(),
            action_error: String::new(),
            message: String::new(),
            confirm: None,
            moving: None,
            data_gen: 0,
            pending_refresh: false,
            poller_started: false,
            poller_stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl DownloadsState {
    pub fn summary(&self) -> (usize, usize, u64, u64) {
        let mut transferring = 0usize;
        let mut total_down = 0u64;
        let mut total_up = 0u64;
        for item in &self.items {
            if item.is_transferring() {
                transferring += 1;
            }
            total_down = total_down.saturating_add(item.download_payload_rate);
            total_up = total_up.saturating_add(item.upload_payload_rate);
        }
        (self.items.len(), transferring, total_down, total_up)
    }

    pub fn filtered_items(&self) -> Vec<&TorrentItem> {
        self.items
            .iter()
            .filter(|t| match self.filter.as_str() {
                "all" => true,
                "active" => t.is_transferring(),
                other => t.state == other,
            })
            .collect()
    }

    pub fn poster_pixels(&self, url: &str) -> Option<&Pixels> {
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        match self.posters.get(url) {
            Some(PosterLoadState::Ready(px)) => Some(px),
            _ => None,
        }
    }

    pub(crate) fn should_request_poster(&self, url: &str, now: Instant) -> bool {
        match self.posters.get(url) {
            None => true,
            Some(PosterLoadState::Failed(failed_at)) => {
                now.saturating_duration_since(*failed_at) >= POSTER_RETRY_COOLDOWN
            }
            Some(PosterLoadState::Loading | PosterLoadState::Ready(_)) => false,
        }
    }

    pub(crate) fn pending_poster_urls(&self, now: Instant) -> Vec<(String, String)> {
        let mut seen = HashSet::new();
        self.items
            .iter()
            .filter_map(|t| {
                let url = t.poster.trim();
                if url.is_empty() || !seen.insert(url) || !self.should_request_poster(url, now) {
                    None
                } else {
                    Some((t.torrent_id.clone(), url.to_string()))
                }
            })
            .collect()
    }

    pub fn any_action_busy(&self) -> bool {
        self.busy_torrent_id.is_some()
            || self
                .moving
                .as_ref()
                .is_some_and(|m| m.busy || m.picking || m.loading_options)
    }

    /// Invalidates any in-flight poll started before a mutation.
    pub fn invalidate_inflight_polls(&mut self) {
        self.data_gen = self.data_gen.wrapping_add(1);
    }

    /// Applies a completed fetch result if its generation is still current.
    /// Returns `true` when the caller should immediately kick off a fresh fetch
    /// (because a mutation occurred while this fetch was in flight or another refresh was queued).
    pub fn apply_fetch_result(
        &mut self,
        fetch_gen: u64,
        status_res: Result<ServerStatusData, String>,
        downloads_res: Option<Result<Vec<TorrentItem>, String>>,
    ) -> bool {
        self.loading = false;
        if fetch_gen != self.data_gen {
            self.pending_refresh = false;
            return true;
        }

        if let Ok(st) = status_res {
            self.engine_ready = st.torrent_engine_ready;
            self.engine_error = if st.torrent_engine_error.is_empty() {
                "Downloads are unavailable. Restart Couch Cue and try again.".to_string()
            } else {
                st.torrent_engine_error
            };
            self.move_enabled = st.torrent_move_enabled;
        }

        match downloads_res {
            Some(Ok(items)) => {
                self.reconcile_ephemeral_ui(&items);
                self.items = items;
                self.loaded = true;
                self.error.clear();
            }
            Some(Err(err)) => {
                self.error = err;
                self.loaded = true;
            }
            None => {
                self.loaded = true;
                self.error.clear();
            }
        }

        std::mem::take(&mut self.pending_refresh)
    }

    /// Drops stale confirmations or move forms when the underlying torrent disappeared
    /// or its recovery/move eligibility changed.
    pub fn reconcile_ephemeral_ui(&mut self, items: &[TorrentItem]) {
        if let Some(ref confirm) = self.confirm {
            let still_valid = match confirm {
                ConfirmDownloadAction::Remove { torrent_id, .. } => items
                    .iter()
                    .find(|t| &t.torrent_id == torrent_id)
                    .is_some_and(|t| !t.moving && !t.deletion_pending),
                ConfirmDownloadAction::RecoverStorage {
                    torrent_id,
                    choice,
                    path,
                    ..
                } => {
                    let idx = if *choice == "source" { 0 } else { 1 };
                    items
                        .iter()
                        .find(|t| &t.torrent_id == torrent_id)
                        .is_some_and(|t| {
                            !t.deletion_pending
                                && !t.recovery_metadata_fetching
                                && t.recovery_paths.len() == 2
                                && t.recovery_paths.get(idx).is_some_and(|p| p == path)
                        })
                }
            };
            if !still_valid {
                self.confirm = None;
            }
        }

        if let Some(ref mv) = self.moving {
            let still_valid = !self.move_enabled
                || items
                    .iter()
                    .find(|t| t.torrent_id == mv.torrent_id)
                    .is_some_and(|t| {
                        !t.moving && !t.deletion_pending && t.recovery_paths.is_empty()
                    });
            if !self.move_enabled || !still_valid {
                if !mv.busy && !mv.picking {
                    self.moving = None;
                }
            }
        }
    }
}

/// Validates that `raw` is a safe absolute directory path before dispatching to the OS shell.
/// Never permits files or relative paths. When `require_existing` is true, the directory must
/// also exist on disk.
pub fn validate_open_directory(raw: &str, require_existing: bool) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Folder path is empty or invalid.".to_string());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("Only absolute folder paths can be opened.".to_string());
    }
    match std::fs::metadata(&path) {
        Ok(meta) => {
            if meta.is_dir() {
                Ok(path)
            } else {
                Err("Only folders can be opened, not files.".to_string())
            }
        }
        Err(_) if !require_existing => Ok(path),
        Err(_) => Err("Folder does not exist on this computer.".to_string()),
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
    pub previous_view: ViewTab,
    pub settings_tab: SettingsTab,
    pub theme_preference: ThemePreference,
    pub open_dropdown: Option<DropdownId>,
    pub toast: String,
    pub window_focused: bool,

    pub devices: Vec<couch_core::device_auth::DeviceRecord>,
    pub devices_busy: bool,
    pub devices_error: String,
    pub invites: Vec<api::InviteItem>,
    pub invites_busy: bool,
    pub invites_error: String,
    pub invites_message: String,
    /// Paired device waiting for the user to confirm revoking access.
    pub confirm_device: Option<String>,
    /// Suggestion link waiting for the user to confirm its removal.
    pub confirm_invite: Option<String>,
    pub connections: ConnectionsForm,
    pub options: OptionsForm,
    /// Last persisted options snapshot returned by the server (kept separate from the editable
    /// Settings form draft so Downloads open-folder and Move previews always reflect saved paths).
    pub saved_options: Option<OptionsData>,
    pub downloads: DownloadsState,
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
            previous_view: ViewTab::Connect,
            settings_tab: SettingsTab::Root,
            theme_preference: ThemePreference::load(),
            open_dropdown: None,
            toast: String::new(),
            window_focused: true,
            devices: Vec::new(),
            devices_busy: false,
            devices_error: String::new(),
            invites: Vec::new(),
            invites_busy: false,
            invites_error: String::new(),
            invites_message: String::new(),
            confirm_device: None,
            confirm_invite: None,
            connections: ConnectionsForm::default(),
            options: OptionsForm::default(),
            saved_options: None,
            downloads: DownloadsState::default(),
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
            BackendEvent::Phone { link, qr, error } => {
                if qr != self.qr_bits {
                    self.qr_pixels = render_qr_pixels(&qr);
                    self.qr_bits = qr;
                }
                self.phone_link = link;
                self.phone_error = error;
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
            match self.view {
                ViewTab::Settings => self.ensure_settings_loaded(),
                ViewTab::Downloads => {
                    self.ensure_downloads_loaded();
                    if !self.options.loaded && !self.options.loading {
                        self.load_options();
                    }
                    self.start_downloads_poller();
                }
                ViewTab::Connect => {
                    self.refresh_downloads(true);
                }
            }
        }
    }

    pub fn switch_view(&mut self, view: ViewTab) {
        if view != ViewTab::Settings {
            self.previous_view = view;
        }
        self.view = view;
        self.clear_access_prompts();
        self.toast.clear();
        self.open_dropdown = None;
        if view == ViewTab::Connect {
            self.backend.refresh_phone();
        }
        if self.ready {
            match view {
                ViewTab::Settings => self.ensure_settings_loaded(),
                ViewTab::Downloads => {
                    self.refresh_downloads(self.downloads.loaded);
                    if !self.options.loaded && !self.options.loading {
                        self.load_options();
                    }
                    self.start_downloads_poller();
                }
                ViewTab::Connect => {}
            }
        }
    }

    pub fn toggle_settings(&mut self) {
        if self.view == ViewTab::Settings {
            let target = match self.previous_view {
                ViewTab::Settings => ViewTab::Connect,
                other => other,
            };
            self.switch_view(target);
        } else {
            self.switch_view(ViewTab::Settings);
        }
    }

    pub fn switch_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.open_dropdown = None;
        // Keep load failures so every screen can still explain them and offer Retry.
        if self.connections.snapshot.is_some() {
            self.connections.error.clear();
        }
        if self.options.loaded {
            self.options.error.clear();
        }
        self.connections.message.clear();
        self.options.message.clear();
        self.clear_access_prompts();
        if tab == SettingsTab::Access {
            // Phones can create links and pair while Settings is open.
            self.update_devices(None);
            self.update_invites(None);
        }
    }

    fn clear_access_prompts(&mut self) {
        self.confirm_device = None;
        self.confirm_invite = None;
        self.invites_message.clear();
    }

    pub fn toggle_settings_tile(&mut self, tab: SettingsTab) {
        if self.settings_tab == tab {
            self.switch_settings_tab(SettingsTab::Root);
        } else {
            self.switch_settings_tab(tab);
        }
    }

    pub fn effective_dark(&self, system_dark: bool) -> bool {
        match self.theme_preference {
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
            ThemePreference::System => system_dark,
        }
    }

    pub fn set_theme_preference(&mut self, pref: ThemePreference) {
        self.theme_preference = pref;
        pref.save();
    }

    pub fn toggle_dropdown(&mut self, id: DropdownId) {
        self.downloads.open_menu_id = None;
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
        self.update_devices(None);
        self.update_invites(None);
        if self.connections.snapshot.is_none() && !self.connections.loading {
            self.load_connections();
        }
        if !self.options.loaded && !self.options.loading {
            self.load_options();
        }
    }

    fn apply_revoked_invite(&mut self, id: &str) {
        self.invites.retain(|invite| invite.invite_id != id);
        self.invites_message = "Link revoked.".to_string();
    }

    pub fn update_invites(&mut self, revoke: Option<String>) {
        if self.invites_busy || !self.ready || self.shutting_down {
            return;
        }
        self.confirm_invite = None;
        self.invites_message.clear();
        self.invites_error.clear();
        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode without a live server.
            if let Some(id) = revoke {
                self.apply_revoked_invite(&id);
            }
            return;
        };
        self.invites_busy = true;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("update invites", move || {
            let revoked = revoke
                .as_deref()
                .map_or(Ok(()), |id| api::revoke_invite(&origin, &code, id));
            let result = match &revoked {
                Ok(()) => api::fetch_invites(&origin, &code),
                Err(err) => Err(err.clone()),
            };
            handle.update(move |s, _| {
                s.invites_busy = false;
                // Drop the link even if refreshing the list afterwards fails.
                if let (Some(id), Ok(())) = (&revoke, &revoked) {
                    s.apply_revoked_invite(id);
                }
                match result {
                    Ok(items) => s.invites = items,
                    Err(err) => s.invites_error = err,
                }
            });
        });
    }

    pub fn apply_devices(&mut self, items: Vec<couch_core::device_auth::DeviceRecord>) {
        if let Some(pending) = &self.confirm_device
            && !items.iter().any(|device| device.device_id == *pending)
        {
            self.confirm_device = None;
        }
        self.devices = items;
    }

    pub fn update_devices(&mut self, revoke: Option<String>) {
        if self.devices_busy || !self.ready || self.shutting_down {
            return;
        }
        if revoke.is_some() {
            self.confirm_device = None;
        }
        self.devices_error.clear();
        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode without a live server.
            if let Some(id) = revoke {
                self.devices.retain(|device| device.device_id != id);
            }
            return;
        };
        self.devices_busy = true;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("update devices", move || {
            let result = revoke
                .as_deref()
                .map_or(Ok(()), |id| api::revoke_device(&origin, &code, id))
                .and_then(|_| api::fetch_devices(&origin, &code));
            handle.update(move |s, _| {
                s.devices_busy = false;
                match result {
                    Ok(items) => s.apply_devices(items),
                    Err(err) => s.devices_error = err,
                }
            });
        });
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
                    Ok(data) => {
                        s.saved_options = Some(data.clone());
                        s.options.apply_options(data);
                    }
                    Err(err) => s.options.error = err,
                }
            });
        });
    }

    pub fn save_connections(&mut self, scope: ConnectionsScope, test: bool) {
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
                let c = &self.connections;
                match scope {
                    ConnectionsScope::ReleaseSource => {
                        Ok(serde_json::json!({ "releaseProvider": c.release_provider }))
                    }
                    ConnectionsScope::Prowlarr => api::build_prowlarr_payload(
                        &env_controlled,
                        &c.prowlarr_url.text,
                        &c.prowlarr_indexer_ids.text,
                        &c.prowlarr_redirect_hosts.text,
                        c.prowlarr_key_action,
                        pk,
                    ),
                    ConnectionsScope::Tmdb => {
                        Ok(api::build_tmdb_payload(&env_controlled, c.tmdb_action, tk))
                    }
                }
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
            let mut saved = self.connections.snapshot.clone().unwrap_or_default();
            match scope {
                ConnectionsScope::ReleaseSource => {
                    saved.release_provider = self.connections.release_provider.clone();
                }
                ConnectionsScope::Prowlarr => {
                    saved.prowlarr_url = self.connections.prowlarr_url.text.clone();
                }
                ConnectionsScope::Tmdb => {}
            }
            self.connections.apply_saved(saved, scope);
            self.connections.message = match (scope, test) {
                (ConnectionsScope::ReleaseSource, _) => "Release source saved.",
                (ConnectionsScope::Prowlarr, true) => "Prowlarr connection succeeded.",
                (ConnectionsScope::Tmdb, true) => "TMDB connection succeeded.",
                _ => "Connection settings saved.",
            }
            .to_string();
            return;
        };

        self.connections.busy = true;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();

        let _ = rune::task::spawn("save connections", move || {
            let saved = api::save_integrations(&origin, &code, &payload);
            let provider = match scope {
                ConnectionsScope::Tmdb => "tmdb",
                _ => "prowlarr",
            };
            let test_res = (test && saved.is_ok())
                .then(|| (provider, api::test_integration(&origin, &code, provider)));
            handle.update(move |s, _| {
                s.connections.busy = false;
                match saved {
                    Ok(snapshot) => {
                        s.connections.apply_saved(snapshot, scope);
                        match test_res {
                            None => {
                                s.connections.message = match scope {
                                    ConnectionsScope::ReleaseSource => "Release source saved.",
                                    _ => "Connection settings saved.",
                                }
                                .to_string();
                            }
                            Some(("prowlarr", Ok(res))) => {
                                s.connections.prowlarr_advanced_open |= !res.indexers.is_empty();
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
                        s.connections.reset_release_provider();
                        s.connections.error = err;
                    }
                }
            });
        });
    }

    pub fn save_options(&mut self, scope: OptionsScope) {
        if self.options.locked() || !self.ready || self.shutting_down {
            return;
        }
        self.open_dropdown = None;
        self.options.error.clear();
        self.options.message.clear();

        let o = &self.options;
        let built = match scope {
            OptionsScope::Folders => api::build_folders_payload(
                &o.download_folder.text,
                &o.movies_folder.text,
                &o.tv_folder.text,
            ),
            OptionsScope::Limits => api::build_limits_payload(
                &o.download_limit.text,
                &o.upload_limit.text,
                &o.max_downloads.text,
                &o.seeding_mode,
                &o.seed_ratio.text,
            ),
        };
        let payload = match built {
            Ok(p) => p,
            Err(msg) => {
                self.options.error = msg;
                return;
            }
        };
        let message = match scope {
            OptionsScope::Folders => "Folder locations saved on your computer.",
            OptionsScope::Limits => {
                "Settings saved on your computer. Available to every paired device."
            }
        };

        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode: merge the partial payload the way the server does.
            let mut merged = serde_json::json!(self.saved_options.clone().unwrap_or_default());
            if let (Some(all), Some(changed)) = (merged.as_object_mut(), payload.as_object()) {
                all.extend(changed.clone());
            }
            if let Ok(data) = serde_json::from_value::<OptionsData>(merged) {
                self.options.apply_saved(&data, scope);
                self.saved_options = Some(data);
                self.options.message = message.to_string();
            }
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
                        s.options.apply_saved(&data, scope);
                        s.saved_options = Some(data);
                        s.options.message = message.to_string();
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

    // --- Downloads tab actions & auto-refresh ---

    pub fn ensure_downloads_loaded(&mut self) {
        if !self.ready || self.shutting_down {
            return;
        }
        if !self.downloads.loading {
            self.refresh_downloads(self.downloads.loaded);
        }
    }

    pub fn start_downloads_poller(&mut self) {
        if self.downloads.poller_started {
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        self.downloads.poller_started = true;
        let stop = Arc::clone(&self.downloads.poller_stop);
        let _ = std::thread::Builder::new()
            .name("couch-downloads-poll".into())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_secs(2));
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if !handle.is_visible() {
                        continue;
                    }
                    handle.update(|s, _| {
                        if s.shutting_down {
                            s.downloads.poller_stop.store(true, Ordering::Release);
                            return;
                        }
                        if s.ready && s.view == ViewTab::Downloads && !s.downloads.loading {
                            s.refresh_downloads(true);
                        }
                    });
                }
            });
    }

    pub fn stop_downloads_poller(&self) {
        self.downloads.poller_stop.store(true, Ordering::Release);
    }

    pub fn refresh_downloads(&mut self, silent: bool) {
        if !self.ready || self.shutting_down {
            return;
        }
        if self.downloads.loading {
            self.downloads.pending_refresh = true;
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode without a live server.
            self.downloads.loaded = true;
            self.downloads.error.clear();
            return;
        };

        let fetch_gen = self.downloads.data_gen;
        self.downloads.loading = true;
        self.downloads.pending_refresh = false;
        if !silent {
            self.downloads.error.clear();
        }
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("load downloads", move || {
            let status_res = api::fetch_status(&origin, &code);
            let downloads_res = match &status_res {
                Ok(st) if st.torrent_engine_ready => Some(api::fetch_all_downloads(&origin, &code)),
                Ok(_) => None,
                Err(_) => Some(api::fetch_all_downloads(&origin, &code)),
            };
            handle.update(move |s, _| {
                let needs_refetch =
                    s.downloads
                        .apply_fetch_result(fetch_gen, status_res, downloads_res);
                s.ensure_download_posters();
                if needs_refetch && s.ready && !s.shutting_down {
                    s.refresh_downloads(true);
                }
            });
        });
    }

    pub fn ensure_download_posters(&mut self) {
        self.ensure_download_posters_at(Instant::now());
    }

    pub(crate) fn ensure_download_posters_at(&mut self, now: Instant) {
        const MAX_POSTER_CACHE: usize = 64;
        if self.downloads.posters.len() > MAX_POSTER_CACHE {
            let active: HashSet<&str> = self
                .downloads
                .items
                .iter()
                .map(|t| t.poster.trim())
                .filter(|u| !u.is_empty())
                .collect();
            self.downloads
                .posters
                .retain(|url, _| active.contains(url.as_str()));
        }

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        if !self.ready || self.shutting_down {
            return;
        }

        let to_load = self.downloads.pending_poster_urls(now);
        if to_load.is_empty() {
            return;
        }

        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        for (torrent_id, url) in to_load {
            if !self.downloads.should_request_poster(&url, now) {
                continue;
            }
            self.downloads
                .posters
                .insert(url.clone(), PosterLoadState::Loading);
            let origin = origin.clone();
            let code = code.clone();
            let handle = handle.clone();
            let _ = rune::task::spawn("load download poster", move || {
                let state = match api::fetch_download_poster(&origin, &code, &torrent_id)
                    .ok()
                    .and_then(|bytes| crate::qr::decode_poster_pixels(&bytes))
                {
                    Some(px) => PosterLoadState::Ready(px),
                    None => PosterLoadState::Failed(Instant::now()),
                };
                handle.update(move |s, _| {
                    s.downloads.posters.insert(url, state);
                });
            });
        }
    }

    pub fn set_downloads_filter(&mut self, filter: &str) {
        self.downloads.filter = filter.to_string();
        self.downloads.open_menu_id = None;
        self.open_dropdown = None;
    }

    pub fn toggle_downloads_advanced(&mut self) {
        self.downloads.show_advanced = !self.downloads.show_advanced;
        self.downloads.open_menu_id = None;
    }

    pub fn toggle_torrent_menu(&mut self, torrent_id: String) {
        self.open_dropdown = None;
        self.downloads.show_details = false;
        if self.downloads.open_menu_id.as_deref() == Some(torrent_id.as_str()) {
            self.downloads.open_menu_id = None;
        } else {
            self.downloads.open_menu_id = Some(torrent_id);
        }
    }

    pub fn close_torrent_menu(&mut self) {
        self.downloads.open_menu_id = None;
    }

    pub fn pause_or_resume_download(&mut self, torrent_id: String) {
        if self.downloads.any_action_busy() || !self.ready || self.shutting_down {
            return;
        }
        let Some(item) = self
            .downloads
            .items
            .iter()
            .find(|t| t.torrent_id == torrent_id)
            .cloned()
        else {
            return;
        };

        let resume = match item.action.as_deref() {
            Some("retry" | "resume") => true,
            Some("pause") => false,
            _ => item.state == "Paused",
        };

        self.downloads.action_error.clear();
        self.downloads.message.clear();
        self.downloads.confirm = None;

        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode.
            if let Some(t) = self
                .downloads
                .items
                .iter_mut()
                .find(|t| t.torrent_id == torrent_id)
            {
                if resume {
                    t.pause_reason.clear();
                    t.error.clear();
                    t.state = if t.is_finished {
                        "Seeding".to_string()
                    } else {
                        "Downloading".to_string()
                    };
                    t.action = Some("pause".to_string());
                    self.downloads.message = "Download resumed.".to_string();
                } else {
                    t.pause_reason = "manual".to_string();
                    t.state = "Paused".to_string();
                    t.download_payload_rate = 0;
                    t.upload_payload_rate = 0;
                    t.action = Some("resume".to_string());
                    self.downloads.message = "Download paused.".to_string();
                }
            }
            return;
        };

        self.downloads.busy_torrent_id = Some(torrent_id.clone());
        self.downloads.busy_action = Some(if resume { "resume" } else { "pause" });
        self.downloads.invalidate_inflight_polls();
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("pause/resume download", move || {
            let res = api::pause_or_resume_download(&origin, &code, &torrent_id, resume);
            handle.update(move |s, _| {
                s.downloads.busy_torrent_id = None;
                s.downloads.busy_action = None;
                s.downloads.invalidate_inflight_polls();
                match res {
                    Ok(msg) => {
                        s.downloads.message = if msg.message.is_empty() {
                            if resume {
                                "Download resumed.".to_string()
                            } else {
                                "Download paused.".to_string()
                            }
                        } else {
                            msg.message
                        };
                        s.refresh_downloads(true);
                    }
                    Err(err) => s.downloads.action_error = err,
                }
            });
        });
    }

    pub fn request_remove_download(&mut self, torrent_id: String, delete_files: bool) {
        if self.downloads.any_action_busy() || !self.ready || self.shutting_down {
            return;
        }
        self.open_dropdown = None;
        self.downloads.open_menu_id = None;
        self.downloads.action_error.clear();
        self.downloads.message.clear();
        let Some(item) = self
            .downloads
            .items
            .iter()
            .find(|t| t.torrent_id == torrent_id && !t.moving && !t.deletion_pending)
        else {
            return;
        };
        let name = if item.name.is_empty() {
            "this download".to_string()
        } else {
            item.name.clone()
        };
        self.downloads.confirm = Some(ConfirmDownloadAction::Remove {
            torrent_id,
            name,
            delete_files,
        });
    }

    pub fn request_recover_storage(
        &mut self,
        torrent_id: String,
        choice: &'static str,
        path: String,
    ) {
        if self.downloads.any_action_busy() || !self.ready || self.shutting_down {
            return;
        }
        self.open_dropdown = None;
        self.downloads.open_menu_id = None;
        self.downloads.action_error.clear();
        self.downloads.message.clear();
        let name = self
            .downloads
            .items
            .iter()
            .find(|t| t.torrent_id == torrent_id)
            .map(|t| {
                if t.name.is_empty() {
                    "this torrent".to_string()
                } else {
                    t.name.clone()
                }
            })
            .unwrap_or_else(|| "this torrent".to_string());
        self.downloads.confirm = Some(ConfirmDownloadAction::RecoverStorage {
            torrent_id,
            name,
            choice,
            path,
        });
    }

    pub fn cancel_confirm_action(&mut self) {
        self.downloads.confirm = None;
    }

    pub fn confirm_pending_action(&mut self) {
        if self.downloads.any_action_busy() || !self.ready || self.shutting_down {
            return;
        }
        let Some(pending) = self.downloads.confirm.take() else {
            return;
        };
        match pending {
            ConfirmDownloadAction::Remove {
                torrent_id,
                delete_files,
                ..
            } => {
                let eligible = self
                    .downloads
                    .items
                    .iter()
                    .find(|t| t.torrent_id == torrent_id)
                    .is_some_and(|t| !t.moving && !t.deletion_pending);
                if !eligible {
                    self.downloads.action_error =
                        "This download changed and can no longer be removed right now.".to_string();
                    return;
                }
                self.execute_remove_download(torrent_id, delete_files);
            }
            ConfirmDownloadAction::RecoverStorage {
                torrent_id,
                choice,
                path,
                ..
            } => {
                let idx = if choice == "source" { 0 } else { 1 };
                let eligible = self
                    .downloads
                    .items
                    .iter()
                    .find(|t| t.torrent_id == torrent_id)
                    .is_some_and(|t| {
                        !t.deletion_pending
                            && !t.recovery_metadata_fetching
                            && t.recovery_paths.len() == 2
                            && t.recovery_paths.get(idx).is_some_and(|p| p == &path)
                    });
                if !eligible {
                    self.downloads.action_error =
                        "Recovery folders changed. Review the updated folders before confirming."
                            .to_string();
                    return;
                }
                self.execute_recover_storage(torrent_id, choice);
            }
        }
    }

    fn execute_remove_download(&mut self, torrent_id: String, delete_files: bool) {
        if self
            .downloads
            .moving
            .as_ref()
            .is_some_and(|m| m.torrent_id == torrent_id)
        {
            self.downloads.moving = None;
        }
        let Some(handle) = self.app_handle.clone() else {
            self.downloads.items.retain(|t| t.torrent_id != torrent_id);
            self.downloads.message = if delete_files {
                "Torrent and downloaded files removed.".to_string()
            } else {
                "Torrent removed. Downloaded files were kept.".to_string()
            };
            return;
        };

        self.downloads.busy_torrent_id = Some(torrent_id.clone());
        self.downloads.busy_action = Some("remove");
        self.downloads.invalidate_inflight_polls();
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("remove download", move || {
            let res = api::remove_download(&origin, &code, &torrent_id, delete_files);
            handle.update(move |s, _| {
                s.downloads.busy_torrent_id = None;
                s.downloads.busy_action = None;
                s.downloads.invalidate_inflight_polls();
                match res {
                    Ok(msg) => {
                        s.downloads.items.retain(|t| t.torrent_id != torrent_id);
                        s.downloads.message = if msg.message.is_empty() {
                            "Torrent removed.".to_string()
                        } else {
                            msg.message
                        };
                        s.refresh_downloads(true);
                    }
                    Err(err) => {
                        s.downloads.action_error = err;
                        s.refresh_downloads(true);
                    }
                }
            });
        });
    }

    fn execute_recover_storage(&mut self, torrent_id: String, choice: &'static str) {
        let Some(handle) = self.app_handle.clone() else {
            if let Some(t) = self
                .downloads
                .items
                .iter_mut()
                .find(|t| t.torrent_id == torrent_id)
            {
                t.recovery_paths.clear();
                t.error.clear();
                t.state = "Checking files".to_string();
            }
            self.downloads.message = "Rechecking files in the selected folder.".to_string();
            return;
        };

        self.downloads.busy_torrent_id = Some(torrent_id.clone());
        self.downloads.busy_action = Some("recover");
        self.downloads.invalidate_inflight_polls();
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("recover storage", move || {
            let res = api::recover_storage(&origin, &code, &torrent_id, choice);
            handle.update(move |s, _| {
                s.downloads.busy_torrent_id = None;
                s.downloads.busy_action = None;
                s.downloads.invalidate_inflight_polls();
                match res {
                    Ok(msg) => {
                        s.downloads.message = msg.message;
                        s.refresh_downloads(true);
                    }
                    Err(err) => s.downloads.action_error = err,
                }
            });
        });
    }

    pub fn open_move_dialog(&mut self, torrent_id: String) {
        if self.downloads.any_action_busy()
            || !self.downloads.move_enabled
            || !self.ready
            || self.shutting_down
        {
            return;
        }
        let Some(item) = self
            .downloads
            .items
            .iter()
            .find(|t| {
                t.torrent_id == torrent_id
                    && !t.moving
                    && !t.deletion_pending
                    && t.recovery_paths.is_empty()
            })
            .cloned()
        else {
            return;
        };
        self.open_dropdown = None;
        self.downloads.open_menu_id = None;
        self.downloads.confirm = None;
        self.downloads.action_error.clear();
        self.downloads.message.clear();

        let (movies_folder, tv_folder) = self
            .saved_options
            .as_ref()
            .map(|o| {
                (
                    o.movies_folder.trim().to_string(),
                    o.tv_folder.trim().to_string(),
                )
            })
            .unwrap_or_default();
        let default_key = if !movies_folder.is_empty() {
            "moviesFolder"
        } else if !tv_folder.is_empty() {
            "tvFolder"
        } else {
            "custom"
        };

        let is_live = self.app_handle.is_some();
        self.downloads.moving = Some(MoveDownloadForm {
            torrent_id: item.torrent_id.clone(),
            torrent_name: if item.name.is_empty() {
                "Torrent".to_string()
            } else {
                item.name
            },
            is_finished: item.is_finished,
            folder_key: default_key.to_string(),
            movies_folder,
            tv_folder,
            custom_path: TextEdit::new(""),
            loading_options: is_live,
            busy: false,
            picking: false,
            error: String::new(),
        });

        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let target_id = item.torrent_id;
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("load move options", move || {
            let opts_res = api::fetch_options(&origin, &code);
            let status_res = api::fetch_status(&origin, &code);
            handle.update(move |s, _| {
                if let Ok(st) = status_res {
                    s.downloads.move_enabled = st.torrent_move_enabled;
                }
                let Some(mv) = s.downloads.moving.as_mut() else {
                    return;
                };
                if mv.torrent_id != target_id {
                    return;
                }
                mv.loading_options = false;
                match opts_res {
                    Ok(opts) => {
                        let movies = opts.movies_folder.trim().to_string();
                        let tv = opts.tv_folder.trim().to_string();
                        s.saved_options = Some(opts);
                        mv.movies_folder = movies;
                        mv.tv_folder = tv;
                        mv.folder_key = if !mv.movies_folder.is_empty() {
                            "moviesFolder".to_string()
                        } else if !mv.tv_folder.is_empty() {
                            "tvFolder".to_string()
                        } else {
                            "custom".to_string()
                        };
                        mv.error.clear();
                    }
                    Err(err) => {
                        mv.error = err;
                    }
                }
            });
        });
    }

    pub fn close_move_dialog(&mut self) {
        if self.downloads.moving.as_ref().is_some_and(|m| m.busy) {
            return;
        }
        self.open_dropdown = None;
        self.downloads.moving = None;
    }

    pub fn browse_move_folder(&mut self, tx: &mut Tx) {
        if self.downloads.any_action_busy() {
            return;
        }
        let Some(mv) = self.downloads.moving.as_mut() else {
            return;
        };
        self.open_dropdown = None;
        mv.error.clear();
        mv.picking = true;

        let current = mv.custom_path.text.trim();
        let directory = if current.is_empty() {
            None
        } else {
            let pb = PathBuf::from(current);
            pb.is_dir().then_some(pb)
        };
        let opts = FileDialogOptions {
            title: "Choose destination folder on this computer".to_string(),
            directory,
            ..Default::default()
        };
        tx.open_folder(opts, move |s: &mut AppState, result, _| {
            let Some(mv) = s.downloads.moving.as_mut() else {
                return;
            };
            mv.picking = false;
            match result {
                Ok(Some(path)) => {
                    mv.custom_path = TextEdit::new(path.to_string_lossy().into_owned());
                    mv.error.clear();
                }
                Ok(None) => {}
                Err(err) => {
                    mv.error = err.to_string();
                }
            }
        });
    }

    pub fn submit_move_download(&mut self) {
        if self.downloads.any_action_busy() || !self.ready || self.shutting_down {
            return;
        }
        if !self.downloads.move_enabled {
            if let Some(mv) = self.downloads.moving.as_mut() {
                mv.error =
                    "Folder moves are unavailable. Restart Couch Cue and try again.".to_string();
            }
            return;
        }

        let Some((torrent_id, folder_key, custom, resolved_preview)) =
            self.downloads.moving.as_ref().map(|mv| {
                let custom = mv.custom_path.text.trim().to_string();
                let preview = match mv.folder_key.as_str() {
                    "moviesFolder" => mv.movies_folder.trim().to_string(),
                    "tvFolder" => mv.tv_folder.trim().to_string(),
                    _ => custom.clone(),
                };
                (
                    mv.torrent_id.clone(),
                    mv.folder_key.clone(),
                    custom,
                    preview,
                )
            })
        else {
            return;
        };

        self.open_dropdown = None;

        // Revalidate torrent existence and eligibility before submitting.
        let eligible = self
            .downloads
            .items
            .iter()
            .find(|t| t.torrent_id == torrent_id)
            .is_some_and(|t| !t.moving && !t.deletion_pending && t.recovery_paths.is_empty());
        if !eligible {
            self.downloads.moving = None;
            self.downloads.action_error =
                "This download changed and cannot be moved right now.".to_string();
            return;
        }

        if resolved_preview.is_empty() {
            if let Some(mv) = self.downloads.moving.as_mut() {
                mv.error = "Choose a destination folder.".to_string();
            }
            return;
        }

        let Some(handle) = self.app_handle.clone() else {
            // Headless demo mode.
            if let Some(t) = self
                .downloads
                .items
                .iter_mut()
                .find(|t| t.torrent_id == torrent_id)
            {
                if t.is_finished {
                    t.download_location = resolved_preview.clone();
                } else {
                    t.move_completed = true;
                    t.move_completed_path = resolved_preview.clone();
                }
            }
            self.downloads.moving = None;
            self.downloads.message = format!("Destination updated to {resolved_preview}.");
            return;
        };

        if let Some(mv) = self.downloads.moving.as_mut() {
            mv.busy = true;
            mv.error.clear();
        }
        self.downloads.invalidate_inflight_polls();
        let origin = self.desktop_origin.clone();
        let code = self.code.clone();
        let _ = rune::task::spawn("move download", move || {
            let custom_ref = if folder_key == "custom" {
                Some(custom.as_str())
            } else {
                None
            };
            let res = api::move_download(&origin, &code, &torrent_id, &folder_key, custom_ref);
            handle.update(move |s, _| {
                s.downloads.invalidate_inflight_polls();
                match res {
                    Ok(msg) => {
                        s.downloads.moving = None;
                        s.downloads.message = if msg.message.is_empty() {
                            "Move requested.".to_string()
                        } else {
                            msg.message
                        };
                        s.refresh_downloads(true);
                    }
                    Err(err) => {
                        if let Some(mv) = s.downloads.moving.as_mut() {
                            mv.busy = false;
                            mv.error = err;
                        } else {
                            s.downloads.action_error = err;
                        }
                    }
                }
            });
        });
    }

    pub fn open_local_folder(&mut self, path: &str, tx: &mut Tx) {
        self.downloads.action_error.clear();
        let require_existing = self.app_handle.is_some();
        match validate_open_directory(path, require_existing) {
            Ok(valid) => {
                if let Err(err) = tx.open_path(&valid) {
                    self.downloads.action_error = format!("Could not open folder: {err}");
                }
            }
            Err(err) => {
                self.downloads.action_error = err;
            }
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
        let sample_opts = OptionsData {
            download_folder: r"C:\Users\gmars\Downloads\CouchCue".to_string(),
            movies_folder: r"D:\Media\Movies".to_string(),
            tv_folder: r"D:\Media\TV Shows".to_string(),
            download_limit_ki_b: 0,
            upload_limit_ki_b: 500,
            max_downloads: 3,
            seeding_mode: "ratio".to_string(),
            seed_ratio: 1.0,
        };
        self.saved_options = Some(sample_opts.clone());
        self.options.apply_options(sample_opts);
        self.populate_sample_downloads();
    }

    pub fn populate_sample_downloads(&mut self) {
        self.downloads = DownloadsState {
            items: vec![
                TorrentItem {
                    torrent_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
                    name: "Dune.Part.Two.2024.1080p.BluRay.x264".to_string(),
                    action: Some("pause".to_string()),
                    state: "Downloading".to_string(),
                    progress: 64.2,
                    download_payload_rate: 8_540_000,
                    upload_payload_rate: 420_000,
                    eta: Some(215),
                    total_wanted: 2_684_354_560,
                    total_done: 1_723_355_627,
                    num_peers: 18,
                    num_seeds: 42,
                    is_finished: false,
                    download_location: r"C:\Users\gmars\Downloads\CouchCue\.couchcue-staging\aaaa"
                        .to_string(),
                    move_completed: true,
                    move_completed_path: r"D:\Media\Movies".to_string(),
                    ratio: 0.14,
                    kind: "movie".to_string(),
                    ..Default::default()
                },
                TorrentItem {
                    torrent_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
                    name: "Severance.S02.1080p.WEB-DL.DDP5.1".to_string(),
                    action: Some("pause".to_string()),
                    state: "Seeding".to_string(),
                    progress: 100.0,
                    download_payload_rate: 0,
                    upload_payload_rate: 1_250_000,
                    eta: None,
                    total_wanted: 8_912_896_000,
                    total_done: 8_912_896_000,
                    num_peers: 5,
                    num_seeds: 19,
                    is_finished: true,
                    download_location: r"D:\Media\TV Shows".to_string(),
                    move_completed: true,
                    move_completed_path: r"D:\Media\TV Shows".to_string(),
                    ratio: 0.72,
                    kind: "tv".to_string(),
                    ..Default::default()
                },
                TorrentItem {
                    torrent_id: "cccccccccccccccccccccccccccccccccccccccc".to_string(),
                    name: "The.Holdovers.2023.1080p.WEBRip".to_string(),
                    action: Some("resume".to_string()),
                    state: "Paused".to_string(),
                    progress: 100.0,
                    download_payload_rate: 0,
                    upload_payload_rate: 0,
                    eta: None,
                    total_wanted: 2_147_483_648,
                    total_done: 2_147_483_648,
                    num_peers: 0,
                    num_seeds: 0,
                    is_finished: true,
                    download_location: r"D:\Media\Movies".to_string(),
                    move_completed: true,
                    move_completed_path: r"D:\Media\Movies".to_string(),
                    pause_reason: "ratio".to_string(),
                    ratio: 1.02,
                    kind: "movie".to_string(),
                    ..Default::default()
                },
            ],
            loaded: true,
            loading: false,
            engine_ready: true,
            engine_error: String::new(),
            move_enabled: true,
            filter: "all".to_string(),
            ..Default::default()
        };
    }

    pub fn scene_downloads(&mut self, empty: bool) {
        self.populate_sample_ready();
        self.view = ViewTab::Downloads;
        if empty {
            self.downloads.items.clear();
        }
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
        self.invites = vec![
            api::InviteItem {
                invite_id: "sample-family".to_string(),
                label: "Family".to_string(),
                created_at: "2026-12-18T19:30:00.000Z".to_string(),
                last_seen_at: Some("2026-12-20T01:15:00.000Z".to_string()),
            },
            api::InviteItem {
                invite_id: "sample-movie-night".to_string(),
                label: "Movie night".to_string(),
                created_at: "2026-12-20T17:05:00.000Z".to_string(),
                last_seen_at: None,
            },
        ];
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
            let in_finder = (x < 8 && y < 8) || (x >= N - 8 && y < 8) || (x < 8 && y >= N - 8);
            if !in_finder {
                grid[y * N + x] = ((x * 7 + y * 13 + (x ^ y) * 3) % 5) < 2;
            }
        }
    }
    grid.into_iter()
        .map(|b| if b { '1' } else { '0' })
        .collect()
}
