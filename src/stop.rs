//! The daemon's `stop` (decision 0084): before an agent finishes, the users and tests of what it
//! changed that it has not dealt with, once per session and agent. The stop hook asks for it
//! (`hook::stop`); what the agent edited and which commands it ran since come from the hooks'
//! `touch` rows, the users and tests from `impact --changed` (its kept answers, decision 0055).

use crate::git;
use crate::ops::Ops;
use crate::state::State;
use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const METHOD: &str = "stop";
/// The longest note, in bytes.
pub const NOTE_MAX: usize = 600;
/// The most files and tests a note names, before the lists are shortened to fit `NOTE_MAX`.
const FILES_SHOWN: usize = 8;
const TESTS_SHOWN: usize = 5;
/// The most changed symbols a note names.
const SYMBOLS_SHOWN: usize = 2;
/// The most commits looked through for the one before the agent's first edit.
const BASE_DEPTH: usize = 200;
/// A session not seen for this long is dropped the next time a note is given.
const IDLE: Duration = Duration::from_secs(24 * 3600);

/// Per session, the agents the note was given to (never twice to one) and the subagents whose
/// `SubagentHandback` was checked (their `SubagentStop` comes after the report: nothing then).
#[derive(Default)]
pub struct Stops {
    sessions: Mutex<HashMap<String, Agents>>,
}

struct Agents {
    seen: Instant,
    given: HashSet<String>,
    handed: HashSet<String>,
}

impl Stops {
    /// Runs `f` on the session's agents, made now when there are none. Drops sessions idle for
    /// 24 hours.
    fn with<T>(&self, session: &str, f: impl FnOnce(&mut Agents) -> T) -> T {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| now.saturating_duration_since(s.seen) < IDLE);
        let s = sessions
            .entry(session.to_string())
            .or_insert_with(|| Agents {
                seen: now,
                given: HashSet::new(),
                handed: HashSet::new(),
            });
        s.seen = now;
        f(s)
    }

    /// Whether the note was given to `agent`, or its handback was checked and `event` is the
    /// `SubagentStop` after it.
    fn done(&self, session: &str, agent: &str, event: &str) -> bool {
        self.with(session, |s| {
            s.given.contains(agent) || (event == "SubagentStop" && s.handed.contains(agent))
        })
    }

    fn hand_back(&self, session: &str, agent: &str) {
        self.with(session, |s| s.handed.insert(agent.to_string()));
    }

    /// Counts the note to `agent` of `session` unless it was given already; returns whether it
    /// was counted.
    fn take(&self, session: &str, agent: &str) -> bool {
        self.with(session, |s| s.given.insert(agent.to_string()))
    }
}

/// What the agent did in the worktree it edited last, from the `touch` rows.
struct Work {
    root: String,
    /// The paths this agent edited there.
    mine: HashSet<String>,
    /// The paths any agent of the session edited there.
    session: HashSet<String>,
    /// The time of this agent's first edit there.
    first: i64,
    /// The paths the agent's shell commands named there since its last edit, and whether it
    /// ran any shell command since (anywhere).
    ran: Vec<String>,
    ran_any: bool,
}

