//! OpenAI Codex CLI: ~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl[.zst].

use super::metacache::{FileRef, MetaCache, SessionMeta, find_session, page_metas, read_json_lines};
use super::{Provider, Result, Session, Turn};
use crate::cli;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Invalidates the on-disk cache: bump it whenever the parser changes what it extracts.
const CACHE_VERSION: i64 = 1;
/// Substrings of the lines read_meta and get_turns use.
const MARKERS: &[&str] = &[r#""message""#, r#""session_meta""#];
const FLAGS: &[&str] = &["--json", "--skip-git-repo-check", "--dangerously-bypass-approvals-and-sandbox"];

/// The session UUID that ends a rollout file name.
static UUID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap());

pub struct CodexProvider {
    sessions_dir: PathBuf,
    meta: MetaCache,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Line {
    timestamp: String,
    /// session_meta, response_item, event_msg, ...
    #[serde(rename = "type")]
    typ: String,
    payload: Value,
}

impl Line {
    fn field(&self, k: &str) -> &str {
        self.payload.get(k).and_then(Value::as_str).unwrap_or("")
    }
}

/// Strips the extensions: the file name is the session id.
fn session_id(name: &str) -> Option<&str> {
    name.strip_suffix(".jsonl.zst").or_else(|| name.strip_suffix(".jsonl"))
}

fn parse_time(values: &[&str]) -> Option<DateTime<Utc>> {
    values.iter().find_map(|v| DateTime::parse_from_rfc3339(v).ok()).map(|t| t.with_timezone(&Utc))
}

/// Calls f for the session_meta and message lines of a rollout.
fn read_lines(path: &Path, mut f: impl FnMut(Line)) -> std::io::Result<()> {
    read_json_lines(path, MARKERS, |l| {
        if let Ok(l) = serde_json::from_slice::<Line>(l) {
            f(l);
        }
    })
}

/// The visible user/assistant text of a message line. Codex also logs
/// injected context as messages: developer instructions, and user messages
/// holding AGENTS.md or <environment_context>; those are dropped.
/// ponytail: prefix heuristic, switch to a proper marker if Codex adds one.
fn message(l: &Line) -> Option<(String, String)> {
    if l.typ != "response_item" || l.field("type") != "message" {
        return None;
    }
    let role = l.field("role");
    if role != "user" && role != "assistant" {
        return None;
    }
    let parts: Vec<&str> = l
        .payload
        .get("content")?
        .as_array()?
        .iter()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .filter(|t| {
            let t = t.trim();
            !t.is_empty() && !t.starts_with('<') && !t.starts_with("# AGENTS.md instructions")
        })
        .collect();
    (!parts.is_empty()).then(|| (role.to_string(), parts.join("\n")))
}

fn read_meta(f: &FileRef) -> std::io::Result<SessionMeta> {
    let name = f.path.file_name().unwrap_or_default().to_string_lossy();
    let mut m = SessionMeta {
        path: f.path.to_string_lossy().into_owned(),
        session_id: session_id(&name).unwrap_or_default().into(),
        updated: f.modified,
        ..Default::default()
    };
    let mut created = None;
    read_lines(&f.path, |l| {
        if l.typ == "session_meta" {
            if m.cwd.is_empty() {
                m.cwd = l.field("cwd").into();
            }
            if created.is_none() {
                created = parse_time(&[l.field("timestamp"), &l.timestamp]);
            }
            return;
        }
        if let Some((role, text)) = message(&l) {
            m.turn_count += 1;
            if m.summary.is_empty() && role == "user" {
                m.summary = crate::util::trunc_chars(&text, 200);
            }
        }
    })?;
    m.created = created.unwrap_or(m.updated);
    Ok(m)
}

/// The sessions whose rollout a codex process holds open. The holder is often
/// the app-server daemon, not a terminal, so no pid is given.
fn live() -> std::collections::HashMap<String, i64> {
    super::open_files("codex")
        .keys()
        .filter_map(|p| session_id(&crate::paths::base(p)).map(String::from))
        .filter(|id| id.starts_with("rollout-"))
        .map(|id| (id, 0))
        .collect()
}

impl CodexProvider {
    pub fn new() -> Self {
        Self::with_dir(
            crate::paths::home().join(".codex/sessions"),
            Some(crate::paths::app_dir().join("codex-sessions-cache.json")),
        )
    }

