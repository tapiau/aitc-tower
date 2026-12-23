//! Read-only access to the Copilot CLI's data in ~/.copilot. Never writes there.

use crate::paths;
use rusqlite::{Connection, OpenFlags, Row, params_from_iter, types::Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const STATUS_ACTIVE: &str = "active";
pub const STATUS_INACTIVE: &str = "inactive";
pub const STATUS_STALE: &str = "stale";
pub const STATUS_UNKNOWN: &str = "unknown";

pub const DEFAULT_CHRONOLOGY_LIMIT: i64 = 50;
pub const MAX_CHRONOLOGY_LIMIT: i64 = 200;
pub const MAX_QUERY_CHARS: usize = 200;
pub const DEFAULT_SEARCH: usize = 50;
pub const MAX_SEARCH_LIMIT: usize = 100;
const SEARCH_BUDGET: Duration = Duration::from_millis(750);
const PREVIEW_CHARS: usize = 200;

#[derive(Debug)]
pub enum Error {
    NotFound,
    FtsUnavailable,
    FtsTimeout,
    QueryRequired,
    QueryTooLong,
    Db(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::NotFound => "session not found",
            Error::FtsUnavailable => "fts_unavailable",
            Error::FtsTimeout => "fts_timeout",
            Error::QueryRequired => "q_required",
            Error::QueryTooLong => "q_too_long",
            Error::Db(e) => e,
        })
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A PR or issue linked to a session.
#[derive(Debug, Clone, Serialize)]
pub struct Ref {
    pub ref_type: String,
    pub ref_value: String,
}

/// A session card. agent, project_key and a live branch are filled by the API layer.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub repository: Option<String>,
    pub summary: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub host_type: Option<String>,
    pub status: String,
    pub pid: Option<i64>,
    pub turn_count: i64,
    pub has_refs: bool,
    pub refs: Vec<Ref>,
    pub agent: Option<String>,
    pub project_key: Option<String>,
    pub last_assistant_preview: String,
    /// The CLI that owns the session; the API fills it.
    pub provider: String,
}

/// A turn (kind "turn") or a file event (kind "file").
#[derive(Debug, Clone, Serialize, Default)]
pub struct ChronoItem {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_index: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user_message: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub assistant_response: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub timestamp: String,
    /// When the prompt was sent and when the reply finished (turns only).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub started_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ended_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub first_seen_at: String,
}

/// One page of merged turns and file events.
#[derive(Debug, Clone, Serialize, Default)]
pub struct ChronologyPage {
    pub chronology: Vec<ChronoItem>,
    pub has_more: bool,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Checkpoint {
    pub checkpoint_number: i64,
    pub title: String,
    pub overview: String,
    pub created_at: String,
}

/// A session card plus an HTML-safe snippet and bm25 rank (lower is better).
#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    #[serde(flatten)]
    pub session: Session,
    pub snippet: String,
    pub rank: f64,
}

/// A row of the CLI's data.db projects table.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub main_repo_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_opened_at: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    pub project_key: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
}

/// Dashboard counters.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub total_sessions: i64,
    pub total_turns: i64,
    pub recent_sessions: i64,
    pub active_sessions: i64,
}

/// One user message and when it was sent.
#[derive(Debug, Clone)]
pub struct Prompt {
    pub text: String,
    pub time: String,
}

/// A lean session row used for project membership and ordering.
#[derive(Debug, Clone, Default)]
pub struct SessionCwd {
    pub id: String,
    pub cwd: String,
    pub updated_at: String,
}

/// The subset of session-state/<id>/workspace.yaml that AiTC Tower uses.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub name: String,
    pub cwd: String,
    pub branch: String,
}

/// Reads the CLI's databases and session-state directory.
pub struct Store {
    pub session_store_db: PathBuf,
    pub data_db: PathBuf,
    pub state_dir: PathBuf,
    /// Reports whether a process with the given pid is running.
    pub alive: Box<dyn Fn(i64) -> bool + Send + Sync>,
}

/// Rejects ids that could escape the session-state directory.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', '\0']) && !id.contains("..")
}

/// Opens path read-only. A missing file yields None.
fn open_ro(path: &Path) -> Result<Option<Connection>> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Db(e.to_string())),
        Ok(_) => {}
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(Duration::from_millis(2000))?;
    Ok(Some(conn))
}

fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE name = ? AND type IN ('table','view')",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .is_ok_and(|n| n > 0)
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

fn opt_str(r: &Row, i: usize) -> rusqlite::Result<Option<String>> {
    r.get::<_, Option<String>>(i)
}

fn str_or_empty(r: &Row, i: usize) -> rusqlite::Result<String> {
    Ok(opt_str(r, i)?.unwrap_or_default())
}

