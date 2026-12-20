//! Runs git (argument lists only, bounded by timeouts) and caches probe results.

use crate::paths;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const BRANCH_TTL: Duration = Duration::from_secs(30);
const FILES_TTL: Duration = Duration::from_secs(10);
/// Caps the number of entries returned by list_files.
pub const MAX_FILES: usize = 50_000;
/// The number of mentions returned to the UI.
pub const DEFAULT_RANK_LIMIT: usize = 30;

/// git with per-cwd caches.
#[derive(Default)]
pub struct Git {
    keys: Mutex<HashMap<String, Option<String>>>,
    branches: Mutex<HashMap<String, (Option<String>, Instant)>>,
    files: Mutex<HashMap<String, (Vec<String>, Instant)>>,
}

/// One entry of `git worktree list`.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Worktree {
    pub path: String,
    pub head: String,
    pub branch: String,
}

/// Runs `git -C dir args` and returns stdout, or the error with stderr.
fn run(dir: &str, timeout: Duration, args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    if !dir.is_empty() {
        cmd.args(["-C", dir]);
    }
    cmd.args(args).env("GIT_TERMINAL_PROMPT", "0");
    let out = crate::util::run_timeout(cmd, timeout).map_err(|e| format!("git {}: {e}", args[0]))?;
    if out.success {
        return Ok(out.stdout);
    }
    match out.stderr.trim() {
        "" => Err(format!("git {}: failed", args[0])),
        msg => Err(format!("git {}: {msg}", args[0])),
    }
}

impl Git {
    pub fn new() -> Git {
        Git::default()
    }

    /// The main repository path for cwd (worktrees map to their main repo).
    /// Results, including failures, are cached for the process lifetime.
    pub fn project_key(&self, cwd: &str) -> Option<String> {
        if cwd.is_empty() {
            return None;
        }
        if let Some(k) = self.keys.lock().unwrap().get(cwd) {
            return k.clone();
        }
        let key = run(cwd, PROBE_TIMEOUT, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok().and_then(|out| {
            let d = out.trim();
            if d.is_empty() {
                return None;
            }
            let mut d = paths::clean(d);
            if paths::base(&d) == ".git" {
                d = paths::dir(&d);
            }
            if cfg!(windows) {
                d = d.to_lowercase();
            }
            Some(d)
        });
        self.keys.lock().unwrap().insert(cwd.into(), key.clone());
        key
    }

    /// The live branch of cwd ("HEAD" when detached). Results, including
    /// failures, are cached for 30 seconds.
    pub fn active_branch(&self, cwd: &str) -> Option<String> {
        if let Some((b, at)) = self.branches.lock().unwrap().get(cwd)
            && at.elapsed() < BRANCH_TTL {
                return b.clone();
            }
        let b = run(cwd, PROBE_TIMEOUT, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .map(|o| o.trim().to_string())
            .filter(|b| !b.is_empty());
        self.branches.lock().unwrap().insert(cwd.into(), (b.clone(), Instant::now()));
        b
    }

    /// Checks out branch at path, creating it from HEAD of repo when new.
    pub fn worktree_add(&self, repo: &str, path: &str, branch: &str, new: bool) -> Result<(), String> {
        let args: &[&str] = if new { &["worktree", "add", "-b", branch, path, "HEAD"] } else { &["worktree", "add", path, branch] };
        run(repo, WRITE_TIMEOUT, args).map(drop)
    }

    /// Removes the worktree at path; force also discards local changes.
    pub fn worktree_remove(&self, repo: &str, path: &str, force: bool) -> Result<(), String> {
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(path);
        run(repo, WRITE_TIMEOUT, &args).map(drop)
    }

    /// Whether refs/heads/<branch> exists in repo.
    pub fn branch_exists(&self, repo: &str, branch: &str) -> bool {
        run(repo, PROBE_TIMEOUT, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok()
    }

    /// Deletes a local branch; force uses -D instead of -d.
    pub fn delete_branch(&self, repo: &str, branch: &str, force: bool) -> Result<(), String> {
        run(repo, WRITE_TIMEOUT, &["branch", if force { "-D" } else { "-d" }, branch]).map(drop)
    }

    /// Whether ancestor is reachable from descendant.
    pub fn is_ancestor(&self, repo: &str, ancestor: &str, descendant: &str) -> bool {
        run(repo, PROBE_TIMEOUT, &["merge-base", "--is-ancestor", ancestor, descendant]).is_ok()
    }

    /// Whether the working tree in dir has uncommitted changes.
    pub fn status_dirty(&self, dir: &str) -> Result<bool, String> {
        run(dir, PROBE_TIMEOUT, &["status", "--porcelain"]).map(|o| !o.trim().is_empty())
    }

    /// Slash-separated relative file paths under cwd (cached 10 s).
    pub fn list_files(&self, cwd: &str) -> Vec<String> {
        if let Some((f, at)) = self.files.lock().unwrap().get(cwd)
            && at.elapsed() < FILES_TTL {
                return f.clone();
            }
        let files = match run(cwd, PROBE_TIMEOUT, &["ls-files", "-co", "--exclude-standard", "-z"]) {
            Ok(out) => out.split('\0').filter(|f| !f.is_empty()).take(MAX_FILES).map(String::from).collect(),
            Err(_) => walk_files(Path::new(cwd)),
        };
        self.files.lock().unwrap().insert(cwd.into(), (files.clone(), Instant::now()));
        files
    }

    /// The worktrees of repo, the main one first.
    pub fn worktree_list(&self, repo: &str) -> Result<Vec<Worktree>, String> {
        let out = run(repo, PROBE_TIMEOUT, &["worktree", "list", "--porcelain"])?;
        let mut list: Vec<Worktree> = vec![];
        for line in out.lines() {
            let (k, v) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            match (k, list.last_mut()) {
                ("worktree", _) => list.push(Worktree { path: paths::clean(v), ..Default::default() }),
                ("HEAD", Some(w)) => w.head = v.into(),
                ("branch", Some(w)) => w.branch = v.trim_start_matches("refs/heads/").into(),
                _ => {}
            }
        }
        Ok(list)
    }
}

const SKIP_DIRS: &[&str] = &[".git", "node_modules", ".venv", "__pycache__", "dist", "build", "target"];

fn walk_files(root: &Path) -> Vec<String> {
    let mut files = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        for e in entries {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) {
                    stack.push(p);
                }
            } else if let Ok(rel) = p.strip_prefix(root) {
                files.push(rel.to_string_lossy().replace('\\', "/"));
                if files.len() >= MAX_FILES {
                    return files;
                }
            }
        }
    }
    files
}

