//! `beacon misses`: from Claude Code's session logs, the repo list and the index, what sessions
//! in tracked repos did around Beacon: searches for a name the index knows, whole reads of large
//! indexed files, repeat whole reads, `locate` answers not followed, and how much Beacon was used.
//! Reads the logs, `repos.toml`, `index.db` and `state.db` (both read-only); writes only the
//! report and its JSON. See docs/benchmark.md#misses and decision 0034.

use crate::filekind::{FileKind, classify};
use crate::locate::{Query, locate};
use crate::profile::{Repo, same_dir};
use crate::report::{n, pct, table};
use crate::state::State;
use crate::store::Store;
use crate::transcript::{self, Category, Count, inside, norm};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::params;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Shortest name a search must look for to count (rule 1).
pub const MIN_NAME_CHARS: usize = 4;
/// A whole read counts when it returned more than this many bytes (rule 2).
pub const LARGE_READ_BYTES: u64 = 16 * 1024;
/// A search counts only for a name with at most this many definitions in the repo's index;
/// a name defined in more places is a common word, for which a text search is reasonable.
pub const MAX_DEFINITIONS: usize = 5;
/// The file-touching calls after a `locate` that may follow its answer (rule 4).
pub const FOLLOW_WINDOW: usize = 5;
/// Entries in each top list.
const TOP: usize = 20;
/// The actions the hooks write today; any other action in the touch log is a note action.
const KNOWN_ACTIONS: &[&str] = &["start", "read", "search", "edit"];
/// The prefix of Beacon's tools in a transcript.
const BEACON: &str = "mcp__beacon__";
/// Options of grep, rg, ag and git grep that take the next word as their value.
const VALUE_OPTIONS: &[&str] = &[
    "-e",
    "--regexp",
    "-f",
    "--file",
    "-m",
    "--max-count",
    "-A",
    "-B",
    "-C",
    "--after-context",
    "--before-context",
    "--context",
    "-g",
    "--glob",
    "-t",
    "--type",
    "-T",
    "--type-not",
    "-G",
    "--file-search-regex",
    "-M",
    "--max-columns",
    "-j",
    "--threads",
    "--include",
    "--exclude",
    "--ignore",
];

pub struct Options {
    pub logs: Vec<PathBuf>,
    /// Only this tracked repo: its name, common dir or main folder.
    pub repo: Option<String>,
    pub days: u32,
    /// ISO-8601 UTC; records before it are ignored.
    pub since: String,
    /// `since` in unix seconds, for the hooks' log.
    pub since_unix: i64,
    /// Shown as the end of the window.
    pub now: String,
    /// The Markdown report; the JSON goes beside it with the extension `json`.
    pub out: PathBuf,
}

/// Every folder under `~/.claude/projects/`, where Claude Code keeps one logs folder per
/// project.
pub fn default_logs() -> Result<Vec<PathBuf>> {
    let projects = dirs::home_dir()
        .context("cannot find the home folder")?
        .join(".claude")
        .join("projects");
    let entries = std::fs::read_dir(&projects)
        .with_context(|| format!("cannot read logs folder {}", projects.display()))?;
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    Ok(dirs)
}

// ---- the rules, one small function each ----

/// The pattern word of a shell search: the command line's first command is `grep`, `rg`, `ag`
/// or `git grep`, and the pattern is the `-e` value or the first word that is not an option.
pub fn shell_search_pattern(cmd: &str) -> Option<&str> {
    let words = transcript::first_stage(cmd);
    let rest = match transcript::leading(&words).as_str() {
        "grep" | "rg" | "ag" => &words[1..],
        "git" if words.get(1) == Some(&"grep") => &words[2..],
        _ => return None,
    };
    let mut it = rest.iter();
    while let Some(w) = it.next() {
        if *w == "--" {
            return it.next().copied();
        }
        if let Some(v) = w.strip_prefix("--regexp=") {
            return Some(v);
        }
        if w.len() > 1 && w.starts_with('-') {
            if VALUE_OPTIONS.contains(w) {
                let v = it.next()?;
                if matches!(*w, "-e" | "--regexp") {
                    return Some(v);
                }
            }
            continue;
        }
        return Some(w);
    }
    None
}

/// The identifier a search pattern looks for: one plain identifier of at least
/// [`MIN_NAME_CHARS`] characters, possibly in quotes or between `\b` and `\b`; `None` when any
/// other regex character is in it.
pub fn plain_identifier(pattern: &str) -> Option<&str> {
    let mut p = pattern;
    for q in ['"', '\''] {
        if p.len() >= 2 && p.starts_with(q) && p.ends_with(q) {
            p = &p[1..p.len() - 1];
        }
    }
    if let Some(inner) = p.strip_prefix("\\b").and_then(|x| x.strip_suffix("\\b")) {
        p = inner;
    }
    let mut chars = p.chars();
    let first = chars.next()?;
    let ident = (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    (ident && p.len() >= MIN_NAME_CHARS).then_some(p)
}

/// The name a call searches for under rule 1, before the index is asked: a shell search or the
/// built-in `Grep` whose pattern is a plain identifier.
pub fn searched_name<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    let pattern = match tool {
        "Grep" => input["pattern"].as_str()?,
        "Bash" | "PowerShell" => shell_search_pattern(input["command"].as_str()?)?,
        _ => return None,
    };
    plain_identifier(pattern)
}

/// Whether a built-in `Read` takes the whole file: neither `offset` nor `limit` is given.
fn reads_whole(input: &Value) -> bool {
    input["offset"].is_null() && input["limit"].is_null()
}

