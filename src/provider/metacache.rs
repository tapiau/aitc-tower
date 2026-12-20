//! Parsed session metadata, cached until a file's size or mtime changes.

use super::Session;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What the session list needs from one session file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SessionMeta {
    pub path: String,
    #[serde(rename = "id")]
    pub session_id: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The first user prompt, at most 200 characters.
    pub summary: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    #[serde(rename = "turns")]
    pub turn_count: i64,
}

impl SessionMeta {
    /// The API session; the name falls back from title to the first prompt to
    /// the id. live maps the ids of running sessions to their pid (0: running,
    /// pid unknown).
    pub fn to_session(&self, provider: &str, live: &HashMap<String, i64>) -> Session {
        let summary = (!self.summary.is_empty()).then(|| self.summary.clone());
        let name = if !self.title.is_empty() {
            self.title.clone()
        } else {
            summary.clone().unwrap_or_else(|| self.session_id.clone())
        };
        let (status, pid) = match live.get(&self.session_id) {
            Some(&p) => ("active", p),
            None => ("inactive", 0),
        };
        Session {
            id: self.session_id.clone(),
            provider: provider.into(),
            name,
            cwd: self.cwd.clone(),
            summary,
            created_at: crate::util::rfc3339(self.created),
            updated_at: crate::util::rfc3339(self.updated),
            turn_count: self.turn_count,
            status: status.into(),
            pid,
        }
    }
}

/// One session file found on disk.
pub struct FileRef {
    pub path: PathBuf,
    pub size: u64,
    pub modified: DateTime<Utc>,
}

impl FileRef {
    pub fn stat(path: PathBuf) -> Option<FileRef> {
        let m = std::fs::metadata(&path).ok()?;
        Some(FileRef { path, size: m.len(), modified: m.modified().ok()?.into() })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    size: u64,
    #[serde(rename = "mod")]
    modified: DateTime<Utc>,
    #[serde(rename = "session")]
    meta: SessionMeta,
}

#[derive(Serialize, Deserialize)]
struct Disk {
    version: i64,
    files: BTreeMap<String, Entry>,
}

/// Keeps parsed session metadata until a file's size or mtime changes, in
/// memory and optionally on disk. Session files can be hundreds of MB, so a
/// list request must not re-read unchanged ones.
pub struct MetaCache {
    /// On-disk copy; None keeps it in memory only.
    file: Option<PathBuf>,
    /// Bump when a parser changes what it extracts.
    version: i64,
    entries: Mutex<Option<BTreeMap<String, Entry>>>,
}

impl MetaCache {
    pub fn new(file: Option<PathBuf>, version: i64) -> Self {
        Self { file, version, entries: Mutex::new(None) }
    }

    /// Metadata for files, newest first, parsing only new or changed files (in
    /// parallel). It holds the lock for the whole scan, so concurrent requests
    /// on a cold cache wait for one scan instead of each reading all.
    pub fn scan(&self, files: Vec<FileRef>, parse: impl Fn(&FileRef) -> std::io::Result<SessionMeta> + Sync) -> Vec<SessionMeta> {
        let mut guard = self.entries.lock().unwrap();
        let old = guard.take().unwrap_or_else(|| self.load());
        let mut next = BTreeMap::new();
        let mut todo = vec![];
        for f in files {
            let key = f.path.to_string_lossy().into_owned();
            match old.get(&key) {
                Some(e) if e.size == f.size && e.modified == f.modified => {
                    next.insert(key, e.clone());
                }
                _ => todo.push(f),
            }
        }
        let parsed = crate::util::parallel_map(&todo, crate::util::cpus(), |f| parse(f).ok());
        let mut changed = false;
        for (f, meta) in todo.iter().zip(parsed).filter_map(|(f, m)| Some((f, m?))) {
            next.insert(f.path.to_string_lossy().into_owned(), Entry { size: f.size, modified: f.modified, meta });
            changed = true;
        }
        if changed || next.len() != old.len() {
            self.save(&next);
        }
        let mut out: Vec<SessionMeta> = next.values().map(|e| e.meta.clone()).collect();
        out.sort_by_key(|m| std::cmp::Reverse(m.updated));
        *guard = Some(next); // drops deleted files
        out
    }

