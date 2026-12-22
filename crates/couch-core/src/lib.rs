//! Couch Cue pure-Rust backend library.
//!
//! Provides the HTTP API server (`axum`), catalog integrations (TMDB, YTS, TVmaze, Prowlarr),
//! media library discovery (Jellyfin, Plex), QR code generation, and `librqbit` torrent engine.

pub mod device_auth;
pub mod embedded_dist;
pub mod env_config;
pub mod errors;
pub mod guest_invites;
pub mod integration_settings;
pub mod library_index;
pub mod magnets;
pub mod media_libraries;
pub mod paths;
pub mod prowlarr;
pub mod qr_encode;
pub mod releases;
pub mod server;
pub mod tmdb;
pub mod torrent_engine;
pub mod torrent_parse;
pub mod yts;

#[cfg(test)]
mod tests;

pub use env_config::load_env;
pub use errors::{ApiFailure, IntegrationError, TorrentError};
pub use paths::{
    RuntimePaths, default_os_data_dir, load_runtime_env, resolve_and_load_portable_paths,
    resolve_and_load_runtime_paths, resolve_runtime_paths,
};
pub use server::{
    EmbeddedServer, EmbeddedStartInfo, RunningServer, ServerOptions, validate_pairing_code,
};
pub use torrent_engine::{DownloadOptions, EngineConfig, TorrentEngine};

pub(crate) fn next_inflight_token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// RAII drop guard ensuring inflight broadcast entries are always cleaned up on
/// task cancellation or panic so subsequent requests never hang forever.
pub(crate) struct ScopeGuard<F: FnOnce()> {
    cleanup: Option<F>,
}

impl<F: FnOnce()> ScopeGuard<F> {
    pub(crate) fn new(f: F) -> Self {
        Self { cleanup: Some(f) }
    }

    pub(crate) fn disarm(mut self) {
        self.cleanup = None;
    }
}

impl<F: FnOnce()> Drop for ScopeGuard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.cleanup.take() {
            f();
        }
    }
}
