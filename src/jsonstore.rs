//! The JSON stores owned by AiTC Tower under ~/.aitc-tower.

use crate::paths;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, Serialize)]
pub struct ValidationError {
    pub key: String,
    pub message: String,
}

#[derive(Debug)]
pub enum Error {
    Invalid(String),
    Duplicate(String),
    Corrupt(String),
    ReadOnly(String),
    AlreadyBound(String),
    Validation(Vec<ValidationError>),
    Io(String),
    /// Aborts an update before writing when nothing changed.
    Noop,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(m) => write!(f, "invalid: {m}"),
            Error::Duplicate(m) => write!(f, "duplicate: {m}"),
            Error::Corrupt(m) => write!(f, "corrupt store file: {m}"),
            Error::ReadOnly(m) => write!(f, "read-only: {m}"),
            Error::AlreadyBound(id) => write!(f, "already-bound: worktree is bound to session {id}"),
            Error::Validation(errs) => {
                let parts: Vec<String> = errs.iter().map(|e| format!("{}: {}", e.key, e.message)).collect();
                write!(f, "validation: {}", parts.join("; "))
            }
            Error::Io(m) => f.write_str(m),
            Error::Noop => f.write_str("nothing to change"),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Serialises access to one JSON document and writes it atomically.
pub struct JsonFile {
    mu: Mutex<()>,
    path: PathBuf,
}

impl JsonFile {
    fn new(path: PathBuf) -> Self {
        Self { mu: Mutex::new(()), path }
    }

    /// Decodes the file; a missing file yields None.
    fn load<T: DeserializeOwned>(&self) -> Result<Option<T>> {
        let b = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::Io(e.to_string())),
        };
        if b.trim_ascii() == b"null" {
            return Ok(None);
        }
        serde_json::from_slice(&b).map(Some).map_err(|e| Error::Corrupt(format!("{}: {e}", self.path.display())))
    }

    fn save<T: Serialize>(&self, v: &T) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(&self.path)
            && m.permissions().mode() & 0o200 == 0 {
                return Err(Error::ReadOnly(self.path.display().to_string()));
            }
        let mut b = serde_json::to_vec_pretty(v).map_err(|e| Error::Io(e.to_string()))?;
        b.push(b'\n');
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let tmp = self.path.with_file_name(format!("{name}.tmp-{}", crate::util::random_hex(6)));
        let res = std::fs::write(&tmp, &b).and_then(|_| std::fs::rename(&tmp, &self.path));
        let _ = std::fs::remove_file(&tmp);
        res.map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
                Error::ReadOnly(format!("{}: {e}", self.path.display()))
            }
            _ => Error::Io(e.to_string()),
        })
    }

    /// The document, or the default (with a warning) when it is corrupt.
    fn read<T: DeserializeOwned + Default>(&self) -> T {
        let _g = self.mu.lock().unwrap();
        match self.load() {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => {
                eprintln!("warning: {e}; using defaults");
                T::default()
            }
        }
    }

    /// Loads the document strictly (corrupt => error), applies f and saves it.
    fn update<T: DeserializeOwned + Serialize + Default, R>(&self, f: impl FnOnce(&mut T) -> Result<R>) -> Result<R> {
        let _g = self.mu.lock().unwrap();
        let mut v: T = self.load()?.unwrap_or_default();
        let r = f(&mut v)?;
        self.save(&v)?;
        Ok(r)
    }
}

fn ignore_noop(r: Result<usize>) -> Result<usize> {
    match r {
        Err(Error::Noop) => Ok(0),
        r => r,
    }
}

fn skip_save(n: usize) -> Result<usize> {
    if n == 0 { Err(Error::Noop) } else { Ok(n) }
}

fn same_project(a: &str, b: &str) -> bool {
    !a.is_empty() && paths::clean(a) == paths::clean(b)
}

/// A custom project added from the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub main_repo_path: String,
    pub source: String,
    pub created_at: String,
}

pub struct Projects(JsonFile);

impl Projects {
    pub fn list(&self) -> Vec<Project> {
        self.0.read()
    }

    /// Validates folder_path (absolute, existing directory) and registers it.
    pub fn add(&self, folder_path: &str, name: &str) -> Result<Project> {
        if !paths::is_abs(folder_path) {
            return Err(Error::Invalid("folderPath must be an absolute path".into()));
        }
        let clean = paths::clean(folder_path);
        if !Path::new(&clean).is_dir() {
            return Err(Error::Invalid("folderPath must be an existing directory".into()));
        }
        let now = chrono::Utc::now();
        let proj = Project {
            id: format!("custom-{}", now.timestamp_millis()),
            name: if name.is_empty() { paths::base(&clean) } else { name.into() },
            main_repo_path: clean.clone(),
            source: "dashboard".into(),
            created_at: crate::util::rfc3339(now),
        };
        self.0.update(|l: &mut Vec<Project>| {
            let target = paths::resolve(&clean);
            if l.iter().any(|e| paths::resolve(&e.main_repo_path) == target) {
                return Err(Error::Duplicate("project already exists".into()));
            }
            l.push(proj.clone());
            Ok(())
        })?;
        Ok(proj)
    }

