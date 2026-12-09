//! The stop hook (decision 0084) fed synthetic `Stop`, `SubagentStop` and `PreToolUse` of
//! `SubagentHandback` inputs in the shapes of the Claude Code hooks reference through `beacon
//! hook post-tool`, as its entries run it, after edits recorded through the same command, with a
//! temp Beacon home, a temp git repo and its daemon.

use crate::common;

use beacon::client::Client;
use common::git;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CART: &str = "export function total(items: number[]): number {\n  return items.reduce((a, b) => a + b, 0);\n}\n";
const CART_TAXED: &str = "export function total(items: number[], tax: number): number {\n  return items.reduce((a, b) => a + b, 0) + tax;\n}\n";
const CHECKOUT: &str = "import { total } from './cart';\n\nexport function pay(items: number[]): number {\n  return total(items) * 2;\n}\n";
const REPORT: &str = "import { total } from './cart';\n\nexport function summary(items: number[]): string {\n  return `sum ${total(items)}`;\n}\n";
const TEST: &str = "import { total } from './cart';\n\ntest('total', () => {\n  expect(total([1])).toBe(1);\n});\n";

/// A fresh folder holding `repo/` with a function, two files using it and its test, committed
/// long ago, set up with `beacon init --no-install` (which leaves its daemon running); and the
/// Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("stop", name);
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    for (path, content) in [
        ("src/cart.ts", CART),
        ("src/checkout.ts", CHECKOUT),
        ("src/report.ts", REPORT),
        ("src/cart.test.ts", TEST),
    ] {
        common::write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    commit(&repo, "one", "2020-01-01T00:00:00Z");
    let home = dir.join("home");
    let out = Command::new(common::exe())
        .args(["init", "--no-install"])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    (dir, repo, home)
}

/// Commits what is staged, dated `date`.
fn commit(repo: &Path, message: &str, date: &str) {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["commit", "-q", "-m", message])
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Writes `content` to `repo/path` and records it as an `Edit` of `agent` of `session`, as the
/// post-tool hook does.
fn edit(home: &Path, repo: &Path, session: &str, agent: Option<&str>, path: &str, content: &str) {
    common::write(repo, path, content);
    let file = s(&repo.join(path));
    let input = json!({"file_path": file, "old_string": "a", "new_string": "b"});
    post(
        home,
        repo,
        session,
        agent,
        "Edit",
        input,
        json!({"filePath": file}),
    );
}

/// Records a `Bash` command of `agent` of `session`, as the post-tool hook does.
fn shell(home: &Path, repo: &Path, session: &str, agent: Option<&str>, command: &str) {
    let input = json!({"command": command, "description": "run"});
    let response = json!({"stdout": "ok", "stderr": "", "interrupted": false});
    post(home, repo, session, agent, "Bash", input, response);
}

fn post(
    home: &Path,
    repo: &Path,
    session: &str,
    agent: Option<&str>,
    tool: &str,
    input: Value,
    response: Value,
) {
    let mut v = json!({
        "session_id": session,
        "transcript_path": "/home/u/.claude/projects/p/sess.jsonl",
        "cwd": s(repo),
        "permission_mode": "default",
        "hook_event_name": "PostToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_response": response,
        "tool_use_id": "toolu_01ABC123",
    });
    if let Some(a) = agent {
        v["agent_id"] = json!(a);
        v["agent_type"] = json!("builder");
    }
    let out = common::hook(home, "post-tool", &v.to_string(), None);
    assert!(out.stdout.is_empty(), "{out:?}");
}