/// Filters and orders files for an @-mention query: exact basename, basename
/// prefix, basename contains, path contains; ties by shorter path then
/// alphabetical. An empty query lists the shallowest paths first.
pub fn rank(files: &[String], query: &str, limit: usize) -> Vec<String> {
    let limit = if limit == 0 { DEFAULT_RANK_LIMIT } else { limit };
    let q = query.to_lowercase();
    let mut hits: Vec<(&String, u8)> = files
        .iter()
        .filter_map(|f| {
            if q.is_empty() {
                return Some((f, 0));
            }
            let lf = f.to_lowercase();
            let base = lf.rsplit('/').next().unwrap_or(&lf);
            let score = if base == q {
                0
            } else if base.starts_with(&q) {
                1
            } else if base.contains(&q) {
                2
            } else if lf.contains(&q) {
                3
            } else {
                return None;
            };
            Some((f, score))
        })
        .collect();
    hits.sort_by(|a, b| {
        let depth = |p: &str| p.matches('/').count();
        a.1.cmp(&b.1)
            .then_with(|| if q.is_empty() { depth(a.0).cmp(&depth(b.0)) } else { std::cmp::Ordering::Equal })
            .then_with(|| a.0.len().cmp(&b.0.len()))
            .then_with(|| a.0.cmp(b.0))
    });
    hits.into_iter().take(limit).map(|(p, _)| p.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    pub fn repo() -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.txt"), "a").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        (d, root.to_string_lossy().into_owned())
    }

    #[test]
    fn project_key_branch_and_worktrees() {
        let (_d, root) = repo();
        let g = Git::new();
        std::fs::create_dir(format!("{root}/sub")).unwrap();
        assert_eq!(g.project_key(&format!("{root}/sub")).as_deref(), Some(root.as_str()));
        assert_eq!(g.active_branch(&root).as_deref(), Some("main"));
        assert!(g.project_key("/").is_none() || g.project_key("/") != Some(root.clone()));
        let wt = format!("{root}-wt");
        g.worktree_add(&root, &wt, "aitc-tower/x", true).unwrap();
        assert_eq!(Git::new().project_key(&wt).as_deref(), Some(root.as_str()));
        assert!(g.branch_exists(&root, "aitc-tower/x") && !g.branch_exists(&root, "nope"));
        assert!(g.is_ancestor(&root, "aitc-tower/x", "HEAD"));
        let list = g.worktree_list(&root).unwrap();
        assert!(list.len() == 2 && list[0].path == root && list[1].branch == "aitc-tower/x" && !list[1].head.is_empty());
        std::fs::write(format!("{wt}/new.txt"), "x").unwrap();
        assert!(g.status_dirty(&wt).unwrap());
        assert!(g.worktree_remove(&root, &wt, false).is_err());
        g.worktree_remove(&root, &wt, true).unwrap();
        g.delete_branch(&root, "aitc-tower/x", false).unwrap();
        assert!(!g.branch_exists(&root, "aitc-tower/x"));
    }

    #[test]
    fn list_files_git_and_walk() {
        let (_d, root) = repo();
        std::fs::write(format!("{root}/b.txt"), "b").unwrap();
        let mut f = Git::new().list_files(&root);
        f.sort();
        assert_eq!(f, vec!["a.txt", "b.txt"]);
        let plain = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(plain.path().join("node_modules/x")).unwrap();
        std::fs::create_dir_all(plain.path().join("src")).unwrap();
        std::fs::write(plain.path().join("node_modules/x/i.js"), "").unwrap();
        std::fs::write(plain.path().join("src/m.rs"), "").unwrap();
        assert_eq!(Git::new().list_files(plain.path().to_str().unwrap()), vec!["src/m.rs"]);
    }

    #[test]
    fn rank_orders_matches() {
        let files: Vec<String> = ["src/main.go", "main.go", "docs/domain.md", "a/b/c.txt", "x/main_test.go"].map(String::from).to_vec();
        assert_eq!(rank(&files, "main.go", 0), vec!["main.go", "src/main.go"]);
        assert_eq!(rank(&files, "main", 0), vec!["main.go", "src/main.go", "x/main_test.go", "docs/domain.md"]);
        assert_eq!(rank(&files, "", 2), vec!["main.go", "src/main.go"]);
    }
}
