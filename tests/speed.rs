//! Timing of the daemon's hot paths on generated repos, read from its trace lines
//! (`BEACON_TRACE=1`). Both tests are ignored; run them with
//! `cargo test --release --test speed -- --ignored --nocapture --test-threads 1`.

use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

/// A fresh folder holding an empty `repo/`, and the path of its Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("beacon-speed-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    (repo, dir.join("home"))
}

fn commit(repo: &Path) {
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "files"]);
}

/// Stops the home's daemon when dropped and waits for its process to exit.
struct Guard(PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        let Ok(Some(mut c)) = Client::connect_existing(&self.0) else {
            return;
        };
        let Ok(ping) = c.call("ping", Value::Null) else {
            return;
        };
        let _ = c.call("shutdown", Value::Null);
        let pid = ping["pid"].as_u64().unwrap() as u32;
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Runs `beacon index` with tracing on, which starts the daemon, and returns a client to it.
fn start(repo: &Path, home: &Path) -> Client {
    let out = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .arg("index")
        .current_dir(repo)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "600000")
        .env("BEACON_TRACE", "1")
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
    let (repo, home) = setup("large");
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
    let _guard = Guard(home.clone());
    let started = Instant::now();
    let mut c = start(&repo, &home);
    println!("first index: {:.1} s", started.elapsed().as_secs_f64());
    let mut seen = 0;
    traces(&home, &mut seen);
    let cwd = repo.to_string_lossy().into_owned();
    let queries = [
        "loadInvoice1234",
        "CustomerShape77",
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
    let mut c = start(&repo, &home);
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
