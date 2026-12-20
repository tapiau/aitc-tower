//! Projects: the CLI's data.db list plus custom ones, their order, import and purge.

use super::sessions::CwdRow;
use super::{Req, Server, WORKERS, err, ok, reply, same_key, store_error, tri, valid_key};
use crate::pathmatch::within;
use crate::paths;
use crate::store::{Project, STATUS_ACTIVE};
use crate::util::{parallel_map, parse_time};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

const ACTIVITY_WINDOW: i64 = 500;

/// A project root found in sessions that is not registered yet.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub path: String,
    pub name: String,
    pub sessions: usize,
    pub last_used: String,
    /// Sessions per tool (copilot, claude, codex).
    pub providers: BTreeMap<String, usize>,
}

impl Server {
    /// The union of data.db and custom projects, data.db first; keys are not filled.
    pub fn all_projects(&self) -> Vec<Project> {
        let mut list = self.st.projects().unwrap_or_else(|e| {
            eprintln!("api: data.db projects: {e}");
            vec![]
        });
        let seen: HashSet<String> = list.iter().map(|p| paths::clean(&p.main_repo_path)).collect();
        for c in self.rw.projects.list() {
            if !seen.contains(&paths::clean(&c.main_repo_path)) {
                list.push(Project {
                    id: c.id,
                    name: c.name,
                    main_repo_path: c.main_repo_path,
                    created_at: c.created_at,
                    source: c.source,
                    ..Default::default()
                });
            }
        }
        list
    }

    /// Project keys for distinct cwds, resolved with bounded concurrency.
    pub fn cwd_keys(&self, cwds: &[&str]) -> HashMap<String, String> {
        let mut uniq: Vec<&str> = cwds.iter().copied().filter(|c| !c.is_empty()).collect();
        uniq.sort_unstable();
        uniq.dedup();
        let keys = parallel_map(&uniq, WORKERS, |c| self.git.project_key(c));
        uniq.into_iter().zip(keys).filter_map(|(c, k)| Some((c.to_string(), k?))).collect()
    }

    /// The ids of sessions belonging to the project and the live ones among them.
    fn project_sessions(&self, key: &str) -> (Vec<String>, Vec<String>) {
        let rows = self.session_cwds(0);
        let outside: Vec<&str> = rows.iter().filter(|r| !within(&r.row.cwd, key)).map(|r| r.row.cwd.as_str()).collect();
        let keys = self.cwd_keys(&outside);
        let (mut ids, mut active) = (vec![], vec![]);
        for r in &rows {
            if !within(&r.row.cwd, key) && !same_key(keys.get(&r.row.cwd).map(String::as_str).unwrap_or(""), key) {
                continue;
            }
            ids.push(r.row.id.clone());
            if r.active || self.st.session_status(&r.row.id).0 == STATUS_ACTIVE {
                active.push(r.row.id.clone());
            }
        }
        (ids, active)
    }

    /// Project roots found in sessions of all providers that are not registered yet.
    fn candidates(&self) -> Vec<Candidate> {
        self.candidates_from(&self.session_cwds(0))
    }

    /// Groups session cwds (newest first) by project root.
    pub fn candidates_from(&self, rows: &[CwdRow]) -> Vec<Candidate> {
        let cwds: Vec<&str> = rows.iter().map(|r| r.row.cwd.as_str()).collect();
        let keys = self.cwd_keys(&cwds);
        let known: HashSet<String> = self.all_projects().iter().map(|p| paths::resolve(&p.main_repo_path)).collect();
        let mut by_path: BTreeMap<String, Candidate> = BTreeMap::new();
        for CwdRow { row, provider, .. } in rows {
            let root = keys.get(&row.cwd).cloned().unwrap_or_else(|| row.cwd.clone());
            if !paths::is_abs(&root) {
                continue;
            }
            let root = paths::resolve(&root);
            if known.contains(&root) {
                continue;
            }
            if !by_path.contains_key(&root) {
                if !std::path::Path::new(&root).is_dir() {
                    continue;
                }
                let c = Candidate { path: root.clone(), name: paths::base(&root), sessions: 0, last_used: row.updated_at.clone(), providers: BTreeMap::new() };
                by_path.insert(root.clone(), c);
            }
            let c = by_path.get_mut(&root).expect("inserted");
            c.sessions += 1;
            *c.providers.entry(if provider.is_empty() { "copilot".into() } else { provider.clone() }).or_default() += 1;
        }
        let mut out: Vec<Candidate> = by_path.into_values().collect();
        out.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        out
    }
}

pub fn list(s: &Server, _r: &Req) -> Response {
    let mut projects = s.all_projects();
    let probes = parallel_map(&projects, WORKERS, |p| (s.git.project_key(&p.main_repo_path), s.git.active_branch(&p.main_repo_path)));
    for (p, (key, branch)) in projects.iter_mut().zip(probes) {
        p.project_key = key;
        if let Some(b) = branch {
            p.branch = b;
        }
    }
    let rows = s.session_cwds(ACTIVITY_WINDOW);
    let cwds: Vec<&str> = rows.iter().map(|r| r.row.cwd.as_str()).collect();
    let keys = s.cwd_keys(&cwds);
    let activity: Vec<_> = projects
        .iter()
        .map(|p| {
            let mut at = parse_time(p.last_opened_at.as_deref().unwrap_or(""));
            if at.is_none() {
                at = parse_time(&p.created_at);
            }
            // rows are newest first
            let hit = rows.iter().find(|r| {
                within(&r.row.cwd, &p.main_repo_path)
                    || p.project_key.as_deref().is_some_and(|k| same_key(keys.get(&r.row.cwd).map(String::as_str).unwrap_or(""), k))
            });
            if let Some(t) = hit.and_then(|r| parse_time(&r.row.updated_at)) {
                at = Some(t);
            }
            at
        })
        .collect();
    let mut rank: HashMap<String, usize> = HashMap::new();
    for (i, p) in s.rw.order.get().iter().enumerate() {
        rank.entry(paths::clean(p)).or_insert(i);
    }
    let mut idx: Vec<usize> = (0..projects.len()).collect();
    idx.sort_by(|&a, &b| {
        let ra = rank.get(&paths::clean(&projects[a].main_repo_path));
        let rb = rank.get(&paths::clean(&projects[b].main_repo_path));
        match (ra, rb) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => activity[b].cmp(&activity[a]),
        }
    });
    let out: Vec<&Project> = idx.iter().map(|&i| &projects[i]).collect();
    ok(&out)
}

