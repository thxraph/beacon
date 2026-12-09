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
    /// Per agent, what an answer of nothing to say was worked out at: the newest id of its
    /// `edit`, `shell` and `test` rows and `HEAD` (audit 53 M3).
    quiet: HashMap<String, Quiet>,
}

/// What an agent had done when `stop` last found nothing to say: while it is the same, there is
/// still nothing, and `impact --changed` is not asked again.
#[derive(Clone, PartialEq)]
struct Quiet {
    last_row: i64,
    head: Option<String>,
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
                quiet: HashMap::new(),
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

    /// Takes back a note counted but not delivered.
    fn untake(&self, session: &str, agent: &str) {
        self.with(session, |s| s.given.remove(agent));
    }

    fn quiet(&self, session: &str, agent: &str) -> Option<Quiet> {
        self.with(session, |s| s.quiet.get(agent).cloned())
    }

    fn keep_quiet(&self, session: &str, agent: &str, quiet: Quiet) {
        self.with(session, |s| s.quiet.insert(agent.to_string(), quiet));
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
    /// The paths the agent's shell commands named there since its last edit, and whether one of
    /// them was a test command (a `test` row, `transcript::category`'s rule).
    ran: Vec<String>,
    tested: bool,
    /// The newest id of the agent's `edit`, `shell` and `test` rows.
    last_row: i64,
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
    // A note given before the daemon's restart is in the log (audit 53 L2).
    let (given, work) =
        ops.with_state(|s| Ok((given(s, session, agent)?, work(s, session, agent)?)))?;
    if given {
        ops.stops.take(session, key);
        return Ok(Value::Null);
    }
    let Some(work) = work else {
        return Ok(Value::Null);
    };
    let Some(c) = git::discover_fast(Path::new(&work.root))
        .ok()
        .filter(|c| c.root == work.root)
    else {
        return Ok(Value::Null);
    };
    // Nothing the agent did since the last answer of nothing to say: still nothing (M3).
    let quiet = Quiet {
        last_row: work.last_row,
        head: git::head_id(&c).ok().flatten(),
    };
    if ops.stops.quiet(session, key).as_ref() == Some(&quiet) {
        return Ok(Value::Null);
    }
    // Committed since the first edit (a builder commits before it finishes): against the commit
    // before it.
    let base = git::base_before(&c, work.first, BASE_DEPTH).ok().flatten();
    let mut ask = json!({"cwd": c.root, "target": crate::impact::CHANGED, "json": true});
    if let Some(b) = base {
        ask["base"] = json!(b);
    }
    // A repo not served answers an error object, with no symbols.
    let answer = ops.answer("impact", ask, &mut None, &mut None, &mut None)?;
    crate::trace::add("impact", 1);
    let Some(text) = note(&answer, &work, handback) else {
        // An answer the hook gave up on is not kept: the next stop works it out again.
        if !late() {
            ops.stops.keep_quiet(session, key, quiet);
        }
        return Ok(Value::Null);
    };
    if late() || !ops.stops.take(session, key) {
        return Ok(Value::Null);
    }
    let row = ops.with_state(|state| {
        crate::hook::record(
            state,
            session,
            &c,
            event,
            "stop",
            None,
            Some(text.len()),
            agent,
        )?;
        Ok(state.conn().last_insert_rowid())
    });
    // Counted and logged past the hook's wait: taken back, so the agent can still get it (L1).
    if late() {
        if let Ok(row) = row {
            let _ = ops.with_state(|state| {
                state
                    .conn()
                    .execute("DELETE FROM touch WHERE id = ?1", [row])?;
                Ok(())
            });
        }
        ops.stops.untake(session, key);
        return Ok(Value::Null);
    }
    Ok(Value::String(text))
}

/// Whether the log holds a note given to `agent` of `session`.
fn given(state: &State, session: &str, agent: Option<&str>) -> Result<bool> {
    Ok(state.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM touch WHERE session = ?1 AND agent IS ?2 AND action = 'stop')",
        params![session, agent],
        |r| r.get(0),
    )?)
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
        "SELECT worktree, path, action FROM touch WHERE session = ?1 AND agent IS ?2
         AND action IN ('shell', 'test') AND time >= ?3",
    )?;
    let (mut ran, mut tested) = (Vec::new(), false);
    for row in stmt.query_map(params![session, agent, last], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (worktree, path, action) = row?;
        tested |= action == "test";
        if let (Some(w), Some(p)) = (worktree, path)
            && w == root
        {
            ran.push(p);
        }
    }
    let last_row = conn.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM touch WHERE session = ?1 AND agent IS ?2
         AND action IN ('edit', 'shell', 'test')",
        params![session, agent],
        |r| r.get(0),
    )?;
    Ok(Some(Work {
        root,
        mine,
        session: session_edits,
        first,
        ran,
        tested,
        last_row,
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
/// changed in files it edited; the users, in files nobody in the session edited, of those whose
/// signature changed (a change inside a body names no users); and the tests of those symbols
/// (each symbol's own, audit 53 M2) and the test files it changed itself, less those a command
/// since its last edit named. `None` when there are no such users and either no such tests or a
/// test command ran since the last edit (it cannot tell which tests that ran).
fn note(answer: &Value, work: &Work, handback: bool) -> Option<String> {
    let symbols: Vec<&Value> = answer["symbols"]
        .as_array()?
        .iter()
        .filter(|s| s["path"].as_str().is_some_and(|p| work.mine.contains(p)))
        .collect();
    if symbols.is_empty() {
        return None;
    }
    let strs = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect()
    };
    let mut all_tests: Vec<String> = Vec::new();
    let changed_tests = strs(&answer["tests"])
        .into_iter()
        .filter(|t| work.mine.contains(t));
    for t in symbols
        .iter()
        .flat_map(|s| strs(&s["tests"]))
        .chain(changed_tests)
    {
        if !all_tests.contains(&t) {
            all_tests.push(t);
        }
    }
    let tests: Vec<&str> = all_tests
        .iter()
        .map(String::as_str)
        .filter(|t| !work.ran.iter().any(|r| covers(r, t)))
        .collect();
    // Users not dealt with, by symbol, for a changed signature only: a test file among them is
    // one of the tests, named with them unless a command ran it.
    let mut by_symbol: Vec<(&Value, Vec<&str>, usize)> = symbols
        .iter()
        .map(|s| {
            let own = s["path"].as_str().unwrap_or_default();
            let mut users: Vec<&str> = Vec::new();
            let signature = s["signature_changed"] == true;
            for u in s["users"].as_array().into_iter().flatten() {
                let Some(p) = u["path"].as_str() else {
                    continue;
                };
                if signature
                    && p != own
                    && !work.session.contains(p)
                    && !all_tests.iter().any(|t| t == p)
                    && !users.contains(&p)
                {
                    users.push(p);
                }
            }
            (*s, users, strs(&s["tests"]).len())
        })
        .collect();
    by_symbol.sort_by_key(|(_, users, tests)| std::cmp::Reverse((users.len(), *tests)));
    let mut users: Vec<&str> = Vec::new();
    for (_, list, _) in &by_symbol {
        for p in list {
            if !users.contains(p) {
                users.push(p);
            }
        }
    }
    let more_users = by_symbol
        .iter()
        .any(|(s, list, _)| !list.is_empty() && s["users_truncated"] == true);
    if users.is_empty() && (tests.is_empty() || work.tested) {
        return None;
    }
    let named: Vec<String> = by_symbol
        .iter()
        .take(SYMBOLS_SHOWN)
        .map(|(s, _, _)| {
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
    let why = match work.tested {
        true => "Beacon cannot tell which tests you ran",
        false => "Beacon saw no test command since your last edit",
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
                " Tests that cover {them}: {} ({why}).",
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

    fn work(mine: &[&str], session: &[&str], ran: &[&str], tested: bool) -> Work {
        Work {
            root: "/r".to_string(),
            mine: mine.iter().map(|s| s.to_string()).collect(),
            session: session.iter().map(|s| s.to_string()).collect(),
            first: 0,
            ran: ran.iter().map(|s| s.to_string()).collect(),
            tested,
            last_row: 0,
        }
    }

    /// `Cart.total` in `src/cart.ts` (its signature changed as `signature`) used by `users`
    /// and covered by `tests`; `other` in `src/other.ts` with its own user and test; the whole
    /// change's tests are both symbols' and `tests/unrelated.test.ts`.
    fn answer(users: &[&str], tests: &[&str], signature: bool) -> Value {
        let users: Vec<Value> = users
            .iter()
            .map(|p| json!({"path": p, "name": "f", "lines": [1, 2]}))
            .collect();
        let mut all: Vec<&str> = tests.to_vec();
        all.extend(["tests/other.test.ts", "tests/unrelated.test.ts"]);
        json!({
            "symbols": [
                {"path": "src/cart.ts", "name": "Cart.total", "change": "modified",
                 "signature_changed": signature, "users": users, "users_truncated": false,
                 "tests": tests},
                {"path": "src/other.ts", "name": "other", "change": "modified",
                 "signature_changed": true, "users": [{"path": "src/x.ts"}],
                 "users_truncated": false, "tests": ["tests/other.test.ts"]},
            ],
            "tests": all,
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
            true,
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
             src/report.ts. Tests that cover it: tests/cart.test.ts (Beacon saw no test \
             command since your last edit). Check those files and run the tests if you have \
             not, then finish. Beacon says this once."
        );
        // At a handback the note asks for the report again.
        assert!(
            note(&a, &w, true)
                .unwrap()
                .contains("then hand your report back again.")
        );
        // A test command since: the users are still named, the tests with what Beacon knows.
        let w = work(&["src/cart.ts"], &["src/cart.ts", "src/done.ts"], &[], true);
        assert!(
            note(&a, &w, false)
                .unwrap()
                .contains("tests/cart.test.ts (Beacon cannot tell which tests you ran)")
        );
    }

    #[test]
    fn a_change_inside_a_body_names_its_tests_and_no_users() {
        let a = answer(&["src/checkout.ts"], &["tests/cart.test.ts"], false);
        let w = work(&["src/cart.ts"], &["src/cart.ts"], &[], false);
        assert_eq!(
            note(&a, &w, false).unwrap(),
            "Beacon, before you finish: you changed `Cart.total` (src/cart.ts). Tests that \
             cover it: tests/cart.test.ts (Beacon saw no test command since your last edit). \
             Run them, then finish. Beacon says this once."
        );
        // No tests of its own and no users: nothing, whatever the whole change's tests.
        let a = answer(&["src/checkout.ts"], &[], false);
        assert_eq!(note(&a, &w, false), None);
    }

    #[test]
    fn nothing_when_users_are_dealt_with_and_tests_ran() {
        let a = answer(&["src/checkout.ts"], &["tests/cart.test.ts"], true);
        let both = ["src/cart.ts", "src/checkout.ts"];
        assert_eq!(note(&a, &work(&both, &both, &[], true), false), None);
        // No test command since the last edit (a `git commit` is a `shell` row): the tests.
        let text = note(&a, &work(&both, &both, &[], false), false).unwrap();
        assert!(text.contains("Run them, then finish."), "{text}");
        assert!(!text.contains("unrelated"), "{text}");
        // A command named the test file, or its folder: it ran.
        assert_eq!(
            note(&a, &work(&both, &both, &["tests"], false), false),
            None
        );
        // Nothing the agent edited changed.
        let w = work(&["src/else.ts"], &["src/else.ts"], &[], false);
        assert_eq!(note(&a, &w, false), None);
    }

    #[test]
    fn a_test_file_the_agent_changed_is_named() {
        let a = answer(&[], &[], false);
        let w = work(
            &["src/cart.ts", "tests/unrelated.test.ts"],
            &["src/cart.ts"],
            &[],
            false,
        );
        let text = note(&a, &w, false).unwrap();
        assert!(
            text.contains("Tests that cover it: tests/unrelated.test.ts"),
            "{text}"
        );
    }

    #[test]
    fn a_test_using_the_symbol_is_named_with_the_tests_and_the_note_fits() {
        let a = answer(&["tests/cart.test.ts"], &["tests/cart.test.ts"], true);
        let w = work(&["src/cart.ts"], &["src/cart.ts"], &[], true);
        assert_eq!(note(&a, &w, false), None);
        let many: Vec<String> = (0..40)
            .map(|i| format!("src/some/rather/long/folder/name/user{i}.ts"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let text = note(&answer(&many, &many[..10], true), &w, false).unwrap();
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
