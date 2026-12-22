//! Read local Jellyfin/Plex library destinations without modifying server data.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLibraryItem {
    pub source: String,
    pub name: String,
    pub kind: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLibrariesResult {
    pub items: Vec<MediaLibraryItem>,
    pub servers: Vec<String>,
    pub warnings: Vec<String>,
}

/// Returns the user's home directory, matching Python's `Path.home()`.
pub fn user_home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(p);
        }
        if let (Some(drive), Some(path)) =
            (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            let mut combined = drive;
            combined.push(path);
            if !combined.is_empty() {
                return PathBuf::from(combined);
            }
        }
    }
    if let Some(p) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    PathBuf::from(".")
}

/// Normalizes a path for display/storage, avoiding Windows `\\?\` verbatim prefixes.
pub fn resolve_clean_path(path: &Path) -> Result<PathBuf, std::io::Error> {
    let canonical = std::fs::canonicalize(path)?;
    Ok(strip_verbatim_prefix(canonical))
}

pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Case-normalized comparison key matching Python's `os.path.normcase`.
pub fn normcase_path(path: &str) -> String {
    #[cfg(windows)]
    {
        path.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

#[cfg(windows)]
fn expand_win_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(rel_end) = raw[i + 1..].find('%') {
                let end = i + 1 + rel_end;
                let var_name = &raw[i + 1..end];
                if !var_name.is_empty() {
                    if let Ok(val) = std::env::var(var_name) {
                        out.push_str(&val);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(windows)]
fn registry_value(hive: &str, key: &str, name: &str) -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let root = match hive {
        "HKEY_LOCAL_MACHINE" => RegKey::predef(HKEY_LOCAL_MACHINE),
        "HKEY_CURRENT_USER" => RegKey::predef(HKEY_CURRENT_USER),
        _ => return None,
    };
    let subkey = root.open_subkey(key).ok()?;
    let val: String = subkey.get_value(name).ok()?;
    Some(expand_win_env_vars(&val))
}

#[cfg(not(windows))]
fn registry_value(_hive: &str, _key: &str, _name: &str) -> Option<String> {
    None
}

pub fn data_directories() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut jellyfin = Vec::new();
    let mut plex = Vec::new();

    let add = |list: &mut Vec<PathBuf>, base: Option<String>, suffix: &str| {
        let Some(value) = base else { return };
        if value.is_empty() {
            return;
        }
        let path = if suffix.is_empty() {
            PathBuf::from(value)
        } else {
            PathBuf::from(value).join(suffix)
        };
        if !list.contains(&path) {
            list.push(path);
        }
    };

    add(&mut jellyfin, std::env::var("JELLYFIN_DATA_DIR").ok(), "");
    for key in [
        r"SOFTWARE\WOW6432Node\Jellyfin\Server",
        r"SOFTWARE\Jellyfin\Server",
    ] {
        add(
            &mut jellyfin,
            registry_value("HKEY_LOCAL_MACHINE", key, "DataFolder"),
            "",
        );
    }
    add(
        &mut jellyfin,
        std::env::var("PROGRAMDATA").ok(),
        "Jellyfin/Server",
    );
    add(
        &mut jellyfin,
        std::env::var("LOCALAPPDATA").ok(),
        "Jellyfin",
    );
    add(&mut jellyfin, std::env::var("APPDATA").ok(), "jellyfin");

    add(
        &mut plex,
        registry_value(
            "HKEY_CURRENT_USER",
            r"Software\Plex, Inc.\Plex Media Server",
            "LocalAppDataPath",
        ),
        "Plex Media Server",
    );
    add(
        &mut plex,
        std::env::var("LOCALAPPDATA").ok(),
        "Plex Media Server",
    );

    #[cfg(not(windows))]
    {
        let xdg = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| {
            user_home_dir()
                .join(".local/share")
                .to_string_lossy()
                .into_owned()
        });
        add(&mut jellyfin, Some(xdg), "jellyfin");
        add(&mut jellyfin, Some("/var/lib/jellyfin".to_string()), "");
        add(
            &mut plex,
            Some(user_home_dir().to_string_lossy().into_owned()),
            "Library/Application Support/Plex Media Server",
        );
        add(
            &mut plex,
            Some(
                "/var/lib/plexmediaserver/Library/Application Support/Plex Media Server"
                    .to_string(),
            ),
            "",
        );
    }

    (jellyfin, plex)
}

fn append_library(
    result: &mut MediaLibrariesResult,
    seen: &mut HashSet<(String, String, String)>,
    source: &str,
    name: &str,
    kind: &str,
    value: &str,
) {
    let p = Path::new(value);
    if !p.is_absolute() || !p.is_dir() {
        result.warnings.push(format!(
            "{source}: a library folder is missing or inaccessible: {value}"
        ));
        return;
    }
    let resolved = match resolve_clean_path(p) {
        Ok(r) => r.to_string_lossy().into_owned(),
        Err(_) => {
            result.warnings.push(format!(
                "{source}: a library folder is missing or inaccessible: {value}"
            ));
            return;
        }
    };
    let identity = (
        source.to_string(),
        kind.to_string(),
        normcase_path(&resolved),
    );
    if seen.insert(identity) {
        result.items.push(MediaLibraryItem {
            source: source.to_string(),
            name: name.to_string(),
            kind: kind.to_string(),
            path: resolved,
        });
    }
}

/// Discovers Jellyfin and Plex movie/TV library folders from explicit root directories.
pub fn discover_libraries_in(
    jellyfin_roots: &[PathBuf],
    plex_roots: &[PathBuf],
) -> MediaLibrariesResult {
    let mut result = MediaLibrariesResult::default();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();

    for root in jellyfin_roots {
        let library_root = root.join("root").join("default");
        if !library_root.is_dir() {
            continue;
        }
        if !result.servers.iter().any(|s| s == "Jellyfin") {
            result.servers.push("Jellyfin".to_string());
        }
        let entries = match std::fs::read_dir(&library_root) {
            Ok(e) => e,
            Err(_) => {
                result.warnings.push(
                    "Jellyfin: could not read local library settings; check permissions or try again."
                        .to_string(),
                );
                continue;
            }
        };
        let mut option_files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path().join("options.xml"))
            .filter(|p| p.is_file())
            .collect();
        option_files.sort();

        for options in option_files {
            let parsed = (|| -> Result<(), ()> {
                let meta = std::fs::metadata(&options).map_err(|_| ())?;
                if meta.len() > 1024 * 1024 {
                    return Err(());
                }
                let text = std::fs::read_to_string(&options).map_err(|_| ())?;
                let doc = roxmltree::Document::parse(&text).map_err(|_| ())?;
                let root_node = doc.root_element();
                let mut collection = root_node
                    .children()
                    .find(|n| n.has_tag_name("CollectionType"))
                    .and_then(|n| n.text())
                    .map(str::to_string);
                let parent_dir = options.parent().ok_or(())?;
                for marker in ["movies", "tvshows"] {
                    if parent_dir.join(format!("{marker}.collection")).is_file() {
                        collection = Some(marker.to_string());
                        break;
                    }
                }
                let kind = match collection.as_deref() {
                    Some("movies") => Some("moviesFolder"),
                    Some("tvshows") => Some("tvFolder"),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let lib_name = parent_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    for path_infos in root_node.children().filter(|n| n.has_tag_name("PathInfos")) {
                        for media_path in path_infos
                            .children()
                            .filter(|n| n.has_tag_name("MediaPathInfo"))
                        {
                            for path_el in media_path.children().filter(|n| n.has_tag_name("Path"))
                            {
                                if let Some(text) = path_el.text().filter(|t| !t.is_empty()) {
                                    append_library(
                                        &mut result,
                                        &mut seen,
                                        "Jellyfin",
                                        &lib_name,
                                        kind,
                                        text,
                                    );
                                }
                            }
                        }
                    }
                }
                Ok(())
            })();
            if parsed.is_err() {
                result
                    .warnings
                    .push("Jellyfin: could not read a library configuration.".to_string());
            }
        }
    }

    for root in plex_roots {
        let database = root
            .join("Plug-in Support")
            .join("Databases")
            .join("com.plexapp.plugins.library.db");
        if !database.is_file() {
            continue;
        }
        if !result.servers.iter().any(|s| s == "Plex") {
            result.servers.push("Plex".to_string());
        }
        let read_res = (|| -> Result<Vec<(String, i64, String)>, rusqlite::Error> {
            // Even read-only SQLite connections can create WAL shared-memory files.
            // Read the last checkpoint without touching Plex's live sidecars.
            let mut uri = url::Url::from_file_path(&database)
                .map_err(|_| rusqlite::Error::InvalidPath(database.clone()))?;
            uri.set_query(Some("immutable=1"));
            let conn = Connection::open_with_flags(
                uri.as_str(),
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(std::time::Duration::from_secs(1))?;
            let mut stmt = conn.prepare(
                "SELECT s.name, s.section_type, l.root_path \
                 FROM library_sections s \
                 JOIN section_locations l ON l.library_section_id = s.id \
                 WHERE s.section_type IN (1, 2)",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })();
        match read_res {
            Ok(rows) => {
                for (name, section_type, path) in rows {
                    if !path.is_empty() {
                        let kind = if section_type == 1 {
                            "moviesFolder"
                        } else {
                            "tvFolder"
                        };
                        append_library(&mut result, &mut seen, "Plex", &name, kind, &path);
                    }
                }
            }
            Err(_) => {
                result.warnings.push(
                    "Plex: could not read local library settings; check permissions or try again."
                        .to_string(),
                );
            }
        }
    }

    // Deduplicate warnings preserving order.
    let mut seen_w = HashSet::new();
    result.warnings.retain(|w| seen_w.insert(w.clone()));
    result
}

pub fn discover_libraries() -> MediaLibrariesResult {
    let (jf, plex) = data_directories();
    discover_libraries_in(&jf, &plex)
}