/// The file a call reads whole under rule 2, as written in the call: the built-in `Read`
/// without `offset` and `limit`, or `cat` of one file as the first command of a command line.
pub fn whole_read_target<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    match tool {
        "Read" if reads_whole(input) => input["file_path"].as_str(),
        "Bash" | "PowerShell" => {
            let words = transcript::first_stage(input["command"].as_str()?);
            if transcript::leading(&words) != "cat" {
                return None;
            }
            let files: Vec<&str> = words[1..]
                .iter()
                .copied()
                .filter(|w| !w.starts_with('-'))
                .collect();
            match files[..] {
                [one] => Some(one.trim_matches(['"', '\''])),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `raw` as an absolute path in `norm` form, a relative one taken from `cwd` (in `norm` form).
/// Git Bash writes `d:/x` as `/d/x`; that is read back when `cwd` has a drive letter.
fn absolute(cwd: &str, raw: &str) -> String {
    let p = norm(raw);
    let b = p.as_bytes();
    if b.get(1) == Some(&b':') {
        return p;
    }
    if b.first() == Some(&b'/') {
        if cwd.as_bytes().get(1) == Some(&b':')
            && b.len() >= 3
            && b[1].is_ascii_alphabetic()
            && b[2] == b'/'
        {
            return format!("{}:{}", b[1] as char, &p[2..]);
        }
        return p;
    }
    format!("{cwd}/{}", p.trim_start_matches("./"))
}

// ---- the tracked repos ----

/// A repo listed and active in the repo list, with what the index knows of it.
struct Tracked {
    name: String,
    common_dir: String,
    /// The main folder, the index's worktree roots and the linked worktrees git records, in
    /// `norm` form. A session in any of them, existing or not, is in the repo.
    roots: Vec<String>,
    /// A worktree the index synced that is still on disk, to answer `locate` from.
    locate_root: Option<String>,
    /// Whether the index holds a worktree of the repo.
    indexed: bool,
    /// Every symbol name in the repo's views, with its definitions: the distinct files and
    /// parents it is defined in.
    symbols: HashMap<String, usize>,
    /// The repo's indexed code and test files, `norm` form to the path as stored.
    files: HashMap<String, String>,
}

impl Tracked {
    /// The indexed code or test file at the absolute `path` (in `norm` form), as stored.
    fn indexed_file(&self, path: &str) -> Option<&str> {
        let root = self
            .roots
            .iter()
            .filter(|r| path.len() > r.len() && inside(path, r))
            .max_by_key(|r| r.len())?;
        self.files.get(&path[root.len() + 1..]).map(String::as_str)
    }
}

/// The repos listed and not paused, or with `filter` only the one it names (by name, common
/// dir or main folder).
fn tracked(home: &Path, store: Option<&Store>, filter: Option<&str>) -> Result<Vec<Tracked>> {
    let list = crate::registry::load(home)?;
    let worktrees: Vec<(i64, String, String)> = match store {
        Some(s) => s
            .conn
            .prepare(
                "SELECT w.id, w.root, r.common_dir FROM worktree w JOIN repo r ON r.id = w.repo_id
                 ORDER BY w.id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?,
        None => Vec::new(),
    };
    let mut out = Vec::new();
    let mut active = Vec::new();
    for e in list.repos.iter().filter(|e| !e.paused) {
        let common_dir = e.path.replace('\\', "/").trim_end_matches('/').to_string();
        let main = common_dir.strip_suffix("/.git").map(str::to_string);
        let name = crate::repo::name_of_dir(home, &common_dir);
        active.push(name.clone());
        if let Some(f) = filter {
            let key = same_dir(f);
            let names_it = f == name
                || key == same_dir(&common_dir)
                || main.as_deref().is_some_and(|m| key == same_dir(m));
            if !names_it {
                continue;
            }
        }
        let mine: Vec<&(i64, String, String)> = worktrees
            .iter()
            .filter(|w| same_dir(&w.2) == same_dir(&common_dir))
            .collect();
        let mut roots: Vec<String> = main.iter().map(|m| norm(m)).collect();
        roots.extend(mine.iter().map(|w| norm(&w.1)));
        roots.extend(git_worktrees(&common_dir).iter().map(|r| norm(r)));
        roots.sort();
        roots.dedup();
        let on_disk = |root: &str| Path::new(root).is_dir();
        let locate_root = mine
            .iter()
            .map(|w| &w.1)
            .find(|r| main.as_deref().is_some_and(|m| same_dir(m) == same_dir(r)) && on_disk(r))
            .or_else(|| mine.iter().map(|w| &w.1).find(|r| on_disk(r)))
            .cloned();
        let mut definitions: HashSet<(String, String, Option<String>)> = HashSet::new();
        let mut files = HashMap::new();
        if let Some(s) = store {
            for (id, _, _) in &mine {
                let mut stmt = s.conn.prepare_cached(
                    "SELECT DISTINCT s.name, v.path, s.parent FROM view v
                     JOIN blob b ON b.hash = v.hash JOIN symbol s ON s.blob_id = b.id
                     WHERE v.worktree_id = ?1",
                )?;
                for row in stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
                    definitions.insert(row?);
                }
                let mut stmt = s.conn.prepare_cached(
                    "SELECT DISTINCT v.path FROM view v JOIN blob b ON b.hash = v.hash
                     WHERE v.worktree_id = ?1 AND b.state = ?2",
                )?;
                for path in stmt.query_map(params![id, crate::store::INDEXED], |r| {
                    r.get::<_, String>(0)
                })? {
                    let path = path?;
                    if matches!(classify(&path), FileKind::Code | FileKind::Test) {
                        files.insert(norm(&path), path);
                    }
                }
            }
        }
        let mut symbols: HashMap<String, usize> = HashMap::new();
        for (name, _, _) in definitions {
            *symbols.entry(name).or_default() += 1;
        }
        out.push(Tracked {
            name,
            common_dir,
            roots,
            locate_root,
            indexed: !mine.is_empty(),
            symbols,
            files,
        });
    }
    if let Some(f) = filter
        && out.is_empty()
    {
        bail!(
            "no active repo in the repo list is named {f}; active: {}",
            if active.is_empty() {
                "none".to_string()
            } else {
                active.join(", ")
            }
        );
    }
    Ok(out)
}

/// The roots of the linked worktrees git records in `<common dir>/worktrees/*/gitdir`, also
/// when their folders are gone (until `git worktree prune`).
fn git_worktrees(common_dir: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(Path::new(common_dir).join("worktrees")) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| std::fs::read_to_string(e.path().join("gitdir")).ok())
        .map(|g| {
            let g = g.trim().replace('\\', "/");
            g.strip_suffix("/.git").unwrap_or(&g).to_string()
        })
        .collect()
}

/// The tracked repo a folder (in `norm` form) is in: the one with the longest root holding it.
fn repo_of(repos: &[Tracked], cwd: &str) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (i, r) in repos.iter().enumerate() {
        for root in &r.roots {
            if inside(cwd, root) && best.is_none_or(|(_, len)| root.len() > len) {
                best = Some((i, root.len()));
            }
        }
    }
    best.map(|(i, _)| i)
}

// ---- one transcript ----

/// What the runs in one repo did.
#[derive(Default, Clone)]
struct Figures {
    searches: Count,
    /// Searches for a name with more than `MAX_DEFINITIONS` definitions: not counted as misses.
    common_names: Count,
    whole_reads: Count,
    repeat_reads: Count,
    locate_calls: u64,
    locate_with_pointers: u64,
    locate_not_followed: u64,
    main: u64,
    main_with_beacon: u64,
    subagent: u64,
    subagent_with_beacon: u64,
    beacon_calls: BTreeMap<String, u64>,
    /// Per name searched for: searches and bytes returned.
    names: HashMap<String, Count>,
    /// Per indexed file read whole over the size: reads and bytes.
    files: HashMap<String, Count>,
}

fn add_count(a: &mut Count, b: &Count) {
    a.calls += b.calls;
    a.bytes += b.bytes;
}

impl Figures {
    fn add(&mut self, o: &Figures) {
        add_count(&mut self.searches, &o.searches);
        add_count(&mut self.common_names, &o.common_names);
        add_count(&mut self.whole_reads, &o.whole_reads);
        add_count(&mut self.repeat_reads, &o.repeat_reads);
        self.locate_calls += o.locate_calls;
        self.locate_with_pointers += o.locate_with_pointers;
        self.locate_not_followed += o.locate_not_followed;
        self.main += o.main;
        self.main_with_beacon += o.main_with_beacon;
        self.subagent += o.subagent;
        self.subagent_with_beacon += o.subagent_with_beacon;
        for (k, v) in &o.beacon_calls {
            *self.beacon_calls.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &o.names {
            add_count(self.names.entry(k.clone()).or_default(), v);
        }
        for (k, v) in &o.files {
            add_count(self.files.entry(k.clone()).or_default(), v);
        }
    }
}

/// One transcript's figures per tracked repo; `any` and `beacon` say whether it was in a
/// tracked repo in the window at all, and called Beacon there.
struct Run {
    subagent: bool,
    repos: Vec<Figures>,
    any: bool,
    beacon: bool,
    skipped: u64,
}

/// A counted call, waiting for its result.
struct Mark {
    repo: usize,
    search: Option<String>,
    /// A search for a name with more than `MAX_DEFINITIONS` definitions.
    common: bool,
    /// The indexed file it reads whole, counted if the result is large.
    whole: Option<String>,
    repeat: bool,
    /// Its entry in the pending `locate` calls.
    locate: Option<usize>,
}

/// What a file-touching call touches, for rule 4.
#[derive(Clone)]
enum Touch {
    /// A path or a command line, lower case with `/`.
    Text(String),
    /// The targets of Beacon's `read`, lower case.
    Targets(Vec<String>),
}

/// A `locate` call with pointer lines in its answer (once it arrived) and the file-touching
/// calls after it.
struct Pending {
    repo: usize,
    /// The files the answer names and the names in its pointer lines.
    answer: Option<(Vec<String>, HashSet<String>)>,
    touches: Vec<Touch>,
}

/// What a call touches for the follow check: the path of a `Read` or `Edit`, the command line
/// of a shell read or search, the targets of Beacon's `read`; `None` for any other call.
fn touch_of(tool: &str, input: &Value) -> Option<Touch> {
    match tool {
        "Read" | "Edit" => Some(Touch::Text(norm(input["file_path"].as_str()?))),
        "Bash" | "PowerShell" => matches!(
            transcript::category(tool, input),
            Category::Read | Category::Search
        )
        .then(|| Touch::Text(norm(input["command"].as_str().unwrap_or("")))),
        "mcp__beacon__read" => {
            let mut targets: Vec<String> = input["target"]
                .as_str()
                .map(str::to_lowercase)
                .into_iter()
                .collect();
            for t in input["targets"].as_array().into_iter().flatten() {
                targets.extend(t.as_str().map(str::to_lowercase));
            }
            Some(Touch::Targets(targets))
        }
        _ => None,
    }
}

/// Whether a touch reaches a file the answer named: a path or command line that names one of
/// its paths, or a `read` target whose path is one of them or, for a target that is not a path,
/// that is a name in its pointer lines.
fn follows(t: &Touch, paths: &[String], names: &HashSet<String>) -> bool {
    let named = |s: &str| paths.iter().any(|p| names_path(s, p));
    match t {
        Touch::Text(s) => named(s),
        Touch::Targets(ts) => ts.iter().any(|t| {
            let t = t.replace('\\', "/");
            if t.contains(['/', ':', '#']) || paths.contains(&t) {
                let path = t.split('#').next().unwrap_or("");
                let path = crate::pointer::parse(path)
                    .map(|p| p.path)
                    .unwrap_or_else(|_| crate::pointer::normalize(path));
                named(&path)
            } else {
                names.contains(&t)
            }
        }),
    }
}

/// Whether `text` holds `path` as a whole path: not inside a longer file or folder name, so
/// `src/cart.ts` is in `d:/r/src/cart.ts` and `sed -n 1,3p src/cart.ts:` but not in
/// `legacy-src/cart.tsx`.
fn names_path(text: &str, path: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || "_-.$@".contains(c);
    text.match_indices(path).any(|(i, _)| {
        text[..i].chars().next_back().is_none_or(|c| !part(c))
            && text[i + path.len()..]
                .chars()
                .next()
                .is_none_or(|c| !part(c) && c != '/')
    })
}

/// The files a `locate` answer names (lower case) and the names in its pointer lines: the
/// words of each signature before its parameters, type or value (`function cartTotal`,
/// `Cart.total` and `total`), lower case; not the path, the parameters, the doc or the hash.
fn answer_of(text: &str) -> (Vec<String>, HashSet<String>) {
    let mut paths = Vec::new();
    let mut names = HashSet::new();
    for line in text.lines() {
        let Ok(p) = crate::pointer::parse(line) else {
            continue;
        };
        paths.push(p.path.to_lowercase());
        let body = line.trim().split("  ").nth(1).unwrap_or("");
        if body.starts_with(['[', '#']) {
            continue;
        }
        let head = body.split(['(', '<', '=', ':', '{']).next().unwrap_or("");
        for w in head
            .split(|c: char| !(c.is_alphanumeric() || "_$.".contains(c)))
            .filter(|w| !w.is_empty())
        {
            let w = w.to_lowercase();
            names.extend(w.split('.').filter(|p| !p.is_empty()).map(str::to_string));
            names.insert(w);
        }
    }
    (paths, names)
}

// ---- one line, read without copying what the report does not keep ----
//
// A tool result can be hundreds of MB on one line. The fields are taken as raw JSON slices of
// the line, which serde_json checks without copying, and only the small ones are decoded; a
// result's size is counted on its raw text.

/// The fields of a log record the report reads.
#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    timestamp: Option<&'a RawValue>,
    #[serde(borrow)]
    cwd: Option<&'a RawValue>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

/// A content block: a `tool_use`, a `tool_result` or a `text` block.
#[derive(Deserialize)]
struct Block<'a> {
    #[serde(rename = "type", borrow)]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    name: Option<&'a RawValue>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_use_id: Option<&'a RawValue>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    text: Option<&'a RawValue>,
}

impl Block<'_> {
    fn is(&self, kind: &str) -> bool {
        string(self.kind).is_some_and(|k| k == kind)
    }
}

