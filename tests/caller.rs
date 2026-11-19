//! Decision 0044: a call of Beacon's tools is answered for the caller's worktree. The pre-tool
//! hook tells the running daemon which folder a call comes from, and the MCP process's forward
//! of the same call is answered from that folder's worktree; an absolute path in another
//! worktree of the repo is answered from it. Each test uses its own Beacon home, repo and
//! linked worktrees, and stops its daemon in a guard.

mod common;

use common::{Guard, HOOK_WAIT, exe, git, write};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const CART: &str = "export class Cart {\n  total(): number {\n    return 0;\n  }\n}\n";

/// A repo with `src/cart.ts` committed, and a linked worktree per name under
/// `.claude/worktrees/`, as Claude Code makes them for isolated subagents. Returns the folder,
/// the repo, the worktrees and the Beacon home.
fn setup(name: &str, worktrees: &[&str]) -> (PathBuf, PathBuf, Vec<PathBuf>, PathBuf) {
    let (dir, repo) = common::repo("caller", name);
    write(&repo, "src/cart.ts", CART);
    write(&repo, ".gitignore", ".claude/\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let wts = worktrees
        .iter()
        .map(|w| {
            let wt = repo.join(".claude/worktrees").join(w);
            git(
                &repo,
                &["worktree", "add", "-q", "-b", w, wt.to_str().unwrap()],
            );
            wt
        })
        .collect();
    (dir.clone(), repo, wts, dir.join("home"))
}

struct Mcp {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    /// `beacon serve --mcp` in `dir` with Claude Code's session id `session`, initialized.
    fn start(dir: &Path, home: &Path, session: &str) -> Mcp {
        let mut child = Command::new(exe())
            .args(["serve", "--mcp"])
            .current_dir(dir)
            .env("BEACON_HOME", home)
            .env("CLAUDE_CODE_SESSION_ID", session)
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Mcp {
            _child: child,
            stdin,
            stdout,
            id: 0,
        };
        mcp.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        mcp
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
        let mut reply = String::new();
        assert!(self.stdout.read_line(&mut reply).unwrap() > 0, "no reply");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["id"], json!(self.id), "{reply}");
        reply["result"].clone()
    }

    /// The text of a tool call's answer, and whether it is an error.
    fn call(&mut self, tool: &str, args: Value) -> (String, bool) {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        let text = r["content"][0]["text"].as_str().unwrap().to_string();
        (text, r["isError"] == true)
    }
}

/// Runs the real pre-tool hook as Claude Code does before `session`'s agent `agent`, working in
/// `cwd`, calls Beacon's `tool` with `input`. Prints nothing.
fn pre(home: &Path, session: &str, agent: Option<&str>, cwd: &Path, tool: &str, input: Value) {
    let stdin = json!({"session_id": session, "cwd": cwd.to_string_lossy(),
        "hook_event_name": "PreToolUse", "tool_name": format!("mcp__beacon__{tool}"),
        "agent_id": agent, "tool_input": input});
    let out = common::hook(home, "pre-tool", &stdin.to_string(), HOOK_WAIT);
    assert!(out.stdout.is_empty(), "{out:?}");
}

