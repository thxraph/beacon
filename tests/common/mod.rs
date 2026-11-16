//! Helpers shared by the test files. Each test crate uses only some of them.
#![allow(dead_code)]

use beacon::client::Client;
use beacon::daemon::spawn::is_alive;
use beacon::store::Store;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// The built `beacon` binary.
pub fn exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_beacon"))
}

/// Runs git in `dir`, asserts it succeeded and returns its trimmed stdout.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Writes `root/path`, creating its folders.
pub fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

/// A fresh, empty temp folder `beacon-<tag>-<pid>-<name>` for one test, and the Beacon home
/// inside it (not created).
pub fn folder(tag: &str, name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("beacon-{tag}-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.join("home");
    (dir, home)
}

/// Makes `dir` (created if needed) an empty git repo with no line-ending conversion and a test
/// author.
pub fn init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "user.email", "t@example.com"]);
}

/// A fresh temp folder `beacon-<tag>-<pid>-<name>` holding an empty git repo at `repo/`, with
/// no line-ending conversion and a test author. Returns the folder and the repo.
pub fn repo(tag: &str, name: &str) -> (PathBuf, PathBuf) {
    let (dir, _) = folder(tag, name);
    let repo = dir.join("repo");
    init(&repo);
    (dir, repo)
}

/// The index database under `dir/home`.
pub fn open_store(dir: &Path) -> Store {
    Store::open(&dir.join("home/index.db")).unwrap()
}

/// Asserts the command succeeded and returns its stdout.
pub fn stdout(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Stops the home's daemon, if any, and asserts its process exits within ten seconds.
pub fn stop(home: &Path) {
    let Ok(Some(mut c)) = Client::connect_existing(home) else {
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
    assert!(!is_alive(pid), "daemon {pid} did not exit");
}

/// Stops the home's daemon when dropped and asserts its process exited.
pub struct Guard(pub PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        stop(&self.0);
    }
}
