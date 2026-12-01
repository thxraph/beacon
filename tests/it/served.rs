//! Session dedup of `read` through the daemon, the session-start hook and the MCP process.
//! Each test uses its own Beacon home and repo, and stops its daemon in a guard.

use crate::common;

use beacon::client::Client;
use beacon::git::discover;
use beacon::note::{self, Kind};
use beacon::state::State;
use common::{Guard, exe, git};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const ALPHA: &str =
    "export function alpha() {\n  const a = 1;\n  const b = 2;\n  return a + b;\n}\n";
const GUIDE: &str =
    "# Guide\n\nWelcome.\n\n## Install\n\nRun the installer.\n\n## Usage\n\nCall it.\n";
const MARKER: &str = "already served to this session, unchanged; pass again=true to get it anyway";

/// `beta`: a 40-line function, long enough for a small budget to cut.
fn beta() -> String {
    let mut s = "export function beta() {\n".to_string();
    for i in 0..38 {
        s.push_str(&format!("  const value{i} = {i} * 1000 + 7;\n"));
    }
    s.push_str("}\n");
    s
}

/// A fresh folder holding `repo/` with the test files committed; returns the repo and the
/// Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("served", name);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(repo.join("src/a.ts"), ALPHA).unwrap();
    std::fs::write(repo.join("src/b.ts"), beta()).unwrap();
    std::fs::write(repo.join("docs/guide.md"), GUIDE).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (repo, dir.join("home"))
}

fn beacon(repo: &Path, home: &Path, args: &[&str]) -> Output {
    let out = Command::new(exe())
        .args(args)
        .current_dir(repo)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    out
}

/// Starts the home's daemon (refreshing on every request) and connects to it.
fn daemon(repo: &Path, home: &Path) -> Client {
    beacon(repo, home, &["index"]);
    Client::connect_existing(home).unwrap().unwrap()
}