/// The worktree root each ledger row names, in order.
fn answered(home: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(home.join("state.db")).unwrap();
    conn.prepare("SELECT worktree FROM ledger ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn root(dir: &Path) -> String {
    beacon::git::identity(dir).unwrap()
}

/// A subagent in a linked worktree reads a file that exists only there; with no record, the
/// same call gets the session folder's answer as before. The ledger names the worktree answered.
#[test]
fn a_subagent_reads_a_file_that_exists_only_in_its_worktree() {
    let (_dir, repo, wts, home) = setup("only", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    let mut mcp = Mcp::start(&repo, &home, "s1");
    // The first call starts the daemon; the hook never does.
    let (_, failed) = mcp.call("locate", json!({"query": "Cart"}));
    assert!(!failed);

    let input = json!({"target": "src/only.ts"});
    let (text, failed) = mcp.call("read", input.clone());
    assert!(failed, "{text}");
    assert!(
        text.contains("src/only.ts is not a file in this worktree"),
        "{text}"
    );

    pre(&home, "s1", Some("a1"), &wts[0], "read", input.clone());
    let (text, failed) = mcp.call("read", input.clone());
    assert!(!failed, "{text}");
    assert!(text.starts_with("src/only.ts:1-1"), "{text}");
    assert!(text.contains("export const only = 1;"), "{text}");
    // The record answered one call: the next one, with no hook, is the old behaviour.
    let (text, failed) = mcp.call("read", input);
    assert!(failed, "{text}");

    let (r, w) = (root(&repo), root(&wts[0]));
    assert_eq!(answered(&home), [&r, &r, &w, &r].map(String::as_str));
}

/// Two subagents in two worktrees call at once: each is answered for its own, whether their
/// calls differ or are the same.
#[test]
fn two_subagents_calling_at_once_are_each_answered_for_their_worktree() {
    let (_dir, repo, wts, home) = setup("two", &["agent-a", "agent-b"]);
    let _guard = Guard(home.clone());
    write(
        &wts[0],
        "src/cart.ts",
        &CART.replace("return 0", "return 1"),
    );
    write(
        &wts[1],
        "src/cart.ts",
        &CART.replace("return 0", "return 2"),
    );
    write(&wts[0], "src/apple.ts", "export function apple() {}\n");
    write(&wts[1], "src/berry.ts", "export function berry() {}\n");
    let mut mcp = Mcp::start(&repo, &home, "s2");
    mcp.call("locate", json!({"query": "Cart"}));

    // The same call from both, the hooks first, then the forwards in the same order.
    let same = json!({"target": "src/cart.ts"});
    pre(&home, "s2", Some("a"), &wts[0], "read", same.clone());
    pre(&home, "s2", Some("b"), &wts[1], "read", same.clone());
    let (a, _) = mcp.call("read", same.clone());
    let (b, _) = mcp.call("read", same.clone());
    assert!(a.contains("return 1"), "{a}");
    assert!(b.contains("return 2"), "{b}");

    // Different calls, forwarded in the other order.
    pre(
        &home,
        "s2",
        Some("a"),
        &wts[0],
        "locate",
        json!({"query": "apple"}),
    );
    pre(
        &home,
        "s2",
        Some("b"),
        &wts[1],
        "locate",
        json!({"query": "berry"}),
    );
    let (b, _) = mcp.call("locate", json!({"query": "berry"}));
    let (a, _) = mcp.call("locate", json!({"query": "apple"}));
    assert!(b.starts_with("src/berry.ts:1-1"), "{b}");
    assert!(a.starts_with("src/apple.ts:1-1"), "{a}");

    let (r, wa, wb) = (root(&repo), root(&wts[0]), root(&wts[1]));
    assert_eq!(
        answered(&home),
        [&r, &wa, &wb, &wb, &wa].map(String::as_str)
    );
}

/// A record whose input differs from the call's, or another session's, is not used.
#[test]
fn a_record_with_another_input_or_session_is_not_used() {
    let (_dir, repo, wts, home) = setup("other", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    let mut mcp = Mcp::start(&repo, &home, "s3");
    mcp.call("locate", json!({"query": "Cart"}));
    let input = json!({"target": "src/only.ts"});
    pre(
        &home,
        "s3",
        Some("a1"),
        &wts[0],
        "read",
        json!({"target": "src/only.ts", "budget": 100}),
    );
    pre(&home, "another", Some("a1"), &wts[0], "read", input.clone());
    let (text, failed) = mcp.call("read", input);
    assert!(failed, "{text}");
    assert!(
        text.contains("src/only.ts is not a file in this worktree"),
        "{text}"
    );
}

/// After `/clear` the hooks run under the new session id while the MCP process keeps its own;
/// the record of the new id is used through the session-start rows of the same Claude Code
/// process.
#[test]
fn a_record_after_a_clear_is_used() {
    let (_dir, repo, wts, home) = setup("clear", &["entered"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    for (session, source) in [("s4", "startup"), ("s4b", "clear")] {
        let input = json!({"session_id": session, "cwd": repo.to_string_lossy(),
            "hook_event_name": "SessionStart", "source": source});
        common::hook_in(&home, "session-start", &input.to_string(), None, Some(4747));
    }
    let mut mcp = Mcp::start(&repo, &home, "s4");
    mcp.call("locate", json!({"query": "Cart"}));
    let input = json!({"target": "src/only.ts"});
    // The session entered the worktree (Claude Code's EnterWorktree): no agent id.
    pre(&home, "s4b", None, &wts[0], "read", input.clone());
    let (text, failed) = mcp.call("read", input);
    assert!(!failed, "{text}");
    assert!(text.contains("export const only = 1;"), "{text}");
}

/// Without any hook record, an absolute path in another worktree of the same repo is answered
/// from that worktree, with a line naming its root; for `impact` too. A path in another repo
/// is refused as before.
#[test]
fn an_absolute_path_in_another_worktree_is_answered_from_it() {
    let (dir, repo, wts, home) = setup("absolute", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    write(
        &wts[0],
        "src/uses.ts",
        "import { only } from './only';\nexport const twice = only * 2;\n",
    );
    let mut mcp = Mcp::start(&repo, &home, "s5");
    let only = root(&wts[0]) + "/src/only.ts";
    let line = format!("repo root: {}", root(&wts[0]));

    let (text, failed) = mcp.call("read", json!({"targets": [only.clone()]}));
    assert!(!failed, "{text}");
    assert_eq!(text.lines().next(), Some(line.as_str()), "{text}");
    assert!(text.contains("export const only = 1;"), "{text}");
    // With lines.
    let (text, failed) = mcp.call(
        "read",
        json!({"target": format!("{only}:1-1"), "again": true}),
    );
    assert!(!failed, "{text}");
    assert!(text.contains("export const only = 1;"), "{text}");

    let (text, failed) = mcp.call("impact", json!({"target": only.clone()}));
    assert!(!failed, "{text}");
    assert_eq!(text.lines().next(), Some(line.as_str()), "{text}");
    assert!(text.contains("src/uses.ts"), "{text}");

    // A file of the session's own worktree by its absolute path: no root line.
    let cart = root(&repo) + "/src/cart.ts";
    let (text, failed) = mcp.call("read", json!({"target": cart}));
    assert!(!failed, "{text}");
    assert!(text.starts_with("src/cart.ts:1-"), "{text}");

    // Another repo's file is outside, as before.
    let other = dir.join("other");
    common::init(&other);
    write(&other, "x.ts", "export const x = 1;\n");
    let x = root(&other) + "/x.ts";
    let (text, failed) = mcp.call("read", json!({"target": x}));
    assert!(failed, "{text}");
    assert!(text.contains("is outside this worktree"), "{text}");

    let (r, w) = (root(&repo), root(&wts[0]));
    assert_eq!(answered(&home), [&w, &w, &w, &r, &r].map(String::as_str));
}
