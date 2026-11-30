//! Timing of the daemon's hot paths on generated repos, read from its trace lines
//! (`BEACON_TRACE=1`). The tests are ignored; run them with
//! `cargo test --release --test speed -- --ignored --nocapture --test-threads 1`.

mod common;

use beacon::client::Client;
use common::{Guard, git, write};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

/// A fresh folder holding an empty `repo/`, and the path of its Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("speed", name);
    (repo, dir.join("home"))
}

fn commit(repo: &Path) {
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "files"]);
}

/// Runs `beacon index` with tracing on, which starts the daemon with `env` besides, and returns
/// a client to it.
fn start(repo: &Path, home: &Path, env: &[(&str, &str)]) -> Client {
    let out = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .arg("index")
        .current_dir(repo)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "600000")
        .env("BEACON_TRACE", "1")
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    Client::connect_existing(home).unwrap().unwrap()
}

/// The trace lines written since the last call, without their time stamps.
fn traces(home: &Path, seen: &mut usize) -> Vec<String> {
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
    let lines: Vec<String> = log
        .lines()
        .filter_map(|l| l.split_once("Z trace ").map(|(_, t)| t.to_string()))
        .collect();
    let new = lines[*seen..].to_vec();
    *seen = lines.len();
    new
}

/// 40 module names, separated by white space.
const MODULES: &str = "billing orders catalog customers payments shipping inventory pricing
    reports auth search reviews returns taxes coupons carts accounts invoices vendors warehouse
    analytics alerts audit banners checkout content delivery exports feeds gifts imports labels
    loyalty media messages pages quotes refunds settings tickets";
const VERBS: [&str; 10] = [
    "load", "save", "build", "parse", "render", "fetch", "compute", "apply", "update", "remove",
];
const NOUNS: [&str; 10] = [
    "Invoice", "Order", "Customer", "Cart", "Payment", "Address", "Status", "Item", "Total",
    "Record",
];

/// One TypeScript file: 6 symbols (interface, function, const, class with two methods) and 4
/// imports.
fn ts_file(i: usize) -> String {
    let (v, n) = (VERBS[i % 10], NOUNS[(i / 10) % 10]);
    let m = NOUNS[(i / 100) % 10];
    format!(
        "import {{ a{i} }} from \"./a{i}\";\nimport {{ b }} from \"../b\";\n\
         import type {{ C }} from \"@app/c\";\nimport * as d from \"d-lib\";\n\n\
         /** The {n} shape for {m} handling. */\n\
         export interface {n}Shape{i} {{\n  id: number;\n  label: string;\n}}\n\n\
         /** {v} one {n} and its {m}. */\n\
         export function {v}{n}{i}(id: number): {n}Shape{i} {{\n  \
           const total = id * 2;\n  return {{ id, label: `{m}-${{total}}` }};\n}}\n\n\
         export const {m}Limit{i} = {i};\n\n\
         export class {n}{m}Service{i} {{\n  \
           get(id: number) {{\n    return {v}{n}{i}(id);\n  }}\n\n  \
           update{m}(id: number, status: string) {{\n    return `${{id}} ${{status}}`;\n  }}\n}}\n"
    )
}

/// One Markdown file with 16 headings.
fn md_file(i: usize) -> String {
    let mut s = format!("# Guide {i}\n\nHow the {} flow works.\n", NOUNS[i % 10]);
    for k in 0..15 {
        let (v, n) = (VERBS[(i + k) % 10], NOUNS[(i / 10 + k) % 10]);
        s.push_str(&format!(
            "\n## {v} the {n} {k}\n\nTo {v} a {n}, call the service and check the status.\n"
        ));
    }
    s
}