    pub fn with_dir(sessions_dir: PathBuf, cache: Option<PathBuf>) -> Self {
        Self { sessions_dir, meta: MetaCache::new(cache, CACHE_VERSION) }
    }

    /// Where session files change; the live-update watcher follows it.
    pub fn watch_dir(&self) -> PathBuf {
        self.sessions_dir.clone()
    }

    fn list_session_files(&self) -> Vec<SessionMeta> {
        let mut files = vec![];
        let mut stack = vec![self.sessions_dir.clone()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(e.path());
                } else if session_id(&e.file_name().to_string_lossy()).is_some() {
                    files.extend(FileRef::stat(e.path()));
                }
            }
        }
        self.meta.scan(files, read_meta)
    }

    fn find(&self, id: &str) -> Result<SessionMeta> {
        find_session(self.list_session_files(), id)
    }
}

impl Provider for CodexProvider {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn list_sessions(&self, cwd_prefix: &str, limit: i64, offset: i64) -> Result<Vec<Session>> {
        Ok(page_metas(self.list_session_files(), "codex", &live(), cwd_prefix, limit, offset))
    }

    fn get_session(&self, id: &str) -> Result<Session> {
        Ok(self.find(id)?.to_session("codex", &live()))
    }

    fn get_turns(&self, id: &str, limit: i64, offset: i64) -> Result<Vec<Turn>> {
        let m = self.find(id)?;
        let mut turns = vec![];
        read_lines(Path::new(&m.path), |l| {
            if let Some((role, content)) = message(&l) {
                let timestamp = crate::util::rfc3339(parse_time(&[&l.timestamp]).unwrap_or_default());
                turns.push(Turn { index: turns.len() as i64, role, content, timestamp });
            }
        })
        .map_err(|e| e.to_string())?;
        Ok(super::page_of(turns, limit, offset))
    }

    /// Runs `codex exec` (or `codex exec resume <uuid>`) with the prompt on
    /// stdin ("-"). A resume restores its recorded cwd unless told otherwise
    /// with `exec -C`, so it gets -C o.cwd, else the session's cwd. Like
    /// copilot's --allow-all, it runs without approvals or sandbox.
    /// ponytail: model, effort, mode, agent and MCP options come from Copilot's
    /// lists and are not passed; map them when the UI offers Codex's own.
    fn prompt_command(&self, o: &cli::Options) -> Result<cli::Command> {
        let flags = FLAGS.iter().map(|f| f.to_string());
        if o.session_id.is_empty() {
            let args = std::iter::once("exec".to_string()).chain(flags).chain(["-".into()]).collect();
            return Ok(cli::Command { bin: "codex".into(), args, dir: o.cwd.clone(), stdin: o.prompt.clone() });
        }
        let m = self.find(&o.session_id)?;
        let uuid = UUID_RE.find(&m.session_id).map(|x| x.as_str().to_string()).unwrap_or_default();
        let dir = if o.cwd.is_empty() { m.cwd } else { o.cwd.clone() };
        if uuid.is_empty() || dir.is_empty() {
            return Err(format!("codex session {} has no uuid or working directory", o.session_id));
        }
        let args = ["exec".to_string(), "-C".into(), dir.clone(), "resume".into()].into_iter().chain(flags).chain([uuid, "-".into()]).collect();
        Ok(cli::Command { bin: "codex".into(), args, dir, stdin: o.prompt.clone() })
    }

