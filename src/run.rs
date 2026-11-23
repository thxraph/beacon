//! `beacon run`: runs a test or build command, keeps its full output in a log
//! and prints a view of it cut to a token budget, or with `--json` the result as JSON
//! (decision 0050).
use crate::budget::tokens;
use crate::report::stamp;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How many `run-*.log` files are kept from earlier runs.
const KEEP_LOGS: usize = 50;
/// How long the pipe readers may go on after the command has exited: a process
/// it left running can hold the pipes open.
const READER_GRACE: Duration = Duration::from_secs(3);
/// Lines always kept from the end of the output.
const TAIL: usize = 15;
/// Lines kept before and after a line that looks like a failure.
const BEFORE: usize = 2;
const AFTER: usize = 6;
/// The exit code `beacon run` gives when `--timeout` ended the command, as `timeout(1)` does.
const TIMED_OUT: i32 = 124;
/// Most failure blocks `--json` gives, and most characters of each.
const MAX_FAILURES: usize = 50;
const MAX_FAILURE_CHARS: usize = 2_000;
/// Most characters of the output's end `--json` gives.
const MAX_TAIL: usize = 4_000;
/// Substrings that mark a line as a failure, for every tool alike.
const FAILURE_MARKS: &[&str] = &[
    "FAIL",
    "failed",
    "✗",
    "×",
    "✖",
    "not ok",
    "panicked at",
    "AssertionError",
    "Traceback",
];

/// Why the command could not start.
#[derive(Debug)]
struct CannotStart(String);

impl std::fmt::Display for CannotStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CannotStart {}

/// One finished run.
struct Ran {
    log: PathBuf,
    /// The command's exit code; `None` when the time limit ended it.
    code: Option<i32>,
    success: bool,
    elapsed: Duration,
    /// The output, cleaned (`clean`).
    text: String,
}

/// Runs `command` in the current folder, logs its output under `<home>/logs/`
/// and prints the header and the trimmed view; with `timeout`, ends it and every
/// process it started after that long. Returns the exit code to use: the
/// command's own, 124 when the time limit ended it, or 127 (after a message on
/// stderr) if it cannot start.
pub fn run(
    home: &Path,
    command: &[String],
    budget: usize,
    timeout: Option<Duration>,
) -> anyhow::Result<i32> {
    let ran = match execute(home, command, timeout) {
        Ok(ran) => ran,
        Err(e) => match e.downcast_ref::<CannotStart>() {
            Some(why) => {
                eprintln!("beacon run: {why}");
                return Ok(127);
            }
            None => return Err(e),
        },
    };
    let seconds = ran.elapsed.as_secs_f64();
    let ended = match ran.code {
        Some(code) => format!("exit {code} after {seconds:.1} s"),
        None => format!("timed out after {seconds:.1} s, ended with what it started"),
    };
    let header = format!(
        "{ended}; {} lines; full log: {}",
        ran.text.lines().count(),
        ran.log.display()
    );
    let mut out = std::io::stdout().lock();
    out.write_all(view(&header, &ran.text, ran.success, budget).as_bytes())?;
    out.flush()?;
    Ok(ran.code.unwrap_or(TIMED_OUT))
}

/// `beacon run --json`: the run as the JSON answer, or the `failed` error when the command
/// cannot start or the log cannot be written.
pub fn run_json(home: &Path, command: &[String], timeout: Option<Duration>) -> Value {
    let ran = match execute(home, command, timeout) {
        Ok(ran) => ran,
        Err(e) => return crate::json::error(crate::json::Code::Failed, format!("{e:#}")),
    };
    let lines: Vec<&str> = ran.text.lines().collect();
    let (failures, truncated) = match ran.success {
        true => (Vec::new(), false),
        false => failures(&lines),
    };
    crate::json::answer(json!({
        "command": command.join(" "),
        "exit_code": ran.code,
        "timed_out": ran.code.is_none(),
        "duration_ms": ran.elapsed.as_millis() as u64,
        "failures": failures,
        "summary": summary(&lines),
        "tail": tail(&ran.text, MAX_TAIL),
        "log": ran.log.to_string_lossy().replace('\\', "/"),
        "truncated": truncated,
    }))
}

