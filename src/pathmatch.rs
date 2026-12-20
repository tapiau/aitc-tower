//! Segment-aware path membership.

/// Reports whether path equals project or lies beneath it, matching whole path
/// segments only. Windows-looking paths are case-insensitive and treat both
/// separators as equivalent.
pub fn within(path: &str, project: &str) -> bool {
    if path.is_empty() || project.is_empty() {
        return false;
    }
    let (path, project) = if looks_windows(path) || looks_windows(project) {
        (normalize_windows(path), normalize_windows(project))
    } else {
        (trim_slashes(path).to_string(), trim_slashes(project).to_string())
    };
    path == project || path.starts_with(&format!("{project}/"))
}

fn looks_windows(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with(r"\\") || b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn normalize_windows(p: &str) -> String {
    trim_slashes(&p.replace('\\', "/").to_lowercase()).to_string()
}

/// Removes trailing slashes; the root "/" becomes "" so the "+/" prefix test
/// still matches every absolute path.
fn trim_slashes(p: &str) -> &str {
    p.trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::within;

    #[test]
    fn cases() {
        let cases = [
            ("/w/foo", "/w/foo", true),
            ("/w/foo/sub", "/w/foo", true),
            ("/w/foo-bar", "/w/foo", false),
            ("/w/foo/", "/w/foo", true),
            ("/anything", "/", true),
            ("", "/w", false),
            (r"C:\Code\App\src", "c:/code/app", true),
            (r"C:\Code\Apple", r"C:\Code\App", false),
            (r"\\srv\share\x", r"\\SRV\share", true),
        ];
        for (p, proj, want) in cases {
            assert_eq!(within(p, proj), want, "within({p:?}, {proj:?})");
        }
    }
}
