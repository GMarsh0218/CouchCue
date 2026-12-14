//! Standalone CLI HTTP server for Couch Cue (`npm start` / `Start.cmd`).

use std::path::PathBuf;
use std::process::ExitCode;

use couch_core::{RunningServer, ServerOptions, load_env, validate_pairing_code};

fn resolve_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("COUCH_ROOT") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if ancestor.join("package.json").is_file() || ancestor.join("dist").join("index.html").is_file() {
                return ancestor.to_path_buf();
            }
        }
        return cwd;
    }
    PathBuf::from(".")
}

fn parse_args() -> Result<Option<String>, (i32, String)> {
    let mut args = std::env::args().skip(1);
    let mut pairing_override = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                return Err((
                    0,
                    "Usage: couch-server [--pairing-code CODE]\n\nStart Couch Cue on your local network."
                        .to_string(),
                ));
            }
            "--pairing-code" => {
                let val = args
                    .next()
                    .ok_or_else(|| (2, "error: --pairing-code requires a value.".to_string()))?;
                validate_pairing_code(&val).map_err(|e| (2, format!("error: {e}")))?;
                pairing_override = Some(val);
            }
            other if other.starts_with("--pairing-code=") => {
                let val = other.trim_start_matches("--pairing-code=").to_string();
                validate_pairing_code(&val).map_err(|e| (2, format!("error: {e}")))?;
                pairing_override = Some(val);
            }
            other => {
                return Err((2, format!("error: unrecognized argument: {other}")));
            }
        }
    }
    Ok(pairing_override)
}

#[tokio::main]
async fn main() -> ExitCode {
    let root = resolve_root();
    if let Err(err) = load_env(&root.join(".env")) {
        eprintln!("{err}");
        return ExitCode::from(2);
    }

    let cli_pairing = match parse_args() {
        Ok(p) => p,
        Err((0, msg)) => {
            println!("{msg}");
            return ExitCode::SUCCESS;
        }
        Err((code, msg)) => {
            eprintln!("{msg}");
            return ExitCode::from(code as u8);
        }
    };

    let pairing_code = cli_pairing.or_else(|| {
        std::env::var("PAIRING_CODE")
            .ok()
            .filter(|s| !s.is_empty())
    });
    if let Some(ref code) = pairing_code {
        if let Err(err) = validate_pairing_code(code) {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    }

    let port: u16 = match std::env::var("PORT") {
        Ok(raw) => match raw.parse::<u16>().ok().filter(|&p| p >= 1) {
            Some(p) => p,
            None => {
                eprintln!("error: PORT must be an integer between 1 and 65535.");
                return ExitCode::from(2);
            }
        },
        Err(_) => 8765,
    };

    let mut opts = ServerOptions::for_root(root);
    opts.port = port;
    opts.pairing_code = pairing_code;

    let server = match RunningServer::start(opts).await {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };

    println!("\nCouch Cue is ready: http://localhost:{}", server.port);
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
        "Pairing code: {}\nSelections are saved in data/inbox.sqlite3. Ctrl+C stops the server.\n",
        server.pairing_code
    );

    let _ = tokio::signal::ctrl_c().await;
    server.shutdown().await;
    ExitCode::SUCCESS
}
