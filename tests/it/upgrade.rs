//! `beacon upgrade`, the guard that keeps development builds out of the user's own home, and the
//! rule that only the same program file replaces that home's daemon (decision 0053). Everything
//! runs in a scratch folder: the "installed" program is a copy in it, and the user's own home is
//! simulated with `BEACON_TEST_USER_HOME` (on Windows the system's home folder does not follow
//! `USERPROFILE`), so no test runs with the real home, the real install or the real settings.

use crate::common;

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

    /// `program args` in the scratch folder, with the scratch home as the user's own. The check
    /// for a newer release is off: a copy outside `target/` would otherwise reach GitHub (decision
    /// 0057), and the programs it starts (the installed copy's `doctor`, a daemon) inherit it.
    fn cmd(&self, program: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(program);
        c.args(args)
            .current_dir(&self.dir)
            .env("BEACON_UPDATE_URL", "off")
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
            .env("BEACON_UPDATE_URL", "off")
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
    // The old program is kept aside on both systems, for a rollback.
    let old: Vec<PathBuf> = beacon::upgrade::old_programs(&installed);
    let aside = s
        .dir
        .join("bin")
        .join(format!("beacon.old{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(old, std::slice::from_ref(&aside));
    assert!(
        stdout.contains(&format!(
            "moved the old program aside to {}",
            aside.display()
        )),
        "{stdout}"
    );
    // No temp file is left beside it.
    let names: Vec<String> = std::fs::read_dir(s.dir.join("bin"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

/// The `old_beacon` example, a stand-in for an installed Beacon older than the stop hook; cargo
/// builds it and reports where the executable is.
fn old_beacon() -> &'static Path {
    static OLD: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    OLD.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = Command::new(cargo)
            .args(["build", "--example", "old_beacon", "--message-format=json"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "old_beacon")
            .and_then(|m| m["executable"].as_str().map(PathBuf::from))
            .unwrap_or_else(|| panic!("cargo build --example old_beacon: {out:?}"))
    })
}

/// Decision 0084: an install from a build before the stop hook (the `old_beacon` stand-in, which
/// reports 0.3.2) gets its three entries from `upgrade`, running the installed program, beside
/// the user's own `Stop` group; the hooks there are left as they are, one the user removed is
/// not added back (audit 53 M4), and settings without Beacon's hooks get none. Upgrading from
/// this build itself adds nothing once it is at the stop hook's version (audit 53 S1).
#[test]
fn upgrade_adds_the_stop_hooks_to_an_install_with_hooks() {
    use beacon::settings::{handback_group, post_group, pre_group, session_group, stop_group};
    let s = Scratch::new("stop-hooks");
    let installed = s.installed();
    let old = || {
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::copy(old_beacon(), &installed).unwrap();
    };
    old();
    let _guard = Guard(s.home.clone());
    let exe = installed.to_string_lossy().into_owned();
    let mine = serde_json::json!({"hooks": [{"type": "command", "command": "notify-done"}]});
    // No PreToolUse: the user removed it.
    let older = serde_json::json!({"model": "opus", "hooks": {
        "SessionStart": [session_group(&exe)],
        "PostToolUse": [post_group(&exe)],
        "Stop": [mine],
    }});
    let file = s.claude().join("settings.json");
    common::write(&s.claude(), "settings.json", &older.to_string());

    let out = s.upgrade(&["--dry-run"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains("installed: beacon 0.3.2 (test)"),
        "{stdout}"
    );
    assert!(stdout.contains("- add hooks.Stop: "), "{stdout}");
    assert!(stdout.contains("- add hooks.SubagentStop: "), "{stdout}");
    assert!(stdout.contains("- add hooks.PreToolUse: "), "{stdout}");
    // Decision 0085: the hook for failed commands is named, never written.
    let named = "note: no PostToolUseFailure hook";
    assert!(stdout.contains(named), "{stdout}");
    assert!(!stdout.contains("add hooks.PostToolUseFailure"), "{stdout}");
    assert_eq!(read(&file), older);

    let out = s.upgrade(&[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout.contains("added hooks.Stop: "), "{stdout}");
    assert!(stdout.contains("added hooks.SubagentStop: "), "{stdout}");
    assert!(stdout.contains(named), "{stdout}");
    let mut want = older.clone();
    want["hooks"]["Stop"] = serde_json::json!([mine, stop_group(&exe)]);
    want["hooks"]["SubagentStop"] = serde_json::json!([stop_group(&exe)]);
    // Only the stop hook's own PreToolUse entry, not the pre-tool hook the user removed.
    want["hooks"]["PreToolUse"] = serde_json::json!([handback_group(&exe)]);
    assert_eq!(read(&file), want);
    assert!(
        !read(&file)
            .to_string()
            .contains(&pre_group(&exe).to_string())
    );
    assert!(file.with_extension("json.beacon-backup").is_file());

    // From this build itself: nothing once it is at the stop hook's version, even with an
    // entry removed; before that (no version raised yet on a branch) the same as from 0.3.2.
    let this = beacon::upgrade::version_numbers(beacon::cli::VERSION).unwrap();
    let older_than_hooks = this < beacon::upgrade::STOP_HOOKS_SINCE;
    let mut removed = want.clone();
    removed["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("SubagentStop");
    common::write(&s.claude(), "settings.json", &removed.to_string());
    let out = s.upgrade(&[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        text(&out.stdout).contains("added hooks.SubagentStop"),
        older_than_hooks,
        "{out:?}"
    );
    assert_eq!(
        read(&file),
        if older_than_hooks {
            want.clone()
        } else {
            removed
        }
    );

    // Settings without Beacon's hooks get none, from an older build too.
    old();
    let none = serde_json::json!({"model": "opus"});
    common::write(&s.claude(), "settings.json", &none.to_string());
    let out = s.upgrade(&[]);
    assert!(out.status.success(), "{out:?}");
    assert!(!text(&out.stdout).contains("hooks.Stop"), "{out:?}");
    assert!(!text(&out.stdout).contains(named), "{out:?}");
    assert_eq!(read(&file), none);
}

fn read(file: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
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
    let entries = |dir: &Path| {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let before = entries(&s.home);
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
    assert_eq!(entries(&s.home), before);
    assert_eq!(beacon::daemon::ExeStamp::of(&installed).unwrap(), stamp);
    assert!(beacon::upgrade::old_programs(&installed).is_empty());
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
            "the index format moves from 1 to 18: started re-indexing 1 listed repos in the \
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

/// Decision 0067: an index written under another format of one language than this build's
/// re-indexes in the background after the upgrade, that language's contents alone.
#[test]
fn a_changed_language_format_reindexes_that_language_after_the_upgrade() {
    let s = Scratch::new("lang-format");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    let repo = s.dir.join("repo");
    common::init(&repo);
    common::write(&repo, "src/app.ts", "export function run() {}\n");
    common::write(&repo, "src/lib.rs", "pub fn go() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let out = s.run(&installed, &["repo", "add", repo.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(s.run(&installed, &["daemon", "--stop"]).status.success());
    // As an index from a build before Rust's number was raised.
    let conn = rusqlite::Connection::open(s.home.join("index.db")).unwrap();
    let rust: i64 = conn
        .query_row(
            "SELECT format FROM lang_format WHERE lang = 'Rust'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute(
        "UPDATE lang_format SET format = ?1 WHERE lang = 'Rust'",
        [rust - 1],
    )
    .unwrap();
    drop(conn);
    let why = format!("the index format of Rust moves from {} to {rust}", rust - 1);

    let out = s.upgrade(&["--dry-run"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains(&format!(
            "- re-index the 1 listed repos in the background ({why})"
        )),
        "{stdout}"
    );

    let out = s.upgrade(&[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains(&format!(
            "{why}: started re-indexing 1 listed repos in the background"
        )),
        "{stdout}"
    );
    // The new daemon clears the one Rust content and indexes it again.
    let cleared = format!(
        "the index format of Rust moved from {} to {rust}: cleared 1 indexed contents",
        rust - 1
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let log = std::fs::read_to_string(s.home.join("daemon.log")).unwrap_or_default();
        let mut c = s.cmd(&installed, &["status"]);
        c.current_dir(&repo);
        let out = common::spawn_copy(&mut c).wait_with_output().unwrap();
        let status = text(&out.stdout);
        if log.contains(&cleared) && status.contains("symbols: 2") {
            break;
        }
        assert!(Instant::now() < deadline, "{status}\n{log}");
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
        beacon::upgrade::old_programs(&installed),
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
        beacon::upgrade::old_programs(&installed),
        [bin.join("beacon.old.exe"), bin.join("beacon.old2.exe")]
    );
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    let out = s.upgrade(&[]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout.contains("deleted "), "{stdout}");
    assert_eq!(
        beacon::upgrade::old_programs(&installed),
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
        beacon::upgrade::aside_name(&target),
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
    let mut names: Vec<String> = beacon::upgrade::old_programs(&target)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_lowercase())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["beacon.old.exe", "beacon.old12.exe", "beacon.old3.exe"]
    );
    assert_eq!(
        beacon::upgrade::aside_name(&target),
        bin.join("beacon.old2.exe")
    );
    let plain = bin.join("beacon");
    assert_eq!(beacon::upgrade::aside_name(&plain), bin.join("beacon.old"));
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
    // Asked for JSON, the refusal is the contract's error answer (decision 0050).
    for args in [&["status", "--json"][..], &["ledger", "--json"]] {
        let out = s.run(&dev, args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(answer["v"], 1, "{answer}");
        assert_eq!(answer["error"]["code"], "failed", "{answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains("is a development build"), "{message}");
    }
    let input = format!(
        "{{\"session_id\": \"s\", \"cwd\": {:?}, \"tool_name\": \"Read\", \"source\": \"startup\", \
         \"tool_input\": {{\"file_path\": \"a.ts\"}}}}",
        s.dir.to_string_lossy()
    );
    for event in ["session-start", "post-tool", "pre-tool", "stop"] {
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
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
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

/// Audit 15 G1: a shell whose `BEACON_HOME` names another home cannot upgrade the program the
/// user's own home runs: nothing changes, and that home's daemon keeps running.
#[test]
fn upgrade_refuses_a_home_that_is_not_the_users_own() {
    let s = Scratch::new("other_home");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    assert!(s.run(&installed, &["repo", "list"]).status.success());
    let (pid, _) = ping(&s.home).unwrap();
    let stamp = beacon::daemon::ExeStamp::of(&installed).unwrap();
    let other = s.dir.join("other");
    let to = installed.to_str().unwrap();
    for extra in [&[][..], &["--dry-run"]] {
        let mut c = s.cmd(common::exe(), &["upgrade", "--to", to]);
        c.args(extra).env("BEACON_HOME", &other);
        let out = common::spawn_copy(&mut c).wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let err = text(&out.stderr);
        assert!(err.contains("not your own Beacon home"), "{err}");
        assert!(err.contains("nothing installed"), "{err}");
        assert!(out.stdout.is_empty(), "{out:?}");
    }
    assert_eq!(beacon::daemon::ExeStamp::of(&installed).unwrap(), stamp);
    assert!(beacon::upgrade::old_programs(&installed).is_empty());
    assert_eq!(ping(&s.home).unwrap().0, pid);
    assert!(!other.exists());
}

/// Audit 15 G2 and G4: a `--to` that is a folder, in a folder that does not exist, or not a
/// Beacon program, and settings that name Beacon by a relative command or do not parse, are
/// refused before any step, with nothing changed.
#[test]
fn upgrade_refuses_a_target_it_cannot_be_sure_of() {
    let s = Scratch::new("targets");
    let notes = s.dir.join("tools").join("notes.txt");
    common::write(&s.dir, "tools/notes.txt", "my notes");
    let folder = s.dir.join("tools");
    let missing = s.dir.join("missing").join(exe_name());
    let refused = |out: &Output, want: &str| {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(text(&out.stderr).contains(want), "{want}: {out:?}");
        // Refused before any step: not even the header is printed.
        assert!(out.stdout.is_empty(), "{out:?}");
    };
    let to = |p: &Path| s.run(common::exe(), &["upgrade", "--to", p.to_str().unwrap()]);
    refused(&to(&notes), "is not named beacon");
    refused(&to(&folder), "is a folder");
    refused(&to(&missing), "its folder does not exist");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "my notes");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert!(!missing.parent().unwrap().exists());

    let claude = s.claude();
    let from_settings = || {
        s.run(
            common::exe(),
            &["upgrade", "--claude-dir", claude.to_str().unwrap()],
        )
    };
    common::write(
        &claude,
        ".claude.json",
        r#"{"mcpServers": {"beacon": {"type": "stdio", "command": "beacon", "args": ["serve", "--mcp"]}}}"#,
    );
    refused(&from_settings(), "as `beacon`, not by an absolute path");
    common::write(&claude, ".claude.json", "{");
    refused(&from_settings(), "cannot be read");
    common::write(&claude, ".claude.json", "{}");
    common::write(&claude, "settings.json", "{");
    refused(&from_settings(), "cannot be read");
    assert!(!s.dir.join(".cargo").exists());
    assert!(!s.home.exists());
}

/// Audit 15 G3: when the program just installed does not run, the upgrade is undone: the old
/// program is back and runs, and the command fails saying so; with no old program, the broken
/// copy is removed.
#[test]
fn an_installed_program_that_does_not_run_is_rolled_back() {
    let broken = |s: &Scratch| {
        let to = s.installed();
        let claude = s.claude();
        let mut c = s.cmd(
            common::exe(),
            &[
                "upgrade",
                "--to",
                to.to_str().unwrap(),
                "--claude-dir",
                claude.to_str().unwrap(),
            ],
        );
        c.env("BEACON_TEST_BROKEN_COPY", "1");
        common::spawn_copy(&mut c).wait_with_output().unwrap()
    };
    let s = Scratch::new("broken");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    let stamp = beacon::daemon::ExeStamp::of(&installed).unwrap();
    let out = broken(&s);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = text(&out.stderr);
    assert!(err.contains("the new program does not run"), "{err}");
    assert!(err.contains("the upgrade is undone"), "{err}");
    assert!(
        err.contains(&format!(
            "the old program is back at {}",
            installed.display()
        )),
        "{err}"
    );
    assert!(
        err.contains(&format!("installed now: {}", version(&installed).trim())),
        "{err}"
    );
    assert!(!text(&out.stdout).contains("installed now"), "{out:?}");
    assert!(
        err.contains("the daemon is stopped and starts again on the next call"),
        "{err}"
    );
    assert_eq!(beacon::daemon::ExeStamp::of(&installed).unwrap(), stamp);
    assert!(beacon::upgrade::old_programs(&installed).is_empty());

    // Audit 15 H1, H5: with the page on, the rollback starts the old program's daemon and page
    // again and says so; with a state.db copy made, the new build never opened state.db.
    let s = Scratch::new("broken_page");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    let url = page(&s.run(&installed, &["ui", "--no-open"]));
    assert!(s.run(&installed, &["daemon", "--stop"]).status.success());
    for f in ["state.db", "state.db-wal", "state.db-shm"] {
        let _ = std::fs::remove_file(s.home.join(f));
    }
    let conn = rusqlite::Connection::open(s.home.join("state.db")).unwrap();
    conn.execute_batch("CREATE TABLE marker(x); INSERT INTO marker VALUES (7);")
        .unwrap();
    drop(conn);
    let out = broken(&s);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let (stdout, err) = (text(&out.stdout), text(&out.stderr));
    assert!(stdout.contains("copied state.db to"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "starting the old program's daemon and page:\n{url}\n"
        )),
        "{stdout}"
    );
    assert!(
        err.contains("its daemon and page are running again"),
        "{err}"
    );
    assert!(!err.contains("is stopped"), "{err}");
    assert!(
        err.contains("the new build never opened state.db (its copy is in"),
        "{err}"
    );
    let (_, exe) = ping(&s.home).unwrap();
    assert!(beacon::home::same_path(Path::new(&exe), &installed));
    let user_version = |path: &Path| -> i64 {
        rusqlite::Connection::open(path)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    };
    let date = &beacon::report::iso(time::OffsetDateTime::now_utc())[..10];
    let backup = s
        .home
        .join(format!("state-0-backup-{date}"))
        .join("state.db");
    assert_eq!(user_version(&backup), 0);
    assert_eq!(user_version(&s.home.join("state.db")), 0);

    let fresh = Scratch::new("broken_fresh");
    std::fs::create_dir_all(fresh.installed().parent().unwrap()).unwrap();
    let out = broken(&fresh);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = text(&out.stderr);
    assert!(
        err.contains("there was no program there before, and the new one is removed"),
        "{err}"
    );
    assert!(!err.contains("old program"), "{err}");
    assert!(!fresh.installed().exists());
}

/// Audit 15 G7: an MCP process started before an upgrade (an open session) keeps answering
/// afterwards, against the new daemon, without replacing it: it compares the installed path it
/// read at its start, which now holds the new build.
#[test]
fn an_open_session_keeps_working_across_an_upgrade() {
    use std::io::{BufRead, BufReader, Write};
    let s = Scratch::new("session");
    let installed = s.installed();
    copy_exe(&installed, 3600);
    let _guard = Guard(s.home.clone());
    let repo = s.dir.join("repo");
    common::init(&repo);
    common::write(&repo, "src/app.ts", "export function runUpgrade() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let added = s.run(&installed, &["repo", "add", repo.to_str().unwrap()]);
    assert!(added.status.success(), "{added:?}");

    let mut c = s.cmd(&installed, &["serve", "--mcp"]);
    c.current_dir(&repo)
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = common::spawn_copy(&mut c);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut request = |id: u64, method: &str, params: Value| -> Value {
        let line =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let mut reply = String::new();
        assert!(stdout.read_line(&mut reply).unwrap() > 0, "no reply");
        serde_json::from_str(&reply).unwrap()
    };
    request(
        1,
        "initialize",
        serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}),
    );
    let locate = serde_json::json!({"name": "locate", "arguments": {"query": "runUpgrade"}});
    let answer = |found: &Value| {
        assert_eq!(found["result"].get("isError"), None, "{found}");
        let text = found["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("src/app.ts"), "{found}");
    };
    answer(&request(2, "tools/call", locate.clone()));
    let (before, _) = ping(&s.home).unwrap();

    let out = s.upgrade(&[]);
    assert!(out.status.success(), "{out:?}");
    let (after, exe) = ping(&s.home).unwrap();
    assert_ne!(after, before);
    assert!(beacon::home::same_path(Path::new(&exe), &installed));

    answer(&request(3, "tools/call", locate));
    // The session's call did not replace the new daemon.
    assert_eq!(ping(&s.home).unwrap().0, after);
    drop(stdin);
    assert!(child.wait().unwrap().success());
}
