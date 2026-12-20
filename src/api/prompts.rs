//! The user's past prompts across all sessions and providers (Ctrl+Shift+R).

use super::{Req, Server, err, internal, ok, tri};
use crate::store::Prompt;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use std::collections::HashSet;

impl Server {
    /// Fills the prompt cache so the first Ctrl+Shift+R does not wait for
    /// every session file to be read.
    pub fn warm_prompts(&self) {
        self.other_prompts();
    }

    /// The user prompts of non-Copilot sessions, cached per session id and
    /// reread when the session's updated_at changes.
    fn other_prompts(&self) -> Vec<Prompt> {
        let mut cache = self.prompt_cache.lock().unwrap();
        let mut out = vec![];
        for p in self.others() {
            let list = match p.list_sessions("", 0, 0) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("warning: provider {} list failed: {e}", p.name());
                    continue;
                }
            };
            for ss in list {
                if cache.get(&ss.id).is_none_or(|(updated, _)| *updated != ss.updated_at) {
                    let Ok(turns) = p.get_turns(&ss.id, 0, 0) else { continue };
                    let prompts = turns
                        .into_iter()
                        .filter(|t| t.role == "user" && !t.content.is_empty())
                        .map(|t| Prompt { text: t.content, time: t.timestamp })
                        .collect();
                    cache.insert(ss.id.clone(), (ss.updated_at.clone(), prompts));
                }
                out.extend(cache[&ss.id].1.iter().cloned());
            }
        }
        out
    }
}

pub fn prompts(s: &Server, r: &Req) -> Response {
    let q = r.query("q");
    if q.len() > 500 {
        return err(StatusCode::BAD_REQUEST, &crate::store::Error::QueryTooLong.to_string());
    }
    let mut all = tri!(s.st.prompts().map_err(|e| internal("prompts", e)));
    all.extend(s.other_prompts());
    let limit = r.int("limit", 200).clamp(1, 500) as usize;
    ok(&json!({"prompts": newest_matching(all, q, limit)}))
}

/// Up to limit distinct texts containing q (case-insensitive), newest first.
fn newest_matching(mut all: Vec<Prompt>, q: &str, limit: usize) -> Vec<String> {
    let at = |p: &Prompt| chrono::DateTime::parse_from_rfc3339(&p.time).ok();
    all.sort_by_key(|p| std::cmp::Reverse(at(p)));
    let q = q.trim().to_lowercase();
    let mut seen = HashSet::new();
    all.into_iter()
        .filter(|p| p.text.to_lowercase().contains(&q))
        .filter(|p| seen.insert(p.text.clone()))
        .take(limit)
        .map(|p| p.text)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_distinct_matching() {
        let p = |t: &str, at: &str| Prompt { text: t.into(), time: at.into() };
        let all = vec![
            p("Fix the build", "2026-12-19T10:00:00Z"),
            p("fix tests", "2026-12-19T12:00:00Z"),
            p("Fix the build", "2026-12-19T13:00:00Z"),
            p("deploy", "2026-12-19T14:00:00Z"),
            p("fix old", "ts"),
        ];
        assert_eq!(newest_matching(all.clone(), " FIX ", 10), vec!["Fix the build", "fix tests", "fix old"]);
        assert_eq!(newest_matching(all, "", 2), vec!["deploy", "Fix the build"]);
    }
}
