//! Building and running agent CLI invocations, and discovering Copilot's options.

use regex::Regex;
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::UnboundedSender;

/// Values accepted by `--reasoning-effort` and `--mode`.
pub const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const MODES: &[&str] = &["interactive", "plan", "autopilot"];

static NAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,99}$").unwrap());
static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07").unwrap());
static MCP_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+(\S+)\s+\(([^)]+)\)\s*$").unwrap());
static RECENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""recentModelIds"\s*:\s*\[([^\]]*)\]"#).unwrap());
static QUOTED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]+)""#).unwrap());

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub prompt: String,
    pub session_id: String,
    /// Where the CLI runs: a new session starts there, a resumed one moves
    /// there (empty keeps the session's own cwd).
    pub cwd: String,
    pub name: String,
    pub agent: String,
    /// --model, --reasoning-effort and --mode; empty keeps the CLI default.
    pub model: String,
    pub effort: String,
    pub mode: String,
    /// MCP servers switched off for this run (--disable-mcp-server).
    pub disabled_mcp: Vec<String>,
}

impl Options {
    /// Rejects values that could be mistaken for flags or that the CLI does not know.
    pub fn validate(&self) -> Result<(), String> {
        if !self.model.is_empty() && !NAME_RE.is_match(&self.model) {
            return Err(format!("invalid model {:?}", self.model));
        }
        if !self.effort.is_empty() && !EFFORTS.contains(&self.effort.as_str()) {
            return Err(format!("invalid reasoning effort {:?}", self.effort));
        }
        if !self.mode.is_empty() && !MODES.contains(&self.mode.as_str()) {
            return Err(format!("invalid mode {:?}", self.mode));
        }
        if let Some(n) = self.disabled_mcp.iter().find(|n| !NAME_RE.is_match(n)) {
            return Err(format!("invalid MCP server name {n:?}"));
        }
        Ok(())
    }
}

/// Copilot's arguments for o.
pub fn build_args(o: &Options) -> Vec<String> {
    let mut a: Vec<String> =
        ["-p", &o.prompt, "--allow-all", "-s", "--output-format", "json", "--disable-builtin-mcps"].map(String::from).to_vec();
    if !o.session_id.is_empty() {
        a.push(format!("--resume={}", o.session_id));
    }
    // Copilot persists -C as the session's cwd, so a resume moves it there.
    if !o.cwd.is_empty() {
        a.extend(["-C".into(), o.cwd.clone()]);
    }
    if o.session_id.is_empty() && !o.name.is_empty() {
        a.extend(["-n".into(), o.name.clone()]);
    }
    if !o.agent.is_empty() {
        a.extend(["--agent".into(), o.agent.clone()]);
    }
    if !o.model.is_empty() {
        a.extend(["--model".into(), o.model.clone()]);
    }
    if !o.effort.is_empty() {
        a.extend(["--reasoning-effort".into(), o.effort.clone()]);
    }
    if !o.mode.is_empty() && o.mode != "interactive" {
        a.extend(["--mode".into(), o.mode.clone()]);
    }
    for n in &o.disabled_mcp {
        a.extend(["--disable-mcp-server".into(), n.clone()]);
    }
    a
}

/// One agent CLI invocation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Command {
    pub bin: String,
    pub args: Vec<String>,
    /// Working directory; "" inherits ours.
    pub dir: String,
    /// Fed to the process. CLIs that take the prompt on stdin get it here, so a
    /// prompt starting with "-" is never read as a flag.
    pub stdin: String,
}

pub fn copilot_command(o: &Options) -> Command {
    Command { bin: "copilot".into(), args: build_args(o), dir: o.cwd.clone(), stdin: String::new() }
}

/// Extra environment for spawned CLIs.
pub fn extra_env() -> Vec<(&'static str, &'static str)> {
    if cfg!(target_os = "linux") { vec![("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")] } else { vec![] }
}

pub fn error_frame(msg: &str) -> Vec<u8> {
    json!({"type": "error", "data": {"message": msg}}).to_string().into_bytes()
}

fn exit_frame(code: i32) -> Vec<u8> {
    json!({"type": "process.exit", "data": {"code": code}}).to_string().into_bytes()
}