/// A raw value as a string; `None` when it is absent or not a string.
fn string(raw: Option<&RawValue>) -> Option<String> {
    serde_json::from_str(raw?.get()).ok()
}

/// The blocks of a content field that is a list; none for a string or anything else. An
/// element that is not an object is left out.
fn blocks(content: Option<&RawValue>) -> Vec<Block<'_>> {
    let Some(raw) = content.filter(|c| c.get().starts_with('[')) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<&RawValue>>(raw.get())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| serde_json::from_str(b.get()).ok())
        .collect()
}

/// The blocks of a record's `message.content`.
fn message_blocks(message: Option<&RawValue>) -> Vec<Block<'_>> {
    let content = message.and_then(|m| serde_json::from_str::<Message>(m.get()).ok());
    blocks(content.and_then(|m| m.content))
}

/// The bytes of the text a JSON string literal holds (`"a\nb"` holds 3), counted on the
/// literal, which serde_json has already checked.
fn string_bytes(literal: &str) -> u64 {
    let s = &literal.as_bytes()[1..literal.len() - 1];
    let hex = |i: usize| {
        std::str::from_utf8(s.get(i..i + 4).unwrap_or_default())
            .ok()
            .and_then(|h| u16::from_str_radix(h, 16).ok())
            .unwrap_or(0)
    };
    let (mut n, mut i) = (0, 0);
    while i < s.len() {
        if s[i] != b'\\' {
            n += 1;
            i += 1;
        } else if s.get(i + 1) != Some(&b'u') {
            n += 1;
            i += 2;
        } else {
            let unit = hex(i + 2);
            let low = (s.get(i + 6..i + 8) == Some(b"\\u")).then(|| hex(i + 8));
            if (0xd800..0xdc00).contains(&unit)
                && low.is_some_and(|l| (0xdc00..0xe000).contains(&l))
            {
                n += 4;
                i += 12;
            } else {
                n += match unit {
                    0..0x80 => 1,
                    0x80..0x800 => 2,
                    _ => 3,
                };
                i += 6;
            }
        }
    }
    n
}

