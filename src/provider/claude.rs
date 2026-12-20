//! Claude Code: ~/.claude/projects/<dir>/<id>.jsonl.

use super::metacache::{FileRef, MetaCache, SessionMeta, find_session, page_metas, read_json_lines};
use super::{Provider, Result, Session, Turn};
use crate::cli;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Invalidates the on-disk cache: bump it whenever the parser changes what it extracts.
const CACHE_VERSION: i64 = 2;
/// Go's zero time as a Unix timestamp, for lines without a timestamp.
const ZERO_UNIX: i64 = -62_135_596_800;
/// The values `claude --effort` accepts.
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Pick the lines read_session uses; the rest (request blobs, attachments,
/// snapshots) is most of a file and is never decoded.
const MARKERS: &[&str] = &[r#""type":"user""#, r#""type":"assistant""#, r#""aiTitle""#, r#""customTitle""#];

pub struct ClaudeProvider {
    projects_dir: PathBuf,
    /// ~/.claude/sessions: <pid>.json of running sessions.
    live_dir: PathBuf,
    meta: MetaCache,
}

/// One parsed session file.
#[derive(Default)]
struct SessionFile {
    cwd: String,
    title: String,
    /// Set by `claude --name` or /rename; beats the AI title.
    custom_title: String,
    turns: Vec<(String, String, i64)>, // role, text, unix timestamp
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Line {
    #[serde(rename = "type")]
    typ: String,
    timestamp: Option<String>,
    cwd: String,
    #[serde(rename = "aiTitle")]
    ai_title: String,
    #[serde(rename = "customTitle")]
    custom_title: String,
    message: Message,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Message {
    content: Value,
}

impl ClaudeProvider {
    pub fn new() -> Self {
        let home = crate::paths::home();
        Self::with_dirs(
            home.join(".claude/projects"),
            home.join(".claude/sessions"),
            Some(crate::paths::app_dir().join("claude-sessions-cache.json")),
        )
    }

    pub fn with_dirs(projects_dir: PathBuf, live_dir: PathBuf, cache: Option<PathBuf>) -> Self {
        Self { projects_dir, live_dir, meta: MetaCache::new(cache, CACHE_VERSION) }
    }

    /// Where session files change; the live-update watcher follows it.
    pub fn watch_dir(&self) -> PathBuf {
        self.projects_dir.clone()
    }

    /// ~/.claude/projects/<dir>/<id>.jsonl. Deeper files
    /// (<id>/subagents/*.jsonl) belong to their parent session and are skipped.
    fn list_session_files(&self) -> Vec<SessionMeta> {
        let mut files = vec![];
        for dir in std::fs::read_dir(&self.projects_dir).into_iter().flatten().flatten() {
            if !dir.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                let p = f.path();
                if f.file_type().is_ok_and(|t| !t.is_dir()) && p.extension().is_some_and(|x| x == "jsonl") {
                    files.extend(FileRef::stat(p));
                }
            }
        }
        self.meta.scan(files, read_meta)
    }

    fn find(&self, id: &str) -> Result<SessionMeta> {
        find_session(self.list_session_files(), id)
    }

    fn live(&self) -> std::collections::HashMap<String, i64> {
        if self.live_dir.as_os_str().is_empty() { Default::default() } else { super::claude_live(&self.live_dir) }
    }
}

fn unix(t: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(t, 0).unwrap_or_default()
}

fn read_meta(f: &FileRef) -> std::io::Result<SessionMeta> {
    let s = read_session(&f.path)?;
    let mut m = SessionMeta {
        path: f.path.to_string_lossy().into_owned(),
        session_id: f.path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        cwd: s.cwd,
        title: if s.custom_title.is_empty() { s.title } else { s.custom_title },
        created: f.modified,
        updated: f.modified,
        turn_count: s.turns.len() as i64,
        ..Default::default()
    };
    if let (Some(first), Some(last)) = (s.turns.first(), s.turns.last()) {
        m.created = unix(first.2);
        m.updated = unix(last.2);
    }
    if let Some(t) = s.turns.iter().find(|t| t.0 == "user") {
        m.summary = crate::util::trunc_chars(&t.1, 200);
    }
    Ok(m)
}

fn read_session(path: &Path) -> std::io::Result<SessionFile> {
    let mut f = SessionFile::default();
    read_json_lines(path, MARKERS, |line| {
        let Ok(l) = serde_json::from_slice::<Line>(line) else { return };
        let ts = match l.timestamp.as_deref() {
            None => ZERO_UNIX,
            Some(s) => match DateTime::parse_from_rfc3339(s) {
                Ok(t) => t.timestamp(),
                Err(_) => return, // Go rejects the whole line
            },
        };
        if f.cwd.is_empty() && !l.cwd.is_empty() {
            f.cwd = l.cwd;
        }
        if !l.ai_title.is_empty() {
            f.title = l.ai_title; // last one wins
        }
        if !l.custom_title.is_empty() {
            f.custom_title = l.custom_title;
        }
        if l.typ != "user" && l.typ != "assistant" {
            return;
        }
        let text = text_of(&l.message.content);
        if !text.is_empty() {
            f.turns.push((l.typ, text, ts)); // empty: tool calls/results, thinking
        }
    })?;
    Ok(f)
}

/// The text of message.content: a string or a list of blocks.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

impl Provider for ClaudeProvider {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn list_sessions(&self, cwd_prefix: &str, limit: i64, offset: i64) -> Result<Vec<Session>> {
        Ok(page_metas(self.list_session_files(), "claude", &self.live(), cwd_prefix, limit, offset))
    }

    fn get_session(&self, id: &str) -> Result<Session> {
        Ok(self.find(id)?.to_session("claude", &self.live()))
    }

    /// Reads only the one session file; the cache says where it is.
    fn get_turns(&self, id: &str, limit: i64, offset: i64) -> Result<Vec<Turn>> {
        let m = self.find(id)?;
        let f = read_session(Path::new(&m.path)).map_err(|e| e.to_string())?;
        let turns = f
            .turns
            .into_iter()
            .enumerate()
            .map(|(i, (role, content, ts))| Turn { index: i as i64, role, content, timestamp: crate::util::rfc3339(unix(ts)) })
            .collect();
        Ok(super::page_of(turns, limit, offset))
    }

    /// Runs `claude -p` with the prompt on stdin. A resume runs in o.cwd, else
    /// the session's cwd; Claude finds the session from any directory and
    /// works in the process cwd. Like copilot's --allow-all, tools run without
    /// asking; plan mode maps to --permission-mode plan.
    /// ponytail: model, agent and MCP options come from Copilot's lists and are
    /// not passed; map them per provider when the UI offers Claude's own lists.
    fn prompt_command(&self, o: &cli::Options) -> Result<cli::Command> {
        let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"].map(String::from).to_vec();
        let mut dir = o.cwd.clone();
        if !o.session_id.is_empty() {
            let m = self.find(&o.session_id)?;
            if dir.is_empty() {
                dir = m.cwd;
            }
            if dir.is_empty() {
                return Err(format!("claude session {} has no working directory", o.session_id));
            }
            args.extend(["--resume".into(), o.session_id.clone()]);
        } else if !o.name.is_empty() {
            args.extend(["--name".into(), o.name.clone()]);
        }
        let mode = if o.mode == "plan" { "plan" } else { "bypassPermissions" };
        args.extend(["--permission-mode".into(), mode.into()]);
        if EFFORTS.contains(&o.effort.as_str()) {
            args.extend(["--effort".into(), o.effort.clone()]);
        }
        Ok(cli::Command { bin: "claude".into(), args, dir, stdin: o.prompt.clone() })
    }

    /// Opens the session in interactive claude, in cwd or its own.
    fn resume_command(&self, id: &str, cwd: &str) -> Result<cli::Command> {
        let m = self.find(id)?;
        let dir = if cwd.is_empty() { m.cwd } else { cwd.into() };
        Ok(cli::Command { bin: "claude".into(), args: vec!["--resume".into(), id.into()], dir, stdin: String::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Lines copied (trimmed) from a real Claude Code session file. Keep this in
    // step with ~/.claude/projects/*/*.jsonl.
    pub const FIXTURE: &str = r#"{"type":"permission-mode","permissionMode":"auto","sessionId":"s1"}
{"type":"file-history-snapshot","messageId":"m0","snapshot":{"trackedFileBackups":{}}}
{"type":"user","message":{"role":"user","content":"start the app"},"timestamp":"2026-12-19T13:44:42.191Z","cwd":"/work/aitc-tower","gitBranch":"main","sessionId":"s1"}
{"type":"attachment","attachment":{"type":"skill_listing"},"timestamp":"2026-12-19T13:44:43.000Z","cwd":"/work/aitc-tower","sessionId":"s1"}
{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":""},{"type":"tool_use","id":"t1","name":"Bash","input":{}}]},"timestamp":"2026-12-19T13:44:50.000Z","cwd":"/work/aitc-tower","sessionId":"s1"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]},"timestamp":"2026-12-19T13:44:51.000Z","cwd":"/work/aitc-tower","sessionId":"s1"}
{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Fixed."},{"type":"text","text":"Restart it."}]},"timestamp":"2026-12-19T13:45:00.000Z","cwd":"/work/aitc-tower","sessionId":"s1"}
{"type":"system","subtype":"turn_duration","timestamp":"2026-12-19T13:45:01.000Z","cwd":"/work/aitc-tower","sessionId":"s1"}
{"type":"ai-title","aiTitle":"First title","sessionId":"s1"}
{"type":"ai-title","aiTitle":"Start app","sessionId":"s1"}
not json
"#;

    fn write_session(projects: &Path, dir: &str, id: &str, body: &str) {
        let p = projects.join(dir);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join(format!("{id}.jsonl")), body).unwrap();
    }

    fn line(typ: &str, ts: &str, cwd: &str, content: Value) -> String {
        format!("{}\n", json!({"type": typ, "timestamp": ts, "cwd": cwd, "message": {"role": typ, "content": content}}))
    }

    fn provider(dir: &Path) -> ClaudeProvider {
        ClaudeProvider::with_dirs(dir.into(), PathBuf::new(), None)
    }

    #[test]
    fn list_sessions_real_format() {
        let d = tempfile::tempdir().unwrap();
        write_session(d.path(), "-work-aitc-tower", "s1", FIXTURE);
        let p = provider(d.path());
        let list = p.list_sessions("", 10, 0).unwrap();
        assert_eq!(list.len(), 1);
        let want = Session {
            id: "s1".into(),
            provider: "claude".into(),
            name: "Start app".into(),
            cwd: "/work/aitc-tower".into(),
            summary: Some("start the app".into()),
            created_at: "2026-12-19T13:44:42Z".into(),
            updated_at: "2026-12-19T13:45:00Z".into(),
            turn_count: 2,
            status: "inactive".into(),
            pid: 0,
        };
        assert_eq!(list[0], want);
        let turns = p.get_turns("s1", 0, 0).unwrap();
        assert_eq!(turns.len(), 2);
        assert!(turns[0].role == "user" && turns[0].content == "start the app" && turns[0].timestamp == "2026-12-19T13:44:42Z");
        assert!(turns[1].role == "assistant" && turns[1].content == "Fixed.\nRestart it." && turns[1].index == 1);
        assert_eq!(p.get_session("s1").unwrap().cwd, "/work/aitc-tower");
    }

    #[test]
    fn name_fallback_long_lines_and_unicode() {
        let d = tempfile::tempdir().unwrap();
        write_session(d.path(), "d", "prompt", &line("user", "2026-12-19T10:00:00Z", "/w", json!("fix the bug")));
        write_session(d.path(), "d", "empty", "{\"type\":\"permission-mode\",\"sessionId\":\"empty\"}\n");
        let blob = format!("{{\"type\":\"api-request-blob\",\"body\":\"{}\"}}\n", "x".repeat(200 * 1024));
        let prompt = "ż".repeat(300);
        write_session(d.path(), "d", "s", &(blob + &line("user", "2026-12-19T10:00:00Z", "/w", json!(prompt))));
        let p = provider(d.path());
        assert_eq!(p.get_session("prompt").unwrap().name, "fix the bug");
        assert_eq!(p.get_session("empty").unwrap().name, "empty");
        write_session(d.path(), "d", "named", &(r#"{"type":"custom-title","customTitle":"session naming","sessionId":"named"}"#.to_string() + "\n" + FIXTURE));
        assert_eq!(p.get_session("named").unwrap().name, "session naming");
        let s = p.get_session("s").unwrap();
        assert!(s.turn_count == 1 && s.cwd == "/w");
        assert_eq!(s.summary.unwrap().chars().count(), 200);
    }

    #[test]
    fn order_paging_missing_and_subagents() {
        let d = tempfile::tempdir().unwrap();
        write_session(d.path(), "a", "old", &line("user", "2026-12-01T10:00:00Z", "/a", json!("x")));
        write_session(d.path(), "b", "new", &line("user", "2026-12-03T10:00:00Z", "/b", json!("x")));
        write_session(d.path(), "b", "mid", &line("user", "2026-12-02T10:00:00Z", "/b", json!("x")));
        write_session(d.path(), "b/new/subagents", "agent-a1", FIXTURE);
        std::fs::write(d.path().join("a/notes.txt"), "x").unwrap();
        let p = provider(d.path());
        let ids = |l, o| p.list_sessions("", l, o).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>().join(",");
        assert_eq!(ids(0, 0), "new,mid,old");
        assert_eq!(ids(1, 1), "mid");
        assert_eq!(p.list_sessions("/b", 0, 0).unwrap().len(), 2);
        let missing = provider(&d.path().join("missing"));
        assert!(missing.list_sessions("", 10, 0).unwrap().is_empty());
        assert!(missing.get_session("nope").is_err() && missing.get_turns("nope", 0, 0).is_err());
    }

    #[test]
    fn cache_survives_restart() {
        let d = tempfile::tempdir().unwrap();
        let c = tempfile::tempdir().unwrap();
        let cache = c.path().join("cache.json");
        let new_p = || ClaudeProvider::with_dirs(d.path().into(), PathBuf::new(), Some(cache.clone()));
        write_session(d.path(), "-w", "s1", FIXTURE);
        let p = new_p();
        assert_eq!(p.get_session("s1").unwrap().turn_count, 2);
        let path = d.path().join("-w/s1.jsonl");
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_797_692_400); // 2026-12-19T15:00:00Z
        write_session(d.path(), "-w", "s1", &(FIXTURE.to_string() + &line("user", "2026-12-19T15:00:00Z", "/work/aitc-tower", json!("again"))));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
        let s = p.get_session("s1").unwrap();
        assert!(s.turn_count == 3 && s.updated_at == "2026-12-19T15:00:00Z", "{s:?}");
        // Blank the file to the same size and mtime: only the disk cache still knows it.
        let size = std::fs::metadata(&path).unwrap().len();
        std::fs::write(&path, vec![0u8; size as usize]).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
        let restarted = new_p();
        let s = restarted.get_session("s1").unwrap();
        assert!(s.turn_count == 3 && s.name == "Start app", "{s:?}");
        assert!(restarted.get_turns("s1", 0, 0).unwrap().is_empty());
    }

    #[test]
    fn prompt_command() {
        let d = tempfile::tempdir().unwrap();
        write_session(d.path(), "-work-aitc-tower", "s1", FIXTURE);
        let p = provider(d.path());
        let o = |sid: &str, prompt: &str| cli::Options { session_id: sid.into(), prompt: prompt.into(), ..Default::default() };
        let got = p.prompt_command(&cli::Options { effort: "high".into(), ..o("s1", "-fix it") }).unwrap();
        let want = cli::Command {
            bin: "claude".into(),
            args: ["-p", "--output-format", "stream-json", "--verbose", "--resume", "s1", "--permission-mode", "bypassPermissions", "--effort", "high"]
                .map(String::from)
                .to_vec(),
            dir: "/work/aitc-tower".into(),
            stdin: "-fix it".into(),
        };
        assert_eq!(got, want);
        assert_eq!(p.prompt_command(&cli::Options { cwd: "/wt".into(), ..o("s1", "x") }).unwrap().dir, "/wt");
        let got = p
            .prompt_command(&cli::Options {
                cwd: "/new".into(),
                name: "n1".into(),
                mode: "plan".into(),
                effort: "minimal".into(),
                model: "gpt-5".into(),
                agent: "a".into(),
                ..o("", "hi")
            })
            .unwrap();
        let want = cli::Command {
            bin: "claude".into(),
            args: ["-p", "--output-format", "stream-json", "--verbose", "--name", "n1", "--permission-mode", "plan"].map(String::from).to_vec(),
            dir: "/new".into(),
            stdin: "hi".into(),
        };
        assert_eq!(got, want);
        assert!(p.prompt_command(&o("nope", "x")).is_err());
    }
}
