//! Notes: in-process against a temp state file and temp git repos, and through the CLI and the
//! daemon with a temp Beacon home (its daemon stopped in a guard).

use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use beacon::git::{Checkout, discover};
use beacon::note::{self, Kind};
use beacon::state::State;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// 2026-11-14 00:00:00 UTC.
const T0: i64 = 1_794_614_400;
const DAY: i64 = 86_400;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A fresh folder holding `repo/` on branch `main` with one commit; returns the folder and repo.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("beacon-note-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

fn state(dir: &Path) -> State {
    State::open(&dir.join("home").join("state.db")).unwrap()
}

fn co(dir: &Path) -> Checkout {
    discover(dir).unwrap()
}

fn save(s: &State, c: &Checkout, kind: Kind, text: &str, now: i64) -> String {
    note::save(s, c, kind, text, None, &[], 800, now).unwrap()
}

fn list(s: &State, c: &Checkout, now: i64) -> String {
    note::list(s, c, None, 800, now).unwrap()
}

fn block(s: &State, c: &Checkout, now: i64) -> Option<String> {
    note::resume_block(s, c, 800, now).unwrap()
}

#[test]
fn save_and_list_each_kind() {
    let (dir, repo) = setup("kinds");
    let (s, c) = (state(&dir), co(&repo));
    assert_eq!(list(&s, &c, T0), "no notes");
    assert_eq!(
        save(&s, &c, Kind::Decision, "Use SQLite for notes.", T0),
        "saved decision #1"
    );
    let tagged = note::save(
        &s,
        &c,
        Kind::Decision,
        "Tokens are bytes / 4.",
        Some("budget"),
        &[],
        800,
        T0 + 1,
    );
    assert_eq!(tagged.unwrap(), "saved decision #2 for module budget");
    let dead = note::save(
        &s,
        &c,
        Kind::DeadEnd,
        "  rmcp\nneeds tokio  ",
        Some("mcp"),
        &[],
        800,
        T0 + 2,
    );
    assert_eq!(dead.unwrap(), "saved dead end #3, kept until 2026-11-28");
    let long = "word ".repeat(40);
    let handoff = save(&s, &c, Kind::Handoff, &long, T0 + 3);
    assert!(
        handoff.starts_with("handoff for branch main, saved 2026-11-14 00:00:03 UTC\nword word"),
        "{handoff}"
    );
    assert_eq!(
        list(&s, &c, T0 + 4),
        format!(
            "#4  handoff  2026-11-14  branch main  {}…\n\
             #3  dead-end  2026-11-14  mcp  branch main  rmcp needs tokio\n\
             #2  decision  2026-11-14  budget  Tokens are bytes / 4.\n\
             #1  decision  2026-11-14  Use SQLite for notes.",
            ["word"; 24].join(" ")
        )
    );
    assert_eq!(
        note::list(&s, &c, Some("budget"), 800, T0 + 4).unwrap(),
        "#2  decision  2026-11-14  budget  Tokens are bytes / 4."
    );
    assert_eq!(
        note::list(&s, &c, None, 20, T0 + 4).unwrap(),
        format!(
            "#4  handoff  2026-11-14  branch main  {}…\n… 3 more left out (budget 20)",
            ["word"; 24].join(" ")
        )
    );
    let decisions = note::module_decisions(&s, &c, "budget").unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].text, "Tokens are bytes / 4.");
    assert_eq!(decisions[0].kind, Kind::Decision);
    assert!(note::module_decisions(&s, &c, "mcp").unwrap().is_empty());
}

#[test]
fn the_newest_handoff_wins_and_branches_keep_their_own() {
    let (dir, repo) = setup("branches");
    let (s, c) = (state(&dir), co(&repo));
    assert_eq!(block(&s, &c, T0), None);
    save(&s, &c, Kind::Handoff, "first", T0);
    save(&s, &c, Kind::Handoff, "second", T0 + 1);
    save(&s, &c, Kind::DeadEnd, "tried X", T0 + 2);
    save(&s, &c, Kind::Decision, "chose Y", T0 + 3);
    assert_eq!(
        block(&s, &c, T0 + 4).unwrap(),
        "handoff for branch main, saved 2026-11-14 00:00:01 UTC\nsecond\n\
         dead ends on this branch:\n- tried X (#3)"
    );

    git(&repo, &["checkout", "-q", "-b", "feature/x"]);
    let c = co(&repo);
    assert_eq!(block(&s, &c, T0 + 4), None);
    assert_eq!(list(&s, &c, T0 + 4), "#4  decision  2026-11-14  chose Y");
    save(&s, &c, Kind::Handoff, "on x", T0 + 5);
    assert_eq!(
        block(&s, &c, T0 + 6).unwrap(),
        "handoff for branch feature/x, saved 2026-11-14 00:00:05 UTC\non x"
    );

    git(&repo, &["checkout", "-q", "main"]);
    let c = co(&repo);
    let main = list(&s, &c, T0 + 6);
    assert!(main.starts_with("#4  decision"), "{main}");
    assert!(
        main.contains("#3  dead-end  2026-11-14  branch main  tried X"),
        "{main}"
    );
    assert!(
        main.contains("#2  handoff  2026-11-14  branch main  second"),
        "{main}"
    );
    assert!(!main.contains("first") && !main.contains("on x"), "{main}");
}

