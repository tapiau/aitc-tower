//! Agent CLI providers: where their sessions live and how to run them.

mod claude;
mod codex;
mod metacache;

pub use claude::ClaudeProvider;
pub use codex::CodexProvider;

use crate::cli;
use crate::store::{self, Store};
use std::sync::Arc;

#[derive(Debug)]
pub struct NotFound;

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider not found")
    }
}

pub type Result<T> = std::result::Result<T, String>;

/// A session from any provider.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Session {
    pub id: String,
    /// "copilot", "claude", "codex"
    pub provider: String,
    pub name: String,
    pub cwd: String,
    pub summary: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub turn_count: i64,
    /// store::STATUS_ACTIVE or store::STATUS_INACTIVE
    pub status: String,
    /// Live process, when known (0: unknown).
    pub pid: i64,
}

/// A single message in a conversation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    pub index: i64,
    /// "user", "assistant"
    pub role: String,
    pub content: String,
    pub timestamp: String,
}

pub trait Provider: Send + Sync {
    /// The provider identifier ("copilot", "claude", "codex").
    fn name(&self) -> &'static str;
    /// Whether the CLI is installed and on PATH.
    fn is_available(&self) -> bool {
        which::which(self.name()).is_ok()
    }
    /// Sessions whose cwd starts with cwd_prefix; limit <= 0 means all.
    fn list_sessions(&self, cwd_prefix: &str, limit: i64, offset: i64) -> Result<Vec<Session>>;
    fn get_session(&self, id: &str) -> Result<Session>;
    /// The conversation history of a session; limit <= 0 means all.
    fn get_turns(&self, id: &str, limit: i64, offset: i64) -> Result<Vec<Turn>>;
    /// The CLI invocation that sends o.prompt to session o.session_id, or
    /// starts a new session in o.cwd when the id is empty.
    fn prompt_command(&self, o: &cli::Options) -> Result<cli::Command>;
    /// The interactive invocation that resumes a session in a terminal, in
    /// cwd (empty: the session's own cwd).
    fn resume_command(&self, id: &str, cwd: &str) -> Result<cli::Command>;
}

/// The enabled providers in registration order.
#[derive(Default)]
pub struct Registry {
    providers: Vec<Arc<dyn Provider>>,
    default: String,
}

impl Registry {
    pub fn register(&mut self, p: Arc<dyn Provider>) {
        self.providers.push(p);
    }

    /// Sets the provider preselected for new sessions.
    pub fn set_default(&mut self, name: &str) -> std::result::Result<(), NotFound> {
        self.get(name).ok_or(NotFound)?;
        self.default = name.into();
        Ok(())
    }

    /// The provider for new sessions: the configured one, else the first registered.
    pub fn default_name(&self) -> String {
        match (self.default.is_empty(), self.providers.first()) {
            (true, Some(p)) => p.name().into(),
            _ => self.default.clone(),
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Provider>> {
        self.providers.iter().find(|p| p.name() == name).cloned()
    }

    pub fn all(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }
}

/// GitHub Copilot CLI, backed by the read-only store.
pub struct CopilotProvider {
    store: Arc<Store>,
}

impl CopilotProvider {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }
}

fn copilot_session(s: store::Session) -> Session {
    Session {
        id: s.id,
        provider: "copilot".into(),
        name: s.name,
        cwd: s.cwd,
        summary: s.summary,
        created_at: s.created_at,
        updated_at: s.updated_at,
        turn_count: s.turn_count,
        status: s.status,
        pid: s.pid.unwrap_or(0),
    }
}

impl Provider for CopilotProvider {
    fn name(&self) -> &'static str {
        "copilot"
    }

    fn list_sessions(&self, cwd_prefix: &str, limit: i64, offset: i64) -> Result<Vec<Session>> {
        let list = self.store.list_sessions(cwd_prefix, limit, offset).map_err(|e| e.to_string())?;
        Ok(list.into_iter().map(copilot_session).collect())
    }

    fn get_session(&self, id: &str) -> Result<Session> {
        self.store.get_session(id).map(copilot_session).map_err(|e| e.to_string())
    }

    /// Flattens the store's chronology into user and assistant messages.
    fn get_turns(&self, id: &str, limit: i64, offset: i64) -> Result<Vec<Turn>> {
        let mut msgs: Vec<Turn> = vec![];
        let mut cursor = None;
        loop {
            let page = self.store.chronology(id, cursor, 0).map_err(|e| e.to_string())?;
            for it in page.chronology.iter().filter(|it| it.kind == "turn") {
                for (role, content) in [("user", &it.user_message), ("assistant", &it.assistant_response)] {
                    if !content.is_empty() {
                        let index = msgs.len() as i64;
                        msgs.push(Turn { index, role: role.into(), content: content.clone(), timestamp: it.timestamp.clone() });
                    }
                }
            }
            match (page.has_more, page.next_cursor) {
                (true, Some(c)) => cursor = Some(c),
                _ => break,
            }
        }
        Ok(page_of(msgs, limit, offset))
    }

