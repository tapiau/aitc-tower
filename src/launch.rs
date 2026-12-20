//! Opening editors, terminals and the browser; restarting the server.

use regex::Regex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

pub const ENV_RESTART_DELAY_MS: &str = "ATC_TOWER_RESTART_DELAY_MS";
pub const ENV_RESTART_PORT: &str = "ATC_TOWER_RESTART_PORT";
const DBUS: &str = "DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null";
const EDITORS: &[&str] = &["code", "code-insiders", "cursor", "codium"];

static WIN_SAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._=\-]+$").unwrap());

// ---- process helpers, replaceable in tests

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;

    #[derive(Default)]
    pub struct Fake {
        pub found: Vec<&'static str>,
        pub spawned: Vec<(String, Vec<String>)>,
        pub run: Option<Box<dyn Fn(&str, &[String]) -> std::io::Result<String>>>,
        pub glob: Option<Box<dyn Fn(&str) -> Vec<String>>>,
    }

    thread_local! { pub static FAKE: RefCell<Option<Fake>> = const { RefCell::new(None) }; }

    pub fn install(f: Fake) {
        FAKE.with(|c| *c.borrow_mut() = Some(f));
    }

    pub fn spawned() -> Vec<(String, Vec<String>)> {
        FAKE.with(|c| c.borrow().as_ref().map(|f| f.spawned.clone()).unwrap_or_default())
    }
}

fn look_path(name: &str) -> Option<String> {
    #[cfg(test)]
    if let Some(r) = fake::FAKE.with(|c| c.borrow().as_ref().map(|f| f.found.contains(&name).then(|| format!("/bin/{name}")))) {
        return r;
    }
    which::which(name).ok().map(|p| p.to_string_lossy().into_owned())
}

/// Starts a process with null stdio, detached, and never waits for it.
fn spawn(bin: &str, args: &[String], env: &[(&str, &str)]) -> std::io::Result<()> {
    #[cfg(test)]
    if fake::FAKE.with(|c| c.borrow().is_some()) {
        fake::FAKE.with(|c| c.borrow_mut().as_mut().unwrap().spawned.push((bin.into(), args.to_vec())));
        return Ok(());
    }
    let mut cmd = Command::new(bin);
    cmd.args(args).envs(env.iter().copied()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    detach(&mut cmd);
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
}

fn run_cmd(bin: &str, args: &[String]) -> std::io::Result<String> {
    #[cfg(test)]
    if let Some(r) = fake::FAKE.with(|c| c.borrow().as_ref().and_then(|f| f.run.as_ref().map(|r| r(bin, args)))) {
        return r;
    }
    let out = Command::new(bin).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output()?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(std::io::Error::other(format!("{bin} exited with {}", out.status)))
    }
}

fn glob_paths(pattern: &str) -> Vec<String> {
    #[cfg(test)]
    if let Some(r) = fake::FAKE.with(|c| c.borrow().as_ref().and_then(|f| f.glob.as_ref().map(|g| g(pattern)))) {
        return r;
    }
    glob::glob(pattern).map(|g| g.flatten().map(|p| p.to_string_lossy().into_owned()).collect()).unwrap_or_default()
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Opens url with the platform default handler.
pub fn open_browser(url: &str) -> std::io::Result<()> {
    if cfg!(target_os = "macos") {
        spawn("open", &strs(&[url]), &[])
    } else if cfg!(windows) {
        spawn("rundll32", &strs(&["url.dll,FileProtocolHandler", url]), &[])
    } else {
        spawn("xdg-open", &strs(&[url]), &[])
    }
}

/// Starts a detached copy of the current executable with the same args. The
/// replacement calls wait_for_restart before binding its port.
pub fn restart(port: u16) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = port.to_string();
    spawn(&exe.to_string_lossy(), &args, &[("ATC_TOWER_NO_OPEN", "1"), (ENV_RESTART_DELAY_MS, "1000"), (ENV_RESTART_PORT, &port)])
}