#[test]
fn two_worktrees_share_notes_and_a_detached_head_works() {
    let (dir, repo) = setup("worktrees");
    let s = state(&dir);
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    let (c1, c2) = (co(&repo), co(&wt2));
    assert_eq!(c1.common_dir, c2.common_dir);
    save(&s, &c1, Kind::Decision, "shared", T0);
    save(&s, &c2, Kind::Handoff, "from two", T0 + 1);
    assert_eq!(list(&s, &c2, T0 + 2).lines().count(), 2);
    assert_eq!(list(&s, &c1, T0 + 2), "#1  decision  2026-11-14  shared");
    assert_eq!(beacon::git::branch(&c2).unwrap(), "two");

    git(&repo, &["checkout", "-q", "--detach"]);
    let c = co(&repo);
    let detached = format!("detached:{}", c.root);
    assert_eq!(beacon::git::branch(&c).unwrap(), detached);
    save(&s, &c, Kind::Handoff, "headless", T0 + 3);
    assert_eq!(
        block(&s, &c, T0 + 4).unwrap(),
        format!("handoff for branch {detached}, saved 2026-11-14 00:00:03 UTC\nheadless")
    );
}

#[test]
fn expired_dead_ends_are_hidden_then_removed_on_the_next_write() {
    let (dir, repo) = setup("expiry");
    let (s, c) = (state(&dir), co(&repo));
    save(&s, &c, Kind::DeadEnd, "old idea", T0);
    save(&s, &c, Kind::Handoff, "resume here", T0 + 1);
    assert!(list(&s, &c, T0 + 14 * DAY - 1).contains("old idea"));
    assert!(
        block(&s, &c, T0 + 14 * DAY - 1)
            .unwrap()
            .contains("old idea")
    );
    // Past its expiry it is hidden, though still in the table.
    assert!(!list(&s, &c, T0 + 14 * DAY).contains("old idea"));
    assert_eq!(
        block(&s, &c, T0 + 14 * DAY).unwrap(),
        "handoff for branch main, saved 2026-11-14 00:00:01 UTC\nresume here"
    );
    assert!(list(&s, &c, T0 + 1).contains("old idea"));
    // A write removes it: asking as of an earlier time no longer finds it.
    save(&s, &c, Kind::Decision, "later", T0 + 15 * DAY);
    assert!(!list(&s, &c, T0 + 1).contains("old idea"));
    assert!(note::delete(&s, &c, 1).is_err());
}

#[test]
fn delete_and_the_text_limits() {
    let (dir, repo) = setup("delete");
    let (s, c) = (state(&dir), co(&repo));
    save(&s, &c, Kind::Decision, "keep", T0);
    save(&s, &c, Kind::Decision, "drop", T0 + 1);
    assert_eq!(note::delete(&s, &c, 2).unwrap(), "deleted #2");
    assert_eq!(list(&s, &c, T0 + 2), "#1  decision  2026-11-14  keep");
    let err = note::delete(&s, &c, 2).unwrap_err().to_string();
    assert_eq!(err, "no note #2 in this repo");

    // Another repo's note cannot be deleted from here.
    let (dir2, other) = setup("delete-other");
    let c2 = co(&other);
    assert!(note::delete(&s, &c2, 1).is_err());
    assert_eq!(list(&s, &c2, T0 + 2), "no notes");
    let _ = dir2;

    let ok = "é".repeat(4000);
    assert!(note::save(&s, &c, Kind::Decision, &ok, None, &[], 800, T0).is_ok());
    let err = note::save(&s, &c, Kind::Decision, &(ok + "x"), None, &[], 800, T0).unwrap_err();
    assert_eq!(
        err.to_string(),
        "the text is 4,001 characters; a note holds at most 4,000"
    );
    let err = note::save(&s, &c, Kind::DeadEnd, "  ", None, &[], 800, T0).unwrap_err();
    assert_eq!(err.to_string(), "a dead end needs text");
    let err = note::save(&s, &c, Kind::Handoff, "x", Some("m"), &[], 800, T0).unwrap_err();
    assert_eq!(err.to_string(), "a handoff has no module");
}