    fn prompt_command(&self, o: &cli::Options) -> Result<cli::Command> {
        Ok(cli::copilot_command(o))
    }

    /// Opens the session in interactive copilot, in cwd or its own.
    fn resume_command(&self, id: &str, cwd: &str) -> Result<cli::Command> {
        let s = self.store.get_session(id).map_err(|e| e.to_string())?;
        let cwd = if cwd.is_empty() { s.cwd } else { cwd.into() };
        let mut args = vec![format!("--resume={id}")];
        if !cwd.is_empty() {
            args.extend(["-C".into(), cwd.clone()]);
        }
        Ok(cli::Command { bin: "copilot".into(), args, dir: cwd, stdin: String::new() })
    }
}

/// Applies offset and limit (limit <= 0: no limit).
pub(crate) fn page_of<T>(v: Vec<T>, limit: i64, offset: i64) -> Vec<T> {
    let it = v.into_iter().skip(offset.max(0) as usize);
    if limit > 0 { it.take(limit as usize).collect() } else { it.collect() }
}

/// Whether process pid exists (EPERM counts as dead, as Go's Signal(0) does).
#[cfg(unix)]
fn pid_alive(pid: i64) -> bool {
    pid > 0 && pid <= i32::MAX as i64 && unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
}

#[cfg(windows)]
fn pid_alive(pid: i64) -> bool {
    pid > 0
}

/// Maps the session id of each running Claude Code process to its pid, from
/// the <pid>.json files Claude keeps in ~/.claude/sessions.
/// ponytail: a reused pid reads as alive; compare procStart if that misleads.
fn claude_live(dir: &std::path::Path) -> std::collections::HashMap<String, i64> {
    #[derive(serde::Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Live {
        pid: i64,
        session_id: String,
    }
    let mut live = std::collections::HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return live };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Ok(data) = std::fs::read(&p) else { continue };
        let Ok(d) = serde_json::from_slice::<Live>(&data) else { continue };
        if !d.session_id.is_empty() && pid_alive(d.pid) {
            live.insert(d.session_id, d.pid);
        }
    }
    live
}

/// Maps each file held open by a process whose name contains comm to that
/// process's pid. Codex keeps the rollout of a loaded session open.
/// ponytail: Linux /proc only; elsewhere no session reads as active.
fn open_files(comm: &str) -> std::collections::HashMap<String, i64> {
    let mut open = std::collections::HashMap::new();
    let Ok(procs) = std::fs::read_dir("/proc") else { return open };
    for p in procs.flatten() {
        let name = p.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<i64>() else { continue };
        match std::fs::read_to_string(p.path().join("comm")) {
            Ok(c) if c.contains(comm) => {}
            _ => continue,
        }
        let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path()) {
                open.insert(target.to_string_lossy().into_owned(), pid);
            }
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_default() {
        let mut r = Registry::default();
        assert_eq!(r.default_name(), "");
        r.register(Arc::new(ClaudeProvider::with_dirs("/nonexistent".into(), "".into(), None)));
        r.register(Arc::new(CodexProvider::with_dir("/nonexistent".into(), None)));
        assert_eq!(r.default_name(), "claude");
        assert!(r.set_default("copilot").is_err());
        r.set_default("codex").unwrap();
        assert_eq!(r.default_name(), "codex");
    }

    #[test]
    fn claude_live_reads_running_sessions() {
        let d = tempfile::tempdir().unwrap();
        let me = std::process::id();
        std::fs::write(d.path().join("a.json"), format!(r#"{{"pid":{me},"sessionId":"live"}}"#)).unwrap();
        std::fs::write(d.path().join("b.json"), r#"{"pid":999999999,"sessionId":"dead"}"#).unwrap();
        std::fs::write(d.path().join("c.json"), "not json").unwrap();
        let live = claude_live(d.path());
        assert_eq!(live.len(), 1);
        assert_eq!(live["live"], me as i64);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_files_finds_own_handles() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().canonicalize().unwrap().join("rollout-x.jsonl");
        let _f = std::fs::File::create(&p).unwrap();
        let comm = std::fs::read_to_string("/proc/self/comm").unwrap();
        let open = open_files(comm.trim());
        assert_eq!(open.get(p.to_str().unwrap()), Some(&(std::process::id() as i64)));
    }
}
