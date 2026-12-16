use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct RuntimePaths {
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub dist_dir: Option<PathBuf>,
    pub env_files: Vec<PathBuf>,
}

pub(crate) fn env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|s| !s.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

pub fn default_os_data_dir() -> Option<PathBuf> {
    os_data_dir(env_path)
}

fn os_data_dir(get: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    #[cfg(windows)]
    return get("LOCALAPPDATA")
        .or_else(|| get("APPDATA"))
        .map(|p| p.join("CouchCue"));
    #[cfg(target_os = "macos")]
    return get("HOME").map(|p| p.join("Library/Application Support/CouchCue"));
    #[cfg(not(any(windows, target_os = "macos")))]
    return get("XDG_DATA_HOME")
        .map(|p| p.join("couch-cue"))
        .or_else(|| get("HOME").map(|p| p.join(".local/share/couch-cue")));
}

pub fn resolve_runtime_paths(
    cli_data_dir: Option<PathBuf>,
    cli_dist_dir: Option<PathBuf>,
) -> RuntimePaths {
    let exe = env::current_exe().ok();
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve_paths(exe.as_deref(), &cwd, env_path, cli_data_dir, cli_dist_dir)
}

pub(crate) fn resolve_paths(
    exe: Option<&Path>,
    cwd: &Path,
    get: impl Fn(&str) -> Option<PathBuf>,
    cli_data_dir: Option<PathBuf>,
    cli_dist_dir: Option<PathBuf>,
) -> RuntimePaths {
    let detected = get("COUCH_ROOT").or_else(|| {
        exe.and_then(Path::parent)
            .into_iter()
            .chain([cwd])
            .flat_map(Path::ancestors)
            .find(|p| p.join("package.json").is_file() || p.join("dist/index.html").is_file())
            .or_else(|| {
                exe.and_then(Path::parent)
                    .filter(|p| p.join("data").is_dir())
            })
            .map(Path::to_path_buf)
    });
    let portable = detected.is_some() || cwd.join("data").is_dir();
    let root = detected.unwrap_or_else(|| cwd.to_path_buf());
    paths_for_root(root, portable, get, cli_data_dir, cli_dist_dir)
}

/// Use a caller-supplied portable root without searching the process directories.
pub fn resolve_portable_paths(root: PathBuf) -> RuntimePaths {
    paths_for_root(root, true, env_path, None, None)
}

fn paths_for_root(
    root: PathBuf,
    portable: bool,
    get: impl Fn(&str) -> Option<PathBuf>,
    cli_data_dir: Option<PathBuf>,
    cli_dist_dir: Option<PathBuf>,
) -> RuntimePaths {
    let data_dir = cli_data_dir
        .or_else(|| get("COUCH_DATA_DIR"))
        .or_else(|| if portable { None } else { os_data_dir(&get) })
        .unwrap_or_else(|| root.join("data"));
    let dist_dir = cli_dist_dir.or_else(|| get("COUCH_DIST_DIR"));
    let env_files = if let Some(file) = get("COUCH_ENV_FILE") {
        vec![file]
    } else {
        let mut files = vec![data_dir.join(".env"), root.join(".env")];
        if portable {
            files.reverse();
        }
        files.dedup();
        files
    };
    RuntimePaths {
        root,
        data_dir,
        dist_dir,
        env_files,
    }
}

/// Call during single-threaded startup, before creating the Tokio runtime.
pub fn load_runtime_env(paths: &RuntimePaths) -> Result<(), String> {
    for file in &paths.env_files {
        crate::load_env(file)?;
    }
    Ok(())
}

fn load_and_refresh(
    mut resolve: impl FnMut() -> RuntimePaths,
    portable: bool,
) -> Result<RuntimePaths, String> {
    if let Some(file) = env_path("COUCH_ENV_FILE") {
        crate::load_env(&file)?;
        return Ok(resolve());
    }

    let initial = resolve();
    if portable {
        let root_env = initial.root.join(".env");
        crate::load_env(&root_env)?;
        if let Some(file) = env_path("COUCH_ENV_FILE") {
            if file != root_env {
                crate::load_env(&file)?;
            }
            return Ok(resolve());
        }
        let updated = resolve();
        let data_env = updated.data_dir.join(".env");
        if data_env != root_env {
            crate::load_env(&data_env)?;
        }
        return Ok(resolve());
    }

    let initial_data_env = initial.data_dir.join(".env");
    crate::load_env(&initial_data_env)?;
    if let Some(file) = env_path("COUCH_ENV_FILE") {
        if file != initial_data_env {
            crate::load_env(&file)?;
        }
        return Ok(resolve());
    }
    let root_env = initial.root.join(".env");
    if root_env != initial_data_env {
        crate::load_env(&root_env)?;
    }
    let updated = resolve();
    let updated_data_env = updated.data_dir.join(".env");
    if updated_data_env != initial_data_env && updated_data_env != root_env {
        crate::load_env(&updated_data_env)?;
    }
    Ok(resolve())
}

/// Resolves runtime paths and loads `.env` files in precedence order, re-evaluating
/// `COUCH_DATA_DIR` / `COUCH_DIST_DIR` before loading the data directory's `.env`.
/// Call during single-threaded startup, before creating the Tokio runtime.
pub fn resolve_and_load_runtime_paths(
    cli_data_dir: Option<PathBuf>,
    cli_dist_dir: Option<PathBuf>,
) -> Result<RuntimePaths, String> {
    let exe = env::current_exe().ok();
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let initial = resolve_paths(
        exe.as_deref(),
        &cwd,
        env_path,
        cli_data_dir.clone(),
        cli_dist_dir.clone(),
    );
    let portable = initial.env_files.first() == Some(&initial.root.join(".env"));
    load_and_refresh(
        || {
            resolve_paths(
                exe.as_deref(),
                &cwd,
                env_path,
                cli_data_dir.clone(),
                cli_dist_dir.clone(),
            )
        },
        portable,
    )
}

/// Resolves portable paths for a caller-supplied root and loads `.env` files in precedence order.
/// Call during single-threaded startup, before creating the Tokio runtime.
pub fn resolve_and_load_portable_paths(root: PathBuf) -> Result<RuntimePaths, String> {
    load_and_refresh(|| resolve_portable_paths(root.clone()), true)
}
