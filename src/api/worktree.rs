//! Session worktrees: create, inspect and remove, and where a session runs.

use super::{Req, Server, err, internal, ok, reply, store_error, tri};
use crate::jsonstore::{self, Binding};
use crate::paths;
use crate::store::{self, Session};
use axum::http::StatusCode;
use axum::response::Response;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

static NON_ALNUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

/// Lowercases s and joins its alphanumeric runs with "-", at most 64 chars.
pub fn slug(s: &str) -> String {
    let name = NON_ALNUM.replace_all(&s.to_lowercase(), "-").trim_matches('-').to_string();
    if name.len() > 64 { name[..64].trim_matches('-').to_string() } else { name }
}

fn sanitize_project_name(path: &str) -> String {
    match slug(&paths::base(path)) {
        n if n.is_empty() => "project".into(),
        n => n,
    }
}

/// The first 8 ASCII alphanumeric characters of a session id.
fn id_prefix(id: &str) -> String {
    id.chars().filter(char::is_ascii_alphanumeric).take(8).collect()
}

impl Server {
    /// Loads the {id} session of any provider, replying 400/404 itself on failure.
    pub fn session(&self, r: &Req) -> Result<Session, Response> {
        let id = r.param("id");
        if !store::valid_session_id(id) {
            return Err(err(StatusCode::BAD_REQUEST, "invalid-session-id"));
        }
        match self.lookup_session(id) {
            Ok(s) => Ok(s),
            Err(store::Error::NotFound) => Err(err(StatusCode::NOT_FOUND, "session-not-found")),
            Err(e) => Err(internal("get session", e)),
        }
    }

    /// Where the session's agent runs: its bound worktree, else its home.
    /// Copilot keeps the worktree as its cwd after the worktree is removed, so
    /// the home is remembered until the session's cwd is back there.
    pub fn work_dir(&self, ss: &Session) -> String {
        if let Some(b) = self.rw.bindings.by_session(&ss.id) {
            return b.worktree_path;
        }
        let Some(home) = self.rw.session_homes.get().remove(&ss.id).filter(|h| !h.is_empty()) else { return ss.cwd.clone() };
        if paths::same_dir(&home, &ss.cwd)
            && let Err(e) = self.rw.session_homes.set(&ss.id, "") {
                eprintln!("api: clear session home: {e}");
            }
        home
    }

    fn worktree_info(&self, b: &Binding) -> Value {
        let dirty = self.git.status_dirty(&b.worktree_path).unwrap_or(false);
        let can = self.git.branch_exists(&b.project_key, &b.branch_name) && self.git.is_ancestor(&b.project_key, &b.branch_name, "HEAD");
        json!({"bound": true, "worktreePath": b.worktree_path, "branchName": b.branch_name, "dirty": dirty, "canDeleteBranch": can})
    }

    /// Plans the worktree <root>/<project>/<prefix> on branch aitc-tower/<prefix>
    /// for the repository of cwd.
    pub fn new_worktree(&self, cwd: &str, prefix: &str) -> Option<Binding> {
        let key = self.git.project_key(cwd).filter(|_| !prefix.is_empty())?;
        let path = format!("{}/{}/{prefix}", self.rw.settings.worktrees_root(), sanitize_project_name(&key));
        Some(Binding { worktree_path: paths::clean(&path), project_key: key, branch_name: format!("aitc-tower/{prefix}"), ..Default::default() })
    }

    /// Creates the worktree on a new branch, or on the existing one when reuse
    /// is set; returns whether the branch was reused, or the error reply.
    pub fn add_worktree(&self, b: &Binding, reuse: bool) -> Result<bool, Response> {
        let exists = self.git.branch_exists(&b.project_key, &b.branch_name);
        if exists && !reuse {
            return Err(err(StatusCode::CONFLICT, "branch-exists"));
        }
        std::fs::create_dir_all(paths::dir(&b.worktree_path)).map_err(|e| internal("worktree mkdir", e))?;
        self.git.worktree_add(&b.project_key, &b.worktree_path, &b.branch_name, !exists).map(|()| exists).map_err(|e| {
            eprintln!("api: worktree add: {e}");
            err(StatusCode::INTERNAL_SERVER_ERROR, "worktree-add-failed")
        })
    }

