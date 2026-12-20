//! Small state endpoints: stats, pins, drafts, names, settings, providers, prefs.

use super::{Req, Server, err, internal, ok, store_error, tri, valid_key};
use crate::jsonstore::{self, SendFailure};
use crate::store::{self, STATUS_ACTIVE};
use crate::util::parse_time;
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};

const UI_PREF_PREFIX: &str = "atc-tower-";
/// What stats count as a recent session (as the store does).
const RECENT_WINDOW: chrono::TimeDelta = chrono::TimeDelta::days(7);

/// The run options each CLI honours (see its prompt_command); the UI hides the others.
fn run_options(provider: &str) -> &'static [&'static str] {
    match provider {
        "copilot" => &["agent", "model", "effort", "mode", "mcp"],
        "claude" => &["effort", "mode"],
        _ => &[],
    }
}

pub fn stats(s: &Server, _r: &Req) -> Response {
    let mut st = tri!(s.st.stats().map_err(|e| internal("stats", e)));
    let now = chrono::Utc::now();
    for ss in s.other_sessions("") {
        st.total_sessions += 1;
        st.total_turns += ss.turn_count;
        if parse_time(&ss.updated_at).is_some_and(|t| now - t < RECENT_WINDOW) {
            st.recent_sessions += 1;
        }
        if ss.status == STATUS_ACTIVE {
            st.active_sessions += 1;
        }
    }
    ok(&st)
}

pub fn agents(_s: &Server, _r: &Req) -> Response {
    ok(&crate::cli::discover_agents())
}

pub fn copilot_options(_s: &Server, _r: &Req) -> Response {
    ok(&crate::cli::discover_info())
}

/// The registered providers, whether their CLI is installed (needed to send
/// prompts), and the default for new sessions.
pub fn providers(s: &Server, _r: &Req) -> Response {
    let list: Vec<Value> = s
        .reg
        .all()
        .iter()
        .map(|p| json!({"name": p.name(), "available": p.is_available(), "options": run_options(p.name())}))
        .collect();
    ok(&json!({"providers": list, "default": s.reg.default_name()}))
}

pub fn version(s: &Server, _r: &Req) -> Response {
    ok(&json!({"version": s.version, "commit": s.commit, "branch": s.branch}))
}

pub fn get_pins(s: &Server, _r: &Req) -> Response {
    ok(&s.rw.pins.get())
}

fn session_id(r: &Req) -> Result<&str, Response> {
    let id = r.param("id");
    if store::valid_session_id(id) { Ok(id) } else { Err(err(StatusCode::BAD_REQUEST, "invalid session id")) }
}

pub fn pin(s: &Server, r: &Req) -> Response {
    let id = tri!(session_id(r));
    ok(&tri!(s.rw.pins.add(id).map_err(store_error)))
}

pub fn unpin(s: &Server, r: &Req) -> Response {
    let id = tri!(session_id(r));
    ok(&tri!(s.rw.pins.remove(id).map_err(store_error)))
}

/// Stores a custom name; an empty name restores the original one.
pub fn rename(s: &Server, r: &Req) -> Response {
    let id = tri!(session_id(r));
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Body {
        name: String,
    }
    let body: Body = tri!(r.json(false));
    let name = body.name.trim();
    if name.len() > 200 || name.contains(['\r', '\n']) {
        return err(StatusCode::BAD_REQUEST, "name must be a single line of at most 200 characters");
    }
    tri!(s.rw.session_names.set(id, name).map_err(store_error));
    ok(&json!({"name": name}))
}

pub fn get_drafts(s: &Server, _r: &Req) -> Response {
    ok(&s.rw.drafts.get())
}

pub fn put_draft(s: &Server, r: &Req) -> Response {
    let id = tri!(session_id(r));
    #[derive(Deserialize, Default)]
    struct Body {
        text: Option<String>,
    }
    let body: Body = tri!(r.json(false));
    let Some(text) = body.text else { return err(StatusCode::BAD_REQUEST, "text must be a string") };
    tri!(s.rw.drafts.set(id, &text).map_err(store_error));
    ok(&json!({"ok": true}))
}

pub fn save_send_failure(s: &Server, r: &Req) -> Response {
    let id = r.param("id");
    let mut f: SendFailure = tri!(r.json(false));
    if !store::valid_session_id(id) || f.prompt.trim().is_empty() || f.message.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "session id, prompt and error message required");
    }
    f.timestamp = crate::util::rfc3339_nano(chrono::Utc::now());
    tri!(s.rw.send_failures.add(id, f.clone()).map_err(store_error));
    ok(&f)
}