/// Like the larger real repo: 7,000 code and 3,000 test TypeScript files in 40 modules
/// (60,000 symbols, 40,000 import edges), 2,000 Markdown files, a `directory` profile.
#[test]
#[ignore]
fn trace_of_locate_and_sync_on_10000_files() {
    let (repo, home) = large_repo("large");
    let _guard = Guard(home.clone());
    let started = Instant::now();
    let mut c = start(&repo, &home, &[]);
    println!("first index: {:.1} s", started.elapsed().as_secs_f64());
    let mut seen = 0;
    traces(&home, &mut seen);
    let cwd = repo.to_string_lossy().into_owned();
    let queries = [
        "renderCart1234",
        "ItemShape77",
        "renderCart",
        "Payment",
        "updateStatus",
        "load invoice",
        "customer payment total",
        "render cart item",
        "order status update",
        "fetch customer address",
    ];
    for q in queries {
        c.call("locate", json!({"cwd": cwd, "text": q})).unwrap();
        for t in traces(&home, &mut seen) {
            println!("{q:?}: {t}");
        }
    }
    for _ in 0..2 {
        c.call("index", json!({"cwd": cwd})).unwrap();
        for t in traces(&home, &mut seen) {
            println!("repeat sync: {t}");
        }
    }
}

/// On the repo of `trace_of_locate_and_sync_on_10000_files`: an edit of one file, `index`
/// (whose prune removes the previous edit's blob), then `locate`; the `symbols` stage shows
/// whether the prune emptied the symbols kept in memory (decision 0024, 2026-11-30).
#[test]
#[ignore]
fn trace_of_locate_after_an_edit() {
    let (repo, home) = large_repo("edit");
    let _guard = Guard(home.clone());
    let mut c = start(&repo, &home, &[]);
    let mut seen = 0;
    let cwd = repo.to_string_lossy().into_owned();
    c.call("locate", json!({"cwd": cwd, "text": "renderCart1234"}))
        .unwrap();
    traces(&home, &mut seen);
    for k in 0..6 {
        let src = format!("{}// edit {k}\n", ts_file(0));
        write(&repo, "src/modules/billing/part0/file0.ts", &src);
        c.call("index", json!({"cwd": cwd})).unwrap();
        c.call("locate", json!({"cwd": cwd, "text": "renderCart1234"}))
            .unwrap();
        for t in traces(&home, &mut seen) {
            println!("edit {k}: {t}");
        }
    }
}

/// On the repo of `trace_of_locate_and_sync_on_10000_files` and a second worktree of it, every
/// call refreshing: an edit of one file and a `locate` in the first worktree, then a `locate` in
/// the second; the second's `index` and `modules` stages show whether the edit made it read its
/// pending work and its file list again (decision 0058).
#[test]
#[ignore]
fn trace_of_locate_in_a_worktree_after_an_edit_in_another() {
    let (repo, home) = large_repo("worktrees");
    let other = repo.parent().unwrap().join("other");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            other.to_str().unwrap(),
        ],
    );
    let _guard = Guard(home.clone());
    let mut c = start(&repo, &home, &[("BEACON_REFRESH_MS", "0")]);
    let mut seen = 0;
    let (a, b) = (
        repo.to_string_lossy().into_owned(),
        other.to_string_lossy().into_owned(),
    );
    for cwd in [&a, &b] {
        c.call("locate", json!({"cwd": cwd, "text": "renderCart1234"}))
            .unwrap();
    }
    traces(&home, &mut seen);
    for k in 0..6 {
        let src = format!("{}// edit {k}\n", ts_file(0));
        write(&repo, "src/modules/billing/part0/file0.ts", &src);
        c.call("locate", json!({"cwd": a, "text": "renderCart1234"}))
            .unwrap();
        for t in traces(&home, &mut seen) {
            println!("edit {k}, first worktree: {t}");
        }
        c.call("locate", json!({"cwd": b, "text": "renderCart1234"}))
            .unwrap();
        for t in traces(&home, &mut seen) {
            println!("edit {k}, second worktree: {t}");
        }
    }
}

