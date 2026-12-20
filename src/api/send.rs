//! POST /api/sessions/send: runs the session's CLI and streams its output.

use super::{Req, Server, err, launch::sse, tri, worktree::slug};
use crate::cli;
use crate::jsonstore::Binding;
use crate::paths;
use crate::util::parse_time;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio_stream::StreamExt;

const DISCOVER_SLACK: TimeDelta = TimeDelta::seconds(2);

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
struct SendBody {
    prompt: String,
    session_id: String,
    cwd: String,
    name: String,
    agent: String,
    model: String,
    #[serde(rename = "reasoningEffort")]
    effort: String,
    mode: String,
    /// The CLI for a new session (default: the configured one); an existing
    /// session always goes to the provider that holds it.
    provider: String,
    /// MCP servers to switch off for this run.
    #[serde(rename = "disabledMcpServers")]
    disabled_mcp: Vec<String>,
    /// Starts a new session in a new worktree of cwd's repository.
    worktree: bool,
}

/// A validated send, ready to run.
struct Prepared {
    body: SendBody,
    provider: String,
    cmd: cli::Command,
    worktree: Option<Binding>,
    run_dir: String,
}

pub async fn send(State(s): State<Arc<Server>>, body: Body) -> Response {
    let bytes = axum::body::to_bytes(body, super::MAX_BODY_BYTES).await.ok();
    let s2 = s.clone();
    let prep = tokio::task::spawn_blocking(move || s2.prepare_send(&Req { params: Default::default(), query: Default::default(), body: bytes }))
        .await
        .unwrap_or_else(|e| Err(super::internal("panic", e)));
    let p = tri!(prep);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    if let Some(wt) = &p.worktree {
        let frame = json!({"type": "worktree", "data": {"path": wt.worktree_path, "branch": wt.branch_name}});
        let _ = tx.send(frame.to_string().into_bytes());
    }
    s.sends.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(async move {
        let start = Utc::now();
        let code = cli::run(&p.cmd, &tx).await;
        let s2 = s.clone();
        let _ = tokio::task::spawn_blocking(move || s2.after_send(&p, start, code)).await;
        s.sends.fetch_sub(1, Ordering::SeqCst);
        drop(tx);
    });
    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx)
        .map(|f| Ok::<_, std::convert::Infallible>(Bytes::from([b"data: ".as_slice(), &f, b"\n\n"].concat())));
    sse(Body::from_stream(stream))
}

impl Server {
    fn prepare_send(&self, r: &Req) -> Result<Prepared, Response> {
        let body: SendBody = r.json(false)?;
        if body.prompt.trim().is_empty() {
            return Err(err(StatusCode::BAD_REQUEST, "prompt is required"));
        }
        let mut opts = cli::Options {
            prompt: body.prompt.clone(),
            session_id: body.session_id.clone(),
            cwd: body.cwd.clone(),
            name: body.name.clone(),
            agent: body.agent.clone(),
            model: body.model.clone(),
            effort: body.effort.clone(),
            mode: body.mode.clone(),
            disabled_mcp: body.disabled_mcp.clone(),
        };
        opts.validate().map_err(|e| err(StatusCode::BAD_REQUEST, &e))?;
        if !body.session_id.is_empty() && !crate::store::valid_session_id(&body.session_id) {
            return Err(err(StatusCode::BAD_REQUEST, "invalid session id"));
        }
        if body.session_id.is_empty() && !(paths::is_abs(&body.cwd) && std::path::Path::new(&body.cwd).is_dir()) {
            return Err(err(StatusCode::BAD_REQUEST, "cwd must be an existing absolute directory for a new session"));
        }
        let mut worktree = None;
        if body.worktree && body.session_id.is_empty() {
            let mut prefix = crate::util::random_hex(4);
            let name = slug(&body.name);
            if !name.is_empty() {
                prefix = format!("{name}-{prefix}");
            }
            let wt = self.new_worktree(&body.cwd, &prefix).ok_or_else(|| err(StatusCode::BAD_REQUEST, "cwd is not in a git repository"))?;
            self.add_worktree(&wt)?;
            // ponytail: runs in the worktree root even when cwd is a subdirectory.
            opts.cwd = wt.worktree_path.clone();
            worktree = Some(wt);
        }
        let (provider, cmd) = match self.prompt_command(opts.clone(), &body.provider) {
            Ok(pc) => pc,
            Err(e) => {
                if let Some(wt) = &worktree {
                    self.drop_worktree(wt, true);
                }
                return Err(err(StatusCode::BAD_REQUEST, &e));
            }
        };
        Ok(Prepared { body, provider, cmd, worktree, run_dir: opts.cwd })
    }

