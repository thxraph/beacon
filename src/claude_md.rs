//! Beacon's section in the user's `<claude dir>/CLAUDE.md`: the text telling every session and
//! subagent to find and open code with Beacon's tools. `beacon init` writes it between markers
//! only on the user's `y` or `--claude-md`, `beacon init --uninstall` removes what is between the
//! markers, `beacon doctor` reports it. Nothing else writes the file. See decision 0042.

use crate::settings;
use anyhow::{Result, anyhow, bail};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The section's text, installed between the markers.
pub const SECTION: &str = include_str!("../assets/claude-md-section.md");
pub const START: &str = "<!-- beacon:start -->";
pub const END: &str = "<!-- beacon:end -->";

/// What `init` does about the section: ask, or write without asking (`--claude-md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Ask,
    Write,
}

/// The section in a file's text, as `doctor` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Between the markers, with this build's text.
    Current,
    /// Between the markers, with another text.
    Older,
    /// No markers, but a section with the same heading.
    HandWritten,
    Absent,
}

/// `<claude dir>/CLAUDE.md`.
pub fn file(dir: &Path) -> PathBuf {
    dir.join("CLAUDE.md")
}

/// The file's state; a missing file is `Absent`.
pub fn check(file: &Path) -> Result<State> {
    match load(file)? {
        Some(text) => state(&text),
        None => Ok(State::Absent),
    }
}

/// The section's state in `text`.
pub fn state(text: &str) -> Result<State> {
    let lines = lines(text);
    Ok(match find(text, &lines)? {
        Found::Marked(s, e) if inner(text, &lines, s, e) == SECTION => State::Current,
        Found::Marked(..) => State::Older,
        Found::Hand(..) => State::HandWritten,
        Found::Absent => State::Absent,
    })
}

/// `beacon init`'s step: adds the section, updates it between its markers, or replaces a
/// hand-written copy, after showing what it would do and asking (`Mode::Ask`, default No; only
/// at a terminal) or without asking (`Mode::Write`). Prints what it did.
pub fn install(
    file: &Path,
    mode: Mode,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let done = install_step(file, mode, input, interactive, out);
    problem(file, done, out)
}

/// `beacon init --uninstall`'s step: removes the lines from the start marker to the end
/// marker, after asking (default Yes; only at a terminal) unless `yes`. Prints what it did.
pub fn uninstall(
    file: &Path,
    yes: bool,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let done = uninstall_step(file, yes, input, interactive, out);
    problem(file, done, out)
}

fn problem(file: &Path, done: Result<()>, out: &mut dyn Write) -> Result<()> {
    if let Err(e) = done {
        writeln!(out, "PROBLEM  {}: {e:#}", file.display())?;
        bail!("{} could not be changed; see PROBLEM above", file.display());
    }
    Ok(())
}