    fn count(&self, key: &str) -> usize {
        self.list().iter().filter(|e| same_project(&e.main_repo_path, key)).count()
    }

    fn purge(&self, key: &str) -> Result<usize> {
        ignore_noop(self.0.update(|l: &mut Vec<Project>| {
            let before = l.len();
            l.retain(|e| !same_project(&e.main_repo_path, key));
            skip_save(before - l.len())
        }))
    }
}

/// The manual project order (main_repo_path values).
pub struct Order(JsonFile);

impl Order {
    pub fn get(&self) -> Vec<String> {
        self.0.read()
    }

    pub fn set(&self, order: Vec<String>) -> Result<()> {
        self.0.update(|l: &mut Vec<String>| {
            *l = order;
            Ok(())
        })
    }

    fn purge(&self, key: &str) -> Result<usize> {
        ignore_noop(self.0.update(|l: &mut Vec<String>| {
            let before = l.len();
            l.retain(|s| !same_project(s, key));
            skip_save(before - l.len())
        }))
    }
}

/// The pins.json document.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PinsDoc {
    pub sessions: Vec<String>,
}

pub struct Pins(JsonFile);

impl Pins {
    pub fn get(&self) -> PinsDoc {
        self.0.read()
    }

    fn mutate(&self, f: impl FnOnce(&mut PinsDoc)) -> Result<PinsDoc> {
        self.0.update(|d: &mut PinsDoc| {
            f(d);
            Ok(d.clone())
        })
    }

    pub fn add(&self, id: &str) -> Result<PinsDoc> {
        self.mutate(|d| {
            if !d.sessions.iter().any(|s| s == id) {
                d.sessions.push(id.into());
            }
        })
    }

    pub fn remove(&self, id: &str) -> Result<PinsDoc> {
        self.mutate(|d| d.sessions.retain(|s| s != id))
    }

    fn count(&self, ids: &HashSet<&str>) -> usize {
        self.get().sessions.iter().filter(|s| ids.contains(s.as_str())).count()
    }

    fn purge(&self, ids: &HashSet<&str>) -> Result<usize> {
        ignore_noop(self.0.update(|d: &mut PinsDoc| {
            let before = d.sessions.len();
            d.sessions.retain(|s| !ids.contains(s.as_str()));
            skip_save(before - d.sessions.len())
        }))
    }
}

/// A map of session id to text; an empty value deletes the entry. Used for
/// drafts, agents, homes and custom names.
pub struct StringMap(JsonFile);

impl StringMap {
    pub fn get(&self) -> BTreeMap<String, String> {
        self.0.read()
    }

    pub fn set(&self, id: &str, v: &str) -> Result<()> {
        self.0.update(|m: &mut BTreeMap<String, String>| {
            if v.is_empty() {
                m.remove(id);
            } else {
                m.insert(id.into(), v.into());
            }
            Ok(())
        })
    }

    fn count(&self, ids: &[String]) -> usize {
        let m = self.get();
        ids.iter().filter(|id| m.contains_key(*id)).count()
    }

    fn purge(&self, ids: &[String]) -> Result<usize> {
        purge_keys::<String>(&self.0, ids)
    }
}

fn purge_keys<T: DeserializeOwned + Serialize>(f: &JsonFile, ids: &[String]) -> Result<usize> {
    ignore_noop(f.update(|m: &mut BTreeMap<String, T>| skip_save(ids.iter().filter(|id| m.remove(*id).is_some()).count())))
}

/// Front-end preferences (the browser's aitc-tower-* localStorage keys), kept
/// so they survive a cleared browser or webview.
pub struct UiPrefs(JsonFile);

impl UiPrefs {
    pub fn get(&self) -> BTreeMap<String, String> {
        self.0.read()
    }

    pub fn set(&self, key: &str, value: Option<&str>) -> Result<()> {
        self.0.update(|m: &mut BTreeMap<String, String>| {
            match value {
                Some(v) => m.insert(key.into(), v.into()),
                None => m.remove(key),
            };
            Ok(())
        })
    }
}

/// One-time first-run decisions.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct OnboardingDoc {
    pub project_import_asked: bool,
}

pub struct Onboarding(JsonFile);

impl Onboarding {
    pub fn get(&self) -> OnboardingDoc {
        self.0.read()
    }

