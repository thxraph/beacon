//! Beacon's section in the user's `<claude dir>/CLAUDE.md`: the text telling every session and
//! subagent to find and open code with Beacon's tools. `beacon init` writes it between markers
//! only on the user's `y` or `--claude-md`, `beacon init --uninstall` removes what is between the
//! markers, `beacon doctor` reports it. Nothing else writes the file. See decision 0042.

use crate::settings;
use anyhow::{Result, anyhow, bail};
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The section's text, installed between the markers.
pub const SECTION: &str = include_str!("../assets/claude-md-section.md");
/// Every text of the section Beacon has shipped or started from, this build's first: a copy
/// without markers is Beacon's when its lines are all lines of one of them (sixth audit X1).
/// Add the old text to `assets/claude-md-section-history/` whenever `SECTION` changes.
pub const WORDINGS: &[&str] = &[
    SECTION,
    // The user's hand-written section the asset was made from (decision 0042).
    include_str!("../assets/claude-md-section-history/2026-11-17-hand-written.md"),
    // Shipped from 2026-11-18 to 0.2.8, before the `occurrences` tool (decision 0079).
    include_str!("../assets/claude-md-section-history/2026-11-18-first-shipped.md"),
];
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
        Some(loaded) => state(&loaded.text),
        None => Ok(State::Absent),
    }
}

/// The section's state in `text`.
pub fn state(text: &str) -> Result<State> {
    let lines = lines(text);
    Ok(match find(text, &lines)? {
        Found::Marked(s, e) if inner(text, &lines, s, e) == SECTION => State::Current,
        Found::Marked(..) => State::Older,
        Found::Hand(..) | Found::Mixed(..) => State::HandWritten,
        Found::Absent => State::Absent,
    })
}

/// `beacon init`'s step: adds the section, updates it between its markers, or replaces a
/// hand-written copy, after showing what it would do and asking (`Mode::Ask`, default No; only
/// at a terminal) or without asking (`Mode::Write`). Prints what it did. A file Beacon cannot
/// edit (not UTF-8 or UTF-16 text, a start marker without an end) is a note, not an error.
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

/// The file's text and where the section is in it; `Err` is a note saying why the file is left
/// alone.
fn open(file: &Path) -> Result<(Option<Loaded>, Vec<Line>, Found)> {
    let loaded = load(file)?;
    let text = loaded.as_ref().map_or("", |l| l.text.as_str());
    let lines = lines(text);
    let found = find(text, &lines)?;
    Ok((loaded, lines, found))
}

fn left_alone(file: &Path, why: anyhow::Error, out: &mut dyn Write) -> Result<()> {
    writeln!(
        out,
        "note: CLAUDE.md: {} is left alone, nothing written: {why:#}",
        file.display()
    )?;
    Ok(())
}

/// What the add question says a user gains.
const GAIN: &str = "What you gain: the section tells sessions and their subagents to find and open \
                    code\nwith Beacon's locate and read instead of grep, shell reads and \
                    whole-file reads.\nBeacon's own instructions, sent with its tools, are \
                    easily overlooked; your CLAUDE.md\ncarries more weight, so sessions use \
                    Beacon more and read the parts of files they need\ninstead of whole files.";

