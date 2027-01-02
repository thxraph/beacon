//! `beacon run`: runs a test or build command, keeps its full output in a log
//! and prints a view of it cut to a token budget, or with `--json` the result as JSON
//! (decision 0050); with `--from-log`, the same answer for a log already saved.
use crate::budget::tokens;
use crate::report::stamp;
use anyhow::Context as _;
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

/// One finished run, or one read from its saved log (`saved`).
struct Ran {
    log: PathBuf,
    /// The command's exit code; `None` when the time limit ended it.
    code: Option<i32>,
    success: bool,
    /// How long it ran; a saved log does not say.
    elapsed: Option<Duration>,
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
    let seconds = ran.elapsed.unwrap_or_default().as_secs_f64();
    let ended = match ran.code {
        Some(code) => format!("exit {code} after {seconds:.1} s"),
        None => format!("timed out after {seconds:.1} s, ended with what it started"),
    };
    print(&ended, &ran, budget)?;
    Ok(ran.code.unwrap_or(TIMED_OUT))
}

/// Prints the answer for `ran`, its header starting with `ended`.
fn print(ended: &str, ran: &Ran, budget: usize) -> anyhow::Result<()> {
    let header = format!(
        "{ended}; {} lines; full log: {}",
        ran.text.lines().count(),
        ran.log.display()
    );
    let mut out = std::io::stdout().lock();
    out.write_all(view(&header, &ran.text, ran.success, budget).as_bytes())?;
    out.flush()?;
    Ok(())
}

/// The run `file` holds the output of, which ended with `code`: nothing is started or written.
fn saved(file: &Path, code: i32) -> anyhow::Result<Ran> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    Ok(Ran {
        log: file.to_path_buf(),
        code: Some(code),
        success: code == 0,
        elapsed: None,
        text: clean(&utf8(bytes)),
    })
}

/// A saved log's bytes as UTF-8 without a byte-order mark; one that starts with UTF-16's, as
/// Windows PowerShell's redirection writes a file, is decoded.
fn utf8(bytes: Vec<u8>) -> Vec<u8> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        char::decode_utf16(rest.chunks_exact(2).map(|c| unit([c[0], c[1]])))
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>()
            .into_bytes()
    };
    match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => rest.to_vec(),
        _ => bytes,
    }
}

/// `beacon run --from-log`: prints the answer `run` would give for the output saved in `file`,
/// of a command that exited with `code`.
pub fn from_log(file: &Path, code: i32, budget: usize) -> anyhow::Result<()> {
    print(&format!("exit {code}"), &saved(file, code)?, budget)
}

/// `beacon run --from-log --json`: the JSON answer for a saved log, or the `failed` error when
/// it cannot be read.
pub fn from_log_json(file: &Path, code: i32) -> Value {
    match saved(file, code) {
        Ok(ran) => result(&ran, None),
        Err(e) => crate::json::error(crate::json::Code::Failed, format!("{e:#}")),
    }
}

/// `beacon run --json`: the run as the JSON answer, or the `failed` error when the command
/// cannot start or the log cannot be written.
pub fn run_json(home: &Path, command: &[String], timeout: Option<Duration>) -> Value {
    match execute(home, command, timeout) {
        Ok(ran) => result(&ran, Some(command.join(" "))),
        Err(e) => crate::json::error(crate::json::Code::Failed, format!("{e:#}")),
    }
}

/// The JSON answer for `ran`; `command` and `duration_ms` are `null` for a saved log.
fn result(ran: &Ran, command: Option<String>) -> Value {
    let lines: Vec<&str> = ran.text.lines().collect();
    let (failures, truncated) = match ran.success {
        true => (Vec::new(), false),
        false => failures(&lines),
    };
    crate::json::answer(json!({
        "command": command,
        "exit_code": ran.code,
        "timed_out": ran.code.is_none(),
        "duration_ms": ran.elapsed.map(|e| e.as_millis() as u64),
        "failures": failures,
        "summary": summary(&lines),
        "tail": tail(&ran.text, MAX_TAIL),
        "log": ran.log.to_string_lossy().replace('\\', "/"),
        "truncated": truncated,
    }))
}

/// Runs `command` in the current folder with its output logged under `<home>/logs/`; with
/// `timeout`, started by `bench::spawn_tree` and ended with every process it started after
/// that long (`bench::wait_limited`).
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
    let spawned = match timeout {
        Some(_) => crate::bench::spawn_tree(&mut cmd).map(|(c, tree)| (c, Some(tree))),
        None => cmd.spawn().map(|c| (c, None)),
    };
    let (mut child, tree) = match spawned {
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
    let status = match (timeout, &tree) {
        (Some(limit), Some(tree)) => crate::bench::wait_limited(&mut child, tree, start, limit)?,
        _ => Some(child.wait()?),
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
        elapsed: Some(elapsed),
        text: clean(&output),
    })
}

/// `--json`'s `failures`: one entry per failing test when the output is from a runner
/// `summary` knows (`per_test`), else the blocks the trimmed view picks (`blocks`); at most
/// `MAX_FAILURES` of at most `MAX_FAILURE_CHARS` characters, and whether any was cut. A longer
/// entry is cut by where its runner prints the failure (`clip`), a longer block at its end.
fn failures(lines: &[&str]) -> (Vec<String>, bool) {
    let mut entries = per_test(lines);
    let tests = !entries.is_empty();
    if !tests {
        entries = blocks(lines).into_iter().map(|b| (b, false)).collect();
    }
    let mut cut = entries.len() > MAX_FAILURES;
    let out = entries
        .into_iter()
        .take(MAX_FAILURES)
        .map(|(entry, end)| {
            if entry.chars().count() <= MAX_FAILURE_CHARS {
                return entry;
            }
            cut = true;
            match tests {
                true => clip(&entry, MAX_FAILURE_CHARS, end),
                false => entry.chars().take(MAX_FAILURE_CHARS).collect(),
            }
        })
        .collect();
    (out, cut)
}

