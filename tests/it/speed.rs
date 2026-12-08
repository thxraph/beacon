//! Timing of the daemon's hot paths on generated repos, read from its trace lines
//! (`BEACON_TRACE=1`). The tests are ignored; run them with
//! `cargo test --release --test it speed:: -- --ignored --nocapture --test-threads 1`.

use crate::common;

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

/// Decision 0060: `locate` calls in a repo of 200 files, each refreshing it, while another
/// connection indexes the repo of `trace_of_locate_and_sync_on_10000_files` from cold; each
/// call's time as the client saw it, and the cold index's trace with how long it held the
/// store's lock each time it took it (`held`).
#[test]
#[ignore]
fn trace_of_locate_in_one_repo_while_another_indexes() {
    let (large, home) = large_repo("busy");
    let (small, _) = setup("busy-small");
    for i in 0..200usize {
        write(
            &small,
            &format!("src/part{}/file{i}.ts", i % 10),
            &ts_file(i),
        );
    }
    commit(&small);
    let _guard = Guard(home.clone());
    let mut c = start(&small, &home, &[("BEACON_REFRESH_MS", "0")]);
    let mut seen = 0;
    let cwd = small.to_string_lossy().into_owned();
    let locate = json!({"cwd": cwd, "text": "renderCart12"});
    c.call("locate", locate.clone()).unwrap();
    traces(&home, &mut seen);
    let (busy, at) = (large.to_string_lossy().into_owned(), home.clone());
    let indexer = std::thread::spawn(move || {
        let mut c = Client::connect_existing(&at).unwrap().unwrap();
        let t = Instant::now();
        c.call("index", json!({"cwd": busy})).unwrap();
        t.elapsed().as_secs_f64()
    });
    let mut times = Vec::new();
    while !indexer.is_finished() {
        let t = Instant::now();
        c.call("locate", locate.clone()).unwrap();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    println!("cold index: {:.1} s", indexer.join().unwrap());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    println!(
        "locate meanwhile: {} calls, median {:.1} ms, 90th percentile {:.1} ms, max {:.1} ms",
        times.len(),
        at(0.5),
        at(0.9),
        at(1.0)
    );
    let total = |t: &str| -> f64 {
        let ms = t.split(' ').find_map(|p| p.strip_prefix("total="));
        ms.and_then(|ms| ms.parse().ok()).unwrap_or(0.0)
    };
    let all = traces(&home, &mut seen);
    if let Some(t) = all
        .iter()
        .filter(|t| t.starts_with("locate "))
        .max_by(|a, b| total(a).total_cmp(&total(b)))
    {
        println!("slowest locate: {t}");
    }
    for t in all {
        if t.starts_with("index ") {
            let held: Vec<f64> = t
                .split(' ')
                .filter_map(|p| p.strip_prefix("held=")?.parse().ok())
                .collect();
            let max = held.iter().copied().fold(0.0, f64::max);
            let sum: f64 = held.iter().sum();
            println!(
                "index held the lock {} times, at most {max:.1} ms, {sum:.1} ms in all: {t}",
                held.len()
            );
        }
    }
}

/// The median, 90th percentile and largest of `times` (milliseconds), as one line.
fn spread(times: &mut [f64]) -> String {
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    format!(
        "{} calls, median {:.1} ms, 90th percentile {:.1} ms, max {:.1} ms",
        times.len(),
        at(0.5),
        at(0.9),
        at(1.0)
    )
}

/// Calls `method` with `params` on a client of its own until `done` is set, every `pause`
/// milliseconds, and returns each call's time as the client saw it.
fn beside(
    home: &Path,
    method: &'static str,
    params: serde_json::Value,
    pause: u64,
    done: &std::sync::atomic::AtomicBool,
) -> Vec<f64> {
    let mut c = Client::connect_existing(home).unwrap().unwrap();
    let mut times = Vec::new();
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        let t = Instant::now();
        c.call(method, params.clone()).unwrap();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        std::thread::sleep(std::time::Duration::from_millis(pause));
    }
    times
}