/// `stop {session, agent, event, wait_ms}`: the note for the agent, or null. `event` is `Stop`,
/// `SubagentStop` or `SubagentHandback` (a subagent's handback, checked before its report goes:
/// its `SubagentStop` after it gets null). Null when the note was given already, the agent
/// edited nothing Beacon recorded, the repo is not served, nothing it changed has users or tests
/// left, or the hook's wait is over.
pub fn handle(ops: &Ops, params: &Value) -> Result<Value> {
    let arrived = Instant::now();
    let wait = params["wait_ms"].as_u64().map(Duration::from_millis);
    let late = || wait.is_some_and(|w| arrived.elapsed() >= w);
    let Some(session) = params["session"].as_str() else {
        bail!("the request has no session");
    };
    let agent = params["agent"].as_str();
    let key = agent.unwrap_or_default();
    let event = params["event"].as_str().unwrap_or("Stop");
    let handback = event == crate::settings::HANDBACK;
    if handback {
        ops.stops.hand_back(session, key);
    }
    if ops.stops.done(session, key, event) {
        return Ok(Value::Null);
    }
    let Some(work) = ops.with_state(|s| work(s, session, agent))? else {
        return Ok(Value::Null);
    };
    let Some(c) = git::discover_fast(Path::new(&work.root))
        .ok()
        .filter(|c| c.root == work.root)
    else {
        return Ok(Value::Null);
    };
    // Committed since the first edit (a builder commits before it finishes): against the commit
    // before it.
    let base = git::base_before(&c, work.first, BASE_DEPTH).ok().flatten();
    let mut ask = json!({"cwd": c.root, "target": crate::impact::CHANGED, "json": true});
    if let Some(b) = base {
        ask["base"] = json!(b);
    }
    // A repo not served answers an error object, with no symbols.
    let answer = ops.answer("impact", ask, &mut None, &mut None, &mut None)?;
    let Some(text) = note(&answer, &work, handback) else {
        return Ok(Value::Null);
    };
    if late() || !ops.stops.take(session, key) {
        return Ok(Value::Null);
    }
    let _ = ops.with_state(|state| {
        crate::hook::record(
            state,
            session,
            &c,
            event,
            "stop",
            None,
            Some(text.len()),
            agent,
        )
    });
    Ok(Value::String(text))
}

/// The worktree the agent edited last and what it and its session did there; `None` when the
/// agent has no recorded edit.
fn work(state: &State, session: &str, agent: Option<&str>) -> Result<Option<Work>> {
    let conn = state.conn();
    let root: Option<String> = conn
        .query_row(
            "SELECT worktree FROM touch WHERE session = ?1 AND agent IS ?2 AND action = 'edit'
             AND path IS NOT NULL ORDER BY id DESC LIMIT 1",
            params![session, agent],
            |r| r.get(0),
        )
        .optional()?;
    let Some(root) = root else {
        return Ok(None);
    };
    let (mut mine, mut first, mut last) = (HashSet::new(), i64::MAX, 0);
    let mut stmt = conn.prepare(
        "SELECT path, MIN(time), MAX(time) FROM touch WHERE session = ?1 AND agent IS ?2
         AND worktree = ?3 AND action = 'edit' AND path IS NOT NULL GROUP BY path",
    )?;
    for row in stmt.query_map(params![session, agent, root], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })? {
        let (path, a, b) = row?;
        mine.insert(path);
        first = first.min(a);
        last = last.max(b);
    }
    let mut stmt = conn.prepare(
        "SELECT DISTINCT path FROM touch WHERE session = ?1 AND worktree = ?2 AND action = 'edit'
         AND path IS NOT NULL",
    )?;
    let session_edits = stmt
        .query_map(params![session, root], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let mut stmt = conn.prepare(
        "SELECT worktree, path FROM touch WHERE session = ?1 AND agent IS ?2 AND action = 'shell'
         AND time >= ?3",
    )?;
    let (mut ran, mut ran_any) = (Vec::new(), false);
    for row in stmt.query_map(params![session, agent, last], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
        ))
    })? {
        let (worktree, path) = row?;
        ran_any = true;
        if let (Some(w), Some(p)) = (worktree, path)
            && w == root
        {
            ran.push(p);
        }
    }
    Ok(Some(Work {
        root,
        mine,
        session: session_edits,
        first,
        ran,
        ran_any,
    }))
}