    /// Picks the CLI for a send and returns the provider's name. An existing
    /// session goes to the provider that holds it; one nobody knows goes to
    /// copilot. A new session goes to the named provider, else the default.
    fn prompt_command(&self, mut o: cli::Options, name: &str) -> Result<(String, cli::Command), String> {
        let mut name = name.to_string();
        if !o.session_id.is_empty() {
            name = "copilot".into();
            // The session's own dir, not the client's: a worktree or the way home.
            o.cwd = String::new();
            if let Ok(ss) = self.lookup_session(&o.session_id) {
                o.cwd = self.work_dir(&ss);
                name = ss.provider;
            }
        } else if name.is_empty() {
            name = self.reg.default_name();
        }
        let p = self.provider_for(&name).ok_or_else(|| format!("unknown provider {name:?}"))?;
        Ok((p.name().into(), p.prompt_command(&o)?))
    }

    /// Binds a new worktree to its session and remembers the agent used.
    fn after_send(&self, p: &Prepared, start: DateTime<Utc>, code: i32) {
        if let Some(wt) = &p.worktree {
            self.bind_new_session(wt.clone(), start, &p.body.cwd, &p.body.name);
        }
        // Agents and new-session discovery are Copilot's (agent list, session store).
        if code < 0 || p.provider != "copilot" {
            return;
        }
        let mut id = p.body.session_id.clone();
        // An empty agent has nothing to persist, so new-session discovery is skipped.
        if id.is_empty() && !p.body.agent.is_empty() {
            id = self.discover_session(start, &p.run_dir, &p.body.name);
        }
        if !id.is_empty() {
            if let Err(e) = self.rw.session_agents.set(&id, &p.body.agent) {
                eprintln!("api: persist agent: {e}");
            }
        }
    }

    /// Binds the worktree a new session ran in to that session, found by its
    /// cwd; the directory the user asked for becomes its home. A worktree no
    /// session claims is removed, unless it holds changes or commits.
    fn bind_new_session(&self, mut wt: Binding, start: DateTime<Utc>, home: &str, name: &str) {
        if let Some(ss) = self.other_sessions(&wt.worktree_path).into_iter().find(|ss| paths::same_dir(&ss.cwd, &wt.worktree_path)) {
            wt.session_id = ss.id;
        }
        if wt.session_id.is_empty() {
            wt.session_id = self.discover_session(start, &wt.worktree_path, name);
        }
        if wt.session_id.is_empty() {
            self.drop_worktree(&wt, false);
            return;
        }
        if let Err(e) = self.rw.session_homes.set(&wt.session_id, home) {
            eprintln!("api: store session home: {e}");
        }
        if let Err(e) = self.rw.bindings.bind(&wt) {
            eprintln!("api: bind new session worktree: {e}");
        }
    }

    /// The id of a session started by a send: first among DB sessions created
    /// after start, then among recently written workspace.yaml files.
    fn discover_session(&self, start: DateTime<Utc>, cwd: &str, name: &str) -> String {
        let since = start - DISCOVER_SLACK;
        for attempt in 0..5 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(400));
            }
            if let Ok(list) = self.st.list_sessions("", 25, 0) {
                let hit = list.into_iter().find(|ss| {
                    parse_time(&ss.created_at).is_some_and(|t| t >= since) && paths::same_dir(&ss.cwd, cwd) && (name.is_empty() || ss.name == name)
                });
                if let Some(ss) = hit {
                    return ss.id;
                }
            }
            let id = self.scan_workspaces(since, cwd, name);
            if !id.is_empty() {
                return id;
            }
        }
        String::new()
    }

    fn scan_workspaces(&self, since: DateTime<Utc>, cwd: &str, name: &str) -> String {
        let mut best: Option<(DateTime<Utc>, String)> = None;
        for id in self.st.list_state_dirs() {
            let Ok(m) = std::fs::metadata(self.st.state_dir.join(&id).join("workspace.yaml")) else { continue };
            let Ok(modified) = m.modified().map(DateTime::<Utc>::from) else { continue };
            if modified < since || best.as_ref().is_some_and(|(at, _)| modified <= *at) {
                continue;
            }
            if let Some(ws) = self.st.read_workspace(&id) {
                if paths::same_dir(&ws.cwd, cwd) && (name.is_empty() || ws.name == name) {
                    best = Some((modified, id));
                }
            }
        }
        best.map(|(_, id)| id).unwrap_or_default()
    }
}