fn install_step(
    file: &Path,
    mode: Mode,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let original = load(file)?;
    let text = original.as_deref().unwrap_or_default();
    let lines = lines(text);
    let nl = newline(text);
    let d = file.display();
    let n = block("\n").lines().count();
    let found = find(text, &lines)?;
    if let Found::Marked(s, e) = found
        && inner(text, &lines, s, e) == SECTION
    {
        writeln!(
            out,
            "CLAUDE.md: Beacon's section in {d} is current; unchanged"
        )?;
        return Ok(());
    }
    let (asks, flag) = match mode {
        Mode::Ask => ("asks to edit", ""),
        Mode::Write => ("edits", " (--claude-md)"),
    };
    writeln!(
        out,
        "Beacon {asks} your user-level Claude Code instructions{flag}: {d}\n\
         Claude Code reads this file at the start of every session, in every project.\n"
    )?;
    let (new, question, done) = match found {
        Found::Marked(s, e) => {
            writeln!(
                out,
                "What changes: lines {}-{} hold Beacon's section from another build. The lines \
                 between\n{START} and {END} are replaced by this build's text;\nthese lines \
                 differ (- old, + new):",
                s + 1,
                e + 1
            )?;
            for line in diff(&inner(text, &lines, s, e), SECTION) {
                writeln!(out, "  {line}")?;
            }
            writeln!(
                out,
                "Nothing else in the file is touched.\n\n\
                 What you gain: the section matches what this build's tools do.\n"
            )?;
            (
                splice(text, lines[s].start, lines[e].end, &block(nl)),
                format!("May Beacon update its section in {d}?"),
                format!("updated Beacon's section in {d}"),
            )
        }
        Found::Hand(a, b) => {
            writeln!(
                out,
                "What changes: lines {}-{}, the section headed \"{}\"\nwithout Beacon's markers \
                 (likely a copy written by hand), are replaced by Beacon's\nsection of {n} lines \
                 between {START} and {END}, so that\n`beacon init` can update it later and \
                 `beacon init --uninstall` can remove it.\nNothing else in the file is \
                 touched.\n\n\
                 What you gain: the section matches what this build's tools do, and stays in \
                 step with\nBeacon from now on; a copy without markers is found by neither \
                 updates nor uninstall.\n\n\
                 The section:\n{}\n",
                a + 1,
                b + 1,
                heading(),
                block("\n")
            )?;
            (
                splice(text, lines[a].start, lines[b].end, &block(nl)),
                format!(
                    "May Beacon replace lines {}-{} of {d} with this section?",
                    a + 1,
                    b + 1
                ),
                format!(
                    "replaced the hand-written section (lines {}-{}) of {d} with Beacon's \
                     marked section",
                    a + 1,
                    b + 1
                ),
            )
        }
        Found::Absent => {
            let (what, rest) = match original {
                Some(_) => (
                    format!("one section of {n} lines is added at the end of the file"),
                    "Nothing else in the file is touched.",
                ),
                None => (
                    format!("the file is created with one section of {n} lines"),
                    "There is no other content.",
                ),
            };
            writeln!(
                out,
                "What changes: {what}, between\n{START} and {END}. {rest}\n\
                 `beacon init` updates that section when Beacon's text changes; `beacon init \
                 --uninstall`\nremoves exactly that section.\n\n\
                 What you gain: the section tells sessions and their subagents to find and open \
                 code\nwith Beacon's locate and read instead of grep, shell reads and whole-file \
                 reads.\nBeacon's own instructions, sent with its tools, are easily overlooked; \
                 your CLAUDE.md\ncarries more weight, so sessions use Beacon more and read the \
                 parts of files they need\ninstead of whole files.\n\n\
                 The section:\n{}\n",
                block("\n")
            )?;
            let mut new = text.to_string();
            if !new.is_empty() {
                if !new.ends_with('\n') {
                    new.push_str(nl);
                }
                new.push_str(nl);
            }
            new.push_str(&block(nl));
            new.push_str(nl);
            let done = match original {
                Some(_) => format!("appended Beacon's section to {d}"),
                None => format!("created {d} with Beacon's section"),
            };
            (new, format!("May Beacon add this section to {d}?"), done)
        }
    };
    if mode == Mode::Ask && !ask(out, input, interactive, &question, false)? {
        writeln!(
            out,
            "nothing written to {d}. To do it without the question, run: beacon init --claude-md"
        )?;
        return Ok(());
    }
    write(file, original.as_deref(), &new)?;
    writeln!(out, "{done}")?;
    Ok(())
}

fn uninstall_step(
    file: &Path,
    yes: bool,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let d = file.display();
    let Some(text) = load(file)? else {
        writeln!(
            out,
            "CLAUDE.md: no Beacon section in {d}; nothing to remove"
        )?;
        return Ok(());
    };
    let lines = lines(&text);
    let (s, e) = match find(&text, &lines)? {
        Found::Marked(s, e) => (s, e),
        Found::Hand(..) => {
            writeln!(
                out,
                "CLAUDE.md: no Beacon section in {d}; the section headed \"{}\" there has no \
                 Beacon markers, so it is yours and is left alone",
                heading()
            )?;
            return Ok(());
        }
        Found::Absent => {
            writeln!(
                out,
                "CLAUDE.md: no Beacon section in {d}; nothing to remove"
            )?;
            return Ok(());
        }
    };
    writeln!(
        out,
        "CLAUDE.md: Beacon's section is lines {}-{} of {d}, from {START} to {END}; removing it \
         leaves the rest of the file as it is.",
        s + 1,
        e + 1
    )?;
    let question = format!("Remove Beacon's section from {d}?");
    if !yes && !ask(out, input, interactive, &question, true)? {
        writeln!(
            out,
            "left Beacon's section in {d}. To remove it without the question, run: beacon init \
             --uninstall --yes"
        )?;
        return Ok(());
    }
    let mut from = lines[s].start;
    let to = lines[e].next;
    // The blank line `init` put before a section it appended at the end goes with it.
    if to == text.len() && s >= 2 && lines[s - 1].start == lines[s - 1].end {
        from = lines[s - 1].start;
    }
    write(file, Some(&text), &splice(&text, from, to, ""))?;
    writeln!(
        out,
        "removed Beacon's section (lines {}-{}) from {d}",
        s + 1,
        e + 1
    )?;
    Ok(())
}

