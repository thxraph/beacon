//! `occurrences`: every line of the caller's worktree holding a text or a regex, grouped by
//! file with the path once, indentation trimmed and each line cut to a window around its first
//! match (decision 0079). It reads every text file of the worktree's view, the ones the index
//! skips too (`.json`, `.txt`, files with no extension), from contents kept in the daemon's
//! memory by blob hash.

use crate::git::{Checkout, Hash, Reader, SharedReader};
use crate::profile::Repo;
use crate::store::{self, File, SharedFiles, Store};
use anyhow::{Result, anyhow, bail};
use rayon::prelude::*;
use regex_automata::Input;
use regex_automata::meta::{self, Regex};
use regex_syntax::hir::{Class, Hir, HirKind};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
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
/// hash in the view and is read again. When new contents do not fit, the least recently used
/// that the call did not use go first; what still does not fit is not kept. Its lock is held
/// only to look contents up and to add them, never across a search.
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
    /// The kept content of each of `files`, by position, the call's number, and the bytes the
    /// call may add: [`CACHE_MAX`] less what its kept contents take.
    fn get(&self, files: &[&File]) -> (Vec<Option<Content>>, u64, usize) {
        let mut k = self.0.lock().unwrap_or_else(|e| e.into_inner());
        k.tick += 1;
        let tick = k.tick;
        let mut used = 0;
        let found = files
            .iter()
            .map(|f| {
                k.map.get_mut(&f.hash).map(|(c, last)| {
                    *last = tick;
                    used += len(c);
                    c.clone()
                })
            })
            .collect();
        (found, tick, CACHE_MAX.saturating_sub(used))
    }

    /// Keeps `read`, the new contents of the call `tick`, while they fit under [`CACHE_MAX`]:
    /// when they do not, first drops the least recently used contents that call did not use,
    /// down to [`CACHE_MAX`] less the larger of what `read` takes and a sixteenth of the cap, so
    /// a full cache sorts its entries once per 16 MB read and not on every call (audit 45 S2);
    /// a content that still does not fit is not kept.
    fn keep(&self, read: Vec<(Hash, Content)>, tick: u64) {
        if read.is_empty() {
            return;
        }
        let mut k = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let need: usize = read.iter().map(|(_, c)| len(c)).sum();
        if k.bytes + need > CACHE_MAX {
            let target = CACHE_MAX - need.clamp(CACHE_MAX / 16, CACHE_MAX);
            let mut old: Vec<(u64, Hash)> = k
                .map
                .iter()
                .filter(|(_, (_, t))| *t < tick)
                .map(|(h, (_, t))| (*t, *h))
                .collect();
            old.sort_unstable();
            for (_, hash) in old {
                if k.bytes <= target {
                    break;
                }
                if let Some((c, _)) = k.map.remove(&hash) {
                    k.bytes -= len(&c);
                }
            }
        }
        for (hash, content) in read {
            let old = k.map.get(&hash).map_or(0, |(c, _)| len(c));
            let bytes = k.bytes - old + len(&content);
            if bytes <= CACHE_MAX {
                k.map.insert(hash, (content, tick));
                k.bytes = bytes;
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

/// A query's regex, and whether it can match a line break.
#[derive(Debug)]
struct Pattern {
    re: Regex,
    by_line: bool,
}

/// Whether `hir` can match a line break.
fn newline(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => false,
        HirKind::Literal(l) => l.0.contains(&b'\n'),
        HirKind::Class(Class::Unicode(c)) => c
            .ranges()
            .iter()
            .any(|r| r.start() <= '\n' && '\n' <= r.end()),
        HirKind::Class(Class::Bytes(c)) => c
            .ranges()
            .iter()
            .any(|r| r.start() <= b'\n' && b'\n' <= r.end()),
        HirKind::Repetition(r) => newline(&r.sub),
        HirKind::Capture(c) => newline(&c.sub),
        HirKind::Concat(all) | HirKind::Alternation(all) => all.iter().any(newline),
    }
}

/// The lines of `text` holding a match, each once, in order. A match is a line's when it
/// starts and ends on it, so every match is within one line, as for grep; `\n` or `\r\n` ends a
/// line, and anchors and `\b` see the line's neighbours in the file. A regex that can match a
/// line break is run on each line as a range of the whole text, from the line of its first
/// match in the whole text (no line before can hold one), since a search of the whole text
/// would scan on past each line, to the end of the file for `[^;]*;` (audit 45 F1). Any other
/// is run on the whole text.
fn hits(p: &Pattern, text: &[u8]) -> Vec<Hit> {
    if p.by_line {
        return line_by_line(&p.re, text);
    }
    let re = &p.re;
    let mut out = Vec::new();
    let (mut pos, mut line, mut counted) = (0, 1, 0);
    while pos <= text.len() {
        let Some(m) = re.search(&Input::new(text).range(pos..)) else {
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
        // A guard: a regex `newline` finds no line break in never runs past its line's end;
        // if one did, its line is searched alone, as a range.
        let at = if m.end() <= end {
            Some(m.start())
        } else {
            re.search(&Input::new(text).range(start..end))
                .map(|m| m.start())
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

/// [`hits`] for a regex that can match a line break: each line searched alone, as a range of
/// `text`, so a CRLF line's `\r` is not a line's end of its own (audit 45 S1) and `\s` can
/// still match it.
fn line_by_line(re: &Regex, text: &[u8]) -> Vec<Hit> {
    let mut out = Vec::new();
    let Some(first) = re.find(text) else {
        return out;
    };
    let mut start = text[..first.start()]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let mut line = 1 + text[..start].iter().filter(|&&b| b == b'\n').count();
    // No line after a last line break.
    while start < text.len() {
        let end = text[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |i| start + i);
        if let Some(m) = re.search(&Input::new(text).range(start..end)) {
            out.push(Hit {
                line,
                start,
                end,
                at: m.start(),
            });
        }
        start = end + 1;
        line += 1;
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
    /// The budget asked (`None` for `all`) when the MCP cap held it: `all`, or one at or over
    /// the cap.
    held: Option<Option<usize>>,
    files: Vec<Matches>,
    /// Matching lines and files in files `exclude.search` matches, not listed.
    excluded: (usize, usize),
    binary: usize,
    large: usize,
    /// Whether `path` names, or `glob` matches, a file skipped as binary or large.
    named_skipped: bool,
    /// Why the folder or file the call was held to gave nothing, when it names none the
    /// search could read: `P is excluded by the profile` when `never_index` matches `P`
    /// itself (decided from the globs alone, as `read` does), else `no file of this worktree
    /// under P`.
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
fn pattern(q: &Query) -> Result<Pattern> {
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
    // As `regex::bytes` builds it, with the engine it wraps, which searches a range of a text.
    let hir = regex_syntax::ParserBuilder::new()
        .utf8(false)
        .case_insensitive(insensitive)
        .multi_line(true)
        .crlf(true)
        .build()
        .parse(&source)
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("look-around") || msg.contains("backreference") {
                anyhow!(
                    "lookaround and backreferences are not supported; use the shell for this regex"
                )
            } else {
                anyhow!("bad regex: {msg}")
            }
        })?;
    let re = meta::Builder::new()
        .configure(meta::Config::new().utf8_empty(false))
        .build_from_hir(&hir)
        .map_err(|e| match e.size_limit() {
            Some(limit) => {
                anyhow!("bad regex: Compiled regex exceeds size limit of {limit} bytes.")
            }
            None => anyhow!("bad regex: {e}"),
        })?;
    Ok(Pattern {
        by_line: newline(&hir),
        re,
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

/// What the search made of one file of the scope.
enum Seen {
    /// Read and searched: its matching lines, `None` when none matches.
    Text(Option<(Arc<[u8]>, Vec<Hit>)>),
    Binary,
    Large,
    /// It could not be read now.
    Unread,
}

/// A content read by a call, for the cache to keep.
type New = (Hash, Content);

/// Takes `c`'s bytes from `room` when they fit there, for a new content the cache may keep.
fn reserve(room: &AtomicUsize, c: &Content) -> bool {
    let mut r = room.load(Ordering::Relaxed);
    while let Some(left) = r.checked_sub(len(c)) {
        match room.compare_exchange_weak(r, left, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(now) => r = now,
        }
    }
    false
}

/// The worktree's view, which [`find`] searches: taken from the snapshot, which can then be
/// dropped before the files are read.
pub fn view(store: &Store, checkout: &Checkout) -> Result<SharedFiles> {
    store::files_shared(store, crate::locate::worktree(store, checkout)?)
}

/// Finds the occurrences `q` asks for in `view`, the worktree's view: every file with content,
/// the ones the index skips too, read from `texts` or the repo; binary files and files over
/// [`MAX_FILE`] are skipped and counted, the files `exclude.search` matches are searched but
/// only counted, and the files `never_index` matches are never read.
pub fn find(
    view: &[File],
    checkout: &Checkout,
    repo: &Repo,
    texts: &Texts,
    q: &Query,
) -> Result<Found> {
    let p = pattern(q)?;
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
    // The budget asked, the default when none: `None` for `all`.
    let asked = match q.budget.as_ref().unwrap_or(&Value::Null) {
        Value::String(s) if s.trim().eq_ignore_ascii_case("all") => None,
        v => Some(number(v, "budget (tokens, or all)")?.unwrap_or(DEFAULT_BUDGET)),
    };
    let budget = match asked {
        Some(b) => Some(crate::budget::capped(b, q.cap)),
        None => q.cap,
    };
    let held = q
        .cap
        .filter(|&c| asked.is_none_or(|a| a >= c))
        .map(|_| asked);
    let glob = match q.glob.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => Some((crate::profile::glob(g)?.compile_matcher(), g.contains('/'))),
        None => None,
    };
    let under = match q.path.as_deref() {
        Some(p) => scope_path(&checkout.root, p)?,
        None => None,
    };
    let mut lap = crate::trace::Lap::start();
    // A file `never_index` matches is not read, kept or counted, as if it were not there.
    let inside: Vec<&File> = view
        .iter()
        .filter(|f| {
            under.as_deref().is_none_or(|u| {
                f.path == u
                    || (f.path.starts_with(u) && f.path.as_bytes().get(u.len()) == Some(&b'/'))
            }) && !repo.never_indexed(&f.path)
        })
        .collect();
    let missing =
        under
            .as_deref()
            .filter(|_| inside.is_empty())
            .map(|u| match repo.never_indexed(u) {
                true => format!("{u} is excluded by the profile"),
                false => format!("no file of this worktree under {u}"),
            });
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
    let seen = search(checkout, texts, &scope, &p)?;
    lap.lap("search");
    let mut out = Found {
        text: q.text.clone(),
        regex: q.regex == Some(true),
        mode,
        context,
        budget,
        held,
        files: Vec::new(),
        excluded: (0, 0),
        binary: 0,
        large: 0,
        named_skipped: false,
        missing,
    };
    for (f, s) in scope.iter().zip(seen) {
        let (text, hits) = match s {
            Seen::Text(Some(found)) => found,
            Seen::Text(None) | Seen::Unread => continue,
            skipped => {
                match skipped {
                    Seen::Binary => out.binary += 1,
                    _ => out.large += 1,
                }
                out.named_skipped |= glob.is_some() || under.as_deref() == Some(f.path.as_str());
                continue;
            }
        };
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

/// A file holding a word, and the numbers of its lines holding it ([`word_lines`]).
pub type WordLines<'v> = (&'v File, Vec<usize>);

/// The files of `view` holding `name` as a whole word (case included; an ASCII word boundary
/// only where `name` starts or ends with an ASCII letter, digit or `_`, so a name ending in
/// `é` also matches inside a longer word), each with the numbers of its lines holding it, in
/// path order, and how many files were not searched: what `impact` looks for when nothing
/// resolved uses a symbol (decision 0083). The files `never_index` or `exclude.search` match are
/// not read; binary, large and unreadable files are skipped; all of these but the binary ones
/// count as not searched.
/// Contents come from `texts`, and new ones go to it, as for [`find`].
pub fn word_lines<'v>(
    view: &'v [File],
    checkout: &Checkout,
    repo: &Repo,
    texts: &Texts,
    name: &str,
) -> Result<(Vec<WordLines<'v>>, usize)> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let edge = |at: bool| if at { r"(?-u:\b)" } else { "" };
    let text = format!(
        "{}{}{}",
        edge(word(name.chars().next())),
        regex::escape(name),
        edge(word(name.chars().last()))
    );
    let p = pattern(&Query {
        text,
        regex: Some(true),
        ..Query::default()
    })?;
    let scope: Vec<&File> = view
        .iter()
        .filter(|f| !repo.never_indexed(&f.path) && !repo.hidden(&f.path))
        .collect();
    let seen = search(checkout, texts, &scope, &p)?;
    let mut skipped = view.len() - scope.len();
    let mut found = Vec::new();
    for (f, s) in scope.into_iter().zip(seen) {
        match s {
            Seen::Text(Some((_, hits))) => found.push((f, hits.iter().map(|h| h.line).collect())),
            // A binary file holds no use an agent could act on (audit 52, WO-2).
            Seen::Text(None) | Seen::Binary => {}
            Seen::Large | Seen::Unread => skipped += 1,
        }
    }
    Ok((found, skipped))
}

/// What the search made of each of `scope`, by position, in one pass: each file's content from
/// `texts`, or read (blobs in parallel, the working-tree files of the overlay on this thread,
/// through one git index), searched at once; only matching files' contents are held, and new
/// contents go to `texts` while they fit its cap. An overlay file changed since the last
/// refresh is searched as it is on disk and not kept.
fn search(checkout: &Checkout, texts: &Texts, scope: &[&File], p: &Pattern) -> Result<Vec<Seen>> {
    let (kept, tick, room) = texts.get(scope);
    let missing = kept.iter().filter(|k| k.is_none()).count();
    crate::trace::add("read_files", missing);
    let shared = match missing {
        0 => None,
        _ => Some(SharedReader::open(checkout)?),
    };
    let room = AtomicUsize::new(room);
    let look = |c: &Content| match c {
        Content::Text(t) => {
            let hits = hits(p, t);
            Seen::Text((!hits.is_empty()).then(|| (t.clone(), hits)))
        }
        Content::Binary => Seen::Binary,
        Content::Large => Seen::Large,
    };
    // The overlay files to read on this thread.
    let overlay: Vec<usize> = (0..scope.len())
        .filter(|&i| kept[i].is_none() && scope[i].overlay)
        .collect();
    let done: Vec<(Seen, Option<New>)> = scope
        .par_iter()
        .zip(kept)
        .map_init(
            || shared.as_ref().map(SharedReader::reader),
            |reader, (f, k)| match (k, reader) {
                (Some(c), _) => (look(&c), None),
                (None, Some(reader)) if !f.overlay => match read_blob(reader, f) {
                    Some(c) => (look(&c), reserve(&room, &c).then_some((f.hash, c))),
                    None => (Seen::Unread, None),
                },
                // An overlay file, read below on this thread.
                _ => (Seen::Unread, None),
            },
        )
        .collect();
    let mut keep = Vec::new();
    let mut seen = Vec::with_capacity(scope.len());
    for (s, new) in done {
        keep.extend(new);
        seen.push(s);
    }
    if let Some(shared) = shared.as_ref().filter(|_| !overlay.is_empty()) {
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
            seen[i] = look(&c);
            if clean.hash == f.hash && reserve(&room, &c) {
                keep.push((f.hash, c));
            }
        }
    }
    texts.keep(keep, tick);
    crate::trace::add("kept_bytes", texts.bytes());
    Ok(seen)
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

    /// The lines naming what was not listed: files the profile excludes, and files skipped
    /// when nothing was found or the call named one of them.
    fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.excluded.1 > 0 {
            out.push(format!(
                "+ {} in {} the profile excludes (not listed)",
                self.excluded.0,
                files(self.excluded.1)
            ));
        }
        if !self.files.is_empty() && !self.named_skipped {
            return out;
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
            if let Some(why) = &self.missing {
                out += &format!("; {why}");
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
            // Files with a matching line not shown; nothing is shown after the first cut.
            let mut left = 0;
            let mut cut = false;
            for f in &self.files {
                if cut {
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
                    cut = true;
                    left += 1;
                    continue;
                }
                push(&mut out, &head);
                if self.mode != Mode::Lines {
                    shown += f.hits.len();
                    continue;
                }
                let mut hits = 0;
                for (line, hit) in &lines {
                    if !fits(&out, line.len()) {
                        cut = true;
                        break;
                    }
                    push(&mut out, line);
                    hits += usize::from(*hit);
                }
                shown += hits;
                left += usize::from(hits < f.hits.len());
            }
            if shown < total {
                let why = match (self.held, self.budget) {
                    (Some(asked), Some(b)) => {
                        let asked = match asked {
                            None => "all held to ".to_string(),
                            Some(a) if a > b => format!("{a} held to "),
                            Some(_) => String::new(),
                        };
                        format!(
                            " (budget {asked}{b}, the most an answer over MCP gets; narrow with path or glob)"
                        )
                    }
                    (None, Some(b)) => {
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

    fn re(text: &str) -> Pattern {
        pattern(&Query {
            text: text.into(),
            regex: Some(true),
            ..Query::default()
        })
        .unwrap()
    }

    fn lines(re: &Pattern, text: &str) -> Vec<usize> {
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
        assert!(lit("a.b", None).unwrap().re.is_match(b"a.b"));
        assert!(!lit("a.b", None).unwrap().re.is_match(b"axb"));
        assert!(!lit("Foo", None).unwrap().re.is_match(b"foo"));
        assert!(lit("Foo", Some("insensitive")).unwrap().re.is_match(b"foo"));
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
        let (got, tick, _) = t.get(&[&a, &b]);
        assert!(got.iter().all(Option::is_none));
        let big = || Content::Text(Arc::from(vec![b'x'; CACHE_MAX / 2 + 1]));
        t.keep(vec![(a.hash, big())], tick);
        assert_eq!(t.bytes(), CACHE_MAX / 2 + 1);
        let (_, tick, _) = t.get(&[&b]);
        t.keep(vec![(b.hash, big())], tick);
        // Over the cap: the older one went.
        assert_eq!(t.bytes(), CACHE_MAX / 2 + 1);
        let (got, _, _) = t.get(&[&a, &b]);
        assert!(got[0].is_none() && got[1].is_some());
    }

    #[test]
    fn a_regex_that_can_match_a_line_break_is_searched_line_by_line() {
        // Audit 45 F1: from each line, a search of the whole text ran to the last `;`.
        let mut text = "    let value = compute(alpha, beta)\n".repeat(19_999);
        text.push_str("end;\n");
        let p = re("[^;]*;");
        assert!(p.by_line);
        let started = std::time::Instant::now();
        let h = hits(&p, text.as_bytes());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(h.iter().map(|h| h.line).collect::<Vec<_>>(), [20_000]);
        assert_eq!(&text[h[0].start..h[0].end], "end;");
        assert_eq!(lines(&re("(?s)a.*b"), "a\nb\n"), Vec::<usize>::new());
        assert_eq!(lines(&re("(?s)a.*b"), "x\na b\n"), [2]);
        assert_eq!(lines(&re(r"a\nb|c"), "a\nb\nc\n"), [3]);
        assert_eq!(lines(&re(r"\s*"), ""), Vec::<usize>::new());
        assert_eq!(lines(&re(r"\s*"), "a\n\nb"), [1, 2, 3]);
        // A CRLF line is searched as a range of the file: its `\r` is no line's end of its own,
        // and `\s` still matches it (audit 45 S1).
        assert_eq!(lines(&re("^[^a]*$"), "foo\r\nbar\r\n"), [1]);
        assert_eq!(lines(&re(r"^\s*$"), "foo\r\n\r\nbar\r\n"), [2]);
        assert_eq!(
            lines(&re(r"\s+$"), "foo\r\n\r\nbar\r\n"),
            Vec::<usize>::new()
        );
        assert_eq!(lines(&re(r"\s"), "ab\r\ncd"), [1]);
        assert_eq!(lines(&re(r"\bcd"), "ab\r\ncd"), [2]);
        for (text, by_line) in [
            ("foo", false),
            (r"\w+\d{4}\b", false),
            ("^$", false),
            ("[^x]", true),
            (r"\s", true),
            (r"(?-u:[\x00-\xFF])", true),
            ("a|\n", true),
        ] {
            assert_eq!(re(text).by_line, by_line, "{text}");
        }
    }

    #[test]
    fn the_cache_never_holds_more_than_its_cap() {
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
        let (a, b, c) = (f(1), f(2), f(3));
        let big = Content::Text(Arc::from(vec![b'x'; CACHE_MAX / 2 + 1]));
        let (_, tick, room) = t.get(&[&a, &b, &c]);
        assert_eq!(room, CACHE_MAX);
        let room = AtomicUsize::new(room);
        assert!(reserve(&room, &big) && !reserve(&room, &big));
        // Handed more than fits, the cache keeps what fits and no more.
        t.keep(
            vec![(a.hash, big.clone()), (b.hash, big.clone()), (c.hash, big)],
            tick,
        );
        assert_eq!(t.bytes(), CACHE_MAX / 2 + 1);
        // A call using `a` has room for the rest of the cap only.
        let (got, _, room) = t.get(&[&a, &b]);
        assert!(got[0].is_some() && got[1].is_none());
        assert_eq!(room, CACHE_MAX / 2 - 1);

        // A full cache and a small new content: the oldest go, down to a sixteenth of the cap
        // free, never what the call used (audit 45 S2).
        let t = Texts::default();
        let files: Vec<File> = (1..=6).map(f).collect();
        let quarter = Content::Text(Arc::from(vec![b'x'; CACHE_MAX / 4]));
        let (_, tick, _) = t.get(&[&files[0], &files[1]]);
        t.keep(
            vec![
                (files[0].hash, quarter.clone()),
                (files[1].hash, quarter.clone()),
            ],
            tick,
        );
        let (_, tick, _) = t.get(&[&files[2], &files[3]]);
        t.keep(
            vec![
                (files[2].hash, quarter.clone()),
                (files[3].hash, quarter.clone()),
            ],
            tick,
        );
        assert_eq!(t.bytes(), CACHE_MAX);
        let small = Content::Text(Arc::from(vec![b'y'; 10]));
        let (_, tick, _) = t.get(&[&files[1], &files[4]]);
        t.keep(vec![(files[4].hash, small)], tick);
        assert_eq!(t.bytes(), CACHE_MAX / 4 * 3 + 10);
        let refs: Vec<&File> = files.iter().collect();
        let (got, tick, room) = t.get(&refs);
        let kept: Vec<bool> = got.iter().map(Option::is_some).collect();
        assert_eq!(kept, [false, true, true, true, true, false]);
        // Every kept content was used by this call: nothing goes, and what does not fit stays out.
        assert_eq!(room, CACHE_MAX / 4 - 10);
        t.keep(vec![(files[5].hash, quarter)], tick);
        assert_eq!(t.bytes(), CACHE_MAX / 4 * 3 + 10);
        let (got, _, _) = t.get(&refs);
        assert_eq!(got.iter().filter(|c| c.is_some()).count(), 4);
    }

    #[test]
    fn the_tail_counts_only_files_with_a_line_not_shown() {
        let m = |path: &str, text: &str| {
            let text: Arc<[u8]> = Arc::from(text.as_bytes());
            Matches {
                path: path.into(),
                hits: hits(&re("needle"), &text),
                text,
            }
        };
        let found = Found {
            text: "needle".into(),
            regex: false,
            mode: Mode::Lines,
            context: 1,
            // 20 bytes: `a.txt (1)` and `1: needle`, not `2- ctx`.
            budget: Some(5),
            held: None,
            files: vec![m("a.txt", "needle\nctx\n"), m("b.txt", "needle\n")],
            excluded: (0, 0),
            binary: 2,
            large: 0,
            named_skipped: false,
            missing: None,
        };
        assert_eq!(
            found.text(),
            "a.txt (1)\n1: needle\n… 1 more in 1 file (budget 5; narrow with path or glob, \
             or raise the budget)"
        );
        // The skipped files are named when nothing was found or the call named one.
        let named = Found {
            named_skipped: true,
            ..found
        };
        assert!(named.text().ends_with("\nskipped 2 binary files"));
    }
}
