//! `occurrences`: every line of the caller's worktree holding a text or a regex, grouped by
//! file with the path once, indentation trimmed and each line cut to a window around its first
//! match (decision 0079). It reads every text file of the worktree's view, the ones the index
//! skips too (`.json`, `.txt`, files with no extension), from contents kept in the daemon's
//! memory by blob hash.

use crate::git::{Checkout, Hash, Reader, SharedReader};
use crate::profile::Repo;
use crate::store::{self, File, Store};
use anyhow::{Result, anyhow, bail};
use rayon::prelude::*;
use regex::bytes::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The budget when a call gives none, in tokens.
pub const DEFAULT_BUDGET: usize = 2_000;
/// Most lines of context around each matching line.
pub const MAX_CONTEXT: usize = 3;
/// Longest part of a line shown, in characters (decision 0074's cut).
pub const LINE_CHARS: usize = crate::locate::LINE_CHARS;
/// Characters kept before a match when the line is cut before it.
const LEAD: usize = 40;
/// Largest file read, in bytes; a larger one is skipped and counted.
pub const MAX_FILE: u64 = 4 << 20;
/// A file holding a NUL byte in its first 8 KB is binary, as for grep, and skipped.
const BINARY_PROBE: usize = 8 << 10;
/// Most bytes of contents kept in memory between calls, for every worktree together.
pub const CACHE_MAX: usize = 256 << 20;

/// One `occurrences` call, as the daemon gets it.
#[derive(Debug, Default, Deserialize)]
pub struct Query {
    pub text: String,
    /// `text` is a regex (Rust `regex` syntax) rather than a literal.
    #[serde(default)]
    pub regex: Option<bool>,
    /// A folder or file of the worktree, repo-relative or absolute.
    #[serde(default)]
    pub path: Option<String>,
    /// A glob over repo-relative paths; without a `/` it matches the file name.
    #[serde(default)]
    pub glob: Option<String>,
    /// `sensitive` (the default) or `insensitive`.
    #[serde(default)]
    pub case: Option<String>,
    /// `lines` (the default), `files` or `count`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub context: Option<Value>,
    /// Tokens, or `all`.
    #[serde(default)]
    pub budget: Option<Value>,
    /// The largest budget, after the default is worked out (MCP calls; decision 0045).
    #[serde(default)]
    pub cap: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Lines,
    Files,
    Count,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Lines => "lines",
            Mode::Files => "files",
            Mode::Count => "count",
        }
    }
}

/// A content as the search reads it.
#[derive(Clone)]
enum Content {
    Text(Arc<[u8]>),
    Binary,
    Large,
}

/// The contents read by earlier calls, by blob hash, at most [`CACHE_MAX`] bytes: a content
/// never changes under its hash, so nothing is ever stale; a file edited since gets another
/// hash in the view and is read again. The least recently used go first when it is full. Its
/// lock is held only to look contents up and to add them, never across a search.
#[derive(Default)]
pub struct Texts(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    /// Each content with the call it was last used by.
    map: HashMap<Hash, (Content, u64)>,
    bytes: usize,
    /// Calls so far.
    tick: u64,
}

impl Texts {
    /// The kept content of each of `files`, by position, and the call's number.
    fn get(&self, files: &[&File]) -> (Vec<Option<Content>>, u64) {
        let mut k = self.0.lock().unwrap_or_else(|e| e.into_inner());
        k.tick += 1;
        let tick = k.tick;
        let found = files
            .iter()
            .map(|f| {
                k.map.get_mut(&f.hash).map(|(c, used)| {
                    *used = tick;
                    c.clone()
                })
            })
            .collect();
        (found, tick)
    }

