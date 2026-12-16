//! Standalone CLI HTTP server for Couch Cue.

use couch_core::{RunningServer, ServerOptions, validate_pairing_code};
use std::{env, net::ToSocketAddrs, path::PathBuf, process::ExitCode};

const HELP: &str = "Usage: couch-server [OPTIONS]

  --data-dir PATH      Storage directory (COUCH_DATA_DIR)
  --dist-dir PATH      Override embedded frontend (COUCH_DIST_DIR)
  --port PORT          HTTP port (PORT, default 8765)
  --bind HOST          Listen address (BIND_HOST, default 0.0.0.0)
  --pairing-code CODE  Override the saved pairing code (PAIRING_CODE)
  -h, --help           Print this help

Options also accept --name=value. Set COUCH_ENV_FILE to load a specific .env file.";

#[derive(Default)]
struct Args {
    data_dir: Option<PathBuf>,
    dist_dir: Option<PathBuf>,
    port: Option<String>,
    bind: Option<String>,
    pairing_code: Option<String>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut cli = Args::default();
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        let mut value = || {
            inline
                .map(str::to_owned)
                .or_else(|| args.next().filter(|v| !v.starts_with("--") && v != "-h"))
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("{flag} requires a value."))
        };
        match flag {
            "-h" | "--help" if inline.is_none() => return Ok(None),
            "--data-dir" => cli.data_dir = Some(value()?.into()),
            "--dist-dir" => cli.dist_dir = Some(value()?.into()),
            "--port" => cli.port = Some(value()?),
            "--bind" => cli.bind = Some(value()?),
            "--pairing-code" => cli.pairing_code = Some(value()?),
            _ => return Err(format!("unrecognized argument: {arg}")),
        }
    }
    Ok(Some(cli))
}

fn run() -> Result<(), String> {
    let Some(cli) = parse_args(env::args().skip(1))? else {
        println!("{HELP}");
        return Ok(());
    };
    // Discover configuration before Tokio starts threads, honoring COUCH_DATA_DIR set in root .env.
    let paths = couch_core::resolve_and_load_runtime_paths(cli.data_dir, cli.dist_dir)?;
    let mut opts = ServerOptions::for_root(paths.root);
    opts.data_dir = Some(paths.data_dir);
    opts.dist_dir = paths.dist_dir;
    opts.pairing_code = cli.pairing_code.or(opts.pairing_code);
    if let Some(code) = &opts.pairing_code {
        validate_pairing_code(code)?;
    }
    if let Some(raw) = cli.port.or_else(|| env::var("PORT").ok()) {
        opts.port = raw
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or("PORT must be an integer between 1 and 65535.")?;
    }
    let host = cli
        .bind
        .or_else(|| env::var("BIND_HOST").ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or(opts.bind_host);
    let addr = (host.as_str(), opts.port)
        .to_socket_addrs()
        .map_err(|e| format!("Could not resolve bind host {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("No address for bind host {host}"))?;
    opts.bind_host = addr.ip().to_string();
    serve(opts, addr)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

#[tokio::main]
async fn serve(opts: ServerOptions, addr: std::net::SocketAddr) -> Result<(), String> {
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("Could not listen for SIGTERM: {e}"))?;
    let server = RunningServer::start(opts).await?;
    let url = if addr.ip().is_unspecified() {
        format!("localhost:{}", server.port)
    } else {
        addr.to_string()
    };
    println!("\nCouch Cue is ready: http://{url}");
    println!(
        "Downloads: {}",
        if server.torrent_engine_ready {
            "ready"
        } else {
            "unavailable; check setup"
        }
    );
    if let Some(ref link) = server.phone_link {
        println!("Phone on the same Wi-Fi: {link}");
    }
    println!(
        "Pairing code: {}\nData directory: {}\nSelections are saved in {}. Ctrl+C stops the server.\n",
        server.pairing_code,
        server.backend.data_dir.display(),
        server.backend.inbox_db_path.display()
    );

    #[cfg(unix)]
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = terminate.recv() => {},
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_accept_both_forms_and_require_values() {
        for separator in [" ", "="] {
            let args = [
                "--data-dir",
                "--dist-dir",
                "--bind",
                "--port",
                "--pairing-code",
            ];
            let values = ["storage", "web", "127.0.0.1", "5000", "ABC123"];
            let line = args
                .into_iter()
                .zip(values)
                .map(|(key, val)| format!("{key}{separator}{val}"))
                .collect::<Vec<_>>()
                .join(" ");
            let cli = parse_args(line.split_whitespace().map(str::to_owned))
                .unwrap()
                .unwrap();
            assert_eq!(cli.data_dir, Some("storage".into()));
            assert_eq!(cli.dist_dir, Some("web".into()));
            assert_eq!(cli.bind.as_deref(), Some("127.0.0.1"));
            assert_eq!(cli.port.as_deref(), Some("5000"));
            assert_eq!(cli.pairing_code.as_deref(), Some("ABC123"));
            for key in args {
                assert!(parse_args([format!("{key}{}", separator.trim())].into_iter()).is_err());
            }
        }
    }
}
