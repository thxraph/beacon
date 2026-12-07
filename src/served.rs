//! Session dedup: what each agent of each session was served by `read`, kept in the daemon's
//! memory, so a repeated `read` of unchanged lines is answered with one line instead of the
//! source; and the answers `occurrences` gave, so the same answer to the same call is one line
//! too (decision 0079). Subagents share their session's id, so the agent comes from the pre-tool hook's
//! record of the call (decision 0044); a call not paired with one by its tool-use id is never
//! deduplicated (decision 0020).

use crate::client::Client;
use crate::git::{Checkout, Hash};
use crate::pointer;
use crate::profile::Repo;
use crate::read::{self, Request};
use crate::store::Store;
use anyhow::Result;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash as _, Hasher};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A session's agent not seen for this long is dropped the next time any is recorded.
const IDLE: Duration = Duration::from_secs(24 * 3600);

/// The session id of the command line, which is never deduplicated.
pub const CLI: &str = "cli";

/// The answer to an `occurrences` call this agent was already given the same answer to.
pub const SAME_ANSWER: &str =
    "same answer as before to this call, unchanged; pass again=true to get it anyway";

/// Most `occurrences` answers remembered per agent; past it the agent's are forgotten.
const ANSWERS: usize = 1_000;

/// Who was sent what: a session id and its agent's id, empty for the main agent.
type Key = (String, String);

#[derive(Default)]
pub struct Served {
    sessions: Mutex<HashMap<Key, Session>>,
    /// How many times `forget` and `forget_worktree` ran, bumped under the `sessions` lock.
    forgets: AtomicU64,
}

/// What one `read` recorded, for [`Served::undo`]: the forget count when it began and, per blob
/// it recorded into, the ranges the agent had of that blob before.
pub struct Undo {
    forgets: u64,
    blobs: Vec<(Hash, Option<Ranges>)>,
}

/// One blob's line ranges sent, sorted, merged and inclusive.
type Ranges = Vec<(usize, usize)>;

pub struct Session {
    seen: Instant,
    /// The worktree it last read from; a clear there forgets it.
    root: String,
    /// Per blob: the line ranges sent, sorted, merged and inclusive.
    blobs: HashMap<Hash, Vec<(usize, usize)>>,
    /// A digest of each `occurrences` call and the answer it was given.
    answers: HashSet<u64>,
}

impl Served {
    /// Whether `key` was already sent every line of `start..=end` of `blob`.
    fn is_repeat(&self, key: &Key, blob: &Hash, start: usize, end: usize, now: Instant) -> bool {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = sessions.get_mut(key) else {
            return false;
        };
        s.seen = now;
        s.blobs
            .get(blob)
            .is_some_and(|ranges| ranges.iter().any(|&(a, b)| a <= start && end <= b))
    }