    pub fn mark_import_asked(&self) -> Result<()> {
        self.0.update(|d: &mut OnboardingDoc| {
            d.project_import_asked = true;
            Ok(())
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SendFailure {
    pub prompt: String,
    pub message: String,
    pub timestamp: String,
}

pub struct SendFailures(JsonFile);

impl SendFailures {
    pub fn get(&self, id: &str) -> Vec<SendFailure> {
        let mut m: BTreeMap<String, Vec<SendFailure>> = self.0.read();
        m.remove(id).unwrap_or_default()
    }

    pub fn add(&self, id: &str, f: SendFailure) -> Result<()> {
        self.0.update(|m: &mut BTreeMap<String, Vec<SendFailure>>| {
            m.entry(id.into()).or_default().push(f);
            Ok(())
        })
    }

    fn purge(&self, ids: &[String]) -> Result<usize> {
        purge_keys::<Vec<SendFailure>>(&self.0, ids)
    }
}

/// Ties a worktree directory to the session that owns it.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub worktree_path: String,
    pub session_id: String,
    pub project_key: String,
    pub branch_name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct StoredBinding {
    session_id: String,
    project_key: String,
    branch_name: String,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct BindingsDoc {
    schema_version: i64,
    bindings: BTreeMap<String, StoredBinding>,
}

impl Default for BindingsDoc {
    fn default() -> Self {
        Self { schema_version: SCHEMA_VERSION, bindings: BTreeMap::new() }
    }
}

fn to_binding(path: &str, s: &StoredBinding) -> Binding {
    Binding {
        worktree_path: path.into(),
        session_id: s.session_id.clone(),
        project_key: s.project_key.clone(),
        branch_name: s.branch_name.clone(),
        created_at: s.created_at.clone(),
    }
}

pub struct Bindings(JsonFile);

impl Bindings {
    fn load(&self) -> BindingsDoc {
        self.0.read()
    }

    fn update<R>(&self, f: impl FnOnce(&mut BindingsDoc) -> Result<R>) -> Result<R> {
        self.0.update(|d: &mut BindingsDoc| {
            d.schema_version = d.schema_version.max(SCHEMA_VERSION);
            f(d)
        })
    }

    /// Records the binding; a path owned by another session yields
    /// Error::AlreadyBound. Re-binding the same session is a no-op.
    pub fn bind(&self, b: &Binding) -> Result<()> {
        if !paths::is_abs(&b.worktree_path) || b.session_id.is_empty() {
            return Err(Error::Invalid("worktree path must be absolute and session id set".into()));
        }
        let path = paths::clean(&b.worktree_path);
        let r = self.update(|d| {
            if let Some(cur) = d.bindings.get(&path) {
                return Err(if cur.session_id == b.session_id { Error::Noop } else { Error::AlreadyBound(cur.session_id.clone()) });
            }
            let created_at = if b.created_at.is_empty() { crate::util::now_rfc3339() } else { b.created_at.clone() };
            d.bindings.insert(
                path.clone(),
                StoredBinding {
                    session_id: b.session_id.clone(),
                    project_key: b.project_key.clone(),
                    branch_name: b.branch_name.clone(),
                    created_at,
                },
            );
            Ok(())
        });
        match r {
            Err(Error::Noop) => Ok(()),
            r => r,
        }
    }

    pub fn by_path(&self, path: &str) -> Option<Binding> {
        let path = paths::clean(path);
        self.load().bindings.get(&path).map(|s| to_binding(&path, s))
    }

    pub fn by_session(&self, id: &str) -> Option<Binding> {
        self.load().bindings.iter().find(|(_, s)| s.session_id == id).map(|(p, s)| to_binding(p, s))
    }

    /// The bindings of a project, ordered by path.
    pub fn by_project(&self, key: &str) -> Vec<Binding> {
        self.load().bindings.iter().filter(|(_, s)| same_project(&s.project_key, key)).map(|(p, s)| to_binding(p, s)).collect()
    }

    /// Removes the binding for path and reports whether it existed.
    pub fn unbind(&self, path: &str) -> Result<bool> {
        let path = paths::clean(path);
        self.update(|d| Ok(d.bindings.remove(&path).is_some()))
    }

    fn purge(&self, key: &str) -> Result<usize> {
        ignore_noop(self.update(|d| {
            let before = d.bindings.len();
            d.bindings.retain(|_, s| !same_project(&s.project_key, key));
            skip_save(before - d.bindings.len())
        }))
    }
}

// ---------------------------------------------------------------- settings

pub const SCOPE_GLOBAL: &str = "global";
pub const SCOPE_BOTH: &str = "both";

#[derive(Debug, Clone)]
enum Check {
    Path,
    MaxChars(usize),
    /// MaxChars that also rejects NUL (a path).
    PathString(usize),
    Enum,
}

/// Describes one setting; schema() exposes it to the UI.
#[derive(Debug, Clone, Serialize)]
pub struct Descriptor {
    pub key: String,
    #[serde(rename = "type")]
    pub typ: &'static str,
    pub default: Value,
    pub scope: &'static str,
    pub label: String,
    pub help: String,
    #[serde(rename = "enum", skip_serializing_if = "Vec::is_empty")]
    pub enum_: Vec<&'static str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub widget: &'static str,
    /// UI section: worktrees, sessions, editor or a provider name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(skip)]
    check: Option<Check>,
}

impl Descriptor {
    fn validate(&self, v: &Value) -> Option<String> {
        let s = v.as_str();
        match self.check.as_ref().unwrap_or(&Check::Enum) {
            Check::Enum => match s {
                Some(s) if self.enum_.contains(&s) => None,
                _ => Some(format!("must be one of: {}", self.enum_.join(", "))),
            },
            Check::Path => {
                let Some(s) = s else { return Some("must be a string".into()) };
                if !paths::is_abs(&expand_home(s)) || s.starts_with('~') && s != "~" && !s.starts_with("~/") {
                    return Some("must be an absolute path".into());
                }
                None
            }
            Check::MaxChars(n) | Check::PathString(n) => {
                let Some(s) = s else { return Some("must be a string".into()) };
                if s.chars().count() > *n || matches!(self.check, Some(Check::PathString(_))) && s.contains('\0') {
                    return Some(format!("must be at most {n} characters"));
                }
                None
            }
        }
    }
}

fn descriptors() -> &'static [Descriptor] {
    static D: OnceLock<Vec<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        let d = |key: &str, typ, default: Value, scope, label: &str, help: &str, enum_: Vec<&'static str>, widget, group: &str, check| {
            Descriptor {
                key: key.into(),
                typ,
                default,
                scope,
                label: label.into(),
                help: help.into(),
                enum_,
                widget,
                group: group.into(),
                check,
            }
        };
        let mut v = vec![
            d("worktrees.root", "path", json!("~/.aitc-tower/worktrees"), SCOPE_GLOBAL, "Worktrees root",
              "Absolute directory where session worktrees are created. A leading ~ is expanded.", vec![], "", "worktrees", Some(Check::Path)),
            d("defaults.agent", "string", json!(""), SCOPE_BOTH, "Default agent",
              "Custom agent preselected for prompts. Empty uses the CLI default.", vec![], "", "sessions", Some(Check::MaxChars(200))),
            d("launchers.editor", "enum", json!("idea"), SCOPE_BOTH, "Editor",
              "Editor opened by the “Open in …” button: idea (IntelliJ IDEA) or vscode (VS Code).", vec!["idea", "vscode"], "radio", "editor", None),
            d("launchers.vscode", "enum", json!("code"), SCOPE_BOTH, "VS Code binary",
              "Editor used by “Open in VS Code”.", vec!["code", "code-insiders", "cursor", "codium"], "", "editor", None),
            d("launchers.idea", "string", json!(""), SCOPE_BOTH, "IntelliJ IDEA path",
              "Path to idea / idea64.exe used by “Open in IntelliJ”. Empty detects it automatically (PATH, then the usual install folders, including Windows from WSL).",
              vec![], "", "editor", Some(Check::PathString(500))),
            d("new_session.prompt", "string", json!("Hello, starting a new session."), SCOPE_BOTH, "New session prompt",
              "First prompt sent when you start a new session. Each backend can add to it or replace it.", vec![], "textarea", "sessions", Some(Check::MaxChars(4000))),
            d("new_session.hide_prompt", "enum", json!("show"), SCOPE_BOTH, "New session prompt in the conversation",
              "Hide removes the new session prompt (as it is set now) from the conversation view. The agent still gets it.", vec!["show", "hide"], "radio", "sessions", None),
        ];
        for p in ["copilot", "claude", "codex"] {
            v.push(d(&format!("new_session.{p}.mode"), "enum", json!("add"), SCOPE_BOTH, "Prompt mode",
                     "How this text combines with the general new session prompt.", vec!["add", "override"], "radio", p, None));
            v.push(d(&format!("new_session.{p}.prompt"), "string", json!(""), SCOPE_BOTH, "Prompt text",
                     &format!("Sent when you start a new {p} session. Empty keeps the general prompt unchanged."), vec![], "textarea", p,
                     Some(Check::MaxChars(4000))));
        }
        v
    })
}

fn descriptor(key: &str) -> Option<&'static Descriptor> {
    descriptors().iter().find(|d| d.key == key)
}

