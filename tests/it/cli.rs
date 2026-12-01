use crate::common;

use common::{Guard, git};
use std::path::Path;
use std::process::{Command, Output};

#[allow(dead_code)]
#[path = "../../build.rs"]
mod build_script;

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

/// `build.rs` runs again when HEAD's reflog or its branch's changes: git appends to them on every
/// commit, also once the refs are packed and the branch has no file of its own, which left the
/// embedded commit stale (tenth audit J1). Run in this repo's own checkout.
#[test]
fn the_build_script_watches_the_reflogs() {
    let git_path = |name: &str| build_script::git(&["rev-parse", "--git-path", name]);
    if build_script::git(&["rev-parse", "--git-dir"]).is_none() {
        return; // not built from a git checkout
    }
    let watched = build_script::watched();
    let head_log = git_path("logs/HEAD").unwrap();
    assert!(Path::new(&head_log).exists(), "{head_log}");
    assert!(watched.contains(&head_log), "{watched:?}");
    if let Some(branch) = build_script::git(&["symbolic-ref", "-q", "HEAD"]) {
        let log = git_path(&format!("logs/{branch}")).unwrap();
        if Path::new(&log).exists() {
            assert!(watched.contains(&log), "{watched:?}");
        }
    }
}

#[test]
fn index_then_status_in_a_repo() {
    let dir = common::folder("cli", "index").0;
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

    let out = common::beacon(&repo, &home, &["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("never synced"));

    let out = common::beacon(&repo, &home, &["index"]);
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

    let out = common::beacon(&repo, &home, &["status"]);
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
    let dir = common::folder("cli", "norepo").0;
    let out = common::beacon(&dir, &dir.join("home"), &["status"]);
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
    let dir = common::folder("cli", "locate").0;
    let home = dir.join("home");
    let out = common::beacon(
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
    let dir = common::folder("cli", "sizes").0;
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = common::beacon(&dir, &home, &["status", "--sizes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("no index file at"),
        "{}",
        stderr(&out)
    );

    let sizes = || {
        let out = common::beacon(&dir, &home, &["status", "--sizes"]);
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

/// The entries of `dir` other than `.git`, sorted.
fn entries_besides_git(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".git")
        .collect();
    out.sort();
    out
}

/// A `BEACON_HOME` that is not absolute would put Beacon's state inside the folder it runs in
/// (a repo it indexes): every command refuses it, and nothing is created.
#[test]
fn a_relative_beacon_home_is_refused() {
    let (_dir, repo) = common::repo("cli", "relative_home");
    let mut values = vec!["rel-home".to_string()];
    if cfg!(windows) {
        // Drive-relative: the current folder of that drive, here the repo.
        values.push(format!("{}rel-home", &repo.to_string_lossy()[..2]));
    }
    for value in &values {
        for args in [
            &["index"][..],
            &["status"],
            &["locate", "x"],
            &["impact", "--changed"],
            &["daemon", "--stop"],
            &["daemon"],
            &["serve", "--mcp"],
        ] {
            let out = common::beacon(&repo, Path::new(value), args);
            assert_eq!(out.status.code(), Some(1), "{args:?} {value}: {out:?}");
            assert!(
                stderr(&out).contains(&format!("BEACON_HOME must be an absolute path: {value}")),
                "{args:?} {value}: {out:?}"
            );
        }
        // The hook commands keep their rule: exit 0, print nothing.
        let input = format!(
            "{{\"session_id\": \"s\", \"cwd\": {:?}, \"tool_name\": \"Read\", \"tool_input\": {{\"file_path\": \"a.ts\"}}}}",
            repo.to_string_lossy()
        );
        for event in ["session-start", "post-tool"] {
            let mut child = Command::new(env!("CARGO_BIN_EXE_beacon"))
                .args(["hook", event])
                .current_dir(&repo)
                .env("BEACON_HOME", value)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert_eq!(out.status.code(), Some(0), "{event} {value}: {out:?}");
            assert!(out.stdout.is_empty(), "{event} {value}: {out:?}");
        }
    }
    assert!(
        entries_besides_git(&repo).is_empty(),
        "{:?}",
        entries_besides_git(&repo)
    );
}

/// R13: a reader that closes the pipe after the first line (`beacon graph map --json | head -1`)
/// ends the command quietly, with the status a shell gives a process its closed pipe stopped
/// (141), and no panic text.
#[test]
fn a_closed_stdout_ends_a_command_quietly() {
    use std::io::BufRead;
    use std::process::Stdio;
    let (dir, repo) = common::repo("cli", "closed_pipe");
    let home = dir.join("home");
    let _guard = Guard(home.clone());
    // About 250 KB of JSON, more than any pipe holds.
    for i in 0..2000 {
        common::write(
            &repo,
            &format!("src/f{i}.ts"),
            &format!("export const v{i} = {i};\n"),
        );
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    assert!(common::beacon(&repo, &home, &["index"]).status.success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["graph", "map", "--json"])
        .current_dir(&repo)
        .env("BEACON_HOME", &home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    assert_eq!(first.trim_end(), "{");
    drop(out);
    let done = child.wait_with_output().unwrap();
    let err = stderr(&done);
    assert!(!err.contains("panicked"), "{err}");
    assert!(err.is_empty(), "{err}");
    assert_eq!(done.status.code(), Some(141));
}

/// Decision 0066: a test's shared folder goes when its test ends, and the sweep at a test
/// binary's start removes only folders `common::folder` names whose process is gone.
#[test]
fn test_folders_go_at_their_tests_end_and_the_sweep_takes_only_dead_runs() {
    // Each test runs on its own thread; the folder goes when that thread ends.
    let dir = std::thread::spawn(|| common::folder("cli", "ends").0)
        .join()
        .unwrap();
    assert!(!dir.exists(), "{dir:?}");

    assert_eq!(common::run_pid("beacon-hook-123-gate"), Some(123));
    assert_eq!(common::run_pid("beacon-extractor-safety-9-a-b"), Some(9));
    for other in [
        "beacon-page-123456",
        "beacon-state-v1-123",
        "beacon-ops-keep-123",
        "beacon-hook-123",
        "beacon-123-x",
        "beacon-Hook-1-x",
        "beacon-hook--1-x",
        "shop-hook-1-x",
    ] {
        assert_eq!(common::run_pid(other), None, "{other}");
    }

    let mut ended = Command::new(common::exe())
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    ended.wait().unwrap();
    let mut running = Command::new("git")
        .args(["cat-file", "--batch"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let temp = std::env::temp_dir();
    let dead = temp.join(format!("beacon-cli-{}-swept", ended.id()));
    let live = temp.join(format!("beacon-cli-{}-kept", running.id()));
    let file = temp.join(format!("beacon-cli-{}-file", ended.id()));
    let mine = common::folder("cli", "mine").0;
    for d in [&dead, &live] {
        std::fs::create_dir_all(d.join("home")).unwrap();
    }
    std::fs::write(&file, "").unwrap();
    common::sweep();
    let live_kept = live.exists();
    let file_kept = file.exists();
    let _ = std::fs::remove_dir_all(&live);
    let _ = std::fs::remove_file(&file);
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(live_kept && file_kept && mine.exists());
    // Unless the ended process's pid was taken again meanwhile.
    if beacon::daemon::spawn::is_gone(ended.id()) {
        assert!(!dead.exists(), "{dead:?}");
    }
    let _ = std::fs::remove_dir_all(&dead);
}
