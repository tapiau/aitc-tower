//! AiTC Tower's HTTP/SSE API and the embedded UI.

mod launch;
mod projects;
mod prompts;
mod send;
mod sessions;
mod state;
mod worktree;

use crate::gitx::Git;
use crate::jsonstore::{self, Stores};
use crate::provider::{CopilotProvider, Provider, Registry};
use crate::store::{self, Store};
use crate::watch::Hub;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, delete, get, post, put};
use futures_util::future::BoxFuture;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32};
use std::sync::{Arc, Mutex};

const MAX_BODY_BYTES: usize = 2 << 20;
const WORKERS: usize = 8;

#[derive(rust_embed::RustEmbed)]
#[folder = "web/public"]
struct Assets;

/// The handlers' shared state.
pub struct Server {
    pub port: u16,
    pub st: Arc<Store>,
    pub rw: Stores,
    pub git: Git,
    pub hub: Option<Arc<Hub>>,
    pub reg: Registry,
    pub version: String,
    pub commit: String,
    pub branch: String,
    /// Asks the process to exit gracefully (after a restart).
    pub shutdown: Arc<tokio::sync::Notify>,
    prompt_cache: Mutex<HashMap<String, (String, Vec<store::Prompt>)>>,
    /// Running /api/sessions/send streams; a restart waits for them.
    sends: Arc<AtomicI32>,
    restarting: Arc<AtomicBool>,
    /// Starts the replacement server (a fake in tests).
    restart: fn(u16) -> std::io::Result<()>,
}

/// What a blocking handler gets from the request.
pub struct Req {
    params: HashMap<String, String>,
    query: HashMap<String, String>,
    /// None when the body is larger than MAX_BODY_BYTES.
    body: Option<Bytes>,
}

impl Req {
    fn param(&self, k: &str) -> &str {
        self.params.get(k).map(String::as_str).unwrap_or("")
    }

    fn query(&self, k: &str) -> &str {
        self.query.get(k).map(String::as_str).unwrap_or("")
    }

    fn int(&self, k: &str, def: i64) -> i64 {
        self.query(k).parse().unwrap_or(def)
    }

    /// The JSON body; an empty body is accepted when optional.
    fn json<T: DeserializeOwned + Default>(&self, optional: bool) -> Result<T, Response> {
        let Some(b) = &self.body else { return Err(err(StatusCode::PAYLOAD_TOO_LARGE, "request body too large")) };
        if optional && b.trim_ascii().is_empty() {
            return Ok(T::default());
        }
        serde_json::from_slice(b).map_err(|_| err(StatusCode::BAD_REQUEST, "invalid JSON body"))
    }
}

pub fn reply<T: Serialize + ?Sized>(status: StatusCode, v: &T) -> Response {
    let mut body = serde_json::to_vec(v).unwrap_or_else(|_| b"null".to_vec());
    body.push(b'\n');
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

pub fn ok<T: Serialize + ?Sized>(v: &T) -> Response {
    reply(StatusCode::OK, v)
}

pub fn err(status: StatusCode, msg: &str) -> Response {
    reply(status, &json!({"error": msg}))
}

fn internal(what: &str, e: impl std::fmt::Display) -> Response {
    eprintln!("api: {what}: {e}");
    err(StatusCode::INTERNAL_SERVER_ERROR, "internal")
}

/// Maps AiTC Tower store errors to the status code conventions.
fn store_error(e: jsonstore::Error) -> Response {
    use jsonstore::Error::*;
    match e {
        Validation(errs) => reply(StatusCode::BAD_REQUEST, &json!({"error": "validation", "errors": errs})),
        Invalid(_) => err(StatusCode::BAD_REQUEST, &e.to_string()),
        Duplicate(_) => err(StatusCode::CONFLICT, &e.to_string()),
        ReadOnly(_) => err(StatusCode::CONFLICT, "read-only"),
        e => internal("store", e),
    }
}

/// Unwraps Result<Response, Response> handler bodies.
macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return r,
        }
    };
}
pub(crate) use tri;

