//! AiTC Tower: a local dashboard for Copilot, Claude and Codex CLI sessions.
#![allow(clippy::type_complexity)]

mod api;
mod cli;
mod config;
mod gitx;
mod jsonstore;
mod launch;
mod pathmatch;
mod paths;
mod provider;
mod store;
mod util;
mod watch;

use std::sync::Arc;

const DEFAULT_PORT: u16 = 3901;
const VERSION: &str = match option_env!("AITC_TOWER_VERSION") {
    Some(v) => v,
    None => "dev",
};
const COMMIT: &str = match option_env!("AITC_TOWER_COMMIT") {
    Some(v) => v,
    None => "unknown",
};
const BRANCH: &str = match option_env!("AITC_TOWER_BRANCH") {
    Some(v) => v,
    None => "unknown",
};

fn usage() -> String {
    format!(
        "Usage: aitc-tower [options]

Local dashboard for GitHub Copilot, Claude and Codex CLI sessions.

Options:
  --port N        port to listen on (default {DEFAULT_PORT}, or $PORT)
  --no-open       do not open the browser (or set $AITC_TOWER_NO_OPEN)
  -v, --version   print the version and exit
  -h, --help      show this help
"
    )
}

fn fatal(msg: &str) -> ! {
    eprintln!("aitc-tower: {msg}");
    std::process::exit(1);
}

struct Args {
    port: u16,
    no_open: bool,
}

/// Parses flags like Go's flag package: -x and --x, values as "--port N" or "--port=N".
fn parse_args() -> Args {
    let parse_port = |v: &str| v.parse::<u16>().ok().filter(|p| *p > 0).unwrap_or_else(|| fatal(&format!("invalid port {v:?}")));
    let mut a = Args {
        port: std::env::var("PORT").ok().filter(|p| !p.is_empty()).map(|p| parse_port(&p)).unwrap_or(DEFAULT_PORT),
        no_open: std::env::var_os("AITC_TOWER_NO_OPEN").is_some_and(|v| !v.is_empty()),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let flag = arg.trim_start_matches('-');
        let (name, value) = flag.split_once('=').map(|(n, v)| (n, Some(v.to_string()))).unwrap_or((flag, None));
        match name {
            "port" => a.port = parse_port(&value.or_else(|| it.next()).unwrap_or_else(|| fatal("flag needs an argument: -port"))),
            "no-open" => a.no_open = value.is_none_or(|v| v != "false"),
            "v" | "version" => {
                println!("aitc-tower {VERSION}");
                std::process::exit(0);
            }
            "h" | "help" => {
                eprint!("{}", usage());
                std::process::exit(0);
            }
            _ => {
                eprintln!("flag provided but not defined: {arg}");
                eprint!("{}", usage());
                std::process::exit(2);
            }
        }
    }
    a
}

#[tokio::main]
async fn main() {
    let args = parse_args();
    launch::wait_for_restart();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port))
        .await
        .unwrap_or_else(|e| fatal(&format!("cannot listen on port {}: {e}", args.port)));

    match paths::migrate_legacy_app_dir() {
        Ok(true) => eprintln!("copied the state of ~/.atc-tower into ~/.aitc-tower"),
        Ok(false) => {}
        Err(e) => eprintln!("warning: cannot copy ~/.atc-tower into ~/.aitc-tower: {e}"),
    }
    let rw = jsonstore::Stores::open().unwrap_or_else(|e| fatal(&format!("cannot open ~/.aitc-tower: {e}")));
    let st = Arc::new(store::Store::new());
    st.self_check();
    let cfg = config::Config::load();

    let mut reg = provider::Registry::default();
    let mut session_dirs = vec![];
    if cfg.is_provider_enabled("copilot") {
        reg.register(Arc::new(provider::CopilotProvider::new(st.clone())));
    }
    if cfg.is_provider_enabled("claude") {
        let p = provider::ClaudeProvider::new();
        session_dirs.push(p.watch_dir());
        reg.register(Arc::new(p));
    }
    if cfg.is_provider_enabled("codex") {
        let p = provider::CodexProvider::new();
        session_dirs.push(p.watch_dir());
        reg.register(Arc::new(p));
    }
    if reg.set_default(cfg.default_provider()).is_err() {
        eprintln!("warning: default provider {:?} is not enabled", cfg.default_provider());
    }
    for p in reg.all() {
        let status = if p.is_available() { "available" } else { "unavailable (CLI not on PATH)" };
        eprintln!("provider: {} ({status})", p.name());
    }

    let probe_store = st.clone();
    let hub = watch::Hub::new(watch::Config::new(
        st.state_dir.clone(),
        st.session_store_db.clone(),
        session_dirs,
        Arc::new(move |pid| (probe_store.alive)(pid)),
    ));
    let hub = match hub.start() {
        Ok(()) => Some(hub),
        Err(e) => {
            eprintln!("warning: live updates disabled: {e}");
            None
        }
    };

    let shutdown = Arc::new(tokio::sync::Notify::new());
    let server = Arc::new(api::Server::new(
        args.port,
        st,
        rw,
        hub.clone(),
        reg,
        [VERSION.into(), COMMIT.into(), BRANCH.into()],
        shutdown.clone(),
    ));
    let warm = server.clone();
    tokio::task::spawn_blocking(move || warm.warm_prompts());

    let url = format!("http://127.0.0.1:{}", args.port);
    println!("AiTC Tower {VERSION} listening on {url}");
    if !args.no_open
        && let Err(e) = launch::open_browser(&url) {
            eprintln!("could not open browser: {e}");
        }

    let stop = async move {
        #[cfg(unix)]
        let term = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(_) => std::future::pending().await,
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term => {}
            _ = shutdown.notified() => {}
        }
        if let Some(h) = &hub {
            h.close();
        }
        // Running send streams get 5 seconds, as the Go server's Shutdown did.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(5));
            std::process::exit(0);
        });
    };
    if let Err(e) = axum::serve(listener, server.router()).with_graceful_shutdown(stop).await {
        fatal(&format!("server: {e}"));
    }
}