/// Runs `command` in the current folder with its output logged under `<home>/logs/`; with
/// `timeout`, in a process group of its own, ended with every process it started after that
/// long (`bench::wait_limited`).
fn execute(home: &Path, command: &[String], timeout: Option<Duration>) -> anyhow::Result<Ran> {
    let logs = home.join("logs");
    std::fs::create_dir_all(&logs)?;
    prune(&logs);
    let log = logs.join(format!("run-{}-{}.log", stamp(), std::process::id()));
    // Created before the command starts and appended to line by line, so a run
    // killed by the caller's timeout leaves the output so far.
    let file = std::fs::File::create(&log)?;

    let start = Instant::now();
    let mut cmd = Command::new(program(&command[0]));
    cmd.args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if timeout.is_some() {
        crate::bench::own_group(&mut cmd);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            drop(file);
            let _ = std::fs::remove_file(&log);
            return Err(CannotStart(format!("cannot start {}: {e}", command[0])).into());
        }
    };
    let output = Arc::new(Mutex::new((Vec::new(), file)));
    let readers = [
        copy_lines(child.stdout.take().unwrap(), output.clone()),
        copy_lines(child.stderr.take().unwrap(), output.clone()),
    ];
    let status = match timeout {
        Some(limit) => crate::bench::wait_limited(&mut child, start, limit)?,
        None => Some(child.wait()?),
    };
    let elapsed = start.elapsed();
    let exited = Instant::now();
    while readers.iter().any(|r| !r.is_finished()) && exited.elapsed() < READER_GRACE {
        thread::sleep(Duration::from_millis(20));
    }
    let output = std::mem::take(&mut output.lock().unwrap().0);
    Ok(Ran {
        log,
        code: status.map(exit_code),
        success: status.is_some_and(|s| s.success()),
        elapsed,
        text: clean(&output),
    })
}

/// `--json`'s `failures`: one entry per failing test when the output is from a runner
/// `summary` knows (`per_test`), else the blocks the trimmed view picks (`blocks`); at most
/// `MAX_FAILURES` of at most `MAX_FAILURE_CHARS` characters, and whether any was cut.
fn failures(lines: &[&str]) -> (Vec<String>, bool) {
    let mut entries = per_test(lines);
    if entries.is_empty() {
        entries = blocks(lines);
    }
    let mut cut = entries.len() > MAX_FAILURES;
    let out = entries
        .iter()
        .take(MAX_FAILURES)
        .map(|entry| {
            cut |= entry.chars().count() > MAX_FAILURE_CHARS;
            entry.chars().take(MAX_FAILURE_CHARS).collect()
        })
        .collect();
    (out, cut)
}

/// The failure blocks the trimmed view picks (`view`): each failure line with the lines
/// around it, overlapping or touching blocks merged, each block's lines joined.
fn blocks(lines: &[&str]) -> Vec<String> {
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for (i, _) in lines.iter().enumerate().filter(|(_, l)| is_failure(l)) {
        let (a, b) = (i.saturating_sub(BEFORE), (i + AFTER + 1).min(lines.len()));
        match blocks.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => blocks.push((a, b)),
        }
    }
    blocks
        .iter()
        .map(|&(a, b)| lines[a..b].join("\n"))
        .collect()
}

/// What a line is to `sections`.
enum Mark {
    /// A failing test's header: starts an entry.
    Head,
    /// Ends the open entry, and is in none.
    End,
    /// Belongs to the open entry, if any.
    Body,
}

/// One entry per failing test, from the first runner whose failure headers the output holds:
/// `cargo test` (`cargo_tests`), pytest (`pytest_tests`), jest (`jest_tests`), vitest
/// (`vitest_tests`). Each entry runs from its header to the next header or the end of the
/// failures section, without trailing blank lines, its first line's indent removed; an entry
/// equal to an earlier one is left out. Empty when no runner's headers are found.
fn per_test(lines: &[&str]) -> Vec<String> {
    for runner in [cargo_tests, pytest_tests, jest_tests, vitest_tests] {
        let ranges = runner(lines);
        if ranges.is_empty() {
            continue;
        }
        let mut out: Vec<String> = Vec::new();
        for (a, mut b) in ranges {
            while b > a + 1 && lines[b - 1].trim().is_empty() {
                b -= 1;
            }
            let entry = lines[a..b].join("\n").trim_start().to_string();
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
        return out;
    }
    Vec::new()
}

/// The line ranges `[start, end)` of the entries `mark` delimits: each from a `Head` line up
/// to the next `Head` or `End` line, or the output's end.
fn sections(lines: &[&str], mut mark: impl FnMut(&str) -> Mark) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut open = None;
    for (i, line) in lines.iter().enumerate() {
        match mark(line) {
            Mark::Head => {
                if let Some(a) = open.replace(i) {
                    out.push((a, i));
                }
            }
            Mark::End => {
                if let Some(a) = open.take() {
                    out.push((a, i));
                }
            }
            Mark::Body => {}
        }
    }
    if let Some(a) = open {
        out.push((a, lines.len()));
    }
    out
}

