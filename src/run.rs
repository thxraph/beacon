//! `beacon run`: runs a test or build command, keeps its full output in a log
//! and prints a view of it cut to a token budget.
use crate::budget::tokens;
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

/// Runs `command` in the current folder, logs its output under `<home>/logs/`
/// and prints the header and the trimmed view. Returns the exit code to use:
/// the command's own, or 127 (after a message on stderr) if it cannot start.
pub fn run(home: &Path, command: &[String], budget: usize) -> anyhow::Result<i32> {
    let logs = home.join("logs");
    std::fs::create_dir_all(&logs)?;
    prune(&logs);
    let log = logs.join(format!("run-{}-{}.log", stamp(), std::process::id()));
    // Created before the command starts and appended to line by line, so a run
    // killed by the caller's timeout leaves the output so far.
    let file = std::fs::File::create(&log)?;

    let start = Instant::now();
    let child = Command::new(program(&command[0]))
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            drop(file);
            let _ = std::fs::remove_file(&log);
            eprintln!("beacon run: cannot start {}: {e}", command[0]);
            return Ok(127);
        }
    };
    let output = Arc::new(Mutex::new((Vec::new(), file)));
    let readers = [
        copy_lines(child.stdout.take().unwrap(), output.clone()),
        copy_lines(child.stderr.take().unwrap(), output.clone()),
    ];
    let status = child.wait()?;
    let exited = Instant::now();
    while readers.iter().any(|r| !r.is_finished()) && exited.elapsed() < READER_GRACE {
        thread::sleep(Duration::from_millis(20));
    }
    let seconds = start.elapsed().as_secs_f64();
    let output = std::mem::take(&mut output.lock().unwrap().0);

    let code = exit_code(status);
    let text = clean(&output);
    let header = format!(
        "exit {code} after {seconds:.1} s; {} lines; full log: {}",
        text.lines().count(),
        log.display()
    );
    let mut out = std::io::stdout().lock();
    out.write_all(view(&header, &text, status.success(), budget).as_bytes())?;
    out.flush()?;
    Ok(code)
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

fn stamp() -> String {
    let t = time::OffsetDateTime::now_utc();
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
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
    fn clean_strips_escapes_and_replaces_bad_bytes() {
        assert_eq!(clean(b"\x1b[31mred\x1b[0m \x1b[2K\x1b[1Gx"), "red x");
        assert_eq!(clean(b"\x1b]0;title\x07a\x1b]8;;u\x1b\\b"), "ab");
        assert_eq!(clean(b"a\xffb"), "a\u{fffd}b");
    }
}