/// The bytes a tool result returned: its content's text when that is a string, else the text
/// of its `text` blocks, as `transcript::result_bytes` counts them.
fn result_bytes(content: Option<&RawValue>) -> u64 {
    match content {
        Some(c) if c.get().starts_with('"') => string_bytes(c.get()),
        _ => blocks(content)
            .iter()
            .filter(|b| b.is("text"))
            .filter_map(|b| b.text.filter(|t| t.get().starts_with('"')))
            .map(|t| string_bytes(t.get()))
            .sum(),
    }
}

/// The text of a tool result whose content is a string or a list of blocks.
fn result_text(content: Option<&RawValue>) -> String {
    match string(content) {
        Some(s) => s,
        None => blocks(content)
            .iter()
            .filter(|b| b.is("text"))
            .filter_map(|b| string(b.text))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Reads one transcript line by line.
fn parse(path: &Path, subagent: bool, repos: &[Tracked], since: &str) -> Result<Run> {
    let mut run = Run {
        subagent,
        repos: vec![Figures::default(); repos.len()],
        any: false,
        beacon: false,
        skipped: 0,
    };
    let mut seen = vec![false; repos.len()];
    let mut used = vec![false; repos.len()];
    let mut marks: HashMap<String, Mark> = HashMap::new();
    let mut history = HashMap::new();
    let mut pending: Vec<Pending> = Vec::new();
    let mut places: HashMap<String, Option<usize>> = HashMap::new();

    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        if buf.trim_ascii().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Line>(&buf) else {
            // Valid JSON that is not an object is no record, as before; only broken lines count.
            if serde_json::from_slice::<IgnoredAny>(&buf).is_err() {
                run.skipped += 1;
            }
            continue;
        };
        let kind = string(v.kind).unwrap_or_default();
        if !matches!(kind.as_str(), "assistant" | "user") {
            continue;
        }
        let cwd = norm(&string(v.cwd).unwrap_or_default());
        let repo = *places
            .entry(cwd.clone())
            .or_insert_with(|| repo_of(repos, &cwd));
        let here = repo.filter(|_| string(v.timestamp).unwrap_or_default().as_str() >= since);
        if let Some(r) = here {
            seen[r] = true;
        }
        let content = message_blocks(v.message);
        if kind == "user" {
            for res in content.iter().filter(|b| b.is("tool_result")) {
                let Some(m) = string(res.tool_use_id).and_then(|id| marks.remove(&id)) else {
                    continue;
                };
                let bytes = result_bytes(res.content);
                let f = &mut run.repos[m.repo];
                if m.common {
                    f.common_names.bytes += bytes;
                }
                if let Some(name) = &m.search {
                    f.searches.bytes += bytes;
                    f.names.entry(name.clone()).or_default().bytes += bytes;
                }
                if let Some(file) = m.whole
                    && bytes > LARGE_READ_BYTES
                {
                    f.whole_reads.calls += 1;
                    f.whole_reads.bytes += bytes;
                    let c = f.files.entry(file).or_default();
                    c.calls += 1;
                    c.bytes += bytes;
                }
                if m.repeat {
                    f.repeat_reads.bytes += bytes;
                }
                if let Some(i) = m.locate {
                    pending[i].answer = Some(answer_of(&result_text(res.content)));
                }
            }
            continue;
        }
        for block in content.iter().filter(|b| b.is("tool_use")) {
            let input: Value = block
                .input
                .and_then(|i| serde_json::from_str(i.get()).ok())
                .unwrap_or(Value::Null);
            let use_ = json!({"name": string(block.name), "input": input});
            let call = transcript::record_call(&use_, &mut history);
            let input = &use_["input"];
            if let Some(t) = touch_of(&call.name, input) {
                for p in pending
                    .iter_mut()
                    .filter(|p| p.touches.len() < FOLLOW_WINDOW)
                {
                    p.touches.push(t.clone());
                }
            }
            let Some(r) = here else { continue };
            let (f, repo) = (&mut run.repos[r], &repos[r]);
            let mut mark = Mark {
                repo: r,
                search: None,
                common: false,
                whole: None,
                repeat: false,
                locate: None,
            };
            if let Some(tool) = call.name.strip_prefix(BEACON) {
                used[r] = true;
                *f.beacon_calls.entry(tool.to_string()).or_default() += 1;
                if tool == "locate" {
                    f.locate_calls += 1;
                    pending.push(Pending {
                        repo: r,
                        answer: None,
                        touches: Vec::new(),
                    });
                    mark.locate = Some(pending.len() - 1);
                }
            }
            if let Some(name) = searched_name(&call.name, input) {
                match repo.symbols.get(name) {
                    Some(&d) if d <= MAX_DEFINITIONS => {
                        f.searches.calls += 1;
                        f.names.entry(name.to_string()).or_default().calls += 1;
                        mark.search = Some(name.to_string());
                    }
                    Some(_) => {
                        f.common_names.calls += 1;
                        mark.common = true;
                    }
                    None => {}
                }
            }
            if let Some(target) = whole_read_target(&call.name, input) {
                mark.whole = repo
                    .indexed_file(&absolute(&cwd, target))
                    .map(str::to_string);
            }
            // The baseline's repeat read: the same file and range since the last edit; here
            // the range is the whole file.
            if call.read.as_ref().is_some_and(|r| r.2) && reads_whole(input) {
                f.repeat_reads.calls += 1;
                mark.repeat = true;
            }
            if let Some(id) = string(block.id) {
                marks.insert(id, mark);
            }
        }
    }

    for p in pending {
        let Some((paths, names)) = p.answer else {
            continue;
        };
        if paths.is_empty() {
            continue;
        }
        let f = &mut run.repos[p.repo];
        f.locate_with_pointers += 1;
        if !p.touches.iter().any(|t| follows(t, &paths, &names)) {
            f.locate_not_followed += 1;
        }
    }
    for (r, f) in run.repos.iter_mut().enumerate() {
        if !seen[r] {
            continue;
        }
        if subagent {
            f.subagent += 1;
            f.subagent_with_beacon += used[r] as u64;
        } else {
            f.main += 1;
            f.main_with_beacon += used[r] as u64;
        }
    }
    run.any = seen.iter().any(|s| *s);
    run.beacon = used.iter().any(|u| *u);
    Ok(run)
}

/// Parses the transcripts in parallel. A file last written before the window holds no record
/// in it (a transcript is only appended to) and is not opened; a file that cannot be opened or
/// read (removed since it was listed, say) is skipped. Returns the runs, the files skipped
/// because they could not be read, and those skipped because they were last written before
/// the window.
fn parse_all(
    files: &[(PathBuf, bool)],
    repos: &[Tracked],
    since: &str,
    since_unix: i64,
) -> (Vec<Run>, u64, u64) {
    let start = std::time::UNIX_EPOCH + std::time::Duration::from_secs(since_unix.max(0) as u64);
    let parsed: Vec<Option<Option<Run>>> = files
        .par_iter()
        .map(|(path, sub)| {
            let old = std::fs::metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t < start);
            (!old).then(|| parse(path, *sub, repos, since).ok())
        })
        .collect();
    let old = parsed.iter().filter(|p| p.is_none()).count() as u64;
    let unreadable = parsed.iter().filter(|p| matches!(p, Some(None))).count() as u64;
    (
        parsed.into_iter().flatten().flatten().collect(),
        unreadable,
        old,
    )
}