/// `cargo test`: each `---- <test> stdout ----` up to the next one, the `failures:` list or
/// `test result:`.
fn cargo_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    sections(lines, |l| {
        let t = l.trim();
        if t.starts_with("---- ") && t.ends_with(" stdout ----") {
            Mark::Head
        } else if t == "failures:" || t.starts_with("test result: ") {
            Mark::End
        } else {
            Mark::Body
        }
    })
}

/// pytest: each `____ <test> ____` section of the `FAILURES` and `ERRORS` parts, up to the
/// next section or `=` banner; without such sections, each `FAILED` and `ERROR` line of the
/// short test summary.
fn pytest_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    fn banner(l: &str) -> Option<&str> {
        let t = l.trim();
        let inner = t.trim_matches('=').trim();
        (t.starts_with('=') && t.ends_with('=') && !inner.is_empty()).then_some(inner)
    }
    let mut inside = false;
    let found = sections(lines, |l| {
        if let Some(name) = banner(l) {
            inside = name == "FAILURES" || name == "ERRORS";
            return Mark::End;
        }
        // `____ test_x ____`, not the `_ _ _ _` between a traceback's frames.
        let t = l.trim();
        let name = t.trim_matches(['_', ' ']);
        let section = t.starts_with('_') && t.ends_with('_') && t.contains(' ');
        match inside && section && !name.is_empty() {
            true => Mark::Head,
            false => Mark::Body,
        }
    });
    if !found.is_empty() {
        return found;
    }
    let mut short = false;
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(name) = banner(l) {
            short = name == "short test summary info";
        } else if short && (l.starts_with("FAILED ") || l.starts_with("ERROR ")) {
            out.push((i, i + 1));
        }
    }
    out
}

/// jest: each `● <suite> › <test>` block (`● Test suite failed to run` too, `● Console` not),
/// up to the next one, a file's `PASS` or `FAIL` line, or a line without indent (the
/// summary).
fn jest_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    sections(lines, |l| {
        let t = l.trim_start();
        if t.starts_with("● ") && !t.starts_with("● Console") {
            Mark::Head
        } else if t.starts_with("FAIL ")
            || t.starts_with("PASS ")
            || !(t.is_empty() || l.starts_with(char::is_whitespace))
        {
            Mark::End
        } else {
            Mark::Body
        }
    })
}

/// vitest: after a `⎯⎯ Failed Tests N ⎯⎯` or `⎯⎯ Failed Suites N ⎯⎯` banner, each
/// `FAIL  <file> > … > <test>` up to the next one, a `⎯` line or the `Test Files` summary.
/// Headers printed one under the other (tests that failed with one error) share an entry.
fn vitest_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    let (mut inside, mut after_head) = (false, false);
    sections(lines, |l| {
        let t = l.trim();
        let head = inside && t.starts_with("FAIL ");
        let mark = if t.starts_with('⎯') {
            let text = t.trim_matches('⎯').trim();
            if text.starts_with(char::is_alphabetic) {
                inside = text.starts_with("Failed ");
            }
            Mark::End
        } else if t.starts_with("Test Files ") {
            inside = false;
            Mark::End
        } else if head && !after_head {
            Mark::Head
        } else {
            Mark::Body
        };
        if !t.is_empty() {
            after_head = head;
        }
        mark
    })
}