    /// Opens the session in interactive codex, in cwd or its own.
    fn resume_command(&self, id: &str, cwd: &str) -> Result<cli::Command> {
        let m = self.find(id)?;
        let Some(uuid) = UUID_RE.find(&m.session_id).map(|x| x.as_str().to_string()) else {
            return Err(format!("codex session {id} has no uuid"));
        };
        let dir = if cwd.is_empty() { m.cwd } else { cwd.into() };
        let args = if dir.is_empty() { vec!["resume".into(), uuid] } else { vec!["resume".into(), "-C".into(), dir.clone(), uuid] };
        Ok(cli::Command { bin: "codex".into(), args, dir, stdin: String::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    const FIXTURE: &str = r##"{"timestamp":"2026-12-19T14:09:47.199Z","ordinal":0,"type":"session_meta","payload":{"session_id":"01a2","id":"01a2","timestamp":"2026-12-19T14:09:08.955Z","cwd":"/work/aitc-tower","originator":"codex-tui","base_instructions":{"text":"You are Codex"},"git":{"branch":"main"}}}
{"timestamp":"2026-12-19T14:09:47.300Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"You are Codex, an agent"}]}}
{"timestamp":"2026-12-19T14:09:47.400Z","type":"turn_context","payload":{"turn_id":"t1","cwd":"/work/aitc-tower","model":"gpt"}}
{"timestamp":"2026-12-19T14:09:47.500Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /work/aitc-tower\n..."},{"type":"input_text","text":"<environment_context>\n  <cwd>/work/aitc-tower</cwd>\n</environment_context>"}]}}
{"timestamp":"2026-12-19T14:09:48.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix the build"}]}}
{"timestamp":"2026-12-19T14:09:49.000Z","type":"response_item","payload":{"type":"reasoning","summary":[],"encrypted_content":"x"}}
{"timestamp":"2026-12-19T14:09:49.500Z","type":"response_item","payload":{"type":"custom_tool_call","name":"shell","input":"say \"message\""}}
{"timestamp":"2026-12-19T14:09:50.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}}
{"timestamp":"2026-12-19T14:09:50.100Z","type":"event_msg","payload":{"type":"task_complete","last_agent_message":"Done."}}
not json"##;

    /// 2026-12-19T10:00:00Z plus secs.
    fn at(secs: u64) -> std::time::SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_797_674_400 + secs)
    }

    fn write(dir: &Path, name: &str, body: &str, modified: std::time::SystemTime) -> PathBuf {
        let day = dir.join("2026/12/19");
        std::fs::create_dir_all(&day).unwrap();
        let data = if name.ends_with(".zst") { zstd::encode_all(body.as_bytes(), 0).unwrap() } else { body.as_bytes().to_vec() };
        let p = day.join(name);
        std::fs::write(&p, data).unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(modified).unwrap();
        p
    }

    fn ids(p: &CodexProvider) -> String {
        p.list_sessions("", 0, 0).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>().join(",")
    }

    #[test]
    fn real_format_plain_and_zstd() {
        for name in ["rollout-a.jsonl", "rollout-a.jsonl.zst"] {
            let d = tempfile::tempdir().unwrap();
            write(d.path(), name, FIXTURE, at(600));
            let p = CodexProvider::with_dir(d.path().into(), None);
            let s = p.get_session("rollout-a").unwrap();
            assert_eq!(s.summary.as_deref(), Some("fix the build"));
            assert!(s.name == "fix the build" && s.cwd == "/work/aitc-tower" && s.created_at == "2026-12-19T14:09:08Z");
            assert!(s.updated_at == "2026-12-19T10:10:00Z" && s.turn_count == 2 && s.status == "inactive", "{s:?}");
            let turns = p.get_turns("rollout-a", 0, 0).unwrap();
            let t = |i, r: &str, c: &str, ts: &str| Turn { index: i, role: r.into(), content: c.into(), timestamp: ts.into() };
            assert_eq!(turns, vec![t(0, "user", "fix the build", "2026-12-19T14:09:48Z"), t(1, "assistant", "Done.", "2026-12-19T14:09:50Z")]);
            let page = p.get_turns("rollout-a", 1, 1).unwrap();
            assert!(page.len() == 1 && page[0].content == "Done.");
        }
    }

    #[test]
    fn order_paging_and_no_prompt() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "rollout-old.jsonl", FIXTURE, at(0));
        write(d.path(), "rollout-new.jsonl.zst", FIXTURE, at(7200));
        write(d.path(), "rollout-bare.jsonl", r#"{"timestamp":"2026-12-19T09:00:00Z","type":"session_meta","payload":{"cwd":"/w"}}"#, at(3600));
        write(d.path(), "notes.txt", "x", at(0));
        let p = CodexProvider::with_dir(d.path().into(), None);
        assert_eq!(ids(&p), "rollout-new,rollout-bare,rollout-old");
        let l = p.list_sessions("", 1, 1).unwrap();
        assert!(l.len() == 1 && l[0].id == "rollout-bare");
        let bare = p.get_session("rollout-bare").unwrap();
        assert!(bare.name == "rollout-bare" && bare.summary.is_none() && bare.turn_count == 0 && bare.cwd == "/w");
    }

    #[test]
    fn cache_follows_changes_and_restarts() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "rollout-a.jsonl", FIXTURE, at(0));
        let gone = write(d.path(), "rollout-b.jsonl", FIXTURE, at(0));
        let p = CodexProvider::with_dir(d.path().into(), None);
        assert!(!ids(&p).is_empty());
        let more = format!("{FIXTURE}\n{}\n", r#"{"timestamp":"2026-12-19T14:20:00Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"again"}]}}"#);
        write(d.path(), "rollout-a.jsonl", &more, at(60));
        std::fs::remove_file(gone).unwrap();
        assert_eq!(ids(&p), "rollout-a");
        assert_eq!(p.get_session("rollout-a").unwrap().turn_count, 3);

        let c = tempfile::tempdir().unwrap();
        let cache = c.path().join("cache.json");
        let path = write(d.path(), "rollout-z.jsonl.zst", FIXTURE, at(0));
        std::fs::remove_file(d.path().join("2026/12/19/rollout-a.jsonl")).unwrap();
        assert_eq!(ids(&CodexProvider::with_dir(d.path().into(), Some(cache.clone()))), "rollout-z");
        let size = std::fs::metadata(&path).unwrap().len();
        std::fs::write(&path, vec![0u8; size as usize]).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at(0)).unwrap();
        let s = CodexProvider::with_dir(d.path().into(), Some(cache.clone())).get_session("rollout-z").unwrap();
        assert!(s.turn_count == 2 && s.cwd == "/work/aitc-tower");
        for bad in ["{broken", r#"{"version":0,"files":{}}"#] {
            std::fs::write(&cache, bad).unwrap();
            if let Ok(s) = CodexProvider::with_dir(d.path().into(), Some(cache.clone())).get_session("rollout-z") {
                assert_eq!(s.turn_count, 0, "cache {bad} was used");
            }
        }
        let missing = CodexProvider::with_dir(d.path().join("missing"), None);
        assert!(missing.list_sessions("", 10, 0).unwrap().is_empty() && missing.get_session("nope").is_err());
    }

    #[test]
    fn prompt_command() {
        let d = tempfile::tempdir().unwrap();
        let id = "rollout-2026-12-19T15-09-08-01a28ea2-9350-7c70-8623-b2835baca30a";
        write(d.path(), &format!("{id}.jsonl.zst"), FIXTURE, at(0));
        write(d.path(), "rollout-noid.jsonl", FIXTURE, at(0));
        let p = CodexProvider::with_dir(d.path().into(), None);
        let o = |sid: &str, prompt: &str| cli::Options { session_id: sid.into(), prompt: prompt.into(), ..Default::default() };
        let flags: Vec<String> = FLAGS.iter().map(|s| s.to_string()).collect();
        let got = p.prompt_command(&cli::Options { model: "x".into(), ..o(id, "-fix it") }).unwrap();
        let mut args: Vec<String> = ["exec", "-C", "/work/aitc-tower", "resume"].map(String::from).to_vec();
        args.extend(flags.clone());
        args.extend(["01a28ea2-9350-7c70-8623-b2835baca30a".into(), "-".into()]);
        assert_eq!(got, cli::Command { bin: "codex".into(), args, dir: "/work/aitc-tower".into(), stdin: "-fix it".into() });
        let got = p.prompt_command(&cli::Options { cwd: "/wt".into(), ..o(id, "x") }).unwrap();
        assert!(got.dir == "/wt" && got.args[2] == "/wt");
        let got = p.prompt_command(&cli::Options { cwd: "/new".into(), ..o("", "hi") }).unwrap();
        let mut args = vec!["exec".to_string()];
        args.extend(flags);
        args.push("-".into());
        assert_eq!(got, cli::Command { bin: "codex".into(), args, dir: "/new".into(), stdin: "hi".into() });
        assert!(p.prompt_command(&o("rollout-noid", "x")).is_err());
        assert!(p.prompt_command(&o("nope", "x")).is_err());
    }
}
