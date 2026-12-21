//! Session lists, detail, search and the merge of all providers' sessions.
//!
//! Copilot sessions come from the store, which has more fields than the
//! provider interface (refs, branch, last reply); the other providers'
//! sessions are converted to the same shape and merged in here.

use super::{Req, Server, WORKERS, err, internal, is_not_found, ok, projects::Candidate, tri};
use crate::jsonstore::SendFailure;
use crate::provider::{self, Provider};
use crate::store::{self, ChronoItem, ChronologyPage, Checkpoint, STATUS_ACTIVE, STATUS_INACTIVE, SearchResult, Session, SessionCwd};
use crate::util::{html_escape, parallel_map, parse_time};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;

const DEFAULT_LIST_LIMIT: i64 = 50;
const MAX_LIST_LIMIT: i64 = 200;

/// A non-Copilot session in the API's session shape.
pub fn from_provider(ps: provider::Session) -> Session {
    Session {
        id: ps.id,
        name: ps.name,
        cwd: ps.cwd,
        summary: ps.summary,
        created_at: ps.created_at,
        updated_at: ps.updated_at,
        turn_count: ps.turn_count,
        status: if ps.status == STATUS_ACTIVE { STATUS_ACTIVE } else { STATUS_INACTIVE }.into(),
        pid: (ps.pid > 0).then_some(ps.pid),
        provider: ps.provider,
        ..Default::default()
    }
}

/// Orders sessions by updated_at, newest first.
pub fn sort_newest(list: &mut [Session]) {
    list.sort_by_key(|s| std::cmp::Reverse(parse_time(&s.updated_at)));
}

/// A session's cwd for project matching; active is known for non-Copilot
/// sessions, Copilot ones are probed with the store.
pub struct CwdRow {
    pub row: SessionCwd,
    pub active: bool,
    pub provider: String,
}

#[derive(Serialize)]
struct Detail<'a> {
    #[serde(flatten)]
    session: &'a Session,
    #[serde(flatten)]
    page: ChronologyPage,
    checkpoints: Vec<Checkpoint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failures: Vec<SendFailure>,
}

impl Server {
    /// Fills agent, the custom name, project_key and the live branch of active sessions.
    pub fn enrich(&self, sessions: &mut [Session]) {
        let agents = self.rw.session_agents.get();
        let names = self.rw.session_names.get();
        let probes = parallel_map(sessions, WORKERS, |s| {
            if s.cwd.is_empty() {
                return (None, None);
            }
            let branch = if s.status == STATUS_ACTIVE { self.git.active_branch(&s.cwd) } else { None };
            (self.git.project_key(&s.cwd), branch)
        });
        for (s, (key, branch)) in sessions.iter_mut().zip(probes) {
            if s.provider.is_empty() {
                s.provider = "copilot".into();
            }
            if let Some(a) = agents.get(&s.id).filter(|a| !a.is_empty()) {
                s.agent = Some(a.clone());
            }
            if let Some(n) = names.get(&s.id).filter(|n| !n.is_empty()) {
                s.name = n.clone();
            }
            if key.is_some() {
                s.project_key = key;
            }
            if branch.is_some() {
                s.branch = branch;
            }
        }
    }

    /// All sessions of the providers other than Copilot whose cwd starts with
    /// cwd_prefix. History is read from files, so a provider whose CLI is not
    /// installed still lists its sessions.
    pub fn other_sessions(&self, cwd_prefix: &str) -> Vec<Session> {
        let mut out = vec![];
        for p in self.others() {
            match p.list_sessions(cwd_prefix, 0, 0) {
                Ok(list) => out.extend(list.into_iter().map(from_provider)),
                Err(e) => eprintln!("warning: provider {} list failed: {e}", p.name()),
            }
        }
        out
    }

    /// The provider other than Copilot that holds session id.
    pub fn session_provider(&self, id: &str) -> Option<(Arc<dyn Provider>, provider::Session)> {
        self.others().into_iter().find_map(|p| p.get_session(id).ok().map(|s| (p, s)))
    }

    /// Session id from the Copilot store, then from the other providers.
    pub fn lookup_session(&self, id: &str) -> Result<Session, store::Error> {
        match self.st.get_session(id) {
            Err(store::Error::NotFound) => {
                self.session_provider(id).map(|(_, ps)| from_provider(ps)).ok_or(store::Error::NotFound)
            }
            r => r,
        }
    }

    /// The live sessions of all providers.
    fn all_active(&self) -> Result<Vec<Session>, store::Error> {
        let mut list = self.st.active_sessions()?;
        list.extend(self.other_sessions("").into_iter().filter(|s| s.status == STATUS_ACTIVE));
        Ok(list)
    }