/// Sleeps for the delay requested by restart, if any.
pub fn wait_for_restart() {
    if let Some(ms) = std::env::var(ENV_RESTART_DELAY_MS).ok().and_then(|v| v.parse::<u64>().ok()).filter(|ms| *ms > 0) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Whether the server runs inside Windows Subsystem for Linux.
fn in_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WSL_INTEROP").is_some_and(|v| !v.is_empty())
        || std::fs::read_to_string("/proc/version").is_ok_and(|v| v.to_lowercase().contains("microsoft"))
}

// ---- editors

/// The result of opening an editor.
#[derive(Debug, Clone, Serialize, Default)]
pub struct EditorResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bin: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

fn fail(code: &str, hint: &str) -> EditorResult {
    EditorResult { error: code.into(), hint: hint.into(), ..Default::default() }
}

/// The resolved root of cwd, or the failure reply.
fn editor_root(cwd: &str) -> Result<PathBuf, EditorResult> {
    if cwd.is_empty() {
        return Err(fail("session-missing-cwd", "the session has no working directory"));
    }
    let root = std::fs::canonicalize(cwd).map_err(|e| fail("cwd-not-accessible", &e.to_string()))?;
    if !root.is_dir() {
        return Err(fail("cwd-not-accessible", "working directory is not an accessible directory"));
    }
    Ok(root)
}

fn editor_target(cwd: &str, root: &Path, rel: &str) -> Result<String, EditorResult> {
    if rel.is_empty() {
        return Ok(cwd.into());
    }
    resolve_inside(root, rel)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|code| fail(code, "path must be a file or directory inside the session working directory"))
}

/// Opens cwd (or rel inside it) in an allowlisted VS Code-like editor.
pub fn vscode(cwd: &str, rel: &str, bin: &str) -> EditorResult {
    let bin = if bin.is_empty() { "code" } else { bin };
    if !EDITORS.contains(&bin) {
        return fail("invalid-editor", "allowed editors: code, code-insiders, cursor, codium");
    }
    let root = match editor_root(cwd) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let target = match editor_target(cwd, &root, rel) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let Some(path) = look_path(bin) else { return fail("vscode-not-on-path", &format!("install {bin} and add it to PATH")) };
    if let Err(e) = spawn(&path, std::slice::from_ref(&target), &[]) {
        return fail("spawn-failed", &e.to_string());
    }
    EditorResult { ok: true, bin: bin.into(), path: target, ..Default::default() }
}

/// The usual IntelliJ IDEA install locations, per platform.
fn idea_globs() -> Vec<String> {
    let home = crate::paths::home().to_string_lossy().into_owned();
    let toolbox = format!("{home}/.local/share/JetBrains/Toolbox/scripts/idea");
    if cfg!(windows) {
        let mut g = vec![];
        for env in ["LOCALAPPDATA", "ProgramFiles"] {
            if let Some(base) = std::env::var_os(env).filter(|b| !b.is_empty()) {
                let b = base.to_string_lossy();
                g.push(format!(r"{b}\Programs\IntelliJ*\bin\idea64.exe"));
                g.push(format!(r"{b}\JetBrains\IntelliJ*\bin\idea64.exe"));
                g.push(format!(r"{b}\JetBrains\Toolbox\apps\*\ch-*\*\bin\idea64.exe"));
            }
        }
        return g;
    }
    if in_wsl() {
        return vec![
            "/mnt/c/Users/*/AppData/Local/Programs/IntelliJ*/bin/idea64.exe".into(),
            "/mnt/c/Users/*/AppData/Local/JetBrains/IntelliJ*/bin/idea64.exe".into(),
            "/mnt/c/Users/*/AppData/Local/JetBrains/Toolbox/apps/*/ch-*/*/bin/idea64.exe".into(),
            "/mnt/c/Program Files/JetBrains/IntelliJ*/bin/idea64.exe".into(),
            "/opt/idea*/bin/idea.sh".into(),
            "/opt/intellij*/bin/idea.sh".into(),
            toolbox,
        ];
    }
    if cfg!(target_os = "macos") {
        return vec!["/Applications/IntelliJ IDEA*.app/Contents/MacOS/idea".into()];
    }
    vec!["/opt/idea*/bin/idea.sh".into(), "/opt/intellij*/bin/idea.sh".into(), toolbox]
}

