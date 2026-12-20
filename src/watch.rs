//! Live updates: session lifecycle from lock files and DB/session-file activity.

use notify::{Event as FsEvent, EventKind, RecursiveMode, Watcher, event::ModifyKind, event::RenameMode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc;

pub const TYPE_READY: &str = "ready";
pub const TYPE_SNAPSHOT_END: &str = "state.snapshot.end";
pub const TYPE_SESSION_NEW: &str = "session.created";
pub const TYPE_SESSION_ACTIVE: &str = "session.active";
pub const TYPE_SESSION_IDLE: &str = "session.inactive";
pub const TYPE_SESSION_ENDED: &str = "session.ended";
pub const TYPE_DB_ACTIVITY: &str = "db.activity";

/// A server-sent event.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub typ: &'static str,
    pub data: Value,
}

impl Event {
    /// The event as an SSE frame.
    pub fn frame(&self) -> String {
        format!("event: {}\ndata: {}\n\n", self.typ, self.data)
    }
}

pub fn stamp() -> String {
    crate::util::rfc3339_nano(chrono::Utc::now())
}

fn session_event(typ: &'static str, id: &str) -> Event {
    Event { typ, data: json!({"sessionId": id, "at": stamp()}) }
}

fn active_event(id: &str, pid: i64) -> Event {
    Event { typ: TYPE_SESSION_ACTIVE, data: json!({"sessionId": id, "pid": pid, "at": stamp()}) }
}

pub type Probe = Arc<dyn Fn(i64) -> bool + Send + Sync>;

/// Configures a Hub.
pub struct Config {
    pub state_dir: PathBuf,
    pub db_path: PathBuf,
    /// Other providers' session file trees (Claude, Codex); polled every
    /// heartbeat, a change publishes db.activity.
    pub session_dirs: Vec<PathBuf>,
    pub probe: Probe,
    pub debounce: Duration,
    pub heartbeat: Duration,
    /// Per-client buffer.
    pub buffer_len: usize,
}

impl Config {
    pub fn new(state_dir: PathBuf, db_path: PathBuf, session_dirs: Vec<PathBuf>, probe: Probe) -> Config {
        // Canonical, as FSEvents (macOS) reports physical paths and handle
        // compares them with it.
        let state_dir = state_dir.canonicalize().unwrap_or(state_dir);
        Config {
            state_dir,
            db_path,
            session_dirs,
            probe,
            debounce: Duration::from_millis(250),
            heartbeat: Duration::from_secs(2),
            buffer_len: 64,
        }
    }
}

#[derive(Default)]
struct Subs {
    map: HashMap<u64, mpsc::Sender<Event>>,
    next: u64,
    closed: bool,
}

/// Fans events out to subscribers and runs the filesystem watchers.
pub struct Hub {
    cfg: Config,
    subs: Mutex<Subs>,
    stop: AtomicBool,
}

impl Hub {
    pub fn new(cfg: Config) -> Arc<Hub> {
        Arc::new(Hub { cfg, subs: Mutex::new(Subs::default()), stop: AtomicBool::new(false) })
    }

    /// Registers a client. The channel closes if the client is too slow (its
    /// buffer is full) or the hub is closed. Subscribe BEFORE reading the
    /// snapshot: events produced meanwhile wait in the buffer, so none are
    /// lost; a repeat of snapshot state is harmless (events are idempotent).
    pub fn subscribe(&self) -> (mpsc::Receiver<Event>, u64) {
        let (tx, rx) = mpsc::channel(self.cfg.buffer_len);
        let mut s = self.subs.lock().unwrap();
        let id = s.next;
        s.next += 1;
        if !s.closed {
            s.map.insert(id, tx);
        }
        (rx, id)
    }

    pub fn unsubscribe(&self, id: u64) {
        self.subs.lock().unwrap().map.remove(&id);
    }

    /// Sends e to all subscribers without blocking; slow ones are dropped.
    pub fn publish(&self, e: Event) {
        self.subs.lock().unwrap().map.retain(|_, tx| tx.try_send(e.clone()).is_ok());
    }

    /// One session.active|session.inactive event per session directory.
    pub fn snapshot(&self) -> Vec<Event> {
        snapshot(&self.cfg.state_dir, &*self.cfg.probe)
    }