// ---- the report ----

/// Writes the report and the JSON beside it, and returns the report's path and its text.
pub fn run(home: &Path, opts: &Options) -> Result<(PathBuf, String)> {
    let mut files = Vec::new();
    for dir in &opts.logs {
        crate::baseline::find_transcripts(dir, &mut files)?;
    }
    let store = Store::open_read_only(&home.join("index.db"))?;
    let repos = tracked(home, store.as_ref(), opts.repo.as_deref())?;
    let (runs, files_skipped, files_skipped_old) =
        parse_all(&files, &repos, &opts.since, opts.since_unix);

    let mut per_repo = vec![Figures::default(); repos.len()];
    for r in &runs {
        for (i, f) in r.repos.iter().enumerate() {
            per_repo[i].add(f);
        }
    }
    let mut total = Figures::default();
    for f in &per_repo {
        total.add(f);
    }
    // A run in two repos is one run in the total.
    let count = |sub: bool, beacon: bool| {
        runs.iter()
            .filter(|r| r.subagent == sub && r.any && (r.beacon || !beacon))
            .count() as u64
    };
    total.main = count(false, false);
    total.main_with_beacon = count(false, true);
    total.subagent = count(true, false);
    total.subagent_with_beacon = count(true, true);

    let mut names: Vec<(usize, &String, &Count)> = per_repo
        .iter()
        .enumerate()
        .flat_map(|(i, f)| f.names.iter().map(move |(k, c)| (i, k, c)))
        .collect();
    names.sort_by(|a, b| {
        (b.2.bytes, b.2.calls)
            .cmp(&(a.2.bytes, a.2.calls))
            .then(a.1.cmp(b.1))
    });
    names.truncate(TOP);
    let answers = locate_bytes(home, store.as_ref(), &repos, &names);
    let mut top_files: Vec<(usize, &String, &Count)> = per_repo
        .iter()
        .enumerate()
        .flat_map(|(i, f)| f.files.iter().map(move |(k, c)| (i, k, c)))
        .collect();
    top_files.sort_by(|a, b| {
        (b.2.bytes, b.2.calls)
            .cmp(&(a.2.bytes, a.2.calls))
            .then(a.1.cmp(b.1))
    });
    top_files.truncate(TOP);

    let notes = note_actions(home, &repos, opts.since_unix);
    let d = json!({
        "since": opts.since,
        "now": opts.now,
        "days": opts.days,
        "logs": opts.logs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "repo_filter": opts.repo,
        "files_parsed": runs.len(),
        "files_skipped": files_skipped,
        "files_skipped_old": files_skipped_old,
        "lines_skipped": runs.iter().map(|r| r.skipped).sum::<u64>(),
        "summary": summary(&total),
        "repos": repos.iter().zip(&per_repo).map(|(r, f)| {
            let mut v = figures_json(f);
            let o = v.as_object_mut().expect("an object");
            o.insert("name".into(), json!(r.name));
            o.insert("repo".into(), json!(r.common_dir));
            o.insert("indexed".into(), json!(r.indexed));
            o.insert("symbols".into(), json!(r.symbols.len()));
            v
        }).collect::<Vec<_>>(),
        "total": figures_json(&total),
        "top_names": names.iter().zip(answers).map(|((i, name, c), answer)| json!({
            "repo": repos[*i].name,
            "name": name,
            "definitions": repos[*i].symbols.get(name.as_str()).copied().unwrap_or(0),
            "searches": c.calls,
            "bytes": c.bytes,
            "locate_bytes": answer,
        })).collect::<Vec<_>>(),
        "top_files": top_files.iter().map(|(i, path, c)| json!({
            "repo": repos[*i].name,
            "path": path,
            "reads": c.calls,
            "bytes": c.bytes,
        })).collect::<Vec<_>>(),
        "note_actions": notes.iter().map(|(a, c)| json!({"action": a, "count": c})).collect::<Vec<_>>(),
    });
    let text = render(&d);
    if let Some(dir) = opts.out.parent() {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    }
    std::fs::write(&opts.out, &text).with_context(|| opts.out.display().to_string())?;
    std::fs::write(
        opts.out.with_extension("json"),
        serde_json::to_string_pretty(&d)?,
    )?;
    Ok((opts.out.clone(), text))
}

/// The bytes of Beacon's `locate` answer for each name, from the index opened read-only and
/// the repo's worktree that is still on disk; `None` where there is none or `locate` fails.
fn locate_bytes(
    home: &Path,
    store: Option<&Store>,
    repos: &[Tracked],
    names: &[(usize, &String, &Count)],
) -> Vec<Option<usize>> {
    let Some(store) = store else {
        return vec![None; names.len()];
    };
    let mut setups: HashMap<usize, Option<(crate::git::Checkout, Repo)>> = HashMap::new();
    names
        .iter()
        .map(|(i, name, _)| {
            let setup = setups.entry(*i).or_insert_with(|| {
                let root = repos[*i].locate_root.as_ref()?;
                let c = crate::git::discover(Path::new(root)).ok()?;
                let repo = Repo::load(home, store, &c).ok()?;
                Some((c, repo))
            });
            let (c, repo) = setup.as_ref()?;
            let q = Query {
                text: name.to_string(),
                ..Query::default()
            };
            locate(store, c, repo, &q).ok().map(|a| a.len())
        })
        .collect()
}

