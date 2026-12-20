//! Directories used by ATC Tower and the Copilot CLI.

use std::path::{Path, PathBuf};

/// $HOME (or %USERPROFILE%), read on every call so tests can use a temp HOME.
pub fn home() -> PathBuf {
    for var in ["HOME", "USERPROFILE"] {
        if let Some(h) = std::env::var_os(var).filter(|h| !h.is_empty()) {
            return PathBuf::from(h);
        }
    }
    PathBuf::from("/")
}

/// The CLI-owned directory (read-only for ATC Tower).
pub fn copilot_dir() -> PathBuf {
    home().join(".copilot")
}

/// The app-owned state directory.
pub fn app_dir() -> PathBuf {
    home().join(".atc-tower")
}

pub fn session_store_db() -> PathBuf {
    copilot_dir().join("session-store.db")
}

pub fn data_db() -> PathBuf {
    copilot_dir().join("data.db")
}

pub fn session_state_dir() -> PathBuf {
    copilot_dir().join("session-state")
}

/// Lexical path cleaning like Go's filepath.Clean (no symlink resolution).
pub fn clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    match (abs, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

pub fn is_abs(p: &str) -> bool {
    Path::new(p).is_absolute()
}

/// Final path element like Go's filepath.Base.
pub fn base(p: &str) -> String {
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return if p.is_empty() { ".".into() } else { "/".into() };
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

/// Parent like Go's filepath.Dir.
pub fn dir(p: &str) -> String {
    let c = clean(p);
    match c.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => c[..i].to_string(),
        None => ".".into(),
    }
}

/// Symlink-resolved path, or the cleaned path when it cannot be resolved.
pub fn resolve(p: &str) -> String {
    let c = clean(p);
    std::fs::canonicalize(&c).map(|r| r.to_string_lossy().into_owned()).unwrap_or(c)
}

pub fn same_dir(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && clean(a) == clean(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_base_dir() {
        assert_eq!(clean("/a/b/../c/"), "/a/c");
        assert_eq!(clean("/.."), "/");
        assert_eq!(clean("a/../.."), "..");
        assert_eq!(base("/a/b/"), "b");
        assert_eq!(base("/"), "/");
        assert_eq!(dir("/a/b"), "/a");
        assert_eq!(dir("/a"), "/");
    }
}