/// Decision 0062: on the repo of `trace_of_locate_and_sync_on_10000_files`, how long `locate`
/// calls take when several connections ask at once, and how long `locate` calls and the
/// pre-tool hook's outline lookups (`hint` for a read) take beside `impact --changed` calls,
/// each after an edit, as the client saw them.
#[test]
#[ignore]
fn trace_of_answers_side_by_side() {
    let (repo, home) = large_repo("side");
    let _guard = Guard(home.clone());
    let mut c = start(&repo, &home, &[]);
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
    }
    let mut alone = Vec::new();
    for _ in 0..3 {
        for q in queries {
            let t = Instant::now();
            c.call("locate", json!({"cwd": cwd, "text": q})).unwrap();
            alone.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    println!("locate, one connection: {}", spread(&mut alone));
    for n in [4, 8] {
        let started = Instant::now();
        let mut together: Vec<f64> = std::thread::scope(|s| {
            let calls: Vec<_> = (0..n)
                .map(|k| {
                    let (home, cwd) = (&home, &cwd);
                    s.spawn(move || {
                        let mut c = Client::connect_existing(home).unwrap().unwrap();
                        let mut times = Vec::new();
                        for i in 0..30 {
                            let q = queries[(i + k) % queries.len()];
                            let t = Instant::now();
                            c.call("locate", json!({"cwd": cwd, "text": q})).unwrap();
                            times.push(t.elapsed().as_secs_f64() * 1000.0);
                        }
                        times
                    })
                })
                .collect();
            calls.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        println!(
            "locate, {n} connections at once: {}; {:.1} s in all",
            spread(&mut together),
            started.elapsed().as_secs_f64()
        );
    }
    let done = std::sync::atomic::AtomicBool::new(false);
    let file = "src/modules/billing/part0/file0.ts";
    let hint = json!({"cwd": cwd, "path": "src/modules/orders/part0/file1.ts",
        "session": "speed", "agent": "", "tool": "Read", "wait_ms": 150});
    let (mut changed, mut located, mut hinted) = std::thread::scope(|s| {
        let located = s.spawn(|| {
            beside(
                &home,
                "locate",
                json!({"cwd": cwd, "text": "Payment"}),
                20,
                &done,
            )
        });
        let hinted = s.spawn(|| beside(&home, "hint", hint.clone(), 20, &done));
        let mut changed = Vec::new();
        for k in 0..8 {
            write(&repo, file, &format!("{}// edit {k}\n", ts_file(0)));
            let t = Instant::now();
            c.call("impact", json!({"cwd": cwd, "target": "--changed"}))
                .unwrap();
            changed.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        (changed, located.join().unwrap(), hinted.join().unwrap())
    });
    println!("impact --changed after an edit: {}", spread(&mut changed));
    println!("locate beside it: {}", spread(&mut located));
    println!("hint for a read beside it: {}", spread(&mut hinted));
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

/// One Rust file: a struct, an `impl` with two methods, a function, two `use`s and a test
/// module.
fn rs_file(i: usize) -> String {
    let (v, n) = (VERBS[i % 10], NOUNS[(i / 10) % 10]);
    format!(
        "use crate::m{}::{n}Store;\nuse std::collections::HashMap;\n\n\
         /// The {n} kept for {v}.\npub struct {n}{i} {{\n    pub id: u64,\n    \
         pub seen: HashMap<u64, String>,\n}}\n\n\
         impl {n}{i} {{\n    pub fn {v}(&self) -> u64 {{\n        self.id * 2\n    }}\n\n    \
         pub fn label(&self) -> String {{\n        format!(\"{n}-{{}}\", self.id)\n    }}\n}}\n\n\
         /// {v} one {n}.\npub fn {v}_{i}(s: &{n}Store) -> u64 {{\n    s.count() + {i}\n}}\n\n\
         #[cfg(test)]\nmod tests {{\n    #[test]\n    fn {v}_works() {{\n        \
         assert_eq!(2, 1 + 1);\n    }}\n}}\n",
        (i + 1) % 20
    )
}

/// Decision 0067: the 10,000-file TypeScript repo, and a repo of 2,000 Rust and 500
/// TypeScript files, under one home. Each round stops the daemon and sets the index's format
/// of Rust one lower, as a build before a raise of Rust's number left it, then times a new
/// daemon's `index` of each repo and prints the clearing's line from `daemon.log`: first with
/// the TypeScript repo alone indexed (no Rust content: nothing to clear), then with both; and
/// a round with no change, and one of an index of the previous `SCHEMA_VERSION` (the rebuild
/// of every content an install of a new table shape costs).
#[test]
#[ignore]
fn trace_of_a_language_format_change() {
    let (large, home) = large_repo("format");
    let (rust, _) = setup("format-rust");
    for i in 0..2000usize {
        write(&rust, &format!("src/m{}/f{i}.rs", i % 20), &rs_file(i));
    }
    for i in 0..500usize {
        write(&rust, &format!("web/f{i}.ts"), &ts_file(i));
    }
    commit(&rust);
    let _guard = Guard(home.clone());
    let beacon = |repo: &Path, args: &[&str]| -> (String, f64) {
        let t = Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_beacon"))
            .args(args)
            .current_dir(repo)
            .env("BEACON_HOME", &home)
            .env("BEACON_REFRESH_MS", "600000")
            .env("BEACON_TRACE", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        (text, t.elapsed().as_secs_f64())
    };
    let indexed = |text: &str| {
        text.lines()
            .find(|l| l.starts_with("indexed "))
            .unwrap_or("")
            .to_string()
    };
    let lowered = |sql: &str| {
        beacon(&large, &["daemon", "--stop"]);
        let conn = rusqlite::Connection::open(home.join("index.db")).unwrap();
        conn.execute_batch(sql).unwrap();
    };
    let cleared = |seen: &mut usize| {
        let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        for l in &lines[*seen..] {
            if l.contains("the index format of") {
                println!("  log: {}", l.split_once("Z ").map_or(*l, |(_, l)| l));
            }
        }
        *seen = lines.len();
    };
    let mut seen = 0;
    let rust_lower = "UPDATE lang_format SET format = format - 1 WHERE lang = 'Rust';";

    let (text, secs) = beacon(&large, &["index"]);
    println!(
        "cold index of the 10,000-file repo: {secs:.1} s; {}",
        indexed(&text)
    );
    println!("round: Rust's format lowered, the TypeScript repo alone indexed");
    lowered(rust_lower);
    let (text, secs) = beacon(&large, &["index"]);
    println!(
        "  index of the 10,000-file repo: {secs:.2} s; {}",
        indexed(&text)
    );
    cleared(&mut seen);

    let (text, secs) = beacon(&rust, &["index"]);
    println!(
        "cold index of the Rust repo: {secs:.1} s; {}",
        indexed(&text)
    );
    println!("round: no change");
    lowered("");
    let (text, secs) = beacon(&large, &["index"]);
    println!(
        "  index of the 10,000-file repo: {secs:.2} s; {}",
        indexed(&text)
    );
    let (text, secs) = beacon(&rust, &["index"]);
    println!("  index of the Rust repo: {secs:.2} s; {}", indexed(&text));
    cleared(&mut seen);
    println!("round: Rust's format lowered, both repos indexed");
    lowered(rust_lower);
    let (text, secs) = beacon(&large, &["index"]);
    println!(
        "  index of the 10,000-file repo: {secs:.2} s; {}",
        indexed(&text)
    );
    let (text, secs) = beacon(&rust, &["index"]);
    println!("  index of the Rust repo: {secs:.2} s; {}", indexed(&text));
    cleared(&mut seen);
    println!("round: an index of the previous SCHEMA_VERSION");
    let version: i64 = rusqlite::Connection::open(home.join("index.db"))
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    lowered(&format!("PRAGMA user_version = {};", version - 1));
    let (text, secs) = beacon(&large, &["index"]);
    println!(
        "  index of the 10,000-file repo: {secs:.1} s; {}",
        indexed(&text)
    );
    let (text, secs) = beacon(&rust, &["index"]);
    println!("  index of the Rust repo: {secs:.1} s; {}", indexed(&text));
}

/// Decision 0079: `occurrences` on the repo of `trace_of_locate_and_sync_on_10000_files`
/// (12,000 files): the first call, which reads every file into the daemon's text cache, then 50
/// calls each of a literal and of a regex without a literal the regex engine can look for, with
/// the time each took as the client saw it (median, 95th percentile, maximum), the cache's
/// bytes and the answer's size. Every call within the refresh window, as an agent's calls
/// mostly are.
#[test]
#[ignore]
fn timing_of_occurrences_on_10000_files() {
    let (repo, home) = large_repo("occurrences");
    let _guard = Guard(home.clone());
    let mut c = start(&repo, &home, &[]);
    let mut seen = 0;
    traces(&home, &mut seen);
    let cwd = repo.to_string_lossy().into_owned();
    let started = Instant::now();
    c.call("occurrences", json!({"cwd": cwd, "text": "renderCart"}))
        .unwrap();
    println!(
        "first call: {:.1} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    for t in traces(&home, &mut seen) {
        println!("first call: {t}");
    }
    let cases = [
        ("literal", json!({"text": "updateStatus"})),
        (
            "literal, files",
            json!({"text": "Invoice", "mode": "files"}),
        ),
        (
            "regex, no literal",
            json!({"text": r"\b[a-z]+[A-Z]\w*\d{4}\b", "regex": true}),
        ),
        (
            "regex, no literal, case insensitive, count",
            json!({"text": r"[a-z]{4}\d{3}\(", "regex": true, "case": "insensitive",
                "mode": "count"}),
        ),
        // `\s` can match a line break: each line is searched alone (audit 45 F1).
        (
            "regex that can match a line break",
            json!({"text": r"updateStatus\s*\(", "regex": true}),
        ),
        (
            "regex that can match a line break, no literal",
            json!({"text": r"[^;]*;", "regex": true, "mode": "count"}),
        ),
    ];
    for (name, mut params) in cases {
        params["cwd"] = json!(cwd);
        let mut times = Vec::new();
        let mut bytes = 0;
        for _ in 0..50 {
            let t = Instant::now();
            let answer = c.call("occurrences", params.clone()).unwrap();
            times.push(t.elapsed().as_micros() as u64);
            bytes = answer.as_str().unwrap().len();
        }
        let ms = |us: u64| us as f64 / 1000.0;
        let max = times.iter().copied().max().unwrap_or(0);
        println!(
            "{name}: median {:.1} ms, p95 {:.1} ms, max {:.1} ms, answer {bytes} bytes",
            ms(beacon::report::percentile(times.clone(), 50)),
            ms(beacon::report::percentile(times, 95)),
            ms(max)
        );
        if let Some(t) = traces(&home, &mut seen).last() {
            println!("{name}, last call: {t}");
        }
    }
    // The answer's size against grep's for the same matches (`path:N:line`, as `rg -n` and
    // `grep -rn` print them from the root), every match listed (`budget: all`).
    let tracked = git(&repo, &["ls-files"]);
    let texts: Vec<(String, String)> = tracked
        .lines()
        .map(|p| {
            (
                p.to_string(),
                std::fs::read_to_string(repo.join(p)).unwrap(),
            )
        })
        .collect();
    for (text, regex) in [
        ("updateStatus", false),
        ("Invoice", false),
        (r"\b[a-z]+[A-Z]\w*\d{4}\b", true),
    ] {
        let re = regex::Regex::new(&if regex {
            text.to_string()
        } else {
            regex::escape(text)
        })
        .unwrap();
        let grep: usize = texts
            .iter()
            .flat_map(|(p, t)| {
                t.lines()
                    .enumerate()
                    .filter(|(_, l)| re.is_match(l))
                    .map(move |(i, l)| format!("{p}:{}:{l}\n", i + 1).len())
            })
            .sum();
        let answer = c
            .call(
                "occurrences",
                json!({"cwd": cwd, "text": text, "regex": regex, "budget": "all"}),
            )
            .unwrap();
        let ours = answer.as_str().unwrap().len() + 1;
        println!(
            "{text}: grep {grep} bytes, occurrences {ours} bytes ({:.1}%)",
            ours as f64 * 100.0 / grep as f64
        );
    }
}

/// Decision 0081: `stats.recent` and `stats.heat` on 90 days of synthetic hook rows (the hooks'
/// log keeps 90 days, decision 0064): 3,000 rows a day, one in six an edit, 40 sessions a day,
/// 2,000 paths, half the rows another repo's. Prints the first call (read) and a repeat (kept)
/// of each, and a board level with the heat laid on it, as the client in this process sees them.
#[test]
#[ignore]
fn recent_work_on_90_days_of_rows() {
    let (repo, home) = setup("recent");
    for i in 0..50 {
        write(
            &repo,
            &format!("src/m{}/f{i}.ts", i % 5),
            "export const x = 1;\n",
        );
    }
    commit(&repo);
    let ops = beacon::ops::Ops::open(&home).unwrap();
    let c = beacon::git::discover(&repo).unwrap();
    let cwd = repo.to_string_lossy().to_string();
    ops.handle("graph.board", json!({"cwd": cwd})).unwrap();
    drop(beacon::state::State::open(&home.join("state.db")).unwrap());
    let mut db = rusqlite::Connection::open(home.join("state.db")).unwrap();
    let now = beacon::note::now();
    let started = Instant::now();
    let tx = db.transaction().unwrap();
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO touch(time, session, repo, worktree, tool, action, path, agent)
                 VALUES (?1, ?2, ?3, ?4, 'Edit', ?5, ?6, ?7)",
            )
            .unwrap();
        let per_day = 3_000;
        for day in 0..90i64 {
            for k in 0..per_day {
                let n = day * per_day + k;
                let time = now - day * 86_400 - (k * 86_400 / per_day);
                let session = format!("s{day}-{}", k % 40);
                let (repo_dir, root) = if n % 2 == 0 {
                    (c.common_dir.as_str(), c.root.as_str())
                } else {
                    ("D:/other/.git", "D:/other")
                };
                let action = if n % 6 == 0 { "edit" } else { "read" };
                let path = format!("src/m{}/f{}.ts", n % 5, n % 2_000);
                let agent = (k % 7 == 0).then(|| format!("a{}", k % 3));
                insert
                    .execute(rusqlite::params![
                        time, session, repo_dir, root, action, path, agent
                    ])
                    .unwrap();
            }
        }
    }
    tx.commit().unwrap();
    println!("270,000 rows written in {:?}", started.elapsed());
    let time = |method: &str, params: serde_json::Value| {
        let t = Instant::now();
        let v = ops.handle(method, params).unwrap();
        (t.elapsed().as_secs_f64() * 1000.0, v)
    };
    let common = c.common_dir.clone();
    for round in 0..2 {
        let (ms, v) = time("stats.recent", json!({"repo": common}));
        println!(
            "stats.recent {}: {ms:.1} ms, {} sessions",
            ["read", "kept"][round],
            v["sessions"].as_array().unwrap().len()
        );
        let (ms, v) = time("stats.heat", json!({"repo": common}));
        println!(
            "stats.heat {}: {ms:.1} ms, {} paths",
            ["read", "kept"][round],
            v.as_object().unwrap().len()
        );
        let (ms, _) = time("graph.board", json!({"cwd": cwd}));
        println!("graph.board with the heat: {ms:.1} ms");
    }
}