    /// Launches the watchers; they stop on close.
    pub fn start(self: &Arc<Self>) -> notify::Result<()> {
        let life = Lifecycle::new(self.clone())?;
        let db = DbWatcher::new(self.clone())?;
        std::thread::spawn(move || life.run());
        std::thread::spawn(move || db.run());
        Ok(())
    }

    /// Stops the watchers and closes all subscriber channels.
    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let mut s = self.subs.lock().unwrap();
        s.closed = true;
        s.map.clear();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

const LOCK_PREFIX: &str = "inuse.";
const LOCK_SUFFIX: &str = ".lock";

/// The pid in a lock file name, or None if it is not one.
fn lock_name_pid(name: &str) -> Option<i64> {
    let pid: i64 = name.strip_prefix(LOCK_PREFIX)?.strip_suffix(LOCK_SUFFIX)?.parse().ok()?;
    (pid > 0).then_some(pid)
}

/// The pid of a live lock holder in dir, or 0 if none.
fn session_pid(dir: &Path, probe: &dyn Fn(i64) -> bool) -> i64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for name in names {
        let Some(fpid) = lock_name_pid(&name) else { continue };
        let pid = std::fs::read_to_string(dir.join(&name)).ok().and_then(|s| s.trim().parse::<i64>().ok()).filter(|p| *p > 0).unwrap_or(fpid);
        if probe(pid) {
            return pid;
        }
    }
    0
}

pub fn snapshot(state_dir: &Path, probe: &dyn Fn(i64) -> bool) -> Vec<Event> {
    let Ok(entries) = std::fs::read_dir(state_dir) else { return vec![] };
    let mut dirs: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .map(|id| match session_pid(&state_dir.join(&id), probe) {
            0 => session_event(TYPE_SESSION_IDLE, &id),
            pid => active_event(&id, pid),
        })
        .collect()
}

/// What happened to a path, in fsnotify's terms.
#[derive(PartialEq, Clone, Copy)]
enum Op {
    Create,
    Remove,
    Rename,
    Write,
}

fn ops(ev: &FsEvent) -> Vec<(Op, PathBuf)> {
    let op = match ev.kind {
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => Op::Create,
        EventKind::Remove(_) => Op::Remove,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => return vec![],
        EventKind::Modify(ModifyKind::Name(_)) => Op::Rename,
        EventKind::Modify(_) => Op::Write,
        _ => return vec![],
    };
    ev.paths.iter().map(|p| (op, p.clone())).collect()
}

const TICK: Duration = Duration::from_millis(50);

struct Lifecycle {
    hub: Arc<Hub>,
    watcher: notify::RecommendedWatcher,
    rx: std::sync::mpsc::Receiver<notify::Result<FsEvent>>,
    /// session id -> live pid (0 = inactive)
    state: HashMap<String, i64>,
}