fn preview(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= PREVIEW_CHARS {
        return s;
    }
    format!("{}…", crate::util::trunc_chars(&s, PREVIEW_CHARS))
}

const SESSION_SELECT: &str = "SELECT s.id, s.cwd, s.repository, s.branch, s.summary,
 CAST(s.created_at AS TEXT), CAST(s.updated_at AS TEXT), s.host_type,
 (SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id),
 (SELECT COUNT(*) FROM session_refs r WHERE r.session_id = s.id AND r.ref_type IN ('pr','issue')),
 (SELECT substr(t.assistant_response, 1, 2000) FROM turns t WHERE t.session_id = s.id ORDER BY t.turn_index DESC LIMIT 1)
 FROM sessions s";

const EXPECTED_SCHEMA: &[(&str, &[&str])] = &[
    ("sessions", &["id", "cwd", "repository", "branch", "summary", "created_at", "updated_at", "host_type"]),
    ("turns", &["session_id", "turn_index", "user_message", "assistant_response", "timestamp"]),
    ("checkpoints", &["session_id", "checkpoint_number", "title", "overview", "created_at"]),
    ("session_files", &["session_id", "file_path", "tool_name", "turn_index", "first_seen_at"]),
    ("session_refs", &["session_id", "ref_type", "ref_value", "turn_index", "created_at"]),
];

impl Store {
    /// A Store rooted at the current ~/.copilot.
    pub fn new() -> Store {
        Store {
            session_store_db: paths::session_store_db(),
            data_db: paths::data_db(),
            state_dir: paths::session_state_dir(),
            alive: Box::new(crate::util::process_alive),
        }
    }

    fn sessions_db(&self) -> Result<Option<Connection>> {
        open_ro(&self.session_store_db)
    }

    /// Sessions by updated_at DESC, optionally limited to cwd LIKE prefix%.
    /// Unused sessions (see unused_ids) are left out.
    pub fn list_sessions(&self, cwd_prefix: &str, limit: i64, offset: i64) -> Result<Vec<Session>> {
        let Some(db) = self.sessions_db()? else { return Ok(vec![]) };
        let limit = if limit <= 0 { 50 } else { limit };
        let (mut where_, mut args) = self.hide_unused();
        if !cwd_prefix.is_empty() {
            let esc = cwd_prefix.replace('\\', r"\\").replace('%', r"\%").replace('_', r"\_");
            where_ += r" AND s.cwd LIKE ? ESCAPE '\'";
            args.push(Value::Text(format!("{esc}%")));
        }
        self.load_sessions(&db, &where_, args, limit, offset.max(0))
    }

    /// Ids of inactive sessions Copilot created but never used: no
    /// events.jsonl. A `copilot -p` that fails early (bad agent, model…)
    /// leaves one behind.
    fn unused_ids(&self) -> Vec<String> {
        self.list_state_dirs()
            .into_iter()
            .filter(|id| !self.state_dir.join(id).join("events.jsonl").exists() && self.session_status(id).0 != STATUS_ACTIVE)
            .collect()
    }

    /// A WHERE clause (on alias s) without the unused sessions, unless they have turns.
    fn hide_unused(&self) -> (String, Vec<Value>) {
        let ids = self.unused_ids();
        let sql = format!(
            " WHERE (s.id NOT IN ({}) OR EXISTS (SELECT 1 FROM turns t WHERE t.session_id = s.id))",
            placeholders(ids.len())
        );
        (sql, ids.into_iter().map(Value::Text).collect())
    }

    /// One session or Error::NotFound.
    pub fn get_session(&self, id: &str) -> Result<Session> {
        if !valid_session_id(id) {
            return Err(Error::NotFound);
        }
        let Some(db) = self.sessions_db()? else { return Err(Error::NotFound) };
        self.load_sessions(&db, " WHERE s.id = ?", vec![Value::Text(id.into())], 1, 0)?
            .into_iter()
            .next()
            .ok_or(Error::NotFound)
    }

    /// Every session with a live lock file.
    pub fn active_sessions(&self) -> Result<Vec<Session>> {
        let ids: Vec<String> =
            self.list_state_dirs().into_iter().filter(|id| self.session_status(id).0 == STATUS_ACTIVE).collect();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let Some(db) = self.sessions_db()? else { return Ok(vec![]) };
        let w = format!(" WHERE s.id IN ({})", placeholders(ids.len()));
        self.load_sessions(&db, &w, ids.into_iter().map(Value::Text).collect(), -1, 0)
    }

