//! The `--json` answers of the JSON contract v1 (decision 0050): `status`, `impact --changed`,
//! `note --list` and `ledger` through the built binary, on synthetic repos with their own
//! Beacon homes; each test stops its daemon in a guard. `run --json` is in tests/it/run.rs.

use crate::common;

use common::{Guard, beacon, exe, git, write};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PROFILE: &str = "[tests]\ncommand = \"pnpm exec vitest run {files}\"\n";

const MONEY: &str = "export function format(x: number): string {
  return String(x);
}

export function parse(s: string): number {
  return Number(s);
}

export class Wallet {
  total(): number {
    return 0;
  }
}
";

fn project() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/money.ts", MONEY),
        (
            "src/cart.ts",
            "import { format } from './money';\nexport const show = () => format(1);\n",
        ),
        (
            "src/money.test.ts",
            "import { parse } from './money';\ntest('p', () => parse('2'));\n",
        ),
        ("src/old.ts", "export const old = 1;\n"),
        ("README.md", "# Shop\n"),
    ]
}

/// A fresh folder holding `repo/` with `files` committed, and the Beacon home with the repo's
/// profile; returns the folder, the repo and the home.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("json", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    write(&home, "profiles/repo.toml", PROFILE);
    (dir, repo, home)
}

/// `beacon <args>` in `dir`: its exit code and the one JSON object it printed, on one line.
fn answer(dir: &Path, home: &Path, args: &[&str]) -> (i32, Value) {
    answer_with(dir, home, args, &[])
}

fn answer_with(dir: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
    let out = Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.lines().count(), 1, "{args:?}: {out:?}");
    let v: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    assert_eq!(v["v"], 1, "{v}");
    (out.status.code().unwrap(), v)
}

/// The error code of an answer that exited 1.
fn error_code((code, v): (i32, Value)) -> String {
    assert_eq!(code, 1, "{v}");
    assert!(v["error"]["message"].as_str().is_some(), "{v}");
    v["error"]["code"].as_str().unwrap().to_string()
}

/// The repo's common dir as Beacon names it.
fn common_dir(repo: &Path) -> String {
    beacon::git::identity(&repo.join(".git")).unwrap()
}

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

/// Whether `t` is an ISO 8601 UTC time with seconds: `2026-11-21T08:10:00Z`.
fn is_time(t: &Value) -> bool {
    t.as_str().is_some_and(|t| {
        t.len() == 20 && t.ends_with('Z') && t.as_bytes()[10] == b'T' && t.as_bytes()[4] == b'-'
    })
}

