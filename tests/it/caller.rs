//! Decision 0044: a call of Beacon's tools is answered for the caller's worktree. The pre-tool
//! hook tells the running daemon which folder a call comes from, and the MCP process's forward
//! of the same call is answered from that folder's worktree; an absolute path in another
//! worktree of the repo is answered from it. Each test uses its own Beacon home, repo and
//! linked worktrees, and stops its daemon in a guard.

use crate::common;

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
        Mcp::start_traced(dir, home, session, false)
    }

    /// As `start`; with `trace`, the daemon it starts writes its trace (`BEACON_TRACE=1`).
    fn start_traced(dir: &Path, home: &Path, session: &str, trace: bool) -> Mcp {
        let mut child = Command::new(exe())
            .args(["serve", "--mcp"])
            .env("BEACON_TRACE", if trace { "1" } else { "0" })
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
        self.call_id(tool, args, None)
    }

    /// As `call`, with Claude Code's tool-use id in `_meta` as it sends it.
    fn call_id(&mut self, tool: &str, args: Value, id: Option<&str>) -> (String, bool) {
        let mut params = json!({"name": tool, "arguments": args});
        if let Some(id) = id {
            params["_meta"] = json!({"claudecode/toolUseId": id});
        }
        let r = self.request("tools/call", params);
        let text = r["content"][0]["text"].as_str().unwrap().to_string();
        (text, r["isError"] == true)
    }
}

/// Runs the real pre-tool hook as Claude Code does before `session`'s agent `agent`, working in
/// `cwd`, calls Beacon's `tool` with `input` (tool-use id `id`). Prints nothing.
fn pre(
    home: &Path,
    session: &str,
    agent: Option<&str>,
    id: Option<&str>,
    cwd: &Path,
    tool: &str,
    input: Value,
) {
    let stdin = json!({"session_id": session, "cwd": cwd.to_string_lossy(),
        "hook_event_name": "PreToolUse", "tool_name": format!("mcp__beacon__{tool}"),
        "agent_id": agent, "tool_input": input, "tool_use_id": id});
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

/// The answer's text after its first line, which must name `dir`'s root (audit 7 K5).
fn from<'a>(text: &'a str, dir: &Path) -> &'a str {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    assert_eq!(first, format!("repo root: {}", root(dir)), "{text}");
    rest
}

/// `CART` returning `n`.
fn cart(n: u32) -> String {
    CART.replace("return 0", &format!("return {n}"))
}

/// A subagent in a linked worktree reads a file that exists only there, paired by the tool-use
/// id, and the answer names the worktree; with no record the same call gets the session
/// folder's answer as before. The ledger names the worktree answered.
#[test]
fn a_subagent_reads_a_file_that_exists_only_in_its_worktree() {
    let (_dir, repo, wts, home) = setup("only", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    let mut mcp = Mcp::start_traced(&repo, &home, "s1", true);
    // The first call starts the daemon; the hook never does.
    let (_, failed) = mcp.call("locate", json!({"query": "Cart"}));
    assert!(!failed);

    let input = json!({"target": "src/only.ts"});
    let (text, failed) = mcp.call_id("read", input.clone(), Some("tu0"));
    assert!(failed, "{text}");
    assert!(text.contains("src/only.ts is not a file"), "{text}");

    pre(
        &home,
        "s1",
        Some("a1"),
        Some("tu1"),
        &wts[0],
        "read",
        input.clone(),
    );
    let (text, failed) = mcp.call_id("read", input.clone(), Some("tu1"));
    assert!(!failed, "{text}");
    let body = from(&text, &wts[0]);
    assert!(body.starts_with("src/only.ts:1-1"), "{text}");
    assert!(body.contains("export const only = 1;"), "{text}");
    // The record answered its call only: the next one is the old behaviour.
    let (text, failed) = mcp.call_id("read", input, Some("tu2"));
    assert!(failed, "{text}");

    let (r, w) = (root(&repo), root(&wts[0]));
    assert_eq!(answered(&home), [&r, &r, &w, &r].map(String::as_str));
    // The trace says how each forwarded call was paired.
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    let paired: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("trace read "))
        .filter_map(|l| l.split(" paired=").nth(1)?.split(' ').next())
        .collect();
    assert_eq!(paired, ["none", "id", "none"], "{log}");
}