    fn load_sessions(&self, db: &Connection, where_: &str, mut args: Vec<Value>, limit: i64, offset: i64) -> Result<Vec<Session>> {
        args.push(Value::Integer(limit));
        args.push(Value::Integer(offset));
        let sql = format!("{SESSION_SELECT}{where_} ORDER BY s.updated_at DESC LIMIT ? OFFSET ?");
        let mut stmt = db.prepare(&sql)?;
        let mut out: Vec<Session> = stmt
            .query_map(params_from_iter(args), |r| {
                let ref_count: i64 = r.get(9)?;
                Ok(Session {
                    id: r.get(0)?,
                    cwd: str_or_empty(r, 1)?,
                    repository: opt_str(r, 2)?,
                    branch: opt_str(r, 3)?,
                    summary: opt_str(r, 4)?,
                    created_at: str_or_empty(r, 5)?,
                    updated_at: str_or_empty(r, 6)?,
                    host_type: opt_str(r, 7)?,
                    turn_count: r.get(8)?,
                    has_refs: ref_count > 0,
                    last_assistant_preview: preview(&str_or_empty(r, 10)?),
                    ..Default::default()
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        self.attach_refs(db, &mut out)?;
        for s in &mut out {
            self.apply_state(s);
        }
        Ok(out)
    }

    fn attach_refs(&self, db: &Connection, out: &mut [Session]) -> Result<()> {
        let ids: Vec<String> = out.iter().filter(|s| s.has_refs).map(|s| s.id.clone()).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let idx: HashMap<String, usize> = out.iter().enumerate().map(|(i, s)| (s.id.clone(), i)).collect();
        let sql = format!(
            "SELECT session_id, ref_type, ref_value FROM session_refs
 WHERE ref_type IN ('pr','issue') AND session_id IN ({}) ORDER BY created_at, rowid",
            placeholders(ids.len())
        );
        let mut stmt = db.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(ids), |r| {
            Ok((r.get::<_, String>(0)?, Ref { ref_type: str_or_empty(r, 1)?, ref_value: str_or_empty(r, 2)? }))
        })?;
        for row in rows {
            let (sid, rf) = row?;
            if let Some(&i) = idx.get(&sid) {
                out[i].refs.push(rf);
            }
        }
        Ok(())
    }

    /// Overlays workspace.yaml values, status and the derived name.
    fn apply_state(&self, s: &mut Session) {
        let ws = self.read_workspace(&s.id);
        if let Some(ws) = &ws {
            if !ws.cwd.is_empty() {
                s.cwd = ws.cwd.clone();
            }
            if !ws.branch.is_empty() {
                s.branch = Some(ws.branch.clone());
            }
        }
        s.name = match (&ws, &s.summary) {
            (Some(ws), _) if !ws.name.is_empty() => ws.name.clone(),
            (_, Some(sum)) if !sum.is_empty() => sum.clone(),
            _ => s.id.chars().take(8).collect(),
        };
        let (st, pid) = self.session_status(&s.id);
        s.status = st.into();
        if pid > 0 {
            s.pid = Some(pid);
        }
    }

    /// id, cwd (workspace.yaml overrides the DB value) and updated_at of
    /// sessions by updated_at DESC; limit <= 0 means all.
    pub fn session_cwds(&self, limit: i64) -> Result<Vec<SessionCwd>> {
        let Some(db) = self.sessions_db()? else { return Ok(vec![]) };
        let limit = if limit <= 0 { -1 } else { limit };
        let (where_, mut args) = self.hide_unused();
        args.push(Value::Integer(limit));
        let sql = format!("SELECT s.id, s.cwd, CAST(s.updated_at AS TEXT) FROM sessions s{where_} ORDER BY s.updated_at DESC LIMIT ?");
        let mut stmt = db.prepare(&sql)?;
        let rows: Vec<SessionCwd> = stmt
            .query_map(params_from_iter(args), |r| Ok(SessionCwd { id: r.get(0)?, cwd: str_or_empty(r, 1)?, updated_at: str_or_empty(r, 2)? }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .map(|mut c| {
                if let Some(ws) = self.read_workspace(&c.id).filter(|w| !w.cwd.is_empty()) {
                    c.cwd = ws.cwd;
                }
                c
            })
            .collect())
    }

    /// Turns with turn_index > cursor (None = from the start), merged with
    /// file events. Unknown sessions yield an empty page.
    pub fn chronology(&self, id: &str, cursor: Option<i64>, limit: i64) -> Result<ChronologyPage> {
        let mut page = ChronologyPage::default();
        if !valid_session_id(id) {
            return Ok(page);
        }
        let limit = if limit <= 0 { DEFAULT_CHRONOLOGY_LIMIT } else { limit.min(MAX_CHRONOLOGY_LIMIT) };
        let Some(db) = self.sessions_db()? else { return Ok(page) };
        let after = cursor.unwrap_or(-(1 << 31));
        let mut stmt = db.prepare(
            "SELECT turn_index, user_message, assistant_response, CAST(timestamp AS TEXT)
 FROM turns WHERE session_id = ? AND turn_index > ? ORDER BY turn_index LIMIT ?",
        )?;
        let mut turns: Vec<ChronoItem> = stmt
            .query_map(rusqlite::params![id, after, limit + 1], |r| {
                Ok(ChronoItem {
                    kind: "turn".into(),
                    turn_index: Some(r.get(0)?),
                    user_message: str_or_empty(r, 1)?,
                    assistant_response: str_or_empty(r, 2)?,
                    timestamp: str_or_empty(r, 3)?,
                    ..Default::default()
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        page.has_more = turns.len() as i64 > limit;
        if page.has_more {
            turns.truncate(limit as usize);
        }
        self.fill_turn_times(id, &mut turns);
        // Non-final pages only take files inside (cursor, lastTurn]; the final
        // page takes everything after the cursor, including NULL turns.
        let mut q = String::from(
            "SELECT file_path, tool_name, turn_index, CAST(first_seen_at AS TEXT) FROM session_files
 WHERE session_id = ? AND (turn_index > ?",
        );
        let mut args = vec![Value::Text(id.into()), Value::Integer(after)];
        let last = turns.last().and_then(|t| t.turn_index);
        if page.has_more {
            q.push_str(" AND turn_index <= ?)");
            args.push(Value::Integer(last.unwrap_or(after)));
        } else {
            q.push_str(" OR turn_index IS NULL)");
        }
        q.push_str(" ORDER BY turn_index IS NULL, turn_index, first_seen_at, rowid");
        let mut stmt = db.prepare(&q)?;
        let files: Vec<ChronoItem> = stmt
            .query_map(params_from_iter(args), |r| {
                Ok(ChronoItem {
                    kind: "file".into(),
                    file_path: str_or_empty(r, 0)?,
                    tool_name: str_or_empty(r, 1)?,
                    turn_index: r.get(2)?,
                    first_seen_at: str_or_empty(r, 3)?,
                    ..Default::default()
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut files = files.into_iter().peekable();
        for t in turns {
            let ti = t.turn_index.unwrap_or(0);
            page.chronology.push(t);
            while let Some(f) = files.next_if(|f| f.turn_index.is_some_and(|x| x <= ti)) {
                page.chronology.push(f);
            }
        }
        page.chronology.extend(files);
        if page.has_more {
            page.next_cursor = last;
        }
        Ok(page)
    }

    /// The session's checkpoints in order.
    pub fn checkpoints(&self, id: &str) -> Result<Vec<Checkpoint>> {
        if !valid_session_id(id) {
            return Ok(vec![]);
        }
        let Some(db) = self.sessions_db()? else { return Ok(vec![]) };
        let mut stmt = db.prepare(
            "SELECT checkpoint_number, title, overview, CAST(created_at AS TEXT)
 FROM checkpoints WHERE session_id = ? ORDER BY checkpoint_number",
        )?;
        let out = stmt
            .query_map([id], |r| {
                Ok(Checkpoint {
                    checkpoint_number: r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    title: str_or_empty(r, 1)?,
                    overview: str_or_empty(r, 2)?,
                    created_at: str_or_empty(r, 3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Every non-empty user message in the Copilot store.
    pub fn prompts(&self) -> Result<Vec<Prompt>> {
        let Some(db) = self.sessions_db()? else { return Ok(vec![]) };
        let mut stmt = db.prepare("SELECT user_message, CAST(timestamp AS TEXT) FROM turns WHERE user_message != ''")?;
        let out = stmt
            .query_map([], |r| Ok(Prompt { text: r.get(0)?, time: str_or_empty(r, 1)? }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// The CLI's projects; a missing data.db or table yields none.
    pub fn projects(&self) -> Result<Vec<Project>> {
        let Some(db) = open_ro(&self.data_db)? else { return Ok(vec![]) };
        if !table_exists(&db, "projects") {
            return Ok(vec![]);
        }
        let mut stmt = db.prepare(
            "SELECT id, name, main_repo_path, github_owner, github_repo,
 CAST(created_at AS TEXT), CAST(last_opened_at AS TEXT) FROM projects",
        )?;
        let out = stmt
            .query_map([], |r| {
                Ok(Project {
                    id: str_or_empty(r, 0)?,
                    name: str_or_empty(r, 1)?,
                    main_repo_path: str_or_empty(r, 2)?,
                    github_owner: opt_str(r, 3)?,
                    github_repo: opt_str(r, 4)?,
                    created_at: str_or_empty(r, 5)?,
                    last_opened_at: opt_str(r, 6)?,
                    ..Default::default()
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Counts sessions, turns, sessions updated in the last 7 days and live sessions.
    pub fn stats(&self) -> Result<Stats> {
        let active = self.list_state_dirs().iter().filter(|id| self.session_status(id).0 == STATUS_ACTIVE).count();
        let mut st = Stats { active_sessions: active as i64, ..Default::default() };
        let Some(db) = self.sessions_db()? else { return Ok(st) };
        let (a, b, c) = db.query_row(
            "SELECT (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM turns),
 (SELECT COUNT(*) FROM sessions WHERE updated_at > datetime('now','-7 days'))",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        (st.total_sessions, st.total_turns, st.recent_sessions) = (a, b, c);
        Ok(st)
    }

    /// Whether the FTS5 search_index table exists.
    pub fn search_available(&self) -> bool {
        matches!(self.sessions_db(), Ok(Some(db)) if table_exists(&db, "search_index"))
    }

    /// A phrase query over conversation turns, one result per session.
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<SearchResult>> {
        let q = q.trim();
        if q.is_empty() {
            return Err(Error::QueryRequired);
        }
        if q.chars().count() > MAX_QUERY_CHARS {
            return Err(Error::QueryTooLong);
        }
        let limit = if limit == 0 { DEFAULT_SEARCH } else { limit.min(MAX_SEARCH_LIMIT) };
        let Some(db) = self.sessions_db()? else { return Err(Error::FtsUnavailable) };
        let deadline = Instant::now() + SEARCH_BUDGET;
        db.progress_handler(1000, Some(move || Instant::now() > deadline));
        let map_err = |e: rusqlite::Error| {
            let msg = e.to_string();
            if Instant::now() > deadline || msg.contains("interrupt") {
                Error::FtsTimeout
            } else if msg.contains("no such table") {
                Error::FtsUnavailable
            } else {
                Error::Db(msg)
            }
        };
        if !table_exists(&db, "search_index") {
            return Err(if Instant::now() > deadline { Error::FtsTimeout } else { Error::FtsUnavailable });
        }
        let (open, close) = (sentinel(), sentinel());
        let phrase = format!("\"{}\"", q.replace('"', "\"\""));
        let mut stmt = db
            .prepare(
                "SELECT session_id, snippet(search_index, 0, ?, ?, '…', 12), bm25(search_index)
 FROM search_index WHERE search_index MATCH ? AND source_type = 'turn' ORDER BY bm25(search_index) LIMIT ?",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(rusqlite::params![open, close, phrase, (limit * 5) as i64], |r| {
                Ok((r.get::<_, String>(0)?, str_or_empty(r, 1)?, r.get::<_, f64>(2)?))
            })
            .map_err(map_err)?;
        let mut hits = vec![];
        let mut seen = HashSet::new();
        for row in rows {
            let (id, snip, rank) = row.map_err(map_err)?;
            if seen.insert(id.clone()) {
                let snip = crate::util::html_escape(&snip).replace(&open, "<mark>").replace(&close, "</mark>");
                hits.push((id, snip, rank));
            }
        }
        drop(stmt);
        if hits.is_empty() {
            return Ok(vec![]);
        }
        let w = format!(" WHERE s.id IN ({})", placeholders(hits.len()));
        let args = hits.iter().map(|h| Value::Text(h.0.clone())).collect();
        let sessions = self.load_sessions(&db, &w, args, -1, 0).map_err(|e| match e {
            Error::Db(m) if Instant::now() > deadline || m.contains("interrupt") => Error::FtsTimeout,
            e => e,
        })?;
        let mut by_id: BTreeMap<String, Session> = sessions.into_iter().map(|s| (s.id.clone(), s)).collect();
        Ok(hits
            .into_iter()
            .filter_map(|(id, snippet, rank)| by_id.remove(&id).map(|session| SearchResult { session, snippet, rank }))
            .take(limit)
            .collect())
    }

    /// Logs missing tables/columns in session-store.db and returns the problems found.
    pub fn self_check(&self) -> Vec<String> {
        let mut problems = vec![];
        match self.sessions_db() {
            Err(e) => problems.push(format!("cannot open session-store.db: {e}")),
            Ok(None) => problems.push("session-store.db not found".into()),
            Ok(Some(db)) => {
                for (table, cols) in EXPECTED_SCHEMA {
                    let have: HashSet<String> = db
                        .prepare("SELECT name FROM pragma_table_info(?)")
                        .and_then(|mut s| s.query_map([table], |r| r.get(0))?.collect())
                        .unwrap_or_default();
                    if have.is_empty() {
                        problems.push(format!("missing table {table}"));
                        continue;
                    }
                    for c in *cols {
                        if !have.contains(*c) {
                            problems.push(format!("missing column {table}.{c}"));
                        }
                    }
                }
            }
        }
        for p in &problems {
            eprintln!("warning: session-store schema check: {p}");
        }
        problems
    }

    /// The parsed workspace.yaml; missing or invalid yields None.
    pub fn read_workspace(&self, id: &str) -> Option<Workspace> {
        if !valid_session_id(id) {
            return None;
        }
        let data = std::fs::read(self.state_dir.join(id).join("workspace.yaml")).ok()?;
        serde_yaml::from_slice(&data).ok()
    }

    /// Inspects inuse.<pid>.lock files. pid is the live process when active, or
    /// the first lock's pid when stale; 0 otherwise.
    pub fn session_status(&self, id: &str) -> (&'static str, i64) {
        if !valid_session_id(id) {
            return (STATUS_UNKNOWN, 0);
        }
        let dir = self.state_dir.join(id);
        let Ok(entries) = std::fs::read_dir(&dir) else { return (STATUS_UNKNOWN, 0) };
        let mut stale = None;
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) || !name.starts_with("inuse.") || !name.ends_with(".lock") {
                continue;
            }
            let pid = lock_pid(&dir.join(&name), &name);
            if pid > 0 && (self.alive)(pid) {
                return (STATUS_ACTIVE, pid);
            }
            stale.get_or_insert(pid);
        }
        match stale {
            Some(pid) => (STATUS_STALE, pid),
            None => (STATUS_INACTIVE, 0),
        }
    }

    /// A turn's timestamp is when its reply was stored; the prompt's send time
    /// is the latest matching user.message in events.jsonl before that.
    // ponytail: reads the whole events.jsonl per page; index it if long sessions get slow.
    fn fill_turn_times(&self, id: &str, turns: &mut [ChronoItem]) {
        #[derive(Deserialize)]
        struct Ev {
            timestamp: String,
            data: EvData,
        }
        #[derive(Deserialize)]
        struct EvData {
            content: String,
        }
        let prompts: Vec<Ev> = std::fs::read_to_string(self.state_dir.join(id).join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with(r#"{"type":"user.message""#))
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        for t in turns {
            t.ended_at = t.timestamp.clone();
            if let Some(e) = prompts.iter().rev().find(|e| e.data.content == t.user_message && e.timestamp <= t.timestamp) {
                t.started_at = e.timestamp.clone();
            }
        }
    }

    /// The ids of all session-state directories.
    pub fn list_state_dirs(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.state_dir) else { return vec![] };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| valid_session_id(n))
            .collect();
        ids.sort();
        ids
    }
}

/// The pid from the lock contents, falling back to the file name.
pub fn lock_pid(path: &Path, name: &str) -> i64 {
    if let Ok(data) = std::fs::read_to_string(path)
        && let Ok(p) = data.trim().parse::<i64>()
            && p > 0 {
                return p;
            }
    name.trim_start_matches("inuse.").trim_end_matches(".lock").parse().unwrap_or(0)
}

fn sentinel() -> String {
    format!("\u{2063}{}\u{2063}", crate::util::random_hex(8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Store) {
        let home = tempfile::tempdir().unwrap();
        let cop = home.path().join(".copilot");
        fs::create_dir_all(cop.join("session-state")).unwrap();
        let db = Connection::open(cop.join("session-store.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions(id TEXT PRIMARY KEY, cwd TEXT, repository TEXT, branch TEXT, summary TEXT, created_at TEXT, updated_at TEXT, host_type TEXT);
CREATE TABLE turns(session_id TEXT, turn_index INTEGER, user_message TEXT, assistant_response TEXT, timestamp TEXT);
CREATE TABLE checkpoints(session_id TEXT, checkpoint_number INTEGER, title TEXT, overview TEXT, created_at TEXT);
CREATE TABLE session_files(session_id TEXT, file_path TEXT, tool_name TEXT, turn_index INTEGER, first_seen_at TEXT);
CREATE TABLE session_refs(session_id TEXT, ref_type TEXT, ref_value TEXT, turn_index INTEGER, created_at TEXT);
CREATE VIRTUAL TABLE search_index USING fts5(content, session_id UNINDEXED, source_type UNINDEXED);
INSERT INTO sessions VALUES('aaaaaaaa-1','/w/foo','o/foo','main','Sum A',datetime('now','-1 day'),datetime('now','-1 hour'),'local');
INSERT INTO sessions VALUES('bbbbbbbb-2','/w/foo-bar',NULL,NULL,NULL,'2020-01-01 00:00:00','2020-01-02 00:00:00',NULL);
INSERT INTO checkpoints VALUES('aaaaaaaa-1',2,'t2','o2','x'),('aaaaaaaa-1',1,'t1','o1','x');
INSERT INTO session_refs VALUES('aaaaaaaa-1','pr','#1',0,'1'),('aaaaaaaa-1','commit','abc',0,'2'),('aaaaaaaa-1','issue','#9',1,'3');
INSERT INTO session_files VALUES('aaaaaaaa-1','a.go','edit',0,'1'),('aaaaaaaa-1','b.go','create',2,'2'),('aaaaaaaa-1','orph.go','edit',NULL,'3'),('aaaaaaaa-1','late.go','edit',9,'4');
INSERT INTO search_index VALUES('hello world <script>alert(1)</script> <mark>x</mark>','aaaaaaaa-1','turn');
INSERT INTO search_index VALUES('hello world again hello world','aaaaaaaa-1','turn');
INSERT INTO search_index VALUES('hello there','bbbbbbbb-2','turn');
INSERT INTO search_index VALUES('hello world file','bbbbbbbb-2','file');",
        )
        .unwrap();
        for i in 0..5 {
            let resp = if i == 4 { "word ".repeat(100) } else { format!("answer   {i}\n\nwith   spaces") };
            db.execute("INSERT INTO turns VALUES('aaaaaaaa-1',?,?,?,'ts')", rusqlite::params![i, format!("q{i}"), resp])
                .unwrap();
        }
        let st = Store {
            session_store_db: cop.join("session-store.db"),
            data_db: cop.join("data.db"),
            state_dir: cop.join("session-state"),
            alive: Box::new(|pid| pid == 4242),
        };
        (home, st)
    }

    #[test]
    fn list_and_get() {
        let (_h, st) = fixture();
        let got = st.list_sessions("", 50, 0).unwrap();
        assert_eq!(got.len(), 2);
        let a = &got[0];
        assert!(a.id == "aaaaaaaa-1" && a.turn_count == 5 && a.has_refs && a.refs.len() == 2 && a.name == "Sum A", "{a:?}");
        assert!(a.last_assistant_preview.ends_with('…') && !a.last_assistant_preview.contains("  "));
        assert!(got[1].name == "bbbbbbbb" && got[1].status == STATUS_UNKNOWN && !got[1].has_refs);
        assert_eq!(st.list_sessions("/w/foo", 50, 0).unwrap().len(), 2);
        assert_eq!(st.list_sessions("/w/foo-", 50, 0).unwrap().len(), 1);
        let off = st.list_sessions("", 1, 1).unwrap();
        assert!(off.len() == 1 && off[0].id == "bbbbbbbb-2");
        assert!(matches!(st.get_session("nope"), Err(Error::NotFound)));
        assert!(matches!(st.get_session("../x"), Err(Error::NotFound)));
        let s = st.stats().unwrap();
        assert!(s.total_sessions == 2 && s.total_turns == 5 && s.recent_sessions == 1, "{s:?}");
    }

    #[test]
    fn unused_sessions_hidden() {
        let (_h, st) = fixture();
        let dir = st.state_dir.join("bbbbbbbb-2");
        fs::create_dir_all(&dir).unwrap();
        let ids = |st: &Store| st.list_sessions("", 50, 0).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(&st), ["aaaaaaaa-1"]);
        assert_eq!(st.session_cwds(0).unwrap().len(), 1);
        fs::write(dir.join("inuse.4242.lock"), "4242").unwrap();
        assert_eq!(ids(&st).len(), 2, "active stays visible");
        fs::remove_file(dir.join("inuse.4242.lock")).unwrap();
        fs::write(dir.join("events.jsonl"), "{}").unwrap();
        assert_eq!(ids(&st).len(), 2, "used");
        fs::create_dir_all(st.state_dir.join("aaaaaaaa-1")).unwrap();
        assert_eq!(ids(&st).len(), 2, "turns keep a session without events.jsonl");
    }

    #[test]
    fn status_and_workspace() {
        let (_h, st) = fixture();
        let id = "aaaaaaaa-1";
        let dir = st.state_dir.join(id);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(st.session_status(id).0, STATUS_INACTIVE);
        fs::write(dir.join("inuse.1.lock"), "1").unwrap();
        assert_eq!(st.session_status(id), (STATUS_STALE, 1));
        fs::write(dir.join("inuse.4242.lock"), "4242\n").unwrap();
        assert_eq!(st.session_status(id), (STATUS_ACTIVE, 4242));
        fs::write(dir.join("workspace.yaml"), "name: WS\ncwd: /other\nbranch: dev\n").unwrap();
        let s = st.get_session(id).unwrap();
        assert!(s.name == "WS" && s.cwd == "/other" && s.branch.as_deref() == Some("dev") && s.pid == Some(4242));
        assert_eq!(st.active_sessions().unwrap().len(), 1);
        fs::write(dir.join("workspace.yaml"), ":\n\t- bad").unwrap();
        assert!(st.read_workspace(id).is_none());
        assert_eq!(st.list_state_dirs().len(), 1);
    }

    #[test]
    fn chronology_pages() {
        let (_h, st) = fixture();
        let id = "aaaaaaaa-1";
        fs::create_dir_all(st.state_dir.join(id)).unwrap();
        let ev = |ts: &str, c: &str| format!(r#"{{"type":"user.message","data":{{"content":"{c}"}},"timestamp":"{ts}"}}"#);
        fs::write(st.state_dir.join(id).join("events.jsonl"), [ev("t0", "q1"), ev("t1", "q1"), ev("tz", "q1")].join("\n")).unwrap();
        let p = st.chronology(id, None, 3).unwrap();
        assert!(p.has_more && p.next_cursor == Some(2));
        let t1 = p.chronology.iter().find(|it| it.turn_index == Some(1)).unwrap();
        assert!(t1.started_at == "t1" && t1.ended_at == "ts", "latest prompt before the reply: {t1:?}");
        assert!(p.chronology[0].started_at.is_empty(), "no matching prompt");
        let seq: Vec<String> = p
            .chronology
            .iter()
            .map(|it| if it.kind == "file" { format!("file:{}", it.file_path) } else { format!("turn:{}", it.turn_index.unwrap()) })
            .collect();
        assert_eq!(seq.join(","), "turn:0,file:a.go,turn:1,turn:2,file:b.go");
        let p = st.chronology(id, Some(2), 200).unwrap();
        let seq: Vec<String> = p.chronology.iter().map(|it| format!("{}:{}", it.kind, it.file_path)).collect();
        assert!(!p.has_more && p.next_cursor.is_none());
        assert_eq!(seq.join(","), "turn:,turn:,file:late.go,file:orph.go");
        let cps = st.checkpoints(id).unwrap();
        assert!(cps.len() == 2 && cps[0].checkpoint_number == 1);
    }

    #[test]
    fn search() {
        let (_h, st) = fixture();
        assert!(st.search_available());
        let res = st.search("hello world", 10).unwrap();
        assert!(res.len() == 1 && res[0].session.id == "aaaaaaaa-1");
        assert!(res[0].snippet.contains("<mark>hello"), "{}", res[0].snippet);
        let res = st.search("<script>alert", 10).unwrap();
        assert!(res.len() == 1 && !res[0].snippet.contains("<script>") && res[0].snippet.contains("&lt;"));
        for q in ["hello NEAR(a b)", "hel*", "\"", "a\" OR \"b"] {
            st.search(q, 10).unwrap_or_else(|e| panic!("{q}: {e}"));
        }
        assert!(matches!(st.search("  ", 10), Err(Error::QueryRequired)));
        assert!(matches!(st.search(&"a".repeat(201), 10), Err(Error::QueryTooLong)));
    }

    #[test]
    fn missing_files_and_self_check() {
        let home = tempfile::tempdir().unwrap();
        let cop = home.path().join(".copilot");
        let st = Store {
            session_store_db: cop.join("session-store.db"),
            data_db: cop.join("data.db"),
            state_dir: cop.join("session-state"),
            alive: Box::new(|_| false),
        };
        assert!(st.list_sessions("", 10, 0).unwrap().is_empty());
        assert!(matches!(st.search("x", 10), Err(Error::FtsUnavailable)));
        assert!(st.projects().unwrap().is_empty());
        assert_eq!(st.stats().unwrap().total_sessions, 0);
        assert!(!st.self_check().is_empty());
    }

    #[test]
    fn projects_and_schema_check() {
        let (_h, st) = fixture();
        let db = Connection::open(&st.data_db).unwrap();
        db.execute_batch(
            "CREATE TABLE projects(id TEXT, name TEXT, main_repo_path TEXT, github_owner TEXT, github_repo TEXT, created_at TEXT, last_opened_at TEXT);
INSERT INTO projects VALUES('1','foo','/w/foo','me',NULL,'c',NULL);",
        )
        .unwrap();
        let ps = st.projects().unwrap();
        assert!(ps.len() == 1 && ps[0].github_owner.as_deref() == Some("me") && ps[0].github_repo.is_none());
        assert!(st.self_check().is_empty());
    }

    #[test]
    fn session_ids_and_prompts() {
        for (id, want) in [("abc-1", true), ("", false), ("a/b", false), ("..", false), ("a..b", false), ("a\\b", false)] {
            assert_eq!(valid_session_id(id), want, "{id}");
        }
        let (_h, st) = fixture();
        let p = st.prompts().unwrap();
        assert!(p.len() == 5 && p[0].text == "q0" && p[0].time == "ts");
    }
}