/// A `Stop` input (or `SubagentStop` with `agent`) as the hooks reference shows it.
fn stop_input(session: &str, agent: Option<&str>, cwd: &Path, active: bool) -> String {
    let mut v = json!({
        "session_id": session,
        "transcript_path": "/home/u/.claude/projects/p/sess.jsonl",
        "cwd": s(cwd),
        "permission_mode": "default",
        "hook_event_name": "Stop",
        "stop_hook_active": active,
        "last_assistant_message": "Done.",
        "background_tasks": [],
        "session_crons": [],
    });
    if let Some(a) = agent {
        v["hook_event_name"] = json!("SubagentStop");
        v["agent_id"] = json!(a);
        v["agent_type"] = json!("builder");
        v["agent_transcript_path"] = json!("/home/u/.claude/projects/p/sess/subagents/a.jsonl");
    }
    v.to_string()
}

/// A subagent's `PreToolUse` input for `SubagentHandback`.
fn handback_input(session: &str, agent: &str, cwd: &Path) -> String {
    json!({
        "session_id": session,
        "transcript_path": "/home/u/.claude/projects/p/sess.jsonl",
        "cwd": s(cwd),
        "permission_mode": "auto",
        "hook_event_name": "PreToolUse",
        "tool_name": "SubagentHandback",
        "tool_input": {"message": "Done: the tax is in."},
        "tool_use_id": "toolu_01HANDBACK",
        "agent_id": agent,
        "agent_type": "builder",
    })
    .to_string()
}

/// Runs the stop hook as its entries do (`beacon hook post-tool`), waiting long for the daemon;
/// the printed JSON, or `None`.
fn stop(home: &Path, repo: &Path, session: &str, agent: Option<&str>) -> Option<Value> {
    stop_with(home, &stop_input(session, agent, repo, false))
}

fn stop_with(home: &Path, input: &str) -> Option<Value> {
    stop_as(home, "post-tool", input)
}

/// Runs `beacon hook <event>` with `input`; the printed JSON, or `None`.
fn stop_as(home: &Path, event: &str, input: &str) -> Option<Value> {
    let out = common::hook(home, event, input, common::HOOK_WAIT);
    let text = String::from_utf8(out.stdout).unwrap();
    if text.is_empty() {
        return None;
    }
    assert_eq!(text.trim_end().lines().count(), 1, "{text}");
    Some(serde_json::from_str(&text).unwrap())
}