    /// store.session_cwds over all providers, newest first; limit <= 0 means all.
    pub fn session_cwds(&self, limit: i64) -> Vec<CwdRow> {
        let mut rows: Vec<CwdRow> = self
            .st
            .session_cwds(limit)
            .unwrap_or_else(|e| {
                eprintln!("api: session cwds: {e}");
                vec![]
            })
            .into_iter()
            .map(|row| CwdRow { row, active: false, provider: "copilot".into() })
            .collect();
        rows.extend(self.other_sessions("").into_iter().map(|s| CwdRow {
            active: s.status == STATUS_ACTIVE,
            provider: s.provider,
            row: SessionCwd { id: s.id, cwd: s.cwd, updated_at: s.updated_at },
        }));
        rows.sort_by_key(|r| std::cmp::Reverse(parse_time(&r.row.updated_at)));
        if limit > 0 {
            rows.truncate(limit as usize);
        }
        rows
    }

    /// Serves sessions the Copilot store does not know (Claude, Codex) in the
    /// same shape as detail.
    /// ponytail: whole conversation in one page; page it if sessions get huge.
    fn provider_detail(&self, id: &str) -> Response {
        let Some((p, ps)) = self.session_provider(id) else { return err(StatusCode::NOT_FOUND, "Session not found") };
        let turns = p.get_turns(id, 0, 0).unwrap_or_else(|e| {
            eprintln!("api: {} turns: {e}", p.name());
            vec![]
        });
        let mut ss = [from_provider(ps)];
        self.enrich(&mut ss);
        ok(&Detail {
            session: &ss[0],
            page: ChronologyPage { chronology: turns_to_chronology(&turns), ..Default::default() },
            checkpoints: vec![],
            failures: self.rw.send_failures.get(id),
        })
    }

    /// Matches q against the name and first prompt of non-Copilot sessions,
    /// case-insensitively.
    /// ponytail: metadata only; full-text search over their files (GBs of
    /// JSONL) needs an index like Copilot's.
    fn search_others(&self, q: &str) -> Vec<SearchResult> {
        let q = q.to_lowercase();
        self.other_sessions("")
            .into_iter()
            .filter_map(|s| {
                let mut text = s.name.clone();
                if let Some(sum) = s.summary.as_ref().filter(|sum| **sum != s.name) {
                    text = format!("{text} · {sum}");
                }
                // The UI renders snippets as HTML (FTS marks matches).
                text.to_lowercase().contains(&q).then(|| SearchResult { snippet: html_escape(&text), session: s, rank: 0.0 })
            })
            .collect()
    }
}

/// Pairs each user message with the assistant replies that follow it, as one
/// Copilot-style turn.
pub fn turns_to_chronology(turns: &[provider::Turn]) -> Vec<ChronoItem> {
    let mut items: Vec<ChronoItem> = vec![];
    for t in turns {
        if t.role == "user" || items.is_empty() {
            let idx = items.len() as i64;
            items.push(ChronoItem { kind: "turn".into(), turn_index: Some(idx), timestamp: t.timestamp.clone(), ..Default::default() });
        }
        let it = items.last_mut().expect("pushed");
        if t.role == "user" {
            it.user_message = t.content.clone();
            it.started_at = t.timestamp.clone();
            continue;
        }
        if !t.timestamp.is_empty() {
            it.ended_at = t.timestamp.clone();
        }
        if it.assistant_response.is_empty() {
            it.assistant_response = t.content.clone();
        } else {
            it.assistant_response = format!("{}\n\n{}", it.assistant_response, t.content);
        }
    }
    items
}

/// Merges the sessions of all providers, newest first.
pub fn list(s: &Server, r: &Req) -> Response {
    let limit = match r.int("limit", DEFAULT_LIST_LIMIT) {
        n if n <= 0 => DEFAULT_LIST_LIMIT,
        n => n.min(MAX_LIST_LIMIT),
    };
    let offset = r.int("offset", 0).max(0);
    let list = if r.query("active_only") == "true" {
        s.all_active()
    } else {
        let cwd = r.query("cwd");
        s.st.list_sessions(cwd, offset + limit, 0).map(|mut l| {
            l.extend(s.other_sessions(cwd));
            l
        })
    };
    let mut list = tri!(list.map_err(|e| internal("list sessions", e)));
    sort_newest(&mut list);
    let mut list: Vec<Session> = list.into_iter().skip(offset as usize).take(limit as usize).collect();
    s.enrich(&mut list);
    ok(&list)
}

pub fn active(s: &Server, _r: &Req) -> Response {
    let mut list = tri!(s.all_active().map_err(|e| internal("active sessions", e)));
    sort_newest(&mut list);
    s.enrich(&mut list);
    ok(&list)
}

pub fn detail(s: &Server, r: &Req) -> Response {
    let id = r.param("id");
    if !store::valid_session_id(id) {
        return err(StatusCode::BAD_REQUEST, "invalid session id");
    }
    let cursor = match r.query("cursor") {
        "" => None,
        c => Some(tri!(c.parse::<i64>().map_err(|_| err(StatusCode::BAD_REQUEST, "invalid cursor")))),
    };
    let ss = match s.st.get_session(id) {
        Err(e) if is_not_found(&e) => return s.provider_detail(id),
        r => tri!(r.map_err(|e| internal("get session", e))),
    };
    let mut ss = [ss];
    s.enrich(&mut ss);
    let page = s.st.chronology(id, cursor, r.int("limit", 0));
    let cps = page.as_ref().ok().map(|_| s.st.checkpoints(id));
    match (page, cps) {
        (Ok(page), Some(Ok(checkpoints))) => {
            ok(&Detail { session: &ss[0], page, checkpoints, failures: s.rw.send_failures.get(id) })
        }
        (Err(e), _) | (_, Some(Err(e))) => internal("session detail", e),
        _ => internal("session detail", "unreachable"),
    }
}