    /// The on-disk cache; a missing, broken or old one is ignored.
    fn load(&self) -> BTreeMap<String, Entry> {
        let Some(file) = &self.file else { return BTreeMap::new() };
        std::fs::read(file)
            .ok()
            .and_then(|d| serde_json::from_slice::<Disk>(&d).ok())
            .filter(|d| d.version == self.version)
            .map(|d| d.files)
            .unwrap_or_default()
    }

    /// Writes the cache atomically. Failure only costs a rescan.
    fn save(&self, files: &BTreeMap<String, Entry>) {
        let Some(file) = &self.file else { return };
        let Ok(data) = serde_json::to_vec(&Disk { version: self.version, files: files.clone() }) else { return };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_extension("json.tmp");
        if std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, file)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// The cached metadata of one session.
pub fn find_session(metas: Vec<SessionMeta>, id: &str) -> super::Result<SessionMeta> {
    metas.into_iter().find(|m| m.session_id == id).ok_or_else(|| super::NotFound.to_string())
}

/// Keeps sessions whose cwd starts with cwd_prefix (like the Copilot store's
/// LIKE prefix%), then applies offset and limit (limit <= 0: no limit).
pub fn page_metas(metas: Vec<SessionMeta>, provider: &str, live: &HashMap<String, i64>, cwd_prefix: &str, limit: i64, offset: i64) -> Vec<Session> {
    let kept: Vec<SessionMeta> = metas.into_iter().filter(|m| m.cwd.starts_with(cwd_prefix)).collect();
    super::page_of(kept, limit, offset).iter().map(|m| m.to_session(provider, live)).collect()
}

/// Calls f for each line of a JSONL file (zstd-compressed when the name ends
/// in .zst) that contains any of the markers. Lines without one are skipped
/// without decoding: most of their bytes are tool output.
pub fn read_json_lines(path: &Path, markers: &[&str], mut f: impl FnMut(&[u8])) -> std::io::Result<()> {
    let file = std::fs::File::open(path)?;
    let r: Box<dyn Read> = if path.extension().is_some_and(|x| x == "zst") {
        Box::new(zstd::stream::read::Decoder::new(file)?)
    } else {
        Box::new(file)
    };
    let mut br = BufReader::with_capacity(1 << 20, r);
    let finders: Vec<memchr::memmem::Finder> = markers.iter().map(|m| memchr::memmem::Finder::new(m.as_bytes())).collect();
    let mut line = Vec::new();
    loop {
        line.clear();
        if br.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if finders.iter().any(|m| m.find(&line).is_some()) {
            f(&line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_parses_only_changed_files() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.jsonl");
        std::fs::write(&a, "x").unwrap();
        let cache_file = d.path().join("cache.json");
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let parse = |f: &FileRef| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(SessionMeta { session_id: "a".into(), updated: f.modified, ..Default::default() })
        };
        let c = MetaCache::new(Some(cache_file.clone()), 1);
        let files = || vec![FileRef::stat(a.clone()).unwrap()];
        assert_eq!(c.scan(files(), parse).len(), 1);
        assert_eq!(c.scan(files(), parse).len(), 1);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A new process reads the on-disk copy.
        let c2 = MetaCache::new(Some(cache_file.clone()), 1);
        c2.scan(files(), parse);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A different version ignores it.
        MetaCache::new(Some(cache_file), 2).scan(files(), parse);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        // A removed file is dropped.
        assert!(c.scan(vec![], parse).is_empty());
    }

    #[test]
    fn json_lines_with_markers_and_zstd() {
        let d = tempfile::tempdir().unwrap();
        let body = "{\"type\":\"user\"}\n{\"type\":\"other\"}\nno newline \"type\":\"user\"";
        let plain = d.path().join("s.jsonl");
        std::fs::write(&plain, body).unwrap();
        let zst = d.path().join("s.jsonl.zst");
        std::fs::write(&zst, zstd::encode_all(body.as_bytes(), 0).unwrap()).unwrap();
        for p in [plain, zst] {
            let mut n = 0;
            read_json_lines(&p, &["\"type\":\"user\""], |_| n += 1).unwrap();
            assert_eq!(n, 2, "{p:?}");
        }
    }
}
