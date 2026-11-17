//! `beacon serve --mcp` driven over stdin and stdout, and `beacon ledger`. Each test uses its
//! own Beacon home and repo, and stops its daemon in a guard.

mod common;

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
        let mut cmd = Command::new(exe());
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

    // 2. tools/list: exactly locate, read, note, schema, impact and pack, within the size cap.
    let list = mcp.request(3, "tools/list", json!({}))["result"].clone();
    let names: Vec<&str> = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["locate", "read", "note", "schema", "impact", "pack"]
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
    // one for note, then a cli session.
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
        [
            ("cli".into(), "1".into()),
            ("test-session-1".into(), "4".into())
        ],
        "{out}"
    );
    assert!(out.starts_with("5 calls, "), "{out}");
    assert!(out.contains("| read | 2 | 1 |"), "{out}");
    assert!(out.contains("| note | 2 | 0 |"), "{out}");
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
        [
            ("cli".into(), "2".into()),
            ("test-session-1".into(), "4".into())
        ],
        "{out}"
    );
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
    mcp.finish();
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
    // Without it, the working folder is used, and it is not a repo.
    let mut mcp = Mcp::start(&dir, &home, None);
    mcp.initialize();
    let r = mcp.call(2, "schema", json!({"name": "carts"}));
    assert_eq!(r["isError"], true, "{r}");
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
    let input = json!({"session_id": session, "cwd": repo.to_string_lossy(),
        "hook_event_name": "PostToolUse", "tool_name": "Read",
        "tool_input": {"file_path": repo.join(file).to_string_lossy()},
        "tool_response": {}});
    common::hook(home, "post-tool", &input.to_string(), None);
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
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 6);

    let found = mcp.call(3, "locate", json!({"query": "total"}));
    assert_eq!(found.get("isError"), None, "{found}");
    let pointer = text(&found).lines().next().unwrap().to_string();
    let hash = &git(&repo, &["hash-object", "src/cart.ts"])[..7];
    assert_eq!(
        pointer,
        format!("src/cart.ts:6-8  Cart.total(): number  # Sum of the items.  [{hash}]")
    );
    let source = mcp.call(4, "read", json!({"target": pointer}));
    assert_eq!(source.get("isError"), None, "{source}");
    assert!(text(&source).starts_with(&format!("src/cart.ts:6-8  [{hash}]\n  total()")));
    let saved = mcp.call(
        5,
        "note",
        json!({"kind": "decision", "text": "Carts sum lazily."}),
    );
    assert_eq!(text(&saved), "saved decision #1", "{saved}");
    mcp.finish();

    assert_eq!(
        ledger_rows(&home),
        [
            row("s-follow", "locate", &repo),
            row("s-follow", "read", &repo),
            row("s-follow", "note", &repo),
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
    assert!(text(&r).starts_with("src/cart.ts:"), "{r}");
    let r = posts.call(2, "locate", json!({"query": "postTitle"}));
    assert!(text(&r).starts_with("src/post.ts:"), "{r}");
    // Each call follows the session's latest hook row: the cart session moved to the blog.
    saw(&home, "s-cart", &blog, "src/post.ts");
    let r = cart.call(3, "locate", json!({"query": "postTitle"}));
    assert!(text(&r).starts_with("src/post.ts:"), "{r}");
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

#[test]
fn a_session_outside_git_without_a_hook_row_gets_a_clear_error() {
    let (dir, repo, home) = setup("unfollowed");
    let _guard = Guard(home.clone());
    // The hooks saw this session in a folder that has since moved away.
    saw(&home, "s-gone", &repo, "src/cart.ts");
    std::fs::rename(&repo, dir.join("moved")).unwrap();
    for session in [Some("s-none"), None, Some("s-gone")] {
        let mut mcp = Mcp::start(&dir, &home, session);
        mcp.initialize();
        let r = mcp.call(2, "locate", json!({"query": "Cart"}));
        assert_eq!(r["isError"], true, "{r}");
        let t = text(&r);
        assert!(t.starts_with("not inside a git worktree: "), "{t}");
        let second = t.lines().nth(1).unwrap_or_default();
        assert_eq!(
            second,
            "The session's folder is not in a git repo; Beacon follows the repo the session \
             works in once the session has read, searched or edited a file there.",
            "{t}"
        );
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
    assert!(text(&r).starts_with("src/cart.ts:6-8  Cart.total()"), "{r}");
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
        "Read or search any file in the repo you work in, then call again; Beacon follows that repo."
    );
    mcp.finish();
}

/// A listed repo beside the folder, not below it, is not guessed, even when its path starts
/// with the folder's.
#[test]
fn a_session_outside_git_ignores_a_listed_repo_outside_its_folder() {
    let (dir, repo, home) = setup("outside");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, false)]);
    let folder = dir.join("rep");
    std::fs::create_dir_all(&folder).unwrap();
    let mut mcp = Mcp::start(&folder, &home, Some("s-outside"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(r["isError"], true, "{r}");
    let t = text(&r);
    assert!(t.starts_with("not inside a git worktree: "), "{t}");
    assert!(t.ends_with(&format!("\n{}", unfollowed())), "{t}");
    mcp.finish();
}

fn unfollowed() -> &'static str {
    "The session's folder is not in a git repo; Beacon follows the repo the session works in \
     once the session has read, searched or edited a file there."
}

#[test]
fn a_session_outside_git_whose_only_listed_repo_below_is_paused_is_told_so() {
    let (dir, repo, home) = setup("paused-below");
    let _guard = Guard(home.clone());
    list(&home, &[(&repo, true)]);
    let mut mcp = Mcp::start(&dir, &home, Some("s-paused"));
    mcp.initialize();
    let r = mcp.call(2, "locate", json!({"query": "Cart"}));
    assert_eq!(r.get("isError"), None, "{r}");
    assert!(
        text(&r).starts_with("Beacon is paused for this repository; run `beacon repo resume "),
        "{r}"
    );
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
    assert!(text(&r).starts_with("src/post.ts:"), "{r}");
    // With only the cart listed, the hooks' blog still answers.
    list(&home, &[(&repo, false)]);
    let r = mcp.call(3, "locate", json!({"query": "postTitle"}));
    assert!(text(&r).starts_with("src/post.ts:"), "{r}");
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

/// Run with `cargo test --release --test mcp -- --ignored --nocapture`.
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
