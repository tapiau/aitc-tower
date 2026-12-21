//! The Go API tests (internal/api/*_test.go), run through the full router.

use super::*;
use crate::jsonstore::{Binding, SendFailure, tests::home_lock};
use crate::provider::{ClaudeProvider, CodexProvider};
use axum::http::Request as HttpRequest;
use serde_json::Value;
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tower::ServiceExt;

const COPILOT_ID: &str = "cccccccc-0000-4000-8000-000000000001";
const CLAUDE_ID: &str = "c1a0de00-0000-4000-8000-000000000002";

/// A temp HOME and a PATH with fake binaries, restored on drop. Tests that
/// change the environment are serialised by home_lock.
struct Env {
    _home: tempfile::TempDir,
    home: PathBuf,
    bin: tempfile::TempDir,
    old: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    fn new() -> Env {
        let lock = home_lock();
        let (_home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = _home.path().canonicalize().unwrap();
        let old = ["HOME", "PATH"].map(|k| (k, std::env::var_os(k))).to_vec();
        let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());
        // SAFETY: tests that touch the environment hold home_lock.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("PATH", path);
        }
        Env { _home, home, bin, old, _lock: lock }
    }

    fn home(&self) -> &FsPath {
        &self.home
    }

    /// Puts an executable script on PATH.
    fn script(&self, name: &str, body: &str) {
        let p = self.bin.path().join(name);
        std::fs::write(&p, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn write(&self, rel: &str, body: &str) {
        let p = self.home().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for (k, v) in &self.old {
            // SAFETY: still under home_lock.
            unsafe {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
    }
}

fn tmpdir() -> PathBuf {
    // Canonical: child processes report their physical cwd (macOS /var -> /private/var).
    tempfile::tempdir().unwrap().keep().canonicalize().unwrap()
}

fn server(reg: Registry) -> Arc<Server> {
    let st = Arc::new(Store::new());
    Arc::new(Server::new(3901, st, Stores::open().unwrap(), None, reg, Default::default(), Default::default()))
}

fn registry(names: &[&str], st: &Arc<Store>) -> Registry {
    let mut reg = Registry::default();
    for n in names {
        match *n {
            "copilot" => reg.register(Arc::new(CopilotProvider::new(st.clone()))),
            "claude" => reg.register(Arc::new(ClaudeProvider::new())),
            "codex" => reg.register(Arc::new(CodexProvider::new())),
            _ => unreachable!(),
        }
    }
    reg
}

fn server_with(names: &[&str]) -> Arc<Server> {
    let st = Arc::new(Store::new());
    let reg = registry(names, &st);
    Arc::new(Server::new(3901, st, Stores::open().unwrap(), None, reg, Default::default(), Default::default()))
}

async fn request(s: &Arc<Server>, method: &str, path: &str, body: &str) -> (StatusCode, String) {
    let req = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:3901")
        .header("origin", "http://127.0.0.1:3901")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = s.clone().router().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// GET or POST (with "{}") that must answer 200 with JSON.
async fn call(s: &Arc<Server>, method: &str, path: &str) -> Value {
    let (code, body) = request(s, method, path, "{}").await;
    assert_eq!(code, StatusCode::OK, "{method} {path}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|e| panic!("{method} {path}: {e}: {body}"))
}

fn ids(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect()
}

// --- api_test.go ---

static RESTARTS: AtomicUsize = AtomicUsize::new(0);

fn fake_restart(_: u16) -> std::io::Result<()> {
    RESTARTS.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// A restart must not cut a running send (e.g. the agent that asked for it).
#[tokio::test]
async fn restart_waits_for_running_sends() {
    let _env = Env::new();
    let mut s = Server::new(3901, Arc::new(Store::new()), Stores::open().unwrap(), None, Registry::default(), Default::default(), Default::default());
    s.restart = fake_restart;
    s.sends.store(1, Ordering::SeqCst);
    let s = Arc::new(s);
    for _ in 0..2 {
        let (_, body) = request(&s, "POST", "/api/restart", "").await;
        assert!(body.contains(r#""pendingSends":1"#), "{body}");
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(RESTARTS.load(Ordering::SeqCst), 0, "restarted while a send was running");
    s.sends.store(0, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(RESTARTS.load(Ordering::SeqCst), 1, "want exactly one restart after the send finished");
}

#[tokio::test]
async fn send_failure_history() {
    let _env = Env::new();
    let s = server(Registry::default());
    let (code, body) = request(&s, "POST", "/api/send-failures/abc", r#"{"prompt":"hi","message":"invalid effort"}"#).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let reopened = Stores::open().unwrap();
    let got: Vec<SendFailure> = reopened.send_failures.get("abc");
    assert!(got.len() == 1 && got[0].prompt == "hi" && got[0].message == "invalid effort" && !got[0].timestamp.is_empty(), "{got:?}");
    assert!(reopened.send_failures.get("other").is_empty());
    reopened.purge("project", &["abc".to_string()]).unwrap();
    assert!(reopened.send_failures.get("abc").is_empty());
}

#[tokio::test]
async fn guard_and_unknown_routes() {
    let _env = Env::new();
    let s = server(Registry::default());
    let req = |host: &str, origin: Option<&str>| {
        let mut b = HttpRequest::builder().uri("/api/version").header("host", host);
        if let Some(o) = origin {
            b = b.header("origin", o);
        }
        b.body(Body::empty()).unwrap()
    };
    let code = |r: HttpRequest<Body>| {
        let s = s.clone();
        async move { s.router().oneshot(r).await.unwrap().status() }
    };
    assert_eq!(code(req("evil:3901", None)).await, StatusCode::FORBIDDEN);
    assert_eq!(code(req("localhost:3901", Some("http://evil"))).await, StatusCode::FORBIDDEN);
    assert_eq!(code(req("localhost:3901", Some("http://localhost:3901"))).await, StatusCode::OK);
    assert_eq!(request(&s, "GET", "/api/nope", "").await, (StatusCode::NOT_FOUND, "{\"error\":\"not-found\"}\n".into()));
    assert_eq!(request(&s, "PUT", "/api/drafts/abc", "{").await.0, StatusCode::BAD_REQUEST);
    let big = format!("{{\"text\":\"{}\"}}", "a".repeat(MAX_BODY_BYTES));
    assert_eq!(request(&s, "PUT", "/api/drafts/abc", &big).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    let (code, html) = request(&s, "GET", "/", "").await;
    assert!(code == StatusCode::OK && html.contains("<html"), "{code}");
}

// --- merged_test.go ---

/// One Copilot session (renamed, with a reply) and one running Claude
/// session, both in repo.
fn merged_server(env: &Env) -> (Arc<Server>, PathBuf) {
    let repo = tmpdir();
    let cop = env.home().join(".copilot");
    std::fs::create_dir_all(cop.join("session-state")).unwrap();
    let db = rusqlite::Connection::open(cop.join("session-store.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TABLE sessions(id TEXT PRIMARY KEY, cwd TEXT, repository TEXT, branch TEXT, summary TEXT, created_at TEXT, updated_at TEXT, host_type TEXT);
         CREATE TABLE turns(session_id TEXT, turn_index INTEGER, user_message TEXT, assistant_response TEXT, timestamp TEXT);
         CREATE TABLE session_refs(session_id TEXT, ref_type TEXT, ref_value TEXT, turn_index INTEGER, created_at TEXT);
         CREATE TABLE session_files(session_id TEXT, file_path TEXT, tool_name TEXT, turn_index INTEGER, first_seen_at TEXT);
         INSERT INTO sessions VALUES('{COPILOT_ID}','{repo}',NULL,NULL,'Copilot work',datetime('now','-2 hours'),datetime('now','-1 hour'),'local');
         INSERT INTO turns VALUES('{COPILOT_ID}',0,'do it','copilot reply',datetime('now','-1 hour'));",
        repo = repo.display()
    ))
    .unwrap();
    drop(db);
    let now = crate::util::now_rfc3339();
    env.write(
        &format!(".claude/projects/p/{CLAUDE_ID}.jsonl"),
        &format!(r#"{{"type":"user","message":{{"content":"hi from claude"}},"timestamp":"{now}","cwd":"{}"}}"#, repo.display()) as &str,
    );
    // Claude Code's record of a running session: this test process.
    env.write(".claude/sessions/1.json", &format!(r#"{{"pid":{},"sessionId":"{CLAUDE_ID}"}}"#, std::process::id()));
    let s = server_with(&["copilot", "claude"]);
    s.rw.session_names.set(COPILOT_ID, "Renamed").unwrap();
    (s, repo)
}

/// The merged list keeps what only the Copilot store has (custom name, last
/// reply, refs); Claude sessions carry their live status.
#[tokio::test]
async fn merged_list_keeps_copilot_fields() {
    let env = Env::new();
    let (s, _) = merged_server(&env);
    let list = call(&s, "GET", "/api/sessions?limit=200").await;
    assert_eq!(ids(&list), [CLAUDE_ID, COPILOT_ID], "claude (newest) then copilot");
    let (cl, cp) = (&list[0], &list[1]);
    assert!(cp["provider"] == "copilot" && cp["name"] == "Renamed" && cp["last_assistant_preview"] == "copilot reply" && cp["refs"].is_array(), "{cp}");
    assert!(cl["provider"] == "claude" && cl["status"] == "active" && cl["pid"] == std::process::id() && cl["refs"].is_array(), "{cl}");
}

/// Session actions, stats, search, the active list and project summaries
/// include non-Copilot sessions.
#[tokio::test]
async fn claude_session_in_session_features() {
    let env = Env::new();
    let (s, repo) = merged_server(&env);
    call(&s, "GET", &format!("/api/sessions/{CLAUDE_ID}/worktree")).await;
    call(&s, "GET", &format!("/api/sessions/{CLAUDE_ID}/files")).await;

    let stats = call(&s, "GET", "/api/stats").await;
    let n = |k: &str| stats[k].as_i64().unwrap();
    assert!(n("totalSessions") == 2 && n("totalTurns") == 2 && n("activeSessions") == 1 && n("recentSessions") == 2, "{stats}");
    assert_eq!(ids(&call(&s, "GET", "/api/sessions/active").await), [CLAUDE_ID]);

    let found = call(&s, "GET", "/api/sessions/search?q=FROM+CLAUDE").await;
    assert_eq!(ids(&found), [CLAUDE_ID]);
    assert!(found[0]["snippet"].as_str().unwrap().contains("hi from claude"));
    assert_eq!(call(&s, "GET", "/api/sessions/search/status").await["available"], true);

    let key: String = form_urlencoded_path(&repo);
    let sum = call(&s, "GET", &format!("/api/projects/{key}/summary")).await;
    assert_eq!(sum["activeSessionIds"], json!([CLAUDE_ID]));
}

#[tokio::test]
async fn session_image() {
    let env = Env::new();
    let (s, repo) = merged_server(&env);
    std::fs::write(repo.join("c.svg"), "<svg/>").unwrap();
    std::fs::write(repo.join("c.txt"), "secret").unwrap();
    let (code, body) = request(&s, "GET", &format!("/api/sessions/{CLAUDE_ID}/image?path=c.svg"), "").await;
    assert_eq!((code, body.as_str()), (StatusCode::OK, "<svg/>"));
    let abs = repo.join("c.svg").display().to_string().replace('/', "%2F");
    assert_eq!(request(&s, "GET", &format!("/api/sessions/{CLAUDE_ID}/image?path={abs}"), "").await.0, StatusCode::OK);
    assert_eq!(request(&s, "GET", &format!("/api/sessions/{CLAUDE_ID}/image?path=c.txt"), "").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(request(&s, "GET", &format!("/api/sessions/{CLAUDE_ID}/image?path=no.png"), "").await.0, StatusCode::NOT_FOUND);
}

fn form_urlencoded_path(p: &FsPath) -> String {
    p.display().to_string().replace('/', "%2F")
}

/// providers drive the new-session picker and which run options are shown.
#[tokio::test]
async fn providers_endpoint() {
    let env = Env::new();
    let (s, _) = merged_server(&env);
    let res = call(&s, "GET", "/api/providers").await;
    assert_eq!(res["default"], "copilot");
    assert_eq!(res["providers"][0]["name"], "copilot");
    assert_eq!(res["providers"][0]["options"].as_array().unwrap().len(), 5);
    assert_eq!(res["providers"][1]["options"], json!(["effort", "mode"]));
}

// --- claude_api_test.go ---

/// Claude sessions whose cwds are new_repo, known_repo (already a project)
/// and a path that does not exist.
fn claude_server(env: &Env) -> (Arc<Server>, PathBuf) {
    env.script("claude", "#!/bin/sh\n");
    let (new_repo, known_repo) = (tmpdir(), tmpdir());
    let gone = env.home().join("gone");
    for (id, cwd) in [("s-new", &new_repo), ("s-new2", &new_repo), ("s-known", &known_repo), ("s-gone", &gone)] {
        let cwd = cwd.display().to_string();
        let body = format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}},\"timestamp\":\"2026-12-19T10:00:00Z\",\"cwd\":\"{cwd}\"}}\n\
             {{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"hello\"}}]}},\"timestamp\":\"2026-12-19T10:00:05Z\",\"cwd\":\"{cwd}\"}}\n"
        );
        env.write(&format!(".claude/projects/{}/{id}.jsonl", cwd.replace('/', "-")), &body);
    }
    let s = server_with(&["claude"]);
    s.rw.projects.add(&known_repo.display().to_string(), "known").unwrap();
    (s, new_repo)
}

/// The frontend puts a session into a project by its cwd.
#[tokio::test]
async fn list_carries_claude_cwd() {
    let env = Env::new();
    let (s, new_repo) = claude_server(&env);
    let list = call(&s, "GET", "/api/sessions").await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 4);
    assert!(list.iter().all(|s| s["provider"] == "claude"));
    let s_new = list.iter().find(|s| s["id"] == "s-new").unwrap();
    assert_eq!(s_new["cwd"], new_repo.display().to_string());
}

#[tokio::test]
async fn claude_import_candidates() {
    let env = Env::new();
    let (s, new_repo) = claude_server(&env);
    let res = call(&s, "POST", "/api/providers/claude/import").await;
    assert_eq!(res["imported"], 4);
    // Known projects and missing folders are not offered.
    let c = res["candidates"].as_array().unwrap();
    assert_eq!(c.len(), 1, "{c:?}");
    assert_eq!(c[0]["path"], new_repo.display().to_string());
    assert_eq!(c[0]["sessions"], 2);
    assert_eq!(c[0]["providers"], serde_json::json!({"claude": 2}));
    assert_eq!(c[0]["name"], crate::paths::base(&new_repo.display().to_string()));
}

/// Clicking a Claude session in the list opens GET /api/sessions/{id}.
#[tokio::test]
async fn session_detail_falls_back_to_providers() {
    let env = Env::new();
    let (s, new_repo) = claude_server(&env);
    let d = call(&s, "GET", "/api/sessions/s-new").await;
    assert!(d["id"] == "s-new" && d["cwd"] == new_repo.display().to_string() && d["provider"] == "claude", "{d}");
    assert!(d["checkpoints"].is_array() && d["refs"].is_array(), "{d}");
    assert_eq!(d["chronology"], json!([{"kind": "turn", "turn_index": 0, "user_message": "hi", "assistant_response": "hello", "timestamp": "2026-12-19T10:00:00Z", "started_at": "2026-12-19T10:00:00Z", "ended_at": "2026-12-19T10:00:05Z"}]));
    let (code, _) = request(&s, "GET", "/api/sessions/00000000-0000-0000-0000-000000000000", "").await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[test]
fn turns_to_chronology_pairs_turns() {
    use crate::provider::Turn;
    let t = |role: &str, content: &str, ts: &str| Turn { role: role.into(), content: content.into(), timestamp: ts.into(), ..Default::default() };
    let got = sessions::turns_to_chronology(&[
        t("assistant", "orphan", ""), // reply before any prompt
        t("user", "q1", "t1"),
        t("assistant", "a1", "t2"),
        t("assistant", "a2", "t3"),
        t("user", "q2", ""),
        t("user", "q3", ""),
    ]);
    let want = [("", "orphan"), ("q1", "a1\n\na2"), ("q2", ""), ("q3", "")];
    assert_eq!(got.len(), want.len());
    for (i, (g, (u, a))) in got.iter().zip(want).enumerate() {
        assert!(g.kind == "turn" && g.turn_index == Some(i as i64) && g.user_message == u && g.assistant_response == a, "{i}: {g:?}");
    }
    assert_eq!(got[1].timestamp, "t1", "a turn takes the prompt's timestamp");
    assert!(got[1].started_at == "t1" && got[1].ended_at == "t3", "{:?}", got[1]);
    assert_eq!(serde_json::to_string(&sessions::turns_to_chronology(&[])).unwrap(), "[]");
}

// --- codex_api_test.go ---

/// A Codex session is listed with its cwd and opens from the list.
#[tokio::test]
async fn codex_session_list_and_detail() {
    let env = Env::new();
    env.script("codex", "#!/bin/sh\n");
    let repo = tmpdir();
    let r = repo.display();
    env.write(
        ".codex/sessions/2026/12/19/rollout-x.jsonl",
        &format!(
            r#"{{"timestamp":"2026-12-19T10:00:00Z","type":"session_meta","payload":{{"cwd":"{r}","timestamp":"2026-12-19T10:00:00Z"}}}}
{{"timestamp":"2026-12-19T10:00:01Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"hi"}}]}}}}
{{"timestamp":"2026-12-19T10:00:02Z","type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"hello"}}]}}}}
"#
        ),
    );
    let s = server_with(&["codex"]);
    let list = call(&s, "GET", "/api/sessions").await;
    assert_eq!(ids(&list), ["rollout-x"]);
    assert!(list[0]["provider"] == "codex" && list[0]["cwd"] == r.to_string() && list[0]["name"] == "hi", "{list}");
    let d = call(&s, "GET", "/api/sessions/rollout-x").await;
    assert!(d["provider"] == "codex" && d["chronology"][0]["user_message"] == "hi" && d["chronology"][0]["assistant_response"] == "hello", "{d}");
    assert!(env.home().join(".aitc-tower/codex-sessions-cache.json").exists(), "disk cache not written");
}

// --- providers_test.go ---

/// Registration order is kept; the default falls back to the first.
#[tokio::test]
async fn list_providers_keeps_order() {
    let env = Env::new();
    env.script("claude", "#!/bin/sh\n");
    let s = server_with(&["claude", "codex"]);
    let res = call(&s, "GET", "/api/providers").await;
    let names: Vec<_> = res["providers"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap(), p["available"].as_bool().unwrap())).collect();
    assert_eq!(names, [("claude", true), ("codex", which::which("codex").is_ok())]);
    assert_eq!(res["default"], "claude");
}

// --- send_providers_test.go ---

const SEND_CLAUDE: &str = "c1a0de00-0000-4000-8000-000000000001";
const SEND_CODEX: &str = "rollout-2026-12-19T10-00-00-01a28ea2-9350-7c70-8623-b2835baca30a";

/// One Claude and one Codex session, and fake claude, codex and copilot
/// binaries that print how they were called as a JSON frame.
fn send_server(env: &Env) -> (Arc<Server>, PathBuf, PathBuf) {
    for name in ["claude", "codex", "copilot"] {
        env.script(
            name,
            &format!("#!/bin/sh\nprintf '{{\"bin\":\"{name}\",\"pwd\":\"%s\",\"in\":\"%s\",\"args\":\"%s\"}}\\n' \"$(pwd)\" \"$(cat)\" \"$*\"\n"),
        );
    }
    let (claude_cwd, codex_cwd) = (tmpdir(), tmpdir());
    env.write(
        &format!(".claude/projects/p/{SEND_CLAUDE}.jsonl"),
        &format!("{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}},\"timestamp\":\"2026-12-19T10:00:00Z\",\"cwd\":\"{}\"}}\n", claude_cwd.display()),
    );
    env.write(
        &format!(".codex/sessions/2026/12/19/{SEND_CODEX}.jsonl"),
        &format!("{{\"timestamp\":\"2026-12-19T10:00:00Z\",\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"{}\"}}}}\n", codex_cwd.display()),
    );
    (server_with(&["copilot", "claude", "codex"]), claude_cwd, codex_cwd)
}

/// A prompt goes to the CLI of the provider that holds the session.
#[tokio::test]
async fn send_routes_to_session_provider() {
    let env = Env::new();
    let (s, claude_cwd, codex_cwd) = send_server(&env);
    let (cl, cx) = (claude_cwd.display().to_string(), codex_cwd.display().to_string());
    let cases: Vec<(&str, String, Vec<String>)> = vec![
        (
            "claude session",
            format!(r#"{{"prompt":"-fix it","sessionId":"{SEND_CLAUDE}"}}"#),
            vec![r#""bin":"claude""#.into(), format!(r#""pwd":"{cl}""#), r#""in":"-fix it""#.into(), format!("--resume {SEND_CLAUDE}")],
        ),
        (
            "codex session",
            format!(r#"{{"prompt":"go","sessionId":"{SEND_CODEX}"}}"#),
            vec![r#""bin":"codex""#.into(), format!(r#""pwd":"{cx}""#), r#""in":"go""#.into(), format!("exec -C {cx} resume"), r#"01a28ea2-9350-7c70-8623-b2835baca30a -""#.into()],
        ),
        (
            "session no provider claims goes to copilot",
            r#"{"prompt":"hi","sessionId":"0b0b0b0b-0000-4000-8000-000000000000"}"#.into(),
            vec![r#""bin":"copilot""#.into(), "--resume=0b0b0b0b-0000-4000-8000-000000000000".into()],
        ),
        (
            "new claude session",
            format!(r#"{{"prompt":"start","cwd":"{cx}","provider":"claude","name":"n1"}}"#),
            vec![r#""bin":"claude""#.into(), format!(r#""pwd":"{cx}""#), r#""in":"start""#.into(), "--name n1".into()],
        ),
        ("new session defaults to copilot", format!(r#"{{"prompt":"start","cwd":"{cx}"}}"#), vec![r#""bin":"copilot""#.into(), format!("-C {cx}")]),
    ];
    for (name, body, want) in cases {
        let (code, out) = request(&s, "POST", "/api/sessions/send", &body).await;
        assert_eq!(code, StatusCode::OK, "{name}: {out}");
        for w in want.iter().map(String::as_str).chain([r#""type":"process.exit""#]) {
            assert!(out.contains(w), "{name}: missing {w} in\n{out}");
        }
    }
    let (code, _) = request(&s, "POST", "/api/sessions/send", &format!(r#"{{"prompt":"x","cwd":"{cx}","provider":"nope"}}"#)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
}

/// A bound session runs in its worktree; after the worktree is gone it is
/// sent home until its own cwd is back there.
#[tokio::test]
async fn send_runs_in_worktree_then_home() {
    let env = Env::new();
    let (s, claude_cwd, _) = send_server(&env);
    let body = format!(r#"{{"prompt":"x","sessionId":"{SEND_CLAUDE}"}}"#);
    let (wt, home) = (tmpdir().display().to_string(), tmpdir().display().to_string());
    let pwd = async || {
        let (_, out) = request(&s, "POST", "/api/sessions/send", &body).await;
        out.split_once(r#""pwd":""#).and_then(|(_, r)| r.split_once('"')).map(|(d, _)| d.to_string()).unwrap_or_default()
    };
    s.rw.bindings.bind(&Binding { worktree_path: wt.clone(), session_id: SEND_CLAUDE.into(), ..Default::default() }).unwrap();
    assert_eq!(pwd().await, wt, "bound: runs in the worktree");
    s.rw.bindings.unbind(&wt).unwrap();
    s.rw.session_homes.set(SEND_CLAUDE, &home).unwrap();
    assert_eq!(pwd().await, home, "unbound: runs at home");
    s.rw.session_homes.set(SEND_CLAUDE, &claude_cwd.display().to_string()).unwrap();
    assert_eq!(pwd().await, claude_cwd.display().to_string(), "back home");
    assert!(!s.rw.session_homes.get().contains_key(SEND_CLAUDE), "home must be forgotten once the cwd is back there");
}

/// A new session can start in a new worktree: it is bound to the session the
/// CLI created there, with the requested cwd as home; one nobody claims is removed.
#[tokio::test]
async fn send_new_session_in_worktree() {
    let env = Env::new();
    let (s, _, _) = send_server(&env);
    let repo = tmpdir();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["-c", "user.email=x@x", "-c", "user.name=x", "commit", "-q", "--allow-empty", "-m", "init"]);
    // This claude records a session whose cwd is where it ran.
    const ID: &str = "c1a0de00-0000-4000-8000-0000000000ff";
    env.script(
        "claude",
        &format!(
            "#!/bin/sh\ncat >/dev/null\nd=\"$HOME/.claude/projects/wt\"; mkdir -p \"$d\"\n\
             printf '{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}},\"timestamp\":\"2026-12-19T10:00:00Z\",\"cwd\":\"%s\"}}\\n' \"$(pwd)\" > \"$d/{ID}.jsonl\"\n\
             printf '{{\"bin\":\"claude\",\"pwd\":\"%s\"}}\\n' \"$(pwd)\"\n"
        ),
    );
    let root = env.home().join(".aitc-tower/worktrees").display().to_string();
    let r = repo.display();

    let (code, out) =
        request(&s, "POST", "/api/sessions/send", &format!(r#"{{"prompt":"x","cwd":"{r}","provider":"claude","worktree":true,"name":"Fix_Login/Bug"}}"#)).await;
    let b = s.rw.bindings.by_session(ID).unwrap_or_else(|| panic!("not bound: {code} {out}"));
    assert!(code == StatusCode::OK && b.worktree_path.starts_with(&root), "{b:?}");
    assert!(out.contains(r#""type":"worktree""#) && out.contains(&format!(r#""pwd":"{}""#, b.worktree_path)), "{out}");
    assert!(regex::Regex::new(r"^aitc-tower/fix-login-bug-[0-9a-f]{8}$").unwrap().is_match(&b.branch_name), "branch {}", b.branch_name);
    assert_eq!(s.rw.session_homes.get().get(ID).map(String::as_str), Some(&*r.to_string()));

    // Removed with the branch kept, the worktree can be made again: the session's
    // cwd is the removed worktree, so the repository comes from its home; the
    // second round reuses the kept aitc-tower/<id> branch.
    let url = format!("/api/sessions/{ID}/worktree");
    for round in 0..2 {
        let (code, out) = request(&s, "DELETE", &url, "{}").await;
        assert_eq!(code, StatusCode::OK, "round {round} remove: {out}");
        let (code, out) = request(&s, "POST", &url, "{}").await;
        assert_eq!(code, StatusCode::CREATED, "round {round} create: {out}");
    }
    assert_eq!(s.rw.bindings.by_session(ID).unwrap().branch_name, "aitc-tower/c1a0de00");

    // The fake copilot creates no session: its worktree and branch go away.
    let (code, out) = request(&s, "POST", "/api/sessions/send", &format!(r#"{{"prompt":"x","cwd":"{r}","worktree":true}}"#)).await;
    assert_eq!(code, StatusCode::OK, "{out}");
    assert_eq!(git(&["worktree", "list"]).lines().count(), 2, "main + the bound worktree");
    assert_eq!(git(&["branch", "--list", "aitc-tower/*"]).lines().count(), 2, "the kept send branch + the session's");

    let (code, _) = request(&s, "POST", "/api/sessions/send", &format!(r#"{{"prompt":"x","cwd":"{}","worktree":true}}"#, tmpdir().display())).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "non-git cwd");
}