fn install_step(
    file: &Path,
    mode: Mode,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let (original, lines, found) = match open(file) {
        Ok(x) => x,
        Err(e) => return left_alone(file, e, out),
    };
    let text = original.as_ref().map_or("", |l| l.text.as_str());
    let nl = newline(text);
    let d = file.display();
    let n = block("\n").lines().count();
    if let Found::Marked(s, e) = found
        && inner(text, &lines, s, e) == SECTION
    {
        writeln!(
            out,
            "CLAUDE.md: Beacon's section in {d} is current; unchanged"
        )?;
        return Ok(());
    }
    // An append at the end of a file that ends inside a fence or a comment would be hidden
    // there, and found by neither a later `init` nor uninstall (X8).
    if matches!(found, Found::Absent | Found::Mixed(..))
        && let (_, Some(what)) = hidden(text, &lines)
    {
        let why = anyhow!(
            "it ends inside {what} that is never closed, so a section added at its end would be \
             part of it; close it and run the command again"
        );
        return left_alone(file, why, out);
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
    let content = |i: usize| &text[lines[i].start..lines[i].end];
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
                 (likely a copy written by hand), hold only lines of Beacon's\nsection text \
                 (this build's or an earlier one). These lines are removed:",
                a + 1,
                b + 1,
                heading(),
            )?;
            for i in a..=b {
                writeln!(out, "{}", format!("  - {}", content(i)).trim_end())?;
            }
            writeln!(
                out,
                "and Beacon's section of {n} lines between {START} and {END}\ntakes their \
                 place, so that `beacon init` can update it later and\n`beacon init \
                 --uninstall` can remove it. Nothing else in the file is touched.\n\n\
                 What you gain: the section matches what this build's tools do, and stays in \
                 step with\nBeacon from now on; a copy without markers is found by neither \
                 updates nor uninstall.\n\n\
                 The section:\n{}\n",
                block("\n")
            )?;
            (
                splice(text, lines[a].start, lines[b].end, &block(nl)),
                format!(
                    "May Beacon replace lines {}-{} of {d}, listed above, with this section?",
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
        Found::Mixed(a, b, j) => {
            writeln!(
                out,
                "What changes: lines {}-{} are a section headed \"{}\"\nwithout Beacon's \
                 markers, but they also hold text that is in none of Beacon's texts of\nthe \
                 section: line {} reads:\n  {}\n\
                 Beacon does not replace them and removes nothing you wrote. Instead, one \
                 section of {n} lines\nis added at the end of the file, between\n{START} and \
                 {END}{}.\nNothing else in the file is touched: lines {}-{} stay as they are; \
                 delete the old copy\nby hand if you no longer want it. `beacon init` updates \
                 the added section when Beacon's\ntext changes; `beacon init --uninstall` \
                 removes exactly that section.\n\n{GAIN}\n\n\
                 The section:\n{}\n",
                a + 1,
                b + 1,
                heading(),
                j + 1,
                content(j),
                append_how(text),
                a + 1,
                b + 1,
                block("\n")
            )?;
            (
                appended(text, nl),
                format!(
                    "May Beacon add this section at the end of {d}, leaving lines {}-{} as they \
                     are?",
                    a + 1,
                    b + 1
                ),
                format!(
                    "appended Beacon's section to {d}; lines {}-{} are as they were",
                    a + 1,
                    b + 1
                ),
            )
        }
        Found::Absent => {
            let (what, rest) = match original {
                Some(_) => (
                    format!(
                        "one section of {n} lines is added at the end of the file, between\n\
                         {START} and {END}{}.",
                        append_how(text)
                    ),
                    "Nothing else in the file is touched.",
                ),
                None => (
                    format!(
                        "the file is created with one section of {n} lines, between\n{START} \
                         and {END}."
                    ),
                    "There is no other content.",
                ),
            };
            writeln!(
                out,
                "What changes: {what} {rest}\n\
                 `beacon init` updates that section when Beacon's text changes; `beacon init \
                 --uninstall`\nremoves exactly that section.\n\n{GAIN}\n\n\
                 The section:\n{}\n",
                block("\n")
            )?;
            let done = match original {
                Some(_) => format!("appended Beacon's section to {d}"),
                None => format!("created {d} with Beacon's section"),
            };
            (
                appended(text, nl),
                format!("May Beacon add this section to {d}?"),
                done,
            )
        }
    };
    if mode == Mode::Ask && !ask(out, input, interactive, &question, false)? {
        writeln!(
            out,
            "nothing written to {d}. To do it without the question, run: beacon init --claude-md"
        )?;
        return Ok(());
    }
    write(file, original.as_ref(), &new)?;
    writeln!(out, "{done}")?;
    Ok(())
}

/// `text` with the block appended: after one blank line, and after a line ending for a last
/// line without one; an empty text becomes the block alone.
fn appended(text: &str, nl: &str) -> String {
    let mut new = text.to_string();
    if !new.is_empty() {
        if !new.ends_with('\n') {
            new.push_str(nl);
        }
        new.push_str(nl);
    }
    new.push_str(&block(nl));
    new.push_str(nl);
    new
}

/// What else `appended` adds to `text`, for `What changes:`.
fn append_how(text: &str) -> &'static str {
    if text.is_empty() {
        ""
    } else if text.ends_with('\n') {
        ", after one blank line"
    } else {
        ", after one blank line;\nthe file's last line has no line ending, so one is added to it"
    }
}

