//! In-process pure-Rust Couch Cue backend lifecycle for the Rune desktop app.

use std::net::ToSocketAddrs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use couch_core::{EmbeddedServer, ServerOptions, resolve_runtime_paths, validate_pairing_code};

use crate::api::validate_desktop_origin;
use crate::win32::preferred_phone_host;

#[derive(Clone, Debug)]
pub enum BackendEvent {
    DesktopOrigin(String),
    PhoneLink(String),
    PhoneQr(String),
    PhoneError(String),
    PairingCode(String),
    Failed(String),
}

pub struct BackendProcess {
    inner: Arc<BackendInner>,
}

struct BackendInner {
    server: Mutex<Option<EmbeddedServer>>,
    stopped: AtomicBool,
}

impl Clone for BackendProcess {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// Use the same repository, portable folder or working directory as couch-server.
pub fn resolve_app_root() -> PathBuf {
    resolve_runtime_paths(None, None).root
}
impl BackendProcess {
    pub fn idle() -> Self {
        Self {
            inner: Arc::new(BackendInner {
                server: Mutex::new(None),
                stopped: AtomicBool::new(true),
            }),
        }
    }

    /// Resolves `ServerOptions` for `root`, loading `.env` before reading `PORT`,
    /// `PAIRING_CODE`, and `COUCH_PHONE_HOST`.
    pub fn resolve_options(root: PathBuf) -> Result<ServerOptions, String> {
        let initial = resolve_runtime_paths(None, None);
        // A caller can supply a portable root independently of process discovery.
        let paths = if root == initial.root {
            couch_core::resolve_and_load_runtime_paths(None, None)?
        } else {
            couch_core::resolve_and_load_portable_paths(root)?
        };

        let port = match std::env::var("PORT") {
            Ok(raw) => match raw.parse::<u16>().ok().filter(|&p| p >= 1) {
                Some(p) => p,
                None => {
                    return Err("PORT must be an integer between 1 and 65535.".to_string());
                }
            },
            Err(_) => 8765,
        };

        let mut opts = ServerOptions::for_root(paths.root);
        opts.data_dir = Some(paths.data_dir);
        opts.dist_dir = paths.dist_dir;
        if let Some(code) = &opts.pairing_code {
            validate_pairing_code(code)?;
        }
        if let Some(host) = std::env::var("BIND_HOST")
            .ok()
            .filter(|v| !v.trim().is_empty())
        {
            let addrs: Vec<_> = (host.as_str(), port)
                .to_socket_addrs()
                .map_err(|e| format!("Could not resolve bind host {host}: {e}"))?
                .collect();
            let ip = addrs
                .iter()
                .map(|a| a.ip())
                .find(|ip| matches!(ip, std::net::IpAddr::V4(v4) if v4.is_unspecified() || v4.is_loopback()))
                .ok_or_else(|| {
                    format!(
                        "BIND_HOST for the desktop app must resolve to 0.0.0.0 or 127.0.0.1 (got {host})."
                    )
                })?;
            opts.bind_host = ip.to_string();
        }
        let explicit_phone_host = std::env::var("COUCH_PHONE_HOST")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let phone_host = explicit_phone_host.or_else(|| {
            if opts.bind_host == "127.0.0.1" {
                None
            } else {
                preferred_phone_host()
            }
        });
        opts.port = port;
        opts.phone_host = phone_host;
        Ok(opts)
    }

    /// Starts the embedded Rust HTTP + `librqbit` backend in-process and delivers events to `emit`.
    pub fn start(root: PathBuf, emit: impl Fn(BackendEvent) + Send + Sync + 'static) -> Self {
        let opts = match Self::resolve_options(root) {
            Ok(opts) => opts,
            Err(err) => {
                emit(BackendEvent::Failed(err));
                return Self::idle();
            }
        };
        Self::start_with_options(opts, emit)
    }

    /// Starts the embedded Rust backend with explicit options (used by production and tests).
    pub fn start_with_options(
        opts: ServerOptions,
        emit: impl Fn(BackendEvent) + Send + Sync + 'static,
    ) -> Self {
        let emit = Arc::new(emit);
        let inner = Arc::new(BackendInner {
            server: Mutex::new(None),
            stopped: AtomicBool::new(false),
        });
        let proc = Self {
            inner: Arc::clone(&inner),
        };

        let inner_cb = Arc::clone(&inner);
        let emit_cb = Arc::clone(&emit);
        let embedded = EmbeddedServer::start(opts, move |result| match result {
            Ok(info) => {
                if let Some(origin) = validate_desktop_origin(&info.desktop_origin) {
                    emit_cb(BackendEvent::DesktopOrigin(origin));
                }
                if !info.pairing_code.is_empty() {
                    emit_cb(BackendEvent::PairingCode(info.pairing_code));
                }
                if let Some(link) = info.phone_link {
                    emit_cb(BackendEvent::PhoneLink(link));
                }
                if let Some(qr) = info.phone_qr {
                    emit_cb(BackendEvent::PhoneQr(qr));
                }
                if let Some(err) = info.phone_error {
                    emit_cb(BackendEvent::PhoneError(err));
                }
            }
            Err(err) => {
                inner_cb.stopped.store(true, Ordering::Release);
                emit_cb(BackendEvent::Failed(err));
            }
        });

        *inner.server.lock().unwrap_or_else(|e| e.into_inner()) = Some(embedded);
        proc
    }

