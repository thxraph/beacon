//! `beacon hook session-start` and `beacon hook post-tool` fed synthetic hook inputs in the
//! shapes of the Claude Code hooks reference, through the built binary with a temp Beacon home
//! and a temp git repo; and the hook part of `beacon ledger`. No daemon is ever started.

use beacon::client::Client;
use beacon::git::discover;
use beacon::note::{self, Kind};
use beacon::state::{Call, State};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const CONTENT: &str = "export const FILE_CONTENT_MARKER = 1;\n";
const PATTERN: &str = "SEARCH_PATTERN_MARKER";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A fresh folder holding `repo/` on branch `main` with `src/app.ts` committed, a file outside
/// the repo, and the path of its Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("beacon-hook-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    std::fs::write(repo.join("src/app.ts"), CONTENT).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    std::fs::write(dir.join("outside.txt"), CONTENT).unwrap();
    let home = dir.join("home");
    (dir, repo, home)
}

fn hook(home: &Path, event: &str, stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["hook", event])
        .env("BEACON_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        Client::connect_existing(home).unwrap().is_none(),
        "a daemon was started"
    );
    out
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// A `SessionStart` input as the hooks reference shows it.
fn session_start_input(cwd: &Path) -> String {
    json!({
        "session_id": "sess-1",
        "transcript_path": "/home/u/.claude/projects/p/sess-1.jsonl",
        "cwd": s(cwd),
        "hook_event_name": "SessionStart",
        "source": "startup",
        "model": "claude-opus-5"
    })
    .to_string()
}

/// A `PostToolUse` input as the hooks reference shows it.
fn post_input(session: &str, cwd: &Path, tool: &str, input: Value, response: Value) -> String {
    json!({
        "session_id": session,
        "transcript_path": "/home/u/.claude/projects/p/sess.jsonl",
        "cwd": s(cwd),
        "permission_mode": "default",
        "hook_event_name": "PostToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_response": response,
        "tool_use_id": "toolu_01ABC123",
        "duration_ms": 12
    })
    .to_string()
}

/// Every touch row as (session, tool, action, path, bytes), in order.
type Row = (String, String, String, Option<String>, Option<i64>);