    /// Keeps `read`, then drops the least recently used contents while over [`CACHE_MAX`],
    /// down to three quarters of it.
    fn keep(&self, read: Vec<(Hash, Content)>, tick: u64) {
        let mut k = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for (hash, content) in read {
            let size = len(&content);
            if let Some((old, _)) = k.map.insert(hash, (content, tick)) {
                k.bytes -= len(&old);
            }
            k.bytes += size;
        }
        if k.bytes <= CACHE_MAX {
            return;
        }
        let mut by_age: Vec<(u64, Hash)> = k.map.iter().map(|(h, (_, t))| (*t, *h)).collect();
        by_age.sort_unstable();
        for (_, hash) in by_age {
            if k.bytes <= CACHE_MAX / 4 * 3 {
                break;
            }
            if let Some((c, _)) = k.map.remove(&hash) {
                k.bytes -= len(&c);
            }
        }
    }

    /// The bytes of contents kept now.
    pub fn bytes(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }
}

fn len(c: &Content) -> usize {
    match c {
        Content::Text(t) => t.len(),
        _ => 0,
    }
}

/// A content read: text, binary (a NUL in its first 8 KB) or larger than [`MAX_FILE`].
fn classify(bytes: Vec<u8>) -> Content {
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        Content::Binary
    } else {
        Content::Text(Arc::from(bytes))
    }
}

/// The content of a file of the view from the object database; `None` when it cannot be read.
fn read_blob(reader: &Reader, f: &File) -> Option<Content> {
    if reader.blob_size(&f.hash).ok()? > MAX_FILE {
        return Some(Content::Large);
    }
    Some(classify(reader.blob(&f.hash).ok()?))
}

/// One matching line: its number, its byte range in the content (without the line break) and
/// where its first match starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hit {
    line: usize,
    start: usize,
    end: usize,
    at: usize,
}

/// The lines of `text` holding a match of `re`, each once, in order. A match is a line's when
/// it starts and ends on it; one that runs past the line's end is tried again on that line
/// alone, so every match is within one line, as for grep.
fn hits(re: &Regex, text: &[u8]) -> Vec<Hit> {
    let mut out = Vec::new();
    let (mut pos, mut line, mut counted) = (0, 1, 0);
    while pos <= text.len() {
        let Some(m) = re.find_at(text, pos) else {
            break;
        };
        let start = text[..m.start()]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
            .max(pos);
        // No line after a last line break.
        if start == text.len() && (text.is_empty() || text.ends_with(b"\n")) {
            break;
        }
        let end = text[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |i| start + i);
        line += text[counted..start].iter().filter(|&&b| b == b'\n').count();
        counted = start;
        let at = if m.end() <= end {
            Some(m.start())
        } else {
            re.find(&text[start..end]).map(|m| start + m.start())
        };
        if let Some(at) = at {
            out.push(Hit {
                line,
                start,
                end,
                at,
            });
        }
        pos = end + 1;
    }
    out
}

/// A line for the answer: leading spaces and tabs trimmed, a last `\r` dropped, at most
/// [`LINE_CHARS`] characters of it around the byte offset `at` (from the start when the match
/// is within the first half), with `…` where it was cut. Bytes that are not UTF-8 show as
/// U+FFFD.
pub(crate) fn window(line: &[u8], at: usize) -> String {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let lead = line
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(line.len());
    let at = at.clamp(lead, line.len());
    let before = String::from_utf8_lossy(&line[lead..at]);
    let after = String::from_utf8_lossy(&line[at..]);
    let (nb, na) = (before.chars().count(), after.chars().count());
    let total = nb + na;
    if total <= LINE_CHARS {
        return format!("{before}{after}");
    }
    let from = if nb <= LINE_CHARS / 2 {
        0
    } else {
        (nb - LEAD).min(total - LINE_CHARS)
    };
    let to = from + LINE_CHARS;
    let shown: String = before
        .chars()
        .chain(after.chars())
        .skip(from)
        .take(LINE_CHARS)
        .collect();
    format!(
        "{}{shown}{}",
        if from > 0 { "…" } else { "" },
        if to < total { "…" } else { "" }
    )
}