/// Prints `question` with its default and reads one answer; `false` without a terminal or an
/// answer. Only `y` or `yes` (any case) is a yes, and an empty answer when `default_yes`.
fn ask(
    out: &mut dyn Write,
    input: &mut dyn BufRead,
    interactive: bool,
    question: &str,
    default_yes: bool,
) -> Result<bool> {
    let choices = if default_yes { "[Y/n]" } else { "[y/N]" };
    write!(out, "{question} {choices} ")?;
    out.flush()?;
    let mut answer = String::new();
    if !interactive || input.read_line(&mut answer)? == 0 {
        writeln!(out)?;
        return Ok(false);
    }
    let answer = answer.trim().to_ascii_lowercase();
    Ok(matches!(answer.as_str(), "y" | "yes") || (default_yes && answer.is_empty()))
}

/// The file's text; `None` when it does not exist.
fn load(file: &Path) -> Result<Option<String>> {
    match std::fs::read(file) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| anyhow!("it is not UTF-8 text; left alone")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => bail!("cannot read it: {e}"),
    }
}

/// Writes `text` over `file` as settings files are written (through a symlink, a temp file and
/// a rename), refusing when the file no longer holds `original`, as read before the question.
fn write(file: &Path, original: Option<&str>, text: &str) -> Result<()> {
    let target = settings::unchanged_target(file, original.map(str::as_bytes))?;
    settings::replace(&target, text.as_bytes())
}

/// One line of a text: where it starts, where its content ends (before `\r\n` or `\n`), and
/// where the next line starts.
struct Line {
    start: usize,
    end: usize,
    next: usize,
}

fn lines(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let (end, next) = match text[start..].find('\n') {
            Some(i) => {
                let nl = start + i;
                let end = if text[..nl].ends_with('\r') {
                    nl - 1
                } else {
                    nl
                };
                (end, nl + 1)
            }
            None => (text.len(), text.len()),
        };
        out.push(Line { start, end, next });
        start = next;
    }
    out
}

/// Where the section is in a file's text, by line index.
enum Found {
    /// The start marker's line and the end marker's line.
    Marked(usize, usize),
    /// A section with the section's heading and no markers: its heading and its last non-blank
    /// line before the next heading of its level.
    Hand(usize, usize),
    Absent,
}

/// The section's first line, `# ...`.
fn heading() -> &'static str {
    SECTION.lines().next().unwrap_or_default()
}

fn find(text: &str, lines: &[Line]) -> Result<Found> {
    let content = |i: usize| &text[lines[i].start..lines[i].end];
    if let Some(s) = (0..lines.len()).find(|&i| content(i).trim() == START) {
        let Some(e) = (s + 1..lines.len()).find(|&i| content(i).trim() == END) else {
            bail!("it has {START} without {END} after it; left alone, fix it by hand");
        };
        return Ok(Found::Marked(s, e));
    }
    // Headings inside fenced code (a shell comment, say) are not headings.
    let mut fenced = false;
    let mut found: Option<(usize, usize)> = None;
    for i in 0..lines.len() {
        let c = content(i);
        let fence = c.trim_start().starts_with("```") || c.trim_start().starts_with("~~~");
        let is_heading = !fenced && !fence && c.starts_with("# ");
        if fence {
            fenced = !fenced;
        }
        match &mut found {
            None if is_heading && c.trim_end() == heading() => found = Some((i, i)),
            Some(_) if is_heading => break,
            Some((_, last)) if !c.trim().is_empty() => *last = i,
            _ => {}
        }
    }
    Ok(match found {
        Some((a, b)) => Found::Hand(a, b),
        None => Found::Absent,
    })
}

/// The lines between the markers `s` and `e`, each ended by `\n`.
fn inner(text: &str, lines: &[Line], s: usize, e: usize) -> String {
    lines[s + 1..e]
        .iter()
        .map(|l| format!("{}\n", &text[l.start..l.end]))
        .collect()
}

/// The text's line ending: that of its first line, `\n` when it has none.
fn newline(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if text[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// The section between its markers, with `nl` line endings and no final line ending.
fn block(nl: &str) -> String {
    let mut s = format!("{START}{nl}");
    for line in SECTION.lines() {
        s.push_str(line);
        s.push_str(nl);
    }
    s.push_str(END);
    s
}

fn splice(text: &str, from: usize, to: usize, with: &str) -> String {
    format!("{}{with}{}", &text[..from], &text[to..])
}

/// The lines that differ between `old` and `new` once their common first and last lines are
/// left out: `- ` for an old line, `+ ` for a new one.
fn diff(old: &str, new: &str) -> Vec<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let removed = a[head..a.len() - tail].iter().map(|l| format!("- {l}"));
    let added = b[head..b.len() - tail].iter().map(|l| format!("+ {l}"));
    removed.chain(added).collect()
}