/// The `stop` rows of the touch log, as (session, tool, agent, bytes).
fn stop_rows(home: &Path) -> Vec<(String, String, Option<String>, i64)> {
    let conn = Connection::open(home.join("state.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT session, tool, agent, bytes FROM touch WHERE action = 'stop' ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

const REASON: &str = "Beacon, before you finish: you changed `total` (src/cart.ts, signature \
                      changed). 2 files using it were not edited in this session: \
                      src/checkout.ts, src/report.ts. Tests that cover it: src/cart.test.ts \
                      (Beacon saw no test command since your last edit). Check those files and \
                      run the tests if you have not, then finish. Beacon says this once.";

#[test]
fn an_edit_with_users_left_blocks_the_stop_once() {
    let (_dir, repo, home) = setup("once");
    let _guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    let printed = stop(&home, &repo, "s1", None).expect("a note");
    assert_eq!(printed, json!({"decision": "block", "reason": REASON}));
    assert!(REASON.len() <= 600);
    // Never twice to the same agent of the same session, whatever it does next.
    assert_eq!(stop(&home, &repo, "s1", None), None);
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    assert_eq!(stop(&home, &repo, "s1", None), None);
    assert_eq!(
        stop_rows(&home),
        vec![(
            "s1".to_string(),
            "Stop".to_string(),
            None,
            REASON.len() as i64
        )]
    );
    // `stop_hook_active`: Claude Code is already continuing because of a stop hook.
    edit(&home, &repo, "s2", None, "src/cart.ts", CART_TAXED);
    let active = stop_input("s2", None, &repo, true);
    assert_eq!(stop_with(&home, &active), None);
    assert_eq!(stop_rows(&home).len(), 1);
}

#[test]
fn nothing_when_the_users_were_edited_or_nothing_was() {
    let (_dir, repo, home) = setup("dealt");
    let _guard = common::Guard(home.clone());
    // No edit recorded for the session.
    assert_eq!(stop(&home, &repo, "s0", None), None);
    // Every user edited in the session (one by a subagent), and a test command ran since.
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s1", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s1", Some("a1"), "src/report.ts", REPORT);
    shell(&home, &repo, "s1", None, "npx vitest run");
    assert_eq!(stop(&home, &repo, "s1", None), None);
    // `cargo test` is a test command too.
    edit(&home, &repo, "s5", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s5", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s5", None, "src/report.ts", REPORT);
    shell(&home, &repo, "s5", None, "cargo test");
    assert_eq!(stop(&home, &repo, "s5", None), None);
    // Audit 53 M1: a `git commit` after the last edit is no test run: the tests are named.
    edit(&home, &repo, "s6", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s6", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s6", None, "src/report.ts", REPORT);
    shell(&home, &repo, "s6", None, "git add -A && git commit -m x");
    let reason = stop(&home, &repo, "s6", None).expect("a note")["reason"].clone();
    // Nor is a commit whose message names a test runner (audit 53, second look).
    edit(&home, &repo, "s7", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s7", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s7", None, "src/report.ts", REPORT);
    shell(
        &home,
        &repo,
        "s7",
        None,
        "git commit -m \"fix vitest config\"",
    );
    assert!(stop(&home, &repo, "s7", None).is_some());
    assert!(
        reason
            .as_str()
            .unwrap()
            .contains("Tests that cover it: src/cart.test.ts (Beacon saw no test command"),
        "{reason}"
    );
    // The same with no command since the last edit: only the tests are named.
    edit(&home, &repo, "s2", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s2", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s2", None, "src/report.ts", REPORT);
    let reason = stop(&home, &repo, "s2", None).unwrap()["reason"].clone();
    assert_eq!(
        reason,
        "Beacon, before you finish: you changed `total` (src/cart.ts, signature changed). \
         Tests that cover it: src/cart.test.ts (Beacon saw no test command since your last \
         edit). Run them, then finish. Beacon says this once."
    );
    // A command naming the test file ran it.
    edit(&home, &repo, "s3", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s3", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s3", None, "src/report.ts", REPORT);
    shell(&home, &repo, "s3", None, "npx vitest run src/cart.test.ts");
    assert_eq!(stop(&home, &repo, "s3", None), None);
    // An edit that changed no symbol.
    std::fs::write(repo.join("src/cart.ts"), CART).unwrap();
    edit(&home, &repo, "s4", None, "src/notes.txt", "notes\n");
    assert_eq!(stop(&home, &repo, "s4", None), None);
}

#[test]
fn a_subagent_stop_is_keyed_per_agent() {
    let (_dir, repo, home) = setup("agents");
    let _guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", Some("a1"), "src/cart.ts", CART_TAXED);
    // The main agent and another subagent edited nothing.
    assert_eq!(stop(&home, &repo, "s1", None), None);
    assert_eq!(stop(&home, &repo, "s1", Some("a2")), None);
    let printed = stop(&home, &repo, "s1", Some("a1")).expect("a note");
    assert_eq!(printed, json!({"decision": "block", "reason": REASON}));
    assert_eq!(stop(&home, &repo, "s1", Some("a1")), None);
    // Another subagent's own edit gets its own note.
    edit(&home, &repo, "s1", Some("a3"), "src/cart.ts", CART_TAXED);
    assert!(stop(&home, &repo, "s1", Some("a3")).is_some());
    let rows = stop_rows(&home);
    let agents: Vec<_> = rows
        .iter()
        .map(|r| (r.1.as_str(), r.2.as_deref()))
        .collect();
    assert_eq!(
        agents,
        [("SubagentStop", Some("a1")), ("SubagentStop", Some("a3"))]
    );
}

/// A builder commits its work before it finishes: the change is taken from the commit before
/// its first edit.
#[test]
fn a_committed_edit_is_compared_with_the_commit_before_it() {
    let (_dir, repo, home) = setup("committed");
    let _guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", Some("b1"), "src/cart.ts", CART_TAXED);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "tax"]);
    let printed = stop(&home, &repo, "s1", Some("b1")).expect("a note");
    assert_eq!(printed, json!({"decision": "block", "reason": REASON}));
}

#[test]
fn a_paused_repo_or_no_daemon_gets_nothing() {
    let (dir, repo, home) = setup("paused");
    let guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    let out = common::beacon(&repo, &home, &["repo", "pause", &s(&repo)]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(stop(&home, &repo, "s1", None), None);
    assert!(stop_rows(&home).is_empty());

    // No daemon: nothing printed, exit 0 (`common::hook` asserts it), and none started.
    drop(guard);
    let other = dir.join("other-home");
    std::fs::create_dir_all(&other).unwrap();
    edit(&other, &repo, "s2", None, "src/cart.ts", CART_TAXED);
    assert_eq!(stop(&other, &repo, "s2", None), None);
    assert!(Client::connect_existing(&other).unwrap().is_none());
    // Bad input: nothing.
    assert_eq!(stop_with(&other, "not json"), None);
}

/// Audit 53 H1: a subagent with `SubagentHandback` is held back before its report goes, once; its
/// `SubagentStop` after a checked handback gets nothing, even when the handback had nothing to
/// say then.
#[test]
fn a_handback_is_held_back_once_and_its_subagent_stop_is_left_alone() {
    let (_dir, repo, home) = setup("handback");
    let _guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", Some("a1"), "src/cart.ts", CART_TAXED);
    let printed = stop_with(&home, &handback_input("s1", "a1", &repo)).expect("a deny");
    let reason = REASON.replace("then finish.", "then hand your report back again.");
    assert_eq!(
        printed,
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }})
    );
    assert_eq!(stop_with(&home, &handback_input("s1", "a1", &repo)), None);
    assert_eq!(stop(&home, &repo, "s1", Some("a1")), None);
    let rows = stop_rows(&home);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, "SubagentHandback");
    // Handed back before any edit was recorded: nothing then, and nothing at its SubagentStop,
    // where a subagent without a handback gets the note.
    assert_eq!(stop_with(&home, &handback_input("s1", "a2", &repo)), None);
    edit(&home, &repo, "s1", Some("a2"), "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s1", Some("a3"), "src/cart.ts", CART_TAXED);
    assert_eq!(stop(&home, &repo, "s1", Some("a2")), None);
    assert!(stop(&home, &repo, "s1", Some("a3")).is_some());
    // Another tool's PreToolUse is no stop.
    let mut other: Value = serde_json::from_str(&handback_input("s1", "a4", &repo)).unwrap();
    other["tool_name"] = json!("Bash");
    edit(&home, &repo, "s1", Some("a4"), "src/cart.ts", CART_TAXED);
    assert_eq!(stop_as(&home, "stop", &other.to_string()), None);
}