#[test]
fn status_names_the_build_the_daemon_and_the_repo_state() {
    let (dir, repo, home) = setup("status", &project());
    let _guard = Guard(home.clone());
    // Outside any repo: the daemon this call started, no repo.
    let (code, v) = answer(&dir, &home, &["status", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(keys(&v), ["v", "version", "build", "daemon", "repo"]);
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    let version = String::from_utf8(beacon(&dir, &home, &["--version"]).stdout).unwrap();
    let build = v["build"].as_str().unwrap();
    assert!(!build.is_empty());
    assert_eq!(
        version.trim(),
        format!("beacon {} ({build})", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(v["daemon"], "started");
    assert_eq!(v["repo"], Value::Null);

    // An unlisted repo is served by default: it is indexed, and says when.
    let (code, v) = answer(&repo, &home, &["status", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["daemon"], "running");
    assert_eq!(keys(&v["repo"]), ["name", "state", "indexed_at"]);
    assert_eq!(v["repo"]["name"], "repo");
    assert_eq!(v["repo"]["state"], "unlisted");
    assert!(is_time(&v["repo"]["indexed_at"]), "{v}");

    let list = |text: &str| write(&home, "repos.toml", text);
    let entry = format!("[[repo]]\npath = \"{}\"\n", common_dir(&repo));
    list(&entry);
    let (_, v) = answer(&repo, &home, &["status", "--json"]);
    assert_eq!(v["repo"]["state"], "active", "{v}");
    assert!(is_time(&v["repo"]["indexed_at"]), "{v}");
    list(&format!("{entry}paused = true\n"));
    let (code, v) = answer(&repo, &home, &["status", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["repo"]["state"], "paused", "{v}");
    assert_eq!(v["repo"]["indexed_at"], Value::Null);
    list("unlisted = \"ignore\"\n");
    let (code, v) = answer(&repo, &home, &["status", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["repo"]["state"], "ignored", "{v}");
    assert_eq!(v["repo"]["indexed_at"], Value::Null);

    // A list that does not parse still answers the build and the daemon; the repo is read with
    // the default list, as the MCP process reads it, and the daemon, which refuses to answer
    // from that list, gives no time (tenth audit J5).
    list("[[repo\n");
    let (code, v) = answer(&repo, &home, &["status", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(keys(&v), ["v", "version", "build", "daemon", "repo"]);
    assert_eq!(v["build"], build);
    assert_eq!(v["daemon"], "running");
    assert_eq!(v["repo"]["name"], "repo");
    assert_eq!(v["repo"]["state"], "unlisted", "{v}");
    assert_eq!(v["repo"]["indexed_at"], Value::Null);
}

/// Bad arguments that are not Unicode are still one `invalid` answer, not a panic (tenth audit
/// J4).
#[test]
fn a_bad_argument_that_is_not_unicode_is_invalid() {
    let (dir, home) = common::folder("json", "unicode");
    #[cfg(unix)]
    let bad = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let bad = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    let out = Command::new(exe())
        .args(["note", "--list", "--branch"])
        .arg(&bad)
        .arg("--json")
        .current_dir(&dir)
        .env("BEACON_HOME", &home)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.lines().count(), 1, "{out:?}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(error_code((out.status.code().unwrap(), v)), "invalid");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The whole answer for a change of every kind against `HEAD`, pinned: a changed function, a
/// changed method, an added function using another, a removed one (`uses: null`), a file
/// moved unchanged (a rename) and a changed Markdown file.
#[test]
fn impact_changed_json_pinned_for_every_kind_of_change() {
    let (_dir, repo, home) = setup("impact", &project());
    let _guard = Guard(home.clone());
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    let head = git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        v,
        json!({
            "v": 1, "repo": "repo", "worktree": beacon::git::identity(&repo).unwrap(),
            "head": head, "base": head, "files": [], "symbols": [], "tests": [], "run": [],
            "truncated": false
        })
    );

    write(
        &repo,
        "src/money.ts",
        "export function format(x: number): string {
  return String(x) + '!';
}

export function round(x: number): number {
  return Number(format(x));
}

export class Wallet {
  total(): number {
    return 1;
  }
}
",
    );
    std::fs::rename(repo.join("src/old.ts"), repo.join("src/renamed.ts")).unwrap();
    write(&repo, "README.md", "# Shop\n\nMore.\n");
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    let signature = |s: &str| s.to_string();
    assert_eq!(
        v,
        json!({
            "v": 1,
            "repo": "repo",
            "worktree": beacon::git::identity(&repo).unwrap(),
            "head": head,
            "base": head,
            "files": [
                {"path": "README.md", "status": "modified"},
                {"path": "src/money.ts", "status": "modified"},
                {"path": "src/renamed.ts", "status": "renamed", "from": "src/old.ts"}
            ],
            "symbols": [
                {
                    "path": "src/money.ts", "name": "format", "kind": "function",
                    "change": "modified", "lines": [1, 3],
                    "signature": signature("export function format(x: number): string"),
                    "signature_changed": false, "uses": [],
                    "users": [
                        {"path": "src/cart.ts", "name": "show", "lines": [2, 2]},
                        {"path": "src/money.ts", "name": "round", "lines": [5, 7]}
                    ],
                    "users_truncated": false, "tests": ["src/money.test.ts"]
                },
                {
                    "path": "src/money.ts", "name": "round", "kind": "function",
                    "change": "added", "lines": [5, 7],
                    "signature": signature("export function round(x: number): number"),
                    "signature_changed": null,
                    "uses": [{"path": "src/money.ts", "name": "format"}],
                    "users": [], "users_truncated": false, "tests": ["src/money.test.ts"]
                },
                {
                    "path": "src/money.ts", "name": "Wallet.total", "kind": "method",
                    "change": "modified", "lines": [10, 12],
                    "signature": signature("total(): number"),
                    "signature_changed": false, "uses": [], "users": [],
                    "users_truncated": false, "tests": ["src/money.test.ts"]
                },
                {
                    "path": "src/money.ts", "name": "parse", "kind": "function",
                    "change": "removed", "lines": null,
                    "signature": signature("export function parse(s: string): number"),
                    "signature_changed": null, "uses": null, "users": [],
                    "users_truncated": false, "tests": []
                },
                {
                    "path": "src/old.ts", "name": "old", "kind": "const",
                    "change": "removed", "lines": null,
                    "signature": signature("export const old = 1;"),
                    "signature_changed": null, "uses": null, "users": [],
                    "users_truncated": false, "tests": []
                },
                {
                    "path": "src/renamed.ts", "name": "old", "kind": "const",
                    "change": "added", "lines": [1, 1],
                    "signature": signature("export const old = 1;"),
                    "signature_changed": null, "uses": [], "users": [],
                    "users_truncated": false, "tests": []
                }
            ],
            "tests": ["src/money.test.ts"],
            "run": ["pnpm exec vitest run src/money.test.ts"],
            "truncated": false
        })
    );

    // The text answer comes from the same computation and reads as before.
    let text = String::from_utf8(beacon(&repo, &home, &["impact", "--changed"]).stdout).unwrap();
    assert!(
        text.starts_with("4 files changed against HEAD: 2 symbols changed, 2 added, 2 removed\n"),
        "{text}"
    );
}

/// `--base`: what was committed since the base, staged, changed and left untracked, against
/// the base's tree; without it, against `HEAD`. A revision that names no commit is `bad_base`.
#[test]
fn impact_changed_against_a_base_takes_commits_staged_uncommitted_and_untracked() {
    let (_dir, repo, home) = setup("base", &project());
    let _guard = Guard(home.clone());
    let base = git(&repo, &["rev-parse", "HEAD"]);
    write(
        &repo,
        "src/cart.ts",
        "import { format } from './money';\nexport const show = () => format(2);\n",
    );
    git(&repo, &["commit", "-q", "-am", "two"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    write(
        &repo,
        "src/money.ts",
        &MONEY.replace("String(x)", "String(x) + '?'"),
    );
    git(&repo, &["add", "src/money.ts"]);
    write(&repo, "src/old.ts", "export const old = 2;\n");
    write(&repo, "src/extra.ts", "export const extra = 3;\n");

    let paths = |v: &Value| -> Vec<(String, String)> {
        v["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["path"].as_str().unwrap().to_string(),
                    f["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let pair = |p: &str, s: &str| (p.to_string(), s.to_string());
    let (code, v) = answer(
        &repo,
        &home,
        &["impact", "--changed", "--base", &base[..10], "--json"],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        (v["head"].as_str(), v["base"].as_str()),
        (Some(&*head), Some(&*base))
    );
    assert_eq!(
        paths(&v),
        [
            pair("src/cart.ts", "modified"),
            pair("src/extra.ts", "added"),
            pair("src/money.ts", "modified"),
            pair("src/old.ts", "modified")
        ]
    );
    let changed: Vec<(&str, &str)> = v["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["change"].as_str().unwrap()))
        .collect();
    assert_eq!(
        changed,
        [
            ("show", "modified"),
            ("extra", "added"),
            ("format", "modified"),
            ("old", "modified")
        ]
    );
    // Any revision git resolves, as `HEAD~1`.
    let (_, by_name) = answer(
        &repo,
        &home,
        &["impact", "--changed", "--base", "HEAD~1", "--json"],
    );
    assert_eq!(by_name["files"], v["files"]);

    let (_, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(
        (v["head"].as_str(), v["base"].as_str()),
        (Some(&*head), Some(&*head))
    );
    assert_eq!(
        paths(&v),
        [
            pair("src/extra.ts", "added"),
            pair("src/money.ts", "modified"),
            pair("src/old.ts", "modified")
        ]
    );
    // The text names the base.
    let text = String::from_utf8(
        beacon(&repo, &home, &["impact", "--changed", "--base", "HEAD~1"]).stdout,
    )
    .unwrap();
    assert!(
        text.starts_with("4 files changed against HEAD~1: "),
        "{text}"
    );

    for rev in [
        "no-such-rev",
        "HEAD:src",
        "0000000000000000000000000000000000000000",
    ] {
        let got = answer(
            &repo,
            &home,
            &["impact", "--changed", "--base", rev, "--json"],
        );
        assert_eq!(error_code(got), "bad_base", "{rev}");
    }
}

/// `not_served` for a folder in no repo, a paused repo and an ignored one; `invalid` for bad
/// arguments; an unlisted repo is answered (the other tests' repos are all unlisted).
#[test]
fn impact_changed_json_errors() {
    let (dir, repo, home) = setup("errors", &project());
    let _guard = Guard(home.clone());
    let ask = |at: &Path| answer(at, &home, &["impact", "--changed", "--json"]);
    assert_eq!(error_code(ask(&dir)), "not_served");
    assert_eq!(ask(&repo).0, 0);
    let entry = format!(
        "[[repo]]\npath = \"{}\"\npaused = true\n",
        common_dir(&repo)
    );
    write(&home, "repos.toml", &entry);
    assert_eq!(error_code(ask(&repo)), "not_served");
    write(&home, "repos.toml", "unlisted = \"ignore\"\n");
    assert_eq!(error_code(ask(&repo)), "not_served");
    let _ = std::fs::remove_file(home.join("repos.toml"));
    for args in [
        &["impact", "--json"][..],
        &["impact", "--changed", "--json", "--budget", "9"],
        &["impact", "--changed", "--json", "--no-such-flag"],
        &["locate", "x", "--json"],
    ] {
        assert_eq!(
            error_code(answer(&repo, &home, args)),
            "invalid",
            "{args:?}"
        );
    }
}

/// The caps: 500 files, 1,000 symbols, 100 uses and 50 users per symbol.
#[test]
fn impact_changed_json_caps_its_lists() {
    // 501 pages committed, then each changed: an untracked folder that large would be left out
    // of the view (decision 0023).
    let pages: Vec<String> = (0..501).map(|i| format!("docs/p{i:03}.md")).collect();
    let mut files: Vec<(&str, &str)> = pages.iter().map(|p| (p.as_str(), "# Page\n")).collect();
    files.push((
        "src/a_core.ts",
        "export function core(): number {\n  return 1;\n}\n",
    ));
    let (_dir, repo, home) = setup("caps", &files);
    let _guard = Guard(home.clone());
    write(
        &repo,
        "src/a_core.ts",
        "export function core(): number {\n  return 2;\n}\n",
    );
    let mut big = String::from(
        "import { core } from './a_core';\nexport function all(): number {\n  return 0",
    );
    for i in 0..101 {
        big.push_str(&format!(" + f{i:04}()"));
    }
    big.push_str(";\n}\n");
    for i in 0..1001 {
        big.push_str(&format!(
            "export function f{i:04}(): number {{\n  return core();\n}}\n"
        ));
    }
    write(&repo, "src/big.ts", &big);
    for page in &pages {
        write(&repo, page, "# Page, changed\n");
    }
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(v["truncated"], true);
    assert_eq!(v["files"].as_array().unwrap().len(), 500);
    let symbols = v["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 1000);
    assert_eq!(symbols[0]["name"], "core");
    assert_eq!(symbols[0]["users"].as_array().unwrap().len(), 50);
    assert_eq!(symbols[0]["users_truncated"], true);
    assert_eq!(symbols[1]["name"], "all");
    assert_eq!(symbols[1]["uses"].as_array().unwrap().len(), 100);
    assert_eq!(symbols[1]["users_truncated"], false);
}

/// A repo with `src/core.ts` and `n` test files using it committed (`src/<stem>000.test.ts`
/// and on), then `core` changed.
fn core_tested_by(name: &str, stem: &str, n: usize) -> (PathBuf, PathBuf, PathBuf) {
    let tests: Vec<String> = (0..n)
        .map(|i| format!("src/{stem}{i:03}.test.ts"))
        .collect();
    let body = "import { core } from './core';\ntest('t', () => core());\n";
    let mut files: Vec<(&str, &str)> = tests.iter().map(|t| (t.as_str(), body)).collect();
    files.push((
        "src/core.ts",
        "export function core(): number {\n  return 1;\n}\n",
    ));
    let (dir, repo, home) = setup(name, &files);
    write(
        &repo,
        "src/core.ts",
        "export function core(): number {\n  return 2;\n}\n",
    );
    (dir, repo, home)
}

fn strings(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect()
}

/// `run` names every test `tests` lists, not the 20 the text's `run:` line names (tenth audit
/// I1).
#[test]
fn impact_changed_json_runs_every_listed_test() {
    let (_dir, repo, home) = core_tested_by("run25", "t", 25);
    let _guard = Guard(home.clone());
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    let tests = strings(&v["tests"]);
    assert_eq!(tests.len(), 25);
    let run = strings(&v["run"]);
    assert_eq!(run.len(), 1, "{v}");
    let words: Vec<&str> = run[0].split(' ').collect();
    assert_eq!(words[..4], ["pnpm", "exec", "vitest", "run"]);
    for t in &tests {
        assert!(words.contains(t), "{t} not in {}", run[0]);
    }
    assert_eq!(v["truncated"], false);
    // The text's line still names the first 20.
    let text = String::from_utf8(beacon(&repo, &home, &["impact", "--changed"]).stdout).unwrap();
    let line = text.lines().find(|l| l.starts_with("run: ")).unwrap();
    assert_eq!(line.matches(".test.ts").count(), 20, "{text}");
}

/// The tests cap alone sets `truncated`: 201 tests, 200 listed, each of them in `run` (tenth
/// audit I1, I5).
#[test]
fn impact_changed_json_cuts_the_tests_at_200() {
    let (_dir, repo, home) = core_tested_by("tests201", "t", 201);
    let _guard = Guard(home.clone());
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    let symbols = v["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0]["uses"].as_array().unwrap().len(), 0);
    let tests = strings(&v["tests"]);
    assert_eq!(tests.len(), 200);
    assert_eq!(v["truncated"], true);
    let run = strings(&v["run"]);
    assert_eq!(run.len(), 1, "{v}");
    let words: Vec<&str> = run[0].split(' ').skip(4).collect();
    assert_eq!(words, tests);
}

/// 200 tests with paths of 60 characters are more than one command line holds: `run` splits the
/// test command into commands of at most 8,000 characters that together name every listed test,
/// in order (second look K1). The text's `run:` line is one, with the first 20.
#[test]
fn impact_changed_json_splits_a_long_run_into_commands_of_8000_characters() {
    let stem = "a-test-file-with-a-rather-long-monorepo-name-";
    let (_dir, repo, home) = core_tested_by("longrun", stem, 201);
    let _guard = Guard(home.clone());
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    let tests = strings(&v["tests"]);
    assert_eq!(tests.len(), 200);
    assert!(tests.iter().all(|t| t.len() == 60), "{tests:?}");
    let run = strings(&v["run"]);
    assert_eq!(run.len(), 2, "{v}");
    let mut named: Vec<&str> = Vec::new();
    for command in &run {
        assert!(command.chars().count() <= 8_000, "{}", command.len());
        let words: Vec<&str> = command.split(' ').collect();
        assert_eq!(words[..4], ["pnpm", "exec", "vitest", "run"]);
        named.extend(&words[4..]);
    }
    assert_eq!(named, tests);
    let text = String::from_utf8(beacon(&repo, &home, &["impact", "--changed"]).stdout).unwrap();
    let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("run")).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert_eq!(lines[0].matches(".test.ts").count(), 20, "{text}");
}

/// Decision 0051: a changed method's `users` hold the method calling it through `this`, and the
/// caller's `uses` the methods it reaches through `this` and `super`.
#[test]
fn impact_changed_json_lists_users_through_this_and_super() {
    const TURNS: &str = "import { Base } from './base';

export class Turns extends Base {
  handle(n: number) {
    return this.restartReason(n) + super.start();
  }
  restartReason(n: number) {
    return n;
  }
}
";
    let (_dir, repo, home) = setup(
        "this_uses",
        &[
            (
                "src/base.ts",
                "export class Base {\n  start() {\n    return 1;\n  }\n}\n",
            ),
            ("src/turns.ts", TURNS),
        ],
    );
    let _guard = Guard(home.clone());
    write(
        &repo,
        "src/turns.ts",
        &TURNS
            .replace("return n;", "return n + 1;")
            .replace("this.restartReason(n) +", "this.restartReason(n) * 2 +"),
    );
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "src/turns.ts", "name": "Turns.handle", "kind": "method",
                "change": "modified", "lines": [4, 6], "signature": "handle(n: number)",
                "signature_changed": false,
                "uses": [
                    {"path": "src/base.ts", "name": "Base.start"},
                    {"path": "src/turns.ts", "name": "Turns.restartReason"}
                ],
                "users": [], "users_truncated": false, "tests": []
            },
            {
                "path": "src/turns.ts", "name": "Turns.restartReason", "kind": "method",
                "change": "modified", "lines": [7, 9], "signature": "restartReason(n: number)",
                "signature_changed": false, "uses": [],
                "users": [{"path": "src/turns.ts", "name": "Turns.handle", "lines": [4, 6]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0069: in PHP, a changed method's `users` hold the method calling it through
/// `$this`, and the caller's `uses` the methods it reaches through `$this` and `parent::`.
#[test]
fn impact_changed_json_lists_users_through_this_in_php() {
    const CART: &str = "<?php
namespace Shop;

use Shop\\Base\\Model;

class Cart extends Model
{
    public function total()
    {
        return $this->count() + parent::fee();
    }

    public function count()
    {
        return 1;
    }
}
";
    let (_dir, repo, home) = setup(
        "self_uses_php",
        &[
            (
                "composer.json",
                r#"{"autoload": {"psr-4": {"Shop\\": "src/"}}}"#,
            ),
            (
                "src/Base/Model.php",
                "<?php\nnamespace Shop\\Base;\n\nclass Model\n{\n    public function fee()\n    {\n        return 2;\n    }\n}\n",
            ),
            ("src/Cart.php", CART),
        ],
    );
    let _guard = Guard(home.clone());
    write(
        &repo,
        "src/Cart.php",
        &CART
            .replace("return 1;", "return 4;")
            .replace("$this->count() +", "$this->count() *"),
    );
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "src/Cart.php", "name": "Cart.total", "kind": "method",
                "change": "modified", "lines": [8, 11], "signature": "public function total()",
                "signature_changed": false,
                "uses": [
                    {"path": "src/Base/Model.php", "name": "Model.fee"},
                    {"path": "src/Cart.php", "name": "Cart.count"}
                ],
                "users": [], "users_truncated": false, "tests": []
            },
            {
                "path": "src/Cart.php", "name": "Cart.count", "kind": "method",
                "change": "modified", "lines": [13, 16], "signature": "public function count()",
                "signature_changed": false, "uses": [],
                "users": [{"path": "src/Cart.php", "name": "Cart.total", "lines": [8, 11]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0069: in Python, a changed method's `users` hold the method calling it through
/// `self`, and the caller's `uses` the methods it reaches through `self` and `super()`.
#[test]
fn impact_changed_json_lists_users_through_self_in_python() {
    const CART: &str = "from shop.base import Base


class Cart(Base):
    def total(self):
        return self.count() + super().fee()

    def count(self):
        return 1
";
    let (_dir, repo, home) = setup(
        "self_uses_python",
        &[
            ("shop/__init__.py", ""),
            (
                "shop/base.py",
                "class Base:\n    def fee(self):\n        return 2\n",
            ),
            ("shop/cart.py", CART),
        ],
    );
    let _guard = Guard(home.clone());
    write(
        &repo,
        "shop/cart.py",
        &CART
            .replace("return 1\n", "return 4\n")
            .replace("self.count() +", "self.count() *"),
    );
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "shop/cart.py", "name": "Cart.total", "kind": "method",
                "change": "modified", "lines": [5, 6], "signature": "def total(self)",
                "signature_changed": false,
                "uses": [
                    {"path": "shop/base.py", "name": "Base.fee"},
                    {"path": "shop/cart.py", "name": "Cart.count"}
                ],
                "users": [], "users_truncated": false, "tests": []
            },
            {
                "path": "shop/cart.py", "name": "Cart.count", "kind": "method",
                "change": "modified", "lines": [8, 9], "signature": "def count(self)",
                "signature_changed": false, "uses": [],
                "users": [{"path": "shop/cart.py", "name": "Cart.total", "lines": [5, 6]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0069: in Rust, a changed method's `users` hold the method calling it through `self`,
/// and the caller's `uses` the methods it reaches through `self` and `Self`; the shape is
/// Dashboard's contract v1 (decision 0050).
#[test]
fn impact_changed_json_lists_users_through_self_in_rust() {
    const CART: &str = "pub struct Cart;

impl Cart {
    pub fn total(&self) -> usize {
        self.count() + Self::fee()
    }

    fn count(&self) -> usize {
        1
    }

    fn fee() -> usize {
        2
    }
}
";
    let (_dir, repo, home) = setup(
        "self_uses_rust",
        &[
            ("Cargo.toml", "[package]\nname = \"shop\"\n"),
            ("src/lib.rs", "pub mod cart;\n"),
            ("src/cart.rs", CART),
        ],
    );
    let _guard = Guard(home.clone());
    write(
        &repo,
        "src/cart.rs",
        &CART
            .replace("        1\n", "        4\n")
            .replace("self.count() +", "self.count() *"),
    );
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "src/cart.rs", "name": "Cart.total", "kind": "method",
                "change": "modified", "lines": [4, 6], "signature": "pub fn total(&self) -> usize",
                "signature_changed": false,
                "uses": [
                    {"path": "src/cart.rs", "name": "Cart.count"},
                    {"path": "src/cart.rs", "name": "Cart.fee"}
                ],
                "users": [], "users_truncated": false, "tests": []
            },
            {
                "path": "src/cart.rs", "name": "Cart.count", "kind": "method",
                "change": "modified", "lines": [8, 10], "signature": "fn count(&self) -> usize",
                "signature_changed": false, "uses": [],
                "users": [{"path": "src/cart.rs", "name": "Cart.total", "lines": [4, 6]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0070: in Rust, a changed default method of a trait has for `users` the implementing
/// type's method calling it through `self`, in another file; the shape is Dashboard's contract v1
/// (decision 0050).
#[test]
fn impact_changed_json_lists_users_through_an_implementing_type_in_rust() {
    const PRICING: &str = "pub trait Priced {
    fn twice(&self) -> usize {
        2
    }
}
";
    let (_dir, repo, home) = setup(
        "inherited_rust",
        &[
            ("Cargo.toml", "[package]\nname = \"shop\"\n"),
            ("src/lib.rs", "pub mod cart;\npub mod pricing;\n"),
            ("src/pricing.rs", PRICING),
            (
                "src/cart.rs",
                "use crate::pricing::Priced;\n\npub struct Cart;\n\nimpl Priced for Cart {}\n\nimpl Cart {\n    pub fn total(&self) -> usize {\n        self.twice()\n    }\n}\n",
            ),
        ],
    );
    let _guard = Guard(home.clone());
    write(&repo, "src/pricing.rs", &PRICING.replace("2\n", "3\n"));
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "src/pricing.rs", "name": "Priced.twice", "kind": "method",
                "change": "modified", "lines": [2, 4], "signature": "fn twice(&self) -> usize",
                "signature_changed": false, "uses": [],
                "users": [{"path": "src/cart.rs", "name": "Cart.total", "lines": [8, 10]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0070: in Python, a changed method of a base class has for `users` the subclass's
/// method calling it through `self`, in another module.
#[test]
fn impact_changed_json_lists_users_through_a_subclass_in_python() {
    const BASE: &str = "class Base:\n    def fee(self):\n        return 2\n";
    let (_dir, repo, home) = setup(
        "inherited_python",
        &[
            ("shop/__init__.py", ""),
            ("shop/base.py", BASE),
            (
                "shop/cart.py",
                "from shop.base import Base\n\n\nclass Cart(Base):\n    def total(self):\n        return self.fee()\n",
            ),
        ],
    );
    let _guard = Guard(home.clone());
    write(&repo, "shop/base.py", &BASE.replace("return 2", "return 3"));
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "shop/base.py", "name": "Base.fee", "kind": "method",
                "change": "modified", "lines": [2, 3], "signature": "def fee(self)",
                "signature_changed": false, "uses": [],
                "users": [{"path": "shop/cart.py", "name": "Cart.total", "lines": [5, 6]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0078: in TypeScript, a changed method of a base class has for `users` the
/// subclass's method calling it through `this`, in another file.
#[test]
fn impact_changed_json_lists_users_through_a_subclass_in_typescript() {
    const BASE: &str = "export class Base {\n  fee() {\n    return 2;\n  }\n}\n";
    let (_dir, repo, home) = setup(
        "inherited_typescript",
        &[
            ("src/base.ts", BASE),
            (
                "src/cart.ts",
                "import { Base } from './base';\n\nexport class Cart extends Base {\n  total() {\n    return this.fee();\n  }\n}\n",
            ),
        ],
    );
    let _guard = Guard(home.clone());
    write(&repo, "src/base.ts", &BASE.replace("return 2", "return 3"));
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "src/base.ts", "name": "Base.fee", "kind": "method",
                "change": "modified", "lines": [2, 4], "signature": "fee()",
                "signature_changed": false, "uses": [],
                "users": [{"path": "src/cart.ts", "name": "Cart.total", "lines": [4, 6]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// Decision 0070: in PHP, a changed method of a used trait has for `users` the method of the
/// class using it that calls it through `$this`, in another file.
#[test]
fn impact_changed_json_lists_users_through_a_trait_s_user_in_php() {
    const COUNTS: &str = "<?php\nnamespace Shop\\Traits;\n\ntrait Counts\n{\n    public function tally()\n    {\n        return 1;\n    }\n}\n";
    let (_dir, repo, home) = setup(
        "inherited_php",
        &[
            (
                "composer.json",
                r#"{"autoload": {"psr-4": {"Shop\\": "src/"}}}"#,
            ),
            ("src/Traits/Counts.php", COUNTS),
            (
                "src/Cart.php",
                "<?php\nnamespace Shop;\n\nuse Shop\\Traits\\Counts;\n\nclass Cart\n{\n    use Counts;\n\n    public function total()\n    {\n        return $this->tally();\n    }\n}\n",
            ),
        ],
    );
    let _guard = Guard(home.clone());
    write(
        &repo,
        "src/Traits/Counts.php",
        &COUNTS.replace("return 1;", "return 2;"),
    );
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["symbols"],
        json!([
            {
                "path": "src/Traits/Counts.php", "name": "Counts.tally", "kind": "method",
                "change": "modified", "lines": [6, 9], "signature": "public function tally()",
                "signature_changed": false, "uses": [],
                "users": [{"path": "src/Cart.php", "name": "Cart.total", "lines": [10, 13]}],
                "users_truncated": false, "tests": []
            }
        ])
    );
}

/// The uses cap alone sets `truncated` (tenth audit I5).
#[test]
fn impact_changed_json_cuts_the_uses_at_100() {
    let many = |end: &str| {
        let mut s = String::from("export function all(): number {\n  return 0");
        for i in 0..101 {
            s.push_str(&format!(" + f{i:03}()"));
        }
        s.push_str(&format!("{end};\n}}\n"));
        for i in 0..101 {
            s.push_str(&format!(
                "export function f{i:03}(): number {{\n  return 1;\n}}\n"
            ));
        }
        s
    };
    let (_dir, repo, home) = setup("uses101", &[("src/many.ts", &many(""))]);
    let _guard = Guard(home.clone());
    write(&repo, "src/many.ts", &many(" + 1"));
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    let symbols = v["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 1, "{v}");
    assert_eq!(symbols[0]["name"], "all");
    assert_eq!(symbols[0]["uses"].as_array().unwrap().len(), 100);
    assert_eq!(v["tests"].as_array().unwrap().len(), 0);
    assert_eq!(v["truncated"], true);
}

/// A deleted file whose committed content was over the indexer's limit is `"indexed": false`:
/// no symbols were compared for it (tenth audit I3).
#[test]
fn impact_changed_json_marks_a_deleted_file_over_the_limit_unindexed() {
    let big = format!(
        "export const big = 1;\n{}",
        "// a line of padding, forty bytes long\n".repeat(30_000)
    );
    let mut files = project();
    files.push(("src/big.ts", &big));
    let (_dir, repo, home) = setup("bigdeleted", &files);
    let _guard = Guard(home.clone());
    std::fs::remove_file(repo.join("src/big.ts")).unwrap();
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["files"],
        json!([{"path": "src/big.ts", "status": "deleted", "indexed": false}])
    );
    assert_eq!(v["symbols"], json!([]));
}

/// So is a deleted file over the limit in a language without imports, which goes to the files
/// answered by name (second look K2).
#[test]
fn impact_changed_json_marks_a_deleted_markdown_file_over_the_limit_unindexed() {
    let big = format!("# Big\n{}", "a line of padding\n".repeat(70_000));
    let mut files = project();
    files.push(("docs/big.md", &big));
    let (_dir, repo, home) = setup("bigmd", &files);
    let _guard = Guard(home.clone());
    std::fs::remove_file(repo.join("docs/big.md")).unwrap();
    std::fs::remove_file(repo.join("README.md")).unwrap();
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        v["files"],
        json!([
            {"path": "README.md", "status": "deleted"},
            {"path": "docs/big.md", "status": "deleted", "indexed": false},
        ])
    );
}

/// Runs `beacon serve --mcp` in `repo` with `CLAUDE_CODE_SESSION_ID` set to `session` or
/// cleared, and calls the `note` tool once with `args`.
fn note_over_mcp(repo: &Path, home: &Path, session: Option<&str>, args: Value) {
    let mut cmd = Command::new(exe());
    cmd.args(["serve", "--mcp"])
        .current_dir(repo)
        .env("BEACON_HOME", home)
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(s) = session {
        cmd.env("CLAUDE_CODE_SESSION_ID", s);
    }
    let mut child = cmd.spawn().unwrap();
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "note", "arguments": args}}),
    ];
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let replies = String::from_utf8(out.stdout).unwrap();
    let reply: Value = serde_json::from_str(replies.lines().nth(1).unwrap()).unwrap();
    assert_eq!(reply["result"].get("isError"), None, "{reply}");
}

/// Notes keep the Claude Code session that wrote them; `note --list --json` gives the live
/// ones newest first, by branch and time, at most 500; `ledger --json` gives each session's
/// figures, the command line's calls left out.
#[test]
fn notes_and_the_ledger_as_json() {
    let (_dir, repo, home) = setup("notes", &project());
    let _guard = Guard(home.clone());
    let claude = "58843f75-578d-4897-b98e-5859350d9bf7";
    note_over_mcp(
        &repo,
        &home,
        Some(claude),
        json!({"kind": "decision", "text": "Carts sum lazily.", "module": "cart",
            "pointers": ["src/cart.ts:2-2"]}),
    );
    note_over_mcp(
        &repo,
        &home,
        None,
        json!({"kind": "dead-end", "text": "Eager sums are slow."}),
    );
    // From the command line, even inside a Claude Code session: no session.
    let (code, _) = answer_with(
        &repo,
        &home,
        &["status", "--json"],
        &[("CLAUDE_CODE_SESSION_ID", claude)],
    );
    assert_eq!(code, 0);
    let saved = Command::new(exe())
        .args(["note", "handoff", "Next: tests."])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .env("CLAUDE_CODE_SESSION_ID", claude)
        .output()
        .unwrap();
    assert!(saved.status.success(), "{saved:?}");

    let (code, v) = answer(&repo, &home, &["note", "--list", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(keys(&v), ["v", "repo", "notes", "truncated"]);
    assert_eq!(
        (&v["repo"], &v["truncated"]),
        (&json!("repo"), &json!(false))
    );
    let notes = v["notes"].as_array().unwrap();
    let branch = git(&repo, &["branch", "--show-current"]);
    let (handoff, dead_end, decision) = (&notes[0], &notes[1], &notes[2]);
    assert_eq!(notes.len(), 3, "{v}");
    assert_eq!(
        keys(decision),
        [
            "id", "kind", "branch", "module", "text", "pointers", "time", "expires", "session"
        ]
    );
    assert_eq!(decision["kind"], "decision");
    assert_eq!(decision["branch"], json!(branch));
    assert_eq!(decision["module"], "cart");
    assert_eq!(decision["text"], "Carts sum lazily.");
    assert_eq!(decision["pointers"], json!(["src/cart.ts:2-2"]));
    assert!(is_time(&decision["time"]), "{decision}");
    assert_eq!(decision["expires"], Value::Null);
    assert_eq!(decision["session"], claude);
    assert_eq!(dead_end["kind"], "dead-end");
    assert_eq!(dead_end["module"], Value::Null);
    assert!(is_time(&dead_end["expires"]), "{dead_end}");
    assert_eq!(dead_end["session"], Value::Null);
    assert_eq!(handoff["kind"], "handoff");
    assert_eq!(handoff["session"], Value::Null);
    assert!(handoff["id"].as_i64() > dead_end["id"].as_i64());

    // Older notes, another branch's, an expired dead end and one past the cap, written directly.
    let state = rusqlite::Connection::open(home.join("state.db")).unwrap();
    let dir = common_dir(&repo);
    let insert = |time: i64, branch: &str, kind: &str, expires: Option<i64>| {
        state
            .execute(
                "INSERT INTO note(time, repo, branch, kind, text, pointers, expires)
                 VALUES (?1, ?2, ?3, ?4, 'old', '[]', ?5)",
                rusqlite::params![time, dir, branch, kind, expires],
            )
            .unwrap();
    };
    insert(1_000_000_000, "feature", "decision", None);
    insert(1_000_000_001, "feature", "dead-end", Some(1_000_000_002));
    let (_, v) = answer(&repo, &home, &["note", "--list", "--json"]);
    assert_eq!(v["notes"].as_array().unwrap().len(), 4, "{v}");
    let (_, v) = answer(
        &repo,
        &home,
        &["note", "--list", "--json", "--branch", "feature"],
    );
    assert_eq!(v["notes"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["notes"][0]["time"], "2001-09-09T01:46:40Z");
    let (_, v) = answer(
        &repo,
        &home,
        &[
            "note",
            "--list",
            "--json",
            "--since",
            "2001-09-09T01:46:40Z",
        ],
    );
    // At or after the time (as the JSON contract v1 agreed, `60af9c9`; tenth audit J8).
    assert_eq!(v["notes"].as_array().unwrap().len(), 4, "{v}");
    let (_, v) = answer(
        &repo,
        &home,
        &[
            "note",
            "--list",
            "--json",
            "--since",
            "2001-09-09T01:46:41Z",
        ],
    );
    assert_eq!(v["notes"].as_array().unwrap().len(), 3, "{v}");
    let got = answer(
        &repo,
        &home,
        &["note", "--list", "--json", "--since", "today"],
    );
    assert_eq!(error_code(got), "invalid");
    for i in 0..500 {
        insert(1_100_000_000 + i, "feature", "decision", None);
    }
    let (_, v) = answer(&repo, &home, &["note", "--list", "--json"]);
    assert_eq!(v["notes"].as_array().unwrap().len(), 500);
    assert_eq!(v["truncated"], true);
    drop(state);

    // The ledger: the two MCP sessions, the given one known as given; no `cli`.
    let (code, v) = answer(&repo, &home, &["ledger", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(keys(&v), ["v", "sessions"]);
    let sessions = v["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{v}");
    let given = &sessions[1];
    // Contract v1: fields are only ever added after the others, never renamed or removed;
    // `failures` came with decision 0064.
    assert_eq!(
        keys(given),
        [
            "session",
            "given",
            "repo",
            "first",
            "last",
            "calls",
            "tokens",
            "served_bytes",
            "full_bytes",
            "by_tool",
            "failures"
        ]
    );
    assert_eq!(given["failures"], json!({}));
    assert_eq!(given["session"], claude);
    assert_eq!(given["given"], true);
    assert_eq!(given["repo"], "repo");
    assert!(
        is_time(&given["first"]) && is_time(&given["last"]),
        "{given}"
    );
    assert_eq!(given["calls"], 1);
    assert_eq!(given["full_bytes"], Value::Null);
    assert_eq!(given["by_tool"]["note"]["calls"], 1);
    assert!(given["served_bytes"].as_i64().unwrap() > 0);
    assert_eq!(given["by_tool"]["note"]["tokens"], given["tokens"]);
    let made_up = &sessions[0];
    assert_eq!(made_up["given"], false);
    assert_eq!(made_up["session"].as_str().unwrap().len(), 16);
    let (_, v) = answer(&repo, &home, &["ledger", "--json", "--session", claude]);
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1, "{v}");
    let (_, v) = answer(
        &repo,
        &home,
        &["ledger", "--json", "--since", "2999-01-01T00:00:00Z"],
    );
    assert_eq!(v["sessions"], json!([]));
    let got = answer(&repo, &home, &["ledger", "--json", "--since", "soon"]);
    assert_eq!(error_code(got), "invalid");
    let got = answer(&repo, &home, &["ledger", "--json", "--days", "3"]);
    assert_eq!(error_code(got), "invalid");
}

#[test]
fn the_ledger_without_a_state_file_has_no_sessions() {
    let (dir, home) = common::folder("json", "empty_ledger");
    let (code, v) = answer(&dir, &home, &["ledger", "--json"]);
    assert_eq!((code, v), (0, json!({"v": 1, "sessions": []})));
}

/// The JSON contract's speed target (decision 0050): `impact --changed --json` within 2 s on a
/// warm daemon for a change of 50 files, in a repo of 2,000 TypeScript files that import each
/// other. Prints the time; run with `--release`.
#[test]
#[ignore]
fn timing_of_impact_changed_json_for_fifty_files() {
    let (_dir, repo, home) = setup("timing", &[("README.md", "# Big\n")]);
    let _guard = Guard(home.clone());
    let file = |i: usize, body: &str| {
        let module = i / 100;
        let import = match i % 100 {
            0 => String::new(),
            _ => format!("import {{ f{} }} from './f{}';\n", i - 1, i - 1),
        };
        let call = match i % 100 {
            0 => "x".to_string(),
            _ => format!("f{}(x)", i - 1),
        };
        (
            format!("src/m{module:02}/f{i}.ts"),
            format!(
                "{import}export function f{i}(x: number): number {{\n  return {call} + {body};\n}}\n\nexport class C{i} {{\n  run(): number {{\n    return f{i}(1);\n  }}\n}}\n"
            ),
        )
    };
    for i in 0..2000 {
        let (path, text) = file(i, "1");
        write(&repo, &path, &text);
        if i % 50 == 0 {
            write(
                &repo,
                &path.replace(".ts", ".test.ts"),
                &format!("import {{ f{i} }} from './f{i}';\ntest('f', () => f{i}(1));\n"),
            );
        }
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "big"]);
    // Warm: the daemon runs, the repo is indexed and its graphs are built.
    assert_eq!(
        answer(&repo, &home, &["impact", "--changed", "--json"]).0,
        0
    );
    for i in (0..2000).step_by(40) {
        let (path, text) = file(i, "2");
        write(&repo, &path, &text);
    }
    let start = std::time::Instant::now();
    let (code, v) = answer(&repo, &home, &["impact", "--changed", "--json"]);
    let took = start.elapsed();
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["files"].as_array().unwrap().len(), 50);
    println!(
        "impact --changed --json, 50 changed files of 2,000: {} ms, {} symbols, {} tests",
        took.as_millis(),
        v["symbols"].as_array().unwrap().len(),
        v["tests"].as_array().unwrap().len()
    );
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");
}