/// Spawns c and sends JSON frames to tx until the process exits. Stdout lines
/// that are valid JSON are forwarded; stderr is forwarded as error frames.
/// When the receiver goes away (the client left) the process is killed.
/// Returns the exit code (-1 on spawn failure or a kill).
pub async fn run(c: &Command, tx: &UnboundedSender<Vec<u8>>) -> i32 {
    let mut cmd = tokio::process::Command::new(&c.bin);
    cmd.args(&c.args).envs(extra_env()).kill_on_drop(true);
    if !c.dir.is_empty() {
        cmd.current_dir(&c.dir);
    }
    cmd.stdin(if c.stdin.is_empty() { std::process::Stdio::null() } else { std::process::Stdio::piped() });
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            let _ = tx.send(error_frame(&format!("failed to spawn {}: {e}", c.bin)));
            let _ = tx.send(exit_frame(-1));
            return -1;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let input = c.stdin.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(input.as_bytes()).await;
        });
    }
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let (otx, etx) = (tx.clone(), tx.clone());
    let out_task = async move {
        let mut r = BufReader::with_capacity(64 * 1024, stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            match r.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let l = line.strip_suffix(b"\n").unwrap_or(&line);
            let l = l.strip_suffix(b"\r").unwrap_or(l);
            if serde_json::from_slice::<serde::de::IgnoredAny>(l).is_ok() {
                let _ = otx.send(l.to_vec());
            }
        }
    };
    let err_task = async move {
        let mut buf = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let _ = etx.send(error_frame(&String::from_utf8_lossy(&buf[..n])));
        }
    };
    let readers = async { tokio::join!(out_task, err_task) };
    tokio::select! {
        _ = readers => {}
        _ = tx.closed() => { let _ = child.start_kill(); }
    }
    let code = match child.wait().await {
        Ok(st) => st.code().unwrap_or(-1),
        Err(_) => -1,
    };
    let _ = tx.send(exit_frame(code));
    code
}

/// The agent's name as Copilot shows it: the frontmatter `name:`, else the
/// file name without .agent.md/.md. None for other files.
fn agent_name(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_str()?;
    let stem = file.strip_suffix(".agent.md").or_else(|| file.strip_suffix(".md"))?;
    let text = std::fs::read_to_string(path).ok()?;
    let front = text.strip_prefix("---").and_then(|t| t.split("\n---").next()).unwrap_or("");
    let name = front.lines().find_map(|l| l.strip_prefix("name:")).map(|n| n.trim().trim_matches(['"', '\'']));
    Some(name.filter(|n| !n.is_empty()).unwrap_or(stem).to_string())
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
}

/// Custom agents from the files Copilot loads them from: repo/.github/agents,
/// copilot/agents and agents/ of enabled installed plugins. Reading files
/// instead of probing the CLI, because every `copilot -p` probe leaves an
/// empty session behind.
/// ponytail: misses org/enterprise (remote) agents and custom "agents" paths
/// in plugin manifests; read them if someone needs those.
fn agents_from(copilot: &Path, repo: &Path) -> Vec<String> {
    let settings: serde_json::Value = std::fs::read_to_string(copilot.join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut dirs = vec![repo.join(".github").join("agents"), copilot.join("agents")];
    for market in subdirs(&copilot.join("installed-plugins")) {
        for plugin in subdirs(&market) {
            let key = format!("{}@{}", plugin.file_name().unwrap_or_default().to_string_lossy(), market.file_name().unwrap_or_default().to_string_lossy());
            if settings["enabledPlugins"][&key] != false {
                dirs.push(plugin.join("agents"));
            }
        }
    }
    let mut names: Vec<String> =
        dirs.iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()).filter_map(|e| agent_name(&e.path())).collect();
    names.sort();
    names.dedup();
    names
}

/// The custom agents Copilot offers for the current directory.
pub fn discover_agents() -> Vec<String> {
    agents_from(&crate::paths::copilot_dir(), Path::new("."))
}

fn run_copilot(args: &[&str], timeout: Duration) -> std::io::Result<crate::util::Output> {
    let mut cmd = std::process::Command::new("copilot");
    cmd.args(args).envs(extra_env());
    crate::util::run_timeout(cmd, timeout)
}

/// An MCP server known to the Copilot CLI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct McpServer {
    pub name: String,
    /// user, plugin, builtin, workspace…
    pub source: String,
    /// local, http…
    #[serde(rename = "type")]
    pub typ: String,
}

