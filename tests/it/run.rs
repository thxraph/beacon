use crate::common;

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// The run_fixture example; cargo builds it and reports where the executable is.
fn fixture() -> &'static str {
    static EXE: OnceLock<String> = OnceLock::new();
    EXE.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = Command::new(cargo)
            .args(["build", "--example", "run_fixture", "--message-format=json"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        stdout
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "run_fixture")
            .and_then(|m| m["executable"].as_str().map(String::from))
            .unwrap_or_else(|| {
                panic!(
                    "cargo build --example run_fixture reported no executable ({})\nstderr: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr)
                )
            })
    })
}

/// A fresh Beacon home for one test.
fn home(name: &str) -> PathBuf {
    common::folder("run", name).0
}

/// Runs `beacon run <before> -- <command>` with the given home.
fn beacon_run(home: &Path, before: &[&str], command: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .arg("run")
        .args(before)
        .arg("--")
        .args(command)
        .current_dir(home)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

/// Runs the fixture with `args` through `beacon run`.
fn run_fixture(home: &Path, before: &[&str], args: &[&str]) -> (Output, String) {
    let mut command = vec![fixture()];
    command.extend_from_slice(args);
    let out = beacon_run(home, before, &command);
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    (out, stdout)
}

/// The log path named in the header line.
fn log_path(stdout: &str) -> PathBuf {
    let header = stdout.lines().next().unwrap();
    PathBuf::from(header.split("full log: ").nth(1).unwrap())
}

fn out_lines(range: std::ops::RangeInclusive<usize>) -> String {
    range.map(|i| format!("out {i:05}\n")).collect()
}

fn skip(n: usize) -> String {
    format!("… {n} lines left out\n")
}

/// Estimated tokens, as `beacon::budget::tokens` counts them.
fn tokens(s: &str) -> usize {
    beacon::budget::tokens(s)
}

#[test]
fn short_output_is_printed_whole_and_the_status_passes_through() {
    let home = home("short");
    let (out, stdout) = run_fixture(&home, &[], &["--out", "5"]);
    assert_eq!(out.status.code(), Some(0));
    let (header, body) = stdout.split_once('\n').unwrap();
    assert!(header.starts_with("exit 0 after "), "{header}");
    assert!(header.contains(" s; 5 lines; full log: "), "{header}");
    assert_eq!(body, out_lines(1..=5));

    let (out, stdout) = run_fixture(&home, &[], &["--out", "2", "--err", "2", "--exit", "3"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(stdout.starts_with("exit 3 after "), "{stdout}");
    assert!(stdout.contains("; 4 lines; "), "{stdout}");
    for line in ["out 00001", "out 00002", "err 00001", "err 00002"] {
        assert!(stdout.contains(line), "{stdout}");
    }
}

#[test]
fn long_failing_output_keeps_the_failure_block_and_the_tail() {
    let home = home("failing");
    let (out, stdout) = run_fixture(
        &home,
        &[],
        &["--out", "400", "--fail-at", "200", "--exit", "1"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(tokens(&stdout) <= beacon::budget::DEFAULT_BUDGET);
    let body = stdout.split_once('\n').unwrap().1;
    let expected = [
        skip(197),
        out_lines(198..=199),
        "out 00200 FAILED: expected 1, got 2\n".to_string(),
        out_lines(201..=206),
        skip(179),
        out_lines(386..=400),
    ]
    .concat();
    assert_eq!(body, expected);

    let log = std::fs::read_to_string(log_path(&stdout)).unwrap();
    assert_eq!(log.lines().count(), 400);
    assert!(log.contains("out 00001\n") && log.contains("out 00300\n"));
}

#[test]
fn long_passing_output_keeps_only_the_tail() {
    let home = home("passing");
    let (out, stdout) = run_fixture(&home, &[], &["--out", "400"]);
    assert_eq!(out.status.code(), Some(0));
    let (header, body) = stdout.split_once('\n').unwrap();
    assert!(header.contains("; 400 lines; "), "{header}");
    assert_eq!(body, [skip(385), out_lines(386..=400)].concat());
}

#[test]
fn colour_codes_are_removed_from_the_view_and_kept_in_the_log() {
    let home = home("colour");
    let (_, stdout) = run_fixture(&home, &[], &["--out", "3", "--color"]);
    assert!(!stdout.contains('\x1b'), "{stdout:?}");
    assert!(stdout.ends_with(&out_lines(1..=3)), "{stdout:?}");
    let log = std::fs::read_to_string(log_path(&stdout)).unwrap();
    assert!(log.contains("\x1b[31mout 00001\x1b[0m\n"), "{log:?}");
}

#[test]
fn a_small_budget_keeps_the_tail_and_the_first_failure_block() {
    let home = home("budget");
    let args = [
        "--out",
        "1000",
        "--fail-at",
        "100",
        "--fail-at",
        "300",
        "--fail-at",
        "500",
        "--fail-at",
        "700",
        "--exit",
        "1",
    ];
    let (out, stdout) = run_fixture(&home, &["--budget", "150"], &args);
    assert_eq!(out.status.code(), Some(1));
    assert!(tokens(&stdout) <= 150, "{stdout}");
    assert!(stdout.ends_with(&out_lines(986..=1000)), "{stdout}");
    assert!(stdout.contains("out 00098\nout 00099\nout 00100 FAILED"));
    assert!(stdout.contains("out 00106\n"));
    assert!(!stdout.contains("out 00700"), "{stdout}");
    // Every line is either shown or counted by a skip line.
    let body: Vec<&str> = stdout.lines().skip(1).collect();
    let skipped: usize = body
        .iter()
        .filter_map(|l| l.strip_prefix("… "))
        .map(|l| l.split(' ').next().unwrap().parse::<usize>().unwrap())
        .sum();
    let shown = body.iter().filter(|l| !l.starts_with("… ")).count();
    assert_eq!(skipped + shown, 1000, "{stdout}");
}

#[test]
fn a_missing_program_exits_127() {
    let home = home("missing");
    let out = beacon_run(&home, &[], &["beacon-no-such-program-xyz", "a"]);
    assert_eq!(out.status.code(), Some(127));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("beacon run: cannot start beacon-no-such-program-xyz: "),
        "{stderr}"
    );
}

#[test]
fn only_the_newest_50_old_logs_are_kept() {
    let home = home("prune");
    let logs = home.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let old = |i: usize| logs.join(format!("run-20200101T0000{i:02}Z-1.log"));
    for i in 0..55 {
        std::fs::write(old(i), "old\n").unwrap();
    }
    std::fs::write(logs.join("other.txt"), "x").unwrap();
    let (out, stdout) = run_fixture(&home, &[], &["--out", "1"]);
    assert_eq!(out.status.code(), Some(0));
    let count = std::fs::read_dir(&logs)
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            let name = name.to_string_lossy();
            name.starts_with("run-") && name.ends_with(".log")
        })
        .count();
    assert_eq!(count, 51);
    assert!((0..5).all(|i| !old(i).exists()));
    assert!((5..55).all(|i| old(i).exists()));
    assert!(log_path(&stdout).exists());
    assert!(logs.join("other.txt").exists());
}

#[cfg(windows)]
#[test]
fn a_cmd_file_on_path_is_found_by_its_bare_name() {
    let home = home("cmd");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("beacon-greet.cmd"),
        "@echo hello from cmd %1\r\n@exit /b 4\r\n",
    )
    .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["run", "--", "beacon-greet", "there"])
        .current_dir(&home)
        .env("BEACON_HOME", &home)
        .env("PATH", path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(4), "{stdout}");
    assert!(stdout.contains("hello from cmd there"), "{stdout}");
}

