//! Editors, terminals, the event stream and restart.

use super::{Req, Server, err, ok, reply, tri};
use crate::jsonstore::lookup;
use crate::launch::{self as l, EditorResult, TerminalResult};
use crate::pathmatch::within;
use crate::paths;
use crate::store::STATUS_ACTIVE;
use crate::watch::{Event, TYPE_READY, TYPE_SNAPSHOT_END, stamp};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const SSE_HEARTBEAT: Duration = Duration::from_secs(25);

#[derive(Deserialize, Default)]
#[serde(default)]
struct FileBody {
    file: String,
    path: String,
}

impl FileBody {
    fn target(self) -> String {
        if self.file.is_empty() { self.path } else { self.file }
    }
}

impl Server {
    /// The registered project path that owns cwd, falling back to its git project key.
    fn project_path_for(&self, cwd: &str) -> String {
        let key = self.git.project_key(cwd).unwrap_or_default();
        let mut best = String::new();
        for p in self.all_projects() {
            if super::same_key(&p.main_repo_path, &key) {
                return paths::clean(&p.main_repo_path);
            }
            if within(cwd, &p.main_repo_path) && p.main_repo_path.len() > best.len() {
                best = paths::clean(&p.main_repo_path);
            }
        }
        if best.is_empty() { key } else { best }
    }

    fn launcher(&self, cwd: &str, which: &str) -> String {
        let r = self.rw.settings.resolved(&self.project_path_for(cwd));
        lookup(&r, &format!("launchers.{which}")).and_then(|v| v.as_str()).unwrap_or("").to_string()
    }
}

fn editor_reply(res: EditorResult, server_errors: &[&str]) -> Response {
    let status = match res.error.as_str() {
        "" => StatusCode::OK,
        e if server_errors.contains(&e) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    };
    reply(status, &res)
}

pub fn vscode(s: &Server, r: &Req) -> Response {
    let ss = tri!(s.session(r));
    let body: FileBody = tri!(r.json(true));
    let res = l::vscode(&s.work_dir(&ss), &body.target(), &s.launcher(&ss.cwd, "vscode"));
    editor_reply(res, &["vscode-not-on-path", "spawn-failed"])
}

pub fn idea(s: &Server, r: &Req) -> Response {
    let ss = tri!(s.session(r));
    let body: FileBody = tri!(r.json(true));
    let res = l::idea(&s.work_dir(&ss), &body.target(), &s.launcher(&ss.cwd, "idea"));
    editor_reply(res, &["idea-not-found", "spawn-failed"])
}

/// Where IntelliJ would be launched from (the setting, else auto-detection).
pub fn idea_path(s: &Server, _r: &Req) -> Response {
    let r = s.rw.settings.resolved("");
    let explicit = lookup(&r, "launchers.idea").and_then(|v| v.as_str()).unwrap_or("");
    ok(&json!({"path": l::find_idea(explicit).unwrap_or_default(), "configured": !explicit.is_empty()}))
}

pub fn terminal(s: &Server, r: &Req) -> Response {
    let ss = tri!(s.session(r));
    if ss.status == STATUS_ACTIVE {
        if let Some(pid) = ss.pid {
            return ok(&l::focus(pid));
        }
    }
    let dir = s.work_dir(&ss);
    if dir.is_empty() {
        return reply(StatusCode::BAD_REQUEST, &TerminalResult::err("session-missing-cwd"));
    }
    let Some(p) = s.provider_for(&ss.provider) else { return reply(StatusCode::BAD_REQUEST, &TerminalResult::err("unknown-provider")) };
    let c = match p.resume_command(&ss.id, &dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("api: resume command: {e}");
            return reply(StatusCode::BAD_REQUEST, &TerminalResult::err("session-not-resumable"));
        }
    };
    let argv: Vec<String> = std::iter::once(c.bin).chain(c.args).collect();
    let res = l::terminal(&c.dir, &argv);
    let status = match res.error.as_str() {
        "" => StatusCode::OK,
        "cwd-not-accessible" => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    reply(status, &res)
}

/// ready -> snapshot -> state.snapshot.end -> buffered and live events. The
/// client is subscribed before the snapshot is read, so events produced
/// meanwhile are delivered after state.snapshot.end.
pub async fn events(State(s): State<Arc<Server>>) -> Response {
    let Some(hub) = s.hub.clone() else { return err(StatusCode::SERVICE_UNAVAILABLE, "events-unavailable") };
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::convert::Infallible>>(16);
    tokio::spawn(async move {
        let (mut sub, id) = hub.subscribe();
        let send = |b: String| tx.send(Ok(Bytes::from(b)));
        let ready = Event { typ: TYPE_READY, data: json!({"at": stamp()}) };
        let h2 = hub.clone();
        let snap = tokio::task::spawn_blocking(move || h2.snapshot()).await.unwrap_or_default();
        let end = Event { typ: TYPE_SNAPSHOT_END, data: json!({"count": snap.len(), "at": stamp()}) };
        let mut alive = send(ready.frame()).await.is_ok();
        for e in snap.iter().chain([&end]) {
            alive = alive && send(e.frame()).await.is_ok();
        }
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + SSE_HEARTBEAT, SSE_HEARTBEAT);
        while alive {
            alive = tokio::select! {
                e = sub.recv() => match e {
                    Some(e) => send(e.frame()).await.is_ok(),
                    None => false,
                },
                _ = tick.tick() => send(": heartbeat\n\n".into()).await.is_ok(),
                _ = tx.closed() => false,
            };
        }
        hub.unsubscribe(id);
    });
    sse(Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)))
}

pub fn sse(body: Body) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache, no-transform"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        body,
    )
        .into_response()
}

pub fn restart(s: &Server, _r: &Req) -> Response {
    // A restart drops every running send stream (and kills its CLI), including
    // the one of an agent that asked for the restart, so it waits for them.
    let pending = s.sends.load(Ordering::SeqCst);
    if s.restarting.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        let (port, shutdown, sends, restarting, restart) = (s.port, s.shutdown.clone(), s.sends.clone(), s.restarting.clone(), s.restart);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            // ponytail: polling; a send that starts just before the spawn is still cut.
            while sends.load(Ordering::SeqCst) > 0 {
                std::thread::sleep(Duration::from_millis(500));
            }
            match restart(port) {
                Ok(()) => shutdown.notify_one(),
                Err(e) => {
                    restarting.store(false, Ordering::SeqCst);
                    eprintln!("api: restart: {e}");
                }
            }
        });
    }
    ok(&json!({"ok": true, "pendingSends": pending}))
}