/// A per-test entry over `max` characters cut to at most `max` by where its runner prints the
/// failure: its header line, then, with `end` (`cargo test`'s panic, pytest's `E` lines and a
/// chained traceback's final exception), the last lines that fit, else (jest's and vitest's
/// message, diff and code frame) the first, and `… N lines left out` for the rest. When not
/// even the line next to the header fits, it is cut on a character to the room left, keeping
/// its end with `end`, else its start; a header that does not fit keeps its start. With `end`,
/// a trailer the runner prints after the failure (`trailer`) is left out first, as one
/// `… N lines left out` line at the end, and the rule applies to the part before it, unless
/// that part is only the header.
fn clip(entry: &str, max: usize, end: bool) -> String {
    let lines: Vec<&str> = entry.lines().collect();
    if let Some(t) = lines
        .iter()
        .position(|l| end && trailer(l))
        .filter(|&t| t > 1)
    {
        let gap = skipped(lines.len() - t);
        let room = max.saturating_sub(gap.chars().count() + 1);
        let part = lines[..t].join("\n");
        let part = match part.chars().count() <= room {
            true => part,
            false => clip(&part, room, end),
        };
        return format!("{part}\n{gap}");
    }
    let mut order = lines[1..].to_vec();
    if end {
        order.reverse();
    }
    let gap = |n: usize| match n {
        0 => 0,
        n => skipped(n).chars().count() + 1,
    };
    // The characters written, each line counted with a newline; the last line has none, so the
    // room is `max + 1`.
    let mut used = 0;
    let mut kept: Vec<String> = Vec::new();
    for (i, line) in std::iter::once(lines[0]).chain(order).enumerate() {
        let (size, left) = (line.chars().count(), lines.len() - i - 1);
        if used + size + 1 + gap(left) <= max + 1 {
            used += size + 1;
            kept.push(line.to_string());
            continue;
        }
        if i <= 1 {
            let room = max.saturating_sub(used + gap(left));
            kept.push(match end && i == 1 {
                true => line.chars().skip(size - room).collect(),
                false => line.chars().take(room).collect(),
            });
        }
        break;
    }
    let left = lines.len() - kept.len();
    let gap = (left > 0).then(|| skipped(left));
    if end {
        let mut tail = kept.split_off(1);
        tail.reverse();
        kept.extend(gap.into_iter().chain(tail));
    } else {
        kept.extend(gap);
    }
    kept.join("\n")
}

/// Whether `line` starts what `cargo test` and pytest print after a test's failure: the
/// backtrace `RUST_BACKTRACE` asks for (`stack backtrace:`), or a pytest section of captured
/// output (`----- Captured stdout call -----`, `Captured stderr setup`, `Captured log
/// teardown`, …: pytest's `sep("-", …)`, at least one dash on each side).
fn trailer(line: &str) -> bool {
    let title = line.trim_matches('-');
    line == "stack backtrace:"
        || line.starts_with('-')
            && line.ends_with('-')
            && title.starts_with(" Captured ")
            && title.ends_with(' ')
}

/// The line that stands for `n` lines left out.
fn skipped(n: usize) -> String {
    format!("… {n} lines left out")
}