/// Audit 53 H2: the entries written before it, `hook stop`, still work; an event this build does
/// not know exits 0 and prints nothing, as a newer build's hook must find an older build.
#[test]
fn the_older_stop_command_works_and_an_unknown_event_does_nothing() {
    let (_dir, repo, home) = setup("events");
    let _guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    let input = stop_input("s1", None, &repo, false);
    let printed = stop_as(&home, "stop", &input).expect("a note");
    assert_eq!(printed, json!({"decision": "block", "reason": REASON}));
    for event in ["nonsense", "stop-later"] {
        let out = common::hook(&home, event, &input, None);
        assert!(out.stdout.is_empty(), "{out:?}");
    }
}

/// Audit 53 decision: a change inside a function's body names its tests and no users.
#[test]
fn a_body_change_names_its_tests_not_its_users() {
    let (_dir, repo, home) = setup("body");
    let _guard = common::Guard(home.clone());
    edit(
        &home,
        &repo,
        "s1",
        None,
        "src/cart.ts",
        &CART.replace("0);", "1);"),
    );
    let reason = stop(&home, &repo, "s1", None).expect("a note")["reason"].clone();
    assert_eq!(
        reason,
        "Beacon, before you finish: you changed `total` (src/cart.ts). Tests that cover it: \
         src/cart.test.ts (Beacon saw no test command since your last edit). Run them, then \
         finish. Beacon says this once."
    );
}