/// On the repo of `trace_of_locate_and_sync_on_10000_files`: `locate` after a pause long
/// enough for the walk for untracked files to be due by age (decision 0047), then once past
/// the refresh window with no walk due, then once inside the window; each call's time as the
/// client saw it, and every trace line, the queued refresh's included.
#[test]
#[ignore]
fn trace_of_locate_after_a_pause() {
    let (repo, home) = large_repo("pause");
    let _guard = Guard(home.clone());
    let env = [("BEACON_REFRESH_MS", "500"), ("BEACON_WALK_MS", "3000")];
    let mut c = start(&repo, &home, &env);
    let mut seen = 0;
    traces(&home, &mut seen);
    let cwd = repo.to_string_lossy().into_owned();
    let call = |what: &str, c: &mut Client| {
        let t = Instant::now();
        c.call("locate", json!({"cwd": cwd, "text": "renderCart1234"}))
            .unwrap();
        println!(
            "{what}: client {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    };
    let pause = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
    for _ in 0..5 {
        pause(3200);
        call("after a pause", &mut c);
        pause(700);
        call("past the window", &mut c);
        call("inside the window", &mut c);
        for t in traces(&home, &mut seen) {
            println!("  {t}");
        }
    }
}

/// A fresh folder holding `repo/` with the files of `trace_of_locate_and_sync_on_10000_files`
/// committed, and the path of its Beacon home.
fn large_repo(name: &str) -> (PathBuf, PathBuf) {
    let (repo, home) = setup(name);
    let modules: Vec<&str> = MODULES.split_whitespace().collect();
    assert_eq!(modules.len(), 40);
    write(
        &repo,
        ".beacon.toml",
        "[modules]\nadapter = \"directory\"\nroots = [\"src/modules/*\"]\ntests = [\"tests/{module}/**\"]\n",
    );
    for i in 0..10_000usize {
        let m = modules[i % 40];
        let path = if i < 7000 {
            format!("src/modules/{m}/part{}/file{i}.ts", (i / 40) % 5)
        } else {
            format!("tests/{m}/file{i}.test.ts")
        };
        write(&repo, &path, &ts_file(i));
    }
    for i in 0..2000usize {
        write(
            &repo,
            &format!("docs/{}/guide{i}.md", modules[i % 40]),
            &md_file(i),
        );
    }
    commit(&repo);
    (repo, home)
}

/// Like the smaller real repo on a small scale: 500 tracked files, an ignored `node_modules`
/// of 30,000 files, and an untracked folder of 100 copies of 200 files each with its own
/// ignored `node_modules` of 100 files.
#[test]
#[ignore]
fn trace_of_sync_with_ignored_and_untracked_trees() {
    let (repo, home) = setup("layout");
    write(&repo, ".gitignore", "node_modules/\n");
    write(&repo, ".claude/settings.json", "{}\n");
    for i in 0..500usize {
        write(
            &repo,
            &format!("src/part{}/file{i}.ts", i % 10),
            &ts_file(i),
        );
    }
    commit(&repo);
    for i in 0..30_000usize {
        write(
            &repo,
            &format!("node_modules/pkg{}/lib/f{i}.js", i / 100),
            "module.exports = 1;\n",
        );
    }
    for k in 0..100usize {
        let copy = format!(".claude/worktrees/copy{k}");
        for i in 0..200usize {
            write(
                &repo,
                &format!("{copy}/src/part{}/file{i}.ts", i % 10),
                &format!("export const c{i} = {k};\n"),
            );
        }
        for i in 0..100usize {
            write(
                &repo,
                &format!("{copy}/node_modules/pkg{}/f{i}.js", i / 10),
                "module.exports = 1;\n",
            );
        }
    }
    let _guard = Guard(home.clone());
    let mut c = start(&repo, &home, &[]);
    let mut seen = 0;
    for t in traces(&home, &mut seen) {
        println!("first sync: {t}");
    }
    let cwd = repo.to_string_lossy().into_owned();
    for _ in 0..3 {
        c.call("index", json!({"cwd": cwd})).unwrap();
        for t in traces(&home, &mut seen) {
            println!("repeat sync: {t}");
        }
    }
}