/// Whether a shell command that named `ran` (a file or a folder) ran the test `test`.
fn covers(ran: &str, test: &str) -> bool {
    test == ran
        || test
            .strip_prefix(ran)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The note for an `impact --changed --json` answer and what the agent did: the symbols it
/// changed in files it edited, their users in files nobody in the session edited, and the tests
/// of the change no command since its last edit named. `None` when there are no such users and
/// either no tests or a command ran since the last edit (it may have run them).
fn note(answer: &Value, work: &Work, handback: bool) -> Option<String> {
    let symbols: Vec<&Value> = answer["symbols"]
        .as_array()?
        .iter()
        .filter(|s| s["path"].as_str().is_some_and(|p| work.mine.contains(p)))
        .collect();
    if symbols.is_empty() {
        return None;
    }
    let all_tests: Vec<&str> = answer["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let tests: Vec<&str> = all_tests
        .iter()
        .copied()
        .filter(|t| !work.ran.iter().any(|r| covers(r, t)))
        .collect();
    // Users not dealt with, by symbol: a test file among them is one of the tests, named with
    // them unless a command ran it.
    let mut by_symbol: Vec<(&Value, Vec<&str>)> = symbols
        .iter()
        .map(|s| {
            let own = s["path"].as_str().unwrap_or_default();
            let mut users: Vec<&str> = Vec::new();
            for u in s["users"].as_array().into_iter().flatten() {
                let Some(p) = u["path"].as_str() else {
                    continue;
                };
                if p != own
                    && !work.session.contains(p)
                    && !all_tests.contains(&p)
                    && !users.contains(&p)
                {
                    users.push(p);
                }
            }
            (*s, users)
        })
        .collect();
    by_symbol.sort_by_key(|(_, users)| std::cmp::Reverse(users.len()));
    let mut users: Vec<&str> = Vec::new();
    for (_, list) in &by_symbol {
        for p in list {
            if !users.contains(p) {
                users.push(p);
            }
        }
    }
    let more_users = by_symbol
        .iter()
        .any(|(s, list)| !list.is_empty() && s["users_truncated"] == true);
    if users.is_empty() && (tests.is_empty() || work.ran_any) {
        return None;
    }
    let named: Vec<String> = by_symbol
        .iter()
        .take(SYMBOLS_SHOWN)
        .map(|(s, _)| {
            let sig = match s["signature_changed"] == true {
                true => ", signature changed",
                false => "",
            };
            format!(
                "`{}` ({}{sig})",
                s["name"].as_str().unwrap_or_default(),
                s["path"].as_str().unwrap_or_default()
            )
        })
        .collect();
    let rest = by_symbol.len().saturating_sub(SYMBOLS_SHOWN);
    let mut changed = format!("you changed {}", named.join(" and "));
    if rest > 0 {
        changed += &format!(" and {rest} more symbol{}", plural(rest));
    }
    let them = if by_symbol.len() == 1 { "it" } else { "them" };
    let why = match work.ran_any {
        true => "Beacon cannot tell which tests you ran",
        false => "Beacon saw no command since your last edit",
    };
    let todo = match (users.is_empty(), tests.is_empty()) {
        (false, false) => "Check those files and run the tests if you have not",
        (false, true) => "Check those files",
        _ => "Run them",
    };
    let then = match handback {
        true => "then hand your report back again",
        false => "then finish",
    };
    let text = |files: usize, shown_tests: usize| {
        let mut s = format!("Beacon, before you finish: {changed}.");
        if !users.is_empty() {
            let n = users.len();
            let count = match more_users {
                true => format!("At least {n} files"),
                false => format!("{n} file{}", plural(n)),
            };
            s += &format!(
                " {count} using {them} {} not edited in this session: {}.",
                if n == 1 && !more_users { "was" } else { "were" },
                list(&users, files)
            );
        }
        if !tests.is_empty() {
            s += &format!(
                " Tests that cover the change: {} ({why}).",
                list(&tests, shown_tests)
            );
        }
        s + &format!(" {todo}, {then}. Beacon says this once.")
    };
    for (files, shown_tests) in [(FILES_SHOWN, TESTS_SHOWN), (5, 3), (3, 2), (2, 1), (1, 1)] {
        let t = text(files, shown_tests);
        if t.len() <= NOTE_MAX {
            return Some(t);
        }
    }
    let mut t = text(1, 1);
    let mut end = NOTE_MAX - "…".len();
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    t.truncate(end);
    Some(t + "…")
}

/// Up to `shown` items joined by `, `, then `… N more`.
fn list(items: &[&str], shown: usize) -> String {
    let mut s = items[..items.len().min(shown)].join(", ");
    if items.len() > shown {
        s += &format!(" … {} more", items.len() - shown);
    }
    s
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(mine: &[&str], session: &[&str], ran: &[&str], ran_any: bool) -> Work {
        Work {
            root: "/r".to_string(),
            mine: mine.iter().map(|s| s.to_string()).collect(),
            session: session.iter().map(|s| s.to_string()).collect(),
            first: 0,
            ran: ran.iter().map(|s| s.to_string()).collect(),
            ran_any,
        }
    }

    fn answer(users: &[&str], tests: &[&str]) -> Value {
        let users: Vec<Value> = users
            .iter()
            .map(|p| json!({"path": p, "name": "f", "lines": [1, 2]}))
            .collect();
        json!({
            "symbols": [
                {"path": "src/cart.ts", "name": "Cart.total", "change": "modified",
                 "signature_changed": true, "users": users, "users_truncated": false},
                {"path": "src/other.ts", "name": "other", "change": "modified",
                 "signature_changed": false, "users": [{"path": "src/x.ts"}],
                 "users_truncated": false},
            ],
            "tests": tests,
        })
    }

    #[test]
    fn names_the_users_and_tests_left() {
        let a = answer(
            &[
                "src/checkout.ts",
                "src/cart.ts",
                "src/report.ts",
                "src/done.ts",
            ],
            &["tests/cart.test.ts"],
        );
        let w = work(
            &["src/cart.ts"],
            &["src/cart.ts", "src/done.ts"],
            &[],
            false,
        );
        assert_eq!(
            note(&a, &w, false).unwrap(),
            "Beacon, before you finish: you changed `Cart.total` (src/cart.ts, signature \
             changed). 2 files using it were not edited in this session: src/checkout.ts, \
             src/report.ts. Tests that cover the change: tests/cart.test.ts (Beacon saw no \
             command since your last edit). Check those files and run the tests if you have \
             not, then finish. Beacon says this once."
        );
    }

    #[test]
    fn nothing_when_users_are_dealt_with_and_a_command_ran() {
        let a = answer(&["src/checkout.ts"], &["tests/cart.test.ts"]);
        let w = work(
            &["src/cart.ts", "src/checkout.ts"],
            &["src/cart.ts", "src/checkout.ts"],
            &[],
            true,
        );
        assert_eq!(note(&a, &w, false), None);
        // No command since the last edit: the tests are named.
        let w = work(
            &["src/cart.ts", "src/checkout.ts"],
            &["src/cart.ts", "src/checkout.ts"],
            &[],
            false,
        );
        assert!(
            note(&a, &w, false)
                .unwrap()
                .contains("Run them, then finish.")
        );
        // A command named the test file, or its folder: it ran.
        let w = work(
            &["src/cart.ts", "src/checkout.ts"],
            &["src/cart.ts", "src/checkout.ts"],
            &["tests"],
            false,
        );
        assert_eq!(note(&a, &w, false), None);
        // Nothing the agent edited changed.
        let w = work(&["src/else.ts"], &["src/else.ts"], &[], false);
        assert_eq!(note(&a, &w, false), None);
    }

    #[test]
    fn a_test_using_the_symbol_is_named_with_the_tests_and_the_note_fits() {
        let a = answer(&["tests/cart.test.ts"], &["tests/cart.test.ts"]);
        let w = work(&["src/cart.ts"], &["src/cart.ts"], &[], true);
        assert_eq!(note(&a, &w, false), None);
        let many: Vec<String> = (0..40)
            .map(|i| format!("src/some/rather/long/folder/name/user{i}.ts"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let text = note(&answer(&many, &many[..10]), &w, false).unwrap();
        assert!(text.len() <= NOTE_MAX, "{}", text.len());
        assert!(text.contains(" more"), "{text}");
        assert!(text.ends_with("Beacon says this once."), "{text}");
    }

    #[test]
    fn covers_a_file_or_its_folder() {
        assert!(covers("tests/a.rs", "tests/a.rs"));
        assert!(covers("tests", "tests/a.rs"));
        assert!(!covers("test", "tests/a.rs"));
    }
}