/// A `read` sent to the daemon as `session`'s main agent would send it, once paired with the
/// pre-tool hook's record of the call (`agent` empty; decision 0020).
fn read(c: &mut Client, repo: &Path, session: Option<&str>, mut params: Value) -> String {
    params["cwd"] = json!(repo.to_string_lossy());
    if let Some(s) = session {
        params["session"] = json!(s);
        params["agent"] = json!("");
    }
    c.call("read", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

fn hash7(repo: &Path, path: &str) -> String {
    git(repo, &["hash-object", path])[..7].to_string()
}

#[test]
fn a_repeated_read_gets_the_marker_and_again_gets_the_source() {
    let (repo, home) = setup("repeat");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let h = hash7(&repo, "src/a.ts");
    let source = format!("src/a.ts:1-5  [{h}]\n{}", ALPHA.trim_end());
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    assert_eq!(read(&mut c, &repo, Some("s1"), sym.clone()), source);
    assert_eq!(
        read(&mut c, &repo, Some("s1"), sym.clone()),
        format!("src/a.ts:1-5  [{h}]  {MARKER}")
    );
    let again = json!({"target": "src/a.ts", "symbol": "alpha", "again": true});
    assert_eq!(read(&mut c, &repo, Some("s1"), again), source);

    // A narrower pointer inside the symbol is a repeat, and so is one past the file's end.
    assert_eq!(
        read(&mut c, &repo, Some("s1"), json!({"target": "src/a.ts:2-3"})),
        format!("src/a.ts:2-3  [{h}]  {MARKER}")
    );
    assert_eq!(
        read(&mut c, &repo, Some("s1"), json!({"target": "src/a.ts:1-9"})),
        format!("src/a.ts:1-5  [{h}]  {MARKER}")
    );

    // A partly overlapping range is served in full.
    read(&mut c, &repo, Some("s1"), json!({"target": "src/b.ts:1-3"}));
    let overlap = read(&mut c, &repo, Some("s1"), json!({"target": "src/b.ts:2-5"}));
    assert_eq!(overlap.lines().count(), 5, "{overlap}");
}

#[test]
fn only_fully_printed_lines_count() {
    let (repo, home) = setup("budget");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let h = hash7(&repo, "src/b.ts");
    let cut = json!({"target": "src/b.ts", "symbol": "beta", "budget": 50});
    let first = read(&mut c, &repo, Some("s1"), cut.clone());
    let rest = first
        .lines()
        .last()
        .and_then(|l| l.split("(read ").nth(1))
        .and_then(|l| l.strip_suffix(" for the rest)"))
        .unwrap_or_else(|| panic!("not cut: {first}"))
        .to_string();
    assert_eq!(read(&mut c, &repo, Some("s1"), cut.clone()), first);

    // The printed part alone is a repeat.
    let next: usize = rest["src/b.ts:".len()..]
        .split('-')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let printed = format!("src/b.ts:1-{}", next - 1);
    assert_eq!(
        read(&mut c, &repo, Some("s1"), json!({"target": printed})),
        format!("{printed}  [{h}]  {MARKER}")
    );

    // Once the rest was printed too, the whole symbol is a repeat.
    let all = json!({"target": rest, "budget": 5000});
    assert!(!read(&mut c, &repo, Some("s1"), all).contains(MARKER));
    assert_eq!(
        read(&mut c, &repo, Some("s1"), cut),
        format!("src/b.ts:1-40  [{h}]  {MARKER}")
    );
}

#[test]
fn an_edited_file_is_served_again() {
    let (repo, home) = setup("edit");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    let first = read(&mut c, &repo, Some("s1"), sym.clone());
    assert!(first.starts_with("src/a.ts:1-5  ["), "{first}");
    std::fs::write(repo.join("src/a.ts"), format!("// moved\n{ALPHA}")).unwrap();
    let h = hash7(&repo, "src/a.ts");
    let second = read(&mut c, &repo, Some("s1"), sym.clone());
    assert_eq!(second, format!("src/a.ts:2-6  [{h}]\n{}", ALPHA.trim_end()));
    assert_eq!(
        read(&mut c, &repo, Some("s1"), sym),
        format!("src/a.ts:2-6  [{h}]  {MARKER}")
    );
}

#[test]
fn several_targets_get_markers_per_target_and_the_ledger_gets_the_whole_files() {
    let (repo, home) = setup("many");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let (ha, hb) = (hash7(&repo, "src/a.ts"), hash7(&repo, "src/b.ts"));
    let a = format!("src/a.ts:1-5  [{ha}]\n{}", ALPHA.trim_end());
    let b = format!(
        "src/b.ts:1-3  [{hb}]\nexport function beta() {{\n  const value0 = 0 * 1000 + 7;\n  const value1 = 1 * 1000 + 7;"
    );
    assert_eq!(
        read(
            &mut c,
            &repo,
            Some("s1"),
            json!({"targets": ["src/a.ts#alpha"]})
        ),
        a
    );
    // A seen and an unseen target.
    let both = json!({"targets": ["src/a.ts#alpha", "src/b.ts:1-3"]});
    assert_eq!(
        read(&mut c, &repo, Some("s1"), both.clone()),
        format!("src/a.ts:1-5  [{ha}]  {MARKER}\n\n{b}")
    );
    // The same targets again: both markers.
    assert_eq!(
        read(&mut c, &repo, Some("s1"), both.clone()),
        format!("src/a.ts:1-5  [{ha}]  {MARKER}\n\nsrc/b.ts:1-3  [{hb}]  {MARKER}")
    );
    // `again` applies to all of them.
    let again = json!({"targets": ["src/a.ts#alpha", "src/b.ts:1-3"], "again": true});
    assert_eq!(
        read(&mut c, &repo, Some("s1"), again),
        format!("{a}\n\n{b}")
    );
    let found = c
        .call(
            "locate",
            json!({"cwd": repo.to_string_lossy(), "text": "alpha"}),
        )
        .unwrap();
    assert!(found.as_str().unwrap().contains("alpha"));

    // One ledger row per call; `read` rows give the whole files' bytes (markers included),
    // `locate` rows none.
    let db = rusqlite::Connection::open(home.join("state.db")).unwrap();
    let rows: Vec<(String, Option<i64>)> = db
        .prepare("SELECT tool, full_bytes FROM ledger ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let (la, lb) = (ALPHA.len() as i64, beta().len() as i64);
    let read = |bytes: i64| ("read".to_string(), Some(bytes));
    assert_eq!(
        rows,
        [
            read(la),
            read(la + lb),
            read(la + lb),
            read(la + lb),
            ("locate".to_string(), None)
        ]
    );
}

#[test]
fn a_plain_path_is_deduplicated_and_counted_as_its_whole_file_pointer() {
    let (repo, home) = setup("plain_path");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let (ha, hb) = (hash7(&repo, "src/a.ts"), hash7(&repo, "src/b.ts"));
    let source = format!("src/a.ts:1-5  [{ha}]\n{}", ALPHA.trim_end());
    let path = json!({"target": "src/a.ts"});
    assert_eq!(read(&mut c, &repo, Some("s1"), path.clone()), source);
    assert_eq!(
        read(&mut c, &repo, Some("s1"), path.clone()),
        format!("src/a.ts:1-5  [{ha}]  {MARKER}")
    );
    // The whole-file pointer and the plain path are the same read.
    assert_eq!(
        read(&mut c, &repo, Some("s1"), json!({"target": "src/a.ts:1-5"})),
        format!("src/a.ts:1-5  [{ha}]  {MARKER}")
    );
    assert_eq!(read(&mut c, &repo, Some("s2"), path), source);
    let b = read(
        &mut c,
        &repo,
        Some("s2"),
        json!({"target": "src/b.ts:1-40"}),
    );
    assert_eq!(
        read(
            &mut c,
            &repo,
            Some("s2"),
            json!({"targets": ["src/a.ts", "src/b.ts"]})
        ),
        format!("src/a.ts:1-5  [{ha}]  {MARKER}\n\nsrc/b.ts:1-40  [{hb}]  {MARKER}")
    );

    // The command line: a plain path as the target and after `--and`.
    let out = beacon(&repo, &home, &["read", "src/a.ts", "--and", "src/b.ts"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("{source}\n\n{b}\n")
    );

    // The ledger's whole-file bytes, as for pointers.
    let db = rusqlite::Connection::open(home.join("state.db")).unwrap();
    let bytes: Vec<i64> = db
        .prepare("SELECT full_bytes FROM ledger WHERE tool = 'read' ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let (la, lb) = (ALPHA.len() as i64, beta().len() as i64);
    assert_eq!(bytes, [la, la, la, la, lb, la + lb, la + lb]);
}

#[test]
fn sessions_are_separate_and_the_cli_is_never_deduplicated() {
    let (repo, home) = setup("sessions");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    let source = read(&mut c, &repo, Some("s1"), sym.clone());
    assert_eq!(read(&mut c, &repo, Some("s2"), sym.clone()), source);
    assert!(read(&mut c, &repo, Some("s1"), sym.clone()).contains(MARKER));
    assert!(read(&mut c, &repo, Some("s2"), sym.clone()).contains(MARKER));
    for _ in 0..2 {
        assert_eq!(read(&mut c, &repo, Some("cli"), sym.clone()), source);
        assert_eq!(read(&mut c, &repo, None, sym.clone()), source);
        let out = beacon(&repo, &home, &["read", "src/a.ts", "alpha"]);
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{source}\n"));
    }
}

#[test]
fn forget_makes_the_next_read_send_the_source() {
    let (repo, home) = setup("forget");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    let source = read(&mut c, &repo, Some("s1"), sym.clone());
    read(&mut c, &repo, Some("s2"), sym.clone());
    assert_eq!(
        c.call("forget", json!({"session": "s1"})).unwrap(),
        "forgot session s1"
    );
    assert_eq!(read(&mut c, &repo, Some("s1"), sym.clone()), source);
    assert!(read(&mut c, &repo, Some("s2"), sym).contains(MARKER));
}

#[test]
fn a_markdown_section_read_twice_gets_the_marker() {
    let (repo, home) = setup("markdown");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let h = hash7(&repo, "docs/guide.md");
    let section = json!({"target": "docs/guide.md", "symbol": "Install"});
    let first = read(&mut c, &repo, Some("s1"), section.clone());
    assert!(first.contains("Run the installer."), "{first}");
    let header = first.lines().next().unwrap().to_string();
    assert!(header.ends_with(&format!("[{h}]")), "{first}");
    assert_eq!(
        read(&mut c, &repo, Some("s1"), section),
        format!("{header}  {MARKER}")
    );
}

/// `beacon hook session-start` with `source`; expects exit 0 and nothing on stderr.
fn session_start(repo: &Path, home: &Path, source: &str) -> Output {
    session_start_as(repo, home, source, "sess-1")
}

fn session_start_as(repo: &Path, home: &Path, source: &str, session: &str) -> Output {
    let input = json!({
        "session_id": session,
        "transcript_path": "/home/u/.claude/projects/p/sess-1.jsonl",
        "cwd": repo.to_string_lossy(),
        "hook_event_name": "SessionStart",
        "source": source,
        "model": "claude-opus-5"
    });
    let mut child = Command::new(exe())
        .args(["hook", "session-start"])
        .env("BEACON_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    out
}

#[test]
fn clear_and_compact_make_a_running_daemon_forget_the_session() {
    let (repo, home) = setup("hook");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    let source = read(&mut c, &repo, Some("sess-1"), sym.clone());
    session_start(&repo, &home, "startup");
    assert!(read(&mut c, &repo, Some("sess-1"), sym.clone()).contains(MARKER));
    for source_kind in ["clear", "compact"] {
        session_start(&repo, &home, source_kind);
        assert_eq!(read(&mut c, &repo, Some("sess-1"), sym.clone()), source);
    }
}

/// After `/clear` the hook reports a new session id while the MCP process keeps its old one:
/// the clear forgets every session of the worktree.
#[test]
fn a_clear_under_a_new_session_id_forgets_the_worktrees_sessions() {
    let (repo, home) = setup("hook-clear");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    let source = read(&mut c, &repo, Some("sess-1"), sym.clone());
    assert!(read(&mut c, &repo, Some("sess-1"), sym.clone()).contains(MARKER));
    session_start_as(&repo, &home, "clear", "sess-2");
    assert_eq!(read(&mut c, &repo, Some("sess-1"), sym.clone()), source);
}

#[test]
fn clear_without_a_daemon_changes_nothing() {
    let (repo, home) = setup("hook-none");
    let state = State::open(&home.join("state.db")).unwrap();
    note::save(
        &state,
        &discover(&repo).unwrap(),
        Kind::Handoff,
        "Goal: dedup.",
        None,
        &[],
        800,
        note::now(),
        None,
    )
    .unwrap();
    drop(state);
    let startup = session_start(&repo, &home, "startup");
    assert!(!startup.stdout.is_empty());
    let clear = session_start(&repo, &home, "clear");
    assert_eq!(clear.stdout, startup.stdout);
    assert!(
        Client::connect_existing(&home).unwrap().is_none(),
        "a daemon was started"
    );
}

/// Runs the pre-tool hook as Claude Code does before `session`'s `agent` (none: the main agent)
/// calls Beacon's `read` with `input` under the tool-use id `id`.
fn announce(home: &Path, repo: &Path, session: &str, agent: Option<&str>, id: &str, input: &Value) {
    let stdin = json!({"session_id": session, "cwd": repo.to_string_lossy(),
        "hook_event_name": "PreToolUse", "tool_name": "mcp__beacon__read",
        "agent_id": agent, "tool_input": input, "tool_use_id": id});
    let out = common::hook(home, "pre-tool", &stdin.to_string(), common::HOOK_WAIT);
    assert!(out.stdout.is_empty(), "{out:?}");
}

/// Dedup is per agent: the pre-tool hook names the agent of each call, and the MCP process's
/// forward is paired with it by the tool-use id. A subagent reading what its parent read gets
/// the source, each agent's repeat gets the marker, a call no record pairs by its id gets the
/// source and counts for nobody, and a clear forgets every agent of the session.
#[test]
fn a_repeated_read_through_the_mcp_process() {
    let (repo, home) = setup("mcp");
    let _guard = Guard(home.clone());
    // The hook only tells a daemon already running.
    daemon(&repo, &home);
    let mut child = Command::new(exe())
        .args(["serve", "--mcp"])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .env("CLAUDE_CODE_SESSION_ID", "mcp-session")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut request = |id: u64, method: &str, params: Value| -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    request(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    let input = json!({"target": "src/a.ts", "symbol": "alpha"});
    let mut next = 1;
    // One call of `agent` (none: the main agent), announced by the hook unless `hooked` is
    // false, then forwarded with its tool-use id.
    let mut call = |agent: Option<&str>, input: &Value, hooked: bool| -> String {
        next += 1;
        let id = format!("tu{next}");
        if hooked {
            announce(&home, &repo, "mcp-session", agent, &id, input);
        }
        let params = json!({"name": "read", "arguments": input,
            "_meta": {"claudecode/toolUseId": id}});
        let reply = request(next, "tools/call", params);
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = call(None, &input, true);
    assert!(first.ends_with(ALPHA.trim_end()), "{first}");
    // A subagent never got the parent's text: it gets the source, and its repeat the marker.
    assert_eq!(call(Some("agent-1"), &input, true), first);
    assert!(call(Some("agent-1"), &input, true).ends_with(MARKER));
    // The parent's own repeat, and `again`.
    assert!(call(None, &input, true).ends_with(MARKER));
    let again = json!({"target": "src/a.ts", "symbol": "alpha", "again": true});
    assert_eq!(call(None, &again, true), first);
    // A call no record pairs by its id gets the source, and is recorded for nobody: the
    // subagent that makes it next, announced, gets the source too.
    assert_eq!(call(None, &input, false), first);
    let b = json!({"target": "src/b.ts:1-3"});
    let b_first = call(Some("agent-2"), &b, false);
    assert!(!b_first.ends_with(MARKER), "{b_first}");
    assert_eq!(call(Some("agent-2"), &b, true), b_first);
    assert!(call(Some("agent-2"), &b, true).ends_with(MARKER));
    // A compaction forgets every agent of the session.
    session_start_as(&repo, &home, "compact", "mcp-session");
    assert_eq!(call(None, &input, true), first);
    assert_eq!(call(Some("agent-1"), &input, true), first);
    assert_eq!(call(Some("agent-2"), &b, true), b_first);
    drop(call);
    drop(request);
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert!(beacon::mcp::overhead_tokens() <= 700);
}

/// B1: `beacon hook session-start` with `source` `clear` does not wait on the daemon while
/// a stopping daemon finishes a long request, and while a running daemon sits on `forget`.
#[test]
fn the_session_start_hook_never_waits_on_the_daemon() {
    let (repo, home) = setup("hook-busy");
    std::fs::create_dir_all(&home).unwrap();
    let _guard = Guard(home.clone());
    // A first run creates `state.db` and starts cold.
    session_start(&repo, &home, "startup");
    // Alone, a `clear` takes about 0.6 s here (0.1 s of work and the 0.5 s cap on `forget`),
    // but under parallel tests the process start alone has taken 1.8 s, and 4 s was once not
    // enough. The bug waited as long as the daemon did: both phases below hold it 30 s (and
    // let go once the hook has returned), so 10 s tells them apart with room on either side.
    let timed = |label: &str| {
        let start = Instant::now();
        session_start(&repo, &home, "clear");
        let took = start.elapsed();
        assert!(
            took < Duration::from_secs(10),
            "{label}: the hook took {took:?}"
        );
    };

    // A stopping daemon finishing a request.
    let mut daemon = Command::new(exe())
        .arg("daemon")
        .current_dir(&home)
        .env("BEACON_HOME", &home)
        .env("BEACON_TEST_SLEEP", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Client::connect_existing(&home).unwrap().is_none() {
        assert!(Instant::now() < deadline, "the daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut held = BufReader::new(beacon::ipc::connect(&home).unwrap());
    let line = json!({"id": 1, "method": "test.sleep", "params": {"ms": 30_000}});
    writeln!(held.get_mut(), "{line}").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    c.call("shutdown", Value::Null).unwrap();
    timed("stopping daemon");
    // Its request has done its part: not waited out.
    let _ = daemon.kill();
    daemon.wait().unwrap();
    drop(held);

    // A daemon that does not answer `forget` until the hook has returned.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let h = home.clone();
    let thread = std::thread::spawn(move || {
        beacon::daemon::run(
            &h,
            Default::default(),
            move |method, _| {
                if method == "forget" {
                    let held = held.lock().unwrap();
                    let _ = held.recv_timeout(Duration::from_secs(30));
                }
                Ok(Value::Null)
            },
            || {},
        )
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while Client::connect_existing(&home).unwrap().is_none() {
        assert!(Instant::now() < deadline, "the daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    timed("silent forget");
    let _ = release.send(());
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    c.call("shutdown", Value::Null).unwrap();
    thread.join().unwrap().unwrap();
}

/// B6: after a `/clear` the hook's session id differs from the MCP process's, so a later
/// compaction (under the hook's id) forgets every session of the worktree, as a clear does.
#[test]
fn a_compact_after_a_clear_forgets_the_worktrees_sessions() {
    let (repo, home) = setup("hook-compact");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let sym = json!({"target": "src/a.ts", "symbol": "alpha"});
    let source = read(&mut c, &repo, Some("sess-1"), sym.clone());
    session_start_as(&repo, &home, "clear", "sess-2");
    assert_eq!(read(&mut c, &repo, Some("sess-1"), sym.clone()), source);
    assert!(read(&mut c, &repo, Some("sess-1"), sym.clone()).contains(MARKER));
    session_start_as(&repo, &home, "compact", "sess-2");
    assert_eq!(read(&mut c, &repo, Some("sess-1"), sym.clone()), source);
}

/// B9: `again` of the wrong type is an error, as any other wrongly typed argument.
#[test]
fn again_must_be_a_boolean() {
    let (repo, home) = setup("again-type");
    let _guard = Guard(home.clone());
    let mut c = daemon(&repo, &home);
    let params = json!({"target": "src/a.ts", "symbol": "alpha", "again": "yes",
        "session": "s1", "cwd": repo.to_string_lossy()});
    let err = c.call("read", params).unwrap_err();
    assert!(err.to_string().contains("again"), "{err}");
}
