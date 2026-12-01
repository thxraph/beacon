//! Helpers shared by the test files, the modules of the one integration test binary
//! `tests/it/main.rs` (decision 0071).
#![allow(dead_code)]

#[path = "../../src/test_folder.rs"]
mod test_folder;

use beacon::client::Client;
use beacon::daemon::spawn::{is_alive, is_gone};
use beacon::store::Store;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Once;
use std::time::{Duration, Instant};

/// The built `beacon` binary.
pub fn exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_beacon"))
}

/// Spawns `cmd`, whose program is a copy of the binary a test has just written. On Linux a
/// process another test thread forks in the meantime briefly holds the copy's write handle,
/// and exec then fails with "Text file busy"; that passes within milliseconds, so retry.
pub fn spawn_copy(cmd: &mut Command) -> std::process::Child {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match cmd.spawn() {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            r => return r.unwrap(),
        }
    }
}

/// Runs the built binary in `dir` with the Beacon home `home`.
pub fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

/// The pre-tool hook's wait for tests that assert the daemon's answer: long, so a busy machine
/// does not make it give up (`BEACON_TEST_HOOK_WAIT_MS`, docs/development.md).
pub const HOOK_WAIT: Option<&str> = Some("10000");

/// Runs `beacon hook <event>` with the Beacon home `home` and `stdin`; with `wait`, the pre-tool
/// hook waits that many milliseconds for the daemon instead of its 150. Asserts it exited 0
/// with nothing on stderr.
pub fn hook(home: &Path, event: &str, stdin: &str, wait: Option<&str>) -> Output {
    hook_in(home, event, stdin, wait, None)
}

/// As `hook`, run as a hook of the Claude Code process `pid` (`CLAUDE_PID`); without one, the
/// variable is cleared, so a run inside Claude Code does not pass on its own. The Claude Code
/// folder is a folder in `home` that does not exist, so no agent definition of the real
/// `~/.claude/agents` decides a brief.
pub fn hook_in(
    home: &Path,
    event: &str,
    stdin: &str,
    wait: Option<&str>,
    pid: Option<u32>,
) -> Output {
    let mut cmd = Command::new(exe());
    cmd.args(["hook", event])
        .env("BEACON_HOME", home)
        .env("CLAUDE_CONFIG_DIR", home.join("no-claude-dir"))
        .env_remove("CLAUDE_PID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ms) = wait {
        cmd.env("BEACON_TEST_HOOK_WAIT_MS", ms);
    }
    if let Some(pid) = pid {
        cmd.env("CLAUDE_PID", pid.to_string());
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    out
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
/// inside it (not created). `tag` is lowercase words joined by `-`. The folder is removed when
/// the test ends, after its own guards have stopped its daemons (`test_folder::fresh`); the
/// first call in a test binary also removes the folders of runs whose process is gone
/// (decision 0066).
pub fn folder(tag: &str, name: &str) -> (PathBuf, PathBuf) {
    static SWEEP: Once = Once::new();
    SWEEP.call_once(sweep);
    let dir = test_folder::fresh(
        std::env::temp_dir().join(format!("beacon-{tag}-{}-{name}", std::process::id())),
    );
    let home = dir.join("home");
    (dir, home)
}

/// Removes the folders `folder` made in runs whose process is gone (a run stopped before its
/// tests ended, a folder a still running daemon held at a test's end): only directories in the
/// temp folder named `beacon-<tag>-<pid>-<name>` as `folder` names them, and only when process
/// `pid` has surely ended (`is_gone`: a pid that cannot be checked, such as an elevated or
/// another account's process, is kept; never this run's own).
pub fn sweep() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(run_pid) else {
            continue;
        };
        if is_gone(pid) && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The pid in a folder name `folder` makes, `beacon-<tag>-<pid>-<name>`: a tag of lowercase
/// words joined by `-`, a pid of digits only, then a name.
pub fn run_pid(name: &str) -> Option<u32> {
    let mut parts = name.strip_prefix("beacon-")?.split('-');
    let mut words = 0;
    for part in parts.by_ref() {
        if part.is_empty() {
            return None;
        } else if part.bytes().all(|b| b.is_ascii_lowercase()) {
            words += 1;
        } else if words > 0 && part.bytes().all(|b| b.is_ascii_digit()) {
            return parts.next().and(part.parse().ok());
        } else {
            return None;
        }
    }
    None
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
    if let Some(pid) = shut_down(home) {
        panic!("daemon {pid} did not exit");
    }
}

/// Asks the home's daemon, if one answers, to shut down, and waits up to ten seconds for its
/// process to exit; its pid when it is still running then. Never panics.
fn shut_down(home: &Path) -> Option<u32> {
    let mut c = Client::connect_existing(home).ok()??;
    let ping = c.call("ping", Value::Null).ok()?;
    let _ = c.call("shutdown", Value::Null);
    let pid = ping["pid"].as_u64()? as u32;
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    is_alive(pid).then_some(pid)
}

/// Stops the home's daemon when dropped and asserts its process exited. When the test is
/// already panicking it only stops it: a second panic would abort the test binary, and every
/// other test's daemon with no guard run would be left behind (a daemon started outside the
/// caller's job outlives the test run).
pub struct Guard(pub PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = shut_down(&self.0);
        } else {
            stop(&self.0);
        }
    }
}