pub fn schema() -> Vec<Descriptor> {
    descriptors().to_vec()
}

/// The settings.json document.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalDoc {
    pub schema_version: i64,
    pub values: Map<String, Value>,
}

impl Default for GlobalDoc {
    fn default() -> Self {
        Self { schema_version: SCHEMA_VERSION, values: Map::new() }
    }
}

/// The project-settings.json document.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct ProjectDoc {
    schema_version: i64,
    projects: BTreeMap<String, Map<String, Value>>,
}

impl Default for ProjectDoc {
    fn default() -> Self {
        Self { schema_version: SCHEMA_VERSION, projects: BTreeMap::new() }
    }
}

/// Global and per-project settings.
pub struct Settings {
    global: JsonFile,
    project: JsonFile,
}

impl Settings {
    fn new(dir: &Path) -> Settings {
        let s = Settings {
            global: JsonFile::new(dir.join("settings.json")),
            project: JsonFile::new(dir.join("project-settings.json")),
        };
        s.fold_legacy_launchers(&dir.join("launchers.json"));
        s
    }

    /// Imports launchers.json into settings.json once (the legacy file is kept).
    fn fold_legacy_launchers(&self, legacy: &Path) {
        if self.global.path.exists() {
            return;
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Legacy {
            vscode: String,
        }
        let Ok(Some(l)) = JsonFile::new(legacy.to_path_buf()).load::<Legacy>() else { return };
        if l.vscode.is_empty() || descriptor("launchers.vscode").and_then(|d| d.validate(&json!(l.vscode))).is_some() {
            return;
        }
        if let Err(e) = self.patch(json_obj(json!({"launchers": {"vscode": l.vscode}}))) {
            eprintln!("legacy launchers.json not migrated: {e}");
        }
    }

    pub fn global(&self) -> GlobalDoc {
        let mut d: GlobalDoc = self.global.read();
        d.schema_version = d.schema_version.max(SCHEMA_VERSION);
        d
    }

    fn mutate_global(&self, f: impl FnOnce(&mut GlobalDoc)) -> Result<GlobalDoc> {
        self.global.update(|d: &mut GlobalDoc| {
            d.schema_version = d.schema_version.max(SCHEMA_VERSION);
            f(d);
            prune_empty(&mut d.values);
            Ok(d.clone())
        })
    }

    /// Deep-merges patch into the global values; null deletes a key.
    pub fn patch(&self, patch: Map<String, Value>) -> Result<GlobalDoc> {
        validate(&patch, false)?;
        self.mutate_global(|d| merge(&mut d.values, &patch))
    }

    /// Replaces the global values.
    pub fn put(&self, values: Map<String, Value>) -> Result<GlobalDoc> {
        validate(&values, false)?;
        self.mutate_global(|d| {
            d.values = Map::new();
            merge(&mut d.values, &values);
        })
    }

    fn projects(&self) -> BTreeMap<String, Map<String, Value>> {
        self.project.read::<ProjectDoc>().projects
    }

    /// The overrides stored for a project.
    pub fn project_overrides(&self, project_path: &str) -> Map<String, Value> {
        self.projects().remove(&paths::clean(project_path)).unwrap_or_default()
    }

    fn mutate_project(&self, project_path: &str, patch: Map<String, Value>, replace: bool) -> Result<Map<String, Value>> {
        if !paths::is_abs(project_path) {
            return Err(Error::Invalid("project path must be absolute".into()));
        }
        let key = paths::clean(project_path);
        validate(&patch, true)?;
        self.project.update(|d: &mut ProjectDoc| {
            d.schema_version = d.schema_version.max(SCHEMA_VERSION);
            let mut cur = if replace { Map::new() } else { d.projects.remove(&key).unwrap_or_default() };
            merge(&mut cur, &patch);
            prune_empty(&mut cur);
            if !cur.is_empty() {
                d.projects.insert(key.clone(), cur.clone());
            }
            Ok(cur)
        })
    }

    /// Deep-merges overrides for a project; global-only keys are rejected.
    pub fn patch_project(&self, project_path: &str, patch: Map<String, Value>) -> Result<Map<String, Value>> {
        self.mutate_project(project_path, patch, false)
    }

    /// Replaces a project's overrides.
    pub fn put_project(&self, project_path: &str, overrides: Map<String, Value>) -> Result<Map<String, Value>> {
        self.mutate_project(project_path, overrides, true)
    }

    /// Effective values: defaults, then global, then project overrides
    /// (overridable keys only).
    pub fn resolved(&self, project_path: &str) -> Map<String, Value> {
        let mut out = Map::new();
        for d in descriptors() {
            set_path(&mut out, &d.key, d.default.clone());
        }
        merge(&mut out, &self.global().values);
        if project_path.is_empty() {
            return out;
        }
        let mut flat = BTreeMap::new();
        flatten("", &self.project_overrides(project_path), &mut flat);
        for (k, v) in flat {
            if descriptor(&k).is_some_and(|d| d.scope == SCOPE_BOTH) && !v.is_null() {
                set_path(&mut out, &k, v);
            }
        }
        out
    }

    /// The effective worktrees root with ~ expanded.
    pub fn worktrees_root(&self) -> String {
        let r = self.resolved("");
        expand_home(lookup(&r, "worktrees.root").and_then(Value::as_str).unwrap_or(""))
    }

    fn count(&self, key: &str) -> usize {
        usize::from(self.projects().contains_key(&paths::clean(key)))
    }

    fn purge(&self, key: &str) -> Result<usize> {
        let key = paths::clean(key);
        ignore_noop(self.project.update(|d: &mut ProjectDoc| skip_save(usize::from(d.projects.remove(&key).is_some()))))
    }
}

pub fn json_obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn expand_home(p: &str) -> String {
    let home = paths::home().to_string_lossy().into_owned();
    if p == "~" {
        home
    } else if let Some(rest) = p.strip_prefix("~/") {
        paths::clean(&format!("{home}/{rest}"))
    } else {
        p.into()
    }
}

fn validate(values: &Map<String, Value>, project: bool) -> Result<()> {
    let mut flat = BTreeMap::new();
    flatten("", values, &mut flat);
    let errs: Vec<ValidationError> = flat
        .iter()
        .filter_map(|(k, v)| check_key(k, v, project).map(|message| ValidationError { key: k.clone(), message }))
        .collect();
    if errs.is_empty() { Ok(()) } else { Err(Error::Validation(errs)) }
}

fn check_key(k: &str, v: &Value, project: bool) -> Option<String> {
    for d in descriptors() {
        if d.key == k {
            if project && d.scope == SCOPE_GLOBAL {
                return Some("is global-only and cannot be overridden per project".into());
            }
            return if v.is_null() { None } else { d.validate(v) };
        }
        if k.starts_with(&format!("{}.", d.key)) {
            return Some(format!("parent {} is a scalar setting", d.key));
        }
        if d.key.starts_with(&format!("{k}.")) {
            return Some("must be an object".into());
        }
    }
    None
}

/// Collects leaf values under dotted keys.
fn flatten(prefix: &str, m: &Map<String, Value>, out: &mut BTreeMap<String, Value>) {
    for (k, v) in m {
        let key = format!("{prefix}{k}");
        match v {
            Value::Object(sub) => flatten(&format!("{key}."), sub, out),
            v => {
                out.insert(key, v.clone());
            }
        }
    }
}

pub fn lookup<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let mut cur = m.get(parts.next()?)?;
    for p in parts {
        cur = cur.as_object()?.get(p)?;
    }
    Some(cur)
}