/// What can be chosen for a Copilot run.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub models: Vec<String>,
    pub efforts: &'static [&'static str],
    pub modes: &'static [&'static str],
    pub mcp_servers: Vec<McpServer>,
}

/// Parses `copilot mcp list`: group headers ("User servers:") followed by "name (type)" lines.
pub fn parse_mcp_list(out: &str) -> Vec<McpServer> {
    let clean = ANSI_RE.replace_all(out, "");
    let mut servers = vec![];
    let mut source = String::new();
    for line in clean.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.ends_with(':') && !line.starts_with(' ') {
            source = line.trim_end_matches(':').trim_end_matches(" servers").to_lowercase();
            continue;
        }
        if let Some(m) = MCP_LINE_RE.captures(line) {
            servers.push(McpServer { name: m[1].into(), source: source.clone(), typ: m[2].into() });
        }
    }
    servers
}

/// The models used recently, from the CLI config (JSON with comments, so a regex).
fn recent_models() -> Vec<String> {
    let Ok(data) = std::fs::read_to_string(crate::paths::copilot_dir().join("config.json")) else { return vec![] };
    let Some(m) = RECENT_RE.captures(&data) else { return vec![] };
    QUOTED_RE.captures_iter(&m[1]).map(|q| q[1].to_string()).collect()
}

