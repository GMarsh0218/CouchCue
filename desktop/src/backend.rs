//! Python `scripts/tray_server.py` subprocess lifecycle and stdout protocol parser.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    errors: Mutex<String>,
    quitting: AtomicBool,
    ready: AtomicBool,
    stopped: AtomicBool,
}

impl Clone for BackendProcess {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// Resolves the Couch Cue repository/install root containing `scripts/tray_server.py`.
pub fn resolve_app_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("COUCH_ROOT") {
        let p = PathBuf::from(explicit);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            if ancestor.join("scripts").join("tray_server.py").is_file() {
                return ancestor.to_path_buf();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if ancestor.join("scripts").join("tray_server.py").is_file() {
                return ancestor.to_path_buf();
            }
        }
        return cwd;
    }
    PathBuf::from(".")
}

fn resolve_python(root: &Path) -> (PathBuf, bool) {
    if let Ok(override_py) = std::env::var("COUCH_PYTHON") {
        let trimmed = override_py.trim();
        if !trimmed.is_empty() {
            return (PathBuf::from(trimmed), true);
        }
    }
    let rel = if cfg!(windows) {
        Path::new(".venv").join("Scripts").join("python.exe")
    } else {
        Path::new(".venv").join("bin").join("python")
    };
    (root.join(rel), false)
}

impl BackendProcess {
    pub fn idle() -> Self {
        Self {
            inner: Arc::new(BackendInner {
                child: Mutex::new(None),
                stdin: Mutex::new(None),
                errors: Mutex::new(String::new()),
                quitting: AtomicBool::new(false),
                ready: AtomicBool::new(false),
                stopped: AtomicBool::new(true),
            }),
        }
    }

    /// Starts `scripts/tray_server.py` and delivers parsed lifecycle events to `emit`.
    pub fn start(
        root: PathBuf,
        emit: impl Fn(BackendEvent) + Send + Sync + 'static,
    ) -> Self {
        let emit = Arc::new(emit);
        let inner = Arc::new(BackendInner {
            child: Mutex::new(None),
            stdin: Mutex::new(None),
            errors: Mutex::new(String::new()),
            quitting: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        let proc = Self {
            inner: Arc::clone(&inner),
        };

        if !root.join("dist").join("index.html").is_file() {
            inner.stopped.store(true, Ordering::Release);
            emit(BackendEvent::Failed(
                "Build Couch Cue first with Build-Tray.ps1.".to_string(),
            ));
            return proc;
        }

        let (python, is_override) = resolve_python(&root);
        if !is_override && !python.is_file() {
            inner.stopped.store(true, Ordering::Release);
            emit(BackendEvent::Failed(
                "Run Build-Tray.ps1 to set up the Python runtime.".to_string(),
            ));
            return proc;
        }

        let mut cmd = Command::new(&python);
        cmd.args(["-u", "scripts/tray_server.py"])
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if std::env::var_os("COUCH_PHONE_HOST").is_none() {
            if let Some(host) = preferred_phone_host() {
                cmd.env("COUCH_PHONE_HOST", host);
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                inner.stopped.store(true, Ordering::Release);
                emit(BackendEvent::Failed(format!(
                    "Could not start Python: {err}"
                )));
                return proc;
            }
        };

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        *inner.stdin.lock().unwrap_or_else(|e| e.into_inner()) = stdin;
        *inner.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);

        // Stderr collector (keeps last 6000 chars, matching desktop/main.cjs).
        if let Some(mut stderr) = stderr {
            let inner_err = Arc::clone(&inner);
            let _ = std::thread::Builder::new()
                .name("couch-stderr".into())
                .spawn(move || {
                    let mut buf = [0u8; 2048];
                    loop {
                        match stderr.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let chunk = String::from_utf8_lossy(&buf[..n]);
                                let mut guard =
                                    inner_err.errors.lock().unwrap_or_else(|e| e.into_inner());
                                guard.push_str(&chunk);
                                if guard.len() > 6000 {
                                    let cut = guard.len() - 6000;
                                    let idx = guard
                                        .char_indices()
                                        .find(|(i, _)| *i >= cut)
                                        .map(|(i, _)| i)
                                        .unwrap_or(0);
                                    guard.drain(..idx);
                                }
                            }
                        }
                    }
                });
        }