/// The failure blocks the trimmed view picks (`view`): each failure line with the lines
/// around it, overlapping or touching blocks merged, each block's lines joined.
fn blocks(lines: &[&str]) -> Vec<String> {
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for i in failure_lines(lines) {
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

/// One entry per failing test, from every runner whose failure headers the output holds:
/// `cargo test` (`cargo_tests`), pytest (`pytest_tests`), jest (`jest_tests`), vitest
/// (`vitest_tests`), in output order (an entry that starts inside an earlier one is left out),
/// at most `MAX_FAILURES + 1`, enough to tell the list was cut. Each entry runs from its
/// header to the next header or the end of the failures section, without trailing blank
/// lines, its first line's indent removed, and without pytest-xdist's worker line under the
/// header (it names the interpreter's absolute path). Each with whether its runner prints the
/// failure at the entry's end (`cargo test`, pytest) rather than under the header, for `clip`.
/// Empty when no runner's headers are found.
fn per_test(lines: &[&str]) -> Vec<(String, bool)> {
    let mut ranges: Vec<(usize, usize, bool)> =
        [cargo_tests, pytest_tests, jest_tests, vitest_tests]
            .iter()
            .zip([true, true, false, false])
            .flat_map(|(runner, end)| runner(lines).into_iter().map(move |(a, b)| (a, b, end)))
            .collect();
    ranges.sort_by_key(|&(a, _, _)| a);
    let mut last = 0;
    ranges.retain(|&(a, b, _)| {
        let keep = a >= last;
        if keep {
            last = b;
        }
        keep
    });
    ranges
        .into_iter()
        .take(MAX_FAILURES + 1)
        .map(|(a, mut b, end)| {
            while b > a + 1 && lines[b - 1].trim().is_empty() {
                b -= 1;
            }
            let body = &lines[a + 1..b];
            let worker = body.first().is_some_and(|l| xdist_worker(l));
            let entry = std::iter::once(lines[a].trim_start())
                .chain(body[usize::from(worker)..].iter().copied())
                .collect::<Vec<_>>()
                .join("\n");
            (entry, end)
        })
        .collect()
}

/// pytest-xdist's `[gw0] linux -- Python 3.12.3 /path/to/python` line.
fn xdist_worker(line: &str) -> bool {
    line.strip_prefix("[gw")
        .and_then(|l| l.split_once("] "))
        .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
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

/// `cargo test`: after a `failures:` line, each `---- <test> stdout ----` up to the next one,
/// the `failures:` list or `test result:`. `successes:` (`--show-output`'s passing tests) and
/// `test result:` end that part.
fn cargo_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut inside = false;
    sections(lines, |l| {
        let t = l.trim();
        if t == "failures:" || t == "successes:" || t.starts_with("test result: ") {
            inside = t == "failures:";
            Mark::End
        } else if inside && t.starts_with("---- ") && t.ends_with(" stdout ----") {
            Mark::Head
        } else {
            Mark::Body
        }
    })
}

/// The name in a `=`-framed line (`==== FAILURES ====` gives `FAILURES`), for pytest's
/// banners.
fn banner(l: &str) -> Option<&str> {
    let t = l.trim();
    let inner = t.trim_matches('=').trim();
    (t.starts_with('=') && t.ends_with('=') && !inner.is_empty()).then_some(inner)
}

/// Whether a line is `pytest -q`'s closing counts line, which has no banner: `2 failed, 2
/// passed in 0.08s`, ` (0:01:15)` after the seconds from a minute on.
fn quiet_counts(l: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some((counts, time)) = l.trim_end().rsplit_once(" in ") else {
        return false;
    };
    let (seconds, clock) = time.split_once(" (").unwrap_or((time, "0)"));
    let words = "failed passed error errors skipped xfailed xpassed warning warnings deselected";
    // The first count is one of pytest's own; a plugin's (`3 rerun`) can follow.
    counts.split(", ").enumerate().all(|(i, item)| {
        item.split_once(' ').is_some_and(|(n, w)| {
            number(n)
                && (words.split(' ').any(|k| k == w)
                    || i > 0 && w.bytes().all(|b| b.is_ascii_lowercase()))
        })
    }) && seconds
        .strip_suffix('s')
        .and_then(|s| s.split_once('.'))
        .is_some_and(|(a, b)| number(a) && number(b))
        && clock
            .strip_suffix(')')
            .is_some_and(|c| c.split(':').all(number))
}

/// pytest: each `____ <test> ____` section of the `FAILURES` and `ERRORS` parts, up to the
/// next section, a `=` banner as wide as the one that opened the part (pytest pads its own
/// banners and its plugins' to the terminal's width; a test's output can print other `=`
/// lines) or `-q`'s closing counts line (`quiet_counts`); without such sections, each `FAILED`
/// and `ERROR` line of the short test summary.
fn pytest_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut width = None;
    let found = sections(lines, |l| {
        let wide = |w| l.trim().chars().count() == w;
        if let Some(name) = banner(l).filter(|_| width.is_none_or(wide)) {
            let opens = name == "FAILURES" || name == "ERRORS";
            width = opens.then(|| l.trim().chars().count());
            return Mark::End;
        }
        if width.is_some() && quiet_counts(l) {
            width = None;
            return Mark::End;
        }
        // `____ test_x ____`, not the `_ _ _ _` between a traceback's frames.
        let t = l.trim();
        let name = t.trim_matches(['_', ' ']);
        let section = t.starts_with('_') && t.ends_with('_') && t.contains(' ');
        match width.is_some() && section && !name.is_empty() {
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

/// jest: each `● <suite> › <test>` block (`● Test suite failed to run` too, `● Console` and
/// the `● Validation Warning:` kind not), up to the next one, a file's `PASS` or `FAIL` line,
/// or a line without indent (the summary). The blocks jest repeats under `Summary of all
/// failing tests`, up to `Test Suites:`, are skipped when blocks came before it (with the
/// summary reporter alone they are the only ones).
fn jest_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    let (mut seen, mut repeat) = (false, false);
    sections(lines, |l| {
        let t = l.trim_start();
        if t.starts_with("Summary of all failing tests") {
            repeat = seen;
        } else if t.starts_with("Test Suites:") {
            repeat = false;
        }
        if !repeat
            && t.starts_with("● ")
            && !t.starts_with("● Console")
            && !t.ends_with(" Warning:")
        {
            seen = true;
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
/// `FAIL  <file> > … > <test>` up to the next one, a `⎯` line with text (a banner, the `[1/3]`
/// separators) or the `Test Files` summary; a bare `⎯` line (before an error's `Serialized
/// Error:`) is in the entry. Headers printed one under the other (tests that failed with one
/// error) share an entry.
fn vitest_tests(lines: &[&str]) -> Vec<(usize, usize)> {
    let (mut inside, mut after_head) = (false, false);
    sections(lines, |l| {
        let t = l.trim();
        let head = inside && t.starts_with("FAIL ");
        let bar = t.starts_with('⎯').then(|| t.trim_matches('⎯').trim());
        let mark = if let Some(text) = bar.filter(|text| !text.is_empty()) {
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
        if let Some(inner) = banner(line).filter(|&i| closing(i)) {
            return Some(flat(inner));
        }
    }
    None
}

/// Whether a line holds a runner's counts (`passed`, `failed`, …).
fn counted(l: &str) -> bool {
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
}

/// Whether a line reads as pytest's closing counts (`2 failed, 1 passed in 0.08s`).
fn closing(l: &str) -> bool {
    l.contains(" in ") && counted(l)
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

/// A command for the program `name` (found as [`program`] finds it) that a process without a
/// console, the daemon, can start: on Windows with no console window of its own, which a
/// console program started from a detached process would otherwise open on the desktop.
pub(crate) fn windowless(name: &str) -> Command {
    let cmd = Command::new(program(name));
    #[cfg(windows)]
    let cmd = {
        use std::os::windows::process::CommandExt;
        let mut cmd = cmd;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        cmd
    };
    cmd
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
    if FAILURE_MARKS.iter().any(|m| line.contains(m)) || line.trim_start().starts_with("Failed ") {
        return true;
    }
    after_error(line, |rest| rest.starts_with([':', '[']) || coded(rest))
}

/// Whether what follows an `error` of the line, in any case, is as `is` says.
fn after_error(line: &str, is: impl Fn(&str) -> bool) -> bool {
    let lower = line.to_ascii_lowercase();
    lower
        .match_indices("error")
        .any(|(i, _)| is(&lower[i + 5..]))
}

/// Whether `rest` starts with a space, a code of letters then digits, and a colon, as compilers
/// write it after `error`.
fn coded(rest: &str) -> bool {
    let Some(code) = rest.strip_prefix(' ') else {
        return false;
    };
    let number = code.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let end = number.trim_start_matches(|c: char| c.is_ascii_digit());
    number.len() < code.len() && end.len() < number.len() && end.starts_with(':')
}

/// The indexes of the lines that open a failure block: the lines that look like failures. An
/// `error <code>:` line opens one once (leading and trailing spaces aside), since a build may
/// print it again in its summary and it nearly always names its place; any other text may be another test's.
fn failure_lines(lines: &[&str]) -> impl Iterator<Item = usize> {
    let mut seen = BTreeSet::new();
    lines
        .iter()
        .enumerate()
        .filter(move |(_, l)| is_failure(l) && (!after_error(l, coded) || seen.insert(l.trim())))
        .map(|(i, _)| i)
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
        for i in failure_lines(&lines) {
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
            out.push_str(&format!("{}\n", skipped(i - next)));
        }
        out.push_str(lines[i]);
        out.push('\n');
        next = i + 1;
    }
    if lines.len() > next {
        out.push_str(&format!("{}\n", skipped(lines.len() - next)));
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
            "  Failed Shop.Tests.CartTests.Adds [5 ms]",
            "Failed to load the cart",
            "src/Cart.cs(12,8): error CS1061: no 'Totl'",
            "src/cart.ts(3,5): ERROR TS2322: not a number",
            "npm error E404: not found",
        ] {
            assert!(is_failure(yes), "{yes}");
        }
        for no in [
            "ok 3 - adds",
            "0 errors",
            "TypeErrors: none",
            "error handling done",
            "Failed!  - Failed:     2, Passed:    40",
            "Passed!  - Failed:     0, Passed:     7",
            "the upload Failed once",
            "error code: 1",
            "error 404: not found",
            "error in line5: x",
        ] {
            assert!(!is_failure(no), "{no}");
        }
    }

    const TESTS: &str = include_str!("../tests/fixtures/run/dotnet.txt");
    const BUILD: &str = include_str!("../tests/fixtures/run/dotnet-build.txt");

    /// `text` between passing lines, long enough that a view of it has to choose.
    fn buried(text: &str) -> String {
        format!("{}{text}{}", numbered(200, &[]), numbered(200, &[]))
    }

    #[test]
    fn a_failed_line_opens_a_block_down_to_its_stack_trace() {
        let v = view("h", &buried(TESTS), false, 800);
        for shown in [
            "Failed Shop.Tests.CartTests.Total_AddsThePrices [12 ms]",
            "CartTests.cs:line 18",
            "Failed Shop.Tests.CartTests.Coupon_TakesOff(",
            "Cart.cs:line 31",
        ] {
            assert!(v.contains(shown), "{shown} in {v}");
        }
        let passed = include_str!("../tests/fixtures/run/dotnet-passed.txt");
        assert!(!passed.lines().any(is_failure));
    }

    #[test]
    fn a_compile_error_with_a_code_is_a_failure() {
        let error =
            "src/cart.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.";
        let v = view("h", &buried(&format!("{error}\n")), false, 800);
        assert!(v.contains(error), "{v}");
    }

    #[test]
    fn a_compile_error_printed_again_opens_no_second_block() {
        // The build's errors as it runs, and again in its summary: far enough below for no other
        // block to hold them, such as that of the `Build FAILED.` line.
        let lines: Vec<&str> = BUILD.lines().collect();
        let (run, summary) = lines.split_at(6);
        let out = buried(&format!(
            "{}\n{}{}\n",
            run.join("\n"),
            numbered(200, &[]),
            summary.join("\n")
        ));
        assert_eq!(out.matches("error CS1061").count(), 2);
        let v = view("h", &out, false, 800);
        assert_eq!(v.matches("error CS1061").count(), 1, "{v}");
        let (gaps, shown): (Vec<&str>, Vec<&str>) =
            v.lines().skip(1).partition(|l| l.starts_with("… "));
        let left: usize = gaps
            .iter()
            .map(|g| g.split(' ').nth(1).unwrap().parse::<usize>().unwrap())
            .sum();
        assert_eq!(left + shown.len(), out.lines().count(), "{v}");
        let found = blocks(&out.lines().collect::<Vec<_>>());
        assert_eq!(found.concat().matches("error CS1061").count(), 1);
    }

    #[test]
    fn two_tests_failing_with_one_message_are_both_shown() {
        // Whether their headers are failure lines or not, and Rust's errors, whose place stands
        // on the next line.
        for failed in [
            |test| format!("  Failed CartTests.{test} [1 ms]\n   Cart error: closed\n"),
            |test| format!("  ● cart › {test}\n\n    TypeError: cart is not a function\n"),
            |test| format!("error[E0425]: cannot find value `cart`\n  --> src/{test}.rs:3:5\n"),
        ] {
            let (adds, removes) = (failed("adds"), failed("removes"));
            let v = view(
                "h",
                &buried(&format!("{adds}{}{removes}", numbered(20, &[]))),
                false,
                800,
            );
            assert!(v.contains(&adds) && v.contains(&removes), "{v}");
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

        // A failure line longer than the room is cut on a character.
        let long = format!(
            "⎯⎯⎯ Failed Tests 1 ⎯⎯⎯\n FAIL  src/a.test.ts > t\nAssertionError: {}\n⎯⎯⎯[1/1]⎯\n",
            "é".repeat(3_000)
        );
        let (got, cut) = entries(&long);
        assert_eq!((got[0].chars().count(), cut), (MAX_FAILURE_CHARS, true));
        assert!(got[0].starts_with("FAIL  src/a.test.ts > t\nAssertionError: éé"));
        // In `cargo test`'s and pytest's entries, its end.
        let long = format!(
            "thread 't' panicked at src/a.rs:1:1:\n{}end",
            "é".repeat(3_000)
        );
        let e = one_cut_entry(&cargo_run("t", &long));
        assert_eq!(e.chars().count(), MAX_FAILURE_CHARS);
        assert!(
            e.starts_with("---- t stdout ----\n… 1 lines left out\néé"),
            "{e}"
        );
        assert!(e.ends_with("éend"));
        // An entry of one line keeps its start.
        let long = format!(
            "{}\nFAILED tests/test_x.py::test_a - {}\n",
            sep("short test summary info"),
            "é".repeat(3_000)
        );
        let e = one_cut_entry(&long);
        assert_eq!(e.chars().count(), MAX_FAILURE_CHARS);
        assert!(e.starts_with("FAILED tests/test_x.py::test_a - éé"));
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
        assert!(per_test(&lines).is_empty());
    }

    const CARGO: &str = include_str!("../tests/fixtures/run/cargo.txt");

    /// A pytest run's frame around `body`, the lines of its `FAILURES` part.
    fn pytest_run(body: &str) -> String {
        format!(
            "============================= test session starts ==============================\nrootdir: /work/shop\ncollected 4 items\n\ntests/test_io.py FFF.                                                    [100%]\n\n=================================== FAILURES ===================================\n{body}=========================== short test summary info ============================\nFAILED tests/test_io.py::test_import - assert 2 == 3\n========================= 3 failed, 1 passed in 0.05s ==========================\n"
        )
    }

    #[test]
    fn a_cargo_entry_over_the_cap_keeps_the_panic() {
        let mut text = String::from(
            "running 1 test\ntest db::tests::migrates ... FAILED\n\nfailures:\n\n---- db::tests::migrates stdout ----\n",
        );
        for i in 0..60 {
            text.push_str(&format!(
                "2026-11-23T08:12:03Z DEBUG sqlx::query: applying migration step {i:03} of the schema\n"
            ));
        }
        text.push_str("thread 'db::tests::migrates' panicked at src/db.rs:88:5:\nassertion `left == right` failed\n  left: 3\n right: 4\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n\nfailures:\n    db::tests::migrates\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n");
        let (got, cut) = entries(&text);
        assert!(cut);
        assert_eq!(got.len(), 1, "{got:#?}");
        let e = &got[0];
        assert!(e.chars().count() <= MAX_FAILURE_CHARS, "{}", e.len());
        // The header, then the last lines that fit: the output's end and the panic.
        assert!(
            e.starts_with("---- db::tests::migrates stdout ----\n… "),
            "{e}"
        );
        assert!(
            e.ends_with("\n2026-11-23T08:12:03Z DEBUG sqlx::query: applying migration step 059 of the schema\nthread 'db::tests::migrates' panicked at src/db.rs:88:5:\nassertion `left == right` failed\n  left: 3\n right: 4\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace"),
            "{e}"
        );
    }

    #[test]
    fn a_pytest_entry_over_the_cap_keeps_the_e_lines() {
        let mut body = String::from(
            "______________________________ test_monthly_report _______________________________\n\n    def test_monthly_report():\n",
        );
        for i in 0..44 {
            body.push_str(&format!("        rows.append(Row(sku=\"A-{i:04}\", qty=3, price=Decimal(\"12.50\"), region=\"north\"))\n"));
        }
        body.push_str("        report = Report(rows)\n>       assert report.total() == 4200\nE       assert 4100 == 4200\nE        +  where 4100 = <bound method Report.total of <shop.report.Report object at 0x7f00>>()\n\ntests/test_report.py:52: AssertionError\n");
        let (got, cut) = entries(&pytest_run(&body));
        assert!(cut);
        assert_eq!(got.len(), 1, "{got:#?}");
        let e = &got[0];
        assert!(e.chars().count() <= MAX_FAILURE_CHARS, "{}", e.len());
        assert!(e.starts_with("______________________________ test_monthly_report ____"));
        assert!(e.contains(" lines left out\n"), "{e}");
        assert!(
            e.contains("\n>       assert report.total() == 4200\nE       assert 4100 == 4200\n"),
            "{e}"
        );
        assert!(
            e.ends_with("\n\ntests/test_report.py:52: AssertionError"),
            "{e}"
        );
    }

    #[test]
    fn a_test_printing_an_equals_banner_does_not_end_pytest_failures() {
        let body = "____ test_import ____\n\n    def test_import():\n>       assert load(\"orders.csv\") == 3\nE       assert 2 == 3\n\ntests/test_io.py:4: AssertionError\n----- Captured stdout call -----\n=== loading orders.csv ===\n2 rows\n____ test_totals ____\n\n>       assert total() == 42\nE       assert 41 == 42\n\ntests/test_io.py:8: AssertionError\n____ test_coupon ____\n\n>       assert coupon() is not None\nE       assert None is not None\n\ntests/test_io.py:12: AssertionError\n";
        let (got, cut) = entries(&pytest_run(body));
        assert!(!cut);
        assert_eq!(got.len(), 3, "{got:#?}");
        assert!(
            got[0].ends_with("-----\n=== loading orders.csv ===\n2 rows"),
            "{}",
            got[0]
        );
        assert!(got[1].starts_with("____ test_totals ____\n"));
        assert!(
            got[2].ends_with("tests/test_io.py:12: AssertionError"),
            "{}",
            got[2]
        );
        none_of_the_frame(&got);
    }

    #[test]
    fn mixed_output_keeps_every_runners_failures_in_order() {
        let (got, _) = entries(&format!("{CARGO}{VITEST_ONE}"));
        let (cargo, vitest) = (entries(CARGO).0, entries(VITEST_ONE).0);
        assert_eq!(got, [&cargo[..], &vitest[..]].concat());
        assert_eq!(got.len(), 3);
        // A line shaped like cargo's header in another runner's output is no failure.
        assert_eq!(
            entries(&format!("---- fetch stdout ----\n{VITEST_ONE}")).0,
            vitest
        );
    }

    #[test]
    fn cargo_show_output_gives_only_the_failing_tests() {
        let text = "running 3 tests\ntest cart::tests::adds ... ok\ntest cart::tests::removes ... ok\ntest cart::tests::totals ... FAILED\n\nsuccesses:\n\n---- cart::tests::adds stdout ----\nadded 1 item\n\n---- cart::tests::removes stdout ----\nremoved 1 item\n\n\nsuccesses:\n    cart::tests::adds\n    cart::tests::removes\n\nfailures:\n\n---- cart::tests::totals stdout ----\nthread 'cart::tests::totals' panicked at src/cart.rs:42:9:\nassertion `left == right` failed\n  left: 41\n right: 42\n\n\nfailures:\n    cart::tests::totals\n\ntest result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        assert_eq!(
            entries(text).0,
            [
                "---- cart::tests::totals stdout ----\nthread 'cart::tests::totals' panicked at src/cart.rs:42:9:\nassertion `left == right` failed\n  left: 41\n right: 42"
            ]
        );
    }

    #[test]
    fn jest_suites_failing_alike_stay_two_entries() {
        let suite = |file: &str| {
            format!(
                " FAIL  {file}\n  ● Test suite failed to run\n\n    SyntaxError: src/money.js: Unexpected token (3:14)\n\n    > 3 |   n * 100;;\n        |              ^\n\n"
            )
        };
        let text = format!(
            "{}{}Test Suites: 2 failed, 2 total\nTests:       0 total\n",
            suite("src/a.test.js"),
            suite("src/b.test.js")
        );
        let (got, cut) = entries(&text);
        assert!(!cut);
        assert_eq!(got.len(), 2, "{got:#?}");
        assert_eq!(got[0], got[1]);
        assert!(got[0].starts_with("● Test suite failed to run\n\n    SyntaxError: "));
    }

    #[test]
    fn many_failing_tests_stop_at_the_cap() {
        let mut text = String::from(" FAIL  src/a.test.js\n");
        for i in 0..10_000 {
            text.push_str(&format!(
                "  ● a › t{i:05}\n\n    expect(received).toBe(expected)\n\n"
            ));
        }
        text.push_str("Test Suites: 1 failed, 1 total\n");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(per_test(&lines).len(), MAX_FAILURES + 1);
        let (got, cut) = failures(&lines);
        assert_eq!((got.len(), cut), (MAX_FAILURES, true));
        assert_eq!(
            got[49],
            "● a › t00049\n\n    expect(received).toBe(expected)"
        );
    }

    #[test]
    fn pytest_xdist_worker_lines_are_left_out() {
        let body = "____ test_totals ____\n[gw0] linux -- Python 3.12.3 /home/u/shop/.venv/bin/python3\n\n>       assert total() == 42\nE       assert 41 == 42\n\ntests/test_io.py:8: AssertionError\n";
        assert_eq!(
            entries(&pytest_run(body)).0,
            [
                "____ test_totals ____\n\n>       assert total() == 42\nE       assert 41 == 42\n\ntests/test_io.py:8: AssertionError"
            ]
        );
    }

    #[test]
    fn vitest_serialized_error_stays_in_its_entry() {
        let text = "⎯⎯⎯ Failed Tests 2 ⎯⎯⎯\n\n FAIL  src/a.test.ts > a > reads\nError: boom\n ❯ src/a.test.ts:3:11\n\n⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯\nSerialized Error: { code: 'E_BOOM' }\n⎯⎯⎯[1/2]⎯\n\n FAIL  src/a.test.ts > a > writes\nError: bang\n\n⎯⎯⎯[2/2]⎯\n\n Test Files  1 failed (1)\n      Tests  2 failed (2)\n";
        let (got, _) = entries(text);
        assert_eq!(got.len(), 2, "{got:#?}");
        assert!(
            got[0].ends_with("\nSerialized Error: { code: 'E_BOOM' }"),
            "{}",
            got[0]
        );
        assert_eq!(got[1], "FAIL  src/a.test.ts > a > writes\nError: bang");
    }

    #[test]
    fn jest_config_warnings_are_no_entries() {
        let text = "● Validation Warning:\n\n  Unknown option \"testPathPattern\" with value \"x\" was found.\n  This is probably a typing mistake.\n\n● Deprecation Warning:\n\n  Option \"setupTestFrameworkScriptFile\" was replaced.\n\n FAIL  src/cart.test.js\n  ● cart › totals\n\n    expect(received).toBe(expected)\n\nTest Suites: 1 failed, 1 total\n";
        assert_eq!(
            entries(text).0,
            ["● cart › totals\n\n    expect(received).toBe(expected)"]
        );
    }

    #[test]
    fn pytest_quiet_counts_line_ends_the_last_entry() {
        let text = ".F.F                                                                     [100%]\n=================================== FAILURES ===================================\n____ test_a ____\n\n>       assert 1 == 2\nE       assert 1 == 2\n\ntests/test_x.py:2: AssertionError\n____ test_b ____\n\n>       assert 3 == 4\nE       assert 3 == 4\n\ntests/test_x.py:5: AssertionError\n2 failed, 2 passed in 0.08s\n";
        let (got, _) = entries(text);
        assert_eq!(got.len(), 2, "{got:#?}");
        assert!(
            got[1].ends_with("tests/test_x.py:5: AssertionError"),
            "{}",
            got[1]
        );
    }

    /// pytest's `write_sep("=", title)` on an 80-column terminal.
    fn sep(title: &str) -> String {
        let fill = "=".repeat((78 - title.len()) / 2);
        let odd = if title.len() % 2 == 1 { "=" } else { "" };
        format!("{fill} {title} {fill}{odd}")
    }

    /// A `cargo test` run whose one failing test printed `body`.
    fn cargo_run(test: &str, body: &str) -> String {
        format!(
            "running 1 test\ntest {test} ... FAILED\n\nfailures:\n\n---- {test} stdout ----\n{body}\n\n\nfailures:\n    {test}\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n"
        )
    }

    /// The one entry of `text`, checked to be cut and at most `MAX_FAILURE_CHARS` long.
    fn one_cut_entry(text: &str) -> String {
        let (got, cut) = entries(text);
        assert!(cut);
        assert_eq!(got.len(), 1, "{got:#?}");
        assert!(got[0].chars().count() <= MAX_FAILURE_CHARS, "{}", got[0]);
        got[0].clone()
    }

    #[test]
    fn failure_looking_lines_above_the_panic_do_not_push_it_out() {
        let mut body = String::new();
        for i in 0..40 {
            body.push_str(&format!(
                "[WARN] attempt {i}: error: connection refused (os error 111), retrying\n"
            ));
        }
        body.push_str("thread 'net::tests::fetches' panicked at src/net.rs:12:5:\ncalled `Result::unwrap()` on an `Err` value: Timeout");
        let e = one_cut_entry(&cargo_run("net::tests::fetches", &body));
        assert!(
            e.starts_with("---- net::tests::fetches stdout ----\n… "),
            "{e}"
        );
        assert!(
            e.ends_with("retrying\nthread 'net::tests::fetches' panicked at src/net.rs:12:5:\ncalled `Result::unwrap()` on an `Err` value: Timeout"),
            "{e}"
        );

        // A long line two lines above the panic is left out, not cut.
        let state = format!("state: {{ rows: [{}] }}", "1, ".repeat(800));
        let body = format!(
            "step 1\nstep 2\nstep 3\nstep 4\nstep 5\n{state}\nchecking totals\nthread 'a::tests::t' panicked at src/a.rs:9:5:\nassertion `left == right` failed\n  left: 3\n right: 4"
        );
        assert_eq!(
            one_cut_entry(&cargo_run("a::tests::t", &body)),
            "---- a::tests::t stdout ----\n… 6 lines left out\nchecking totals\nthread 'a::tests::t' panicked at src/a.rs:9:5:\nassertion `left == right` failed\n  left: 3\n right: 4"
        );
    }

    #[test]
    fn a_pytest_chained_exception_over_the_cap_keeps_the_last_e_lines() {
        // `--tb=long`: every frame's source up to its `>` line.
        let mut body = String::from(
            "_______________________________ test_saves_order _______________________________\n\n",
        );
        for f in 0..3 {
            body.push_str(&format!("    def step_{f}(session):\n"));
            for i in 0..8 {
                body.push_str(&format!("        session.add(Order(id={i}, sku=42, region=\"north\", placed_at=datetime(2026, 11, 23)))\n"));
            }
            body.push_str(&format!(">       step_{}(session)\n\nshop/orders.py:{}: \n_ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _\n\n", f + 1, 10 * f + 9));
        }
        body.push_str("    def step_3(session):\n>       session.connection().exec_driver_sql(\"INSERT INTO orders (id, sku) VALUES (1, 42)\")\nE       sqlite3.IntegrityError: UNIQUE constraint failed: orders.id\n\n.venv/lib/python3.12/site-packages/sqlalchemy/engine/default.py:941: IntegrityError\n\nThe above exception was the direct cause of the following exception:\n\n    def test_saves_order(session):\n>       session.commit()\nE       sqlalchemy.exc.IntegrityError: (sqlite3.IntegrityError) UNIQUE constraint failed: orders.id\nE       [SQL: INSERT INTO orders (id, sku) VALUES (?, ?)]\nE       [parameters: (1, 42)]\nE       (Background on this error at: https://sqlalche.me/e/20/gkpj)\n\n.venv/lib/python3.12/site-packages/sqlalchemy/engine/default.py:941: IntegrityError\n");
        let e = one_cut_entry(&pytest_run(&body));
        assert!(e.starts_with("_______________________________ test_saves_order ___"));
        assert!(
            e.contains("\nE       sqlalchemy.exc.IntegrityError: (sqlite3.IntegrityError) UNIQUE constraint failed: orders.id\nE       [SQL: INSERT INTO orders (id, sku) VALUES (?, ?)]\nE       [parameters: (1, 42)]\n"),
            "{e}"
        );
        assert!(e.ends_with("default.py:941: IntegrityError"), "{e}");
    }

    #[test]
    fn a_long_captured_log_after_the_e_lines_is_left_out_first() {
        let mut body = String::from(
            "____ test_sync ____\n\n    def test_sync():\n>       assert sync() == 3\nE       assert 2 == 3\n\ntests/test_sync.py:7: AssertionError\n------------------------------ Captured log call -------------------------------\n",
        );
        for i in 0..40 {
            body.push_str(&format!("WARNING  shop.sync:sync.py:{i} retrying the upload of batch {i:03} after a server timeout\n"));
        }
        assert_eq!(
            one_cut_entry(&pytest_run(&body)),
            "____ test_sync ____\n\n    def test_sync():\n>       assert sync() == 3\nE       assert 2 == 3\n\ntests/test_sync.py:7: AssertionError\n… 41 lines left out"
        );
    }

    #[test]
    fn a_long_backtrace_after_the_panic_is_left_out_first() {
        let panic = "thread 'db::tests::migrates' panicked at src/db.rs:88:5:\nassertion `left == right` failed\n  left: 3\n right: 4";
        let mut trace = String::from("stack backtrace:\n");
        for i in 0..60 {
            trace.push_str(&format!(
                "  {i:2}: shop::db::migrate::step_{i}\n             at ./src/db/migrate.rs:{i}:9\n"
            ));
        }
        trace.push_str("note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.");
        let test = "db::tests::migrates";
        assert_eq!(
            one_cut_entry(&cargo_run(test, &format!("{panic}\n{trace}"))),
            format!("---- {test} stdout ----\n{panic}\n… 122 lines left out")
        );

        // A long output before the panic too: the header, a gap, the output's end and the
        // panic, a gap.
        let mut log = String::new();
        for i in 0..60 {
            log.push_str(&format!(
                "2026-11-23T08:12:03Z DEBUG sqlx::query: applying migration step {i:03}\n"
            ));
        }
        let e = one_cut_entry(&cargo_run(test, &format!("{log}{panic}\n{trace}")));
        assert!(
            e.starts_with(&format!("---- {test} stdout ----\n… ")),
            "{e}"
        );
        assert!(
            e.ends_with(&format!(
                "migration step 059\n{panic}\n… 122 lines left out"
            )),
            "{e}"
        );

        // Only the header before the backtrace: the last lines that fit, as before.
        let e = one_cut_entry(&cargo_run(test, &trace));
        assert!(
            e.starts_with(&format!("---- {test} stdout ----\n… ")),
            "{e}"
        );
        assert!(e.ends_with("for a verbose backtrace."), "{e}");
    }

    #[test]
    fn an_entry_with_a_short_trailer_within_the_cap_stays_whole() {
        let body = "____ test_sync ____\n\n>       assert sync() == 3\nE       assert 2 == 3\n\ntests/test_sync.py:7: AssertionError\n----------------------------- Captured stdout call -----------------------------\nloaded 2 rows\n------------------------------ Captured log call -------------------------------\nWARNING  shop.sync:sync.py:12 one row skipped\n";
        let (got, cut) = entries(&pytest_run(body));
        assert!(!cut);
        assert_eq!(got, [body.trim_end()]);

        let panic = "thread 't' panicked at src/a.rs:9:5:\nexplicit panic\nstack backtrace:\n   0: a::t\n             at ./src/a.rs:9:5\nnote: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.";
        let (got, cut) = entries(&cargo_run("t", panic));
        assert!(!cut);
        assert_eq!(got, [format!("---- t stdout ----\n{panic}")]);
    }

    #[test]
    fn vitest_and_jest_entries_over_the_cap_keep_the_assertion_and_diff() {
        let mut vitest = String::from(
            "⎯⎯⎯ Failed Tests 1 ⎯⎯⎯\n\n FAIL  src/cart.test.ts > cart > lists the items\nAssertionError: expected [ …(60) ] to deeply equal [ …(60) ]\n\n- Expected\n+ Received\n\n  [\n",
        );
        let mut jest = String::from(
            " FAIL  src/cart.test.js\n  ● cart › lists the items\n\n    expect(received).toEqual(expected) // deep equality\n\n    - Expected  - 60\n    + Received  + 60\n\n      Array [\n",
        );
        for i in 0..60 {
            vitest.push_str(&format!(
                "-   \"item-{i:03}: the name the cart should list\",\n+   \"item-{i:03}: the name the cart lists\",\n"
            ));
            jest.push_str(&format!(
                "    -   \"item-{i:03}: the name the cart should list\",\n    +   \"item-{i:03}: the name the cart lists\",\n"
            ));
        }
        vitest.push_str("  ]\n\n ❯ src/cart.test.ts:30:24\n     30|     expect(cart.items()).toEqual(expected)\n\n⎯⎯⎯[1/1]⎯\n\n Test Files  1 failed (1)\n      Tests  1 failed (1)\n");
        jest.push_str("      ]\n\n    > 30 |   expect(cart.items()).toEqual(expected);\n\n      at Object.toEqual (src/cart.test.js:30:24)\n\nTest Suites: 1 failed, 1 total\n");
        let e = one_cut_entry(&vitest);
        assert!(
            e.starts_with("FAIL  src/cart.test.ts > cart > lists the items\nAssertionError: expected [ …(60) ] to deeply equal [ …(60) ]\n\n- Expected\n+ Received\n\n  [\n-   \"item-000: the name the cart should list\",\n"),
            "{e}"
        );
        assert!(e.ends_with(" lines left out"), "{e}");
        let e = one_cut_entry(&jest);
        assert!(
            e.starts_with("● cart › lists the items\n\n    expect(received).toEqual(expected) // deep equality\n\n    - Expected  - 60\n    + Received  + 60\n\n      Array [\n    -   \"item-000: the name the cart should list\",\n"),
            "{e}"
        );
        assert!(e.ends_with(" lines left out"), "{e}");
    }

    #[test]
    fn pytest_plugin_summaries_after_failures_are_in_no_entry() {
        let run = |plugin: &str| {
            format!(
                "{}\n____ test_a ____\n\n>       assert 1 == 2\nE       assert 1 == 2\n\ntests/test_x.py:2: AssertionError\n{plugin}{}\nFAILED tests/test_x.py::test_a - assert 1 == 2\n{}\n",
                sep("FAILURES"),
                sep("short test summary info"),
                sep("1 failed, 1 passed in 0.05s")
            )
        };
        let entry = "____ test_a ____\n\n>       assert 1 == 2\nE       assert 1 == 2\n\ntests/test_x.py:2: AssertionError";
        // pytest-cov.
        let coverage = format!(
            "{}\n_______________ coverage: platform linux, python 3.12.3-final-0 ________________\n\nName              Stmts   Miss  Cover\n-------------------------------------\nshop/cart.py         20      2    90%\n-------------------------------------\nTOTAL                20      2    90%\n\n",
            sep("tests coverage")
        );
        assert_eq!(entries(&run(&coverage)).0, [entry]);
        // Hypothesis's `--hypothesis-show-statistics`.
        let hypothesis = format!(
            "{}\ntests/test_x.py::test_a:\n\n  - during generate phase (0.05 seconds):\n    - Typical runtimes: < 1ms, of which < 1ms in data generation\n    - 100 passing examples, 0 failing examples, 0 invalid examples\n\n  - Stopped because settings.max_examples=100\n\n",
            sep("Hypothesis Statistics")
        );
        assert_eq!(entries(&run(&hypothesis)).0, [entry]);
    }

    #[test]
    fn test_output_shaped_like_pytests_closing_line_does_not_end_failures() {
        for printed in [
            "=== total in EUR ===\n12.50",
            "2026-11-23 08:12:03 sync: 1 rows failed in 0.4s",
        ] {
            let body = format!(
                "____ test_invoice ____\n\n>       assert invoice() == 12.5\nE       assert 12.4 == 12.5\n\ntests/test_io.py:4: AssertionError\n----- Captured stdout call -----\n{printed}\n____ test_totals ____\n\n>       assert total() == 42\nE       assert 41 == 42\n\ntests/test_io.py:8: AssertionError\n"
            );
            let (got, _) = entries(&pytest_run(&body));
            assert_eq!(got.len(), 2, "{got:#?}");
            assert!(got[0].ends_with(&format!("-----\n{printed}")), "{}", got[0]);
            assert!(got[1].starts_with("____ test_totals ____\n"), "{}", got[1]);
        }
    }

    #[test]
    fn jest_summary_reporter_alone_gives_its_blocks() {
        let text = "Summary of all failing tests\nFAIL src/cart.test.js\n  ● cart › totals the prices\n\n    expect(received).toBe(expected)\n\n    Expected: 42\n    Received: 41\n\nFAIL src/coupon.test.js\n  ● coupon › applies\n\n    TypeError: coupon.apply is not a function\n\n\nTest Suites: 2 failed, 19 passed, 21 total\nTests:       2 failed, 40 passed, 42 total\n";
        assert_eq!(
            entries(text).0,
            [
                "● cart › totals the prices\n\n    expect(received).toBe(expected)\n\n    Expected: 42\n    Received: 41",
                "● coupon › applies\n\n    TypeError: coupon.apply is not a function",
            ]
        );
    }

    #[test]
    fn a_saved_log_with_a_byte_order_mark_is_read_as_text() {
        let text = "Failed CartTests.Total_é [1 ms]\r\n";
        let utf16 = |mark: [u8; 2], unit: fn(u16) -> [u8; 2]| {
            let units = text.encode_utf16().flat_map(unit);
            mark.into_iter().chain(units).collect::<Vec<u8>>()
        };
        for bytes in [
            utf16([0xFF, 0xFE], u16::to_le_bytes),
            utf16([0xFE, 0xFF], u16::to_be_bytes),
            [b"\xEF\xBB\xBF", text.as_bytes()].concat(),
            text.as_bytes().to_vec(),
        ] {
            assert_eq!(clean(&utf8(bytes)), text);
        }
    }

    #[test]
    fn clean_strips_escapes_and_replaces_bad_bytes() {
        assert_eq!(clean(b"\x1b[31mred\x1b[0m \x1b[2K\x1b[1Gx"), "red x");
        assert_eq!(clean(b"\x1b]0;title\x07a\x1b]8;;u\x1b\\b"), "ab");
        assert_eq!(clean(b"a\xffb"), "a\u{fffd}b");
    }
}
