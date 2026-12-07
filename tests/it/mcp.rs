//! `beacon serve --mcp` driven over stdin and stdout, and `beacon ledger`. Each test uses its
//! own Beacon home and repo, and stops its daemon in a guard.

use crate::common;

use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use common::{Guard, exe, git};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

const CART: &str = "/** A shopping cart. */\nexport class Cart {\n  items: number[] = [];\n\n  /** Sum of the items. */\n  total(): number {\n    return this.items.reduce((a, b) => a + b, 0);\n  }\n}\n";

/// A fresh folder holding `repo/` with a synthetic TypeScript file committed; returns the
/// folder, the repo and the Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("mcp", name);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/cart.ts"), CART).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir.clone(), repo, dir.join("home"))
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    /// `beacon serve --mcp` in `dir`; `session` sets or clears `CLAUDE_CODE_SESSION_ID`.
    fn start(dir: &Path, home: &Path, session: Option<&str>) -> Mcp {
        Mcp::start_with(dir, home, session, None)
    }

    /// As `start`; `project` sets or clears `CLAUDE_PROJECT_DIR`.
    fn start_with(dir: &Path, home: &Path, session: Option<&str>, project: Option<&Path>) -> Mcp {
        Mcp::spawn(dir, home, session, project, None)
    }

    /// As `start`, with `initialize` waiting up to 10 s for the daemon's `offers`
    /// (`BEACON_TEST_OFFERS_WAIT_MS`), for tests that assert its answer on a busy machine.
    fn start_waiting(dir: &Path, home: &Path, session: &str) -> Mcp {
        Mcp::spawn(dir, home, Some(session), None, Some("10000"))
    }

    fn spawn(
        dir: &Path,
        home: &Path,
        session: Option<&str>,
        project: Option<&Path>,
        offers_wait: Option<&str>,
    ) -> Mcp {
        let mut cmd = Command::new(exe());
        if let Some(ms) = offers_wait {
            cmd.env("BEACON_TEST_OFFERS_WAIT_MS", ms);
        }
        cmd.args(["serve", "--mcp"])
            .current_dir(dir)
            .env("BEACON_HOME", home)
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(s) = session {
            cmd.env("CLAUDE_CODE_SESSION_ID", s);
        }
        if let Some(p) = project {
            cmd.env("CLAUDE_PROJECT_DIR", p);
        }
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Mcp {
            child,
            stdin,
            stdout,
        }
    }

    fn send_line(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(self.stdout.read_line(&mut line).unwrap() > 0, "no reply");
        serde_json::from_str(&line).unwrap()
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send_line(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        let reply = self.recv();
        assert_eq!(reply["jsonrpc"], "2.0", "{reply}");
        assert_eq!(reply["id"], json!(id), "{reply}");
        reply
    }

    fn call(&mut self, id: u64, tool: &str, args: Value) -> Value {
        let reply = self.request(id, "tools/call", json!({"name": tool, "arguments": args}));
        reply["result"].clone()
    }

    /// As `call`, first announced by the real pre-tool hook as Claude Code runs it before
    /// `session`'s main agent, working in `cwd`, calls the tool, then forwarded with the same
    /// tool-use id, so the daemon pairs the two (decisions 0044 and 0020: `read` dedup counts
    /// only such calls). The hook only tells a daemon already running.
    fn hooked(
        &mut self,
        id: u64,
        tool: &str,
        args: Value,
        (home, session, cwd): (&Path, &str, &Path),
    ) -> Value {
        let tu = format!("tu-{session}-{id}");
        let input = json!({"session_id": session, "cwd": cwd.to_string_lossy(),
            "hook_event_name": "PreToolUse", "tool_name": format!("mcp__beacon__{tool}"),
            "tool_input": args, "tool_use_id": tu});
        common::hook(home, "pre-tool", &input.to_string(), common::HOOK_WAIT);
        let params =
            json!({"name": tool, "arguments": args, "_meta": {"claudecode/toolUseId": tu}});
        self.request(id, "tools/call", params)["result"].clone()
    }

    fn initialize(&mut self) -> Value {
        let reply = self.request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        self.send_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        reply
    }

    /// Closes stdin and expects the process to exit with status 0.
    fn finish(mut self) {
        drop(self.stdin);
        let mut rest = String::new();
        self.stdout.read_line(&mut rest).unwrap();
        assert_eq!(rest, "", "unexpected output after the last reply");
        assert_eq!(self.child.wait().unwrap().code(), Some(0));
    }
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

fn ledger(dir: &Path, home: &Path) -> String {
    let out = beacon(dir, home, &["ledger"]);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The sessions table rows of `beacon ledger`: (session, calls).
fn sessions(ledger: &str) -> Vec<(String, String)> {
    let start = ledger.find("| session |").expect(ledger);
    ledger[start..]
        .lines()
        .skip(2)
        .take_while(|l| l.starts_with('|'))
        .map(|l| {
            let cells: Vec<&str> = l.trim_matches('|').split('|').map(str::trim).collect();
            (cells[0].to_string(), cells[3].to_string())
        })
        .collect()
}

#[test]
fn a_session_through_the_mcp_process() {
    let (dir, repo, home) = setup("session");
    let _guard = Guard(home.clone());
    let mut mcp = Mcp::start(&repo, &home, Some("test-session-1"));

    // 1. initialize, then the notification gets no reply (the next reply is for id 2).
    let init = mcp.initialize();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["capabilities"], json!({"tools": {}}));
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("locate"), "{instructions}");
    assert_eq!(mcp.request(2, "ping", json!({}))["result"], json!({}));

    // 2. tools/list: exactly locate, read, note, schema, impact, pack and occurrences, within the
    // size cap.
    let list = mcp.request(3, "tools/list", json!({}))["result"].clone();
    let names: Vec<&str> = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "locate",
            "read",
            "note",
            "schema",
            "impact",
            "pack",
            "occurrences"
        ]
    );
    for t in list["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object");
        assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
        for r in t["inputSchema"]["required"]
            .as_array()
            .into_iter()
            .flatten()
        {
            assert!(t["inputSchema"]["properties"][r.as_str().unwrap()].is_object());
        }
    }
    // Each tool is marked to load up front; the mark is metadata the model does not see.
    let mut shown = list.clone();
    for t in shown["tools"].as_array_mut().unwrap() {
        assert_eq!(t["_meta"], json!({"anthropic/alwaysLoad": true}), "{t}");
        t.as_object_mut().unwrap().remove("_meta");
    }
    let size = beacon::budget::tokens(&shown.to_string()) + beacon::budget::tokens(instructions);
    assert!(size <= 700, "{size} tokens");
    assert_eq!(size, beacon::mcp::overhead_tokens());

    // 3. locate, then read the pointer.
    let found = mcp.call(4, "locate", json!({"query": "total"}));
    assert_eq!(found.get("isError"), None, "{found}");
    let pointer = text(&found).lines().next().unwrap().to_string();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    assert_eq!(
        pointer,
        format!("src/cart.ts:6-8  Cart.total(): number  # Sum of the items.  [{hash}]")
    );
    let source = mcp.call(5, "read", json!({"target": pointer}));
    assert_eq!(
        text(&source),
        format!(
            "src/cart.ts:6-8  [{hash}]\n  total(): number {{\n    return this.items.reduce((a, b) => a + b, 0);\n  }}\n"
        )
        .trim_end()
    );

    // 4. A note, saved for the repo.
    let saved = mcp.call(
        10,
        "note",
        json!({"kind": "decision", "text": "Carts sum lazily.", "pointers": ["src/cart.ts"], "module": "cart"}),
    );
    assert_eq!(text(&saved), "saved decision #1 for module cart", "{saved}");

    // 5. Failures, and the process keeps answering.
    let missing = mcp.call(
        6,
        "read",
        json!({"target": "src/nowhere.ts", "symbol": "x"}),
    );
    assert_eq!(missing["isError"], true, "{missing}");
    assert!(!text(&missing).is_empty());
    let unknown = mcp.request(7, "tools/call", json!({"name": "grep", "arguments": {}}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let method = mcp.request(8, "resources/list", json!({}));
    assert_eq!(method["error"]["code"], -32601, "{method}");
    mcp.send_line("{not json");
    let bad = mcp.recv();
    assert_eq!(bad["error"]["code"], -32700, "{bad}");
    assert_eq!(bad["id"], Value::Null);
    mcp.send_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#);
    assert_eq!(mcp.request(9, "ping", json!({}))["result"], json!({}));
    mcp.finish();

    // 6. `beacon note --list` shows the note; the ledger shows the session's four calls, with
    // one for note; the command line's call is no session (decision 0050) and is counted apart
    // from the session's.
    let listed = beacon(&repo, &home, &["note", "--list"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).ends_with(
            "  cart  Carts sum lazily.
"
        ),
        "{listed:?}"
    );
    let out = ledger(&dir, &home);
    assert_eq!(
        sessions(&out),
        [("test-session-1".into(), "4".into())],
        "{out}"
    );
    assert!(out.starts_with("4 calls, "), "{out}");
    // The agents' rows, before the command line's table, whose `note` row looks alike.
    let (agents, _) = out.split_once("command line: 1 calls, ").expect(&out);
    assert!(agents.contains("| read | 2 | 1 |"), "{out}");
    assert!(agents.contains("| note | 1 | 0 |"), "{out}");
    assert!(
        out.trim_end().ends_with(&format!(
            "fixed overhead per session: {} tokens (tool definitions and routing rule)",
            beacon::mcp::overhead_tokens()
        )),
        "{out}"
    );
    assert!(beacon(&repo, &home, &["locate", "Cart"]).status.success());
    let out = ledger(&dir, &home);
    assert_eq!(
        sessions(&out),
        [("test-session-1".into(), "4".into())],
        "{out}"
    );
    assert!(out.starts_with("4 calls, "), "{out}");
    assert!(out.contains("command line: 2 calls, "), "{out}");
}

#[test]
fn read_with_several_targets_through_the_mcp_process() {
    let (dir, repo, home) = setup("targets");
    let _guard = Guard(home.clone());
    let mut mcp = Mcp::start(&repo, &home, Some("test-targets"));
    mcp.initialize();
    // The tool definition and the rule point at `targets`, within the cap.
    let list = mcp.request(2, "tools/list", json!({}))["result"].clone();
    let read = &list["tools"][1];
    assert_eq!(read["name"], "read");
    assert!(read["inputSchema"]["properties"]["targets"].is_object());
    assert!(read["inputSchema"].get("required").is_none());
    assert!(read["description"].as_str().unwrap().contains("several"));
    assert!(beacon::mcp::ROUTING_RULE.contains("`targets`"));
    assert!(beacon::mcp::overhead_tokens() <= 700);

    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    let r = mcp.call(
        3,
        "read",
        json!({"target": "src/cart.ts:2-2", "targets": ["src/cart.ts#Cart.total", "src/gone.ts:1-2"]}),
    );
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(
        text(&r),
        format!(
            "src/cart.ts:2-2  [{hash}]\nexport class Cart {{\n\n\
             src/cart.ts:6-8  [{hash}]\n  total(): number {{\n    return this.items.reduce((a, b) => a + b, 0);\n  }}\n\n\
             src/gone.ts is not a file in this worktree"
        )
    );
    // Neither `target` nor `targets`.
    let r = mcp.call(4, "read", json!({"symbol": "Cart"}));
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(text(&r), "read needs a target or targets");
    mcp.finish();

    // The ledger compares what `read` served with reading the whole files.
    let out = ledger(&dir, &home);
    let served: usize = out
        .lines()
        .find(|l| l.starts_with("| read |"))
        .map(|l| l.split('|').map(str::trim).nth(5).unwrap().parse().unwrap())
        .unwrap();
    let whole = CART.len().div_ceil(4);
    let line = format!(
        "read served {served} tokens; reading the same files whole would be {whole} tokens ("
    );
    assert!(out.contains(&line), "{out}");
}

#[test]
fn read_of_plain_paths_through_the_mcp_process() {
    let (_dir, repo, home) = setup("plain_path");
    let _guard = Guard(home.clone());
    let mut mcp = Mcp::start(&repo, &home, Some("test-plain-path"));
    mcp.initialize();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    let whole = format!("src/cart.ts:1-9  [{hash}]\n{}", CART.trim_end());
    let r = mcp.call(2, "read", json!({"target": "src/cart.ts"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(text(&r), whole);
    let r = mcp.call(
        3,
        "read",
        json!({"targets": ["src/cart.ts:2-2", "src/cart.ts", "src"], "again": true}),
    );
    assert_eq!(
        text(&r),
        format!(
            "src/cart.ts:2-2  [{hash}]\nexport class Cart {{\n\n{whole}\n\nsrc is a folder, not a file"
        )
    );
    let r = mcp.call(4, "read", json!({"target": "src/gone.ts"}));
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(text(&r), "src/gone.ts is not a file in this worktree");
    // Fourth audit M8: an absolute path, as the built-in tools write it, in `target`,
    // `targets` and on the command line.
    let abs = repo
        .join("src")
        .join("cart.ts")
        .to_string_lossy()
        .into_owned();
    let r = mcp.call(5, "read", json!({"target": abs, "again": true}));
    assert_eq!(text(&r), whole, "{r}");
    let r = mcp.call(6, "read", json!({"targets": [abs], "again": true}));
    assert_eq!(text(&r), whole, "{r}");
    mcp.finish();
    let out = beacon(&repo, &home, &["read", &abs]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        whole,
        "{out:?}"
    );
}

/// Decision 0076: a symbol name alone, through the MCP tool and the command line.
#[test]
fn read_of_a_symbol_name_through_the_mcp_process_and_the_command_line() {
    let (_dir, repo, home) = setup("by_name");
    let _guard = Guard(home.clone());
    let mut mcp = Mcp::start(&repo, &home, Some("test-by-name"));
    mcp.initialize();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    let total = format!(
        "src/cart.ts:6-8  Cart.total(): number  # Sum of the items.  [{hash}]\n  total(): number {{\n    return this.items.reduce((a, b) => a + b, 0);\n  }}"
    );
    let r = mcp.call(2, "read", json!({"target": "Cart.total"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(text(&r), total);
    let r = mcp.call(3, "read", json!({"target": "Nowhere"}));
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(
        text(&r),
        "Nowhere is not a file in this worktree\nno symbol is named Nowhere either"
    );
    mcp.finish();
    let out = beacon(&repo, &home, &["read", "total"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        total,
        "{out:?}"
    );
}

#[test]
fn impact_through_the_mcp_process() {
    let (_dir, repo, home) = setup("impact");
    let _guard = Guard(home.clone());
    std::fs::write(
        repo.join("src/cart.test.ts"),
        "import { Cart } from './cart';
test('c', () => new Cart());
",
    )
    .unwrap();
    let mut mcp = Mcp::start(&repo, &home, None);
    mcp.initialize();
    let r = mcp.call(2, "impact", json!({"target": "src/cart.ts"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(
        text(&r),
        "src/cart.ts
imported by 1 file, 1 of them tests:
  src/cart.test.ts
tests to run (1):
  src/cart.test.ts  same name"
    );
    let r = mcp.call(3, "impact", json!({"target": "Nowhere", "budget": 100}));
    assert_eq!(text(&r), "no file or symbol matches Nowhere", "{r}");
    mcp.finish();
}

/// Decision 0079: `occurrences` through the MCP process in each mode, a file the index skips
/// included; paired with the pre-tool hook's record, a call made in another worktree answers
/// there, and the same answer to the same call again is one line for that agent; the ledger
/// counts the calls.
#[test]
fn occurrences_through_the_mcp_process() {
    let (dir, repo, home) = setup("occurrences");
    let _guard = Guard(home.clone());
    common::write(&repo, "notes.txt", "total of the cart\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "notes"]);
    let mut mcp = Mcp::start(&repo, &home, Some("s-occ"));
    mcp.initialize();
    let both = "notes.txt (1)\n1: total of the cart\nsrc/cart.ts (1)\n6: total(): number {";
    let r = mcp.call(2, "occurrences", json!({"text": "total"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(text(&r), both);
    let r = mcp.call(3, "occurrences", json!({"text": "total", "mode": "files"}));
    assert_eq!(text(&r), "notes.txt (1)\nsrc/cart.ts (1)");
    let r = mcp.call(
        4,
        "occurrences",
        json!({"text": "TOTAL", "case": "insensitive", "mode": "count"}),
    );
    assert_eq!(
        text(&r),
        "2 lines in 2 files\nnotes.txt (1)\nsrc/cart.ts (1)"
    );
    let r = mcp.call(5, "occurrences", json!({"text": "(?!x)", "regex": true}));
    assert_eq!(r["isError"], true, "{r}");

    // Another worktree, with an edit only there.
    let wt = dir.join("wt");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt.to_str().unwrap()],
    );
    common::write(&wt, "notes.txt", "no total here\n");
    let root = beacon::git::discover(&wt).unwrap().root;
    let ask = json!({"text": "total", "path": "notes.txt"});
    let there = format!("repo root: {root}\nnotes.txt (1)\n1: no total here");
    let r = mcp.hooked(6, "occurrences", ask.clone(), (&home, "s-occ", &wt));
    assert_eq!(text(&r), there);
    let r = mcp.hooked(7, "occurrences", ask.clone(), (&home, "s-occ", &wt));
    assert_eq!(
        text(&r),
        format!("repo root: {root}\n{}", beacon::served::SAME_ANSWER)
    );
    let mut again = ask.clone();
    again["again"] = json!(true);
    let r = mcp.hooked(8, "occurrences", again, (&home, "s-occ", &wt));
    assert_eq!(text(&r), there);
    mcp.finish();
    let ledger = ledger(&repo, &home);
    assert!(ledger.contains("occurrences"), "{ledger}");
}

#[test]
fn two_processes_get_different_session_ids() {
    let (dir, repo, home) = setup("ids");
    let _guard = Guard(home.clone());
    for _ in 0..2 {
        let mut mcp = Mcp::start(&repo, &home, None);
        mcp.initialize();
        let r = mcp.call(2, "locate", json!({"query": "Cart"}));
        assert_eq!(r.get("isError"), None, "{r}");
        mcp.finish();
    }
    let out = ledger(&dir, &home);
    let ids = sessions(&out);
    assert_eq!(ids.len(), 2, "{out}");
    assert_ne!(ids[0].0, ids[1].0);
    for (id, calls) in &ids {
        assert_eq!(id.len(), 16, "{id}");
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        assert_eq!(calls, "1");
    }
}

#[test]
fn the_schema_tool_from_the_project_dir() {
    let (dir, repo, home) = setup("schema");
    let _guard = Guard(home.clone());
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(
        repo.join("docs/schema.sql"),
        "CREATE TABLE public.carts (
    id bigint NOT NULL
);
",
    )
    .unwrap();
    std::fs::write(
        repo.join(".beacon.toml"),
        "[schema]
source = \"docs/schema.sql\"
",
    )
    .unwrap();
    let hash = &git(&repo, &["hash-object", "docs/schema.sql"])[..7];
    // Started outside the repo: CLAUDE_PROJECT_DIR is the folder sent to the daemon.
    let mut mcp = Mcp::start_with(&dir, &home, None, Some(&repo));
    mcp.initialize();
    let r = mcp.call(2, "schema", json!({"name": "carts"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(
        text(&r),
        format!(
            "docs/schema.sql:1-3  public.carts  [{hash}]
id bigint not null"
        )
    );
    mcp.finish();
    // Without it, the working folder is used: it is not a repo and no listed repo lies below,
    // so the tools are not offered (fourth audit M6).
    let mut mcp = Mcp::start(&dir, &home, None);
    mcp.initialize();
    let r = mcp.request(
        2,
        "tools/call",
        json!({"name": "schema", "arguments": {"name": "carts"}}),
    );
    assert_eq!(
        r["error"]["message"], "Beacon is not serving this repository",
        "{r}"
    );
    mcp.finish();
}

#[test]
fn ledger_without_a_state_file_and_serve_without_mcp() {
    let (dir, _repo, home) = setup("empty");
    assert_eq!(ledger(&dir, &home), "no calls recorded\n");
    let out = beacon(&dir, &home, &["serve"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(!home.join("state.db").exists());
}

const POST: &str =
    "/** A post's title. */\nexport function postTitle(): string {\n  return 'hello';\n}\n";

/// A second repo, `blog/`, beside `repo/` in `dir`, with its own synthetic file committed.
fn blog(dir: &Path) -> PathBuf {
    let blog = dir.join("blog");
    common::init(&blog);
    common::write(&blog, "src/post.ts", POST);
    git(&blog, &["add", "."]);
    git(&blog, &["commit", "-q", "-m", "one"]);
    blog
}

/// Runs the real post-tool hook as Claude Code does after `session` read `file` in `repo`.
fn saw(home: &Path, session: &str, repo: &Path, file: &str) {
    saw_from(
        home,
        session,
        repo,
        &repo.join(file).to_string_lossy(),
        None,
    );
}

/// Runs the real post-tool hook after `session` (or its subagent `agent`), working in `cwd`,
/// read `file` (absolute, or relative to `cwd`).
fn saw_from(home: &Path, session: &str, cwd: &Path, file: &str, agent: Option<&str>) {
    post(
        home,
        session,
        cwd,
        "Read",
        json!({"file_path": file}),
        agent,
    );
}

/// Runs the real post-tool hook after `session` (or its subagent `agent`), working in `cwd`,
/// called `tool` with `input`.
fn post(home: &Path, session: &str, cwd: &Path, tool: &str, input: Value, agent: Option<&str>) {
    let input = json!({"session_id": session, "cwd": cwd.to_string_lossy(),
        "hook_event_name": "PostToolUse", "tool_name": tool, "agent_id": agent,
        "tool_input": input, "tool_response": {}});
    common::hook(home, "post-tool", &input.to_string(), None);
}

/// Runs the real session-start hook for `session` in `cwd`, a hook of the Claude Code process
/// `pid`.
fn started(home: &Path, session: &str, cwd: &Path, source: &str, pid: u32) {
    let input = json!({"session_id": session, "cwd": cwd.to_string_lossy(),
        "hook_event_name": "SessionStart", "source": source});
    common::hook_in(home, "session-start", &input.to_string(), None, Some(pid));
}

/// The first line of an answer from a repo the session's folder is not in (fourth audit M4).
fn root_line(repo: &Path) -> String {
    format!("repo root: {}", beacon::git::identity(repo).unwrap())
}

/// The answer's text after its first line, which names `repo`'s root.
fn from<'a>(r: &'a Value, repo: &Path) -> &'a str {
    let t = text(r);
    let (first, rest) = t.split_once('\n').unwrap_or((t, ""));
    assert_eq!(first, root_line(repo), "{r}");
    rest
}

/// The ledger's rows in order: (session, tool, repo, worktree).
type Row = (String, String, Option<String>, Option<String>);

fn ledger_rows(home: &Path) -> Vec<Row> {
    let conn = rusqlite::Connection::open(home.join("state.db")).unwrap();
    conn.prepare("SELECT session, tool, repo, worktree FROM ledger ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The ledger row a call from `session` to `tool` answered from `repo` gets.
fn row(session: &str, tool: &str, repo: &Path) -> Row {
    (
        session.into(),
        tool.into(),
        Some(beacon::git::identity(&repo.join(".git")).unwrap()),
        Some(beacon::git::identity(repo).unwrap()),
    )
}

/// A session started in a folder that is not a repo (as in a folder holding several repos)
/// works in the repo below that its hooks saw it in.
#[test]
fn a_session_outside_git_answers_from_the_repo_its_hooks_saw() {
    let (dir, repo, home) = setup("follow");
    let _guard = Guard(home.clone());
    saw(&home, "s-follow", &repo, "src/cart.ts");
    let mut mcp = Mcp::start(&dir, &home, Some("s-follow"));
    // The repo is known only per call, so the rule and the tools are offered.
    let init = mcp.initialize();
    assert!(init["result"]["instructions"].is_string(), "{init}");
    let list = mcp.request(2, "tools/list", json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 7);

    let found = mcp.call(3, "locate", json!({"query": "total"}));
    assert_eq!(found.get("isError"), None, "{found}");
    // The first line names the repo the pointers are relative to (fourth audit M4).
    let pointer = from(&found, &repo).lines().next().unwrap().to_string();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    assert_eq!(
        pointer,
        format!("src/cart.ts:6-8  Cart.total(): number  # Sum of the items.  [{hash}]")
    );
    let source = mcp.call(4, "read", json!({"target": pointer}));
    assert_eq!(source.get("isError"), None, "{source}");
    assert!(from(&source, &repo).starts_with(&format!("src/cart.ts:6-8  [{hash}]\n  total()")));
    let saved = mcp.call(
        5,
        "note",
        json!({"kind": "decision", "text": "Carts sum lazily."}),
    );
    assert_eq!(from(&saved, &repo), "saved decision #1", "{saved}");
    // An error names the root too.
    let missing = mcp.call(6, "read", json!({"target": "cart.ts"}));
    assert_eq!(missing["isError"], true, "{missing}");
    assert_eq!(
        from(&missing, &repo),
        "cart.ts is not a file in this worktree"
    );
    mcp.finish();

    assert_eq!(
        ledger_rows(&home),
        [
            row("s-follow", "locate", &repo),
            row("s-follow", "read", &repo),
            row("s-follow", "note", &repo),
            row("s-follow", "read", &repo),
        ]
    );
    // The note went to the repo's branch.
    let listed = beacon(&repo, &home, &["note", "--list"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("Carts sum lazily."),
        "{listed:?}"
    );
}

#[test]
fn each_session_outside_git_gets_the_repo_its_own_hooks_saw() {
    let (dir, repo, home) = setup("sessions");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    saw(&home, "s-cart", &repo, "src/cart.ts");
    saw(&home, "s-blog", &blog, "src/post.ts");
    let mut cart = Mcp::start(&dir, &home, Some("s-cart"));
    let mut posts = Mcp::start(&dir, &home, Some("s-blog"));
    cart.initialize();
    posts.initialize();
    let r = cart.call(2, "locate", json!({"query": "Cart"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    let r = posts.call(2, "locate", json!({"query": "postTitle"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    // Each call follows the session's latest hook row: the cart session moved to the blog.
    saw(&home, "s-cart", &blog, "src/post.ts");
    let r = cart.call(3, "locate", json!({"query": "postTitle"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    cart.finish();
    posts.finish();
    assert_eq!(
        ledger_rows(&home),
        [
            row("s-cart", "locate", &repo),
            row("s-blog", "locate", &blog),
            row("s-cart", "locate", &blog),
        ]
    );
}

/// A session whose listed repo below went away after its start gets a clear error; the follow
/// is promised only to a session whose id came from Claude Code (fourth audit M11).
#[test]
fn a_session_outside_git_without_a_hook_row_gets_a_clear_error() {
    let (dir, repo, home) = setup("unfollowed");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, false)]);
    // The hooks saw this session in a folder that has since moved away.
    saw(&home, "s-gone", &repo, "src/cart.ts");
    let moved = dir.join("moved");
    for (session, second) in [
        (Some("s-none"), unfollowed()),
        (
            None,
            "The session's folder is not in a git repo; start the session inside the repo you \
             work in.",
        ),
        (Some("s-gone"), unfollowed()),
    ] {
        let mut mcp = Mcp::start(&dir, &home, session);
        // Served at the start: a listed repo lies below.
        assert!(mcp.initialize()["result"]["instructions"].is_string());
        std::fs::rename(&repo, &moved).unwrap();
        let r = mcp.call(2, "locate", json!({"query": "Cart"}));
        std::fs::rename(&moved, &repo).unwrap();
        assert_eq!(r["isError"], true, "{r}");
        let t = text(&r);
        assert!(t.starts_with("not inside a git worktree: "), "{t}");
        assert_eq!(t.lines().nth(1).unwrap_or_default(), second, "{t}");
        assert_eq!(t.lines().count(), 2, "{t}");
        mcp.finish();
    }
}

/// Writes the home's repo list: each repo by its common dir, paused or not.
fn list(home: &Path, repos: &[(&Path, bool)]) {
    let mut text = String::new();
    for (repo, paused) in repos {
        let dir = beacon::git::identity(&repo.join(".git")).unwrap();
        text += &format!("[[repo]]\npath = \"{dir}\"\npaused = {paused}\n");
    }
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(home.join("repos.toml"), text).unwrap();
}

/// The first call of a session started in a folder holding one listed repo, before any hook
/// ran, answers from that repo.
#[test]
fn a_session_outside_git_with_one_listed_repo_below_answers_at_once() {
    let (dir, repo, home) = setup("one-listed");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, false)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-one"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "total"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert!(
        from(&r, &repo).starts_with("src/cart.ts:6-8  Cart.total()"),
        "{r}"
    );
    mcp.finish();
    assert_eq!(ledger_rows(&home), [row("s-one", "locate", &repo)]);
}

#[test]
fn a_session_outside_git_with_several_listed_repos_below_is_told_which() {
    let (dir, repo, home) = setup("two-listed");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, false)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-two"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(r["isError"], true, "{r}");
    let lines: Vec<&str> = text(&r).lines().collect();
    assert_eq!(lines.len(), 3, "{r}");
    assert!(lines[0].starts_with("not inside a git worktree: "), "{r}");
    assert_eq!(
        lines[1],
        format!(
            "The folder holds 2 repos Beacon tracks: {}, {}",
            beacon::git::identity(&repo).unwrap(),
            beacon::git::identity(&blog).unwrap()
        )
    );
    assert_eq!(
        lines[2],
        "Read a file of the repo you work in, or search with a path inside it, then call again; \
         Beacon follows that repo."
    );
    mcp.finish();
}

/// Asserts the MCP process offers no rule and no tools, as for a repo Beacon does not serve.
fn not_served(mcp: &mut Mcp) {
    let init = mcp.initialize();
    assert!(init["result"].get("instructions").is_none(), "{init}");
    let list = mcp.request(2, "tools/list", json!({}));
    assert_eq!(list["result"]["tools"], json!([]), "{list}");
    let r = mcp.request(
        3,
        "tools/call",
        json!({"name": "locate", "arguments": {"query": "x"}}),
    );
    assert_eq!(
        r["error"]["message"], "Beacon is not serving this repository",
        "{r}"
    );
}

/// A listed repo beside the folder, not below it, is not guessed, even when its path starts
/// with the folder's: with nothing else to answer from, the MCP process offers no tools.
#[test]
fn a_session_outside_git_ignores_a_listed_repo_outside_its_folder() {
    let (dir, repo, home) = setup("outside");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, false)]);
    let folder = dir.join("rep");
    std::fs::create_dir_all(&folder).unwrap();
    let mut mcp = Mcp::start(&folder, &home, Some("s-outside"));
    not_served(&mut mcp);
    mcp.finish();
}

/// Fourth audit M6: a folder in no repo, with no served listed repo below and no hook row for
/// the session, gets no rule and no tools; a hook row or a served repo below brings them.
#[test]
fn m6_a_folder_outside_git_gets_tools_only_when_beacon_can_answer_there() {
    let (dir, repo, home) = setup("m6");
    let _guard = Guard(home.clone());
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    // An empty folder, and a folder whose repo below is not listed.
    for folder in [&empty, &dir] {
        let mut mcp = Mcp::start(folder, &home, Some("s-m6"));
        not_served(&mut mcp);
        mcp.finish();
    }
    // The hooks followed the session into the repo.
    saw(&home, "s-m6", &repo, "src/cart.ts");
    let mut mcp = Mcp::start(&empty, &home, Some("s-m6"));
    assert!(mcp.initialize()["result"]["instructions"].is_string());
    let r = mcp.call(2, "locate", json!({"query": "total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:6-8"), "{r}");
    mcp.finish();
    // Another session there has no row, and nothing is listed below the empty folder.
    let mut mcp = Mcp::start(&empty, &home, Some("s-other"));
    not_served(&mut mcp);
    mcp.finish();
    // A served listed repo below.
    list(&home, &[(&repo, false)]);
    let mut mcp = Mcp::start(&dir, &home, None);
    assert!(mcp.initialize()["result"]["instructions"].is_string());
    mcp.finish();
}

fn unfollowed() -> &'static str {
    "The session's folder is not in a git repo; Beacon follows the repo the session works in \
     once the session has read or edited a file there, or searched with a path inside it."
}

/// A folder whose only listed repo below is paused is served as the paused repo is: no rule
/// and no tools (M6). A session that was served at its start gets the paused line.
#[test]
fn a_session_outside_git_whose_only_listed_repo_below_is_paused_is_told_so() {
    let (dir, repo, home) = setup("paused-below");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, true)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-paused"));
    not_served(&mut mcp);
    mcp.finish();
    list(&home, &[(&repo, false)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-paused"));
    mcp.initialize();
    list(&home, &[(&repo, true)]);
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert!(
        text(&r).starts_with("Beacon is paused for this repository; run `beacon repo resume "),
        "{r}"
    );
    mcp.finish();
}

/// Fourth audit M11: with only paused repos below, the error promises no follow, which the
/// hooks, skipping paused repos, could never make.
#[test]
fn m11_only_paused_repos_below_promise_no_follow() {
    let (dir, repo, home) = setup("m11");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, true)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-m11"));
    mcp.initialize();
    list(&home, &[(&repo, true), (&blog, true)]);
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(r["isError"], true, "{r}");
    let lines: Vec<&str> = text(&r).lines().collect();
    assert_eq!(
        lines[1..],
        [format!(
            "The folder holds 2 repos Beacon tracks, all paused: {}, {}",
            beacon::git::identity(&repo).unwrap(),
            beacon::git::identity(&blog).unwrap()
        )],
        "{r}"
    );
    mcp.finish();
    // Several served ones and no session id from Claude Code: no follow is promised either.
    list(&home, &[(&repo, false), (&blog, false)]);
    let mut mcp = Mcp::start(&dir, &home, None);
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(
        text(&r).lines().last().unwrap(),
        "Start the session inside the repo you work in.",
        "{r}"
    );
    mcp.finish();
}

/// Fourth audit M4: with one active and one paused repo below, the answer says which repo it
/// came from and which it passed over.
#[test]
fn m4_a_guess_past_a_paused_repo_says_so() {
    let (dir, repo, home) = setup("m4");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, true), (&blog, false)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-m4"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "postTitle"}));
    let t = text(&r);
    assert_eq!(
        t.lines().next().unwrap(),
        format!(
            "{} (the one active repo here; paused: repo)",
            root_line(&blog)
        ),
        "{r}"
    );
    assert!(t.lines().nth(1).unwrap().starts_with("src/post.ts:"), "{r}");
    mcp.finish();
}

/// The repo the hooks saw wins over the one the list would suggest.
#[test]
fn a_session_outside_git_follows_its_hooks_before_the_repo_list() {
    let (dir, repo, home) = setup("hook-wins");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, false)]);
    saw(&home, "s-wins", &blog, "src/post.ts");
    let mut mcp = Mcp::start(&dir, &home, Some("s-wins"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "postTitle"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    // With only the cart listed, the hooks' blog still answers.
    list(&home, &[(&repo, false)]);
    let r = mcp.call(3, "locate", json!({"query": "postTitle"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    mcp.finish();
    assert_eq!(
        ledger_rows(&home),
        [
            row("s-wins", "locate", &blog),
            row("s-wins", "locate", &blog)
        ]
    );
}

/// Subagents share the session id, so the latest hook row may be another worktree's: a session
/// in a repo keeps answering from it.
#[test]
fn a_session_inside_a_repo_keeps_it_whatever_its_hooks_saw() {
    let (dir, repo, home) = setup("inside");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    saw(&home, "s-inside", &blog, "src/post.ts");
    let mut mcp = Mcp::start(&repo, &home, Some("s-inside"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert!(text(&r).starts_with("src/cart.ts:"), "{r}");
    let r = mcp.call(3, "locate", json!({"query": "postTitle"}));
    assert!(!text(&r).contains("src/post.ts"), "{r}");
    mcp.finish();
    assert_eq!(
        ledger_rows(&home),
        [
            row("s-inside", "locate", &repo),
            row("s-inside", "locate", &repo),
        ]
    );
}

#[test]
fn a_paused_repo_found_through_the_hooks_answers_as_paused() {
    let (dir, repo, home) = setup("paused");
    let _guard = Guard(home.clone());
    saw(&home, "s-paused", &repo, "src/cart.ts");
    let out = beacon(&repo, &home, &["repo", "pause", "."]);
    assert!(out.status.success(), "{out:?}");
    let mut mcp = Mcp::start(&dir, &home, Some("s-paused"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert_eq!(
        text(&r),
        "Beacon is paused for this repository; run `beacon repo resume repo` to use it again"
    );
    mcp.finish();
    // As for any paused repo, the call is not one Beacon served: no ledger row.
    assert_eq!(ledger_rows(&home), []);
}

/// Fourth audit M1: in a session whose folder holds several repos, a read or a search of a
/// file in one of them, by absolute or relative path, makes Beacon follow that repo, as the
/// error advises; the hooks find the repo from the path when the folder is in none.
#[test]
fn m1_a_read_from_the_parent_folder_makes_beacon_follow_the_repo() {
    let (dir, repo, home) = setup("m1");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, false)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-m1"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "postTitle"}));
    assert!(
        text(&r).ends_with(
            "\nRead a file of the repo you work in, or search with a path inside it, then call \
             again; Beacon follows that repo."
        ),
        "{r}"
    );
    // The advice, followed: the built-in Read of a file in the blog by its absolute path.
    let post_ts = blog.join("src/post.ts");
    saw_from(&home, "s-m1", &dir, &post_ts.to_string_lossy(), None);
    let r = mcp.call(3, "locate", json!({"query": "postTitle"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    // A path relative to the folder.
    saw_from(&home, "s-m1", &dir, "repo/src/cart.ts", None);
    let r = mcp.call(4, "locate", json!({"query": "total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    // A search with a path.
    let grep = json!({"pattern": "postTitle", "path": "blog/src"});
    post(&home, "s-m1", &dir, "Grep", grep, None);
    let r = mcp.call(5, "locate", json!({"query": "postTitle"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    // A read through the shell.
    let cat = json!({"command": "cat repo/src/cart.ts"});
    post(&home, "s-m1", &dir, "Bash", cat, None);
    let r = mcp.call(6, "locate", json!({"query": "total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    // A file in the folder but in no repo, and a search without a path, record nothing.
    std::fs::write(dir.join("notes.txt"), "x\n").unwrap();
    saw_from(&home, "s-m1", &dir, "notes.txt", None);
    post(&home, "s-m1", &dir, "Grep", json!({"pattern": "x"}), None);
    let r = mcp.call(7, "locate", json!({"query": "total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    mcp.finish();
}

/// Fourth audit M2: a compact in a session whose folder is in no repo still makes the daemon
/// forget what `read` served it.
#[test]
fn m2_a_compact_in_a_folder_outside_git_forgets_what_read_served() {
    let (dir, repo, home) = setup("m2");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, false)]);
    beacon(&repo, &home, &["index"]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-m2"));
    mcp.initialize();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    let served = format!("src/cart.ts:6-8  [{hash}]\n  total()");
    let as_m2 = (home.as_path(), "s-m2", dir.as_path());
    let r = mcp.hooked(2, "read", json!({"target": "src/cart.ts:6-8"}), as_m2);
    assert!(from(&r, &repo).starts_with(&served), "{r}");
    let r = mcp.hooked(3, "read", json!({"target": "src/cart.ts:6-8"}), as_m2);
    assert!(from(&r, &repo).contains("already served"), "{r}");
    started(&home, "s-m2", &dir, "compact", 4100);
    let r = mcp.hooked(4, "read", json!({"target": "src/cart.ts:6-8"}), as_m2);
    assert!(from(&r, &repo).starts_with(&served), "{r}");
    mcp.finish();
}

/// Second look F3: a clear or compact in a session whose folder is in no repo forgets only that
/// session and the sessions its `/clear` chain links to, never another session's ranges, and
/// nothing at all where Beacon does not serve the session (no served repo below, no follow).
#[test]
fn f3_a_clear_outside_git_forgets_only_its_own_chain() {
    let (dir, repo, home) = setup("f3");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, false)]);
    beacon(&repo, &home, &["index"]);
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    let served = format!("src/cart.ts:6-8  [{hash}]\n  total()");
    let target = json!({"target": "src/cart.ts:6-8"});
    // Session `x` works inside the repo and was served the range.
    let mut x = Mcp::start(&repo, &home, Some("x"));
    x.initialize();
    let as_x = (home.as_path(), "x", repo.as_path());
    assert!(text(&x.hooked(2, "read", target.clone(), as_x)).starts_with(&served));
    let x_kept = |x: &mut Mcp, id: u64| {
        let r = x.hooked(id, "read", target.clone(), as_x);
        assert!(text(&r).contains("already served"), "{r}");
    };
    x_kept(&mut x, 3);
    // A compact in a folder Beacon does not serve, of another session and of `x` itself.
    started(&home, "y", &empty, "compact", 501);
    x_kept(&mut x, 4);
    started(&home, "x", &empty, "compact", 502);
    x_kept(&mut x, 5);
    // A session in the folder above the repo, cleared: it and the session before it are
    // forgotten, `x` is not.
    started(&home, "s1", &dir, "startup", 77);
    let mut s1 = Mcp::start(&dir, &home, Some("s1"));
    s1.initialize();
    let as_s1 = (home.as_path(), "s1", dir.as_path());
    let r = s1.hooked(2, "read", target.clone(), as_s1);
    assert!(from(&r, &repo).starts_with(&served), "{r}");
    let r = s1.hooked(3, "read", target.clone(), as_s1);
    assert!(from(&r, &repo).contains("already served"), "{r}");
    started(&home, "s2", &dir, "clear", 77);
    // After the clear the hooks have the new id; the MCP process keeps `s1`.
    let r = s1.hooked(
        4,
        "read",
        target.clone(),
        (home.as_path(), "s2", dir.as_path()),
    );
    assert!(from(&r, &repo).starts_with(&served), "{r}");
    x_kept(&mut x, 6);
    s1.finish();
    x.finish();
}

/// Fourth audit M3: after `/clear` the hooks get a new session id while the MCP process keeps
/// its own. The session-start hook links the new id to the session the same Claude Code
/// process ran before, and the follow takes the new session's rows; another process's clear
/// in the same folder is not linked.
#[test]
fn m3_the_follow_survives_a_clear() {
    let (dir, repo, home) = setup("m3");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, false)]);
    started(&home, "s1", &dir, "startup", 4242);
    saw_from(
        &home,
        "s1",
        &dir,
        &repo.join("src/cart.ts").to_string_lossy(),
        None,
    );
    let mut mcp = Mcp::start(&dir, &home, Some("s1"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "postTitle total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    // The user clears; another Claude Code process clears in the same folder and works in
    // the blog.
    started(&home, "s2", &dir, "clear", 4242);
    started(&home, "t1", &dir, "startup", 5151);
    started(&home, "t2", &dir, "clear", 5151);
    let post_ts = blog.join("src/post.ts");
    saw_from(&home, "t2", &dir, &post_ts.to_string_lossy(), None);
    let r = mcp.call(3, "locate", json!({"query": "postTitle total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    // This session, under its new id, moves to the blog.
    saw_from(&home, "s2", &dir, &post_ts.to_string_lossy(), None);
    let r = mcp.call(4, "locate", json!({"query": "postTitle total"}));
    assert!(from(&r, &blog).starts_with("src/post.ts:"), "{r}");
    mcp.finish();
}

/// Fourth audit M5: the hooks store the subagent's id, and a subagent working in another
/// worktree does not take over the main session.
#[test]
fn m5_a_subagents_worktree_does_not_take_over_the_main_session() {
    let (dir, repo, home) = setup("m5");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    saw(&home, "s-m5", &repo, "src/cart.ts");
    let post_ts = blog.join("src/post.ts");
    saw_from(
        &home,
        "s-m5",
        &blog,
        &post_ts.to_string_lossy(),
        Some("agent-7"),
    );
    let conn = rusqlite::Connection::open(home.join("state.db")).unwrap();
    let agents: Vec<Option<String>> = conn
        .prepare("SELECT agent FROM touch ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(agents, [None, Some("agent-7".to_string())]);
    drop(conn);
    let mut mcp = Mcp::start(&dir, &home, Some("s-m5"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:"), "{r}");
    mcp.finish();
}

/// Run with `cargo test --release --test it mcp:: -- --ignored --nocapture`.
#[test]
#[ignore]
fn start_to_initialize_timing() {
    let (_dir, repo, home) = setup("timing");
    let mut times: Vec<f64> = (0..20)
        .map(|_| {
            let start = Instant::now();
            let mut mcp = Mcp::start(&repo, &home, None);
            mcp.initialize();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            mcp.finish();
            ms
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "start to initialize reply: median {:.1} ms over 20 (min {:.1}, max {:.1})",
        times[10], times[0], times[19]
    );
}

/// B2: a tool call on the kept connection while the daemon is stopping (here: finishing a
/// held request after a shutdown) reconnects, starting a new daemon, instead of failing.
#[test]
fn a_call_while_the_daemon_stops_reconnects() {
    let (_dir, repo, home) = setup("stopping");
    let _guard = Guard(home.clone());
    let mut cmd = Command::new(exe());
    cmd.args(["serve", "--mcp"])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .env("BEACON_TEST_SLEEP", "1")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let mut mcp = Mcp {
        stdin: child.stdin.take().unwrap(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        child,
    };
    mcp.initialize();
    let first = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert!(text(&first).contains("src/cart.ts"), "{first}");
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let old = c.call("ping", Value::Null).unwrap()["pid"]
        .as_u64()
        .unwrap() as u32;

    let mut held = BufReader::new(beacon::ipc::connect(&home).unwrap());
    let line = json!({"id": 1, "method": "test.sleep", "params": {"ms": 2000}});
    writeln!(held.get_mut(), "{line}").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    c.call("shutdown", Value::Null).unwrap();

    let second = mcp.call(3, "locate", json!({"query": "Cart"}));
    assert_eq!(second["isError"], Value::Null, "{second}");
    assert!(text(&second).contains("src/cart.ts"), "{second}");
    // The reconnect waited for the old daemon to exit before starting another.
    assert!(!is_alive(old), "the old daemon {old} still runs");
    let mut rest = String::new();
    let _ = held.read_line(&mut rest);
    mcp.finish();
}

/// B4: an upgrade that replaces the executable under a running MCP process (on Linux the old
/// file is unlinked, and `current_exe` then names a deleted file) does not break its later
/// tool calls: the path read at start now holds the new build, which the reconnect starts.
#[test]
fn a_replaced_executable_does_not_break_the_mcp_process() {
    let (dir, repo, home) = setup("upgrade");
    let _guard = Guard(home.clone());
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let copy = bin.join(format!("beacon{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(exe(), &copy).unwrap();
    let mut child = common::spawn_copy(
        Command::new(&copy)
            .args(["serve", "--mcp"])
            .current_dir(&repo)
            .env("BEACON_HOME", &home)
            // A copy outside `target/`, and the daemon it starts, would check GitHub for a
            // newer release (decision 0057).
            .env("BEACON_UPDATE_URL", "off")
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    );
    let mut mcp = Mcp {
        stdin: child.stdin.take().unwrap(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        child,
    };
    mcp.initialize();
    let first = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert!(text(&first).contains("src/cart.ts"), "{first}");

    // The upgrade: a running executable cannot be deleted on Windows, only renamed.
    if cfg!(windows) {
        std::fs::rename(&copy, bin.join("beacon-old.exe")).unwrap();
    } else {
        std::fs::remove_file(&copy).unwrap();
    }
    std::fs::copy(exe(), &copy).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&copy)
        .unwrap()
        .set_modified(later)
        .unwrap();
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let old = c.call("ping", Value::Null).unwrap()["pid"]
        .as_u64()
        .unwrap() as u32;
    c.call("shutdown", Value::Null).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_alive(old) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }

    let second = mcp.call(3, "locate", json!({"query": "Cart"}));
    assert_eq!(second["isError"], Value::Null, "{second}");
    assert!(text(&second).contains("src/cart.ts"), "{second}");
    mcp.finish();
}

/// Decision 0045: in a session whose folder holds the repos, paths written relative to that
/// folder (`repo/src/cart.ts`) are read relative to the repo the hooks followed, in every form
/// `read` takes, and by `impact` and `locate`'s `module`.
#[test]
fn paths_relative_to_the_session_folder_are_read_in_the_followed_repo() {
    let (dir, repo, home) = setup("parent-follow");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, false)]);
    saw_from(&home, "s-pf", &dir, "repo/src/cart.ts", None);
    let mut mcp = Mcp::start(&dir, &home, Some("s-pf"));
    mcp.initialize();
    let read = |mcp: &mut Mcp, id: u64, target: &str| {
        let r = mcp.call(id, "read", json!({"target": target, "again": true}));
        assert_eq!(r.get("isError"), None, "{target}: {r}");
        from(&r, &repo).to_string()
    };
    for (id, target) in [
        (2, "repo/src/cart.ts"),
        (3, r"repo\src\cart.ts"),
        (4, "./repo/src/cart.ts"),
        (5, r".\repo\src\cart.ts"),
    ] {
        let got = read(&mut mcp, id, target);
        assert!(got.starts_with("src/cart.ts:1-9  ["), "{target}: {got}");
    }
    assert!(read(&mut mcp, 6, "repo/src/cart.ts:1-3").starts_with("src/cart.ts:1-3  ["));
    assert!(read(&mut mcp, 7, "repo/src/cart.ts#total").starts_with("src/cart.ts:6-8  ["));
    let r = mcp.call(
        8,
        "read",
        json!({"targets": ["repo/src/cart.ts:2-2", r"repo\src\cart.ts#total"], "again": true}),
    );
    let got = from(&r, &repo);
    assert!(got.starts_with("src/cart.ts:2-2  ["), "{r}");
    assert!(got.contains("\n\nsrc/cart.ts:6-8  ["), "{r}");

    let r = mcp.call(9, "impact", json!({"target": "repo/src/cart.ts"}));
    assert_eq!(r.get("isError"), None, "{r}");
    let got = from(&r, &repo);
    assert!(!got.contains("repo/src"), "{r}");
    let plain = mcp.call(10, "impact", json!({"target": "src/cart.ts"}));
    assert_eq!(got, from(&plain, &repo), "{r}");

    let r = mcp.call(
        11,
        "locate",
        json!({"query": "total", "module": "repo/src"}),
    );
    let got = from(&r, &repo);
    assert!(got.contains("answered for the folder src"), "{r}");
    assert!(got.contains("src/cart.ts:6-8  Cart.total()"), "{r}");
    mcp.finish();
}

/// Decision 0045: a repo whose own tree has a folder named like the repo keeps a path that
/// exists as given; one that exists only after the repo's folder is still read there.
#[test]
fn a_folder_named_like_the_repo_inside_it_keeps_the_path_as_given() {
    let (dir, repo, home) = setup("parent-same-name");
    let _guard = Guard(home.clone());
    common::write(&repo, "repo/src/cart.ts", "export const inner = 1;\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    saw_from(&home, "s-ps", &dir, "repo/src/cart.ts", None);
    let mut mcp = Mcp::start(&dir, &home, Some("s-ps"));
    mcp.initialize();
    let r = mcp.call(2, "read", json!({"target": "repo/src/cart.ts"}));
    let got = from(&r, &repo);
    assert!(got.starts_with("repo/src/cart.ts:1-1  ["), "{r}");
    assert!(got.contains("inner"), "{r}");
    let r = mcp.call(3, "read", json!({"target": "repo/src/cart.ts#total"}));
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(from(&r, &repo), "no symbol named total in repo/src/cart.ts");
    mcp.finish();
}

/// Decision 0045: with no repo followed and two served repos below the session's folder, a
/// call whose paths all lie in one repo (relative to the folder, or absolute) is answered from
/// it, without making Beacon follow it; paths in both keep the error, which says so.
#[test]
fn with_no_repo_followed_the_call_paths_pick_the_repo() {
    let (dir, repo, home) = setup("parent-pick");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    list(&home, &[(&repo, false), (&blog, false)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-pp"));
    mcp.initialize();
    let r = mcp.call(
        2,
        "read",
        json!({"targets": ["repo/src/cart.ts:1-1", r"repo\src\cart.ts#total"]}),
    );
    let got = from(&r, &repo);
    assert!(got.starts_with("src/cart.ts:1-1  ["), "{r}");
    assert!(got.contains("\n\nsrc/cart.ts:6-8  ["), "{r}");
    let post_ts = blog.join("src/post.ts");
    let r = mcp.call(3, "read", json!({"target": post_ts.to_string_lossy()}));
    assert!(from(&r, &blog).starts_with("src/post.ts:1-4  ["), "{r}");
    let r = mcp.call(4, "impact", json!({"target": "blog/src/post.ts"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert!(!from(&r, &blog).contains("blog/src"), "{r}");
    let r = mcp.call(
        5,
        "locate",
        json!({"query": "postTitle", "module": "blog/src"}),
    );
    assert!(from(&r, &blog).contains("src/post.ts:2-4"), "{r}");

    let r = mcp.call(
        6,
        "read",
        json!({"targets": ["repo/src/cart.ts", "blog/src/post.ts"]}),
    );
    assert_eq!(r["isError"], true, "{r}");
    let lines: Vec<&str> = text(&r).lines().collect();
    assert!(lines[0].starts_with("not inside a git worktree: "), "{r}");
    assert!(lines[1].starts_with("The folder holds 2 repos"), "{r}");
    let (repo_id, blog_id) = (
        beacon::git::identity(&repo).unwrap(),
        beacon::git::identity(&blog).unwrap(),
    );
    assert_eq!(
        lines.last().unwrap(),
        &format!("The call's paths name more than one repo: {repo_id}, {blog_id}"),
        "{r}"
    );
    // A path in no repo leaves the folder's error as it was, and nothing was followed.
    for (id, args) in [
        (7, json!({"query": "total"})),
        (8, json!({"query": "total", "module": "src"})),
    ] {
        let r = mcp.call(id, "locate", args);
        assert_eq!(r["isError"], true, "{r}");
        assert!(text(&r).contains("The folder holds 2 repos"), "{r}");
        assert!(!text(&r).contains("more than one repo"), "{r}");
    }
    mcp.finish();
}

/// Decision 0045 changes nothing for a session inside a repo: a path starting with the repo's
/// folder name is read as given.
#[test]
fn a_session_inside_a_repo_reads_a_path_with_its_folder_name_as_given() {
    let (_dir, repo, home) = setup("parent-inside");
    let _guard = Guard(home.clone());
    let mut mcp = Mcp::start(&repo, &home, Some("s-pi"));
    mcp.initialize();
    let r = mcp.call(2, "read", json!({"target": "repo/src/cart.ts"}));
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(text(&r), "repo/src/cart.ts is not a file in this worktree");
    mcp.finish();
}

/// Decision 0045: with the hooks following one repo, a call whose paths all start with another
/// served repo's folder below the session's folder is answered from that repo, and the follow
/// stays; paths in both repos stay in the followed one, and so does a path that is, as given,
/// a file of the followed repo.
#[test]
fn paths_in_another_repo_than_the_followed_one_are_answered_there() {
    let (dir, repo, home) = setup("parent-beside");
    let _guard = Guard(home.clone());
    let blog = blog(&dir);
    // `blog/lib/copy.ts` is a file of `repo` as given, and `lib/copy.ts` one of `blog`.
    for (root, path, text) in [
        (&repo, "blog/lib/copy.ts", "export const inRepo = 1;\n"),
        (&blog, "lib/copy.ts", "export const inBlog = 1;\n"),
    ] {
        common::write(root, path, text);
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "two"]);
    }
    list(&home, &[(&repo, false), (&blog, false)]);
    saw_from(&home, "s-pb", &dir, "repo/src/cart.ts", None);
    let mut mcp = Mcp::start(&dir, &home, Some("s-pb"));
    mcp.initialize();
    let r = mcp.call(
        2,
        "read",
        json!({"targets": ["blog/src/post.ts:1-1", r"blog\src\post.ts#postTitle"]}),
    );
    let got = from(&r, &blog);
    assert!(got.starts_with("src/post.ts:1-1  ["), "{r}");
    assert!(got.contains("\n\nsrc/post.ts:2-4  ["), "{r}");
    let r = mcp.call(
        3,
        "locate",
        json!({"query": "postTitle", "module": "blog/src"}),
    );
    assert!(from(&r, &blog).contains("src/post.ts:2-4"), "{r}");
    // The follow is unchanged.
    let r = mcp.call(4, "locate", json!({"query": "total"}));
    assert!(from(&r, &repo).starts_with("src/cart.ts:6-8"), "{r}");
    // Paths in both repos: the followed one answers, the other path fails in it.
    let r = mcp.call(
        5,
        "read",
        json!({"targets": ["repo/src/cart.ts", "blog/src/post.ts"]}),
    );
    let got = from(&r, &repo);
    assert!(got.starts_with("src/cart.ts:1-9  ["), "{r}");
    assert!(
        got.ends_with("\n\nblog/src/post.ts is not a file in this worktree"),
        "{r}"
    );
    // A path that is a file of the followed repo as given stays there.
    let r = mcp.call(6, "read", json!({"target": "blog/lib/copy.ts"}));
    let got = from(&r, &repo);
    assert!(got.starts_with("blog/lib/copy.ts:1-1  ["), "{r}");
    assert!(got.contains("inRepo"), "{r}");
    mcp.finish();
}

/// Decision 0045: `pack` with a module's folder written relative to the session's folder
/// answers as with the repo-relative folder.
#[test]
fn pack_takes_a_module_folder_relative_to_the_session_folder() {
    let (dir, repo, home) = setup("parent-pack");
    let _guard = Guard(home.clone());
    common::write(
        &repo,
        ".beacon.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/*\"]\n",
    );
    common::write(
        &repo,
        "src/shop/item.ts",
        "export function price(): number {\n  return 1;\n}\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    saw_from(&home, "s-pk", &dir, "repo/src/shop/item.ts", None);
    let mut mcp = Mcp::start(&dir, &home, Some("s-pk"));
    mcp.initialize();
    let plain = mcp.call(2, "pack", json!({"name": "src/shop"}));
    let plain = from(&plain, &repo).to_string();
    assert!(
        plain.starts_with("no module named src/shop; answered for the module shop\n"),
        "{plain}"
    );
    for (id, name) in [(3, "repo/src/shop"), (4, "./repo/src/shop")] {
        let r = mcp.call(id, "pack", json!({"name": name}));
        assert_eq!(from(&r, &repo), plain, "{name}: {r}");
    }
    mcp.finish();
}

/// The names `tools/list` gives.
fn tool_names(mcp: &mut Mcp) -> Vec<String> {
    let list = mcp.request(2, "tools/list", json!({}));
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

/// `beacon doctor` in `repo`, with a Claude folder of its own; its lines.
fn doctor(dir: &Path, repo: &Path, home: &Path) -> String {
    let claude = dir.join("claude");
    let out = beacon(
        repo,
        home,
        &["doctor", "--claude-dir", &claude.to_string_lossy()],
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Decision 0010: in a repo without modules and without a schema source, the MCP process asks
/// the running daemon at `initialize` and offers neither `pack` nor `schema`, nor their lines
/// of the routing rule; `doctor` says which tools are offered and why the others are not.
#[test]
fn a_repo_without_modules_or_a_schema_gets_five_tools() {
    let (dir, repo, home) = setup("offers-four");
    let _guard = Guard(home.clone());
    assert!(beacon(&repo, &home, &["index"]).status.success());
    let mut mcp = Mcp::start_waiting(&repo, &home, "s-four");
    let init = mcp.initialize();
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert_eq!(instructions, beacon::mcp::instructions(&["schema", "pack"]));
    assert!(!instructions.contains("`pack"), "{instructions}");
    assert!(!instructions.contains("`schema`"), "{instructions}");
    assert_eq!(
        instructions.lines().count(),
        beacon::mcp::ROUTING_RULE.lines().count() - 2
    );
    assert_eq!(
        tool_names(&mut mcp),
        ["locate", "read", "note", "impact", "occurrences"]
    );
    mcp.finish();
    let said = doctor(&dir, &repo, &home);
    assert!(
        said.contains(
            "\nok  tools offered in this repo: locate, read, note, impact, occurrences; left out: schema (no \
             schema source), pack (no module, task pack or contract card)\n"
        ),
        "{said}"
    );
}

/// Decision 0010: a repo with modules and a schema source gets all seven tools and the routing
/// rule byte for byte as before.
#[test]
fn a_repo_with_modules_and_a_schema_gets_seven_tools_and_the_whole_rule() {
    let (dir, repo, home) = setup("offers-six");
    let _guard = Guard(home.clone());
    common::write(
        &repo,
        ".beacon.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/*\"]\n",
    );
    common::write(
        &repo,
        "src/shop/item.ts",
        "export function price(): number {\n  return 1;\n}\n",
    );
    common::write(
        &repo,
        "db/schema.sql",
        "CREATE TABLE items (id integer PRIMARY KEY, price integer NOT NULL);\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    assert!(beacon(&repo, &home, &["index"]).status.success());
    let mut mcp = Mcp::start_waiting(&repo, &home, "s-six");
    let init = mcp.initialize();
    assert_eq!(
        init["result"]["instructions"].as_str().unwrap(),
        beacon::mcp::ROUTING_RULE
    );
    assert_eq!(
        tool_names(&mut mcp),
        [
            "locate",
            "read",
            "note",
            "schema",
            "impact",
            "pack",
            "occurrences"
        ]
    );
    mcp.finish();
    let said = doctor(&dir, &repo, &home);
    assert!(
        said.contains(
            "\nok  tools offered in this repo: locate, read, note, schema, impact, pack, occurrences\n"
        ),
        "{said}"
    );
}

/// Runs a stand-in daemon for a fresh home whose `offers` answers `offers()` (other methods
/// null) and checks that the MCP process offers every tool and the whole rule: with the real
/// wait, or with `long` the 10 s one (`Mcp::start_waiting`), so the answer surely arrives.
fn every_tool_with(name: &str, offers: fn() -> anyhow::Result<Value>, long: bool) {
    let (_dir, repo, home) = setup(name);
    let _guard = Guard(home.clone());
    let h = home.clone();
    let daemon = std::thread::spawn(move || {
        beacon::daemon::run(
            &h,
            Default::default(),
            move |method, _| match method {
                "offers" => offers(),
                _ => Ok(Value::Null),
            },
            || {},
        )
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while Client::connect_existing(&home).unwrap().is_none() {
        assert!(Instant::now() < deadline, "the stand-in did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut mcp = match long {
        true => Mcp::start_waiting(&repo, &home, name),
        false => Mcp::start(&repo, &home, Some(name)),
    };
    let start = Instant::now();
    let init = mcp.initialize();
    let took = start.elapsed();
    if !long {
        assert!(took < Duration::from_secs(2), "initialize took {took:?}");
    }
    assert_eq!(
        init["result"]["instructions"].as_str().unwrap(),
        beacon::mcp::ROUTING_RULE
    );
    assert_eq!(
        tool_names(&mut mcp),
        [
            "locate",
            "read",
            "note",
            "schema",
            "impact",
            "pack",
            "occurrences"
        ]
    );
    mcp.finish();
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    c.call("shutdown", Value::Null).unwrap();
    daemon.join().unwrap().unwrap();
}

/// A daemon that does not answer `offers` within the real wait (300 ms): `initialize` does not
/// wait for it and every tool is offered, with the whole rule.
#[test]
fn a_daemon_that_does_not_answer_in_time_leaves_every_tool() {
    every_tool_with(
        "offers-late",
        || {
            std::thread::sleep(Duration::from_secs(3));
            Ok(json!({"pack": false, "schema": false}))
        },
        false,
    );
}

/// `offers` answering `null` (a worktree never synced) or an error (an older daemon without
/// the method): every tool and the whole rule.
#[test]
fn an_offers_answer_of_null_or_an_error_leaves_every_tool() {
    every_tool_with("offers-null", || Ok(Value::Null), true);
    every_tool_with(
        "offers-error",
        || Err(anyhow::anyhow!("unknown method offers")),
        true,
    );
}

/// Audit 14 C2: a schema committed after the last refresh is found by `offers`, which refreshes
/// when the stored view leaves a tool out, so the session gets `schema`.
#[test]
fn a_schema_added_after_the_last_refresh_is_offered() {
    let (_dir, repo, home) = setup("offers-later");
    let _guard = Guard(home.clone());
    // A daemon whose refresh window is 0 ms, so its refresh does not wait for the window.
    let out = Command::new(exe())
        .arg("index")
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .env("BEACON_REFRESH_MS", "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    common::write(
        &repo,
        "db/schema.sql",
        "CREATE TABLE items (id integer PRIMARY KEY);\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "schema"]);
    let mut mcp = Mcp::start_waiting(&repo, &home, "s-later");
    let init = mcp.initialize();
    assert_eq!(
        init["result"]["instructions"].as_str().unwrap(),
        beacon::mcp::instructions(&["pack"])
    );
    assert_eq!(
        tool_names(&mut mcp),
        ["locate", "read", "note", "schema", "impact", "occurrences"]
    );
    mcp.finish();
}