    /// Remembers that `key` was sent `start..=end` of `blob`, and drops agents idle for 24
    /// hours.
    fn record(&self, key: &Key, blob: &Hash, start: usize, end: usize, now: Instant) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| now.saturating_duration_since(s.seen) < IDLE);
        let s = sessions.entry(key.clone()).or_insert_with(|| Session {
            seen: now,
            root: String::new(),
            blobs: HashMap::new(),
            answers: HashSet::new(),
        });
        s.seen = now;
        let ranges = s.blobs.entry(*blob).or_default();
        ranges.push((start, end));
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for &(a, b) in ranges.iter() {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        *ranges = merged;
    }

    /// An empty [`Undo`] for a `read` about to run.
    pub fn begin(&self) -> Undo {
        Undo {
            forgets: self.forgets.load(Ordering::SeqCst),
            blobs: Vec::new(),
        }
    }

    /// Notes in `undo` the ranges `key` has of `blob` now, unless it holds them already.
    fn keep(&self, undo: &mut Undo, key: &Key, blob: &Hash) {
        if undo.blobs.iter().any(|(h, _)| h == blob) {
            return;
        }
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let before = sessions.get(key).and_then(|s| s.blobs.get(blob).cloned());
        undo.blobs.push((*blob, before));
    }

    /// Takes back what the `read` of `undo` recorded for `session`'s `agent`, keeping what
    /// earlier calls recorded. When a forget ran since [`Served::begin`], the agent is dropped
    /// instead: the forget came from a clear or compaction that took the text away (decision
    /// 0020). Without an agent nothing was recorded.
    pub fn undo(&self, session: &str, agent: Option<&str>, undo: Undo) {
        let Some(key) = agent.map(|a| (session.to_string(), a.to_string())) else {
            return;
        };
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if self.forgets.load(Ordering::SeqCst) != undo.forgets {
            sessions.remove(&key);
            return;
        }
        let Some(s) = sessions.get_mut(&key) else {
            return;
        };
        for (blob, before) in undo.blobs {
            match before {
                Some(ranges) => s.blobs.insert(blob, ranges),
                None => s.blobs.remove(&blob),
            };
        }
    }

    /// Drops everything remembered for `session`, for each of its agents.
    pub fn forget(&self, session: &str) -> String {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|(s, _), _| s != session);
        self.forgets.fetch_add(1, Ordering::SeqCst);
        format!("forgot session {session}")
    }

    /// Drops every session's agent that last read from the worktree `root`. After `/clear` the hook
    /// has a new session id while the MCP process keeps the one it was started with, so the
    /// cleared session can only be found by where it reads.
    pub fn forget_worktree(&self, root: &str) -> String {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let before = sessions.len();
        sessions.retain(|_, s| s.root != root);
        self.forgets.fetch_add(1, Ordering::SeqCst);
        format!("forgot {} sessions of {root}", before - sessions.len())
    }

    /// Whether `session`'s `agent` was already given `answer` for the `occurrences` call `call`
    /// in the worktree `root`; remembers it when not. `again`, the `cli` session and a call
    /// with no agent (not paired with the pre-tool hook's record) are never a repeat, and the
    /// last two remember nothing (decision 0020).
    pub fn repeat(
        &self,
        session: &str,
        agent: Option<&str>,
        again: bool,
        root: &str,
        call: &serde_json::Value,
        answer: &str,
    ) -> bool {
        let Some(agent) = agent.filter(|_| session != CLI) else {
            return false;
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (root, call.to_string(), answer).hash(&mut h);
        let digest = h.finish();
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| now.saturating_duration_since(s.seen) < IDLE);
        let s = sessions
            .entry((session.to_string(), agent.to_string()))
            .or_insert_with(|| Session {
                seen: now,
                root: String::new(),
                blobs: HashMap::new(),
                answers: HashSet::new(),
            });
        s.seen = now;
        s.root = root.to_string();
        if !again && s.answers.contains(&digest) {
            return true;
        }
        if s.answers.len() >= ANSWERS {
            s.answers.clear();
        }
        s.answers.insert(digest);
        false
    }

    /// The daemon's `read`: per target the source, or one line when `session`'s `agent` (empty
    /// for the main agent) was already sent all of it from the same blob; with the bytes of the
    /// whole files the targets resolved to. `again`, the `cli` session and a call with no agent
    /// (not paired with the pre-tool hook's record by its tool-use id) always get the source,
    /// and the last two record nothing. The paths of targets the view does not hold are added
    /// to `missed` (`read::read_many`); what it records is noted in `undo`.
    #[allow(clippy::too_many_arguments)]
    pub fn read(
        &self,
        session: &str,
        agent: Option<&str>,
        again: bool,
        store: &Store,
        checkout: &Checkout,
        repo: &Repo,
        req: &Request,
        missed: &mut Vec<String>,
        undo: &mut Undo,
    ) -> Result<(String, usize)> {
        let key = agent
            .filter(|_| session != CLI)
            .map(|a| (session.to_string(), a.to_string()));
        read::read_many(store, checkout, repo, req, missed, |r| {
            let hash = &r.file.hash;
            let Some(key) = &key else {
                return r.render().0;
            };
            if !again && self.is_repeat(key, hash, r.start, r.end, Instant::now()) {
                return format!(
                    "{}  already served to this session, unchanged; pass again=true to get it anyway",
                    pointer::format(&r.file.path, r.start, r.end, "", hash)
                );
            }
            let (text, last) = r.render();
            self.keep(undo, key, hash);
            self.record(key, hash, r.start, last, Instant::now());
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = sessions.get_mut(key) {
                s.root.clone_from(&checkout.root);
            }
            text
        })
    }
}