/// Rows of the hooks' touch log since `since` in the tracked repos whose action is not one the
/// hooks write today, counted per action. Nothing when the file, the table or the rows are
/// absent, or the table cannot be read as expected.
fn note_actions(home: &Path, repos: &[Tracked], since: i64) -> Vec<(String, u64)> {
    let read = || -> Result<Vec<(String, u64)>> {
        let Some(state) = State::open_read_only(&home.join("state.db"))? else {
            return Ok(Vec::new());
        };
        if !state.has_table("touch")? {
            return Ok(Vec::new());
        }
        let keys: HashSet<String> = repos.iter().map(|r| same_dir(&r.common_dir)).collect();
        let mut stmt = state.conn().prepare(
            "SELECT repo, action, COUNT(*) FROM touch WHERE time >= ?1 GROUP BY repo, action",
        )?;
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        for row in stmt.query_map(params![since], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })? {
            let (repo, action, c) = row?;
            let (Some(repo), Some(action)) = (repo, action) else {
                continue;
            };
            if KNOWN_ACTIONS.contains(&action.as_str()) || !keys.contains(&same_dir(&repo)) {
                continue;
            }
            *counts.entry(action).or_default() += c as u64;
        }
        Ok(counts.into_iter().collect())
    };
    read().unwrap_or_default()
}

fn count_json(c: &Count) -> Value {
    json!({"count": c.calls, "bytes": c.bytes})
}

fn figures_json(f: &Figures) -> Value {
    json!({
        "searches": count_json(&f.searches),
        "common_names": count_json(&f.common_names),
        "whole_reads": count_json(&f.whole_reads),
        "repeat_reads": count_json(&f.repeat_reads),
        "locate": {
            "calls": f.locate_calls,
            "with_pointers": f.locate_with_pointers,
            "not_followed": f.locate_not_followed,
        },
        "runs": {
            "main": f.main,
            "main_with_beacon": f.main_with_beacon,
            "subagent": f.subagent,
            "subagent_with_beacon": f.subagent_with_beacon,
        },
        "beacon_calls": f.beacon_calls,
    })
}

/// Bytes in plain words.
fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1_048_576 => format!("{:.1} MB", b as f64 / 1_048_576.0),
        b if b >= 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} bytes"),
    }
}

/// The report's opening lines: the three byte figures, largest first, then one line on use.
fn summary(t: &Figures) -> Vec<String> {
    let runs = t.main + t.subagent;
    if runs == 0 {
        return vec!["No session or subagent run in a tracked repo in this period.".into()];
    }
    let mut parts = [
        (
            t.searches,
            "searches for a name Beacon knows",
            "No search for a name Beacon knows.",
        ),
        (
            t.whole_reads,
            "whole reads of indexed code or test files over 16 KB",
            "No whole read of an indexed code or test file over 16 KB.",
        ),
        (
            t.repeat_reads,
            "repeat whole reads of a file already read whole in the same session",
            "No file was read whole twice in one session.",
        ),
    ];
    parts.sort_by_key(|(c, _, _)| std::cmp::Reverse(c.bytes));
    let mut out: Vec<String> = parts
        .iter()
        .map(|(c, what, none)| {
            if c.calls == 0 {
                none.to_string()
            } else {
                format!(
                    "{} {what} returned {} (about {} tokens).",
                    n(c.calls),
                    size(c.bytes),
                    n(c.bytes / 4)
                )
            }
        })
        .collect();
    let used = t.main_with_beacon + t.subagent_with_beacon;
    let mut last = format!(
        "{} of {} sessions and subagent runs in tracked repos called Beacon",
        n(used),
        n(runs)
    );
    if t.locate_with_pointers > 0 {
        let _ = write!(
            last,
            "; {} of {} locate answers with pointers were not followed",
            n(t.locate_not_followed),
            n(t.locate_with_pointers)
        );
    }
    last.push('.');
    out.push(last);
    out
}

/// A JSON number as `u64`; 0 when it is not one.
fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// A JSON string; "" when it is not one.
fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// The elements of a JSON array; none when it is not one.
fn rows(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// Each repo's row and then the total's, as `cells` makes them from the figures.
fn per_repo(d: &Value, cells: impl Fn(&Value) -> Vec<String>) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = rows(&d["repos"])
        .iter()
        .map(|r| {
            let mut row = vec![s(&r["name"]).to_string()];
            row.extend(cells(r));
            row
        })
        .collect();
    if out.len() > 1 {
        let mut row = vec!["Total".to_string()];
        row.extend(cells(&d["total"]));
        out.push(row);
    }
    out
}

/// The longest folder path all `paths` start with, by whole folder names, with `/`.
fn common_parent(paths: &[&str]) -> String {
    let split = |p: &str| -> Vec<String> { p.split(['/', '\\']).map(str::to_string).collect() };
    let mut common = split(paths[0]);
    for p in &paths[1..] {
        let parts = split(p);
        let same = common
            .iter()
            .zip(&parts)
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(same);
    }
    common.join("/")
}