/// The files of one answer with matching lines, in path order, and what was not listed.
pub struct Found {
    /// The text or regex searched for.
    text: String,
    regex: bool,
    mode: Mode,
    context: usize,
    /// The budget in tokens, `None` for `all` from the command line.
    budget: Option<usize>,
    /// Whether the budget is `all` held to the MCP cap.
    all_capped: bool,
    files: Vec<Matches>,
    /// Matching lines and files in files the profile excludes, not listed.
    excluded: (usize, usize),
    binary: usize,
    large: usize,
    /// The folder or file the call was held to, when it names one the view does not hold.
    missing: Option<String>,
}

struct Matches {
    path: String,
    text: Arc<[u8]>,
    hits: Vec<Hit>,
}

/// A count given as an integer or as digits.
fn number(v: &Value, what: &str) -> Result<Option<usize>> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_u64()
            .map(|n| Some(n as usize))
            .ok_or_else(|| anyhow!("{what} must be a whole number, not {n}")),
        Value::String(s)
            if s.trim().bytes().all(|b| b.is_ascii_digit()) && !s.trim().is_empty() =>
        {
            Ok(Some(s.trim().parse()?))
        }
        v => bail!("{what} must be a whole number, not {v}"),
    }
}

/// The regex a query searches with, or the error to answer with.
fn pattern(q: &Query) -> Result<Regex> {
    if q.text.is_empty() {
        bail!("occurrences needs a text");
    }
    let regex = q.regex == Some(true);
    if !regex && q.text.contains('\n') {
        bail!("the text holds a line break; occurrences matches within one line");
    }
    let insensitive = match q.case.as_deref().map(str::trim) {
        None | Some("") | Some("sensitive") => false,
        Some("insensitive") => true,
        Some(c) => bail!("case must be sensitive or insensitive, not {c:?}"),
    };
    let source = if regex {
        q.text.clone()
    } else {
        regex::escape(&q.text)
    };
    RegexBuilder::new(&source)
        .case_insensitive(insensitive)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("look-around") || msg.contains("backreference") {
                anyhow!(
                    "lookaround and backreferences are not supported; use the shell for this regex"
                )
            } else {
                anyhow!("bad regex: {msg}")
            }
        })
}

/// The repo-relative folder or file `raw` names, `None` for the whole worktree: absolute or
/// relative to the worktree's root, `\` read as `/`, a leading `./` and a trailing `/` dropped.
fn scope_path(root: &str, raw: &str) -> Result<Option<String>> {
    let raw = raw.trim();
    if let Some((abs, rest)) = crate::read::absolute_target(root, raw) {
        let abs = format!("{abs}{rest}");
        if crate::git::fold(abs.trim_end_matches('/')) == crate::git::fold(root) {
            return Ok(None);
        }
        let rel = crate::read::relative(root, &abs)?.unwrap_or(abs);
        return Ok(Some(rel.trim_end_matches('/').to_string()).filter(|r| !r.is_empty()));
    }
    let rel = raw.replace('\\', "/");
    let mut rel = rel.as_str();
    while let Some(rest) = rel.strip_prefix("./") {
        rel = rest;
    }
    let rel = rel.trim_end_matches('/');
    Ok((!rel.is_empty() && rel != ".").then(|| rel.to_string()))
}