fn set_path(m: &mut Map<String, Value>, key: &str, v: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    let mut cur = m;
    for p in &parts[..parts.len() - 1] {
        let e = cur.entry(p.to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !e.is_object() {
            *e = Value::Object(Map::new());
        }
        cur = e.as_object_mut().expect("object");
    }
    cur.insert(parts[parts.len() - 1].to_string(), v);
}

/// Deep-merges src into dst; null values delete keys.
fn merge(dst: &mut Map<String, Value>, src: &Map<String, Value>) {
    for (k, v) in src {
        match v {
            Value::Null => {
                dst.remove(k);
            }
            Value::Object(sm) => {
                let e = dst.entry(k.clone()).or_insert_with(|| Value::Object(Map::new()));
                if !e.is_object() {
                    *e = Value::Object(Map::new());
                }
                merge(e.as_object_mut().expect("object"), sm);
            }
            v => {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
}

fn prune_empty(m: &mut Map<String, Value>) {
    m.retain(|_, v| match v {
        Value::Object(sm) => {
            prune_empty(sm);
            !sm.is_empty()
        }
        _ => true,
    });
}

// ---------------------------------------------------------------- stores

/// What a purge removed.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeResult {
    pub counts: BTreeMap<String, usize>,
    /// Paths bound to the project; the caller removes them from disk.
    pub worktree_paths: Vec<String>,
}

/// Every app-owned store.
pub struct Stores {
    pub projects: Projects,
    pub order: Order,
    pub pins: Pins,
    pub drafts: StringMap,
    pub send_failures: SendFailures,
    pub session_agents: StringMap,
    pub session_names: StringMap,
    /// The cwd a session had before it got a worktree, so it can be sent back
    /// there (Copilot persists the worktree as its cwd).
    pub session_homes: StringMap,
    pub settings: Settings,
    pub bindings: Bindings,
    pub onboarding: Onboarding,
    pub ui_prefs: UiPrefs,
}

impl Stores {
    /// Creates ~/.aitc-tower and opens all stores.
    pub fn open() -> std::io::Result<Stores> {
        let dir = paths::app_dir();
        std::fs::create_dir_all(&dir)?;
        let f = |name: &str| JsonFile::new(dir.join(name));
        Ok(Stores {
            projects: Projects(f("projects.json")),
            order: Order(f("project-order.json")),
            pins: Pins(f("pins.json")),
            drafts: StringMap(f("drafts.json")),
            send_failures: SendFailures(f("send-failures.json")),
            session_agents: StringMap(f("session-agents.json")),
            session_names: StringMap(f("session-names.json")),
            session_homes: StringMap(f("session-homes.json")),
            bindings: Bindings(f("worktree-bindings.json")),
            onboarding: Onboarding(f("onboarding.json")),
            ui_prefs: UiPrefs(f("ui-prefs.json")),
            settings: Settings::new(&dir),
        })
    }

    /// The per-store counts a purge of key would remove.
    pub fn summary(&self, key: &str, ids: &[String]) -> BTreeMap<String, usize> {
        let set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        BTreeMap::from([
            ("projects".into(), self.projects.count(key)),
            ("projectSettings".into(), self.settings.count(key)),
            ("pins".into(), self.pins.count(&set)),
            ("sessionAgents".into(), self.session_agents.count(ids)),
            ("worktreeBindings".into(), self.bindings.by_project(key).len()),
        ])
    }

    /// Removes the project from every store. Worktree directories are left to the caller.
    pub fn purge(&self, key: &str, ids: &[String]) -> Result<PurgeResult> {
        let set: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let worktree_paths = self.bindings.by_project(key).into_iter().map(|b| b.worktree_path).collect();
        let mut counts = BTreeMap::new();
        let mut first_err = None;
        let steps: [(&str, Result<usize>); 10] = [
            ("projects", self.projects.purge(key)),
            ("projectSettings", self.settings.purge(key)),
            ("pins", self.pins.purge(&set)),
            ("sessionAgents", self.session_agents.purge(ids)),
            ("", self.session_names.purge(ids)),
            ("", self.session_homes.purge(ids)),
            ("worktreeBindings", self.bindings.purge(key)),
            ("", self.order.purge(key)),
            ("", self.drafts.purge(ids)),
            ("", self.send_failures.purge(ids)),
        ];
        for (name, r) in steps {
            match r {
                Ok(n) if !name.is_empty() => *counts.entry(name.to_string()).or_insert(0) += n,
                Ok(_) => {}
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(PurgeResult { counts, worktree_paths }),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// Serialises tests that change $HOME.
    pub fn home_lock() -> std::sync::MutexGuard<'static, ()> {
        static L: Mutex<()> = Mutex::new(());
        L.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open_temp() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir, Stores, PathBuf) {
        let g = home_lock();
        let home = tempfile::tempdir().unwrap();
        // SAFETY: tests that touch HOME hold home_lock.
        unsafe { std::env::set_var("HOME", home.path()) };
        let s = Stores::open().unwrap();
        let dir = home.path().join(".aitc-tower");
        (g, home, s, dir)
    }

    fn obj(v: Value) -> Map<String, Value> {
        json_obj(v)
    }

    fn get<'a>(m: &'a Map<String, Value>, k: &str) -> &'a Value {
        lookup(m, k).unwrap_or(&Value::Null)
    }

    #[test]
    fn projects_add_validation() {
        let (_g, _h, s, _) = open_temp();
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        let file = dir.path().join("f.txt");
        fs::write(&file, "x").unwrap();
        let ldir = tempfile::tempdir().unwrap();
        let link = ldir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        for bad in ["relative/dir".to_string(), format!("{d}/missing"), file.to_string_lossy().into_owned()] {
            assert!(matches!(s.projects.add(&bad, ""), Err(Error::Invalid(_))), "{bad}");
        }
        let p = s.projects.add(d, "").unwrap();
        assert!(p.name == paths::base(d) && p.source == "dashboard" && p.id.starts_with("custom-"));
        assert!(matches!(s.projects.add(link.to_str().unwrap(), "dup"), Err(Error::Duplicate(_))));
        assert_eq!(s.projects.list().len(), 1);
    }

    #[test]
    fn corrupt_pins_read_empty_and_refuse_mutation() {
        let (_g, _h, s, dir) = open_temp();
        let path = dir.join("pins.json");
        fs::write(&path, "{not json").unwrap();
        assert!(s.pins.get().sessions.is_empty());
        assert!(matches!(s.pins.add("a"), Err(Error::Corrupt(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{not json");
    }

    #[test]
    fn pins_drafts_agents_order() {
        let (_g, _h, s, dir) = open_temp();
        s.pins.add("a").unwrap();
        let d = s.pins.add("a").unwrap();
        s.pins.add("b").unwrap();
        assert_eq!(d.sessions.len(), 1);
        assert_eq!(s.pins.remove("a").unwrap().sessions, vec!["b"]);
        s.drafts.set("s1", "hello").unwrap();
        s.drafts.set("s2", "x").unwrap();
        s.drafts.set("s2", "").unwrap();
        assert_eq!(s.drafts.get(), BTreeMap::from([("s1".to_string(), "hello".to_string())]));
        s.session_names.set("s1", "My name").unwrap();
        assert_eq!(s.session_names.get()["s1"], "My name");
        s.session_names.set("s1", "").unwrap();
        assert!(s.session_names.get().is_empty());
        s.order.set(vec!["/b".into(), "/a".into()]).unwrap();
        assert_eq!(s.order.get(), vec!["/b", "/a"]);
        assert_eq!(fs::read_to_string(dir.join("pins.json")).unwrap(), "{\n  \"sessions\": [\n    \"b\"\n  ]\n}\n");
        let leftovers = fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".tmp-")).count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn settings_validation_and_resolution() {
        let (_g, h, s, _) = open_temp();
        let st = &s.settings;
        let r = st.patch(obj(json!({"worktrees": {"root": "relative"}, "launchers": {"vscode": "vim"}, "defaults": {"agent": 5}})));
        assert!(matches!(&r, Err(Error::Validation(v)) if v.len() == 3), "{r:?}");
        assert!(matches!(st.patch_project("/p", obj(json!({"worktrees": {"root": "/x"}}))), Err(Error::Validation(_))));
        st.patch(obj(json!({"defaults": {"agent": "g"}, "launchers": {"vscode": "cursor"}, "extra": 1.0}))).unwrap();
        st.patch_project("/p", obj(json!({"defaults": {"agent": "proj"}}))).unwrap();
        let r = st.resolved("/p");
        assert!(get(&r, "defaults.agent") == "proj" && get(&r, "launchers.vscode") == "cursor");
        assert!(get(&st.resolved(""), "defaults.agent") == "g" && get(&st.resolved("/other"), "defaults.agent") == "g");
        assert_eq!(st.global().values["extra"], json!(1.0));
        assert_eq!(st.worktrees_root(), format!("{}/.aitc-tower/worktrees", h.path().display()));
        st.patch_project("/p", obj(json!({"defaults": {"agent": null}}))).unwrap();
        assert_eq!(get(&st.resolved("/p"), "defaults.agent"), "g");
        let got = st.put(obj(json!({"launchers": {"vscode": "codium"}}))).unwrap();
        assert!(got.values.get("defaults").is_none() && got.values.get("extra").is_none());
    }

    #[test]
    fn settings_migration_and_legacy_launchers() {
        let _g = home_lock();
        let home = tempfile::tempdir().unwrap();
        unsafe { std::env::set_var("HOME", home.path()) };
        let dir = home.path().join(".aitc-tower");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("launchers.json"), r#"{"vscode":"codium"}"#).unwrap();
        let s = Stores::open().unwrap();
        assert_eq!(get(&s.settings.resolved(""), "launchers.vscode"), "codium");
        assert!(dir.join("launchers.json").exists());
        fs::write(dir.join("settings.json"), r#"{"values":{"launchers":{"vscode":"cursor"}}}"#).unwrap();
        let s = Stores::open().unwrap();
        assert_eq!(get(&s.settings.resolved(""), "launchers.vscode"), "cursor");
        assert_eq!(s.settings.global().schema_version, 1);
    }

    #[test]
    fn settings_corrupt_and_read_only() {
        use std::os::unix::fs::PermissionsExt;
        let (_g, _h, s, dir) = open_temp();
        let path = dir.join("settings.json");
        fs::write(&path, "oops").unwrap();
        assert_eq!(get(&s.settings.resolved(""), "launchers.vscode"), "code");
        assert!(matches!(s.settings.patch(obj(json!({"defaults": {"agent": "a"}}))), Err(Error::Corrupt(_))));
        fs::write(&path, r#"{"schema_version":1,"values":{}}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(matches!(s.settings.patch(obj(json!({"defaults": {"agent": "a"}}))), Err(Error::ReadOnly(_))));
    }

    #[test]
    fn bindings() {
        let (_g, _h, s, _) = open_temp();
        let b = Binding {
            worktree_path: "/w/a".into(),
            session_id: "s1".into(),
            project_key: "/p".into(),
            branch_name: "aitc-tower/s1".into(),
            created_at: String::new(),
        };
        s.bindings.bind(&b).unwrap();
        s.bindings.bind(&b).unwrap();
        let b2 = Binding { session_id: "s2".into(), ..b.clone() };
        assert!(matches!(s.bindings.bind(&b2), Err(Error::AlreadyBound(id)) if id == "s1"));
        let got = s.bindings.by_session("s1").unwrap();
        assert!(got.worktree_path == "/w/a" && !got.created_at.is_empty());
        assert!(s.bindings.by_project("/p").len() == 1 && s.bindings.by_project("/q").is_empty());
        assert!(s.bindings.unbind("/w/a").unwrap());
        assert!(!s.bindings.unbind("/w/a").unwrap());
    }

    #[test]
    fn purge() {
        let (_g, _h, s, _) = open_temp();
        let proj_d = tempfile::tempdir().unwrap();
        let other_d = tempfile::tempdir().unwrap();
        let (proj, other) = (proj_d.path().to_str().unwrap(), other_d.path().to_str().unwrap());
        s.projects.add(proj, "").unwrap();
        s.projects.add(other, "").unwrap();
        s.settings.patch_project(proj, obj(json!({"defaults": {"agent": "x"}}))).unwrap();
        s.settings.patch_project(other, obj(json!({"defaults": {"agent": "y"}}))).unwrap();
        s.pins.add("in1").unwrap();
        s.pins.add("out").unwrap();
        for id in ["in1", "in2", "out"] {
            s.session_agents.set(id, "a").unwrap();
        }
        s.drafts.set("in2", "draft").unwrap();
        s.drafts.set("out", "keep").unwrap();
        s.order.set(vec![proj.into(), other.into()]).unwrap();
        let bind = |p: &str, id: &str, k: &str| Binding { worktree_path: p.into(), session_id: id.into(), project_key: k.into(), ..Default::default() };
        s.bindings.bind(&bind("/w/1", "in1", proj)).unwrap();
        s.bindings.bind(&bind("/w/2", "out", other)).unwrap();
        let ids = vec!["in1".to_string(), "in2".to_string()];
        let want: BTreeMap<String, usize> =
            [("projects", 1), ("projectSettings", 1), ("pins", 1), ("sessionAgents", 2), ("worktreeBindings", 1)]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
        assert_eq!(s.summary(proj, &ids), want);
        let res = s.purge(proj, &ids).unwrap();
        assert_eq!(res.counts, want);
        assert_eq!(res.worktree_paths, vec!["/w/1"]);
        assert_eq!(s.summary(proj, &ids).values().sum::<usize>(), 0);
        assert!(s.projects.list().len() == 1 && s.order.get().len() == 1 && s.drafts.get().len() == 1);
        assert!(s.pins.get().sessions.len() == 1 && s.bindings.by_project(other).len() == 1);
        assert!(s.settings.project_overrides(other).contains_key("defaults"));
    }
}
