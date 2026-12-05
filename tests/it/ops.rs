//! `index`, `status`, `locate` and `read` served by the daemon and called through the CLI.
//! Each test uses its own Beacon home and stops its daemon in a guard.

use crate::common;

use beacon::client::Client;
use common::{Guard, exe, git, stdout, stop, write};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Instant;

/// A fresh folder holding `repo/` with `files` committed, and the path of its Beacon home.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("ops", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    (dir, repo, home)
}

fn command(dir: &Path, home: &Path, refresh_ms: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new(exe());
    cmd.args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", refresh_ms)
        // Files are written here without the hooks: every refresh walks for them (0047).
        .env("BEACON_WALK_MS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn beacon(dir: &Path, home: &Path, refresh_ms: &str, args: &[&str]) -> Output {
    command(dir, home, refresh_ms, args).output().unwrap()
}

#[test]
fn two_worktrees_through_two_cli_processes() {
    let (dir, repo, home) = setup(
        "worktrees",
        &[("src/a.ts", "export function alpha() {\n  return 1;\n}\n")],
    );
    let _guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    write(
        &wt2,
        "src/a.ts",
        "\n\nexport function alpha() {\n  return 2;\n}\n",
    );
    git(&wt2, &["commit", "-q", "-am", "two"]);

    let one = command(&repo, &home, "2000", &["locate", "alpha"]).spawn();
    let two = command(&wt2, &home, "2000", &["locate", "alpha"]).spawn();
    let one = stdout(&one.unwrap().wait_with_output().unwrap());
    let two = stdout(&two.unwrap().wait_with_output().unwrap());
    let h1 = &git(&repo, &["hash-object", "src/a.ts"])[..7];
    let h2 = &git(&wt2, &["hash-object", "src/a.ts"])[..7];
    assert!(
        one.starts_with(&format!("src/a.ts:1-3  function alpha()  [{h1}]")),
        "{one}"
    );
    assert!(
        two.starts_with(&format!("src/a.ts:3-5  function alpha()  [{h2}]")),
        "{two}"
    );
}

#[test]
fn the_refresh_window() {
    let (_dir, repo, home) = setup("window", &[("src/g.ts", "export function gamma() {}\n")]);
    {
        let _guard = Guard(home.clone());
        let first = stdout(&beacon(&repo, &home, "0", &["locate", "gamma"]));
        assert!(first.starts_with("src/g.ts:1-1"), "{first}");
        write(&repo, "src/g.ts", "\n\nexport function gamma() {}\n");
        let second = stdout(&beacon(&repo, &home, "0", &["locate", "gamma"]));
        assert!(second.starts_with("src/g.ts:3-3"), "{second}");
    }

    let _guard = Guard(home.clone());
    let refreshes = || {
        let status = stdout(&beacon(&repo, &home, "600000", &["status"]));
        assert!(
            status
                .lines()
                .last()
                .unwrap()
                .starts_with("daemon: running"),
            "{status}"
        );
        status
            .lines()
            .find_map(|l| l.strip_prefix("refreshes by this daemon: "))
            .unwrap()
            .to_string()
    };
    stdout(&beacon(&repo, &home, "600000", &["locate", "gamma"]));
    assert_eq!(refreshes(), "1");
    write(&repo, "src/g.ts", "export function gamma() {}\n");
    let stale = stdout(&beacon(&repo, &home, "600000", &["locate", "gamma"]));
    assert!(stale.starts_with("src/g.ts:3-3"), "{stale}");
    assert_eq!(refreshes(), "1");
    let indexed = stdout(&beacon(&repo, &home, "600000", &["index"]));
    assert!(indexed.contains("1 tracked"), "{indexed}");
    assert_eq!(refreshes(), "2");
    let fresh = stdout(&beacon(&repo, &home, "600000", &["locate", "gamma"]));
    assert!(fresh.starts_with("src/g.ts:1-1"), "{fresh}");
}

#[test]
fn nothing_found_exits_0_and_an_unknown_symbol_fails() {
    let (_dir, repo, home) = setup("exit", &[("src/g.ts", "export function gamma() {}\n")]);
    let _guard = Guard(home.clone());
    let out = beacon(&repo, &home, "2000", &["locate", "nowhere"]);
    assert_eq!(stdout(&out), "nothing found for \"nowhere\"\n");
    let out = beacon(&repo, &home, "2000", &["read", "src/g.ts", "delta"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "beacon read: no symbol named delta in src/g.ts"
    );
    let out = beacon(
        &repo,
        &home,
        "2000",
        &["read", "src/g.ts", "gamma", "--budget", "50"],
    );
    assert_eq!(
        stdout(&out),
        format!(
            "src/g.ts:1-1  [{}]\nexport function gamma() {{}}\n",
            &git(&repo, &["hash-object", "src/g.ts"])[..7]
        )
    );
}

#[test]
fn read_takes_further_targets_with_and() {
    let (_dir, repo, home) = setup(
        "and",
        &[
            ("src/g.ts", "export function gamma() {}\n"),
            ("src/h.ts", "export function eta() {}\n"),
        ],
    );
    let _guard = Guard(home.clone());
    let (g, h) = (
        git(&repo, &["hash-object", "src/g.ts"])[..7].to_string(),
        git(&repo, &["hash-object", "src/h.ts"])[..7].to_string(),
    );
    let out = beacon(
        &repo,
        &home,
        "2000",
        &[
            "read",
            "src/g.ts",
            "gamma",
            "--and",
            "src/h.ts#eta",
            "--and",
            "src/h.ts#nope",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        stdout(&out),
        format!(
            "src/g.ts:1-1  [{g}]\nexport function gamma() {{}}\n\n\
             src/h.ts:1-1  [{h}]\nexport function eta() {{}}\n\n\
             no symbol named nope in src/h.ts\n"
        )
    );
}

#[test]
fn index_prunes_and_status_shows_the_file_size() {
    let (dir, repo, home) = setup("prune", &[("src/g.ts", "export function gamma() {}\n")]);
    let _guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(&repo, &["worktree", "add", "-q", wt2.to_str().unwrap()]);
    write(&wt2, "src/own.ts", "export function own() {}\n");
    let first = stdout(&beacon(&repo, &home, "2000", &["index"]));
    assert!(first.ends_with("pruned 0 worktrees, 0 blobs\n"), "{first}");
    stdout(&beacon(&wt2, &home, "2000", &["index"]));
    std::fs::remove_dir_all(&wt2).unwrap();
    let second = stdout(&beacon(&repo, &home, "2000", &["index"]));
    assert!(
        second.ends_with("pruned 1 worktrees, 1 blobs\n"),
        "{second}"
    );

    let status = stdout(&beacon(&repo, &home, "2000", &["status"]));
    let size = status
        .lines()
        .find_map(|l| l.strip_prefix("index file: "))
        .unwrap_or_else(|| panic!("{status}"));
    assert!(size.ends_with(" MB") && size.contains('.'), "{status}");
}

#[test]
fn index_and_status_name_a_left_out_folder() {
    let (_dir, repo, home) = setup(
        "left-out",
        &[(
            "src/g.ts",
            "export function gamma() {}
",
        )],
    );
    let _guard = Guard(home.clone());
    for i in 0..600 {
        write(
            &repo,
            &format!("copies/f{i}.ts"),
            &format!(
                "export const c{i} = {i};
"
            ),
        );
    }
    let line = "left out copies/: more than 500 untracked files";
    let index = stdout(&beacon(&repo, &home, "2000", &["index"]));
    assert!(index.lines().any(|l| l == line), "{index}");
    let status = stdout(&beacon(&repo, &home, "2000", &["status"]));
    assert!(status.lines().any(|l| l == line), "{status}");
    let out = stdout(&beacon(&repo, &home, "2000", &["locate", "c42"]));
    assert!(!out.contains("copies/"), "{out}");
}

/// Run with `cargo test --test it ops:: -- --ignored --nocapture`.
#[test]
#[ignore]
fn locate_timing_on_3000_files() {
    let (_dir, repo, home) = setup("timing", &[("README.txt", "timing\n")]);
    for i in 0..3000usize {
        let src = format!(
            "import {{ helper{prev} }} from \"./mod{prev}\";\n\n\
             /** Module {i}. */\n\
             export interface Shape{i} {{\n  id: number;\n  label: string;\n}}\n\n\
             export function build{i}(id: number): Shape{i} {{\n  return {{ id, label: helper{prev}(id) }};\n}}\n\n\
             export const helper{i} = (n: number) => `item-${{n}}-{i}`;\n\n\
             export class Service{i} {{\n  get(id: number) {{\n    return build{i}(id);\n  }}\n}}\n",
            prev = i.saturating_sub(1)
        );
        write(&repo, &format!("src/m{}/mod{i}.ts", i % 30), &src);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "files"]);
    let _guard = Guard(home.clone());
    let cwd = repo.to_string_lossy().into_owned();
    let queries = ["build1234", "Service", "label helper", "item"];
    for refresh_ms in ["600000", "0"] {
        stop(&home);
        stdout(&beacon(&repo, &home, refresh_ms, &["index"]));
        let mut c = Client::connect_existing(&home).unwrap().unwrap();
        let mut times: Vec<(usize, f64)> = (0..50)
            .map(|i| {
                let q = i % queries.len();
                let start = Instant::now();
                c.call("locate", json!({"cwd": cwd, "text": queries[q]}))
                    .unwrap();
                (q, start.elapsed().as_secs_f64() * 1000.0)
            })
            .collect();
        times.sort_by(|a, b| a.1.total_cmp(&b.1));
        let per_query: Vec<String> = queries
            .iter()
            .enumerate()
            .map(|(q, text)| {
                let mine: Vec<f64> = times.iter().filter(|t| t.0 == q).map(|t| t.1).collect();
                format!("{text:?} {:.1}", mine[mine.len() / 2])
            })
            .collect();
        println!(
            "BEACON_REFRESH_MS={refresh_ms}: median locate {:.1} ms over 50 calls (min {:.1}, max {:.1}; by query: {})",
            times[25].1,
            times[0].1,
            times[49].1,
            per_query.join(", ")
        );
    }
}

/// The daemon keeps each worktree's file list, the symbols of indexed blobs and whether
/// indexing has anything left to do in memory. With `BEACON_REFRESH_MS=0` every call refreshes,
/// so each kind of change must be seen by the next call.
#[test]
fn the_caches_see_every_change() {
    let (_dir, repo, home) = setup("caches", &[("src/g.ts", "export function gamma() {}\n")]);
    let _guard = Guard(home.clone());
    let locate = |q: &str| stdout(&beacon(&repo, &home, "0", &["locate", q]));
    assert!(locate("gamma").starts_with("src/g.ts:1-1"));
    assert!(locate("gamma").starts_with("src/g.ts:1-1"));

    // A commit.
    write(&repo, "src/c.ts", "export function committed() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "c"]);
    assert!(locate("committed").starts_with("src/c.ts:1-1"));
    // An uncommitted edit.
    write(&repo, "src/g.ts", "\n\nexport function gamma() {}\n");
    assert!(locate("gamma").starts_with("src/g.ts:3-3"));
    // A new untracked file.
    write(&repo, "src/u.ts", "export function untracked() {}\n");
    assert!(locate("untracked").starts_with("src/u.ts:1-1"));
    // A profile edit.
    write(
        &repo,
        ".beacon.toml",
        "[exclude]\nsearch = [\"src/u.ts\"]\n",
    );
    assert_eq!(locate("untracked"), "nothing found for \"untracked\"\n");
    // A file the profile kept from indexing is indexed once the profile lets it. This profile
    // is outside the repo, so editing it leaves the view as it was.
    std::fs::remove_file(repo.join(".beacon.toml")).unwrap();
    write(
        &home,
        "profiles/repo.toml",
        "[exclude]\nnever_index = [\"src/n.ts\"]\n",
    );
    write(&repo, "src/n.ts", "export function hidden() {}\n");
    git(&repo, &["add", "src/n.ts"]);
    git(&repo, &["commit", "-q", "-m", "n"]);
    assert_eq!(locate("hidden"), "nothing found for \"hidden\"\n");
    assert_eq!(locate("hidden"), "nothing found for \"hidden\"\n");
    write(&home, "profiles/repo.toml", "[exclude]\n");
    assert!(locate("hidden").starts_with("src/n.ts:1-1"));
}

/// A prune can delete the newest blob, whose id the next new blob then gets; the symbols kept
/// in memory for the old blob must not answer for the new one.
#[test]
fn a_reused_blob_id_gets_its_own_symbols() {
    let (_dir, repo, home) = setup("reuse-id", &[("src/g.ts", "export function gamma() {}\n")]);
    let _guard = Guard(home.clone());
    write(&repo, "src/h.ts", "export function hotel() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "h"]);
    let locate = |q: &str| stdout(&beacon(&repo, &home, "0", &["locate", q]));
    assert!(locate("hotel").starts_with("src/h.ts:1-1"));
    // The daemon's first prune, which runs after the answer (decision 0014), done now: the
    // blob below must go in the `index` that follows, not in that prune.
    stdout(&beacon(&repo, &home, "0", &["index"]));
    git(&repo, &["rm", "-q", "src/h.ts"]);
    git(&repo, &["commit", "-q", "-m", "rm"]);
    let index = stdout(&beacon(&repo, &home, "0", &["index"]));
    assert!(index.ends_with("pruned 0 worktrees, 1 blobs\n"), "{index}");
    write(&repo, "src/i.ts", "\n\nexport function india() {}\n");
    assert!(locate("india").starts_with("src/i.ts:3-3"));
    assert_eq!(locate("hotel"), "nothing found for \"hotel\"\n");
}

/// The `trace <what> …` lines of the home's `daemon.log`, without their time stamps.
fn traces(home: &Path, what: &str) -> Vec<String> {
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
    let head = format!("Z trace {what} ");
    log.lines()
        .filter_map(|l| l.split_once(&head).map(|(_, t)| t.to_string()))
        .collect()
}

/// Decision 0024, 2026-11-24: without `BEACON_TRACE`, a request that took 250 ms or more
/// writes its trace line, with the wait for the store's lock as `lock=`; a quick one writes
/// none.
#[test]
fn a_slow_request_traces_itself() {
    let (_dir, repo, home) = setup("slow", &[("src/g.ts", "export function gamma() {}\n")]);
    let _guard = Guard(home.clone());
    let run = |args: &[&str]| {
        let out = command(&repo, &home, "600000", args)
            .env_remove("BEACON_TRACE")
            .env("BEACON_TEST_SLEEP", "1")
            .output()
            .unwrap();
        stdout(&out)
    };
    run(&["index"]);
    // Inside the refresh window: quick, no line. The daemon's time for a call is at most the
    // client's, so the "no line" check holds whenever the call took under 250 ms here; on a
    // machine busy enough to make it slower, a line is right and only the count moves.
    let started = std::time::Instant::now();
    assert!(run(&["locate", "gamma"]).contains("src/g.ts"));
    let quick = traces(&home, "locate").len();
    if started.elapsed() < std::time::Duration::from_millis(250) {
        assert_eq!(quick, 0, "{:?}", traces(&home, "locate"));
    }
    // Behind a request that holds the store's lock for 2 s. Under load the hold can reach the
    // daemon after the `locate` started 500 ms later (2026-12-05: once in a full run); then the
    // `locate` did not wait and returned about 2 s before the hold ended, so that round proves
    // nothing and runs again. One that waited returns as the hold ends.
    for round in 1.. {
        let (before, sleeps) = (
            traces(&home, "locate").len(),
            traces(&home, "test.sleep").len(),
        );
        let held = std::thread::spawn({
            let home = home.clone();
            move || {
                let mut c = Client::connect_existing(&home).unwrap().unwrap();
                c.call("test.sleep", json!({"ms": 2000, "lock": true}))
                    .unwrap();
                std::time::Instant::now()
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(run(&["locate", "gamma"]).contains("src/g.ts"));
        let located = std::time::Instant::now();
        let released = held.join().unwrap();
        let gap = released.saturating_duration_since(located);
        if gap >= std::time::Duration::from_secs(1) {
            assert!(
                round < 3,
                "in {round} rounds the locate returned 1 s or more before the hold ended (last \
                 gap {gap:?}): the hold reached the daemon late each time, or locate no longer \
                 waits on the store's lock; locate traces: {:?}",
                traces(&home, "locate")
            );
            continue;
        }
        let lines = traces(&home, "locate");
        assert_eq!(lines.len(), before + 1, "{lines:?}");
        let lock = lines[before]
            .split(" lock=")
            .skip(1)
            .map(|v| v.split(' ').next().unwrap().parse::<f64>().unwrap())
            .fold(0.0, f64::max);
        assert!(lock >= 250.0, "{lines:?}");
        assert_eq!(traces(&home, "test.sleep").len(), sleeps + 1);
        break;
    }
}

/// Decision 0023, 2026-11-24 (audit F1 of the fix-now wave): a profile written for another repo
/// reloads every worktree's profile, but one whose `never_index` stayed the same keeps its
/// left-out folders' proofs, so its next walk rechecks the folder instead of counting it; a
/// change to its own `never_index` makes the folder counted again.
#[test]
fn a_left_out_folder_keeps_its_proof_when_another_profile_changes() {
    let (_dir, repo, home) = setup("proof-kept", &[("a.txt", "a\n")]);
    let _guard = Guard(home.clone());
    for i in 0..600 {
        write(&repo, &format!("big/f{i}.txt"), "x\n");
    }
    let index = || {
        let out = command(&repo, &home, "2000", &["index"])
            .env("BEACON_TRACE", "1")
            .output()
            .unwrap();
        assert!(stdout(&out).contains("left out big/"));
    };
    // (rechecked, count_dirs) of the last `index`.
    let last = || {
        let line = traces(&home, "index").pop().unwrap();
        let field = |k: &str| {
            line.split_whitespace()
                .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
                .unwrap_or_else(|| panic!("no {k} in {line}"))
                .to_string()
        };
        (field("rechecked"), field("count_dirs"))
    };
    let kept = || ("1".to_string(), "0".to_string());
    index();
    index();
    assert_eq!(last(), kept());
    write(
        &home,
        "profiles/other.toml",
        "[repo]\npath = \"Z:/nowhere/.git\"\n",
    );
    index();
    assert_eq!(last(), kept());
    write(
        &home,
        "profiles/repo.toml",
        "[exclude]\nnever_index = [\"other/**\"]\n",
    );
    index();
    let (rechecked, count_dirs) = last();
    assert!(
        rechecked == "0" && count_dirs != "0",
        "{rechecked} {count_dirs}"
    );
}

/// Decision 0014, 2026-11-24: the first prune runs on the background thread after the
/// answer, not inside the call that found it due.
#[test]
fn the_first_prune_runs_after_the_answer() {
    let (dir, repo, home) = setup(
        "prune-later",
        &[("src/g.ts", "export function gamma() {}\n")],
    );
    let _guard = Guard(home.clone());
    let wt2 = dir.join("wt2");
    git(&repo, &["worktree", "add", "-q", wt2.to_str().unwrap()]);
    write(&wt2, "src/own.ts", "export function own() {}\n");
    stdout(&beacon(&wt2, &home, "2000", &["index"]));
    stop(&home);
    std::fs::remove_dir_all(&wt2).unwrap();
    // A new daemon, traced: its first call finds the prune due.
    let out = command(&repo, &home, "2000", &["locate", "gamma"])
        .env("BEACON_TRACE", "1")
        .output()
        .unwrap();
    assert!(stdout(&out).contains("src/g.ts"));
    let deadline = Instant::now() + std::time::Duration::from_secs(20);
    while traces(&home, "refresh")
        .iter()
        .all(|t| !t.contains(" prune="))
        && Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let locate = traces(&home, "locate");
    assert!(
        locate.len() == 1 && !locate[0].contains(" prune="),
        "{locate:?}"
    );
    let refresh = traces(&home, "refresh");
    assert!(refresh.iter().any(|t| t.contains(" prune=")), "{refresh:?}");
    // The worktree whose folder went and its own blob are already gone.
    let index = stdout(&beacon(&repo, &home, "2000", &["index"]));
    assert!(index.ends_with("pruned 0 worktrees, 0 blobs\n"), "{index}");
}