/// The test runner's summary line, its spaces collapsed: vitest's and jest's `Tests` line,
/// `cargo test`'s `test result:` (the last failed one, else the last), pytest's closing
/// `== 1 failed, 2 passed in 0.1s ==` without its `=`; else `None`. The last one wins.
pub fn summary(lines: &[&str]) -> Option<String> {
    let flat = |l: &str| l.split_whitespace().collect::<Vec<_>>().join(" ");
    let counted = |l: &str| {
        [
            "passed",
            "failed",
            "skipped",
            "total",
            "error",
            "no tests ran",
        ]
        .iter()
        .any(|w| l.contains(w))
    };
    let cargo: Vec<&str> = lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.starts_with("test result: "))
        .collect();
    if let Some(&last) = cargo.last() {
        let failed = cargo.iter().rev().find(|l| l.contains("FAILED"));
        return Some(flat(failed.copied().unwrap_or(last)));
    }
    for line in lines.iter().rev().map(|l| l.trim()) {
        if (line.starts_with("Tests ") || line.starts_with("Tests:")) && counted(line) {
            return Some(flat(line));
        }
        let inner = line.trim_matches('=').trim();
        if line.starts_with('=') && line.ends_with('=') && inner.contains(" in ") && counted(inner)
        {
            return Some(flat(inner));
        }
    }
    None
}

/// The last `max` characters of `text`, from the start of a line when the cut falls inside
/// one.
fn tail(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    let start = text.char_indices().nth(n - max).map_or(0, |(i, _)| i);
    let rest = &text[start..];
    if text.as_bytes()[start - 1] == b'\n' {
        return rest.to_string();
    }
    match rest.find('\n') {
        Some(i) if i + 1 < rest.len() => rest[i + 1..].to_string(),
        _ => rest.to_string(),
    }
}

/// Appends whole lines from `r` to the buffer and the log as they arrive, so
/// the two pipes interleave line by line.
fn copy_lines(
    r: impl Read + Send + 'static,
    out: Arc<Mutex<(Vec<u8>, std::fs::File)>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut line = Vec::new();
        while matches!(r.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            let (buf, log) = &mut *out.lock().unwrap();
            buf.extend_from_slice(&line);
            let _ = log.write_all(&line);
            line.clear();
        }
    })
}

/// Deletes all but the newest `KEEP_LOGS` run logs; names sort by their UTC time.
/// A log that cannot be listed or deleted is left: cleanup never fails the run.
fn prune(logs: &Path) {
    let Ok(dir) = std::fs::read_dir(logs) else {
        return;
    };
    let mut names: Vec<PathBuf> = dir
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("run-") && n.ends_with(".log"))
        })
        .collect();
    names.sort();
    let extra = names.len().saturating_sub(KEEP_LOGS);
    for p in &names[..extra] {
        let _ = std::fs::remove_file(p);
    }
}

/// The command's exit code; on Unix a signal gives 128 plus its number.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    status.code().unwrap_or(1)
}

/// The program to start. On Windows a bare name (no separator, no extension)
/// is looked up on `PATH` with each `PATHEXT` extension, so `pnpm` finds
/// `pnpm.cmd`; elsewhere, and when nothing is found, the name is used as given.
fn program(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let bare = !name.contains(['/', '\\']) && Path::new(name).extension().is_none();
        if bare && let Some(path) = std::env::var_os("PATH") {
            let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            for dir in std::env::split_paths(&path) {
                for ext in exts.split(';').filter(|e| !e.is_empty()) {
                    let p = dir.join(format!("{name}{ext}"));
                    if p.is_file() {
                        return p;
                    }
                }
            }
        }
    }
    PathBuf::from(name)
}

