use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn beacon(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn help_lists_every_command() {
    let out = beacon(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    for name in [
        "init", "index", "status", "locate", "pack", "read", "schema", "impact", "run", "note",
        "ledger", "bench", "baseline", "doctor", "serve",
    ] {
        assert!(stdout.contains(name), "help is missing {name}");
    }
}

fn beacon_in(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

/// Stops the home's daemon when dropped, and waits for its process to exit.
struct Guard(PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        let Ok(Some(mut c)) = beacon::client::Client::connect_existing(&self.0) else {
            return;
        };
        let Ok(ping) = c.call("ping", serde_json::Value::Null) else {
            return;
        };
        let _ = c.call("shutdown", serde_json::Value::Null);
        let pid = ping["pid"].as_u64().unwrap() as u32;
        let deadline = Instant::now() + Duration::from_secs(5);
        while beacon::daemon::spawn::is_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

#[test]
fn index_then_status_in_a_repo() {
    let dir = std::env::temp_dir().join(format!("beacon-cli-{}-index", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (repo, home) = (dir.join("repo"), dir.join("home"));
    let _guard = Guard(home.clone());
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    std::fs::write(
        repo.join("a.txt"),
        "one
",
    )
    .unwrap();
    std::fs::write(
        repo.join("b.txt"),
        "one
",
    )
    .unwrap();
    std::fs::write(
        repo.join("app.ts"),
        "import { x } from './x';
export function run() {}
export const answer = 42;
",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    std::fs::write(
        repo.join("new.txt"),
        "two
",
    )
    .unwrap();

    let out = beacon_in(&repo, &home, &["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("never synced"));

    let out = beacon_in(&repo, &home, &["index"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let line = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        line.contains("index reread, 3 tracked, 3 tracked changed, 1 overlay, 3 new blobs"),
        "{line}"
    );
    assert!(
        line.contains("indexed 1 blobs, 2 skipped, 0 left pending, 2 symbols, 1 import edges"),
        "{line}"
    );
    assert!(home.join("index.db").exists());

    let out = beacon_in(&repo, &home, &["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    for want in [
        "tracked files: 3",
        "overlay entries: 1",
        "blobs: 3 known, 1 indexed, 2 skipped, 0 not yet indexed",
        "symbols: 2",
    ] {
        assert!(text.contains(want), "missing {want:?} in {text}");
    }
}

#[test]
fn status_outside_a_repo_fails() {
    let dir = std::env::temp_dir().join(format!("beacon-cli-{}-norepo", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = beacon_in(&dir, &dir.join("home"), &["status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("not inside a git worktree"),
        "{}",
        stderr(&out)
    );
}

// Outside a worktree, so it fails after parsing and before any daemon is started.
#[test]
fn locate_with_options_parses() {
    let dir = std::env::temp_dir().join(format!("beacon-cli-{}-locate", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.join("home");
    let out = beacon_in(
        &dir,
        &home,
        &["locate", "foo", "--kind", "docs", "--budget", "400"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("not inside a git worktree"),
        "{}",
        stderr(&out)
    );
    assert!(!home.exists());
}

// clap also exits with 2 on usage errors, so tell the two apart by stderr.
#[test]
fn run_without_command_is_a_usage_error() {
    let out = beacon(&["run"]);
    assert_ne!(out.status.code(), Some(0));
    let err = stderr(&out);
    assert!(err.contains("Usage"));
    assert!(!err.contains("not implemented yet"));
}

#[test]
fn status_sizes_prints_each_table_of_the_index_file() {
    let dir = std::env::temp_dir().join(format!("beacon-cli-{}-sizes", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = beacon_in(&dir, &home, &["status", "--sizes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("no index file at"),
        "{}",
        stderr(&out)
    );

    let sizes = || {
        let out = beacon_in(&dir, &home, &["status", "--sizes"]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        for part in [
            "  text_fts_data  ",
            "  symbol  ",
            "  (free pages)  ",
            "
total  ",
        ] {
            assert!(stdout.contains(part), "{part} missing from {stdout}");
        }
    };
    // While another connection holds the file open, as the daemon does, and after it closed.
    let store = beacon::store::Store::open(&home.join("index.db")).unwrap();
    sizes();
    drop(store);
    sizes();
    assert!(!String::from_utf8_lossy(&beacon(&["status", "--help"]).stdout).contains("sizes"));
    let _ = std::fs::remove_dir_all(&dir);
}