pub fn put_order(s: &Server, r: &Req) -> Response {
    #[derive(Deserialize, Default)]
    struct Body {
        order: Option<Vec<String>>,
    }
    let body: Body = tri!(r.json(false));
    let Some(order) = body.order else { return err(StatusCode::BAD_REQUEST, "order must be an array of strings") };
    tri!(s.rw.order.set(order).map_err(store_error));
    ok(&json!({"ok": true}))
}

pub fn add(s: &Server, r: &Req) -> Response {
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Body {
        folder_path: String,
        name: String,
    }
    let body: Body = tri!(r.json(false));
    if paths::is_abs(&body.folder_path) {
        let target = paths::resolve(&body.folder_path);
        if s.all_projects().iter().any(|p| p.source.is_empty() && paths::resolve(&p.main_repo_path) == target) {
            return err(StatusCode::CONFLICT, "project already exists");
        }
    }
    let p = tri!(s.rw.projects.add(&body.folder_path, body.name.trim()).map_err(store_error));
    let out = Project {
        project_key: s.git.project_key(&p.main_repo_path),
        id: p.id,
        name: p.name,
        main_repo_path: p.main_repo_path,
        created_at: p.created_at,
        source: p.source,
        ..Default::default()
    };
    reply(StatusCode::CREATED, &out)
}

pub fn summary(s: &Server, r: &Req) -> Response {
    let key = r.param("key");
    if !valid_key(key) {
        return err(StatusCode::BAD_REQUEST, "invalid project key");
    }
    let (ids, active) = s.project_sessions(key);
    ok(&json!({"projectKey": key, "counts": s.rw.summary(key, &ids), "activeSessionIds": active}))
}

pub fn purge(s: &Server, r: &Req) -> Response {
    let key = r.param("key");
    if !valid_key(key) {
        return err(StatusCode::BAD_REQUEST, "invalid project key");
    }
    let (ids, active) = s.project_sessions(key);
    if !active.is_empty() {
        return reply(StatusCode::CONFLICT, &json!({"error": "active_sessions", "sessionIds": active}));
    }
    if s.rw.summary(key, &ids).values().sum::<usize>() == 0 {
        return err(StatusCode::NOT_FOUND, "unknown project");
    }
    let res = tri!(s.rw.purge(key, &ids).map_err(store_error));
    if r.query("removeWorktrees") == "true" {
        for p in &res.worktree_paths {
            if let Err(e) = s.git.worktree_remove(key, p, true)
                && std::path::Path::new(p).exists() {
                    eprintln!("api: remove worktree: {e}");
                }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

pub fn worktrees(s: &Server, r: &Req) -> Response {
    let key = r.param("key");
    if !valid_key(key) {
        return err(StatusCode::BAD_REQUEST, "invalid project key");
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Item {
        path: String,
        branch: String,
        head: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        session_id: String,
        bound: bool,
    }
    let mut bound: BTreeMap<String, crate::jsonstore::Binding> =
        s.rw.bindings.by_project(key).into_iter().map(|b| (b.worktree_path.clone(), b)).collect();
    let list = s.git.worktree_list(key).unwrap_or_else(|e| {
        eprintln!("api: worktree list: {e}");
        vec![]
    });
    let mut out: Vec<Item> = list
        .into_iter()
        .map(|wt| {
            let b = bound.remove(&wt.path);
            Item { bound: b.is_some(), session_id: b.map(|b| b.session_id).unwrap_or_default(), path: wt.path, branch: wt.branch, head: wt.head }
        })
        .collect();
    out.extend(bound.into_values().map(|b| Item { path: b.worktree_path, branch: b.branch_name, head: String::new(), session_id: b.session_id, bound: true }));
    ok(&out)
}

/// Whether the import was already offered and what could be imported.
pub fn import_candidates(s: &Server, r: &Req) -> Response {
    let asked = s.rw.onboarding.get().project_import_asked;
    let list = if !asked || r.query("force") == "1" { s.candidates() } else { vec![] };
    ok(&json!({"asked": asked, "candidates": list}))
}

/// Registers the chosen paths; an empty list just records the decision.
pub fn import(s: &Server, r: &Req) -> Response {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Body {
        paths: Vec<String>,
    }
    let body: Body = tri!(r.json(false));
    let allowed: HashSet<String> = s.candidates().into_iter().map(|c| c.path).collect();
    let mut added = 0;
    for p in &body.paths {
        if !allowed.contains(&paths::resolve(p.trim())) {
            continue;
        }
        match s.rw.projects.add(p, "") {
            Ok(_) => added += 1,
            Err(crate::jsonstore::Error::Duplicate(_)) => {}
            Err(e) => return store_error(e),
        }
    }
    if let Err(e) = s.rw.onboarding.mark_import_asked() {
        return store_error(e);
    }
    ok(&json!({"added": added}))
}