/// Content search needs Copilot's FTS index; other providers' sessions are
/// always searchable by name and first prompt.
pub fn search_status(s: &Server, _r: &Req) -> Response {
    ok(&json!({"available": s.st.search_available() || !s.others().is_empty()}))
}

pub fn search(s: &Server, r: &Req) -> Response {
    let q = r.query("q").trim();
    let limit = r.int("limit", 0).max(0) as usize;
    let mut res = match s.st.search(q, limit) {
        Ok(res) => res,
        Err(e @ (store::Error::QueryRequired | store::Error::QueryTooLong)) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
        Err(e @ (store::Error::FtsUnavailable | store::Error::FtsTimeout)) => {
            if s.others().is_empty() {
                return err(StatusCode::SERVICE_UNAVAILABLE, &e.to_string());
            }
            vec![]
        }
        Err(e) => return internal("search", e),
    };
    res.extend(s.search_others(q));
    res.truncate(if limit == 0 { store::DEFAULT_SEARCH } else { limit });
    let mut cards: Vec<Session> = res.iter().map(|r| r.session.clone()).collect();
    s.enrich(&mut cards);
    for (r, c) in res.iter_mut().zip(cards) {
        r.session = c;
    }
    ok(&res)
}

pub fn files(s: &Server, r: &Req) -> Response {
    let id = r.param("id");
    if !store::valid_session_id(id) {
        return err(StatusCode::BAD_REQUEST, "invalid session id");
    }
    let ss = match s.lookup_session(id) {
        Err(e) if !is_not_found(&e) => return internal("get session", e),
        r => r.ok(),
    };
    let Some(ss) = ss.filter(|ss| !ss.cwd.is_empty() && std::path::Path::new(&ss.cwd).is_dir()) else {
        return err(StatusCode::NOT_FOUND, "session or cwd not found");
    };
    let files = crate::gitx::rank(&s.git.list_files(&ss.cwd), r.query("q"), crate::gitx::DEFAULT_RANK_LIMIT);
    ok(&json!({"files": files}))
}

/// Serves a png/jpg/svg the session mentions; a relative path is resolved in
/// the session's work dir. Only image types, so the chat can show charts.
pub fn image(s: &Server, r: &Req) -> Response {
    use axum::http::header;
    use axum::response::IntoResponse;
    let id = r.param("id");
    if !store::valid_session_id(id) {
        return err(StatusCode::BAD_REQUEST, "invalid session id");
    }
    let rel = std::path::Path::new(r.query("path"));
    let Some(mime) = image_mime(rel) else { return err(StatusCode::BAD_REQUEST, "not a png/jpg/svg") };
    let path = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        let ss = match s.lookup_session(id) {
            Ok(ss) => ss,
            Err(e) if is_not_found(&e) => return err(StatusCode::NOT_FOUND, "session not found"),
            Err(e) => return internal("get session", e),
        };
        std::path::Path::new(&s.work_dir(&ss)).join(rel)
    };
    match std::fs::metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= MAX_IMAGE_BYTES => {}
        Ok(m) if m.is_file() => return err(StatusCode::PAYLOAD_TOO_LARGE, "image too large"),
        _ => return err(StatusCode::NOT_FOUND, "image not found"),
    }
    match std::fs::read(&path) {
        // The sandbox CSP keeps scripts in an SVG opened directly from running on this origin.
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; style-src 'unsafe-inline'"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => err(StatusCode::NOT_FOUND, "image not found"),
    }
}

const MAX_IMAGE_BYTES: u64 = 20 << 20;

fn image_mime(p: &std::path::Path) -> Option<&'static str> {
    match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

/// Lists one provider's sessions and the project roots they use that are not
/// registered yet.
pub fn import_sessions(s: &Server, r: &Req) -> Response {
    let name = r.param("provider");
    let Some(p) = s.provider_for(name) else { return err(StatusCode::NOT_FOUND, "provider not found") };
    let sessions = match p.list_sessions("", 0, 0) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("api: import {name} sessions: {e}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to list {name} sessions: {e}"));
        }
    };
    let rows: Vec<CwdRow> = sessions
        .iter()
        .map(|ss| CwdRow {
            row: SessionCwd { id: ss.id.clone(), cwd: ss.cwd.clone(), updated_at: ss.updated_at.clone() },
            active: false,
            provider: name.into(),
        })
        .collect();
    let candidates: Vec<Candidate> = s.candidates_from(&rows);
    ok(&json!({
        "imported": sessions.len(),
        "candidates": candidates,
        "message": format!("Found {} {name} session(s). They are now visible in the main sessions list.", sessions.len()),
    }))
}