        // Stdout protocol parser + process exit monitor.
        if let Some(stdout) = stdout {
            let inner_out = Arc::clone(&inner);
            let emit_out = Arc::clone(&emit);
            let _ = std::thread::Builder::new()
                .name("couch-stdout".into())
                .spawn(move || {
                    let mut seen_origin = false;
                    let mut seen_code = false;
                    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                        if let Some(raw) = line.strip_prefix("Desktop link: ") {
                            if let Some(origin) = validate_desktop_origin(raw) {
                                seen_origin = true;
                                if seen_code {
                                    inner_out.ready.store(true, Ordering::Release);
                                }
                                emit_out(BackendEvent::DesktopOrigin(origin));
                            }
                        } else if let Some(link) = line.strip_prefix("Phone link: ") {
                            emit_out(BackendEvent::PhoneLink(link.to_string()));
                        } else if let Some(qr) = line.strip_prefix("Phone QR: ") {
                            emit_out(BackendEvent::PhoneQr(qr.to_string()));
                        } else if let Some(err) = line.strip_prefix("Phone unavailable: ") {
                            emit_out(BackendEvent::PhoneError(err.to_string()));
                        } else if let Some(code) = line.strip_prefix("Pairing code: ") {
                            let trimmed = code.trim().to_string();
                            if !trimmed.is_empty() {
                                seen_code = true;
                                if seen_origin {
                                    inner_out.ready.store(true, Ordering::Release);
                                }
                                emit_out(BackendEvent::PairingCode(trimmed));
                            }
                        }
                    }

                    // Wait briefly for child exit status once stdout closes.
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        let exited = {
                            let mut guard =
                                inner_out.child.lock().unwrap_or_else(|e| e.into_inner());
                            match guard.as_mut() {
                                Some(c) => matches!(c.try_wait(), Ok(Some(_)) | Err(_)),
                                None => true,
                            }
                        };
                        if exited || Instant::now() >= deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }

                    inner_out.stopped.store(true, Ordering::Release);
                    if !inner_out.quitting.load(Ordering::Acquire) {
                        let tail = inner_out
                            .errors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .trim()
                            .to_string();
                        let detail = if tail.is_empty() {
                            "Check Python and your app settings.".to_string()
                        } else {
                            tail
                        };
                        emit_out(BackendEvent::Failed(format!(
                            "Couch Cue stopped. {detail}"
                        )));
                    }
                });
        }

        // 30-second startup deadline watchdog (matching desktop/main.cjs).
        let inner_watch = Arc::clone(&inner);
        let emit_watch = Arc::clone(&emit);
        let _ = std::thread::Builder::new()
            .name("couch-startup-watch".into())
            .spawn(move || {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(30) {
                    if inner_watch.ready.load(Ordering::Acquire)
                        || inner_watch.stopped.load(Ordering::Acquire)
                        || inner_watch.quitting.load(Ordering::Acquire)
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if inner_watch.ready.load(Ordering::Acquire)
                    || inner_watch.stopped.load(Ordering::Acquire)
                    || inner_watch.quitting.load(Ordering::Acquire)
                {
                    return;
                }
                let tail = inner_watch
                    .errors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .trim()
                    .to_string();
                let detail = if tail.is_empty() {
                    "Check Python and your app settings, then quit and reopen.".to_string()
                } else {
                    tail
                };
                emit_watch(BackendEvent::Failed(format!(
                    "Couch Cue could not finish starting. {detail}"
                )));
                send_shutdown_pipe(&inner_watch);
            });

        proc
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.stopped.load(Ordering::Acquire)
    }

    /// Requests graceful shutdown via `shutdown\n` + EOF and waits up to `timeout` before killing.
    pub fn shutdown_graceful(&self, timeout: Duration) {
        self.inner.quitting.store(true, Ordering::Release);
        send_shutdown_pipe(&self.inner);

        let start = Instant::now();
        loop {
            let done = {
                let mut guard = self.inner.child.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    Some(c) => match c.try_wait() {
                        Ok(Some(_)) | Err(_) => {
                            *guard = None;
                            true
                        }
                        Ok(None) => false,
                    },
                    None => true,
                }
            };
            if done {
                self.inner.stopped.store(true, Ordering::Release);
                return;
            }
            if start.elapsed() >= timeout {
                self.force_kill();
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Immediately terminates the Python child process if still running.
    pub fn force_kill(&self) {
        self.inner.quitting.store(true, Ordering::Release);
        send_shutdown_pipe(&self.inner);
        let mut guard = self.inner.child.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.inner.stopped.store(true, Ordering::Release);
    }
}

fn send_shutdown_pipe(inner: &BackendInner) {
    let mut guard = inner.stdin.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut stdin) = guard.take() {
        let _ = stdin.write_all(b"shutdown\n");
        let _ = stdin.flush();
        // Dropping `stdin` closes the pipe (EOF), which `tray_server.py` also treats as shutdown.
    }
}