fn rows(home: &Path) -> Vec<Row> {
    let conn = Connection::open(home.join("state.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT session, tool, action, path, bytes FROM touch ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

/// Every stored value of every touch row, as text.
fn stored_text(home: &Path) -> String {
    let conn = Connection::open(home.join("state.db")).unwrap();
    conn.query_row(
        "SELECT COALESCE(group_concat(id || time || session || repo || worktree || tool || action
                || COALESCE(path, '') || COALESCE(bytes, ''), ' '), '') FROM touch",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn row(tool: &str, action: &str, path: Option<&str>, bytes: Option<usize>) -> Row {
    (
        "sess-2".into(),
        tool.into(),
        action.into(),
        path.map(String::from),
        bytes.map(|b| b as i64),
    )
}

#[test]
fn session_start_hands_over_the_handoff() {
    let (dir, repo, home) = setup("start");
    let state = State::open(&home.join("state.db")).unwrap();
    let c = discover(&repo).unwrap();
    note::save(
        &state,
        &c,
        Kind::Handoff,
        "Goal: hooks. Next: tests.",
        None,
        &["src/app.ts:1-1".to_string()],
        800,
        note::now(),
    )
    .unwrap();
    let block = note::resume_block(&state, &c, 800, note::now())
        .unwrap()
        .unwrap();
    drop(state);

    let out = hook(&home, "session-start", &session_start_input(&repo));
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        printed,
        json!({"hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": block,
        }})
    );
    assert!(block.contains("Goal: hooks. Next: tests."));
    assert_eq!(
        rows(&home),
        [(
            "sess-1".to_string(),
            "SessionStart".to_string(),
            "start".to_string(),
            None,
            None
        )]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_start_prints_nothing_without_a_handoff_or_a_repo_or_json() {
    let (dir, repo, home) = setup("start-none");
    let out = hook(&home, "session-start", &session_start_input(&repo));
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(rows(&home).len(), 1);
    assert_eq!(rows(&home)[0].2, "start");

    let other_home = dir.join("home2");
    let out = hook(&other_home, "session-start", &session_start_input(&dir));
    assert!(out.stdout.is_empty(), "{out:?}");
    let out = hook(&other_home, "session-start", "not json {");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(!other_home.join("state.db").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn post_tool_records_paths_and_sizes_only() {
    let (dir, repo, home) = setup("post");
    let app = s(&repo.join("src/app.ts"));
    let post = |tool: &str, input: Value, response: Value| {
        let out = hook(
            &home,
            "post-tool",
            &post_input("sess-2", &repo, tool, input, response),
        );
        assert!(out.stdout.is_empty(), "{out:?}");
    };

    post(
        "Read",
        json!({"file_path": app}),
        json!({"type": "text", "file": {"filePath": app, "content": CONTENT, "numLines": 1}}),
    );
    post(
        "Grep",
        json!({"pattern": PATTERN, "path": s(&repo.join("src")), "output_mode": "content"}),
        json!({"mode": "content", "numFiles": 0}),
    );
    post(
        "Glob",
        json!({"pattern": "**/*.ts"}),
        json!({"filenames": [app]}),
    );
    post(
        "Edit",
        json!({"file_path": app, "old_string": "FILE_CONTENT_MARKER",
            "new_string": "EDIT_MARKER", "replace_all": false}),
        json!({"filePath": app}),
    );
    // The file exists by the time PostToolUse runs.
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(repo.join("docs/new.md"), "WRITE_MARKER\n").unwrap();
    post(
        "Write",
        json!({"file_path": s(&repo.join("docs/new.md")), "content": "WRITE_MARKER\n"}),
        json!({"filePath": s(&repo.join("docs/new.md")), "type": "create"}),
    );
    post(
        "Bash",
        json!({"command": "cat src/app.ts", "description": "Show the file",
            "timeout": 120000, "run_in_background": false}),
        json!({"stdout": CONTENT, "stderr": "", "interrupted": false, "isImage": false}),
    );
    post(
        "Bash",
        json!({"command": format!("grep -rn {PATTERN} src | head -5"), "description": "Search"}),
        json!({"stdout": "", "stderr": "", "interrupted": false, "isImage": false}),
    );
    post(
        "Bash",
        json!({"command": "cargo build", "description": "Build"}),
        json!({"stdout": "Finished", "stderr": "", "interrupted": false, "isImage": false}),
    );
    post(
        "mcp__beacon__locate",
        json!({"query": PATTERN}),
        json!([{"type": "text", "text": "src/app.ts:1-1"}]),
    );
    post(
        "Read",
        json!({"file_path": s(&dir.join("outside.txt"))}),
        json!({"type": "text", "file": {"content": CONTENT}}),
    );
    post(
        "Bash",
        json!({"command": format!("cat {}", s(&dir.join("outside.txt")))}),
        json!({"stdout": CONTENT}),
    );
    let out = hook(&home, "post-tool", "garbage");
    assert!(out.stdout.is_empty());

    assert_eq!(
        rows(&home),
        [
            row("Read", "read", Some("src/app.ts"), Some(CONTENT.len())),
            row("Grep", "search", Some("src"), None),
            row("Glob", "search", None, None),
            row(
                "Edit",
                "edit",
                Some("src/app.ts"),
                Some("EDIT_MARKER".len())
            ),
            row("Write", "edit", Some("docs/new.md"), Some(13)),
            row("Bash", "read", Some("src/app.ts"), Some(CONTENT.len())),
            row("Bash", "search", Some("src"), Some(0)),
            row("Bash", "read", None, Some(CONTENT.len())),
        ]
    );
    let text = stored_text(&home);
    for secret in [
        "FILE_CONTENT_MARKER",
        PATTERN,
        "EDIT_MARKER",
        "WRITE_MARKER",
        "cat ",
        "grep ",
        "**",
    ] {
        assert!(!text.contains(secret), "{secret:?} stored: {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn ledger(home: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["ledger"])
        .env("BEACON_HOME", home)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn ledger_shows_what_the_hooks_saw() {
    let (dir, repo, home) = setup("ledger");
    State::open(&home.join("state.db"))
        .unwrap()
        .record(&Call {
            time: note::now(),
            session: "sess-2".into(),
            repo: None,
            worktree: None,
            tool: "locate".into(),
            request_bytes: 10,
            served_bytes: 100,
            tokens: 25,
            millis: 3,
            ok: true,
            full_bytes: None,
        })
        .unwrap();
    let before = ledger(&home);
    assert!(
        before
            .trim_end()
            .ends_with("(tool definitions and routing rule)"),
        "{before}"
    );
    assert!(!before.contains("hooks"), "{before}");

    hook(&home, "session-start", &session_start_input(&repo));
    let app = s(&repo.join("src/app.ts"));
    for (session, tool, input, response) in [
        (
            "sess-2",
            "Read",
            json!({"file_path": app}),
            json!({"file": {"content": CONTENT}}),
        ),
        (
            "sess-2",
            "Bash",
            json!({"command": "cat src/app.ts"}),
            json!({"stdout": CONTENT}),
        ),
        ("sess-2", "Grep", json!({"pattern": PATTERN}), json!({})),
    ] {
        hook(
            &home,
            "post-tool",
            &post_input(session, &repo, tool, input, response),
        );
    }
    let after = ledger(&home);
    assert!(after.starts_with(before.trim_end()), "{after}");
    let len = CONTENT.len();
    for want in [
        "sessions seen by the hooks: 2, of which 1 (50.0%) called a Beacon tool".to_string(),
        "| action | built-in tools | bytes | through the shell | bytes |".to_string(),
        format!("| read | 1 | {len} | 1 | {len} |"),
        "| search | 1 | - | 0 | - |".to_string(),
        "| edit | 0 | - | 0 | - |".to_string(),
    ] {
        assert!(after.contains(&want), "missing {want:?} in {after}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