/// Asks the home's daemon, if one is running, to forget each of `sessions` (at least one), and
/// with `worktree` every session reading from it; never starts one and ignores every failure.
/// Gives up after half a second: a hook runs synchronously and must not wait on a busy or
/// stopping daemon (the request is left to a thread that ends with the process).
pub fn forget_in_daemon(home: &Path, sessions: &[String], worktree: Option<&str>) {
    let Some((session, also)) = sessions.split_first() else {
        return;
    };
    let home = home.to_path_buf();
    let params = json!({ "session": session, "also": also, "worktree": worktree });
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(Some(mut c)) = Client::connect_existing(&home) {
            let _ = c.call("forget", params);
        }
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(Duration::from_millis(500));
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Hash = [1; 20];
    const B: Hash = [2; 20];

    /// The main agent of `session`.
    fn k(session: &str) -> Key {
        (session.to_string(), String::new())
    }

    #[test]
    fn a_contained_range_is_a_repeat_and_a_partly_overlapping_one_is_not() {
        let s = Served::default();
        let now = Instant::now();
        assert!(!s.is_repeat(&k("s"), &A, 1, 5, now));
        s.record(&k("s"), &A, 10, 20, now);
        assert!(s.is_repeat(&k("s"), &A, 10, 20, now));
        assert!(s.is_repeat(&k("s"), &A, 12, 15, now));
        assert!(!s.is_repeat(&k("s"), &A, 5, 12, now));
        assert!(!s.is_repeat(&k("s"), &A, 18, 25, now));
        assert!(!s.is_repeat(&k("s"), &B, 12, 15, now));
        assert!(!s.is_repeat(&k("t"), &A, 12, 15, now));
    }

    #[test]
    fn adjacent_and_overlapping_ranges_merge() {
        let s = Served::default();
        let now = Instant::now();
        s.record(&k("s"), &A, 1, 10, now);
        s.record(&k("s"), &A, 11, 20, now);
        s.record(&k("s"), &A, 30, 40, now);
        assert!(s.is_repeat(&k("s"), &A, 5, 15, now));
        assert!(!s.is_repeat(&k("s"), &A, 15, 30, now));
        s.record(&k("s"), &A, 18, 32, now);
        assert!(s.is_repeat(&k("s"), &A, 1, 40, now));
        let sessions = s.sessions.lock().unwrap();
        assert_eq!(sessions[&k("s")].blobs[&A], vec![(1, 40)]);
    }

    #[test]
    fn forget_drops_the_session_only() {
        let s = Served::default();
        let now = Instant::now();
        let agent = ("s".to_string(), "a1".to_string());
        s.record(&k("s"), &A, 1, 10, now);
        s.record(&agent, &A, 1, 10, now);
        s.record(&k("t"), &A, 1, 10, now);
        assert_eq!(s.forget("s"), "forgot session s");
        assert!(!s.is_repeat(&k("s"), &A, 1, 10, now));
        assert!(!s.is_repeat(&agent, &A, 1, 10, now));
        assert!(s.is_repeat(&k("t"), &A, 1, 10, now));
    }

    #[test]
    fn each_agent_of_a_session_has_its_own_ranges() {
        let s = Served::default();
        let now = Instant::now();
        s.record(&k("s"), &A, 1, 10, now);
        assert!(!s.is_repeat(&("s".into(), "a1".into()), &A, 1, 10, now));
        s.record(&("s".into(), "a1".into()), &A, 20, 30, now);
        assert!(!s.is_repeat(&k("s"), &A, 20, 30, now));
    }

    #[test]
    fn undo_takes_back_one_read_and_keeps_what_earlier_calls_recorded() {
        let s = Served::default();
        let now = Instant::now();
        s.record(&k("s"), &A, 1, 10, now);
        let mut u = s.begin();
        for (blob, start, end) in [(A, 20, 30), (B, 1, 5), (A, 40, 50)] {
            s.keep(&mut u, &k("s"), &blob);
            s.record(&k("s"), &blob, start, end, now);
        }
        s.undo("s", Some(""), u);
        assert!(s.is_repeat(&k("s"), &A, 1, 10, now));
        assert!(!s.is_repeat(&k("s"), &A, 20, 30, now));
        assert!(!s.is_repeat(&k("s"), &A, 40, 50, now));
        assert!(!s.is_repeat(&k("s"), &B, 1, 5, now));
    }

    #[test]
    fn a_forget_during_a_read_is_not_undone() {
        // Second look X1: a clear landing while a read records, before its undo, stays a clear;
        // the undo does not bring back what the session had before it.
        for by_worktree in [false, true] {
            let s = Served::default();
            let now = Instant::now();
            s.record(&k("s"), &A, 1, 10, now);
            let mut u = s.begin();
            s.keep(&mut u, &k("s"), &A);
            s.record(&k("s"), &A, 20, 30, now);
            if by_worktree {
                s.forget_worktree("");
            } else {
                s.forget("s");
            }
            s.keep(&mut u, &k("s"), &B);
            s.record(&k("s"), &B, 1, 5, now);
            s.undo("s", Some(""), u);
            assert!(!s.is_repeat(&k("s"), &A, 1, 10, now), "{by_worktree}");
            assert!(!s.is_repeat(&k("s"), &B, 1, 5, now), "{by_worktree}");
        }
    }

    #[test]
    fn the_same_occurrences_answer_is_a_repeat_for_the_same_agent_only() {
        let s = Served::default();
        let call = serde_json::json!({"text": "needle"});
        let ask = |session: &str, agent: Option<&str>, again: bool, answer: &str| {
            s.repeat(session, agent, again, "/r", &call, answer)
        };
        assert!(!ask("s", Some(""), false, "a (1)"));
        assert!(ask("s", Some(""), false, "a (1)"));
        assert!(!ask("s", Some(""), true, "a (1)"), "again");
        assert!(!ask("s", Some(""), false, "a (2)"), "another answer");
        assert!(!ask("s", Some("sub"), false, "a (1)"), "another agent");
        assert!(
            !ask("s", None, false, "b") && !ask("s", None, false, "b"),
            "no agent"
        );
        assert!(!ask(CLI, Some(""), false, "c") && !ask(CLI, Some(""), false, "c"));
        let other = serde_json::json!({"text": "needle", "mode": "files"});
        assert!(!s.repeat("s", Some(""), false, "/r", &other, "a (1)"));
        s.forget("s");
        assert!(!ask("s", Some(""), false, "a (1)"), "forgotten");
        s.forget_worktree("/r");
        assert!(!ask("s", Some(""), false, "a (1)"), "forgotten by worktree");
    }

    #[test]
    fn a_session_idle_for_24_hours_is_dropped_when_another_is_recorded() {
        let s = Served::default();
        let t0 = Instant::now();
        s.record(&k("old"), &A, 1, 10, t0);
        s.record(&k("busy"), &A, 1, 10, t0);
        let later = t0 + IDLE - Duration::from_secs(1);
        assert!(s.is_repeat(&k("busy"), &A, 1, 10, later));
        s.record(&k("other"), &B, 1, 1, t0 + IDLE);
        assert!(!s.is_repeat(&k("old"), &A, 1, 10, t0 + IDLE));
        assert!(s.is_repeat(&k("busy"), &A, 1, 10, t0 + IDLE));
    }
}
