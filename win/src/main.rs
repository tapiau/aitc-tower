//! aitc-tower-win opens the AiTC Tower UI in a WebView2 window and runs the
//! server inside WSL. The linux server is embedded at build time
//! (bin/build-windows.sh sets AITC_TOWER_SERVER_BIN).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("aitc-tower-win runs on Windows only; build it with bin/build-windows.sh");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    win::main()
}

#[cfg(windows)]
mod win {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static SERVER_BIN: &[u8] = include_bytes!(env!("AITC_TOWER_SERVER_BIN"));
    const INSTALLED_BIN: &str = "$HOME/.aitc-tower/bin/aitc-tower";
    const BIN_DIR: &str = r#""$HOME/.aitc-tower/bin""#;
    const PID_FILE: &str = r#""$HOME/.aitc-tower/server.pid""#;
    const LOG_FILE: &str = r#""$HOME/.aitc-tower/server.log""#;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    static LOG: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

    /// Writes to %TEMP%\aitc-tower-win.log: a GUI app has no console.
    fn log(msg: &str) {
        if let Some(f) = LOG.get() {
            let _ = writeln!(f.lock().unwrap(), "{msg}");
        }
    }

    fn fail(msg: &str) -> ! {
        log(&format!("FATAL: {msg}"));
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(msg), wide("aitc-tower"));
        // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
        std::process::exit(1);
    }

    struct Args {
        port: u16,
        distro: String,
        bin: String,
        keep_server: bool,
    }

    const USAGE: &str = "Usage: aitc-tower-win [--port N] [--distro NAME] [--bin PATH] [--keep-server]

  --port N         server port (default 3901)
  --distro NAME    WSL distribution (default: the default one)
  --bin PATH       server binary inside WSL (default: the embedded one, installed automatically)
  --keep-server    leave a server started by this launcher running on exit";

    /// Accepts -flag and --flag, with the value as the next argument or after "=".
    fn parse_args() -> Args {
        let mut a = Args { port: 3901, distro: String::new(), bin: String::new(), keep_server: false };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            let flag = arg.trim_start_matches('-');
            let (name, inline) = match flag.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (flag, None),
            };
            let mut value = || inline.clone().or_else(|| it.next()).unwrap_or_else(|| fail(&format!("flag needs an argument: {arg}\n\n{USAGE}")));
            match name {
                "port" => a.port = value().parse().unwrap_or_else(|_| fail(&format!("invalid port\n\n{USAGE}"))),
                "distro" => a.distro = value(),
                "bin" => a.bin = value(),
                "keep-server" => a.keep_server = inline.as_deref() != Some("false"),
                "h" | "help" => fail(USAGE),
                _ => fail(&format!("unknown flag {arg}\n\n{USAGE}")),
            }
        }
        a
    }

    /// Whether the server answers GET /api/projects with 200.
    fn alive(port: u16) -> bool {
        let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1)) else { return false };
        let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
        let req = format!("GET /api/projects HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        let mut head = [0u8; 12];
        s.write_all(req.as_bytes()).is_ok() && s.read_exact(&mut head).is_ok() && head.ends_with(b" 200")
    }

    fn wait_alive(port: u16, d: Duration) -> bool {
        let end = Instant::now() + d;
        while Instant::now() < end {
            if alive(port) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        false
    }

    fn wsl(distro: &str, script: &str) -> Command {
        let mut c = Command::new("wsl.exe");
        if !distro.is_empty() {
            c.args(["-d", distro]);
        }
        c.args(["-e", "bash", "-lc", script]).creation_flags(CREATE_NO_WINDOW);
        c
    }

    /// Single-quotes a value for bash but keeps a leading $HOME expandable.
    fn quote(v: &str) -> String {
        match v.strip_prefix("$HOME/") {
            Some(rest) => format!(r#""$HOME"/'{}'"#, rest.replace('\'', r"'\''")),
            None => format!("'{}'", v.replace('\'', r"'\''")),
        }
    }

    /// Copies the embedded binary into WSL unless the same build is already there.
    fn install_server(distro: &str) -> Result<(), String> {
        let hash: String = Sha256::digest(SERVER_BIN).iter().map(|b| format!("{b:02x}")).collect();
        log(&format!("server binary hash: {hash}"));
        let out = wsl(distro, &format!("cat {BIN_DIR}/aitc-tower.sha256 2>/dev/null")).output().map_err(|e| e.to_string())?;
        if String::from_utf8_lossy(&out.stdout).trim() == hash {
            log("binary already installed");
            return Ok(());
        }
        let script = format!(
            "mkdir -p {d} && cat > {d}/aitc-tower.new && chmod +x {d}/aitc-tower.new && mv -f {d}/aitc-tower.new {d}/aitc-tower && echo {hash} > {d}/aitc-tower.sha256",
            d = BIN_DIR
        );
        let mut child = wsl(distro, &script).stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        child.stdin.take().expect("piped").write_all(SERVER_BIN).map_err(|e| e.to_string())?;
        match child.wait() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("install script failed: {s}")),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Starts the server detached in WSL and records its pid for stop_server.
    /// setsid -f forks and returns at once; a trailing "&" races with wsl.exe
    /// tearing the session down.
    fn start_server(distro: &str, bin: &str, port: u16) -> Result<(), String> {
        let script = format!(
            r#"mkdir -p "$HOME/.aitc-tower" && setsid -f bash -c 'echo $$ > {PID_FILE}; exec "$@"' _ {} --no-open --port {port} >{LOG_FILE} 2>&1 </dev/null"#,
            quote(bin)
        );
        log(&format!("start script: {script}"));
        match wsl(distro, &script).status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("start script failed: {s}")),
            Err(e) => Err(e.to_string()),
        }
    }

    fn stop_server(distro: &str) {
        let _ = wsl(distro, &format!(r#"kill "$(cat {PID_FILE})" 2>/dev/null; rm -f {PID_FILE}"#)).status();
    }

    pub fn main() {
        if let Ok(f) = std::fs::File::create(std::env::temp_dir().join("aitc-tower-win.log")) {
            let _ = LOG.set(Mutex::new(f));
        }
        log("===== STARTED =====");
        let mut a = parse_args();
        let url = format!("http://127.0.0.1:{}", a.port);
        let mut started = false;
        if alive(a.port) {
            log("server already running");
        } else {
            if a.bin.is_empty() {
                install_server(&a.distro).unwrap_or_else(|e| fail(&format!("cannot install the server in WSL: {e}")));
                a.bin = INSTALLED_BIN.into();
            }
            start_server(&a.distro, &a.bin, a.port).unwrap_or_else(|e| fail(&format!("cannot start the server in WSL: {e}")));
            started = true;
            if !wait_alive(a.port, Duration::from_secs(30)) {
                stop_server(&a.distro);
                fail("the server did not become ready in WSL (see ~/.aitc-tower/server.log)");
            }
            log("server is ready");
        }
        run_window(&url);
        log("window closed");
        if started && !a.keep_server {
            stop_server(&a.distro);
        }
    }

    /// Shows url until the window is closed.
    fn run_window(url: &str) {
        use tao::event::{Event, WindowEvent};
        use tao::event_loop::{ControlFlow, EventLoopBuilder};
        use tao::platform::run_return::EventLoopExtRunReturn;
        use tao::platform::windows::IconExtWindows;

        let mut event_loop = EventLoopBuilder::new().build();
        let window = tao::window::WindowBuilder::new()
            .with_title("aitc-tower")
            .with_inner_size(tao::dpi::LogicalSize::new(1400.0, 900.0))
            .with_window_icon(tao::window::Icon::from_resource(1, None).ok())
            .build(&event_loop)
            .unwrap_or_else(|e| fail(&format!("cannot open a window: {e}")));
        if let Some(m) = window.current_monitor() {
            let (ms, ws) = (m.size(), window.outer_size());
            let x = m.position().x + (ms.width as i32 - ws.width as i32) / 2;
            let y = m.position().y + (ms.height as i32 - ws.height as i32) / 2;
            window.set_outer_position(tao::dpi::PhysicalPosition::new(x.max(0), y.max(0)));
        }
        // WebView2 keeps its profile next to the exe by default, which may not be writable.
        let data = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("aitc-tower-win"));
        let mut ctx = wry::WebContext::new(data);
        let _webview = wry::WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(url)
            .with_focused(true)
            .build(&window)
            .unwrap_or_else(|e| fail(&format!("WebView2 runtime is not available: {e}")));
        event_loop.run_return(|event, _, flow| {
            *flow = ControlFlow::Wait;
            if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
                *flow = ControlFlow::Exit;
            }
        });
    }
}
