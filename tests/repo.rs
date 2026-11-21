//! The repo list and `beacon repo`: paused and ignored repos through the daemon, the hooks and
//! the MCP process, each subcommand through the built binary, and the daemon's caches after a
//! worktree is forgotten or a repo removed. Each test uses its own Beacon home and temp repos.

mod common;

use beacon::client::Client;

use common::{Guard, exe, git, write};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const CART: &str = "export function cartTotal() {\n  return 1;\n}\n";

/// A fresh test folder and its Beacon home.
fn folder(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("beacon-repo-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.join("home");
    (dir, home)
}

/// A repo at `dir/<name>` with `files` committed.
fn repo(dir: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let repo = dir.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    repo
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "600000")
        .output()
        .unwrap()
}

fn ok(dir: &Path, home: &Path, args: &[&str]) -> String {
    let out = beacon(dir, home, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn fails(dir: &Path, home: &Path, args: &[&str]) -> String {
    let out = beacon(dir, home, args);
    assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Worktree roots in the home's index.
fn synced_roots(home: &Path) -> Vec<String> {
    let conn = Connection::open(home.join("index.db")).unwrap();
    conn.prepare("SELECT root FROM worktree ORDER BY root")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn root_of(path: &Path) -> String {
    beacon::git::identity(path).unwrap()
}

const PAUSED: &str = "Beacon is paused for this repository";
const IGNORED: &str = "Beacon does not track this repository";

#[test]
fn paused_and_ignored_repos_get_one_line_and_are_not_synced() {
    let (dir, home) = folder("states");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);

    // Pausing an unlisted repo lists it as paused.
    let out = ok(&shop, &home, &["repo", "pause", "."]);
    assert!(out.contains("is paused"), "{out}");
    for args in [
        vec!["locate", "cartTotal"],
        vec!["read", "src/cart.ts", "cartTotal"],
        vec!["index"],
        vec!["impact", "src/cart.ts"],
        vec!["schema", "orders"],
        vec!["pack"],
        vec!["note", "decision", "x"],
    ] {
        let out = ok(&shop, &home, &args);
        assert_eq!(
            out.trim(),
            "Beacon is paused for this repository; run `beacon repo resume shop` to use it again",
            "{args:?}"
        );
    }
    assert!(synced_roots(&home).is_empty());
    let status = ok(&shop, &home, &["status"]);
    assert!(status.contains("\nstate: paused\n"), "{status}");
    assert!(status.contains("never synced"), "{status}");
    // A paused call writes no ledger row, so the daemon never even opened the state file.
    assert!(!home.join("state.db").exists());

    ok(&shop, &home, &["repo", "resume", "shop"]);
    let out = ok(&shop, &home, &["locate", "cartTotal"]);
    assert!(out.starts_with("src/cart.ts:1-3"), "{out}");
    assert_eq!(synced_roots(&home), vec![root_of(&shop)]);
    assert!(ok(&shop, &home, &["status"]).contains("\nstate: active\n"));

    // With unlisted repos ignored, a repo that is not listed gets the other line.
    let blog = repo(&dir, "blog", &[("src/post.ts", CART)]);
    assert!(ok(&blog, &home, &["status"]).contains("\nstate: unlisted (tracked on use)\n"));
    ok(&dir, &home, &["repo", "unlisted", "ignore"]);
    let out = ok(&blog, &home, &["locate", "cartTotal"]);
    assert!(out.starts_with(IGNORED), "{out}");
    assert!(out.contains("beacon repo add"), "{out}");
    assert_eq!(synced_roots(&home).len(), 1);
    assert!(ok(&blog, &home, &["status"]).contains("\nstate: unlisted (ignored)\n"));
    // The listed repo is still served.
    assert!(ok(&shop, &home, &["locate", "cartTotal"]).starts_with("src/cart.ts"));

    ok(&blog, &home, &["repo", "add"]);
    assert!(ok(&blog, &home, &["locate", "cartTotal"]).starts_with("src/post.ts"));
    assert_eq!(synced_roots(&home).len(), 2);
}

#[test]
fn the_daemon_follows_a_hand_edit_of_the_list() {
    let (dir, home) = folder("hand-edit");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    assert!(ok(&shop, &home, &["locate", "cartTotal"]).starts_with("src/cart.ts"));
    let common = git(
        &shop,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    std::fs::write(
        home.join("repos.toml"),
        format!("# by hand\n[[repo]]\npath = {common:?}\npaused = true\n"),
    )
    .unwrap();
    assert!(ok(&shop, &home, &["locate", "cartTotal"]).starts_with(PAUSED));
}

fn hook(home: &Path, event: &str, input: &Value) -> Output {
    let mut child = Command::new(exe())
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
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    out
}

fn touch_rows(home: &Path) -> i64 {
    let conn = Connection::open(home.join("state.db")).unwrap();
    conn.query_row("SELECT COUNT(*) FROM touch", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn hooks_do_nothing_for_a_paused_repo() {
    let (dir, home) = folder("hooks");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    ok(&shop, &home, &["note", "handoff", "carry on with the cart"]);
    let start = json!({"session_id": "s1", "cwd": shop.to_string_lossy(),
        "hook_event_name": "SessionStart", "source": "startup"});
    let post = json!({"session_id": "s1", "cwd": shop.to_string_lossy(),
        "hook_event_name": "PostToolUse", "tool_name": "Read",
        "tool_input": {"file_path": shop.join("src/cart.ts").to_string_lossy()},
        "tool_response": {}});
    // Served: the handoff comes back and both hooks record a row.
    assert!(
        String::from_utf8_lossy(&hook(&home, "session-start", &start).stdout).contains("carry on")
    );
    hook(&home, "post-tool", &post);
    assert_eq!(touch_rows(&home), 2);

    ok(&shop, &home, &["repo", "pause", "shop"]);
    assert!(hook(&home, "session-start", &start).stdout.is_empty());
    hook(&home, "post-tool", &post);
    assert_eq!(touch_rows(&home), 2);

    ok(&shop, &home, &["repo", "resume", "shop"]);
    hook(&home, "post-tool", &post);
    assert_eq!(touch_rows(&home), 3);
}

/// Starts `beacon serve --mcp` in `dir`, initializes it and lists its tools; returns the
/// `initialize` result and the tool count.
fn mcp_start(dir: &Path, home: &Path) -> (Value, usize) {
    let mut child = Command::new(exe())
        .args(["serve", "--mcp"])
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |id: u64, method: &str| -> Value {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {"protocolVersion": "2025-06-18"}})
        )
        .unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    };
    let init = ask(1, "initialize");
    let tools = ask(2, "tools/list")["tools"].as_array().unwrap().len();
    drop(ask);
    drop(stdin);
    child.wait().unwrap();
    (init, tools)
}

#[test]
fn the_mcp_process_has_no_rule_and_no_tools_for_a_paused_or_ignored_repo() {
    let (dir, home) = folder("mcp");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    let (init, tools) = mcp_start(&shop, &home);
    assert!(init["instructions"].is_string());
    assert!(tools > 0);

    ok(&shop, &home, &["repo", "pause", "shop"]);
    let (init, tools) = mcp_start(&shop, &home);
    assert!(init.get("instructions").is_none(), "{init}");
    assert_eq!(init["serverInfo"]["name"], "beacon");
    assert_eq!(tools, 0);

    ok(&shop, &home, &["repo", "resume", "shop"]);
    let (init, tools) = mcp_start(&shop, &home);
    assert!(init["instructions"].is_string());
    assert!(tools > 0);

    let blog = repo(&dir, "blog", &[("src/post.ts", CART)]);
    ok(&dir, &home, &["repo", "unlisted", "ignore"]);
    let (init, tools) = mcp_start(&blog, &home);
    assert!(init.get("instructions").is_none(), "{init}");
    assert_eq!(tools, 0);
    // The listed repo still gets them.
    assert!(mcp_start(&shop, &home).1 > 0);
}

#[test]
fn add_writes_the_profile_and_the_entry_and_dry_run_writes_nothing() {
    let (dir, home) = folder("add");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    let out = ok(&dir, &home, &["repo", "add", "shop", "--dry-run"]);
    assert!(out.contains("would track shop"), "{out}");
    assert!(out.contains("would write the profile"), "{out}");
    assert!(out.contains("[exclude]"), "{out}");
    assert!(!home.join("profiles").exists());
    assert!(!home.join("repos.toml").exists());
    assert!(synced_roots(&home).is_empty());

    let out = ok(&dir, &home, &["repo", "add", "shop"]);
    assert!(out.contains("profile: proposed and wrote"), "{out}");
    assert!(out.contains("indexed 1 blobs"), "{out}");
    assert!(home.join("profiles/shop.toml").is_file());
    let list = std::fs::read_to_string(home.join("repos.toml")).unwrap();
    assert!(list.contains("paused = false"), "{list}");
    assert_eq!(synced_roots(&home), vec![root_of(&shop)]);

    // Adding again leaves the profile alone.
    let out = ok(&shop, &home, &["repo", "add"]);
    assert!(out.contains("applies; left unchanged"), "{out}");
    let out = ok(&dir, &home, &["repo", "list"]);
    assert!(out.contains("shop  "), "{out}");
    assert!(out.contains("active"), "{out}");
    assert!(out.contains("1 worktrees, 1 files, 1 symbols"), "{out}");
}

#[test]
fn init_lists_the_repo() {
    let (dir, home) = folder("init");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    let claude = dir.join("claude");
    let out = ok(
        &shop,
        &home,
        &[
            "init",
            "--no-install",
            "--claude-dir",
            claude.to_str().unwrap(),
        ],
    );
    assert!(out.contains("profile: proposed and wrote"), "{out}");
    assert!(out.contains("pruned 0 worktrees"), "{out}");
    let list = beacon::registry::load(&home).unwrap();
    assert_eq!(list.repos.len(), 1);
    assert!(!claude.exists());
}

#[test]
fn remove_drops_the_index_and_the_entry_and_keeps_notes_and_profile() {
    let (dir, home) = folder("remove");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    ok(&shop, &home, &["repo", "add"]);
    ok(
        &shop,
        &home,
        &["note", "decision", "carts are summed in cents"],
    );
    let out = ok(&dir, &home, &["repo", "remove", "shop"]);
    assert!(
        out.contains("removed its entry from the repo list"),
        "{out}"
    );
    assert!(out.contains("kept the profile"), "{out}");
    assert!(out.contains("tracked again on the next call"), "{out}");
    assert!(synced_roots(&home).is_empty());
    let conn = Connection::open(home.join("index.db")).unwrap();
    let blobs: i64 = conn
        .query_row("SELECT COUNT(*) FROM blob", [], |r| r.get(0))
        .unwrap();
    assert_eq!(blobs, 0);
    assert!(beacon::registry::load(&home).unwrap().repos.is_empty());
    assert!(home.join("profiles/shop.toml").is_file());
    assert!(ok(&shop, &home, &["note", "--list"]).contains("carts are summed in cents"));

    ok(&shop, &home, &["repo", "add"]);
    let out = ok(&dir, &home, &["repo", "remove", "shop", "--profile"]);
    assert!(out.contains("deleted the profile"), "{out}");
    assert!(!home.join("profiles/shop.toml").exists());
    // An unknown name is an error.
    assert!(fails(&dir, &home, &["repo", "remove", "nothing"]).contains("no repo named nothing"));
}

#[test]
fn worktrees_forget_and_the_caches_after_forget_and_remove() {
    let (dir, home) = folder("worktrees");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    let wt2 = dir.join("wt2");
    git(
        &shop,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    write(&wt2, "src/cart.ts", &format!("\n\n{CART}"));
    git(&wt2, &["commit", "-q", "-am", "two"]);
    let wt3 = dir.join("wt3");
    git(
        &shop,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "three",
            wt3.to_str().unwrap(),
        ],
    );
    let h1 = git(&shop, &["hash-object", "src/cart.ts"])[..7].to_string();
    let h2 = git(&wt2, &["hash-object", "src/cart.ts"])[..7].to_string();

    assert!(ok(&shop, &home, &["locate", "cartTotal"]).contains(&h1));
    assert!(ok(&wt2, &home, &["locate", "cartTotal"]).contains(&h2));
    let out = ok(&dir, &home, &["repo", "worktrees", "shop"]);
    assert!(out.contains(&root_of(&shop)), "{out}");
    assert!(out.contains(&root_of(&wt2)), "{out}");
    assert!(out.contains("1 tracked, 0 uncommitted"), "{out}");
    assert!(
        out.contains("1 more git worktrees are not synced yet"),
        "{out}"
    );

    // Forget the second worktree; the first still answers right, inside the refresh window.
    let out = ok(&dir, &home, &["repo", "forget", wt2.to_str().unwrap()]);
    assert!(out.contains("synced again on the next call"), "{out}");
    assert_eq!(synced_roots(&home), vec![root_of(&shop)]);
    let out = ok(&shop, &home, &["locate", "cartTotal"]);
    assert!(
        out.starts_with("src/cart.ts:1-3") && out.contains(&h1),
        "{out}"
    );
    // The forgotten one is synced afresh on its next call (the window is ten minutes).
    let out = ok(&wt2, &home, &["locate", "cartTotal"]);
    assert!(
        out.starts_with("src/cart.ts:3-5") && out.contains(&h2),
        "{out}"
    );
    assert_eq!(synced_roots(&home).len(), 2);
    assert!(
        fails(&dir, &home, &["repo", "forget", wt3.to_str().unwrap()])
            .contains("not a synced worktree")
    );

    // After a remove, both are synced afresh with their own content.
    ok(&dir, &home, &["repo", "remove", "shop"]);
    let out = ok(&wt2, &home, &["locate", "cartTotal"]);
    assert!(out.contains(&h2), "{out}");
    let out = ok(&shop, &home, &["locate", "cartTotal"]);
    assert!(out.contains(&h1), "{out}");
    let out = ok(&wt2, &home, &["read", "src/cart.ts", "cartTotal"]);
    assert!(
        out.starts_with(&format!("src/cart.ts:3-5  [{h2}]")),
        "{out}"
    );
}

#[test]
fn exclude_edits_the_home_profile_and_keeps_its_comments() {
    let (dir, home) = folder("exclude");
    let _guard = Guard(home.clone());
    let shop = repo(
        &dir,
        "shop",
        &[("src/cart.ts", CART), ("vendor/v.ts", CART)],
    );
    let common = git(
        &shop,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let profile = home.join("profiles/shop.toml");
    write(
        &home,
        "profiles/shop.toml",
        &format!(
            "# my own notes\n[repo]\npath = {common:?}\n\n[exclude]\n# leave the bundles out\nsearch = [\"**/*.min.*\"]\n"
        ),
    );
    let out = ok(&shop, &home, &["repo", "exclude", "shop"]);
    assert!(out.contains("search: **/*.min.*\n"), "{out}");
    assert!(out.contains("never_index: \n"), "{out}");

    let out = ok(
        &shop,
        &home,
        &[
            "repo",
            "exclude",
            "shop",
            "--search",
            "vendor/**",
            "--never",
            "**/*.pem",
        ],
    );
    assert!(out.contains("search: **/*.min.*, vendor/**"), "{out}");
    assert!(out.contains("never_index: **/*.pem"), "{out}");
    let text = std::fs::read_to_string(&profile).unwrap();
    assert!(text.starts_with("# my own notes\n"), "{text}");
    assert!(text.contains("# leave the bundles out\n"), "{text}");
    // The daemon follows the edit: vendor/ is left out of search now.
    assert!(
        ok(&shop, &home, &["locate", "cartTotal"])
            .lines()
            .all(|l| !l.starts_with("vendor/"))
    );

    ok(
        &shop,
        &home,
        &["repo", "exclude", "shop", "--remove", "vendor/**"],
    );
    let text = std::fs::read_to_string(&profile).unwrap();
    assert!(!text.contains("vendor/**"), "{text}");
    assert!(text.contains("# leave the bundles out\n"), "{text}");
    assert!(
        fails(
            &shop,
            &home,
            &["repo", "exclude", "shop", "--remove", "vendor/**"]
        )
        .contains("neither exclude list")
    );

    // A pattern that does not parse is not written.
    let before = std::fs::read_to_string(&profile).unwrap();
    let err = fails(
        &shop,
        &home,
        &["repo", "exclude", "shop", "--search", "a/[b"],
    );
    assert!(err.contains("nothing was written"), "{err}");
    assert_eq!(std::fs::read_to_string(&profile).unwrap(), before);
    let names: Vec<_> = std::fs::read_dir(home.join("profiles"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

#[test]
fn exclude_copies_an_in_repo_profile_and_creates_one_when_none_applies() {
    let (dir, home) = folder("exclude-copy");
    let _guard = Guard(home.clone());
    let in_repo = "# kept in the repo\n[exclude]\nsearch = [\"dist/**\"]\n";
    let shop = repo(
        &dir,
        "shop",
        &[("src/cart.ts", CART), (".beacon.toml", in_repo)],
    );
    let out = ok(
        &shop,
        &home,
        &["repo", "exclude", "shop", "--never", "secrets/**"],
    );
    assert!(out.contains("the in-repo file is unchanged"), "{out}");
    assert_eq!(
        std::fs::read_to_string(shop.join(".beacon.toml")).unwrap(),
        in_repo
    );
    let copy = std::fs::read_to_string(home.join("profiles/shop.toml")).unwrap();
    assert!(copy.starts_with("# kept in the repo\n"), "{copy}");
    assert!(copy.contains("path = "), "{copy}");
    assert!(copy.contains("secrets/**"), "{copy}");
    let status = ok(&shop, &home, &["status"]);
    assert!(status.contains("profiles"), "{status}");

    let blog = repo(&dir, "blog", &[("src/post.ts", CART)]);
    let out = ok(
        &blog,
        &home,
        &["repo", "exclude", ".", "--search", "old/**"],
    );
    assert!(out.contains("no profile applied; proposed one"), "{out}");
    let created = std::fs::read_to_string(home.join("profiles/blog.toml")).unwrap();
    assert!(created.contains("old/**"), "{created}");
    assert!(created.contains("[repo]"), "{created}");
}

#[test]
fn folders_show_each_state() {
    let (dir, home) = folder("folders");
    let _guard = Guard(home.clone());
    let shop = repo(
        &dir,
        "shop",
        &[
            ("src/cart.ts", CART),
            ("src/deep/x.ts", CART),
            ("vendor/v.ts", CART),
            ("secret/key.ts", CART),
            ("mixed/a.ts", CART),
            ("mixed/b.min.js", "x"),
            ("top.ts", CART),
        ],
    );
    for i in 0..=beacon::git::UNTRACKED_FOLDER_LIMIT {
        write(&shop, &format!("big/f{i}.txt"), "x");
    }
    ok(&shop, &home, &["repo", "add"]);
    ok(
        &shop,
        &home,
        &[
            "repo",
            "exclude",
            "shop",
            "--search",
            "vendor/**",
            "--never",
            "secret/**",
        ],
    );
    let out = ok(&shop, &home, &["repo", "folders", "shop"]);
    let lines: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(
        lines,
        vec![
            "big/  0 files  left-out  (left out for size: more than 500 untracked files)",
            "mixed/  2 files  mixed",
            "secret/  1 files  never-indexed",
            "src/  2 files  indexed",
            "vendor/  1 files  search-excluded",
        ],
        "{out}"
    );
    let out = ok(&shop, &home, &["repo", "folders", "shop", "src"]);
    assert!(out.ends_with("/src\ndeep/  1 files  indexed\n"), "{out}");
}

/// Decision 0048, "The switch": `beacon repo read-gate` prints the switch (on without the key),
/// sets it keeping the list's comments, and names the repos whose profile sets their own.
#[test]
fn read_gate_prints_and_sets_the_switch() {
    let (dir, home) = folder("read-gate");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    ok(&shop, &home, &["repo", "add"]);
    let list = home.join("repos.toml");
    let text = std::fs::read_to_string(&list).unwrap();
    std::fs::write(&list, format!("# my list\n{text}")).unwrap();
    let file = list.to_string_lossy().to_string();
    assert_eq!(
        ok(&dir, &home, &["repo", "read-gate"]),
        format!("read gate: on  ({file})\n")
    );
    assert_eq!(
        ok(&dir, &home, &["repo", "read-gate", "off"]),
        format!("read gate: off  ({file})\n")
    );
    let text = std::fs::read_to_string(&list).unwrap();
    assert!(text.starts_with("read_gate = \"off\"\n"), "{text}");
    assert!(text.contains("# my list\n[[repo]]"), "{text}");
    assert!(ok(&dir, &home, &["repo", "read-gate"]).starts_with("read gate: off  ("));
    // A repo whose profile sets its own is named.
    let profile = home.join("profiles/shop.toml");
    let text = std::fs::read_to_string(&profile).unwrap();
    std::fs::write(&profile, format!("{text}\n[hooks]\nread_gate = true\n")).unwrap();
    assert_eq!(
        ok(&dir, &home, &["repo", "read-gate", "on"]),
        format!("read gate: on  ({file})\n  on for shop (its profile's [hooks] read_gate)\n")
    );
    let client = Client::connect_existing(&home).unwrap();
    let listed = client.unwrap().call("repo.list", json!({})).unwrap();
    assert_eq!(listed["read_gate"], json!("on"), "{listed}");
    assert_eq!(listed["repos"][0]["read_gate"], json!(true), "{listed}");
    assert_eq!(
        beacon(&dir, &home, &["repo", "read-gate", "maybe"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn unlisted_prints_and_sets_the_policy() {
    let (dir, home) = folder("unlisted");
    let _guard = Guard(home.clone());
    assert!(ok(&dir, &home, &["repo", "unlisted"]).starts_with("unlisted repos: track"));
    ok(&dir, &home, &["repo", "unlisted", "ignore"]);
    assert!(ok(&dir, &home, &["repo", "unlisted"]).starts_with("unlisted repos: ignore"));
    assert!(
        std::fs::read_to_string(home.join("repos.toml"))
            .unwrap()
            .contains("unlisted = \"ignore\"")
    );
    ok(&dir, &home, &["repo", "unlisted", "track"]);
    assert!(ok(&dir, &home, &["repo", "unlisted"]).starts_with("unlisted repos: track"));
    assert_eq!(
        beacon(&dir, &home, &["repo", "unlisted", "maybe"])
            .status
            .code(),
        Some(2)
    );
}

fn common_of(repo: &Path) -> String {
    git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
}

#[test]
fn a_repo_name_wins_over_a_folder_of_the_same_name() {
    use beacon::registry::State;
    let (dir, home) = folder("name-first");
    let _guard = Guard(home.clone());
    let shop = repo(
        &dir,
        "shop",
        &[("src/cart.ts", CART), ("docs/guide.md", "# Guide\n")],
    );
    let docs = repo(&dir, "docs", &[("src/post.ts", CART)]);
    ok(&shop, &home, &["repo", "add"]);
    ok(&docs, &home, &["repo", "add"]);
    let state = |r: &Path| beacon::registry::load(&home).unwrap().state(&common_of(r));

    // Inside shop, which has a docs/ folder, `docs` is the repo named docs.
    let out = ok(&shop, &home, &["repo", "pause", "docs"]);
    assert!(out.starts_with("docs ("), "{out}");
    assert_eq!(state(&docs), State::Paused);
    assert_eq!(state(&shop), State::Active);
    let out = ok(
        &shop,
        &home,
        &["repo", "exclude", "docs", "--search", "old/**"],
    );
    assert!(out.starts_with("docs ("), "{out}");
    let docs_profile = std::fs::read_to_string(home.join("profiles/docs.toml")).unwrap();
    assert!(docs_profile.contains("old/**"), "{docs_profile}");
    let shop_profile = std::fs::read_to_string(home.join("profiles/shop.toml")).unwrap();
    assert!(!shop_profile.contains("old/**"), "{shop_profile}");

    // A path that is no repo's name is still a path: `.`, `./docs` and `src` mean shop.
    ok(&shop, &home, &["repo", "pause", "./docs"]);
    assert_eq!(state(&shop), State::Paused);
    ok(&shop, &home, &["repo", "resume", "."]);
    assert_eq!(state(&shop), State::Active);
    ok(&shop, &home, &["repo", "pause", "src"]);
    assert_eq!(state(&shop), State::Paused);
    ok(&shop, &home, &["repo", "resume", "src"]);

    let out = ok(&shop, &home, &["repo", "remove", "docs"]);
    assert!(out.starts_with("removed docs ("), "{out}");
    assert_eq!(state(&docs), State::Unlisted);
    assert_eq!(state(&shop), State::Active);
}

#[test]
fn remove_keeps_a_profile_that_applies_by_folder_name_only() {
    let (dir, home) = folder("remove-by-name");
    let _guard = Guard(home.clone());
    let a = repo(&dir.join("a"), "shop", &[("src/cart.ts", CART)]);
    let b = repo(&dir.join("b"), "shop", &[("src/cart.ts", CART)]);
    // One home profile with no [repo] path: it applies to both repos named shop.
    write(
        &home,
        "profiles/shop.toml",
        "[exclude]\nsearch = [\"old/**\"]\n",
    );
    ok(&a, &home, &["repo", "add"]);
    ok(&b, &home, &["repo", "add"]);
    let out = ok(&dir, &home, &["repo", "remove", "a/shop", "--profile"]);
    assert!(out.contains("kept the profile"), "{out}");
    assert!(out.contains("[repo] path"), "{out}");
    assert!(home.join("profiles/shop.toml").is_file());

    // A profile whose [repo] path is the removed repo's is deleted.
    let common = common_of(&b);
    write(
        &home,
        "profiles/shop.toml",
        &format!("[repo]\npath = {common:?}\n"),
    );
    let out = ok(&dir, &home, &["repo", "remove", "b/shop", "--profile"]);
    assert!(out.contains("deleted the profile"), "{out}");
    assert!(!home.join("profiles/shop.toml").exists());
}

#[test]
fn the_policy_and_pauses_written_at_once_all_land() {
    let (dir, home) = folder("list-race");
    let _guard = Guard(home.clone());
    let shop = repo(&dir, "shop", &[("src/cart.ts", CART)]);
    ok(&shop, &home, &["repo", "add"]);
    let common = common_of(&shop);
    let mut threads = Vec::new();
    for t in 0..8 {
        let home = home.clone();
        let common = common.clone();
        threads.push(std::thread::spawn(move || {
            let mut c = Client::connect_existing(&home).unwrap().unwrap();
            let mut errors = Vec::new();
            for i in 0..200 {
                let (method, params) = if t % 2 == 0 {
                    let policy = if i % 2 == 0 { "ignore" } else { "track" };
                    ("repo.unlisted", json!({"policy": policy}))
                } else {
                    let m = if i % 2 == 0 {
                        "repo.pause"
                    } else {
                        "repo.resume"
                    };
                    (m, json!({"repo": common}))
                };
                if let Err(e) = c.call(method, params) {
                    errors.push(format!("{method}: {e:#}"));
                }
            }
            errors
        }));
    }
    let errors: Vec<String> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // Each thread ended on its last write: track, and resumed.
    let list = beacon::registry::load(&home).unwrap();
    assert_eq!(list.unlisted, beacon::registry::Policy::Track);
    assert_eq!(list.state(&common), beacon::registry::State::Active);
}