pub fn fs_dirs(_s: &Server, r: &Req) -> Response {
    let home = crate::paths::home().to_string_lossy().into_owned();
    let dir = match r.query("path") {
        "" => home.clone(),
        p => p.to_string(),
    };
    if !crate::paths::is_abs(&dir) || dir.contains('\0') {
        return err(StatusCode::BAD_REQUEST, "path must be absolute");
    }
    let dir = crate::paths::clean(&dir);
    let Ok(entries) = std::fs::read_dir(&dir) else { return err(StatusCode::BAD_REQUEST, "cannot read directory") };
    let mut dirs: Vec<String> = entries
        .flatten()
        .filter(|e| {
            let ft = e.file_type();
            ft.as_ref().is_ok_and(|t| t.is_dir()) || ft.is_ok_and(|t| t.is_symlink()) && e.path().is_dir()
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    dirs.sort_by(|a, b| a.starts_with('.').cmp(&b.starts_with('.')).then_with(|| a.to_lowercase().cmp(&b.to_lowercase())));
    let parent = crate::paths::dir(&dir);
    let parent = (parent != dir).then_some(parent);
    ok(&json!({"path": dir, "parent": parent, "home": home, "dirs": dirs}))
}

pub fn get_ui_prefs(s: &Server, _r: &Req) -> Response {
    ok(&s.rw.ui_prefs.get())
}

/// Stores one key; a null value removes it.
pub fn put_ui_prefs(s: &Server, r: &Req) -> Response {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Body {
        key: String,
        value: Option<String>,
    }
    let body: Body = tri!(r.json(false));
    if !body.key.starts_with(UI_PREF_PREFIX) || body.key.len() > 100 || body.value.as_ref().is_some_and(|v| v.len() > 100_000) {
        return err(StatusCode::BAD_REQUEST, "invalid preference");
    }
    if let Err(e) = s.rw.ui_prefs.set(&body.key, body.value.as_deref()) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    ok(&json!({"ok": true}))
}

pub fn settings_schema(_s: &Server, _r: &Req) -> Response {
    ok(&jsonstore::schema())
}

pub fn settings_resolved(s: &Server, r: &Req) -> Response {
    let project = r.query("project");
    if !project.is_empty() && !valid_key(project) {
        return err(StatusCode::BAD_REQUEST, "project must be an absolute path");
    }
    ok(&s.rw.settings.resolved(project))
}

pub fn get_settings(s: &Server, _r: &Req) -> Response {
    ok(&s.rw.settings.global())
}

/// A settings body, unwrapping {<envelope>: {...}} when present.
fn patch_body(r: &Req, envelope: &str) -> Result<Map<String, Value>, Response> {
    let body: Option<Map<String, Value>> = r.json(false)?;
    let mut body = body.unwrap_or_default();
    if body.len() == 1 {
        if let Some(Value::Object(inner)) = body.get(envelope) {
            body = inner.clone();
        }
    }
    Ok(body)
}

fn write_settings(s: &Server, r: &Req, replace: bool) -> Response {
    let body = tri!(patch_body(r, "values"));
    let doc = if replace { s.rw.settings.put(body) } else { s.rw.settings.patch(body) };
    ok(&tri!(doc.map_err(store_error)))
}

pub fn patch_settings(s: &Server, r: &Req) -> Response {
    write_settings(s, r, false)
}

pub fn put_settings(s: &Server, r: &Req) -> Response {
    write_settings(s, r, true)
}

fn project_key(r: &Req) -> Result<&str, Response> {
    let key = r.param("key");
    if valid_key(key) { Ok(key) } else { Err(err(StatusCode::BAD_REQUEST, "invalid project key")) }
}

pub fn get_project_settings(s: &Server, r: &Req) -> Response {
    let key = tri!(project_key(r));
    ok(&json!({"overrides": s.rw.settings.project_overrides(key)}))
}

fn write_project_settings(s: &Server, r: &Req, replace: bool) -> Response {
    let key = tri!(project_key(r));
    let body = tri!(patch_body(r, "overrides"));
    let out = if replace { s.rw.settings.put_project(key, body) } else { s.rw.settings.patch_project(key, body) };
    ok(&json!({"overrides": tri!(out.map_err(store_error))}))
}

pub fn patch_project_settings(s: &Server, r: &Req) -> Response {
    write_project_settings(s, r, false)
}

pub fn put_project_settings(s: &Server, r: &Req) -> Response {
    write_project_settings(s, r, true)
}