    /// Removes the worktree and branch; without force git keeps a dirty
    /// worktree and an unmerged branch.
    pub fn drop_worktree(&self, b: &Binding, force: bool) {
        if let Err(e) = self.git.worktree_remove(&b.project_key, &b.worktree_path, force) {
            eprintln!("api: worktree remove: {e}");
            return;
        }
        if let Err(e) = self.git.delete_branch(&b.project_key, &b.branch_name, force) {
            eprintln!("api: delete branch: {e}");
        }
    }
}

pub fn status(s: &Server, r: &Req) -> Response {
    let ss = tri!(s.session(r));
    match s.rw.bindings.by_session(&ss.id) {
        Some(b) => ok(&s.worktree_info(&b)),
        None => ok(&json!({"bound": false})),
    }
}

pub fn create(s: &Server, r: &Req) -> Response {
    let ss = tri!(s.session(r));
    if let Some(b) = s.rw.bindings.by_session(&ss.id) {
        return ok(&s.worktree_info(&b));
    }
    // The home, not ss.cwd: that may still be an earlier, removed worktree.
    let home = s.work_dir(&ss);
    let Some(mut b) = s.new_worktree(&home, &id_prefix(&ss.id)) else { return err(StatusCode::BAD_REQUEST, "invalid-project") };
    if let Some(other) = s.rw.bindings.by_path(&b.worktree_path) {
        return reply(StatusCode::CONFLICT, &json!({"error": "already-bound", "boundSessionId": other.session_id}));
    }
    // The session's branch kept by an earlier removal is checked out again.
    let reused = tri!(s.add_worktree(&b, true));
    b.session_id = ss.id.clone();
    if let Err(e) = s.rw.session_homes.set(&ss.id, &home) {
        eprintln!("api: store session home: {e}");
    }
    if let Err(e) = s.rw.bindings.bind(&b) {
        if !reused {
            s.drop_worktree(&b, true);
        } else if let Err(e) = s.git.worktree_remove(&b.project_key, &b.worktree_path, true) {
            eprintln!("api: worktree remove: {e}");
        }
        return match e {
            jsonstore::Error::AlreadyBound(id) => reply(StatusCode::CONFLICT, &json!({"error": "already-bound", "boundSessionId": id})),
            e => store_error(e),
        };
    }
    let bound = s.rw.bindings.by_path(&b.worktree_path).unwrap_or(b);
    reply(StatusCode::CREATED, &s.worktree_info(&bound))
}

pub fn remove(s: &Server, r: &Req) -> Response {
    let ss = tri!(s.session(r));
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Body {
        force: bool,
        delete_branch: bool,
    }
    let body: Body = tri!(r.json(true));
    let Some(b) = s.rw.bindings.by_session(&ss.id) else { return err(StatusCode::NOT_FOUND, "not-bound") };
    let info = s.worktree_info(&b);
    if info["dirty"] == true && !body.force {
        return err(StatusCode::CONFLICT, "dirty");
    }
    if body.delete_branch && !body.force && info["canDeleteBranch"] != true {
        return err(StatusCode::CONFLICT, "branch-not-merged");
    }
    if let Err(e) = s.git.worktree_remove(&b.project_key, &b.worktree_path, body.force)
        && std::path::Path::new(&b.worktree_path).exists() {
            eprintln!("api: worktree remove: {e}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, "worktree-remove-failed");
        }
    let mut branch_deleted = false;
    if body.delete_branch && s.git.branch_exists(&b.project_key, &b.branch_name) {
        match s.git.delete_branch(&b.project_key, &b.branch_name, body.force) {
            Ok(()) => branch_deleted = true,
            Err(e) => eprintln!("api: delete branch: {e}"),
        }
    }
    tri!(s.rw.bindings.unbind(&b.worktree_path).map_err(store_error));
    ok(&json!({"ok": true, "branchDeleted": branch_deleted}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_prefixes() {
        assert_eq!(slug("My Session: fix #42!"), "my-session-fix-42");
        assert_eq!(slug("---"), "");
        assert_eq!(slug(&"a".repeat(70)).len(), 64);
        assert_eq!(sanitize_project_name("/w/---"), "project");
        assert_eq!(id_prefix("ab-cd_ef-12345"), "abcdef12");
    }
}