impl Lifecycle {
    fn new(hub: Arc<Hub>) -> notify::Result<Lifecycle> {
        let (tx, rx) = channel();
        let mut watcher = notify::recommended_watcher(tx)?;
        let root = &hub.cfg.state_dir;
        watcher.watch(root, RecursiveMode::NonRecursive)?;
        let mut state = HashMap::new();
        for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = watcher.watch(&e.path(), RecursiveMode::NonRecursive);
                state.insert(e.file_name().to_string_lossy().into_owned(), session_pid(&e.path(), &*hub.cfg.probe));
            }
        }
        Ok(Lifecycle { hub, watcher, rx, state })
    }

    fn run(mut self) {
        while !self.hub.stopped() {
            match self.rx.recv_timeout(TICK) {
                Ok(Ok(ev)) => {
                    for (op, path) in ops(&ev) {
                        self.handle(op, &path);
                    }
                }
                Ok(Err(_)) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn handle(&mut self, op: Op, path: &Path) {
        let root = &self.hub.cfg.state_dir;
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if path.parent() == Some(root.as_path()) {
            match op {
                Op::Create => {
                    if !path.is_dir() {
                        return;
                    }
                    let _ = self.watcher.watch(path, RecursiveMode::NonRecursive);
                    self.state.insert(name.clone(), 0);
                    self.hub.publish(session_event(TYPE_SESSION_NEW, &name));
                    self.refresh(&name);
                }
                Op::Remove | Op::Rename => {
                    if self.state.remove(&name).is_some() {
                        let _ = self.watcher.unwatch(path);
                        self.hub.publish(session_event(TYPE_SESSION_ENDED, &name));
                    }
                }
                Op::Write => {}
            }
            return;
        }
        if lock_name_pid(&name).is_some() {
            let id = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
            if self.state.contains_key(&id) {
                self.refresh(&id);
            }
        }
    }

    /// Re-probes a session and emits active/inactive on change.
    fn refresh(&mut self, id: &str) {
        let pid = session_pid(&self.hub.cfg.state_dir.join(id), &*self.hub.cfg.probe);
        if self.state.get(id) == Some(&pid) {
            return;
        }
        self.state.insert(id.into(), pid);
        self.hub.publish(if pid > 0 { active_event(id, pid) } else { session_event(TYPE_SESSION_IDLE, id) });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Sig {
    modified: Option<SystemTime>,
    size: u64,
}

struct DbWatcher {
    hub: Arc<Hub>,
    _watcher: notify::RecommendedWatcher,
    rx: std::sync::mpsc::Receiver<notify::Result<FsEvent>>,
    files: Vec<PathBuf>,
    last: HashMap<PathBuf, Sig>,
}

impl DbWatcher {
    fn new(hub: Arc<Hub>) -> notify::Result<DbWatcher> {
        let (tx, rx) = channel();
        let mut watcher = notify::recommended_watcher(tx)?;
        let db = PathBuf::from(crate::paths::clean(&hub.cfg.db_path.to_string_lossy()));
        watcher.watch(db.parent().unwrap_or(Path::new("/")), RecursiveMode::NonRecursive)?;
        let wal = PathBuf::from(format!("{}-wal", db.display()));
        let mut d = DbWatcher { hub, _watcher: watcher, rx, files: vec![db, wal], last: HashMap::new() };
        d.changed();
        Ok(d)
    }

    /// Stats the DB files and the session trees and reports whether any
    /// signature differs.
    fn changed(&mut self) -> bool {
        let mut diff = false;
        let mut check = |key: &Path, sig: Sig| {
            if self.last.get(key) != Some(&sig) {
                self.last.insert(key.to_path_buf(), sig);
                diff = true;
            }
        };
        for p in &self.files {
            let sig = std::fs::metadata(p).map(|m| Sig { modified: m.modified().ok(), size: m.len() }).unwrap_or_default();
            check(p, sig);
        }
        for root in &self.hub.cfg.session_dirs {
            check(root, tree_sig(root));
        }
        diff
    }

    fn run(mut self) {
        let mut next_tick = Instant::now() + self.hub.cfg.heartbeat;
        let mut fire: Option<Instant> = None;
        while !self.hub.stopped() {
            match self.rx.recv_timeout(TICK) {
                Ok(Ok(ev)) => {
                    if ev.paths.iter().any(|p| self.files.contains(&PathBuf::from(crate::paths::clean(&p.to_string_lossy())))) {
                        fire = Some(Instant::now() + self.hub.cfg.debounce);
                    }
                }
                Ok(Err(_)) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            if now >= next_tick {
                next_tick = now + self.hub.cfg.heartbeat;
                if self.changed() {
                    fire = Some(now + self.hub.cfg.debounce);
                }
            }
            if fire.is_some_and(|f| now >= f) {
                fire = None;
                self.changed();
                self.hub.publish(Event { typ: TYPE_DB_ACTIVITY, data: json!({"at": stamp()}) });
            }
        }
    }
}

/// The newest mtime and total size of the session files under root:
/// appending to, adding or removing one changes it.
/// ponytail: polls the whole tree (~1k files, a few ms); switch to inotify per
/// directory if trees grow much larger.
fn tree_sig(root: &Path) -> Sig {
    let mut sig = Sig::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            } else if (name.ends_with(".jsonl") || name.ends_with(".zst"))
                && let Ok(m) = e.metadata() {
                    sig.size += m.len();
                    sig.modified = sig.modified.max(m.modified().ok());
                }
        }
    }
    sig
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn test_hub(probe: Probe) -> (tempfile::TempDir, Arc<Hub>, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let db = root.path().join("session-store.db");
        let mut cfg = Config::new(state.clone(), db.clone(), vec![], probe);
        cfg.debounce = Duration::from_millis(100);
        cfg.heartbeat = Duration::from_millis(50);
        (root, Hub::new(cfg), state, db)
    }

    async fn expect(rx: &mut mpsc::Receiver<Event>, typ: &str) -> Event {
        tokio::time::timeout(WAIT, async {
            loop {
                let e = rx.recv().await.expect("channel open");
                if e.typ == typ {
                    return e;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {typ}"))
    }

    #[tokio::test]
    async fn lifecycle() {
        let (_r, h, state, _) = test_hub(Arc::new(|p| p == 4242));
        h.start().unwrap();
        let (mut rx, _) = h.subscribe();
        let dir = state.join("s1");
        std::fs::create_dir(&dir).unwrap();
        expect(&mut rx, TYPE_SESSION_NEW).await;
        let lock = dir.join("inuse.4242.lock");
        std::fs::write(&lock, "4242").unwrap();
        let e = expect(&mut rx, TYPE_SESSION_ACTIVE).await;
        assert_eq!(e.data["pid"], 4242);
        std::fs::remove_file(&lock).unwrap();
        expect(&mut rx, TYPE_SESSION_IDLE).await;
        std::fs::remove_dir_all(&dir).unwrap();
        expect(&mut rx, TYPE_SESSION_ENDED).await;
        h.close();
    }

    #[tokio::test]
    async fn db_debounce() {
        let (_r, h, _, db) = test_hub(Arc::new(|_| false));
        h.start().unwrap();
        let (mut rx, _) = h.subscribe();
        for _ in 0..5 {
            use std::io::Write;
            let mut f = std::fs::File::options().create(true).append(true).open(format!("{}-wal", db.display())).unwrap();
            f.write_all(b"x").unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        expect(&mut rx, TYPE_DB_ACTIVITY).await;
        let extra = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
        assert!(extra.is_err(), "expected a single db.activity, got {extra:?}");
        h.close();
    }

    #[tokio::test]
    async fn session_dirs_activity() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("sessions");
        let nested = sessions.join("2026/12/19");
        std::fs::create_dir_all(&nested).unwrap();
        let mut cfg = Config::new(root.path().into(), root.path().join("db"), vec![sessions], Arc::new(|_| false));
        cfg.debounce = Duration::from_millis(50);
        cfg.heartbeat = Duration::from_millis(50);
        let h = Hub::new(cfg);
        h.start().unwrap();
        let (mut rx, _) = h.subscribe();
        std::fs::write(nested.join("rollout-x.jsonl"), "{}\n").unwrap();
        expect(&mut rx, TYPE_DB_ACTIVITY).await;
        std::fs::write(nested.join("notes.txt"), "x").unwrap();
        let extra = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
        assert!(extra.is_err(), "unexpected {extra:?} for a non-session file");
        h.close();
    }

    #[tokio::test]
    async fn slow_client_dropped() {
        let mut cfg = Config::new("/nonexistent".into(), "/nonexistent/db".into(), vec![], Arc::new(|_| false));
        cfg.buffer_len = 2;
        let h = Hub::new(cfg);
        let (mut slow, _) = h.subscribe();
        let (mut fast, _) = h.subscribe();
        for i in 0..3 {
            h.publish(Event { typ: TYPE_DB_ACTIVITY, data: json!(i) });
            fast.recv().await.unwrap();
        }
        let mut n = 0;
        while slow.recv().await.is_some() {
            n += 1;
        }
        assert_eq!(n, 2);
        h.publish(Event { typ: TYPE_DB_ACTIVITY, data: json!(3) });
        assert_eq!(fast.recv().await.unwrap().data, json!(3));
    }

    #[test]
    fn snapshot_and_frame() {
        let state = tempfile::tempdir().unwrap();
        std::fs::create_dir(state.path().join("a")).unwrap();
        std::fs::create_dir(state.path().join("b")).unwrap();
        std::fs::write(state.path().join("b/inuse.7.lock"), "7").unwrap();
        let got = snapshot(state.path(), &|p| p == 7);
        assert!(got.len() == 2 && got[0].typ == TYPE_SESSION_IDLE && got[1].typ == TYPE_SESSION_ACTIVE);
        assert_eq!(Event { typ: "x", data: json!({"n": 1}) }.frame(), "event: x\ndata: {\"n\":1}\n\n");
    }
}