/// Two subagents in two worktrees make the same call at once, and the forwards arrive in the
/// other order: each is answered for its own by the tool-use id (audit 7 K2, K6).
#[test]
fn two_agents_with_the_same_input_are_paired_by_id() {
    let (_dir, repo, wts, home) = setup("two", &["agent-a", "agent-b"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/cart.ts", &cart(1));
    write(&wts[1], "src/cart.ts", &cart(2));
    let mut mcp = Mcp::start(&repo, &home, "s2");
    mcp.call("locate", json!({"query": "Cart"}));

    let same = json!({"target": "src/cart.ts"});
    pre(
        &home,
        "s2",
        Some("a"),
        Some("tu-a"),
        &wts[0],
        "read",
        same.clone(),
    );
    pre(
        &home,
        "s2",
        Some("b"),
        Some("tu-b"),
        &wts[1],
        "read",
        same.clone(),
    );
    let (b, _) = mcp.call_id("read", same.clone(), Some("tu-b"));
    let (a, _) = mcp.call_id("read", same.clone(), Some("tu-a"));
    assert!(from(&b, &wts[1]).contains("return 2"), "{b}");
    assert!(from(&a, &wts[0]).contains("return 1"), "{a}");

    let (r, wa, wb) = (root(&repo), root(&wts[0]), root(&wts[1]));
    assert_eq!(answered(&home), [&r, &wb, &wa].map(String::as_str));
}

/// Audit 7 K1: a subagent's call whose hook ran but which never reached the MCP process (a
/// denied permission, an interrupted turn) leaves a record that no other call takes: not the
/// main agent's identical call after it, nor a third agent's.
#[test]
fn a_record_whose_call_never_arrived_is_not_taken_by_another_call() {
    let (_dir, repo, wts, home) = setup("unarrived", &["agent-a", "agent-b"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/cart.ts", &cart(1));
    write(&wts[1], "src/cart.ts", &cart(2));
    let mut mcp = Mcp::start(&repo, &home, "s3");
    mcp.call("locate", json!({"query": "Cart"}));
    let same = json!({"target": "src/cart.ts"});

    // With tool-use ids.
    pre(
        &home,
        "s3",
        Some("a"),
        Some("tu-a"),
        &wts[0],
        "read",
        same.clone(),
    );
    pre(
        &home,
        "s3",
        None,
        Some("tu-main"),
        &repo,
        "read",
        same.clone(),
    );
    let (main, _) = mcp.call_id("read", same.clone(), Some("tu-main"));
    assert!(main.starts_with("src/cart.ts:1-"), "{main}");
    assert!(main.contains("return 0"), "{main}");
    pre(
        &home,
        "s3",
        Some("b"),
        Some("tu-b"),
        &wts[1],
        "read",
        same.clone(),
    );
    let (b, _) = mcp.call_id("read", same.clone(), Some("tu-b"));
    assert!(from(&b, &wts[1]).contains("return 2"), "{b}");

    // Without ids (an older Claude Code): records naming different worktrees pair none, so the
    // main agent keeps the session folder's answer, and the leftover is gone after it.
    let other = json!({"target": "src/cart.ts", "again": true});
    pre(&home, "s3", Some("a"), None, &wts[0], "read", other.clone());
    pre(&home, "s3", None, None, &repo, "read", other.clone());
    let (main, _) = mcp.call("read", other.clone());
    assert!(main.starts_with("src/cart.ts:1-"), "{main}");
    assert!(main.contains("return 0"), "{main}");
    pre(&home, "s3", Some("b"), None, &wts[1], "read", other.clone());
    let (b, _) = mcp.call("read", other);
    assert!(from(&b, &wts[1]).contains("return 2"), "{b}");

    let (r, wb) = (root(&repo), root(&wts[1]));
    assert_eq!(answered(&home), [&r, &r, &wb, &r, &wb].map(String::as_str));
}

/// Without ids: a record whose input differs from the call's, or another session's, is not
/// used; one with the same session, tool and input is.
#[test]
fn without_ids_a_record_pairs_by_session_tool_and_input() {
    let (_dir, repo, wts, home) = setup("other", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    let mut mcp = Mcp::start(&repo, &home, "s4");
    mcp.call("locate", json!({"query": "Cart"}));
    let input = json!({"target": "src/only.ts"});
    let more = json!({"target": "src/only.ts", "budget": 100});
    pre(&home, "s4", Some("a1"), None, &wts[0], "read", more);
    pre(
        &home,
        "another",
        Some("a1"),
        None,
        &wts[0],
        "read",
        input.clone(),
    );
    let (text, failed) = mcp.call("read", input.clone());
    assert!(failed, "{text}");
    assert!(text.contains("src/only.ts is not a file"), "{text}");
    pre(
        &home,
        "s4",
        Some("a1"),
        None,
        &wts[0],
        "read",
        input.clone(),
    );
    let (text, failed) = mcp.call("read", input.clone());
    assert!(!failed, "{text}");
    assert!(
        from(&text, &wts[0]).contains("export const only = 1;"),
        "{text}"
    );
    // Paired by its input, not by its id: the call counts for no agent's `read` dedup, so the
    // same call again is served in full (decision 0020).
    pre(
        &home,
        "s4",
        Some("a1"),
        None,
        &wts[0],
        "read",
        input.clone(),
    );
    assert_eq!(mcp.call("read", input), (text, false));
}

/// Decision 0020: a subagent in its own worktree, paired by the tool-use id, is sent the
/// source once and then the marker; the main agent and another subagent reading the same
/// lines there are sent the source, since they never got them.
#[test]
fn dedup_follows_the_agent_paired_by_id() {
    let (_dir, repo, wts, home) = setup("dedup", &["agent-a"]);
    let _guard = Guard(home.clone());
    let mut mcp = Mcp::start(&repo, &home, "s6");
    mcp.call("locate", json!({"query": "Cart"}));
    let input = json!({"target": "src/cart.ts"});
    let mut n = 0;
    let mut read = |mcp: &mut Mcp, agent: Option<&str>| {
        n += 1;
        let id = format!("tu{n}");
        pre(
            &home,
            "s6",
            agent,
            Some(&id),
            &wts[0],
            "read",
            input.clone(),
        );
        let (text, failed) = mcp.call_id("read", input.clone(), Some(&id));
        assert!(!failed, "{text}");
        from(&text, &wts[0]).to_string()
    };
    let first = read(&mut mcp, Some("a1"));
    assert!(first.contains("total()"), "{first}");
    let repeat = read(&mut mcp, Some("a1"));
    assert!(
        repeat.ends_with(
            "already served to this session, unchanged; pass again=true to get it anyway"
        ),
        "{repeat}"
    );
    assert_eq!(read(&mut mcp, None), first);
    assert_eq!(read(&mut mcp, Some("a2")), first);
}

/// A call from a worktree of a paused repo is not recorded: it is answered as before.
#[test]
fn a_call_from_a_paused_repo_is_not_moved() {
    let (dir, repo, _, home) = setup("paused", &[]);
    let _guard = Guard(home.clone());
    let (_, paused) = common::repo("caller", "paused-other");
    write(&paused, "src/p.ts", "export const p = 1;\n");
    git(&paused, &["add", "."]);
    git(&paused, &["commit", "-q", "-m", "one"]);
    let out = common::beacon(&dir, &home, &["repo", "add", paused.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let out = common::beacon(&dir, &home, &["repo", "pause", paused.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let mut mcp = Mcp::start(&repo, &home, "s5");
    mcp.call("locate", json!({"query": "Cart"}));
    let input = json!({"query": "Cart"});
    pre(
        &home,
        "s5",
        None,
        Some("tu-p"),
        &paused,
        "locate",
        input.clone(),
    );
    let (text, failed) = mcp.call_id("locate", input, Some("tu-p"));
    assert!(!failed, "{text}");
    assert!(text.starts_with("src/cart.ts:"), "{text}");
    // Audit 14 C1: the record from the paused repo still names the agent, so `read` keeps its
    // dedup there, while the call stays in the MCP process's repo.
    let input = json!({"target": "src/cart.ts:1-3"});
    let mut answers = Vec::new();
    for id in ["tu-r1", "tu-r2"] {
        pre(&home, "s5", None, Some(id), &paused, "read", input.clone());
        let (text, failed) = mcp.call_id("read", input.clone(), Some(id));
        assert!(!failed, "{text}");
        assert!(text.starts_with("src/cart.ts:1-3  ["), "{text}");
        answers.push(text);
    }
    assert!(answers[0].contains("export class Cart"), "{}", answers[0]);
    assert!(
        answers[1].ends_with(
            "already served to this session, unchanged; pass again=true to get it anyway"
        ),
        "{}",
        answers[1]
    );
    let _ = std::fs::remove_dir_all(paused.parent().unwrap());
}

/// After `/clear` the hooks run under the new session id while the MCP process keeps its own;
/// without ids the record of the new id is used through the session-start rows of the same
/// Claude Code process.
#[test]
fn a_record_after_a_clear_is_used() {
    let (_dir, repo, wts, home) = setup("clear", &["entered"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    for (session, source) in [("s6", "startup"), ("s6b", "clear")] {
        let input = json!({"session_id": session, "cwd": repo.to_string_lossy(),
            "hook_event_name": "SessionStart", "source": source});
        common::hook_in(&home, "session-start", &input.to_string(), None, Some(4747));
    }
    let mut mcp = Mcp::start(&repo, &home, "s6");
    mcp.call("locate", json!({"query": "Cart"}));
    let input = json!({"target": "src/only.ts"});
    // The session entered the worktree (Claude Code's EnterWorktree): no agent id.
    pre(&home, "s6b", None, None, &wts[0], "read", input.clone());
    let (text, failed) = mcp.call("read", input);
    assert!(!failed, "{text}");
    assert!(
        from(&text, &wts[0]).contains("export const only = 1;"),
        "{text}"
    );
}

/// Without any hook record, absolute paths in another worktree of the same repo are answered
/// from that worktree, with a line naming its root; for `impact` too. A `read` mixing them
/// with relative targets stays in the caller's worktree (audit 7 K3). A path in another repo is
/// refused as before.
#[test]
fn an_absolute_path_in_another_worktree_is_answered_from_it() {
    let (dir, repo, wts, home) = setup("absolute", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    write(&wts[0], "src/cart.ts", &cart(1));
    write(
        &wts[0],
        "src/uses.ts",
        "import { only } from './only';\nexport const twice = only * 2;\n",
    );
    let mut mcp = Mcp::start(&repo, &home, "s7");
    let only = root(&wts[0]) + "/src/only.ts";

    let (text, failed) = mcp.call("read", json!({"targets": [only.clone()]}));
    assert!(!failed, "{text}");
    assert!(
        from(&text, &wts[0]).contains("export const only = 1;"),
        "{text}"
    );
    // With lines.
    let (text, failed) = mcp.call(
        "read",
        json!({"target": format!("{only}:1-1"), "again": true}),
    );
    assert!(!failed, "{text}");
    assert!(
        from(&text, &wts[0]).contains("export const only = 1;"),
        "{text}"
    );

    let (text, failed) = mcp.call("impact", json!({"target": only.clone()}));
    assert!(!failed, "{text}");
    assert!(from(&text, &wts[0]).contains("src/uses.ts"), "{text}");

    // Mixed with a relative target: nothing moves; the relative one is the caller's own file.
    let (text, _) = mcp.call("read", json!({"targets": [only.clone(), "src/cart.ts"]}));
    assert!(!text.starts_with("repo root:"), "{text}");
    assert!(text.contains("return 0"), "{text}");
    assert!(!text.contains("return 1"), "{text}");

    // A file of the session's own worktree by its absolute path: no root line.
    let own = root(&repo) + "/src/cart.ts";
    let (text, failed) = mcp.call("read", json!({"target": own, "again": true}));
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
    assert_eq!(
        answered(&home),
        [&w, &w, &w, &r, &r, &r].map(String::as_str)
    );
}

/// Audit 38 W2: a Markdown section by an absolute path in another worktree, its heading holding
/// `/` and `//`, is read there as written.
#[test]
fn an_absolute_markdown_path_with_a_heading_in_another_worktree() {
    let (_dir, repo, wts, home) = setup("md-heading", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(
        &wts[0],
        "docs/a.md",
        "# Guide\n\n## Build / Test\n\nrun the checks\n\n## See https://example.org\n\nthe site\n",
    );
    let mut mcp = Mcp::start(&repo, &home, "s9");
    let a = root(&wts[0]) + "/docs/a.md";
    let (text, failed) = mcp.call("read", json!({"target": format!("{a}#Build / Test")}));
    assert!(!failed, "{text}");
    let text = from(&text, &wts[0]);
    assert!(text.starts_with("docs/a.md:3-6  ["), "{text}");
    assert!(text.contains("run the checks"), "{text}");
    assert!(!text.contains("the site"), "{text}");
    let (text, failed) = mcp.call(
        "read",
        json!({"target": format!("{a}#See https://example.org")}),
    );
    assert!(!failed, "{text}");
    assert!(from(&text, &wts[0]).contains("the site"), "{text}");
}

/// Audit 7 K8: a share path is never looked at (that can wait on the network) and moves
/// nothing; this machine's administrative share is read as its drive, as `read` reads it.
#[test]
fn a_share_path_moves_nothing() {
    let (_dir, repo, wts, home) = setup("share", &["agent-a"]);
    let _guard = Guard(home.clone());
    write(&wts[0], "src/only.ts", "export const only = 1;\n");
    let mut mcp = Mcp::start(&repo, &home, "s8");
    let (text, failed) = mcp.call(
        "read",
        json!({"target": "//beacon-no-such-host.invalid/share/src/only.ts"}),
    );
    assert!(failed, "{text}");
    assert!(!text.starts_with("repo root:"), "{text}");
    assert!(text.contains("is outside this worktree"), "{text}");
    if cfg!(windows) {
        let only = root(&wts[0]) + "/src/only.ts";
        let (drive, rest) = only.split_once(":/").unwrap();
        let admin = format!("//localhost/{drive}$/{rest}");
        let (text, failed) = mcp.call("read", json!({"target": admin}));
        assert!(!failed, "{text}");
        assert!(
            from(&text, &wts[0]).contains("export const only = 1;"),
            "{text}"
        );
    }
}