type SyncHandler = fn(&Server, &Req) -> Response;
type Params = Option<Path<HashMap<String, String>>>;
type Handler = BoxFuture<'static, Response>;

/// Runs a blocking handler on the blocking pool; a panic yields 500.
fn blocking(f: SyncHandler) -> impl Fn(State<Arc<Server>>, Params, Query<HashMap<String, String>>, Body) -> Handler + Clone + Send + Sync + 'static {
    move |State(s), params, Query(query), body| {
        Box::pin(async move {
            let body = axum::body::to_bytes(body, MAX_BODY_BYTES).await.ok();
            let req = Req { params: params.map(|p| p.0).unwrap_or_default(), query, body };
            tokio::task::spawn_blocking(move || f(&s, &req))
                .await
                .unwrap_or_else(|e| internal("panic", e))
        })
    }
}

fn g(f: SyncHandler) -> MethodRouter<Arc<Server>> {
    get(blocking(f))
}

impl Server {
    pub fn new(port: u16, st: Arc<Store>, rw: Stores, hub: Option<Arc<Hub>>, reg: Registry, version: [String; 3], shutdown: Arc<tokio::sync::Notify>) -> Server {
        let [version, commit, branch] = version;
        Server {
            port,
            st,
            rw,
            git: Git::new(),
            hub,
            reg,
            version,
            commit,
            branch,
            shutdown,
            prompt_cache: Mutex::new(HashMap::new()),
            sends: Arc::new(AtomicI32::new(0)),
            restarting: Arc::new(AtomicBool::new(false)),
            restart: crate::launch::restart,
        }
    }

    /// The full HTTP handler including the guards.
    pub fn router(self: Arc<Self>) -> Router {
        let b = blocking;
        Router::new()
            .route("/api/projects", g(projects::list))
            .route("/api/projects/order", put(b(projects::put_order)))
            .route("/api/projects/add", post(b(projects::add)))
            .route("/api/ui-prefs", get(b(state::get_ui_prefs)).put(b(state::put_ui_prefs)))
            .route("/api/projects/import", get(b(projects::import_candidates)).post(b(projects::import)))
            .route("/api/projects/{key}/summary", g(projects::summary))
            .route("/api/projects/{key}/worktrees", g(projects::worktrees))
            .route("/api/projects/{key}", delete(b(projects::purge)))
            .route("/api/sessions", g(sessions::list))
            .route("/api/sessions/active", g(sessions::active))
            .route("/api/sessions/send", post(send::send))
            .route("/api/providers/{provider}/import", post(b(sessions::import_sessions)))
            .route("/api/sessions/search/status", g(sessions::search_status))
            .route("/api/sessions/search", g(sessions::search))
            .route("/api/prompts", g(prompts::prompts))
            .route("/api/sessions/{id}", g(sessions::detail))
            .route("/api/sessions/{id}/files", g(sessions::files))
            .route("/api/sessions/{id}/image", g(sessions::image))
            .route("/api/sessions/{id}/launch/vscode", post(b(launch::vscode)))
            .route("/api/sessions/{id}/launch/idea", post(b(launch::idea)))
            .route("/api/launch/idea", g(launch::idea_path))
            .route("/api/sessions/{id}/launch/terminal", post(b(launch::terminal)))
            .route("/api/sessions/{id}/worktree", get(b(worktree::status)).post(b(worktree::create)).delete(b(worktree::remove)))
            .route("/api/agents", g(state::agents))
            .route("/api/copilot/options", g(state::copilot_options))
            .route("/api/stats", g(state::stats))
            .route("/api/pins", g(state::get_pins))
            .route("/api/pins/sessions/{id}", post(b(state::pin)).delete(b(state::unpin)))
            .route("/api/version", g(state::version))
            .route("/api/providers", g(state::providers))
            .route("/api/sessions/{id}/name", put(b(state::rename)))
            .route("/api/drafts", g(state::get_drafts))
            .route("/api/drafts/{id}", put(b(state::put_draft)))
            .route("/api/send-failures/{id}", post(b(state::save_send_failure)))
            .route("/api/fs/dirs", g(state::fs_dirs))
            .route("/api/restart", post(b(launch::restart)))
            .route("/api/events", get(launch::events))
            .route("/api/settings/schema", g(state::settings_schema))
            .route("/api/settings/resolved", g(state::settings_resolved))
            .route("/api/settings", get(b(state::get_settings)).patch(b(state::patch_settings)).put(b(state::put_settings)))
            .route(
                "/api/settings/projects/{key}",
                get(b(state::get_project_settings)).patch(b(state::patch_project_settings)).put(b(state::put_project_settings)),
            )
            .route("/settings", get(|| async { asset("settings.html") }))
            .fallback(fallback)
            .layer(axum::middleware::from_fn_with_state(self.clone(), guard))
            .with_state(self)
    }