/// Finds the occurrences `q` asks for in the worktree's view: every file with content, the
/// ones the index skips too, read from `texts` or the repo; binary files and files over
/// [`MAX_FILE`] are skipped and counted, and the files the profile excludes (`exclude.search`,
/// `never_index`) are searched but only counted.
pub fn find(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    texts: &Texts,
    q: &Query,
) -> Result<Found> {
    let re = pattern(q)?;
    let mode = match q.mode.as_deref().map(str::trim) {
        None | Some("") | Some("lines") => Mode::Lines,
        Some("files") => Mode::Files,
        Some("count") => Mode::Count,
        Some(m) => bail!("mode must be lines, files or count, not {m:?}"),
    };
    let context = number(q.context.as_ref().unwrap_or(&Value::Null), "context")?.unwrap_or(0);
    if context > MAX_CONTEXT {
        bail!("context must be 0 to {MAX_CONTEXT}, not {context}");
    }
    let (budget, all) = match q.budget.as_ref().unwrap_or(&Value::Null) {
        Value::String(s) if s.trim().eq_ignore_ascii_case("all") => (None, true),
        v => (
            Some(number(v, "budget (tokens, or all)")?.unwrap_or(DEFAULT_BUDGET)),
            false,
        ),
    };
    let budget = match (budget, q.cap) {
        (Some(b), cap) => Some(crate::budget::capped(b, cap)),
        (None, cap) => cap,
    };
    let glob = match q.glob.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => Some((crate::profile::glob(g)?.compile_matcher(), g.contains('/'))),
        None => None,
    };
    let under = match q.path.as_deref() {
        Some(p) => scope_path(&checkout.root, p)?,
        None => None,
    };
    let mut lap = crate::trace::Lap::start();
    let id = crate::locate::worktree(store, checkout)?;
    let view = store::files_shared(store, id)?;
    let inside: Vec<&File> = view
        .iter()
        .filter(|f| {
            under.as_deref().is_none_or(|u| {
                f.path == u
                    || (f.path.starts_with(u) && f.path.as_bytes().get(u.len()) == Some(&b'/'))
            })
        })
        .collect();
    let missing = under.filter(|_| inside.is_empty());
    let scope: Vec<&File> = inside
        .into_iter()
        .filter(|f| {
            glob.as_ref().is_none_or(|(m, full)| match full {
                true => m.is_match(&f.path),
                false => m.is_match(f.path.rsplit('/').next().unwrap_or(&f.path)),
            })
        })
        .collect();
    crate::trace::add("files", scope.len());
    lap.lap("scope");
    let contents = contents(checkout, texts, &scope)?;
    lap.lap("read");
    let found: Vec<Option<Vec<Hit>>> = contents
        .par_iter()
        .map(|c| match c {
            Some(Content::Text(t)) => Some(hits(&re, t)),
            _ => None,
        })
        .collect();
    lap.lap("search");
    let mut out = Found {
        text: q.text.clone(),
        regex: q.regex == Some(true),
        mode,
        context,
        budget,
        all_capped: all && q.cap.is_some(),
        files: Vec::new(),
        excluded: (0, 0),
        binary: 0,
        large: 0,
        missing,
    };
    for ((f, c), h) in scope.iter().zip(contents).zip(found) {
        match c {
            Some(Content::Binary) => out.binary += 1,
            Some(Content::Large) => out.large += 1,
            _ => {}
        }
        let (Some(Content::Text(text)), Some(hits)) = (c, h) else {
            continue;
        };
        if hits.is_empty() {
            continue;
        }
        if repo.hidden(&f.path) {
            out.excluded.0 += hits.len();
            out.excluded.1 += 1;
            continue;
        }
        out.files.push(Matches {
            path: f.path.clone(),
            text,
            hits,
        });
    }
    Ok(out)
}

/// The content of each of `scope`, by position, from `texts` or read (blobs in parallel, the
/// working-tree files of the overlay on this thread, through one git index); `None` for a file
/// that cannot be read now. An overlay file changed since the last refresh is searched as it
/// is on disk and not kept.
fn contents(checkout: &Checkout, texts: &Texts, scope: &[&File]) -> Result<Vec<Option<Content>>> {
    let (mut kept, tick) = texts.get(scope);
    let missing: Vec<usize> = (0..scope.len()).filter(|&i| kept[i].is_none()).collect();
    crate::trace::add("read_files", missing.len());
    if missing.is_empty() {
        return Ok(kept);
    }
    let shared = SharedReader::open(checkout)?;
    let blobs: Vec<(usize, Option<Content>)> = missing
        .par_iter()
        .filter(|&&i| !scope[i].overlay)
        .map_init(
            || shared.reader(),
            |reader, &i| (i, read_blob(reader, scope[i])),
        )
        .collect();
    let mut keep = Vec::new();
    for (i, c) in blobs {
        if let Some(c) = &c {
            keep.push((scope[i].hash, c.clone()));
        }
        kept[i] = c;
    }
    let overlay: Vec<usize> = missing.into_iter().filter(|&i| scope[i].overlay).collect();
    if !overlay.is_empty() {
        let reader = shared.reader();
        let mut files = reader.worktree_files()?;
        for i in overlay {
            let f = scope[i];
            let Ok(Some(clean)) = files.file_within(&f.path, MAX_FILE) else {
                continue;
            };
            let c = match clean.content {
                Some(bytes) => classify(bytes),
                None => Content::Large,
            };
            if clean.hash == f.hash {
                keep.push((f.hash, c.clone()));
            }
            kept[i] = Some(c);
        }
    }
    texts.keep(keep, tick);
    crate::trace::add("kept_bytes", texts.bytes());
    Ok(kept)
}

