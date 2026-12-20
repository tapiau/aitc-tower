//! Small helpers shared by several modules.

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Parses the CLIs' timestamp formats; unparseable input yields None (the zero time).
pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    for layout in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(s, layout) {
            return Some(t.and_utc());
        }
    }
    None
}

/// RFC 3339 in UTC with whole seconds, like Go's time.RFC3339.
pub fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// RFC 3339 in UTC with nanoseconds when present, like Go's time.RFC3339Nano.
/// Go's RFC3339Nano: fractional seconds without trailing zeros.
pub fn rfc3339_nano(t: DateTime<Utc>) -> String {
    let s = t.to_rfc3339_opts(SecondsFormat::Nanos, true);
    let (head, _) = s.split_once('Z').unwrap_or((&s, ""));
    format!("{}Z", head.trim_end_matches('0').trim_end_matches('.'))
}

pub fn now_rfc3339() -> String {
    rfc3339(Utc::now())
}

/// Maps items with up to `workers` threads, keeping the order.
pub fn parallel_map<T: Sync, R: Send>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() <= 1 {
        return items.iter().map(&f).collect();
    }
    let next = AtomicUsize::new(0);
    let mut out: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    let results = std::sync::Mutex::new(&mut out);
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let r = f(&items[i]);
                    results.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    out.into_iter().map(|r| r.expect("every item mapped")).collect()
}

pub fn cpus() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

/// Output of a finished command.
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

/// Runs cmd with null stdin, killing it after timeout (reported as a failure).
pub fn run_timeout(mut cmd: Command, timeout: Duration) -> std::io::Result<Output> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut out_pipe = child.stdout.take().expect("piped");
    let mut err_pipe = child.stderr.take().expect("piped");
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out_pipe.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err_pipe.read_to_end(&mut b);
        b
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break Some(st);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let stdout = String::from_utf8_lossy(&out_t.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_t.join().unwrap_or_default()).into_owned();
    Ok(Output { stdout, stderr, success: status.is_some_and(|s| s.success()) })
}

/// Reports whether process pid exists (EPERM counts as alive).
#[cfg(unix)]
pub fn process_alive(pid: i64) -> bool {
    if pid <= 0 || pid > i32::MAX as i64 {
        return false;
    }
    // SAFETY: kill with signal 0 only checks for the process.
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
pub fn process_alive(pid: i64) -> bool {
    pid > 0
}

/// Truncates s to at most n characters.
pub fn trunc_chars(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// Escapes text for HTML like Go's html.EscapeString.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&#34;"),
            c => out.push(c),
        }
    }
    out
}

pub fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut b = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_nano_trims_like_go() {
        let t = |ns| DateTime::from_timestamp(1_797_692_400, ns).unwrap();
        assert_eq!(rfc3339_nano(t(0)), "2026-12-19T15:00:00Z");
        assert_eq!(rfc3339_nano(t(12_720_300)), "2026-12-19T15:00:00.0127203Z");
    }

    #[test]
    fn times() {
        assert!(parse_time("2026-12-19T13:44:42.191Z").is_some());
        assert!(parse_time("2020-01-02 00:00:00").is_some());
        assert!(parse_time("2020-01-02T00:00:00").is_some());
        assert!(parse_time("ts").is_none());
        let t = parse_time("2026-12-19T13:44:42.191+01:00").unwrap();
        assert_eq!(rfc3339(t), "2026-12-19T12:44:42Z");
    }

    #[test]
    fn parallel_keeps_order() {
        let v: Vec<usize> = (0..100).collect();
        assert_eq!(parallel_map(&v, 8, |x| x * 2), v.iter().map(|x| x * 2).collect::<Vec<_>>());
    }

    #[test]
    fn trunc() {
        assert_eq!(trunc_chars("zażółć", 3), "zaż");
        assert_eq!(trunc_chars("ab", 3), "ab");
    }
}