fn uninstall_step(
    file: &Path,
    yes: bool,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let d = file.display();
    let (loaded, lines, found) = match open(file) {
        Ok(x) => x,
        Err(e) => return left_alone(file, e, out),
    };
    let Some(loaded) = loaded else {
        writeln!(
            out,
            "CLAUDE.md: no Beacon section in {d}; nothing to remove"
        )?;
        return Ok(());
    };
    let text = &loaded.text;
    let (s, e) = match found {
        Found::Marked(s, e) => (s, e),
        Found::Hand(..) | Found::Mixed(..) => {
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
    // The blank line `init` put before a section it appended at the end goes with it.
    let to = lines[e].next;
    let first = if to == text.len() && s >= 2 && lines[s - 1].start == lines[s - 1].end {
        s - 1
    } else {
        s
    };
    writeln!(
        out,
        "CLAUDE.md: Beacon's section is lines {}-{} of {d}, from {START} to {END}.\nRemoving it \
         deletes lines {}-{}, listed here, and nothing else in the file:",
        s + 1,
        e + 1,
        first + 1,
        e + 1
    )?;
    for l in &lines[first..=e] {
        writeln!(
            out,
            "{}",
            format!("  - {}", &text[l.start..l.end]).trim_end()
        )?;
    }
    let question = format!("Remove Beacon's section from {d}?");
    if !yes && !ask(out, input, interactive, &question, true)? {
        writeln!(
            out,
            "left Beacon's section in {d}. To remove it without the question, run: beacon init \
             --uninstall --yes"
        )?;
        return Ok(());
    }
    let new = splice(text, lines[first].start, to, "");
    write(file, Some(&loaded), &new)?;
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
    Ok(crate::init::is_yes(&answer) || (default_yes && answer.trim().is_empty()))
}

/// How a file's text is stored; a write keeps it.
#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    /// UTF-8 after a byte order mark.
    Utf8Bom,
    /// UTF-16 after its byte order mark, little-endian or big-endian.
    Utf16Le,
    Utf16Be,
}

/// A file as read: its bytes, how they are stored, and its text without a byte order mark.
struct Loaded {
    bytes: Vec<u8>,
    encoding: Encoding,
    text: String,
}

/// The file's text; `None` when it does not exist. `Err` says why Beacon leaves it alone.
fn load(file: &Path) -> Result<Option<Loaded>> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => bail!("cannot read it: {e}"),
    };
    let utf16 = |be: bool| {
        let (pairs, rest) = bytes[2..].as_chunks::<2>();
        let units: Vec<u16> = pairs
            .iter()
            .map(|&c| {
                if be {
                    u16::from_be_bytes(c)
                } else {
                    u16::from_le_bytes(c)
                }
            })
            .collect();
        rest.is_empty()
            .then(|| String::from_utf16(&units).ok())
            .flatten()
            .ok_or_else(|| anyhow!("it starts like UTF-16 text but is not valid UTF-16"))
    };
    let utf8 = |b: &[u8]| {
        String::from_utf8(b.to_vec()).map_err(|_| {
            anyhow!(
                "it is not UTF-8 text, nor UTF-16 with a byte order mark; save it as UTF-8 to \
                 let Beacon edit it"
            )
        })
    };
    let (encoding, text) = match bytes.as_slice() {
        [0xEF, 0xBB, 0xBF, rest @ ..] => (Encoding::Utf8Bom, utf8(rest)?),
        [0xFF, 0xFE, ..] => (Encoding::Utf16Le, utf16(false)?),
        [0xFE, 0xFF, ..] => (Encoding::Utf16Be, utf16(true)?),
        _ => (Encoding::Utf8, utf8(&bytes)?),
    };
    // UTF-16 without a byte order mark reads as UTF-8 with a NUL beside every ASCII letter.
    if text.contains('\0') {
        bail!(
            "it holds NUL characters (UTF-16 without a byte order mark, or not text); save it as \
             UTF-8 to let Beacon edit it"
        );
    }
    Ok(Some(Loaded {
        bytes,
        encoding,
        text,
    }))
}

/// `text` stored as `encoding`, with its byte order mark.
fn encode(encoding: Encoding, text: &str) -> Vec<u8> {
    let units = |be: bool| -> Vec<u8> {
        let bom: u16 = 0xFEFF;
        std::iter::once(bom)
            .chain(text.encode_utf16())
            .flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() })
            .collect()
    };
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        Encoding::Utf16Le => units(false),
        Encoding::Utf16Be => units(true),
    }
}

/// Writes `text` over `file`, stored as the file was, as settings files are written (through a
/// symlink, a temp file and a rename). Refuses when the file no longer holds `original`, as read
/// before the question; when it is read-only; or when it has other hard links, which a write
/// through a new file would cut off.
fn write(file: &Path, original: Option<&Loaded>, text: &str) -> Result<()> {
    let target = settings::unchanged_target(file, original.map(|l| l.bytes.as_slice()))?;
    if let Ok(meta) = std::fs::metadata(&target) {
        if meta.permissions().readonly() {
            bail!("it is read-only; nothing written (make it writable and run the command again)");
        }
        let links = crate::desktop::hard_links(&meta);
        if links > 1 {
            bail!(
                "it has {links} hard links, and writing it through a new file would cut it off \
                 from the others; nothing written"
            );
        }
    }
    let encoding = original.map_or(Encoding::Utf8, |l| l.encoding);
    settings::replace(&target, &encode(encoding, text))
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
    /// A copy without markers: the section's heading and the lines after it that are lines of
    /// one of its texts (`WORDINGS`; up to its last non-blank one), with nothing else before the
    /// next `#` heading.
    Hand(usize, usize),
    /// The section's heading without markers, with other text before the next `#` heading:
    /// the heading, the last non-blank line before that heading, and the first line that is
    /// not the section's.
    Mixed(usize, usize, usize),
    Absent,
}