/// Line `n` (1-based) of `text`, whose lines start at `starts`, without its line break.
fn line_bytes<'t>(text: &'t [u8], starts: &[usize], n: usize) -> &'t [u8] {
    let start = starts[n - 1];
    let end = starts.get(n).map_or(text.len(), |&s| s - 1);
    let line = &text[start..end];
    line.strip_suffix(b"\n").unwrap_or(line)
}

/// One line of a file's part of the answer: a matching line, or one of context.
struct Line {
    n: usize,
    text: String,
    hit: bool,
}

impl Line {
    /// `N: text` for a matching line, `N- text` for context.
    fn show(&self) -> String {
        format!(
            "{}{} {}",
            self.n,
            if self.hit { ':' } else { '-' },
            self.text
        )
    }
}

impl Matches {
    /// The file's matching lines and, with `context`, that many lines around each, in order and
    /// each once.
    fn lines(&self, context: usize) -> Vec<Line> {
        let hit = |h: &Hit| Line {
            n: h.line,
            text: window(&self.text[h.start..h.end], h.at - h.start),
            hit: true,
        };
        if context == 0 {
            return self.hits.iter().map(hit).collect();
        }
        let mut starts = vec![0];
        starts.extend(
            self.text
                .iter()
                .enumerate()
                .filter(|&(i, &b)| b == b'\n' && i + 1 < self.text.len())
                .map(|(i, _)| i + 1),
        );
        let around = |n: usize| Line {
            n,
            text: window(line_bytes(&self.text, &starts, n), 0),
            hit: false,
        };
        let last = starts.len();
        let mut out = Vec::new();
        let mut next = 1;
        for (k, h) in self.hits.iter().enumerate() {
            let from = h.line.saturating_sub(context).max(next);
            out.extend((from..h.line).map(around));
            out.push(hit(h));
            next = h.line + 1;
            let until = (h.line + context).min(last);
            let stop = self
                .hits
                .get(k + 1)
                .map_or(until, |n| until.min(n.line - 1));
            out.extend((next..=stop).map(around));
            next = next.max(stop + 1);
        }
        out
    }
}

impl Found {
    fn total(&self) -> usize {
        self.files.iter().map(|f| f.hits.len()).sum()
    }

    /// The text as the answer names it: `"text"`, or `/regex/`.
    fn label(&self) -> String {
        match self.regex {
            true => format!("/{}/", self.text),
            false => format!("{:?}", self.text),
        }
    }