/// Locates IntelliJ IDEA: an explicit path wins, then PATH, then known install
/// dirs (newest version first).
pub fn find_idea(explicit: &str) -> Option<String> {
    if !explicit.is_empty() {
        return Path::new(explicit).is_file().then(|| explicit.into());
    }
    if let Some(p) = ["idea", "idea64.exe", "idea.sh"].iter().find_map(|n| look_path(n)) {
        return Some(p);
    }
    idea_globs().iter().find_map(|g| {
        let mut m = glob_paths(g);
        m.sort();
        m.pop()
    })
}

/// Opens cwd (or rel inside it) in IntelliJ IDEA. explicit is an optional path to the launcher.
pub fn idea(cwd: &str, rel: &str, explicit: &str) -> EditorResult {
    let root = match editor_root(cwd) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let target = match editor_target(cwd, &root, rel) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let Some(bin) = find_idea(explicit) else {
        return fail("idea-not-found", "set the IntelliJ path in Settings (launchers.idea) or add idea to PATH");
    };
    let mut arg = target;
    if bin.to_lowercase().ends_with(".exe") && !cfg!(windows) {
        match run_cmd("wslpath", &strs(&["-w", &arg])) {
            Ok(out) => arg = out.trim().into(),
            Err(e) => return fail("spawn-failed", &format!("wslpath failed: {e}")),
        }
    }
    if let Err(e) = spawn(&bin, std::slice::from_ref(&arg), &[]) {
        return fail("spawn-failed", &e.to_string());
    }
    EditorResult { ok: true, bin: crate::paths::base(&bin), path: arg, ..Default::default() }
}

/// The symlink-resolved absolute path of rel, ensuring it stays inside root.
fn resolve_inside(root: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    if rel.contains('\0') {
        return Err("invalid-path");
    }
    let mut rel = PathBuf::from(rel);
    if rel.is_absolute() {
        // File events carry absolute paths; accept them when they are inside root.
        let clean = PathBuf::from(crate::paths::clean(&rel.to_string_lossy()));
        match clean.strip_prefix(root) {
            Ok(r) => rel = r.to_path_buf(),
            Err(_) => return Err("invalid-path"),
        }
    }
    let joined = PathBuf::from(crate::paths::clean(&root.join(&rel).to_string_lossy()));
    if !joined.starts_with(root) {
        return Err("invalid-path");
    }
    let resolved = std::fs::canonicalize(&joined).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { "path-not-found" } else { "invalid-path" }
    })?;
    if !resolved.starts_with(root) {
        return Err("invalid-path");
    }
    Ok(resolved)
}

// ---- terminals

#[derive(Debug, Clone, Serialize, Default)]
pub struct TerminalResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(skip_serializing_if = "is_zero")]
    pub pid: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl TerminalResult {
    pub fn err(code: &str) -> Self {
        Self { error: code.into(), ..Default::default() }
    }

    fn opened(bin: &str) -> Self {
        Self { ok: true, bin: bin.into(), ..Default::default() }
    }
}

/// Quotes s for a POSIX shell.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Escapes s for use inside an AppleScript string literal.
fn as_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', r"\\").replace('"', "\\\""))
}

/// A shell line that runs argv in cwd.
fn posix_command(cwd: &str, argv: &[String], dbus: bool) -> String {
    let mut cmd = format!("cd {} &&", sh_quote(cwd));
    if dbus {
        cmd.push(' ');
        cmd.push_str(DBUS);
    }
    for a in argv {
        cmd.push(' ');
        cmd.push_str(&sh_quote(a));
    }
    cmd
}

/// Opens a new terminal window running argv (a CLI resuming a session) in cwd.
pub fn terminal(cwd: &str, argv: &[String]) -> TerminalResult {
    if argv.is_empty() {
        return TerminalResult::err("invalid-argument");
    }
    if !Path::new(cwd).is_dir() {
        return TerminalResult::err("cwd-not-accessible");
    }
    if cfg!(windows) {
        return terminal_windows(cwd, argv);
    }
    if cfg!(target_os = "macos") {
        return terminal_darwin(cwd, argv);
    }
    if in_wsl() {
        let r = terminal_wsl(cwd, argv);
        if r.ok {
            return r;
        }
    }
    terminal_linux(cwd, argv)
}