/// The selectable options; the MCP list is cached for a minute.
pub fn discover_info() -> Info {
    static CACHE: Mutex<Option<(Instant, Vec<McpServer>)>> = Mutex::new(None);
    let servers = {
        let mut c = CACHE.lock().unwrap();
        if c.as_ref().is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(60)) {
            let list = match run_copilot(&["mcp", "list"], Duration::from_secs(20)) {
                Ok(o) if o.success => parse_mcp_list(&o.stdout),
                _ => vec![],
            };
            *c = Some((Instant::now(), list));
        }
        c.as_ref().map(|(_, l)| l.clone()).unwrap_or_default()
    };
    let mut models = vec!["auto".to_string()];
    for m in recent_models() {
        if !models.contains(&m) {
            models.push(m);
        }
    }
    Info { models, efforts: EFFORTS, modes: MODES, mcp_servers: servers }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn opts(prompt: &str) -> Options {
        Options { prompt: prompt.into(), ..Default::default() }
    }

    #[test]
    fn args() {
        let got = build_args(&Options { session_id: "abc".into(), agent: "x".into(), ..opts("hi") });
        assert_eq!(got, ["-p", "hi", "--allow-all", "-s", "--output-format", "json", "--disable-builtin-mcps", "--resume=abc", "--agent", "x"]);
        let got = build_args(&Options { cwd: "/w".into(), name: "n".into(), ..opts("hi") }).join(" ");
        assert!(got.ends_with("-C /w -n n"), "{got}");
        let c = copilot_command(&Options { session_id: "abc".into(), cwd: "/wt".into(), ..opts("hi") });
        assert!(c.dir == "/wt" && c.args.join(" ").contains("--resume=abc -C /wt"));
        let o = Options {
            session_id: "abc".into(),
            model: "gpt-5".into(),
            effort: "high".into(),
            mode: "plan".into(),
            disabled_mcp: vec!["a".into(), "b".into()],
            ..opts("hi")
        };
        assert!(build_args(&o).join(" ").ends_with("--model gpt-5 --reasoning-effort high --mode plan --disable-mcp-server a --disable-mcp-server b"));
        assert!(!build_args(&Options { mode: "interactive".into(), ..opts("hi") }).contains(&"--mode".to_string()));
    }

    #[test]
    fn validate() {
        let bad = [
            Options { model: "--yolo".into(), ..Default::default() },
            Options { model: "a b".into(), ..Default::default() },
            Options { effort: "huge".into(), ..Default::default() },
            Options { mode: "x".into(), ..Default::default() },
            Options { disabled_mcp: vec!["-x".into()], ..Default::default() },
        ];
        for o in bad {
            assert!(o.validate().is_err(), "{o:?}");
        }
        let ok = Options {
            model: "claude-sonnet-5.5".into(),
            effort: "max".into(),
            mode: "autopilot".into(),
            disabled_mcp: vec!["github-mcp-server".into()],
            ..Default::default()
        };
        ok.validate().unwrap();
    }

    #[test]
    fn agents_from_files() {
        let d = tempfile::tempdir().unwrap();
        let (cop, repo) = (d.path().join("cop"), d.path().join("repo"));
        let put = |p: PathBuf, body: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        put(repo.join(".github/agents/stem.agent.md"), "---\nname: \"Fancy Name\"\ndescription: d\n---\nbody\n");
        put(repo.join(".github/agents/plain.md"), "---\r\ndescription: d\r\n---\r\nname: not-frontmatter\r\n");
        put(repo.join(".github/agents/notes.txt"), "x");
        put(cop.join("agents/user.agent.md"), "no frontmatter");
        put(cop.join("installed-plugins/mkt/on/agents/plug.agent.md"), "");
        put(cop.join("installed-plugins/mkt/off/agents/hidden.agent.md"), "");
        put(cop.join("settings.json"), r#"{"enabledPlugins": {"off@mkt": false, "on@mkt": true}}"#);
        assert_eq!(agents_from(&cop, &repo), ["Fancy Name", "plain", "plug", "user"]);
    }

    #[test]
    fn mcp_list() {
        let out = "User servers:\n  playwright (local)\n\nPlugin servers:\n  datadog (http)\n\nBuiltin servers:\n  github-mcp-server (http)\n";
        let s = |n: &str, src: &str, t: &str| McpServer { name: n.into(), source: src.into(), typ: t.into() };
        assert_eq!(parse_mcp_list(out), vec![s("playwright", "user", "local"), s("datadog", "plugin", "http"), s("github-mcp-server", "builtin", "http")]);
    }

    fn script(body: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("agent");
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = p.to_string_lossy().into_owned();
        (dir, p)
    }

    async fn collect(c: Command) -> (i32, Vec<String>) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let code = run(&c, &tx).await;
        drop(tx);
        let mut frames = vec![];
        while let Some(f) = rx.recv().await {
            frames.push(String::from_utf8(f).unwrap());
        }
        (code, frames)
    }

    #[tokio::test]
    async fn run_forwards_json_and_stderr() {
        let (_d, bin) = script("#!/bin/sh\necho '{\"type\":\"a\"}'\necho garbage\necho oops >&2\necho '{\"type\":\"b\"}'\nexit 3\n");
        let (code, frames) = collect(Command { bin, ..Default::default() }).await;
        let joined = frames.join("\n");
        assert_eq!(code, 3);
        for w in [r#"{"type":"a"}"#, r#"{"type":"b"}"#, r#""message":"oops\n""#, r#"{"data":{"code":3},"type":"process.exit"}"#] {
            assert!(joined.contains(w), "missing {w} in {joined}");
        }
        assert!(!joined.contains("garbage"));
    }

    #[tokio::test]
    async fn run_spawn_failure() {
        let (code, frames) = collect(Command { bin: "/nonexistent/agent".into(), ..Default::default() }).await;
        assert!(code == -1 && frames.len() == 2 && frames[0].contains("\"error\""), "{frames:?}");
    }

    #[tokio::test]
    async fn run_dir_and_stdin() {
        let (_d, bin) = script("#!/bin/sh\nprintf '{\"pwd\":\"%s\",\"in\":\"%s\",\"arg\":\"%s\"}\\n' \"$(pwd)\" \"$(cat)\" \"$1\"\n");
        let work = tempfile::tempdir().unwrap();
        let w = work.path().canonicalize().unwrap().to_string_lossy().into_owned();
        let (code, frames) =
            collect(Command { bin, args: vec!["-x".into()], dir: w.clone(), stdin: "-rf hello".into() }).await;
        assert_eq!(code, 0);
        assert_eq!(frames[0], format!(r#"{{"pwd":"{w}","in":"-rf hello","arg":"-x"}}"#));
    }

    #[tokio::test]
    async fn run_killed_when_client_leaves() {
        let (_d, bin) = script("#!/bin/sh\nexec sleep 30\n");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let t = tokio::spawn(async move { run(&Command { bin, ..Default::default() }, &tx).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(rx);
        let code = tokio::time::timeout(Duration::from_secs(5), t).await.expect("killed").unwrap();
        assert_eq!(code, -1);
    }
}