    pub fn is_stopped(&self) -> bool {
        if self.inner.stopped.load(Ordering::Acquire) {
            return true;
        }
        let guard = self.inner.server.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().is_none_or(EmbeddedServer::is_stopped)
    }

    /// Requests graceful shutdown of the embedded HTTP server and torrent engine.
    pub fn shutdown_graceful(&self, timeout: Duration) {
        let server = self
            .inner
            .server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(s) = server {
            s.shutdown_graceful(timeout);
        }
        self.inner.stopped.store(true, Ordering::Release);
    }

    /// Final cleanup hook on immediate quit.
    pub fn force_kill(&self) {
        self.shutdown_graceful(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvReset(Vec<(&'static str, Option<String>)>);

    impl Drop for EnvReset {
        fn drop(&mut self) {
            for (k, v) in &self.0 {
                unsafe {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
    }

    #[test]
    fn resolve_options_loads_dotenv_before_reading_port_pairing_and_host() {
        let keys = [
            "PORT",
            "PAIRING_CODE",
            "COUCH_PHONE_HOST",
            "COUCH_ENV_FILE",
            "COUCH_DATA_DIR",
            "COUCH_DIST_DIR",
            "BIND_HOST",
        ];
        let _reset = EnvReset(keys.iter().map(|&k| (k, std::env::var(k).ok())).collect());
        for k in keys {
            unsafe {
                std::env::remove_var(k);
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "couch-cue-backend-dotenv-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".env"),
            "PORT=9123\nPAIRING_CODE=ABCDEFGH\nCOUCH_PHONE_HOST=192.168.50.10\n",
        )
        .unwrap();

        let opts = BackendProcess::resolve_options(dir.clone()).unwrap();
        assert_eq!(opts.data_dir, Some(dir.join("data")));
        assert_eq!(opts.port, 9123);
        assert_eq!(opts.pairing_code.as_deref(), Some("ABCDEFGH"));
        assert_eq!(opts.phone_host.as_deref(), Some("192.168.50.10"));

        // Reset env between phases to test COUCH_DATA_DIR switching + stale data/.env avoidance
        // and desktop BIND_HOST validation.
        for k in keys {
            unsafe {
                std::env::remove_var(k);
            }
        }
        let stale_data = dir.join("data");
        let custom_data = dir.join("storage");
        std::fs::create_dir_all(&stale_data).unwrap();
        std::fs::create_dir_all(&custom_data).unwrap();
        std::fs::write(stale_data.join(".env"), "PAIRING_CODE=StaleOld\n").unwrap();
        std::fs::write(custom_data.join(".env"), "PAIRING_CODE=FreshNew\n").unwrap();
        std::fs::write(
            dir.join(".env"),
            format!(
                "COUCH_DATA_DIR=\"{}\"\nCOUCH_DIST_DIR=web\nBIND_HOST=127.0.0.1\n",
                custom_data.display()
            ),
        )
        .unwrap();
        let opts = BackendProcess::resolve_options(dir.clone()).unwrap();
        assert_eq!(opts.data_dir, Some(custom_data.clone()));
        assert_eq!(opts.dist_dir, Some("web".into()));
        assert_eq!(opts.bind_host, "127.0.0.1");
        assert_eq!(opts.pairing_code.as_deref(), Some("FreshNew"));
        assert_eq!(opts.phone_host, None);

        // Non-loopback / IPv6-only BIND_HOST must be rejected for desktop so 127.0.0.1 stays reachable.
        for k in keys {
            unsafe {
                std::env::remove_var(k);
            }
        }
        std::fs::write(dir.join(".env"), "BIND_HOST=192.0.2.10\n").unwrap();
        let err = BackendProcess::resolve_options(dir.clone()).unwrap_err();
        assert!(
            err.contains("0.0.0.0 or 127.0.0.1"),
            "unexpected err: {err}"
        );

        for k in keys {
            unsafe {
                std::env::remove_var(k);
            }
        }
        std::fs::write(dir.join(".env"), "BIND_HOST=::1\n").unwrap();
        let err = BackendProcess::resolve_options(dir.clone()).unwrap_err();
        assert!(
            err.contains("0.0.0.0 or 127.0.0.1"),
            "unexpected err: {err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