/// A Windows terminal (Windows Terminal, else conhost) that runs argv inside
/// the current WSL distribution.
fn terminal_wsl(cwd: &str, argv: &[String]) -> TerminalResult {
    let mut wsl = vec!["wsl.exe".to_string()];
    if let Ok(d) = std::env::var("WSL_DISTRO_NAME") {
        if !d.is_empty() {
            wsl.extend(["-d".into(), d]);
        }
    }
    wsl.extend(strs(&["--cd", cwd, "--", "bash", "-lc"]));
    wsl.push(posix_command(cwd, argv, true));
    if let Some(p) = look_path("wt.exe") {
        if spawn(&p, &wsl, &[]).is_ok() {
            return TerminalResult::opened("wt.exe");
        }
    }
    if let Some(p) = look_path("cmd.exe") {
        let args: Vec<String> = strs(&["/c", "start", ""]).into_iter().chain(wsl).collect();
        if spawn(&p, &args, &[]).is_ok() {
            return TerminalResult::opened("cmd.exe");
        }
    }
    TerminalResult::err("no-terminal-found")
}

fn terminal_linux(cwd: &str, argv: &[String]) -> TerminalResult {
    let script = posix_command(cwd, argv, true);
    let mut cands: Vec<(String, Vec<String>)> = vec![];
    let over: Vec<String> = std::env::var("ATC_TOWER_TERMINAL").unwrap_or_default().split_whitespace().map(String::from).collect();
    if let Some((bin, rest)) = over.split_first() {
        let args = if rest.is_empty() { vec!["-e".to_string()] } else { rest.to_vec() };
        cands.push((bin.clone(), args));
    }
    cands.push(("x-terminal-emulator".into(), strs(&["-e"])));
    cands.push(("gnome-terminal".into(), strs(&["--"])));
    cands.push(("konsole".into(), strs(&["-e"])));
    for (bin, mut args) in cands {
        let Some(path) = look_path(&bin) else { continue };
        args.extend(strs(&["sh", "-c", &script]));
        if spawn(&path, &args, &[]).is_ok() {
            return TerminalResult::opened(&crate::paths::base(&bin));
        }
    }
    TerminalResult { hint: "install gnome-terminal/konsole or set ATC_TOWER_TERMINAL".into(), ..TerminalResult::err("no-terminal-found") }
}

fn terminal_darwin(cwd: &str, argv: &[String]) -> TerminalResult {
    let Some(path) = look_path("osascript") else { return TerminalResult::err("no-terminal-found") };
    let cmd = posix_command(cwd, argv, false);
    let args = vec![
        "-e".into(),
        format!("tell application \"Terminal\" to do script {}", as_quote(&cmd)),
        "-e".into(),
        "tell application \"Terminal\" to activate".into(),
    ];
    match spawn(&path, &args, &[]) {
        Ok(()) => TerminalResult::opened("osascript"),
        Err(e) => TerminalResult { hint: e.to_string(), ..TerminalResult::err("no-terminal-found") },
    }
}

fn terminal_windows(cwd: &str, argv: &[String]) -> TerminalResult {
    if argv.iter().any(|a| !WIN_SAFE.is_match(a)) || cwd.contains(['"', '%', '^', '&', '|', '<', '>']) {
        return TerminalResult::err("invalid-argument");
    }
    if let Some(p) = look_path("wt") {
        let args: Vec<String> = strs(&["-d", cwd, "cmd", "/k"]).into_iter().chain(argv.iter().cloned()).collect();
        if spawn(&p, &args, &[]).is_ok() {
            return TerminalResult::opened("wt");
        }
    }
    if let Some(p) = look_path("cmd") {
        let args: Vec<String> = strs(&["/c", "start", "", "/D", cwd, "cmd", "/k"]).into_iter().chain(argv.iter().cloned()).collect();
        if spawn(&p, &args, &[]).is_ok() {
            return TerminalResult::opened("cmd");
        }
    }
    TerminalResult::err("no-terminal-found")
}

fn parent_pid(pid: i64) -> i64 {
    let Ok(s) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return 0 };
    let Some(i) = s.rfind(')') else { return 0 };
    s[i + 1..].split_whitespace().nth(1).and_then(|p| p.parse().ok()).unwrap_or(0)
}

