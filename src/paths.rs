//! Directories used by AiTC Tower and the Copilot CLI.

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

/// The CLI-owned directory (read-only for AiTC Tower).
pub fn copilot_dir() -> PathBuf {
    home().join(".copilot")
}

/// The app-owned state directory.
pub fn app_dir() -> PathBuf {
    home().join(".aitc-tower")
}

/// Copies the state of the old name (~/.atc-tower) into a missing app dir,
/// once. Only the top-level JSON files; ui-prefs keys get the new prefix.
pub fn migrate_legacy_app_dir() -> std::io::Result<bool> {
    let (old, new) = (home().join(".atc-tower"), app_dir());
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    let tmp = home().join(".aitc-tower.migrating");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    for e in std::fs::read_dir(&old)?.flatten() {
        let name = e.file_name();
        if !e.file_type()?.is_file() || !name.to_string_lossy().ends_with(".json") {
            continue;
        }
        let mut data = std::fs::read(e.path())?;
        if name == "ui-prefs.json" {
            data = String::from_utf8_lossy(&data).replace("\"atc-tower-", "\"aitc-tower-").into_bytes();
        }
        std::fs::write(tmp.join(&name), data)?;
    }
    std::fs::rename(&tmp, &new)?;
    Ok(true)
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
    fn migrates_the_old_app_dir_once() {
        let _l = crate::jsonstore::tests::home_lock();
        let home = tempfile::tempdir().unwrap();
        let old_home = std::env::var_os("HOME");
        // SAFETY: tests that touch HOME hold home_lock.
        unsafe { std::env::set_var("HOME", home.path()) };
        let old = home.path().join(".atc-tower");
        std::fs::create_dir_all(old.join("bin")).unwrap();
        std::fs::write(old.join("pins.json"), r#"{"sessions":["a"]}"#).unwrap();
        std::fs::write(old.join("ui-prefs.json"), r#"{"atc-tower-theme":"dark"}"#).unwrap();
        std::fs::write(old.join("server.log"), "x").unwrap();
        let first = migrate_legacy_app_dir().unwrap();
        let second = migrate_legacy_app_dir().unwrap();
        let new = app_dir();
        let read = |f: &str| std::fs::read_to_string(new.join(f)).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&new).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        unsafe {
            match old_home {
                Some(h) => std::env::set_var("HOME", h),
                None => std::env::remove_var("HOME"),
            }
        }
        assert!(first && !second);
        assert_eq!(names, ["pins.json", "ui-prefs.json"]);
        assert_eq!(read("pins.json"), r#"{"sessions":["a"]}"#);
        assert_eq!(read("ui-prefs.json"), r#"{"aitc-tower-theme":"dark"}"#);
        assert!(old.join("ui-prefs.json").exists(), "the old dir is left as it was");
    }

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
