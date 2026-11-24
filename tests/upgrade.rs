//! `beacon upgrade`, the guard that keeps development builds out of the user's own home, and the
//! rule that only the same program file replaces that home's daemon (decision 0053). Everything
//! runs in a scratch folder: the "installed" program is a copy in it, and the user's own home is
//! simulated with `BEACON_TEST_USER_HOME` (on Windows the system's home folder does not follow
//! `USERPROFILE`), so no test runs with the real home, the real install or the real settings.

mod common;

use common::{Guard, git};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// A scratch folder standing in for the user's home folder: `.beacon` in it is the user's own
/// Beacon home, `bin/` holds the installed program, `claude/` Claude Code's settings.
struct Scratch {
    dir: PathBuf,
    home: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let (dir, _) = common::folder("upgrade", name);
        let home = dir.join(".beacon");
        Scratch { dir, home }
    }

    fn installed(&self) -> PathBuf {
        self.dir.join("bin").join(exe_name())
    }

    fn claude(&self) -> PathBuf {
        self.dir.join("claude")
    }

    /// `program args` in the scratch folder, with the scratch home as the user's own.
    fn cmd(&self, program: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(program);
        c.args(args)
            .current_dir(&self.dir)
            .env("BEACON_HOME", &self.home)
            .env("BEACON_TEST_USER_HOME", &self.dir)
            .env("CLAUDE_CONFIG_DIR", self.claude())
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn run(&self, program: &Path, args: &[&str]) -> Output {
        common::spawn_copy(&mut self.cmd(program, args))
            .wait_with_output()
            .unwrap()
    }

    /// `beacon upgrade` from the built binary into the installed copy.
    fn upgrade(&self, extra: &[&str]) -> Output {
        let to = self.installed();
        let claude = self.claude();
        let mut args = vec![
            "upgrade",
            "--to",
            to.to_str().unwrap(),
            "--claude-dir",
            claude.to_str().unwrap(),
        ];
        args.extend(extra);
        self.run(common::exe(), &args)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn exe_name() -> String {
    format!("beacon{}", std::env::consts::EXE_SUFFIX)
}

/// Copies the built binary to `path`, modified `secs` seconds ago, so its stamp differs from the
/// built binary's and from other copies'.
fn copy_exe(path: &Path, secs: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(common::exe(), path).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).into_owned()
}

/// The running daemon's pid and program file, if one runs.
fn ping(home: &Path) -> Option<(u64, String)> {
    let mut c = beacon::client::Client::connect_existing(home).unwrap()?;
    let p = c.call("ping", Value::Null).unwrap();
    Some((p["pid"].as_u64()?, p["exe"].as_str()?.to_string()))
}

fn version(program: &Path) -> String {
    text(
        &Command::new(program)
            .arg("--version")
            .output()
            .unwrap()
            .stdout,
    )
}

/// The page's address `beacon ui --no-open` printed: its first line.
fn page(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    text(&out.stdout).lines().next().unwrap().to_string()
}

#[test]
fn upgrade_installs_this_build_where_the_settings_point_and_keeps_the_page() {
    let s = Scratch::new("install");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    // The installed program serves the page; a state file at this build's version.
    let url = page(&s.run(&installed, &["ui", "--no-open"]));
    let (old_pid, old_exe) = ping(&s.home).unwrap();
    assert!(beacon::home::same_path(Path::new(&old_exe), &installed));
    drop(beacon::state::State::open(&s.home.join("state.db")).unwrap());
    // Claude Code's settings name the installed program: no --to needed.
    common::write(
        &s.claude(),
        ".claude.json",
        &serde_json::json!({"mcpServers": {"beacon": {"type": "stdio",
            "command": installed.to_string_lossy(), "args": ["serve", "--mcp"]}}})
        .to_string(),
    );
    let claude = s.claude();
    let out = s.run(
        common::exe(),
        &["upgrade", "--claude-dir", claude.to_str().unwrap()],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains(&format!(
            "installs into: {} (the program the MCP server `beacon` in",
            installed.display()
        )),
        "{stdout}"
    );
    assert!(!stdout.contains("state.db to"), "{stdout}");
    assert!(stdout.contains("stopped the Beacon daemon"), "{stdout}");
    assert!(
        stdout.contains(&format!("copied this program to {}", installed.display())),
        "{stdout}"
    );
    // The new daemon serves the page at the same address, from the installed program.
    assert!(
        stdout.contains(&format!("starting the daemon and its page:\n{url}\n"))
            || stdout.contains(&format!("starting the daemon and its page:\r\n{url}\r\n")),
        "{stdout}"
    );
    assert!(stdout.contains("beacon doctor:\n"), "{stdout}");
    assert!(stdout.contains("and runs this build"), "{stdout}");
    let v = version(common::exe());
    assert!(
        stdout.contains(&format!("installed now: {}", v.trim())),
        "{stdout}"
    );
    let (pid, exe) = ping(&s.home).unwrap();
    assert_ne!(pid, old_pid);
    assert!(beacon::home::same_path(Path::new(&exe), &installed));
    assert_eq!(
        std::fs::metadata(&installed).unwrap().len(),
        std::fs::metadata(common::exe()).unwrap().len()
    );
    let old: Vec<PathBuf> = beacon::desktop::old_programs(&installed);
    if cfg!(windows) {
        assert_eq!(old, [s.dir.join("bin").join("beacon.old.exe")]);
        assert!(
            stdout.contains("moved the old program aside to"),
            "{stdout}"
        );
    } else {
        assert!(old.is_empty(), "{old:?}");
    }
    // No temp file is left beside it.
    let names: Vec<String> = std::fs::read_dir(s.dir.join("bin"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

/// A dry run changes nothing; the real run copies `state.db` aside first when this build moves
/// it to a new version, and re-indexes the listed repos when the index format changed.
#[test]
fn a_dry_run_changes_nothing_and_the_run_backs_up_state_and_reindexes() {
    let s = Scratch::new("state");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    let repo = s.dir.join("repo");
    common::init(&repo);
    common::write(&repo, "src/app.ts", "export function run() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let out = s.run(&installed, &["repo", "add", repo.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(s.run(&installed, &["daemon", "--stop"]).status.success());
    // An older state file (version 0, one row of its own) and an index of another format.
    let state = s.home.join("state.db");
    for f in ["state.db", "state.db-wal", "state.db-shm"] {
        let _ = std::fs::remove_file(s.home.join(f));
    }
    let conn = rusqlite::Connection::open(&state).unwrap();
    conn.execute_batch("CREATE TABLE marker(x); INSERT INTO marker VALUES (7);")
        .unwrap();
    drop(conn);
    let conn = rusqlite::Connection::open(s.home.join("index.db")).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    drop(conn);
    let before = std::fs::read_dir(&s.home).unwrap().count();
    let stamp = beacon::daemon::ExeStamp::of(&installed).unwrap();

    let out = s.upgrade(&["--dry-run"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout.contains("dry run: nothing is changed"), "{stdout}");
    assert!(stdout.contains("- copy state.db to "), "{stdout}");
    assert!(stdout.contains("from version 0 to "), "{stdout}");
    assert!(stdout.contains("- no daemon to stop"), "{stdout}");
    assert!(stdout.contains("- copy this program to"), "{stdout}");
    assert!(
        stdout.contains(
            "- re-index the 1 listed repos in the background (the index format moves from 1 to"
        ),
        "{stdout}"
    );
    assert_eq!(std::fs::read_dir(&s.home).unwrap().count(), before);
    assert_eq!(beacon::daemon::ExeStamp::of(&installed).unwrap(), stamp);
    assert!(beacon::desktop::old_programs(&installed).is_empty());
    assert!(ping(&s.home).is_none());

    let out = s.upgrade(&[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    let date = &beacon::report::iso(time::OffsetDateTime::now_utc())[..10];
    let backup = s
        .home
        .join(format!("state-0-backup-{date}"))
        .join("state.db");
    assert!(
        stdout.contains(&format!(
            "copied state.db to {}",
            backup.parent().unwrap().display()
        )),
        "{stdout}"
    );
    let conn = rusqlite::Connection::open(&backup).unwrap();
    let v: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    let x: i64 = conn
        .query_row("SELECT x FROM marker", [], |r| r.get(0))
        .unwrap();
    assert_eq!((v, x), (0, 7));
    assert!(
        stdout.contains(
            "the index format moves from 1 to 17: started re-indexing 1 listed repos in the \
             background"
        ),
        "{stdout}"
    );
    // The daemon indexes the repo on its own; `status` does not index.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let mut c = s.cmd(&installed, &["status"]);
        c.current_dir(&repo);
        let out = common::spawn_copy(&mut c).wait_with_output().unwrap();
        let status = text(&out.stdout);
        if status.contains("symbols: 1") {
            break;
        }
        assert!(Instant::now() < deadline, "{status}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn upgrade_refuses_to_overwrite_itself() {
    let s = Scratch::new("itself");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let stamp = beacon::daemon::ExeStamp::of(&installed).unwrap();
    let to = installed.to_str().unwrap();
    let out = s.run(&installed, &["upgrade", "--to", to]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        text(&out.stderr).contains("is this program itself"),
        "{out:?}"
    );
    // Also when it is the program Claude Code's settings run.
    common::write(
        &s.claude(),
        "settings.json",
        &serde_json::json!({"hooks": {"PostToolUse": [{"matcher": "Read", "hooks": [
            {"type": "command", "command": to, "args": ["hook", "post-tool"]}]}]}})
        .to_string(),
    );
    let claude = s.claude();
    let out = s.run(
        &installed,
        &["upgrade", "--claude-dir", claude.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        text(&out.stderr).contains("is this program itself"),
        "{out:?}"
    );
    assert_eq!(beacon::daemon::ExeStamp::of(&installed).unwrap(), stamp);
    assert!(!s.home.exists());
}

/// Windows cannot delete a program a process runs: such an old program is kept, the next one
/// takes the next name, and a later upgrade deletes both once nothing runs them.
#[cfg(windows)]
#[test]
fn an_old_program_a_process_still_runs_is_kept() {
    let s = Scratch::new("held");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    // A hook waiting for its input holds the installed program, as an open session's MCP
    // process does.
    let mut holder = s.cmd(&installed, &["hook", "post-tool"]);
    holder.stdin(Stdio::piped());
    let mut holder = common::spawn_copy(&mut holder);
    let bin = s.dir.join("bin");
    let out = s.upgrade(&[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        beacon::desktop::old_programs(&installed),
        [bin.join("beacon.old.exe")]
    );
    let out = s.upgrade(&[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains(&format!(
            "kept {}: a process still runs it",
            bin.join("beacon.old.exe").display()
        )),
        "{stdout}"
    );
    assert_eq!(
        beacon::desktop::old_programs(&installed),
        [bin.join("beacon.old.exe"), bin.join("beacon.old2.exe")]
    );
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    let out = s.upgrade(&[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout.contains("deleted "), "{stdout}");
    assert_eq!(
        beacon::desktop::old_programs(&installed),
        [bin.join("beacon.old.exe")]
    );
}

#[test]
fn old_program_names() {
    let s = Scratch::new("names");
    let bin = s.dir.join("bin");
    let target = bin.join("beacon.exe");
    std::fs::create_dir_all(&bin).unwrap();
    assert_eq!(
        beacon::desktop::aside_name(&target),
        bin.join("beacon.old.exe")
    );
    for name in [
        "beacon.old.exe",
        "beacon.old3.exe",
        "Beacon.Old12.EXE",
        "beacon.exe",
        "beacon.older.exe",
        "beacon.old.exe.tmp",
        "other.old.exe",
    ] {
        std::fs::write(bin.join(name), "").unwrap();
    }
    let mut names: Vec<String> = beacon::desktop::old_programs(&target)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_lowercase())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["beacon.old.exe", "beacon.old12.exe", "beacon.old3.exe"]
    );
    assert_eq!(
        beacon::desktop::aside_name(&target),
        bin.join("beacon.old2.exe")
    );
    let plain = bin.join("beacon");
    assert_eq!(beacon::desktop::aside_name(&plain), bin.join("beacon.old"));
}

/// A build under `target/release` refuses the user's own home on every command but `upgrade`,
/// `--version` and `help`, with one line; its hooks exit 0 and print nothing.
#[test]
fn a_development_build_refuses_the_users_own_home() {
    let s = Scratch::new("guard");
    let dev = s.dir.join("target").join("release").join(exe_name());
    copy_exe(&dev, 60);
    let logs = s.dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let out_file = s.dir.join("baseline.md");
    let refused = |out: &Output, what: &str| {
        assert_eq!(out.status.code(), Some(1), "{what}: {out:?}");
        let err = text(&out.stderr);
        assert_eq!(err.trim_end().lines().count(), 1, "{what}: {err}");
        assert!(err.contains("is a development build"), "{what}: {err}");
        assert!(
            err.contains("set BEACON_HOME to a scratch absolute path"),
            "{what}: {err}"
        );
        assert!(err.contains(" upgrade`"), "{what}: {err}");
    };
    for args in [
        &["status"][..],
        &["locate", "x"],
        &["repo", "list"],
        &["daemon", "--stop"],
        &["daemon"],
        &["serve", "--mcp"],
        &["doctor"],
        &[
            "baseline",
            "--logs",
            logs.to_str().unwrap(),
            "--out",
            out_file.to_str().unwrap(),
        ],
    ] {
        refused(&s.run(&dev, args), &format!("{args:?}"));
    }
    // With BEACON_HOME unset the home is the user's own too (here the scratch one).
    for args in [&["status"][..], &["locate", "x"]] {
        let mut c = s.cmd(&dev, args);
        c.env_remove("BEACON_HOME");
        refused(
            &common::spawn_copy(&mut c).wait_with_output().unwrap(),
            &format!("unset {args:?}"),
        );
    }
    for args in [&["--version"][..], &["help"], &["--help"]] {
        let out = s.run(&dev, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
    let input = format!(
        "{{\"session_id\": \"s\", \"cwd\": {:?}, \"tool_name\": \"Read\", \"source\": \"startup\", \
         \"tool_input\": {{\"file_path\": \"a.ts\"}}}}",
        s.dir.to_string_lossy()
    );
    for event in ["session-start", "post-tool", "pre-tool"] {
        let mut c = s.cmd(&dev, &["hook", event]);
        c.stdin(Stdio::piped());
        let mut child = common::spawn_copy(&mut c);
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{event}: {out:?}");
        assert!(
            out.stdout.is_empty() && out.stderr.is_empty(),
            "{event}: {out:?}"
        );
    }
    // `upgrade` is how such a build installs.
    let to = s.installed();
    let claude = s.claude();
    let out = s.run(
        &dev,
        &[
            "upgrade",
            "--dry-run",
            "--to",
            to.to_str().unwrap(),
            "--claude-dir",
            claude.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    assert!(
        text(&out.stdout).contains("- copy this program to"),
        "{out:?}"
    );
    assert!(!s.home.exists());
    assert!(!to.exists());
    // Another home is fine.
    let other = s.dir.join("other-home");
    let mut c = s.cmd(&dev, &["daemon", "--stop"]);
    c.env("BEACON_HOME", &other);
    let out = common::spawn_copy(&mut c).wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        text(&out.stdout).contains("no Beacon daemon is running"),
        "{out:?}"
    );
}

/// In the user's own home a client replaces the daemon only when it runs from the same program
/// file (an upgrade replaced that file); a client of another file gets an error. In another
/// home any newer client replaces it, as before.
#[test]
fn the_users_home_is_replaced_only_from_the_same_program_file() {
    let s = Scratch::new("same_path");
    let a = s.dir.join("a").join(exe_name());
    let b = s.dir.join("b").join(exe_name());
    copy_exe(&a, 3600);
    copy_exe(&b, 1800);
    let _guard = Guard(s.home.clone());
    assert!(s.run(&a, &["repo", "list"]).status.success());
    let (pid, exe) = ping(&s.home).unwrap();
    assert!(beacon::home::same_path(Path::new(&exe), &a));

    let out = s.run(&b, &["repo", "list"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = text(&out.stderr);
    assert!(err.contains("another program file than this one"), "{err}");
    assert!(err.contains("beacon daemon --stop"), "{err}");
    assert_eq!(ping(&s.home).unwrap().0, pid);

    // A new build at the same path, as an upgrade leaves it: it replaces the daemon.
    std::fs::rename(&a, s.dir.join("a").join("aside")).unwrap();
    copy_exe(&a, 600);
    let out = s.run(&a, &["repo", "list"]);
    assert!(out.status.success(), "{out:?}");
    let (new_pid, exe) = ping(&s.home).unwrap();
    assert_ne!(new_pid, pid);
    assert!(beacon::home::same_path(Path::new(&exe), &a));

    // Another home: the other file replaces it.
    let other = s.dir.join("other-home");
    let _other_guard = Guard(other.clone());
    let run_in = |program: &Path| {
        let mut c = s.cmd(program, &["repo", "list"]);
        c.env("BEACON_HOME", &other);
        common::spawn_copy(&mut c).wait_with_output().unwrap()
    };
    assert!(run_in(&a).status.success());
    let (pid, _) = ping(&other).unwrap();
    let out = run_in(&b);
    assert!(out.status.success(), "{out:?}");
    let (new_pid, exe) = ping(&other).unwrap();
    assert_ne!(new_pid, pid);
    assert!(beacon::home::same_path(Path::new(&exe), &b));
}