fn ancestors(mut pid: i64) -> Vec<i64> {
    let mut out = vec![pid];
    if !cfg!(target_os = "linux") {
        return out;
    }
    for _ in 0..16 {
        pid = parent_pid(pid);
        if pid <= 1 {
            break;
        }
        out.push(pid);
    }
    out
}

fn unfocused(reason: &str, hint: &str) -> TerminalResult {
    TerminalResult { ok: true, focused: Some(false), reason: reason.into(), hint: hint.into(), ..Default::default() }
}

fn focused(pid: i64) -> TerminalResult {
    TerminalResult { ok: true, focused: Some(true), pid, ..Default::default() }
}

/// Tries to raise the terminal window hosting the live process pid.
pub fn focus(pid: i64) -> TerminalResult {
    if pid <= 0 {
        return unfocused("invalid-pid", "");
    }
    if cfg!(windows) {
        focus_windows(pid)
    } else if cfg!(target_os = "macos") {
        focus_darwin(pid)
    } else {
        focus_linux(pid)
    }
}

fn focus_linux(pid: i64) -> TerminalResult {
    let chain = ancestors(pid);
    let (wm, xd) = (look_path("wmctrl").is_some(), look_path("xdotool").is_some());
    if !wm && !xd {
        return unfocused("no-focus-tool", "install wmctrl or xdotool");
    }
    if wm {
        if let Ok(out) = run_cmd("wmctrl", &strs(&["-lp"])) {
            let wins: std::collections::HashMap<i64, String> = out
                .lines()
                .filter_map(|l| {
                    let f: Vec<&str> = l.split_whitespace().collect();
                    Some((f.get(2)?.parse().ok()?, f[0].to_string()))
                })
                .collect();
            for p in &chain {
                if let Some(id) = wins.get(p) {
                    if run_cmd("wmctrl", &strs(&["-ia", id])).is_ok() {
                        return focused(pid);
                    }
                }
            }
        }
    }
    if xd {
        for p in &chain {
            let Ok(out) = run_cmd("xdotool", &strs(&["search", "--pid", &p.to_string()])) else { continue };
            if let Some(id) = out.split_whitespace().last() {
                if run_cmd("xdotool", &strs(&["windowactivate", id])).is_ok() {
                    return focused(pid);
                }
            }
        }
    }
    unfocused("window-not-found", "no window found for the session process")
}

fn focus_darwin(pid: i64) -> TerminalResult {
    if look_path("osascript").is_none() {
        return unfocused("no-focus-tool", "osascript not found");
    }
    let script = format!("tell application \"System Events\" to set frontmost of (first process whose unix id is {pid}) to true");
    match run_cmd("osascript", &strs(&["-e", &script])) {
        Ok(_) => focused(pid),
        Err(_) => unfocused("window-not-found", "could not focus the process window"),
    }
}

const WIN_FOCUS_SCRIPT: &str = r#"Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int c);'
$id=%d
for($i=0;$i -lt 16 -and $id;$i++){
  $p=Get-Process -Id $id -ErrorAction SilentlyContinue
  if($p -and $p.MainWindowHandle -ne 0){[W.U]::ShowWindow($p.MainWindowHandle,9)|Out-Null;if([W.U]::SetForegroundWindow($p.MainWindowHandle)){exit 0}}
  $id=(Get-CimInstance Win32_Process -Filter "ProcessId=$id" -ErrorAction SilentlyContinue).ParentProcessId
}
exit 1"#;

