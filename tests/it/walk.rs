//! Decision 0047: a refresh walks for untracked files only after a write the hooks recorded in
//! the worktree, when its last walk is `BEACON_WALK_MS` old (on the background thread, after
//! the answer), when the git index changed, or for a `read` of a path the view does not hold.
//! Each test uses its own Beacon home and stops its daemon in a guard.

use crate::common;

use beacon::client::Client;
use common::{Guard, exe, git, hook, stdout, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const ALPHA: &str = "export function alpha() {\n  return 1;\n}\n";

/// A fresh folder holding `repo/` with `src/a.ts` committed, and the path of its Beacon home.
fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("walk", name);
    write(&repo, "src/a.ts", ALPHA);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    (dir, repo, home)
}

/// Runs the binary in `dir`: every call refreshes, a walk is due after `walk_ms`, traced, and
/// the daemon it starts answers `test.sleep`.
fn beacon(dir: &Path, home: &Path, walk_ms: &str, args: &[&str]) -> Output {
    Command::new(exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .env("BEACON_WALK_MS", walk_ms)
        .env("BEACON_TRACE", "1")
        .env("BEACON_TEST_SLEEP", "1")
        .output()
        .unwrap()
}

/// Long enough that no walk falls due by age during a test.
const NEVER: &str = "600000";

fn locate(dir: &Path, home: &Path, query: &str) -> String {
    stdout(&beacon(dir, home, NEVER, &["locate", query]))
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Feeds the post-tool hook one call of `tool` made from `cwd`.
fn post(home: &Path, cwd: &Path, tool: &str, input: Value) {
    let v = json!({
        "session_id": "walk-session",
        "cwd": s(cwd),
        "hook_event_name": "PostToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_response": {"stdout": ""},
    });
    let out = hook(home, "post-tool", &v.to_string(), None);
    assert!(out.stdout.is_empty(), "{out:?}");
}

/// Lets the second of the last hook row pass and refreshes once more, so the next refresh has
/// no write at or after its last walk (the hooks' rows have whole seconds).
fn settle(dir: &Path, home: &Path) {
    std::thread::sleep(Duration::from_millis(1100));
    locate(dir, home, "alpha");
}

fn log(home: &Path) -> String {
    std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default()
}

#[test]
fn a_new_untracked_file_shows_after_a_recorded_write() {
    let (dir, repo, home) = setup("write");
    let guard = Guard(home.clone());
    assert!(locate(&repo, &home, "alpha").contains("src/a.ts"));
    write(
        &repo,
        "src/fresh.ts",
        "export function freshlyWritten() {}\n",
    );
    // No write recorded and the last walk is recent: the tracked files only.
    assert!(!locate(&repo, &home, "freshlyWritten").contains("src/fresh.ts"));
    post(
        &home,
        &repo,
        "Write",
        json!({"file_path": s(&repo.join("src/fresh.ts")), "content": "x"}),
    );
    assert!(locate(&repo, &home, "freshlyWritten").contains("src/fresh.ts"));
    let log = log(&home);
    for key in ["walk=first", "walk=skip", "walk=write"] {
        assert!(log.contains(key), "{key}: {log}");
    }
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_untracked_file_shows_after_a_recorded_shell_call() {
    let (dir, repo, home) = setup("shell");
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    // A command that is neither a read nor a search, from the worktree's folder.
    write(&repo, "gen/one.ts", "export function generatedOne() {}\n");
    assert!(!locate(&repo, &home, "generatedOne").contains("gen/one.ts"));
    post(&home, &repo, "Bash", json!({"command": "node codegen.js"}));
    assert!(locate(&repo, &home, "generatedOne").contains("gen/one.ts"));

    // From a folder in no repo, after `cd <worktree> &&`, as a read: it counts too.
    settle(&repo, &home);
    write(&repo, "gen/two.ts", "export function generatedTwo() {}\n");
    assert!(!locate(&repo, &home, "generatedTwo").contains("gen/two.ts"));
    let cmd = format!("cd \"{}\" && cat src/a.ts", s(&repo));
    post(&home, &dir, "PowerShell", json!({ "command": cmd }));
    assert!(locate(&repo, &home, "generatedTwo").contains("gen/two.ts"));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Waits up to 20 seconds for a trace line of the background thread's refresh holding
/// `key`, and returns it.
fn queued_refresh(home: &Path, key: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let found = log(home)
            .lines()
            .filter_map(|l| l.split_once("Z trace refresh ").map(|(_, t)| t.to_string()))
            .find(|t| t.contains(key));
        match found {
            Some(t) => return t,
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            None => panic!("no queued refresh with {key}: {}", log(home)),
        }
    }
}

/// Decision 0047, 2026-11-24: a walk due only by age is left to the background thread; the
/// call answers from the current view, and the walk runs right after it.
#[test]
fn a_walk_due_by_age_runs_after_the_answer() {
    let (dir, repo, home) = setup("age");
    let guard = Guard(home.clone());
    let walk_ms = "3000";
    stdout(&beacon(&repo, &home, walk_ms, &["locate", "alpha"]));
    std::thread::sleep(Duration::from_millis(3200));
    // Written now, after the last walk and just before a call due by age: answered without it.
    write(&repo, "src/later.ts", "export function walkedLater() {}\n");
    let out = stdout(&beacon(&repo, &home, walk_ms, &["locate", "walkedLater"]));
    assert!(!out.contains("src/later.ts"), "{out}");
    assert!(log(&home).contains("walk=later"), "{}", log(&home));
    // The background thread walks once the call has answered; the next call has the file.
    queued_refresh(&home, "walk=age");
    let out = stdout(&beacon(&repo, &home, walk_ms, &["locate", "walkedLater"]));
    assert!(out.contains("src/later.ts"), "{out}");
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sends `test.sleep` for `ms` (no lock) on a connection of its own, so the daemon has a
/// request in progress until it ends; the thread ends with the answer.
fn busy(home: &Path, ms: u64) -> std::thread::JoinHandle<()> {
    let home = home.to_path_buf();
    std::thread::spawn(move || {
        let mut c = Client::connect_existing(&home).unwrap().unwrap();
        c.call("test.sleep", json!({ "ms": ms })).unwrap();
    })
}

/// The worktree roots the index holds.
fn synced_roots(home: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(home.join("index.db")).unwrap();
    conn.prepare("SELECT root FROM worktree")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// Audit 14 S1: a worktree queued for the background thread and then dropped by
/// `repo forget` does not come back without a call from it.
#[test]
fn a_forgotten_worktree_is_not_refreshed_by_the_queue() {
    let (dir, repo, home) = setup("forget-queued");
    let guard = Guard(home.clone());
    let walk_ms = "1000";
    stdout(&beacon(&repo, &home, walk_ms, &["locate", "alpha"]));
    std::thread::sleep(Duration::from_millis(1200));
    // A request in progress keeps the queued walk waiting.
    let held = busy(&home, 3000);
    std::thread::sleep(Duration::from_millis(200));
    stdout(&beacon(&repo, &home, walk_ms, &["locate", "alpha"]));
    assert!(log(&home).contains("walk=later"), "{}", log(&home));
    let root = s(&repo);
    let out = stdout(&beacon(&dir, &home, walk_ms, &["repo", "forget", &root]));
    assert!(out.contains("synced again on the next call"), "{out}");
    held.join().unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    // No sync of the forgotten worktree after the forget.
    let log = log(&home);
    let (_, after) = log
        .split_once("trace repo.forget")
        .unwrap_or_else(|| panic!("{log}"));
    assert!(!after.contains("walk=first"), "{log}");
    assert_eq!(synced_roots(&home), Vec::<String>::new(), "{log}");
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 S2: requests that overlap without a pause do not put the queued walk off for
/// ever; a new untracked file shows while they go on.
#[test]
fn a_queued_walk_runs_while_requests_keep_overlapping() {
    let (dir, repo, home) = setup("stream");
    let guard = Guard(home.clone());
    let walk_ms = "1000";
    stdout(&beacon(&repo, &home, walk_ms, &["locate", "alpha"]));
    write(
        &repo,
        "src/stream.ts",
        "export function walkedInStream() {}\n",
    );
    std::thread::sleep(Duration::from_millis(1200));
    // Requests of 400 ms every 200 ms for 9 s: one is always in progress.
    let start = Instant::now();
    let stream = std::thread::spawn({
        let home = home.clone();
        move || {
            let mut sleepers = Vec::new();
            while start.elapsed() < Duration::from_secs(9) {
                sleepers.push(busy(&home, 400));
                std::thread::sleep(Duration::from_millis(200));
            }
            for t in sleepers {
                t.join().unwrap();
            }
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    let mut found = None;
    while found.is_none() && start.elapsed() < Duration::from_secs(7) {
        let out = stdout(&beacon(
            &repo,
            &home,
            walk_ms,
            &["locate", "walkedInStream"],
        ));
        if out.contains("src/stream.ts") {
            found = Some(start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let during = start.elapsed() < Duration::from_secs(9);
    stream.join().unwrap();
    assert!(found.is_some() && during, "{found:?} {}", log(&home));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 S3: a background refresh that fails writes its error to `daemon.log`; here the
/// queued worktree's folder is gone when the thread gets to it.
#[test]
fn a_failed_background_refresh_is_logged() {
    let (dir, repo, home) = setup("bg-error");
    let guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    let walk_ms = "1000";
    stdout(&beacon(&wt2, &home, walk_ms, &["locate", "alpha"]));
    std::thread::sleep(Duration::from_millis(1200));
    let held = busy(&home, 3000);
    std::thread::sleep(Duration::from_millis(200));
    stdout(&beacon(&wt2, &home, walk_ms, &["locate", "alpha"]));
    assert!(log(&home).contains("walk=later"), "{}", log(&home));
    std::fs::remove_dir_all(&wt2).unwrap();
    held.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !log(&home).contains("error: background refresh ") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = log(&home);
    let line = log
        .lines()
        .find(|l| l.contains("error: background refresh "))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains("wt2"), "{log}");
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0047, 2026-11-24: a recorded write still walks inside the request when the age is
/// due as well.
#[test]
fn a_write_walks_in_the_request_when_the_age_is_due_too() {
    let (dir, repo, home) = setup("write-age");
    let guard = Guard(home.clone());
    let walk_ms = "1500";
    stdout(&beacon(&repo, &home, walk_ms, &["locate", "alpha"]));
    write(
        &repo,
        "src/fresh.ts",
        "export function writtenAndOld() {}\n",
    );
    std::thread::sleep(Duration::from_millis(1700));
    post(
        &home,
        &repo,
        "Write",
        json!({"file_path": s(&repo.join("src/fresh.ts")), "content": "x"}),
    );
    let out = stdout(&beacon(&repo, &home, walk_ms, &["locate", "writtenAndOld"]));
    assert!(out.contains("src/fresh.ts"), "{out}");
    let log = log(&home);
    assert!(log.contains("walk=write"), "{log}");
    assert!(!log.contains("walk=later"), "{log}");
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0047, 2026-11-24: with the age walk left for later, `read` of a new untracked
/// file by its path still walks and finds it at once.
#[test]
fn read_of_a_new_untracked_path_walks_when_the_age_is_due() {
    let (dir, repo, home) = setup("read-age");
    let guard = Guard(home.clone());
    let walk_ms = "1500";
    stdout(&beacon(&repo, &home, walk_ms, &["locate", "alpha"]));
    std::thread::sleep(Duration::from_millis(1700));
    write(&repo, "src/new.ts", "export function readWhenOld() {}\n");
    let out = stdout(&beacon(&repo, &home, walk_ms, &["read", "src/new.ts"]));
    assert!(out.contains("readWhenOld"), "{out}");
    let log = log(&home);
    assert!(
        log.contains("walk=later") && log.contains("read_walk=1"),
        "{log}"
    );
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_of_a_new_untracked_path_walks_and_answers() {
    let (dir, repo, home) = setup("read");
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    write(&repo, "src/new.ts", "export function readAfterWalk() {}\n");
    let out = stdout(&beacon(&repo, &home, NEVER, &["read", "src/new.ts"]));
    assert!(out.contains("readAfterWalk"), "{out}");
    assert!(log(&home).contains("read_walk=1"), "{}", log(&home));

    // Several targets for a session: the one served before the walk is served again in full,
    // not as already served.
    settle(&repo, &home);
    write(
        &repo,
        "src/other.ts",
        "export function alsoAfterWalk() {}\n",
    );
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let params = json!({
        "cwd": s(&repo),
        "session": "walk-read",
        // The main agent, as a call paired with the pre-tool hook's record (decision 0020).
        "agent": "",
        "targets": ["src/a.ts", "src/other.ts"],
    });
    let out = c.call("read", params).unwrap();
    let out = out.as_str().unwrap();
    assert!(out.contains("return 1;"), "{out}");
    assert!(out.contains("alsoAfterWalk"), "{out}");
    assert!(!out.contains("already served"), "{out}");

    // A path that is not there after the walk either still says so.
    let out = beacon(&repo, &home, NEVER, &["read", "src/none.ts"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("is not a file in this worktree"), "{out:?}");
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `read` for the session `walk-dedup`'s main agent through the running daemon, as a call
/// paired with the pre-tool hook's record (decision 0020).
fn read_in_session(home: &Path, repo: &Path, targets: Value) -> String {
    let mut c = Client::connect_existing(home).unwrap().unwrap();
    let params =
        json!({ "cwd": s(repo), "session": "walk-dedup", "agent": "", "targets": targets });
    c.call("read", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn read_after_a_walk_keeps_what_earlier_calls_served() {
    let (dir, repo, home) = setup("dedup");
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    let first = read_in_session(&home, &repo, json!(["src/a.ts"]));
    assert!(first.contains("return 1;"), "{first}");
    write(&repo, "src/new.ts", "export function newAfterDedup() {}\n");
    // The retry after the walk still knows what earlier calls served (eighth audit W1a).
    let out = read_in_session(&home, &repo, json!(["src/a.ts", "src/new.ts"]));
    assert!(log(&home).contains("read_walk=1"), "{}", log(&home));
    assert!(out.contains("already served"), "{out}");
    assert!(!out.contains("return 1;"), "{out}");
    assert!(out.contains("newAfterDedup"), "{out}");
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 39 F3: an untracked file made since the last walk, named like a symbol, is read as
/// the file, not as the symbol (decision 0076).
#[test]
fn read_of_a_name_walks_for_an_untracked_file_of_that_name() {
    let (dir, repo, home) = setup("by-name");
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    write(&repo, "alpha", "the alpha notes\n");
    let out = stdout(&beacon(&repo, &home, NEVER, &["read", "alpha"]));
    assert!(out.starts_with("alpha:1-1  ["), "{out}");
    assert!(out.contains("the alpha notes"), "{out}");
    assert!(log(&home).contains("read_walk=1"), "{}", log(&home));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0076: a read by name is served once per session like `path#symbol`; a list of
/// definitions is never recorded.
#[test]
fn a_read_by_name_is_deduplicated_and_a_list_is_not() {
    let (dir, repo, home) = setup("by-name-dedup");
    write(&repo, "src/b.ts", "export function gamma() {}\n");
    write(&repo, "src/c.ts", "export function gamma() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    let first = read_in_session(&home, &repo, json!(["alpha"]));
    assert!(
        first.starts_with("src/a.ts:1-3  function alpha()"),
        "{first}"
    );
    assert!(first.contains("return 1;"), "{first}");
    let again = read_in_session(&home, &repo, json!(["alpha"]));
    assert!(again.contains("already served"), "{again}");
    assert!(!again.contains("return 1;"), "{again}");
    for _ in 0..2 {
        let list = read_in_session(&home, &repo, json!(["gamma"]));
        assert!(list.starts_with("gamma has 2 definitions:\n"), "{list}");
    }
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_of_a_path_not_on_disk_does_not_walk() {
    let (dir, repo, home) = setup("missing");
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    for _ in 0..2 {
        let out = beacon(&repo, &home, NEVER, &["read", "src/none.ts"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("src/none.ts is not a file in this worktree"),
            "{out:?}"
        );
    }
    // Nothing on disk to find: no walk (eighth audit W1b).
    assert!(!log(&home).contains("read_walk"), "{}", log(&home));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_of_an_ignored_file_older_than_the_last_walk_does_not_walk() {
    let (dir, repo, home) = setup("ignored");
    write(&repo, ".gitignore", "ignored.ts\n");
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "ignore"]);
    write(&repo, "ignored.ts", "export function neverInView() {}\n");
    // The file's time must be 2 seconds or more before the second the first walk starts in.
    std::thread::sleep(Duration::from_millis(3100));
    let guard = Guard(home.clone());
    locate(&repo, &home, "alpha");
    for _ in 0..2 {
        let out = beacon(&repo, &home, NEVER, &["read", "ignored.ts"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("ignored.ts is not a file in this worktree"),
            "{out:?}"
        );
    }
    // On disk but there when the last walk ran, which left it out: no walk (second look X3).
    assert!(!log(&home).contains("read_walk"), "{}", log(&home));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_profile_reload_walks_even_when_a_call_without_refresh_saw_it_first() {
    let (dir, repo, home) = setup("profile");
    let guard = Guard(home.clone());
    let profile = home.join("profiles/repo.toml");
    write(
        &home,
        "profiles/repo.toml",
        "[exclude]\nnever_index = [\"gen/**\"]\n",
    );
    write(&repo, "gen/x.ts", "export function shownAfterReload() {}\n");
    assert!(!locate(&repo, &home, "shownAfterReload").contains("gen/x.ts"));
    std::fs::write(&profile, "[exclude]\nnever_index = []\n").unwrap();
    // `status` loads the new profile without refreshing; the next refresh still walks for it
    // (eighth audit W1c).
    stdout(&beacon(&repo, &home, NEVER, &["status"]));
    let out = locate(&repo, &home, "shownAfterReload");
    assert!(out.contains("gen/x.ts"), "{out}");
    assert!(log(&home).contains("walk=profile"), "{}", log(&home));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_in_another_worktree_walks_that_one_only() {
    let (dir, repo, home) = setup("other");
    let guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    locate(&repo, &home, "alpha");
    locate(&wt2, &home, "alpha");
    write(
        &repo,
        "src/main_new.ts",
        "export function mainUntracked() {}\n",
    );
    write(
        &wt2,
        "src/two_new.ts",
        "export function twoUntracked() {}\n",
    );
    // Edited from the main worktree's folder, the file in the other worktree: the row is that
    // worktree's.
    post(
        &home,
        &repo,
        "Edit",
        json!({"file_path": s(&wt2.join("src/two_new.ts")), "old_string": "a", "new_string": "b"}),
    );
    assert!(!locate(&repo, &home, "mainUntracked").contains("src/main_new.ts"));
    assert!(locate(&wt2, &home, "twoUntracked").contains("src/two_new.ts"));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_taken_out_of_the_git_index_shows_without_waiting() {
    let (dir, repo, home) = setup("index");
    let guard = Guard(home.clone());
    write(&repo, "src/b.ts", "export function unstagedLater() {}\n");
    git(&repo, &["add", "src/b.ts"]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    assert!(locate(&repo, &home, "unstagedLater").contains("src/b.ts"));
    // Run by the test, not through the hooks: the git index changed, so the sync walks and
    // finds the file, now untracked, instead of dropping it with its index row.
    git(&repo, &["rm", "-q", "--cached", "src/b.ts"]);
    assert!(locate(&repo, &home, "unstagedLater").contains("src/b.ts"));
    assert!(log(&home).contains("walk=index"), "{}", log(&home));
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs the binary in `dir` with a refresh window and a walk age longer than any test, so a
/// call refreshes only for the first time or after a recorded write (decision 0083).
fn windowed(dir: &Path, home: &Path, query: &str) -> String {
    let out = Command::new(exe())
        .args(["locate", query])
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", NEVER)
        .env("BEACON_WALK_MS", NEVER)
        .env("BEACON_TRACE", "1")
        .output()
        .unwrap();
    stdout(&out)
}

/// How many refreshes the daemon traced so far (each says why it walked or not).
fn refreshes(home: &Path) -> usize {
    log(home).matches(" walk=").count()
}

/// Decision 0083: a write the post-tool hook records in a worktree ends that worktree's
/// refresh window, so the next call answers from the edited files; without one, or with one in
/// another worktree, the window holds; a write is seen once.
#[test]
fn a_recorded_write_ends_the_refresh_window() {
    let (dir, repo, home) = setup("window");
    let guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    assert!(windowed(&repo, &home, "alpha").contains("src/a.ts"));
    let before = refreshes(&home);

    // An edit of a tracked file, no write recorded: the window holds, the view is the old one.
    write(
        &repo,
        "src/a.ts",
        &format!("{ALPHA}export function addedByEdit() {{}}\n"),
    );
    assert!(!windowed(&repo, &home, "addedByEdit").contains("src/a.ts"));
    assert_eq!(refreshes(&home), before);
    // A write recorded in another worktree leaves this one's window as it is.
    post(
        &home,
        &wt2,
        "Edit",
        json!({"file_path": s(&wt2.join("src/a.ts")), "old_string": "a", "new_string": "b"}),
    );
    assert!(!windowed(&repo, &home, "addedByEdit").contains("src/a.ts"));
    assert_eq!(refreshes(&home), before);
    // The daemon's own note to the pre-tool hook (a `hint` row of tool Bash, written before the
    // command runs) is no write: the background refresh it queues finds the window holding.
    let background = || log(&home).matches("Z trace refresh ").count();
    let queued = background();
    let grep = json!({
        "session_id": "walk-session",
        "cwd": s(&repo),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "grep -rn alpha src"},
        "tool_use_id": "toolu_window",
    });
    let out = hook(&home, "pre-tool", &grep.to_string(), common::HOOK_WAIT);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("Beacon knows alpha"),
        "{out:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while background() == queued {
        assert!(Instant::now() < deadline, "{}", log(&home));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!windowed(&repo, &home, "addedByEdit").contains("src/a.ts"));
    assert_eq!(refreshes(&home), before, "{}", log(&home));
    // A write recorded in this worktree: the next call refreshes first.
    post(
        &home,
        &repo,
        "Edit",
        json!({"file_path": s(&repo.join("src/a.ts")), "old_string": "a", "new_string": "b"}),
    );
    assert!(windowed(&repo, &home, "addedByEdit").contains("src/a.ts"));
    assert_eq!(refreshes(&home), before + 1);
    // Seen once: the call after it answers inside the window again.
    windowed(&repo, &home, "alpha");
    assert_eq!(refreshes(&home), before + 1);
    // A row the daemon writes before a command runs (the read gate's, tool Bash) is no write.
    write(
        &repo,
        "src/a.ts",
        &format!(
            "{ALPHA}export function addedByEdit() {{}}\nexport function addedUnderGate() {{}}\n"
        ),
    );
    {
        let state = rusqlite::Connection::open(home.join("state.db")).unwrap();
        let added = state
            .execute(
                "INSERT INTO touch (time, session, repo, worktree, tool, action, path)
                 SELECT time, session, repo, worktree, 'Bash', 'gate-whole', 'src/a.ts'
                 FROM touch WHERE action = 'edit' AND worktree = ?1 ORDER BY id DESC LIMIT 1",
                [beacon::git::discover(&repo).unwrap().root],
            )
            .unwrap();
        assert_eq!(added, 1);
    }
    assert!(!windowed(&repo, &home, "addedUnderGate").contains("src/a.ts"));
    assert_eq!(refreshes(&home), before + 1, "{}", log(&home));
    // A shell call the post-tool hook records ends it.
    write(
        &repo,
        "src/a.ts",
        &format!("{ALPHA}export function addedByShell() {{}}\n"),
    );
    post(&home, &repo, "Bash", json!({"command": "node codegen.js"}));
    assert!(windowed(&repo, &home, "addedByShell").contains("src/a.ts"));
    assert_eq!(refreshes(&home), before + 2);
    // The daemon holds files in the home until it stops.
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}
