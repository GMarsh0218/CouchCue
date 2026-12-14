//! In-process pure-Rust Couch Cue backend lifecycle for the Rune desktop app.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use couch_core::{EmbeddedServer, ServerOptions, load_env, validate_pairing_code};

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

/// Resolves the Couch Cue repository/install root containing `dist/index.html` or `package.json`.
pub fn resolve_app_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("COUCH_ROOT") {
        let p = PathBuf::from(explicit);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            if ancestor.join("dist").join("index.html").is_file()
                || ancestor.join("package.json").is_file()
            {
                return ancestor.to_path_buf();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if ancestor.join("dist").join("index.html").is_file()
                || ancestor.join("package.json").is_file()
            {
                return ancestor.to_path_buf();
            }
        }
        return cwd;
    }
    PathBuf::from(".")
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
        load_env(&root.join(".env"))?;

        let phone_host = std::env::var("COUCH_PHONE_HOST")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(preferred_phone_host);

        let port = match std::env::var("PORT") {
            Ok(raw) => match raw.parse::<u16>().ok().filter(|&p| p >= 1) {
                Some(p) => p,
                None => {
                    return Err("PORT must be an integer between 1 and 65535.".to_string());
                }
            },
            Err(_) => 8765,
        };

        let pairing_code = std::env::var("PAIRING_CODE")
            .ok()
            .filter(|s| !s.is_empty());
        if let Some(ref code) = pairing_code {
            validate_pairing_code(code)?;
        }

        let mut opts = ServerOptions::for_root(root);
        opts.port = port;
        opts.pairing_code = pairing_code;
        opts.phone_host = phone_host;
        Ok(opts)
    }

    /// Starts the embedded Rust HTTP + `librqbit` backend in-process and delivers events to `emit`.
    pub fn start(
        root: PathBuf,
        emit: impl Fn(BackendEvent) + Send + Sync + 'static,
    ) -> Self {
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

        if !opts.root.join("dist").join("index.html").is_file() {
            inner.stopped.store(true, Ordering::Release);
            emit(BackendEvent::Failed(
                "Build Couch Cue first with Build-Tray.ps1.".to_string(),
            ));
            return proc;
        }

        if let Err(err) = load_env(&opts.root.join(".env")) {
            inner.stopped.store(true, Ordering::Release);
            emit(BackendEvent::Failed(err));
            return proc;
        }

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
        let keys = ["PORT", "PAIRING_CODE", "COUCH_PHONE_HOST"];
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
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(opts.port, 9123);
        assert_eq!(opts.pairing_code.as_deref(), Some("ABCDEFGH"));
        assert_eq!(opts.phone_host.as_deref(), Some("192.168.50.10"));
    }
}