    /// The lines naming what was not listed: files the profile excludes, files skipped.
    fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.excluded.1 > 0 {
            out.push(format!(
                "+ {} in {} the profile excludes (not listed)",
                self.excluded.0,
                files(self.excluded.1)
            ));
        }
        let mut skipped = Vec::new();
        if self.binary > 0 {
            skipped.push(match self.binary {
                1 => "1 binary file".to_string(),
                n => format!("{n} binary files"),
            });
        }
        if self.large > 0 {
            skipped.push(format!("{} over {} MB", files(self.large), MAX_FILE >> 20));
        }
        if !skipped.is_empty() {
            out.push(format!("skipped {}", skipped.join(" and ")));
        }
        out
    }

    /// The answer as text, cut to the budget: per file `path (N)` (N matching lines) and, in
    /// `lines` mode, its lines; `count` mode starts with the totals. A tail line says how many
    /// were left out; the notes of [`Found::notes`] come last, past the budget.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let total = self.total();
        if self.files.is_empty() {
            out = format!("no occurrences of {}", self.label());
            if let Some(p) = &self.missing {
                out += &format!("; no file of this worktree under {p}");
            }
        } else {
            if self.mode == Mode::Count {
                let lines = if total == 1 { "line" } else { "lines" };
                out = format!("{total} {lines} in {}", files(self.files.len()));
            }
            let room = self.budget.map(|b| b.saturating_mul(4));
            let fits = |out: &str, add: usize| {
                out.is_empty() || room.is_none_or(|r| out.len() + 1 + add <= r)
            };
            let mut shown = 0;
            let mut left = 0;
            for f in &self.files {
                if left > 0 {
                    left += 1;
                    continue;
                }
                let head = format!("{} ({})", f.path, f.hits.len());
                let lines: Vec<(String, bool)> = match self.mode {
                    Mode::Lines => f
                        .lines(self.context)
                        .iter()
                        .map(|l| (l.show(), l.hit))
                        .collect(),
                    _ => Vec::new(),
                };
                // The path goes with its first line.
                let first = lines.first().map_or(0, |(l, _)| l.len() + 1);
                if !fits(&out, head.len() + first) {
                    left += 1;
                    continue;
                }
                push(&mut out, &head);
                if self.mode != Mode::Lines {
                    shown += f.hits.len();
                    continue;
                }
                for (line, hit) in &lines {
                    if !fits(&out, line.len()) {
                        left += 1;
                        break;
                    }
                    push(&mut out, line);
                    shown += usize::from(*hit);
                }
            }
            if shown < total {
                let why = match (self.all_capped, self.budget) {
                    (true, Some(b)) => format!(
                        " (budget all held to {b}, the most an answer over MCP gets; narrow with path or glob)"
                    ),
                    (_, Some(b)) => {
                        format!(" (budget {b}; narrow with path or glob, or raise the budget)")
                    }
                    (_, None) => String::new(),
                };
                out += &format!("\n… {} more in {}{why}", total - shown, files(left));
            }
        }
        for note in self.notes() {
            push(&mut out, &note);
        }
        out
    }

    /// The answer as JSON (decision 0050): every file and, in `lines` mode, every line, with no
    /// budget.
    pub fn json(&self) -> Value {
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|f| {
                let mut v = json!({"path": f.path, "count": f.hits.len()});
                if self.mode == Mode::Lines {
                    let lines: Vec<Value> = f
                        .lines(self.context)
                        .into_iter()
                        .map(|l| match l.hit {
                            true => json!({"line": l.n, "text": l.text}),
                            false => json!({"line": l.n, "text": l.text, "context": true}),
                        })
                        .collect();
                    v["lines"] = json!(lines);
                }
                v
            })
            .collect();
        json!({
            "text": self.text,
            "regex": self.regex,
            "mode": self.mode.name(),
            "total": {"lines": self.total(), "files": self.files.len()},
            "files": files,
            "excluded": {"lines": self.excluded.0, "files": self.excluded.1},
            "skipped": {"binary": self.binary, "large": self.large},
        })
    }
}

/// Adds `line` to `out` on a line of its own.
fn push(out: &mut String, line: &str) {
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(line);
}

