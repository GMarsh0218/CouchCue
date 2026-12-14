//! Load local `.env` settings without variable expansion.
//!
//! Matches `env_config.py`: supports `KEY=value`, optional `export`, single/double quotes,
//! UTF-8 BOM, and `#` comments. Existing process variables take precedence.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

fn line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$").unwrap())
}

fn comment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+#").unwrap())
}

/// Parses `.env` content into key-value pairs without mutating process environment.
pub fn parse_env_str(name: &str, content: &str) -> Result<Vec<(String, String)>, String> {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut values: Vec<(String, String)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for (idx, raw_line) in stripped.lines().enumerate() {
        let number = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(caps) = line_re().captures(line) else {
            return Err(format!("{name} line {number}: expected KEY=value."));
        };
        let key = caps[1].to_string();
        let raw_val = &caps[2];
        let value = if raw_val.starts_with('"') || raw_val.starts_with('\'') {
            let quote = raw_val.as_bytes()[0] as char;
            let rest = &raw_val[1..];
            let Some(end_offset) = rest.find(quote) else {
                return Err(format!("{name} line {number}: invalid quoted value."));
            };
            let trailing = &rest[end_offset + 1..];
            if !trailing.trim().is_empty() && !trailing.trim_start().starts_with('#') {
                return Err(format!("{name} line {number}: invalid quoted value."));
            }
            rest[..end_offset].to_string()
        } else if let Some(m) = comment_re().find(raw_val) {
            raw_val[..m.start()].trim_end().to_string()
        } else {
            raw_val.trim_end().to_string()
        };

        if let Some(&pos) = index_by_key.get(&key) {
            values[pos].1 = value;
        } else {
            index_by_key.insert(key.clone(), values.len());
            values.push((key, value));
        }
    }
    Ok(values)
}

/// Loads literal values from `path` into the process environment if not already set.
///
/// # Safety
/// Should be called during single-threaded startup before spawning worker threads.
pub fn load_env(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(".env");
    let entries = parse_env_str(name, &text)?;
    for (key, value) in entries {
        if std::env::var_os(&key).is_none() {
            // SAFETY: called at process startup before multi-threaded env reads.
            unsafe {
                std::env::set_var(key, value);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quotes_comments_bom_and_dollar_signs() {
        let input = "\u{feff}# comment\nexport FOO = 'p@ss$word/1' # inline\nBAR=\"hello world\"\nBAZ=plain value # comment\nFOO=override\n";
        let map: HashMap<_, _> = parse_env_str(".env", input).unwrap().into_iter().collect();
        assert_eq!(map["FOO"], "override");
        assert_eq!(map["BAR"], "hello world");
        assert_eq!(map["BAZ"], "plain value");
    }

    #[test]
    fn rejects_invalid_lines_and_unclosed_quotes() {
        assert!(parse_env_str(".env", "NOT VALID").is_err());
        assert!(parse_env_str(".env", "A=\"unclosed").is_err());
        assert!(parse_env_str(".env", "A=\"ok\" trailing").is_err());
    }
}