/// The run-*.log files in `<home>/logs`.
fn run_logs(home: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(home.join("logs"))
        .map(|d| d.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

/// The fixture, whose folder is the test's, outlives the killed run: the test waits for it to
/// end, so Windows lets the folder go at the test's end. It sleeps 10 s, long past the kill.
#[test]
fn a_killed_run_leaves_the_output_so_far_in_its_log() {
    let home = home("killed");
    let pid_file = home.join("fixture.pid");
    let mut child = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["run", "--", fixture(), "--out", "3", "--sleep-ms", "10000"])
        .arg("--pid-file")
        .arg(&pid_file)
        .current_dir(&home)
        .env("BEACON_HOME", &home)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let has_output = || {
        run_logs(&home)
            .iter()
            .any(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains("out 00003\n")))
    };
    while !has_output() && start.elapsed() < std::time::Duration::from_secs(15) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let fixture_pid: u32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    assert!(
        !beacon::daemon::spawn::is_gone(fixture_pid),
        "the fixture ended before the kill"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    let logs = run_logs(&home);
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_eq!(std::fs::read_to_string(&logs[0]).unwrap(), out_lines(1..=3));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !beacon::daemon::spawn::is_gone(fixture_pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "the fixture still runs"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn a_background_process_left_holding_the_pipes_does_not_hang_the_run() {
    let home = home("sleeper");
    // Into a file, not a pipe: on Windows the sleeper inherits every inheritable
    // handle, so a pipe of ours would stay open for its 20 s whatever `run` does.
    let answer = home.join("answer.txt");
    let pid_file = home.join("sleeper.pid");
    let status = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["run", "--", fixture(), "--out", "2", "--spawn-sleeper"])
        .args(["--pid-file", pid_file.to_str().unwrap()])
        .current_dir(&home)
        .env("BEACON_HOME", &home)
        .stdout(std::fs::File::create(&answer).unwrap())
        .status()
        .unwrap();
    // The run ended while the sleeper still held the pipes: it did not wait for it. (A clock
    // here counted the cargo build of the fixture, which waits on other builds under load.)
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    assert!(
        beacon::daemon::spawn::is_alive(pid),
        "the run waited for the sleeper {pid} to end"
    );
    assert_eq!(status.code(), Some(0));
    let stdout = std::fs::read_to_string(&answer).unwrap();
    assert!(stdout.ends_with(&out_lines(1..=2)), "{stdout}");
}

#[test]
fn an_old_log_that_cannot_be_deleted_does_not_fail_the_run() {
    let home = home("undeletable");
    let logs = home.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    // A folder with a log's name: removing it as a file fails on every system.
    std::fs::create_dir(logs.join("run-20200101T000000Z-1.log")).unwrap();
    for i in 1..55 {
        std::fs::write(
            logs.join(format!("run-20200101T0000{i:02}Z-1.log")),
            "old\n",
        )
        .unwrap();
    }
    let (out, stdout) = run_fixture(&home, &[], &["--out", "1"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(stdout.ends_with(&out_lines(1..=1)), "{stdout}");
}

// --- `beacon run --json` (decision 0050) ---

/// `beacon run --json <before> -- <fixture> <args>`: its exit status and its one JSON answer.
fn run_json(home: &Path, before: &[&str], args: &[&str]) -> (Option<i32>, Value) {
    let mut flags = vec!["--json"];
    flags.extend_from_slice(before);
    let (out, stdout) = run_fixture(home, &flags, args);
    let answer = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout:?}"));
    (out.status.code(), answer)
}

#[test]
fn the_json_answer_of_a_failing_run() {
    let home = home("json_failing");
    let (code, v) = run_json(
        &home,
        &[],
        &[
            "--out",
            "40",
            "--fail-at",
            "10",
            "--fail-at",
            "30",
            "--line",
            "Tests  1 failed | 96 passed (97)",
            "--exit",
            "1",
        ],
    );
    // Answered: exit 0 whatever the command's own status.
    assert_eq!(code, Some(0), "{v}");
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "v",
            "command",
            "exit_code",
            "timed_out",
            "duration_ms",
            "failures",
            "summary",
            "tail",
            "log",
            "truncated"
        ]
    );
    assert_eq!(v["v"], 1);
    assert!(v["command"].as_str().unwrap().ends_with(" --exit 1"), "{v}");
    assert_eq!(v["exit_code"], 1);
    assert_eq!(v["timed_out"], false);
    assert!(v["duration_ms"].as_u64().is_some());
    let block = |from: usize, to: usize, fail: usize| -> String {
        (from..=to)
            .map(|i| match i == fail {
                true => format!("out {i:05} FAILED: expected 1, got 2"),
                false => format!("out {i:05}"),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    // The summary line holds `failed`, so the trimming picks it too.
    let last = "out 00039\nout 00040\nTests  1 failed | 96 passed (97)";
    assert_eq!(
        v["failures"],
        serde_json::json!([block(8, 16, 10), block(28, 36, 30), last])
    );
    assert_eq!(v["summary"], "Tests 1 failed | 96 passed (97)");
    assert!(
        v["tail"]
            .as_str()
            .unwrap()
            .ends_with("out 00040\nTests  1 failed | 96 passed (97)\n")
    );
    assert_eq!(v["truncated"], false);
    let log = v["log"].as_str().unwrap();
    assert!(!log.contains('\\'), "{log}");
    assert!(log.contains("/logs/run-"), "{log}");
    assert_eq!(std::fs::read_to_string(log).unwrap().lines().count(), 41);
}

#[test]
fn a_passing_run_has_no_failures_and_a_long_output_is_capped() {
    let home = home("json_caps");
    let (code, v) = run_json(&home, &[], &["--out", "2000"]);
    assert_eq!((code, &v["exit_code"]), (Some(0), &serde_json::json!(0)));
    assert_eq!(v["failures"], serde_json::json!([]));
    assert_eq!(v["summary"], Value::Null);
    let tail = v["tail"].as_str().unwrap();
    assert!(tail.chars().count() <= 4000, "{}", tail.len());
    assert!(
        tail.starts_with("out ") && tail.ends_with("out 02000\n"),
        "{tail}"
    );

    // 60 failure blocks: 50 given, cut.
    let mut args = vec!["--out".to_string(), "1200".to_string()];
    for i in 0..60 {
        args.extend(["--fail-at".to_string(), (10 + i * 20).to_string()]);
    }
    args.extend(["--exit".to_string(), "2".to_string()]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (_, v) = run_json(&home, &[], &args);
    assert_eq!(v["failures"].as_array().unwrap().len(), 50);
    assert_eq!(v["truncated"], true);
}

#[test]
fn vitest_failures_are_one_entry_per_test_without_preamble_or_summary() {
    let home = home("json_vitest");
    // vitest's output in colour, printed by the fixture line by line.
    let coloured = include_str!("../fixtures/run/vitest-several.txt")
        .replace(" FAIL ", "\x1b[41m\x1b[1m FAIL \x1b[22m\x1b[49m")
        .replace(" RUN ", "\x1b[46m RUN \x1b[49m")
        .replace("AssertionError", "\x1b[31mAssertionError\x1b[39m");
    let mut args = Vec::new();
    for line in coloured.lines() {
        args.extend(["--line", line]);
    }
    args.extend(["--exit", "1"]);
    let (code, v) = run_json(&home, &[], &args);
    assert_eq!(code, Some(0), "{v}");
    assert_eq!(v["summary"], "Tests 4 failed | 1 passed (5)");
    assert_eq!(v["truncated"], false);
    let failures: Vec<&str> = v["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    let heads: Vec<&str> = failures.iter().map(|f| f.lines().next().unwrap()).collect();
    assert_eq!(
        heads,
        [
            "FAIL  src/price.test.ts [ src/price.test.ts ]",
            "FAIL  src/cart.test.ts > cart > totals the prices",
            "FAIL  src/cart.test.ts > cart > applies a coupon",
            "FAIL  src/cart.test.ts > cart > rejects an empty code",
        ]
    );
    assert!(failures[1].contains("AssertionError: expected 41 to be 42"));
    assert!(failures[1].contains("- 42\n+ 41"));
    assert!(failures[1].contains("18|     expect(cart.total()).toBe(42)"));
    for f in &failures {
        assert!(!f.contains('\x1b'), "{f}");
        for frame in [
            "RUN ",
            "/work/shop",
            "Failed Tests",
            "⎯",
            "Test Files",
            "Duration",
        ] {
            assert!(!f.contains(frame), "{frame:?} in {f}");
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_timeout_ends_the_command_and_what_it_started() {
    let home = home("json_timeout");
    let pid_file = home.join("sleeper.pid");
    // Built before the clock starts: under load the build waits on other builds.
    fixture();
    let start = std::time::Instant::now();
    // 10 s: the command prints its lines and starts the sleeper first thing, well within that
    // however loaded the machine, and its own 30 s and the sleeper's 20 s are far beyond it.
    let (code, v) = run_json(
        &home,
        &["--timeout", "10"],
        &[
            "--out",
            "2",
            "--spawn-sleeper",
            "--pid-file",
            pid_file.to_str().unwrap(),
            "--sleep-ms",
            "30000",
        ],
    );
    assert_eq!(code, Some(0), "{v}");
    assert_eq!(v["timed_out"], true);
    assert_eq!(v["exit_code"], Value::Null);
    assert!(v["duration_ms"].as_u64().unwrap() >= 10_000, "{v}");
    assert_eq!(v["tail"], "out 00001\nout 00002\n");
    // The process the command started is gone too, seen gone before its own 20 s could have
    // run out (it started after `start`; 2 s spare for this loop, 8 s after the timeout): the
    // timeout ended it, and the run did not wait for the command's 30 s either.
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    let deadline = start + std::time::Duration::from_secs(18);
    let ended = loop {
        let now = std::time::Instant::now();
        if !beacon::daemon::spawn::is_alive(pid) {
            break now < deadline;
        }
        if now >= deadline {
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(ended, "sleeper {pid} was not ended by the timeout");

    // The text answer says so and exits 124.
    let (out, stdout) = run_fixture(&home, &["--timeout", "1"], &["--sleep-ms", "30000"]);
    assert_eq!(out.status.code(), Some(124), "{stdout}");
    assert!(stdout.starts_with("timed out after "), "{stdout}");
}

#[test]
fn json_errors_bad_arguments_and_a_missing_program() {
    let home = home("json_errors");
    for before in [
        &["--json", "--timeout", "0"][..],
        &["--json", "--budget", "5"],
    ] {
        let out = beacon_run(&home, before, &["x"]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["error"]["code"], "invalid", "{v}");
    }
    let out = beacon_run(&home, &["--json"], &["beacon-no-such-program-xyz"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "failed", "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("cannot start beacon-no-such-program-xyz: "),
        "{v}"
    );
}

/// `beacon run <flags>` in `home`, with no command.
fn beacon_from_log(home: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .arg("run")
        .args(flags)
        .current_dir(home)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

#[test]
fn a_saved_log_gives_the_answer_of_its_run() {
    let ran_in = home("from_log_run");
    let args = ["--out", "500", "--fail-at", "100", "--color", "--exit", "3"];
    let (_, ran) = run_fixture(&ran_in, &[], &args);
    let read_in = home("from_log");
    let log = read_in.join("job.log");
    std::fs::copy(log_path(&ran), &log).unwrap();
    let saved = std::fs::read(&log).unwrap();
    let name = log.to_str().unwrap();

    let out = beacon_from_log(&read_in, &["--from-log", name, "--exit", "3"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let (header, body) = stdout.split_once('\n').unwrap();
    assert_eq!(header, format!("exit 3; 500 lines; full log: {name}"));
    assert_eq!(body, ran.split_once('\n').unwrap().1);
    assert!(body.contains("out 00100 FAILED: expected 1, got 2\n"));
    // Nothing was copied, and the file is as it was.
    assert!(run_logs(&read_in).is_empty());
    assert_eq!(std::fs::read(&log).unwrap(), saved);

    let out = beacon_from_log(&read_in, &["--json", "--from-log", name, "--exit", "3"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&v["command"], &v["duration_ms"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(
        (&v["exit_code"], &v["timed_out"]),
        (&3.into(), &false.into())
    );
    let (_, run) = run_json(&ran_in, &[], &args);
    assert_eq!(v["failures"], run["failures"]);
    assert_eq!(v["log"], name.replace('\\', "/"));

    // A passed run keeps only the tail.
    let out = beacon_from_log(&read_in, &["--from-log", name, "--exit", "0"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("\n… 485 lines left out\n"), "{stdout}");
}

#[test]
fn a_saved_log_that_cannot_be_read_and_bad_arguments() {
    let home = home("from_log_errors");
    let out = beacon_from_log(&home, &["--from-log", "no-such.log", "--exit", "1"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("beacon run: cannot read no-such.log: "),
        "{stderr}"
    );
    let out = beacon_from_log(
        &home,
        &["--json", "--from-log", "no-such.log", "--exit", "1"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "failed", "{v}");

    for flags in [
        &["--from-log", "x.log"][..],
        &["--exit", "1", "--", "x"],
        &["--from-log", "x.log", "--exit", "1", "--timeout", "5"],
        &["--from-log", "x.log", "--exit", "1", "--", "x"],
    ] {
        let out = beacon_from_log(&home, flags);
        assert_eq!(out.status.code(), Some(2), "{flags:?}: {out:?}");
    }
}