fn focus_windows(pid: i64) -> TerminalResult {
    let Some(ps) = look_path("powershell") else { return unfocused("no-focus-tool", "powershell not found") };
    let script = WIN_FOCUS_SCRIPT.replacen("%d", &pid.to_string(), 1);
    match run_cmd(&ps, &strs(&["-NoProfile", "-NonInteractive", "-Command", &script])) {
        Ok(_) => focused(pid),
        Err(_) => unfocused("window-not-found", "could not focus the process window"),
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Fake, install, spawned};
    use super::*;

    fn found(names: &[&'static str]) {
        install(Fake { found: names.to_vec(), ..Default::default() });
    }

    #[test]
    fn vscode_paths() {
        found(&["code"]);
        let d = tempfile::tempdir().unwrap();
        let cwd = d.path().canonicalize().unwrap();
        let c = cwd.to_str().unwrap();
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        std::fs::write(cwd.join("sub/a.go"), "").unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), cwd.join("link")).unwrap();
        assert!(vscode(c, &format!("{c}/sub/a.go"), "code").ok);
        let r = vscode(c, "sub/a.go", "code");
        assert!(r.ok && spawned().len() == 2);
        let missing = format!("{c}/missing");
        let cases = [
            (c, "../x", "code", "invalid-path"),
            (c, "link", "code", "invalid-path"),
            (c, "/etc/passwd", "code", "invalid-path"),
            (c, "nope", "code", "path-not-found"),
            (c, "", "rm", "invalid-editor"),
            (c, "", "cursor", "vscode-not-on-path"),
            ("", "", "code", "session-missing-cwd"),
            (missing.as_str(), "", "code", "cwd-not-accessible"),
        ];
        for (cwd, rel, bin, err) in cases {
            let r = vscode(cwd, rel, bin);
            assert!(!r.ok && r.error == err, "{cwd} {rel} {bin} => {r:?}");
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("a'b $x"), r"'a'\''b $x'");
        assert_eq!(as_quote(r#"a"b\c"#), r#""a\"b\\c""#);
    }

    #[test]
    fn terminal_linux_candidates() {
        found(&["gnome-terminal"]);
        let d = tempfile::tempdir().unwrap();
        let cwd = d.path().to_str().unwrap();
        // SAFETY: only this test reads ATC_TOWER_TERMINAL.
        unsafe { std::env::set_var("ATC_TOWER_TERMINAL", "") };
        let r = terminal_linux(cwd, &strs(&["copilot", "--resume=id'; rm -rf /"]));
        assert!(r.ok && r.bin == "gnome-terminal");
        let want = format!("cd {} && {DBUS} 'copilot' '--resume=id'\\''; rm -rf /'", sh_quote(cwd));
        assert_eq!(spawned()[0].1, strs(&["--", "sh", "-c", &want]));
        unsafe { std::env::set_var("ATC_TOWER_TERMINAL", "xterm") };
        found(&["xterm"]);
        assert_eq!(terminal_linux(cwd, &strs(&["x"])).bin, "xterm");
        found(&[]);
        unsafe { std::env::set_var("ATC_TOWER_TERMINAL", "") };
        assert_eq!(terminal_linux(cwd, &strs(&["x"])).error, "no-terminal-found");
    }

    #[test]
    fn windows_rejects_unsafe() {
        found(&["wt"]);
        assert_eq!(terminal_windows(r"C:\x", &strs(&["copilot", "--resume=a&calc"])).error, "invalid-argument");
        let r = terminal_windows(r"C:\x", &strs(&["copilot", "--resume=abc-1"]));
        assert!(r.ok && r.bin == "wt");
    }

    #[test]
    fn focus_linux_with_wmctrl() {
        let pid = std::process::id() as i64;
        install(Fake {
            found: vec!["wmctrl"],
            run: Some(Box::new(move |_, a| Ok(if a[0] == "-lp" { format!("0x01  0 {pid} host title\n") } else { String::new() }))),
            ..Default::default()
        });
        let r = focus_linux(pid);
        assert!(r.ok && r.focused == Some(true) && r.pid == pid, "{r:?}");
        found(&[]);
        let r = focus_linux(pid);
        assert!(r.focused == Some(false) && r.reason == "no-focus-tool");
    }

    #[test]
    fn find_idea_prefers_newest_and_explicit() {
        install(Fake {
            glob: Some(Box::new(|_| vec!["/c/IntelliJ IDEA 2025.2/bin/idea64.exe".into(), "/c/IntelliJ IDEA 2026.1.1/bin/idea64.exe".into()])),
            ..Default::default()
        });
        assert_eq!(find_idea("").as_deref(), Some("/c/IntelliJ IDEA 2026.1.1/bin/idea64.exe"));
        assert!(find_idea("/nonexistent/idea").is_none());
    }
}