/// The output as text: invalid UTF-8 replaced, ANSI escape sequences removed.
pub fn clean(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parameters and intermediates, then one final byte.
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            // OSC: up to BEL or ESC \.
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' {
                        chars.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a line looks like a failure: one rule for every tool.
pub fn is_failure(line: &str) -> bool {
    if FAILURE_MARKS.iter().any(|m| line.contains(m)) {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    lower
        .match_indices("error")
        .any(|(i, _)| matches!(lower.as_bytes().get(i + 5), Some(b':' | b'[')))
}

/// The printed answer: the header, then the whole output if it fits in
/// `budget` tokens, else the tail and (on failure) failure blocks from the top
/// while they fit, with a skip line wherever lines are left out.
pub fn view(header: &str, output: &str, success: bool, budget: usize) -> String {
    let mut whole = format!("{header}\n{output}");
    if !whole.ends_with('\n') {
        whole.push('\n');
    }
    if tokens(&whole) <= budget {
        return whole;
    }
    let lines: Vec<&str> = output.lines().collect();
    let mut kept: BTreeSet<usize> = (lines.len().saturating_sub(TAIL)..lines.len()).collect();
    if !success {
        for (i, _) in lines.iter().enumerate().filter(|(_, l)| is_failure(l)) {
            let mut more = kept.clone();
            more.extend(i.saturating_sub(BEFORE)..(i + AFTER + 1).min(lines.len()));
            if tokens(&render(header, &lines, &more)) > budget {
                break;
            }
            kept = more;
        }
    }
    render(header, &lines, &kept)
}

fn render(header: &str, lines: &[&str], kept: &BTreeSet<usize>) -> String {
    let mut out = format!("{header}\n");
    let mut next = 0;
    for &i in kept {
        if i > next {
            out.push_str(&format!("… {} lines left out\n", i - next));
        }
        out.push_str(lines[i]);
        out.push('\n');
        next = i + 1;
    }
    if lines.len() > next {
        out.push_str(&format!("… {} lines left out\n", lines.len() - next));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(n: usize, fail_at: &[usize]) -> String {
        (1..=n)
            .map(|i| {
                if fail_at.contains(&i) {
                    format!("line {i} FAILED: expected 1\n")
                } else {
                    format!("line {i}\n")
                }
            })
            .collect()
    }

    #[test]
    fn short_output_is_returned_whole() {
        assert_eq!(view("h", "a\nb\n", false, 800), "h\na\nb\n");
        assert_eq!(view("h", "a\nb", true, 800), "h\na\nb\n");
        assert_eq!(view("h", "", true, 800), "h\n");
    }

    #[test]
    fn passing_output_keeps_only_the_tail() {
        let out = numbered(500, &[100]);
        let v = view("h", &out, true, 100);
        let expected: String = std::iter::once("h\n… 485 lines left out\n".to_string())
            .chain((486..=500).map(|i| format!("line {i}\n")))
            .collect();
        assert_eq!(v, expected);
    }

    #[test]
    fn failing_output_keeps_the_block_and_the_tail() {
        let out = numbered(500, &[100]);
        let v = view("h", &out, false, 800);
        let mut expected = "h\n… 97 lines left out\n".to_string();
        for i in 98..=99 {
            expected.push_str(&format!("line {i}\n"));
        }
        expected.push_str("line 100 FAILED: expected 1\n");
        for i in 101..=106 {
            expected.push_str(&format!("line {i}\n"));
        }
        expected.push_str("… 379 lines left out\n");
        for i in 486..=500 {
            expected.push_str(&format!("line {i}\n"));
        }
        assert_eq!(v, expected);
        assert!(tokens(&v) <= 800);
    }

    #[test]
    fn later_blocks_are_dropped_when_the_budget_runs_out() {
        let out = numbered(1000, &[100, 300, 500, 700]);
        // Header and tail take about 41 tokens, the first block 30 more, the second 31.
        let v = view("h", &out, false, 80);
        assert!(tokens(&v) <= 80, "{}", tokens(&v));
        assert!(v.contains("line 100 FAILED"));
        assert!(!v.contains("line 300 FAILED"));
        assert!(v.contains("… 97 lines left out\n"));
        assert!(v.contains("… 879 lines left out\n"));
    }

    #[test]
    fn overlapping_blocks_merge() {
        let out = numbered(500, &[100, 103]);
        let v = view("h", &out, false, 800);
        assert!(v.contains("line 109\n… 376 lines left out\n"));
    }

    #[test]
    fn failure_rule() {
        for yes in [
            "FAIL src/a.test.ts",
            "test x ... FAILED",
            "1 failed, 2 passed",
            " ✗ adds",
            " × adds",
            "✖ 1 problem",
            "not ok 3 - adds",
            "thread 'main' panicked at src/x.rs:1:1",
            "AssertionError: 1 == 2",
            "Traceback (most recent call last):",
            "error: could not compile",
            "error[E0308]: mismatched types",
            "src/a.ts(1,2): ERROR: x",
            "[Error: boom]",
            "TypeError: x is not a function",
        ] {
            assert!(is_failure(yes), "{yes}");
        }
        for no in [
            "ok 3 - adds",
            "0 errors",
            "TypeErrors: none",
            "error handling done",
        ] {
            assert!(!is_failure(no), "{no}");
        }
    }

    #[test]
    fn the_summary_lines_of_vitest_jest_cargo_and_pytest() {
        let of = |text: &str| summary(&text.lines().collect::<Vec<_>>());
        let vitest = " ❯ src/a.test.ts (3 tests | 1 failed)\n\n Test Files  1 failed | 3 passed (4)\n      Tests  1 failed | 96 passed (97)\n   Start at  08:12:03\n   Duration  41.23s\n";
        assert_eq!(of(vitest).unwrap(), "Tests 1 failed | 96 passed (97)");
        let jest = "FAIL src/a.test.js\nTest Suites: 1 failed, 3 passed, 4 total\nTests:       1 failed, 96 passed, 97 total\nSnapshots:   0 total\nTime:        2.1 s\nRan all test suites.\n";
        assert_eq!(of(jest).unwrap(), "Tests: 1 failed, 96 passed, 97 total");
        let cargo = "running 2 tests\ntest a ... ok\ntest b ... FAILED\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\nerror: test failed, to rerun pass `--lib`\n";
        assert_eq!(
            of(cargo).unwrap(),
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
        );
        // Several test binaries: the failed one, else the last.
        let binaries = "test result: ok. 3 passed; 0 failed\ntest result: FAILED. 0 passed; 2 failed\ntest result: ok. 0 passed; 0 failed\n";
        assert_eq!(
            of(binaries).unwrap(),
            "test result: FAILED. 0 passed; 2 failed"
        );
        let passing = "test result: ok. 3 passed; 0 failed\ntest result: ok. 1 passed; 0 failed\n";
        assert_eq!(of(passing).unwrap(), "test result: ok. 1 passed; 0 failed");
        let pytest = "=========== short test summary info ============\nFAILED tests/test_a.py::test_x - assert 1 == 2\n====== 1 failed, 96 passed, 2 skipped in 2.31s ======\n";
        assert_eq!(
            of(pytest).unwrap(),
            "1 failed, 96 passed, 2 skipped in 2.31s"
        );
        assert_eq!(
            of("== no tests ran in 0.01s ==\n").unwrap(),
            "no tests ran in 0.01s"
        );
        assert_eq!(of("make: *** [all] Error 2\n"), None);
        assert_eq!(of("Tests are fun\n"), None);
    }

    #[test]
    fn the_tail_starts_on_a_line_and_counts_characters() {
        assert_eq!(tail("a\nb\n", 10), "a\nb\n");
        assert_eq!(tail("first line\nsecond\n", 9), "second\n");
        assert_eq!(tail("ééééé", 3), "ééé");
        // A cut on a line's start keeps that line (tenth audit J3).
        assert_eq!(tail("aa\nbb\ncc\n", 6), "bb\ncc\n");
    }

    /// `failures` of a fixture under `tests/fixtures/run/`.
    fn entries(text: &str) -> (Vec<String>, bool) {
        failures(&text.lines().collect::<Vec<_>>())
    }

    /// No entry holds the preamble, the banners, the separators or the summary block.
    fn none_of_the_frame(entries: &[String]) {
        for e in entries {
            for frame in [
                "RUN ",
                "/work/shop",
                "Failed Tests",
                "Failed Suites",
                "⎯",
                "Test Files",
                "Tests ",
                "Duration",
                "test session starts",
                "short test summary",
                " passed in ",
                "Test Suites:",
                "running 3 tests",
                "test result:",
            ] {
                assert!(!e.contains(frame), "{frame:?} in {e}");
            }
        }
    }

    const VITEST_ONE: &str = include_str!("../tests/fixtures/run/vitest-one.txt");
    const VITEST_SEVERAL: &str = include_str!("../tests/fixtures/run/vitest-several.txt");

    #[test]
    fn vitest_gives_the_failing_test_with_its_diff_and_frame() {
        let (got, cut) = entries(VITEST_ONE);
        assert!(!cut);
        let entry = [
            "FAIL  src/cart.test.ts > cart > totals the prices",
            "AssertionError: expected 41 to be 42 // Object.is equality",
            "",
            "- Expected",
            "+ Received",
            "",
            "- 42",
            "+ 41",
            "",
            " ❯ src/cart.test.ts:18:27",
            "     16|     cart.add({ price: 20 })",
            "     17|     cart.add({ price: 21 })",
            "     18|     expect(cart.total()).toBe(42)",
            "       |                          ^",
            "     19|   })",
            "     20| })",
        ]
        .join("\n");
        assert_eq!(got, [entry]);
        none_of_the_frame(&got);
    }

    #[test]
    fn vitest_gives_one_entry_per_failing_test_and_suite() {
        let (got, cut) = entries(VITEST_SEVERAL);
        assert!(!cut);
        assert_eq!(got.len(), 4, "{got:#?}");
        assert!(got[0].starts_with("FAIL  src/price.test.ts [ src/price.test.ts ]\nError: "));
        assert!(got[0].ends_with("\n      2|"), "{}", got[0]);
        assert!(got[1].starts_with("FAIL  src/cart.test.ts > cart > totals the prices\n"));
        assert!(got[1].contains("- 42\n+ 41\n\n ❯ src/cart.test.ts:18:27\n"));
        assert!(got[1].ends_with("     19|   })"), "{}", got[1]);
        // Without a code frame.
        assert_eq!(
            got[2],
            "FAIL  src/cart.test.ts > cart > applies a coupon\nTypeError: coupon.apply is not a function\n ❯ src/cart.test.ts:25:12"
        );
        // Two tests that failed with one error share it.
        assert_eq!(
            got[3],
            "FAIL  src/cart.test.ts > cart > rejects an empty code\n FAIL  src/cart.test.ts > cart > rejects a blank code\nAssertionError: expected [Function] to throw an error"
        );
        none_of_the_frame(&got);
    }

    #[test]
    fn colour_codes_do_not_change_the_entries() {
        let coloured = VITEST_SEVERAL
            .replace(" FAIL ", "\x1b[41m\x1b[1m FAIL \x1b[22m\x1b[49m")
            .replace(
                "AssertionError",
                "\x1b[31m\x1b[1mAssertionError\x1b[22m\x1b[39m",
            )
            .replace("- 42", "\x1b[32m- 42\x1b[39m")
            .replace("⎯⎯⎯⎯⎯⎯⎯ Failed", "\x1b[31m⎯⎯⎯⎯⎯⎯⎯ Failed")
            .replace(" RUN ", "\x1b[46m RUN \x1b[49m");
        assert_ne!(coloured, VITEST_SEVERAL);
        let text = clean(coloured.as_bytes());
        assert_eq!(entries(&text), entries(VITEST_SEVERAL));
    }

    #[test]
    fn jest_gives_each_bullet_block_once() {
        let (got, cut) = entries(include_str!("../tests/fixtures/run/jest.txt"));
        assert!(!cut);
        assert_eq!(got.len(), 3, "{got:#?}");
        assert!(got[0].starts_with("● cart › totals the prices\n\n    expect(received)"));
        assert!(got[0].contains("    Expected: 42\n    Received: 41\n"));
        assert!(got[0].contains("    > 18 |     expect(cart.total()).toBe(42);\n"));
        assert!(got[0].ends_with("      at Object.toBe (src/cart.test.js:18:26)"));
        assert!(got[1].starts_with("● cart › applies a coupon\n\n    TypeError: "));
        assert!(got[1].ends_with("(src/cart.test.js:24:12)"), "{}", got[1]);
        assert!(got[2].starts_with("● Test suite failed to run\n\n    Cannot find module"));
        assert!(got[2].ends_with("resolver.js:427:11)"), "{}", got[2]);
        for e in &got {
            assert!(
                !e.contains("PASS") && !e.contains("FAIL") && !e.contains("✓"),
                "{e}"
            );
            assert!(!e.contains("Summary of all failing tests"), "{e}");
        }
        none_of_the_frame(&got);
    }

    #[test]
    fn cargo_test_gives_each_failing_test() {
        let (got, cut) = entries(include_str!("../tests/fixtures/run/cargo.txt"));
        assert!(!cut);
        assert_eq!(
            got,
            [
                "---- cart::tests::totals_the_prices stdout ----\n\nthread 'cart::tests::totals_the_prices' panicked at src/cart.rs:42:9:\nassertion `left == right` failed\n  left: 41\n right: 42\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace",
                "---- cart::tests::applies_a_coupon stdout ----\nadding the coupon\nthread 'cart::tests::applies_a_coupon' panicked at src/cart.rs:51:24:\ncalled `Option::unwrap()` on a `None` value",
            ]
        );
        none_of_the_frame(&got);
    }

    #[test]
    fn pytest_gives_each_section_else_the_short_summary() {
        let (got, cut) = entries(include_str!("../tests/fixtures/run/pytest.txt"));
        assert!(!cut);
        assert_eq!(got.len(), 2, "{got:#?}");
        assert!(got[0].starts_with("____________________________ test_totals_the_prices ____"));
        // Both frames of the traceback, across the `_ _ _` line between them.
        assert!(
            got[0].contains(">       assert cart.total() == 42\n\ntests/test_cart.py:9:\n_ _ _")
        );
        assert!(got[0].contains(">       assert sum(self.items) == 42\nE       assert 41 == 42\n"));
        assert!(got[0].ends_with("shop/cart.py:14: AssertionError"));
        assert!(got[1].starts_with("_________________________ TestCoupon.test_applies[10] ___"));
        assert!(got[1].ends_with("--------\napplying 10"), "{}", got[1]);
        none_of_the_frame(&got);

        let (got, cut) = entries(include_str!("../tests/fixtures/run/pytest-short.txt"));
        assert!(!cut);
        assert_eq!(
            got,
            [
                "FAILED tests/test_cart.py::test_totals_the_prices - assert 41 == 42",
                "FAILED tests/test_cart.py::TestCoupon::test_applies[10] - AttributeError: 'NoneType' object has no attribute 'items'",
                "ERROR tests/test_cart.py::test_saves - ConnectionRefusedError: [Errno 111] Connection refused",
            ]
        );
    }

    #[test]
    fn per_test_entries_keep_the_caps() {
        let mut text = String::from(" RUN  v5.1.0 /work/shop\n\n⎯⎯⎯ Failed Tests 60 ⎯⎯⎯\n\n");
        for i in 0..60 {
            text.push_str(&format!(
                " FAIL  src/a.test.ts > t{i}\nAssertionError: {i}\n\n"
            ));
            text.push_str(&format!("⎯⎯⎯[{}/60]⎯\n\n", i + 1));
        }
        text.push_str(" Test Files  1 failed (1)\n      Tests  60 failed (60)\n");
        let (got, cut) = entries(&text);
        assert_eq!((got.len(), cut), (50, true));
        assert_eq!(got[49], "FAIL  src/a.test.ts > t49\nAssertionError: 49");

        let long = format!(
            "⎯⎯⎯ Failed Tests 1 ⎯⎯⎯\n FAIL  src/a.test.ts > t\n{}\n⎯⎯⎯[1/1]⎯\n",
            "é".repeat(3_000)
        );
        let (got, cut) = entries(&long);
        assert_eq!((got[0].chars().count(), cut), (MAX_FAILURE_CHARS, true));
    }

    #[test]
    fn an_unknown_runner_keeps_the_trimmed_blocks() {
        let out = numbered(60, &[10, 40]);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(failures(&lines), (blocks(&lines), false));
        assert_eq!(blocks(&lines).len(), 2);
        assert!(blocks(&lines)[0].starts_with("line 8\nline 9\nline 10 FAILED"));
        // vitest's `FAIL` lines without its banner, `●` alone in a line's middle: not
        // recognised.
        let lines = [
            "x",
            " FAIL  src/a.test.ts > t",
            "AssertionError: 1",
            "a ● b",
        ];
        assert_eq!(per_test(&lines), Vec::<String>::new());
    }

    #[test]
    fn clean_strips_escapes_and_replaces_bad_bytes() {
        assert_eq!(clean(b"\x1b[31mred\x1b[0m \x1b[2K\x1b[1Gx"), "red x");
        assert_eq!(clean(b"\x1b]0;title\x07a\x1b]8;;u\x1b\\b"), "ab");
        assert_eq!(clean(b"a\xffb"), "a\u{fffd}b");
    }
}