/// `1 file`, `N files`.
fn files(n: usize) -> String {
    match n {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn re(text: &str) -> Regex {
        pattern(&Query {
            text: text.into(),
            regex: Some(true),
            ..Query::default()
        })
        .unwrap()
    }

    fn lines(re: &Regex, text: &str) -> Vec<usize> {
        hits(re, text.as_bytes()).iter().map(|h| h.line).collect()
    }

    #[test]
    fn each_matching_line_once_with_its_first_match() {
        let text = "a foo foo\nbar\n  foo\nfoo";
        let h = hits(&re("foo"), text.as_bytes());
        assert_eq!(h.iter().map(|h| h.line).collect::<Vec<_>>(), [1, 3, 4]);
        assert_eq!(h[0].at, 2);
        assert_eq!(&text[h[1].start..h[1].end], "  foo");
        assert_eq!(&text[h[2].start..h[2].end], "foo");
    }

    #[test]
    fn a_match_never_crosses_a_line_break() {
        // `\s+foo` would start at the line break before "  foo"; grep finds it on line 2.
        assert_eq!(lines(&re(r"\s+foo"), "x\n  foo\n"), [2]);
        assert_eq!(lines(&re(r"a\s+b"), "a\nb\n"), Vec::<usize>::new());
        assert_eq!(lines(&re("^"), "a\nb\n"), [1, 2]);
        assert_eq!(lines(&re("^"), ""), Vec::<usize>::new());
        assert_eq!(lines(&re("$"), "a\r\nb"), [1, 2]);
    }

    #[test]
    fn crlf_lines_and_anchors() {
        let text = "one end\r\ntwo end\r\n";
        let h = hits(&re("end$"), text.as_bytes());
        assert_eq!(h.len(), 2);
        assert_eq!(window(&text.as_bytes()[h[0].start..h[0].end], 0), "one end");
    }

    #[test]
    fn indentation_and_tabs_are_trimmed() {
        assert_eq!(window(b"\t\t  let x = 1;\r", 4), "let x = 1;");
        assert_eq!(window(b"a\tb", 2), "a\tb");
        assert_eq!(window(b"    ", 4), "");
    }

    #[test]
    fn a_long_line_is_cut_around_its_match() {
        let line = format!("{}MATCH{}", "x".repeat(300), "y".repeat(300));
        let w = window(line.as_bytes(), 300);
        assert!(w.starts_with('…') && w.ends_with('…'), "{w}");
        assert_eq!(w.chars().count(), LINE_CHARS + 2);
        assert!(w.contains("MATCH"));
        assert_eq!(w.chars().skip(1).position(|c| c == 'M'), Some(LEAD));
        // Near the start: from the start, cut at the end.
        let w = window(&line.as_bytes()[250..], 50);
        assert!(!w.starts_with('…') && w.ends_with('…'), "{w}");
        assert!(w.contains("MATCH"));
        // Near the end: the last 160 characters.
        let line = format!("{}MATCH", "x".repeat(500));
        let w = window(line.as_bytes(), 500);
        assert!(
            w.starts_with('…') && !w.ends_with('…') && w.ends_with("MATCH"),
            "{w}"
        );
        assert_eq!(w.chars().count(), LINE_CHARS + 1);
        // Short lines are whole.
        assert_eq!(window(b"short MATCH line", 6), "short MATCH line");
    }

    #[test]
    fn a_match_past_column_160_is_shown() {
        let line = format!("{}needle tail", "é".repeat(170));
        let at = line.find("needle").unwrap();
        let w = window(line.as_bytes(), at);
        assert!(w.contains("needle tail"), "{w}");
        assert!(w.starts_with('…'));
    }

    #[test]
    fn bytes_that_are_not_utf8_do_not_panic() {
        let text: &[u8] = b"ok\n\xff\xfe needle \xc3\n\xe9t\xe9 needle";
        let h = hits(&re("needle"), text);
        assert_eq!(h.iter().map(|h| h.line).collect::<Vec<_>>(), [2, 3]);
        let w = window(&text[h[0].start..h[0].end], h[0].at - h[0].start);
        assert!(w.contains("needle"), "{w}");
        // A cut inside a long line of invalid bytes.
        let mut long = vec![0xffu8; 400];
        long.extend_from_slice(b"needle");
        long.extend(vec![0xc3u8; 400]);
        let w = window(&long, 400);
        assert!(w.contains("needle"), "{w}");
        assert_eq!(w.chars().count(), LINE_CHARS + 2);
    }

    #[test]
    fn a_very_long_line_with_many_matches_is_one_hit() {
        let line = "needle ".repeat(100_000);
        let h = hits(&re("needle"), line.as_bytes());
        assert_eq!(h.len(), 1);
        let w = window(&line.as_bytes()[h[0].start..h[0].end], h[0].at);
        assert_eq!(w.chars().count(), LINE_CHARS + 1);
    }

    #[test]
    fn literals_regexes_and_their_errors() {
        let lit = |text: &str, case: Option<&str>| {
            pattern(&Query {
                text: text.into(),
                case: case.map(String::from),
                ..Query::default()
            })
        };
        assert!(lit("a.b", None).unwrap().is_match(b"a.b"));
        assert!(!lit("a.b", None).unwrap().is_match(b"axb"));
        assert!(!lit("Foo", None).unwrap().is_match(b"foo"));
        assert!(lit("Foo", Some("insensitive")).unwrap().is_match(b"foo"));
        assert!(lit("Foo", Some("loud")).is_err());
        assert!(lit("", None).is_err());
        assert!(lit("a\nb", None).is_err());
        let rx = |text: &str| {
            pattern(&Query {
                text: text.into(),
                regex: Some(true),
                ..Query::default()
            })
        };
        for bad in ["(?=x)a", "(?<!x)a", r"(a)\1"] {
            let e = rx(bad).unwrap_err().to_string();
            assert!(e.contains("not supported; use the shell"), "{bad}: {e}");
        }
        let e = rx("a(").unwrap_err().to_string();
        assert!(e.starts_with("bad regex:"), "{e}");
    }

    #[test]
    fn context_lines_merge_and_never_repeat() {
        let text: Arc<[u8]> = Arc::from(&b"l1\nl2 x\nl3\nl4 x\nl5\nl6\nl7\nl8 x\n"[..]);
        let m = Matches {
            path: "a".into(),
            hits: hits(&re("x"), &text),
            text,
        };
        let got: Vec<String> = m.lines(1).iter().map(Line::show).collect();
        assert_eq!(
            got,
            [
                "1- l1", "2: l2 x", "3- l3", "4: l4 x", "5- l5", "7- l7", "8: l8 x"
            ]
        );
        let got: Vec<String> = m.lines(3).iter().map(Line::show).collect();
        assert_eq!(
            got,
            [
                "1- l1", "2: l2 x", "3- l3", "4: l4 x", "5- l5", "6- l6", "7- l7", "8: l8 x"
            ]
        );
    }

    #[test]
    fn paths_absolute_relative_and_the_root() {
        let root = if cfg!(windows) { "C:/w/r" } else { "/w/r" };
        assert_eq!(scope_path(root, "src/").unwrap().as_deref(), Some("src"));
        assert_eq!(
            scope_path(root, ".\\src\\a.ts").unwrap().as_deref(),
            Some("src/a.ts")
        );
        assert_eq!(scope_path(root, ".").unwrap(), None);
        assert_eq!(scope_path(root, root).unwrap(), None);
        assert_eq!(
            scope_path(root, &format!("{root}/docs/"))
                .unwrap()
                .as_deref(),
            Some("docs")
        );
    }

    #[test]
    fn the_cache_keeps_the_recently_used_within_its_size() {
        let t = Texts::default();
        let f = |i: u8| File {
            path: format!("f{i}"),
            hash: [i; 20],
            overlay: false,
            blob_id: i as i64,
            kind: "other".into(),
            indexed: false,
            lines: 0,
        };
        let (a, b) = (f(1), f(2));
        let (got, tick) = t.get(&[&a, &b]);
        assert!(got.iter().all(Option::is_none));
        let big = || Content::Text(Arc::from(vec![b'x'; CACHE_MAX / 2 + 1]));
        t.keep(vec![(a.hash, big())], tick);
        assert_eq!(t.bytes(), CACHE_MAX / 2 + 1);
        let (_, tick) = t.get(&[&b]);
        t.keep(vec![(b.hash, big())], tick);
        // Over the cap: the older one went.
        assert_eq!(t.bytes(), CACHE_MAX / 2 + 1);
        let (got, _) = t.get(&[&a, &b]);
        assert!(got[0].is_none() && got[1].is_some());
    }
}