/// Audit 53 M2: an uncommitted change the session did not make, with its own test, does not
/// put that test in the note.
#[test]
fn another_change_s_tests_are_not_named() {
    let (_dir, repo, home) = setup("others");
    let _guard = common::Guard(home.clone());
    common::write(
        &repo,
        "src/tax.ts",
        "export function rate(): number {\n  return 1;\n}\n",
    );
    common::write(
        &repo,
        "src/tax.test.ts",
        "import { rate } from './tax';\n\ntest('rate', () => {\n  expect(rate()).toBe(1);\n});\n",
    );
    git(&repo, &["add", "."]);
    commit(&repo, "two", "2020-01-02T00:00:00Z");
    // Someone else's change, not recorded for the session.
    common::write(
        &repo,
        "src/tax.ts",
        "export function rate(): number {\n  return 2;\n}\n",
    );
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    let reason = stop(&home, &repo, "s1", None).expect("a note")["reason"].clone();
    assert_eq!(reason, REASON);
}

/// Audit 53 M3 and L2: a stop with nothing to say is not worked out again while the agent did
/// nothing; a note given before the daemon restarted is not given again.
#[test]
fn nothing_new_asks_no_impact_and_a_restart_gives_no_second_note() {
    let (_dir, repo, home) = setup("quiet");
    let guard = common::Guard(home.clone());
    // A daemon that traces every request.
    common::stop(&home);
    let out = Command::new(common::exe())
        .args(["index"])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .env("BEACON_TRACE", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    edit(&home, &repo, "s1", None, "src/checkout.ts", CHECKOUT);
    edit(&home, &repo, "s1", None, "src/report.ts", REPORT);
    shell(&home, &repo, "s1", None, "npx vitest run");
    let impacts = || {
        std::fs::read_to_string(home.join("daemon.log"))
            .unwrap()
            .lines()
            .filter(|l| l.contains("trace stop ") && l.contains(" impact=1"))
            .count()
    };
    assert_eq!(stop(&home, &repo, "s1", None), None);
    assert_eq!(impacts(), 1);
    assert_eq!(stop(&home, &repo, "s1", None), None);
    assert_eq!(impacts(), 1);
    // A new row of the agent's: worked out again.
    shell(&home, &repo, "s1", None, "ls src");
    shell(&home, &repo, "s1", None, "npx vitest run");
    assert_eq!(stop(&home, &repo, "s1", None), None);
    assert_eq!(impacts(), 2);

    edit(&home, &repo, "s2", None, "src/cart.ts", CART_TAXED);
    assert!(stop(&home, &repo, "s2", None).is_some());
    drop(guard);
    let _guard = common::Guard(home.clone());
    let out = common::beacon(&repo, &home, &["index"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(stop(&home, &repo, "s2", None), None);
    assert_eq!(stop_rows(&home).len(), 1);
}

/// Audit 53 L1: a note the hook stopped waiting for is not counted: the next stop gets it.
#[test]
fn a_note_the_hook_gave_up_on_is_given_at_the_next_stop() {
    let (_dir, repo, home) = setup("late");
    let _guard = common::Guard(home.clone());
    edit(&home, &repo, "s1", None, "src/cart.ts", CART_TAXED);
    let input = stop_input("s1", None, &repo, false);
    let out = common::hook(&home, "post-tool", &input, Some("1"));
    assert!(out.stdout.is_empty(), "{out:?}");
    let printed = stop(&home, &repo, "s1", None).expect("a note");
    assert_eq!(printed, json!({"decision": "block", "reason": REASON}));
    assert_eq!(stop_rows(&home).len(), 1);
}