/// The Markdown report, rendered from the figures `run` worked out.
pub fn render(d: &Value) -> String {
    let mut o = String::new();
    let list = |v: &Value| {
        rows(v)
            .iter()
            .map(|x| format!("`{}`", s(x)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(o, "# Beacon misses\n");
    let _ = writeln!(
        o,
        "- Window: {} → {} (the last {} days)",
        s(&d["since"]),
        s(&d["now"]),
        u(&d["days"])
    );
    let logs: Vec<&str> = rows(&d["logs"]).iter().map(s).collect();
    if logs.len() > 3 {
        let _ = writeln!(
            o,
            "- Logs folders: {} under `{}`",
            n(logs.len() as u64),
            common_parent(&logs)
        );
    } else {
        let _ = writeln!(o, "- Logs folders: {}", list(&d["logs"]));
    }
    let names: Vec<&str> = rows(&d["repos"]).iter().map(|r| s(&r["name"])).collect();
    let _ = writeln!(
        o,
        "- Tracked repos counted: {}",
        if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        }
    );
    let _ = writeln!(
        o,
        "- Files parsed: {}; files skipped: {} that could not be read, {} last written before the window; lines skipped: {}\n",
        n(u(&d["files_parsed"])),
        n(u(&d["files_skipped"])),
        n(u(&d["files_skipped_old"])),
        n(u(&d["lines_skipped"]))
    );
    for r in rows(&d["repos"])
        .iter()
        .filter(|r| r["indexed"] != json!(true))
    {
        let _ = writeln!(
            o,
            "{} is not in the index, so its searches and reads cannot be checked; any Beacon call in it indexes it.\n",
            s(&r["name"])
        );
    }

    let _ = writeln!(o, "## Summary\n");
    for line in rows(&d["summary"]) {
        let _ = writeln!(o, "- {}", s(line));
    }
    o.push('\n');

    let bytes_table = |o: &mut String, key: &str, what: &str| {
        table(
            o,
            &["Repo", what, "Bytes returned", "Est. tokens"],
            per_repo(d, |f| {
                let c = &f[key];
                vec![n(u(&c["count"])), n(u(&c["bytes"])), n(u(&c["bytes"]) / 4)]
            }),
        );
    };
    let _ = writeln!(o, "## 1. Searches for a name Beacon knows\n");
    let _ = writeln!(
        o,
        "A shell `grep`, `rg`, `git grep` or `ag`, or the built-in Grep, whose pattern is one plain identifier of {MIN_NAME_CHARS} or more characters that is the name of a symbol defined in at most {MAX_DEFINITIONS} places in the repo's index.\n"
    );
    bytes_table(&mut o, "searches", "Searches");
    let common = &d["total"]["common_names"];
    if u(&common["count"]) > 0 {
        let _ = writeln!(
            o,
            "{} searches for names defined in more than {MAX_DEFINITIONS} places returned {}; not counted.\n",
            n(u(&common["count"])),
            size(u(&common["bytes"]))
        );
    }
    let _ = writeln!(o, "## 2. Whole reads of large indexed files\n");
    let _ = writeln!(
        o,
        "The built-in Read without offset and limit, or `cat` of one file, of an indexed code or test file, that returned more than {} bytes.\n",
        n(LARGE_READ_BYTES)
    );
    bytes_table(&mut o, "whole_reads", "Reads");
    let _ = writeln!(o, "## 3. Repeat whole reads\n");
    let _ = writeln!(
        o,
        "The built-in Read of a whole file the same session or subagent run had already read whole, with no edit of it in between.\n"
    );
    bytes_table(&mut o, "repeat_reads", "Reads");

    let _ = writeln!(o, "## 4. Beacon answers not followed\n");
    if u(&d["total"]["locate"]["calls"]) == 0 {
        let _ = writeln!(o, "No `locate` call in the period.\n");
    } else {
        let _ = writeln!(
            o,
            "A `locate` answer with pointer lines where none of the next {FOLLOW_WINDOW} calls that touch a file (Read, a shell read or search, Edit, Beacon's `read`) touches a file it named.\n"
        );
        table(
            &mut o,
            &[
                "Repo",
                "locate calls",
                "With pointers",
                "Not followed",
                "Share",
            ],
            per_repo(d, |f| {
                let l = &f["locate"];
                vec![
                    n(u(&l["calls"])),
                    n(u(&l["with_pointers"])),
                    n(u(&l["not_followed"])),
                    pct(u(&l["not_followed"]), u(&l["with_pointers"])),
                ]
            }),
        );
    }

    let _ = writeln!(o, "## 5. Use\n");
    table(
        &mut o,
        &[
            "Repo",
            "Sessions",
            "With a Beacon call",
            "Subagent runs",
            "With a Beacon call",
            "Beacon calls by tool",
        ],
        per_repo(d, |f| {
            let r = &f["runs"];
            let calls: Vec<String> = f["beacon_calls"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| format!("{k} {}", n(u(v))))
                .collect();
            vec![
                n(u(&r["main"])),
                n(u(&r["main_with_beacon"])),
                n(u(&r["subagent"])),
                n(u(&r["subagent_with_beacon"])),
                if calls.is_empty() {
                    "-".to_string()
                } else {
                    calls.join(", ")
                },
            ]
        }),
    );

    let notes = rows(&d["note_actions"]);
    if !notes.is_empty() {
        let line: Vec<String> = notes
            .iter()
            .map(|a| format!("{} {}", s(&a["action"]), n(u(&a["count"]))))
            .collect();
        let _ = writeln!(
            o,
            "Notes the hooks gave in the period, by action: {}.\n",
            line.join(", ")
        );
    }

    let top_names = rows(&d["top_names"]);
    if !top_names.is_empty() {
        let _ = writeln!(o, "## Names searched for, by bytes returned (top {TOP})\n");
        table(
            &mut o,
            &[
                "Name",
                "Repo",
                "Definitions",
                "Searches",
                "Bytes returned",
                "Bytes of Beacon's locate answer",
            ],
            top_names
                .iter()
                .map(|t| {
                    vec![
                        format!("`{}`", s(&t["name"])),
                        s(&t["repo"]).to_string(),
                        n(u(&t["definitions"])),
                        n(u(&t["searches"])),
                        n(u(&t["bytes"])),
                        t["locate_bytes"].as_u64().map_or("-".to_string(), n),
                    ]
                })
                .collect(),
        );
    }
    let top_files = rows(&d["top_files"]);
    if !top_files.is_empty() {
        let _ = writeln!(o, "## Files read whole, by bytes returned (top {TOP})\n");
        table(
            &mut o,
            &["File", "Repo", "Reads", "Bytes returned"],
            top_files
                .iter()
                .map(|t| {
                    vec![
                        format!("`{}`", s(&t["path"])),
                        s(&t["repo"]).to_string(),
                        n(u(&t["reads"])),
                        n(u(&t["bytes"])),
                    ]
                })
                .collect(),
        );
    }
    let _ = writeln!(
        o,
        "A search for a name can be the right tool (every use of it, say), and \"not followed\" is a rule of thumb; see decision 0034."
    );
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_search_patterns() {
        assert_eq!(
            shell_search_pattern("rg -n cartTotal src"),
            Some("cartTotal")
        );
        assert_eq!(
            shell_search_pattern("grep -rn -e cartTotal ."),
            Some("cartTotal")
        );
        assert_eq!(
            shell_search_pattern("rg -g '*.ts' -w cartTotal"),
            Some("cartTotal")
        );
        assert_eq!(
            shell_search_pattern("git grep -n --regexp=foo"),
            Some("foo")
        );
        assert_eq!(shell_search_pattern("cd web && ag -- -dash"), Some("-dash"));
        assert_eq!(shell_search_pattern("/usr/bin/grep x"), Some("x"));
        assert_eq!(shell_search_pattern("git log --grep foo"), None);
        assert_eq!(shell_search_pattern("ls | grep foo"), None);
        assert_eq!(shell_search_pattern("rg -n"), None);
    }

    #[test]
    fn plain_identifiers() {
        assert_eq!(plain_identifier("cartTotal"), Some("cartTotal"));
        assert_eq!(plain_identifier("\"cart_total\""), Some("cart_total"));
        assert_eq!(plain_identifier(r"'\bCart2\b'"), Some("Cart2"));
        assert_eq!(plain_identifier("tax"), None);
        assert_eq!(plain_identifier("cart.*Total"), None);
        assert_eq!(plain_identifier(r"\bcart"), None);
        assert_eq!(plain_identifier("^cartTotal"), None);
        assert_eq!(plain_identifier("$cartTotal"), None);
        assert_eq!(plain_identifier("2cart"), None);
        assert_eq!(plain_identifier("\"cart"), None);
    }

    #[test]
    fn whole_reads() {
        let read = |v: Value| whole_read_target("Read", &v).map(str::to_string);
        assert_eq!(
            read(json!({"file_path": "/r/a.ts"})).as_deref(),
            Some("/r/a.ts")
        );
        assert_eq!(read(json!({"file_path": "/r/a.ts", "limit": 5})), None);
        assert_eq!(read(json!({"file_path": "/r/a.ts", "offset": 5})), None);
        let bash =
            |c: &str| whole_read_target("Bash", &json!({ "command": c })).map(str::to_string);
        assert_eq!(bash("cat src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(bash("cd x && cat -n 'a.ts'").as_deref(), Some("a.ts"));
        assert_eq!(bash("cat \"a b.ts\""), None);
        assert_eq!(bash("cat a.ts b.ts"), None);
        assert_eq!(bash("cat a.ts > b.ts"), None);
        assert_eq!(bash("head a.ts"), None);
    }

    #[test]
    fn common_parents() {
        assert_eq!(
            common_parent(&[r"C:\u\.claude\projects\a", "C:/u/.claude/projects/ab"]),
            "C:/u/.claude/projects"
        );
        assert_eq!(common_parent(&["/x/a", "/y/b"]), "");
    }

    #[test]
    fn absolute_paths() {
        assert_eq!(absolute("d:/r", "src/a.ts"), "d:/r/src/a.ts");
        assert_eq!(absolute("d:/r", "./src/A.ts"), "d:/r/src/a.ts");
        assert_eq!(absolute("d:/r", r"D:\R\x.ts"), "d:/r/x.ts");
        assert_eq!(absolute("d:/r", "/d/r/x.ts"), "d:/r/x.ts");
        assert_eq!(absolute("/home/u/r", "/d/r/x.ts"), "/d/r/x.ts");
    }

    #[test]
    fn result_sizes_are_counted_on_the_raw_text() {
        for text in [
            "",
            "plain",
            "a\nb\t\"q\" \\ /",
            "\u{e9}\u{4e2d}\u{1f600} \u{7f}\u{80}\u{7ff}\u{800}\u{ffff}",
        ] {
            // Escaped (`é`, `😀`) and as raw UTF-8.
            let escaped: String = text.encode_utf16().map(|u| format!("\\u{u:04x}")).collect();
            for literal in [json!(text).to_string(), format!("\"{escaped}\"")] {
                assert_eq!(string_bytes(&literal), text.len() as u64, "{literal}");
            }
        }
        fn raw(s: &str) -> &RawValue {
            serde_json::from_str(s).unwrap()
        }
        assert_eq!(result_bytes(Some(raw(r#""a\nb""#))), 3);
        assert_eq!(
            result_bytes(Some(raw(
                r#"[{"type":"text","text":"abc"},{"type":"image"},5,{"type":"text","text":"de"}]"#
            ))),
            5
        );
        assert_eq!(result_bytes(Some(raw("7"))), 0);
        assert_eq!(result_bytes(None), 0);
        assert_eq!(
            result_text(Some(raw(
                r#"[{"type":"text","text":"a"},{"type":"text","text":"b"}]"#
            ))),
            "a\nb"
        );
    }

    #[test]
    fn a_line_is_read_without_copying_the_result() {
        let big = "x\\n".repeat(100_000);
        let line = format!(
            r#"{{"type":"user","cwd":"/r","toolUseResult":{{"stdout":"{big}"}},"message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":"{big}"}}]}}}}"#
        );
        let buf = line.as_bytes();
        let v: Line = serde_json::from_slice(buf).unwrap();
        let blocks = message_blocks(v.message);
        let content = blocks[0].content.unwrap();
        // The result is a slice of the line, not a copy of its text.
        assert!(buf.as_ptr_range().contains(&content.get().as_ptr()));
        assert_eq!(result_bytes(Some(content)), 200_000);
        assert_eq!(string(blocks[0].tool_use_id).as_deref(), Some("t1"));
    }

    #[test]
    fn unreadable_and_old_files_are_skipped_and_counted() {
        let dir = std::env::temp_dir().join(format!("beacon-misses-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let line = "{\"type\":\"user\",\"timestamp\":\"2026-11-16T00:00:00.000Z\"}\n";
        let (good, old) = (dir.join("good.jsonl"), dir.join("old.jsonl"));
        std::fs::write(&good, line).unwrap();
        std::fs::write(&old, line).unwrap();
        let day = std::time::Duration::from_secs(86_400);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - 2 * day)
            .unwrap();
        let since = std::time::SystemTime::now() - day;
        let since_unix = since
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // Listed, then removed before it was opened.
        let gone = dir.join("gone.jsonl");
        let files = vec![(good, false), (gone, false), (old, false)];
        let (runs, unreadable, old) = parse_all(&files, &[], "", since_unix);
        assert_eq!((runs.len(), unreadable, old), (1, 1, 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn follow_check() {
        let (paths, names) = answer_of(
            "modules: web\nsrc/a.ts:1-3  function cartTotal(items: number[])  [abc1234]\n\
             src/c.ts:4-9  Cart.total(): number  # The sum.  [abc1234]\nnot a pointer",
        );
        assert_eq!(paths, vec!["src/a.ts", "src/c.ts"]);
        for name in ["carttotal", "cart.total", "total"] {
            assert!(names.contains(name), "{name}: {names:?}");
        }
        for word in ["src", "ts", "items", "number", "sum", "abc1234"] {
            assert!(!names.contains(word), "{word}: {names:?}");
        }
        let text = |s: &str| Touch::Text(s.to_string());
        assert!(follows(&text("d:/r/src/a.ts"), &paths, &names));
        assert!(follows(&text("sed -n 1,3p src/a.ts"), &paths, &names));
        assert!(!follows(&text("d:/r/src/b.ts"), &paths, &names));
        assert!(!follows(&text("d:/r/legacy-src/a.tsx"), &paths, &names));
        assert!(!follows(&text("cat src/a.ts.bak"), &paths, &names));
        let targets = |t: &[&str]| Touch::Targets(t.iter().map(|s| s.to_string()).collect());
        assert!(follows(&targets(&["carttotal"]), &paths, &names));
        assert!(follows(&targets(&["cart.total"]), &paths, &names));
        assert!(follows(&targets(&["src/a.ts#carttotal"]), &paths, &names));
        assert!(follows(&targets(&["src/c.ts:4-9"]), &paths, &names));
        assert!(!follows(&targets(&["other"]), &paths, &names));
        assert!(!follows(&targets(&["src/other.ts"]), &paths, &names));
        assert!(!follows(&targets(&["src/b.ts#carttotal"]), &paths, &names));
        assert!(!follows(&targets(&["items"]), &paths, &names));
    }
}