#[test]
fn the_resume_block_with_pointers_dead_ends_and_the_budget_cut() {
    let (dir, repo) = setup("block");
    let (s, c) = (state(&dir), co(&repo));
    save(&s, &c, Kind::DeadEnd, "caching in the client", T0);
    save(&s, &c, Kind::DeadEnd, "a second socket", T0 + 1);
    let pointers = [
        "src/note.rs:10-20  save  [abc1234]".to_string(),
        "docs/architecture.md".to_string(),
    ];
    let text = "Goal: notes.\nDone: the table.\nNext: the CLI.";
    let saved = note::save(&s, &c, Kind::Handoff, text, None, &pointers, 800, T0 + 2).unwrap();
    let want = "handoff for branch main, saved 2026-11-14 00:00:02 UTC\n\
                Goal: notes.\nDone: the table.\nNext: the CLI.\n\
                pointers:\n\
                src/note.rs:10-20  save  [abc1234]\n\
                docs/architecture.md\n\
                dead ends on this branch:\n\
                - a second socket (#2)\n\
                - caching in the client (#1)";
    assert_eq!(saved, want);
    assert_eq!(block(&s, &c, T0 + 3).unwrap(), want);

    let cut = note::resume_block(&s, &c, 30, T0 + 3).unwrap().unwrap();
    assert!(cut.ends_with("\n… cut at the budget"), "{cut}");
    assert!(beacon::budget::tokens(&cut) <= 30, "{cut}");
    assert!(want.starts_with(cut.trim_end_matches("\n… cut at the budget")));

    // Without pointers or dead ends, both parts are left out.
    git(&repo, &["checkout", "-q", "-b", "bare"]);
    let c = co(&repo);
    save(&s, &c, Kind::Handoff, "just text", T0 + 4);
    assert_eq!(
        block(&s, &c, T0 + 5).unwrap(),
        "handoff for branch bare, saved 2026-11-14 00:00:04 UTC\njust text"
    );
}

/// Stops the home's daemon when dropped and waits for its process to exit.
struct Guard(PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        let Ok(Some(mut c)) = Client::connect_existing(&self.0) else {
            return;
        };
        let Ok(ping) = c.call("ping", Value::Null) else {
            return;
        };
        let _ = c.call("shutdown", Value::Null);
        let pid = ping["pid"].as_u64().unwrap() as u32;
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!is_alive(pid), "daemon {pid} did not exit");
    }
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

fn ok(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

#[test]
fn notes_through_the_cli() {
    let (dir, repo) = setup("cli");
    let home = dir.join("home");
    let _guard = Guard(home.clone());
    let run = |args: &[&str]| beacon(&repo, &home, args);

    assert_eq!(ok(run(&["note", "--list"])), "no notes");
    assert_eq!(
        ok(run(&[
            "note",
            "decision",
            "Keep notes in state.db",
            "--module",
            "notes"
        ])),
        "saved decision #1 for module notes"
    );
    let dead = ok(run(&["note", "dead-end", "no index.db"]));
    assert!(dead.starts_with("saved dead end #2, kept until "), "{dead}");
    assert_eq!(
        ok(run(&["note", "handoff"])),
        "no handoff saved for branch main"
    );
    let saved = ok(run(&[
        "note",
        "handoff",
        "Next: docs",
        "--pointer",
        "src/note.rs",
    ]));
    assert!(
        saved.starts_with("handoff for branch main, saved "),
        "{saved}"
    );
    assert!(
        saved.ends_with(
            "UTC\nNext: docs\npointers:\nsrc/note.rs\ndead ends on this branch:\n- no index.db (#2)"
        ),
        "{saved}"
    );
    assert_eq!(ok(run(&["note", "handoff"])), saved);
    let listed = ok(run(&["note", "--list"]));
    assert_eq!(listed.lines().count(), 3, "{listed}");
    assert!(listed.starts_with("#3  handoff  "), "{listed}");
    let tagged = ok(run(&["note", "--list", "--module", "notes"]));
    assert!(
        tagged.starts_with("#1  decision  ") && tagged.ends_with("  notes  Keep notes in state.db"),
        "{tagged}"
    );

    // Notes are original data: they survive deleting the index.
    drop(_guard);
    let _guard = Guard(home.clone());
    let _ = std::fs::remove_file(home.join("index.db"));
    assert_eq!(ok(run(&["note", "--list"])), listed);
    assert!(ok(run(&["index"])).contains("indexed"));
    assert_eq!(ok(run(&["note", "--list"])), listed);

    assert_eq!(ok(run(&["note", "--delete", "1"])), "deleted #1");
    let out = run(&["note", "--delete", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "beacon note: no note #1 in this repo"
    );
    let out = run(&["note", "decision", ""]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    // Usage errors.
    for args in [
        &["note"][..],
        &["note", "decision"],
        &["note", "dead-end"],
        &["note", "handoff", "--module", "m"],
        &["note", "handoff", "--pointer", "p"],
        &["note", "--list", "decision"],
        &["note", "--list", "--delete", "1"],
        &["note", "--delete", "1", "--module", "m"],
        &["note", "--delete", "x"],
        &["note", "idea", "text"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).starts_with("error: "),
            "{args:?}: {out:?}"
        );
    }
}