/// The section's first line, `# ...`.
fn heading() -> &'static str {
    SECTION.lines().next().unwrap_or_default()
}

/// A line with its whitespace runs made one space and its ends trimmed.
fn normal(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A line without its indentation of up to three spaces; `None` when it is indented more (a
/// tab counts as more).
fn unindented(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    (line.len() - rest.len() <= 3 && !rest.starts_with('\t')).then_some(rest)
}

/// A `#` heading (level 1) outside code.
fn is_h1(line: &str) -> bool {
    unindented(line)
        .and_then(|r| r.strip_prefix('#'))
        .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']))
}

/// For each line, whether Markdown hides it from the file's structure: a line of fenced code
/// (the fences included) or a line after the first of a multi-line HTML comment; and what the
/// text ends inside of, when a fence or a comment is still open at its end.
fn hidden(text: &str, lines: &[Line]) -> (Vec<bool>, Option<&'static str>) {
    let mut out = Vec::with_capacity(lines.len());
    // The open fence's character and length.
    let mut fence: Option<(char, usize)> = None;
    let mut comment = false;
    for l in lines {
        let c = &text[l.start..l.end];
        let r = unindented(c);
        let run = |r: &str, ch: char| r.len() - r.trim_start_matches(ch).len();
        if comment {
            out.push(true);
            comment = !c.contains("-->");
        } else if let Some((ch, n)) = fence {
            out.push(true);
            if let Some(r) = r
                && run(r, ch) >= n
                && r.trim_start_matches(ch).trim().is_empty()
            {
                fence = None;
            }
        } else if let Some(r) = r
            && let Some(ch) = r.chars().next().filter(|&ch| ch == '`' || ch == '~')
            && run(r, ch) >= 3
            && !(ch == '`' && r[run(r, ch)..].contains('`'))
        {
            out.push(true);
            fence = Some((ch, run(r, ch)));
        } else {
            out.push(false);
            comment = r.is_some_and(|r| r.starts_with("<!--") && !r[4..].contains("-->"));
        }
    }
    let open = if fence.is_some() {
        Some("a fenced code block")
    } else if comment {
        Some("an HTML comment")
    } else {
        None
    };
    (out, open)
}

fn find(text: &str, lines: &[Line]) -> Result<Found> {
    let content = |i: usize| &text[lines[i].start..lines[i].end];
    // Markers and headings inside fenced code or a comment (an example, say) are not the file's.
    let (hidden, _) = hidden(text, lines);
    let marker = |i: usize, m: &str| !hidden[i] && content(i).trim() == m;
    if let Some(s) = (0..lines.len()).find(|&i| marker(i, START)) {
        let Some(e) = (s + 1..lines.len()).find(|&i| marker(i, END)) else {
            bail!("it has {START} without {END} after it; fix it by hand");
        };
        return Ok(Found::Marked(s, e));
    }
    let Some(a) = (0..lines.len()).find(|&i| {
        !hidden[i] && unindented(content(i)).is_some() && normal(content(i)) == heading()
    }) else {
        return Ok(Found::Absent);
    };
    // The copy: the heading and the lines after it that are lines of one text of the section
    // (blank ones too), up to the first that is not; it may hold nothing else before the next
    // `#` heading. Each text is tried alone, never lines of two mixed; the one reaching
    // furthest is the copy's (X1).
    let end = (a + 1..lines.len())
        .find(|&i| !hidden[i] && is_h1(content(i)))
        .unwrap_or(lines.len());
    let copy = WORDINGS
        .iter()
        .map(|w| {
            let own: HashSet<String> = w.lines().map(normal).collect();
            (a + 1..end)
                .find(|&i| !own.contains(&normal(content(i))))
                .unwrap_or(end)
        })
        .max()
        .unwrap_or(a + 1);
    let last = |to: usize| {
        (a..to)
            .rev()
            .find(|&i| !content(i).trim().is_empty())
            .unwrap_or(a)
    };
    Ok(match (copy..end).find(|&i| !content(i).trim().is_empty()) {
        None => Found::Hand(a, last(copy)),
        Some(j) => Found::Mixed(a, last(end), j),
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