    fn origins(&self) -> [String; 2] {
        [format!("http://127.0.0.1:{}", self.port), format!("http://localhost:{}", self.port)]
    }

    /// The registered providers other than Copilot.
    fn others(&self) -> Vec<Arc<dyn Provider>> {
        self.reg.all().iter().filter(|p| p.name() != "copilot").cloned().collect()
    }

    /// The provider of a session ("" is Copilot). Copilot works even when not
    /// registered: its sessions are in the store.
    fn provider_for(&self, name: &str) -> Option<Arc<dyn Provider>> {
        let name = if name.is_empty() { "copilot" } else { name };
        self.reg.get(name).or_else(|| (name == "copilot").then(|| Arc::new(CopilotProvider::new(self.st.clone())) as Arc<dyn Provider>))
    }
}

/// Rejects foreign Host and Origin headers and answers CORS preflights.
async fn guard(State(s): State<Arc<Server>>, req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if host != format!("127.0.0.1:{}", s.port) && host != format!("localhost:{}", s.port) {
        return err(StatusCode::FORBIDDEN, "Forbidden: invalid host");
    }
    if !req.uri().path().starts_with("/api/") {
        return next.run(req).await;
    }
    let allowed = s.origins();
    let mut allow = allowed[0].clone();
    if let Some(o) = req.headers().get(header::ORIGIN).and_then(|h| h.to_str().ok()) {
        if !allowed.iter().any(|a| a == o) {
            return err(StatusCode::FORBIDDEN, "Forbidden: cross-origin request");
        }
        allow = o.to_string();
    }
    let preflight = req.method() == Method::OPTIONS;
    let mut resp = if preflight { StatusCode::NO_CONTENT.into_response() } else { next.run(req).await };
    let h = resp.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_str(&allow).unwrap_or(HeaderValue::from_static("")));
    h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"));
    h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("Content-Type"));
    h.append(header::VARY, HeaderValue::from_static("Origin"));
    resp
}

fn asset(path: &str) -> Response {
    match Assets::get(path) {
        Some(f) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let ct = if mime.type_() == "text" || mime.subtype() == "javascript" { format!("{mime}; charset=utf-8") } else { mime.to_string() };
            ([(header::CONTENT_TYPE, ct)], f.data.into_owned()).into_response()
        }
        None => (StatusCode::NOT_FOUND, "404 page not found\n").into_response(),
    }
}

/// Unknown API routes get a JSON 404; everything else is the embedded UI.
async fn fallback(req: Request) -> Response {
    let path = req.uri().path();
    if path.starts_with("/api/") {
        return err(StatusCode::NOT_FOUND, "not-found");
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let p = path.trim_start_matches('/');
    asset(if p.is_empty() || p.ends_with('/') { "index.html" } else { p })
}

/// Maps a store error for a session lookup: not found is reported apart.
fn is_not_found(e: &store::Error) -> bool {
    matches!(e, store::Error::NotFound)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && !key.contains('\0') && crate::paths::is_abs(key)
}

fn same_key(a: &str, b: &str) -> bool {
    crate::paths::same_dir(a, b)
}

#[cfg(test)]
mod tests;
