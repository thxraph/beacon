//! `beacon misses`: from Claude Code's session logs, the repo list and the index, what sessions
//! in tracked repos did around Beacon: searches for a name the index knows, whole reads of large
//! indexed files, repeat whole reads, `locate` answers not followed, and how much Beacon was used.
//! Reads the logs, `repos.toml`, `index.db` and `state.db` (both read-only); writes only the
//! report and its JSON, besides the side files SQLite makes when it opens a database with no
//! daemon running. See docs/benchmark.md#misses and decision 0034.

use crate::filekind::{FileKind, classify};
use crate::locate::{Query, locate};
use crate::profile::{Repo, same_dir};
use crate::report::{n, pct, rows, s, size, table, u};
use crate::state::State;
use crate::store::Store;
use crate::transcript::{self, Category, Count, inside, norm};
use anyhow::{Result, bail};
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

pub use crate::rules::{LARGE_READ_BYTES, MAX_DEFINITIONS, MIN_NAME_CHARS};
/// The file-touching calls after a `locate` that may follow its answer (rule 4).
pub const FOLLOW_WINDOW: usize = 5;
/// Entries in each top list.
const TOP: usize = 20;
/// The actions the hooks write today; any other action in the touch log is a note action.
const KNOWN_ACTIONS: &[&str] = &["start", "read", "search", "edit", "shell", "test"];
/// The prefix of Beacon's tools in a transcript.
const BEACON: &str = "mcp__beacon__";
/// What a search or read by a built-in or shell tool was (table 6, decision 0064): each class's
/// key in the JSON and its row in the report, in order. Together they hold every such call.
pub const CLASSES: &[(&str, &str)] = &[
    ("name_known", "Search for a name Beacon knows"),
    ("name_common", "Search for a name defined in more places"),
    ("name_other", "Search for a plain word no symbol is named"),
    ("pattern", "Other text search"),
    ("files", "Search for files by name"),
    (
        "whole_large",
        "Whole read of an indexed code or test file, large",
    ),
    (
        "whole_small",
        "Whole read of an indexed code or test file, small",
    ),
    ("ranged", "Ranged read of an indexed code or test file"),
    ("doc", "Read of a Markdown file"),
    ("other_file", "Read of another file"),
    ("other", "Read of no one file"),
];
/// The shell commands a search for files by name starts with (`transcript`'s search words that
/// do not search inside files).
const FILE_SEARCHES: &[&str] = &["find", "fd", "ls", "get-childitem"];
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
    /// The Markdown report; the JSON goes beside it with the extension `json`. The ranking
    /// score (`ranking::run`) writes no file and does not read it.
    pub out: PathBuf,
}

/// The file in the Beacon home where the session-start hook keeps the logs roots it saw that
/// are not `~/.claude/projects` (decision 0077): one absolute path per line, with `/`.
pub(crate) const LOGS_ROOTS: &str = "logs-roots.txt";

/// The text of `<home>/logs-roots.txt`, invalid UTF-8 replaced (audit 40 F2): empty when there
/// is no file, `None` when it cannot be read or holds more than `max` bytes.
pub(crate) fn roots_text(home: &Path, max: u64) -> Option<String> {
    use std::io::Read;
    let mut file = match File::open(home.join(LOGS_ROOTS)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(String::new()),
        Err(_) => return None,
    };
    if file.metadata().ok()?.len() > max {
        return None;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The roots that `text`, the file's text, holds, in its order, duplicates kept: each line
/// trimmed, and only an absolute path whose last folder is named `projects` (a line cut short
/// or edited by hand into anything else is left out).
pub(crate) fn roots_in(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute()
                && p.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("projects"))
        })
        .collect()
}

/// Claude Code's logs root when `CLAUDE_CONFIG_DIR` is unset, `~/.claude/projects` (`~` as
/// `home::user_dir` gives it, so the daemon's tests read their own logs): always read, never
/// written to `logs-roots.txt`.
pub(crate) fn default_root() -> Result<PathBuf> {
    Ok(crate::home::user_dir()?.join(".claude").join("projects"))
}

/// Every logs folder of Claude Code, one per project: the folders under `~/.claude/projects/`,
/// then those under each logs root the session-start hook remembered in `home` that can still
/// be read (decision 0077), each root once and its folders sorted.
pub fn default_logs(home: &Path) -> Result<Vec<PathBuf>> {
    let remembered = roots_in(&roots_text(home, u64::MAX).unwrap_or_default());
    logs_under(&default_root()?, &remembered)
}

/// The folders under `projects` and under each of `remembered` that is not the same folder as
/// one before it (on disk when it exists, so another spelling or a link to it is the same,
/// else by `home::path_key`), the first spelling kept. An error only when no root can be read:
/// `projects`' own.
fn logs_under(projects: &Path, remembered: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let identity = |p: &Path| {
        crate::home::path_key(&std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
    };
    let mut seen = HashSet::new();
    let roots: Vec<&Path> = std::iter::once(projects)
        .chain(remembered.iter().map(PathBuf::as_path))
        .filter(|r| seen.insert(identity(r)))
        .collect();
    let mut dirs = Vec::new();
    let mut error = None;
    let mut read = false;
    for (i, root) in roots.iter().enumerate() {
        match std::fs::read_dir(root) {
            Ok(entries) => {
                read = true;
                let mut under: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                under.sort();
                dirs.extend(under);
            }
            Err(e) if i == 0 => {
                error = Some(
                    anyhow::Error::new(e)
                        .context(format!("cannot read logs folder {}", root.display())),
                )
            }
            Err(_) => (),
        }
    }
    match error {
        Some(e) if !read => Err(e),
        _ => Ok(dirs),
    }
}

// ---- the tracked repos ----

/// A repo listed and active in the repo list, with what the index knows of it.
pub(crate) struct Tracked {
    pub(crate) name: String,
    pub(crate) common_dir: String,
    /// The main folder, the index's worktree roots and the linked worktrees git records, in
    /// `norm` form. A session in any of them, existing or not, is in the repo.
    pub(crate) roots: Vec<String>,
    /// The worktrees the index synced that are still on disk, the main one first: where a
    /// name's definitions are counted and (the first) where `locate` answers from.
    pub(crate) synced: Vec<(i64, String)>,
    /// Whether the index holds a worktree of the repo.
    indexed: bool,
    /// The repo's indexed code and test files, `norm` form to the path as stored.
    files: HashMap<String, String>,
    /// Every indexed file of the repo's worktrees, of any kind, in `norm` form: the files a
    /// `locate` answer could name.
    known: HashSet<String>,
}

impl Tracked {
    /// The longest root holding the absolute `path` (in `norm` form), or equal to it.
    pub(crate) fn root_of(&self, path: &str) -> Option<&str> {
        self.roots
            .iter()
            .filter(|r| inside(path, r))
            .max_by_key(|r| r.len())
            .map(String::as_str)
    }

    /// The absolute `path` (in `norm` form) after the longest root holding it.
    fn split<'a>(&self, path: &'a str) -> Option<&'a str> {
        let root = self.root_of(path)?;
        path.get(root.len() + 1..)
    }

    /// The indexed code or test file at the absolute `path` (in `norm` form), as stored.
    fn indexed_file(&self, path: &str) -> Option<&str> {
        self.files.get(self.split(path)?).map(String::as_str)
    }

    /// The indexed file of any kind at the absolute `path` (in `norm` form), repo-relative in
    /// `norm` form.
    fn known_file(&self, path: &str) -> Option<String> {
        let rel = self.split(path)?;
        self.known.contains(rel).then(|| rel.to_string())
    }

    /// The indexed file at the absolute `path` (in `norm` form, `.` and `..` resolved here) for a
    /// call made in `cwd` (as the log wrote it), repo-relative in `norm` form: by the repo's
    /// roots; else, when `cwd` no longer exists, relative to one of its folders below the
    /// longest root that no longer exist either, the shallowest first. A worktree inside the
    /// main folder that was removed since is in neither git's records nor the index's, so its
    /// files fall under the main folder (`.claude/worktrees/x/src/a.rs`); `git worktree remove`
    /// deletes the whole worktree folder, so the shallowest gone folder is the root it lost.
    /// Folders still on disk (`.claude`, `.claude/worktrees`) are never taken as roots.
    fn file_at(&self, path: &str, cwd: &str) -> Option<String> {
        let path = crate::rules::lexical(path);
        if let Some(f) = self.known_file(&path) {
            return Some(f);
        }
        if Path::new(cwd).is_dir() {
            return None;
        }
        // The folders as written, for the disk; `norm` form to compare.
        let cwd = crate::rules::lexical(cwd);
        let floor = self.root_of(&norm(&cwd)).map_or(0, str::len);
        let mut bases = Vec::new();
        let mut base = cwd.as_str();
        while base.len() > floor {
            if !Path::new(base).is_dir() {
                bases.push(norm(base));
            }
            base = &base[..base.rfind('/')?];
        }
        bases.iter().rev().find_map(|b| {
            let rel = path.get(b.len() + 1..).filter(|_| inside(&path, b))?;
            self.known.contains(rel).then(|| rel.to_string())
        })
    }
}

/// The repos listed and not paused, or with `filter` only the one it names (by name, common
/// dir or main folder).
pub(crate) fn tracked(
    home: &Path,
    store: Option<&Store>,
    filter: Option<&str>,
) -> Result<Vec<Tracked>> {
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
        let is_main = |r: &str| main.as_deref().is_some_and(|m| same_dir(m) == same_dir(r));
        let mut synced: Vec<(i64, String)> = mine
            .iter()
            .filter(|w| Path::new(&w.1).is_dir())
            .map(|w| (w.0, w.1.clone()))
            .collect();
        synced.sort_by_key(|w| !is_main(&w.1));
        let mut files = HashMap::new();
        let mut known = HashSet::new();
        if let Some(s) = store {
            for (id, _, _) in &mine {
                let mut stmt = s.conn.prepare_cached(
                    "SELECT DISTINCT v.path FROM view v JOIN blob b ON b.hash = v.hash
                     WHERE v.worktree_id = ?1 AND b.state = ?2",
                )?;
                for path in stmt.query_map(params![id, crate::store::INDEXED], |r| {
                    r.get::<_, String>(0)
                })? {
                    let path = path?;
                    known.insert(norm(&path));
                    if matches!(classify(&path), FileKind::Code | FileKind::Test) {
                        files.insert(norm(&path), path);
                    }
                }
            }
        }
        out.push(Tracked {
            name,
            common_dir,
            roots,
            synced,
            indexed: !mine.is_empty(),
            files,
            known,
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
        if let Some(root) = r.root_of(cwd)
            && best.is_none_or(|(_, len)| root.len() > len)
        {
            best = Some((i, root.len()));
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
    /// Per name a search looked for: searches and bytes returned. After `resolve`, only the
    /// names Beacon knows, defined in at most `MAX_DEFINITIONS` places.
    names: HashMap<String, Count>,
    /// Per indexed file read whole over the size: reads and bytes.
    files: HashMap<String, Count>,
    /// Every search and read by a built-in or shell tool, by its class (`CLASSES`), each with
    /// the bytes its result returned. Searches for a plain name wait in `name_calls` until
    /// `resolve` knows the name's definitions.
    calls: BTreeMap<&'static str, Count>,
    /// Per plain name a search looked for: every such search and the bytes its whole result
    /// returned (a command after it or a pipe included), for `calls`.
    name_calls: HashMap<String, Count>,
    /// Per file touched next after a batch of `locate` answers none of which ranked it first
    /// (decision 0081), in `norm` form: how often, and the best place an answer gave it (none:
    /// never named).
    missed: HashMap<String, (u64, Option<usize>)>,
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
        for (k, v) in &o.calls {
            add_count(self.calls.entry(*k).or_default(), v);
        }
        for (k, v) in &o.name_calls {
            add_count(self.name_calls.entry(k.clone()).or_default(), v);
        }
        for (k, (n, rank)) in &o.missed {
            let m = self.missed.entry(k.clone()).or_default();
            m.0 += n;
            m.1 = best([m.1, *rank].into_iter());
        }
    }
}

/// One transcript's figures per tracked repo; `any` and `beacon` say whether it was in a
/// tracked repo in the window at all, and called Beacon there.
pub(crate) struct Run {
    subagent: bool,
    repos: Vec<Figures>,
    any: bool,
    beacon: bool,
    pub(crate) skipped: u64,
    /// The `locate` calls in tracked repos in the window, in call order, for the ranking score.
    pub(crate) located: Vec<Located>,
}

/// A `locate` call in a tracked repo in the window, as the ranking score reads it.
pub(crate) struct Located {
    pub(crate) repo: usize,
    /// The record's folder, as the log wrote it.
    pub(crate) cwd: String,
    /// The call's input: `query`, `kind`, `module`, `budget`.
    pub(crate) input: Value,
    /// The call failed, or the log holds no answer for it.
    pub(crate) failed: bool,
    /// The files the logged answer named, in order, each once, lower case.
    pub(crate) logged: Vec<String>,
    /// The file the session touched next, repo-relative in `norm` form: the first file the
    /// index holds that one of the next `FOLLOW_WINDOW` file-touching calls after the call's
    /// assistant message names. The same for every call of a batch.
    pub(crate) next: Option<String>,
    /// The tool call after the call's batch was a `locate` in another assistant message. The
    /// same for every call of a batch.
    pub(crate) repeated: bool,
    /// The place in `Run::located` of the first call of the call's batch: the `locate` calls
    /// one after another in one assistant message (parallel tool uses). A call alone in its
    /// message is a batch of one.
    pub(crate) batch: usize,
}

/// A counted call, waiting for its result.
struct Mark {
    repo: usize,
    search: Option<String>,
    /// The indexed file it reads whole, counted if the result is large.
    whole: Option<String>,
    /// Its entry in the pending `locate` calls.
    locate: Option<usize>,
    /// What it was, when it is a search or a read (table 6).
    class: Option<Class>,
}

/// What a search or read by a built-in or shell tool was, for `Figures::calls`.
enum Class {
    /// One of `CLASSES`.
    Fixed(&'static str),
    /// A search for this plain name: `resolve` classes it by its definitions.
    Name(String),
    /// A whole read of an indexed code or test file: large or small by the bytes it returned.
    Whole,
}

/// What a call made in `cwd` (as the log wrote it) in `repo` was, when it is a search or a read as
/// the baseline classes calls (`transcript::category`): a search for files by name (`Glob`,
/// `find`, `fd`, `ls`, `Get-ChildItem`), a search for one plain name (`rules::search`), another
/// text search; a read of one file (`rules::file_read`: the built-in `Read`, `cat`, `head`,
/// `tail`, `sed -n`, `Get-Content`, after `cd`-like and assignment segments) by the file it
/// reads, found as the follow check finds the file touched next (also in a worktree removed
/// since), and whether it reads it whole; or a read of no one file (several files, another pipe,
/// `bat`, `less`). `None` for any other call.
fn class_of(tool: &str, input: &Value, cwd: &str, repo: &Tracked) -> Option<Class> {
    match transcript::category(tool, input) {
        Category::Search => {
            let files = match tool {
                "Glob" => true,
                "Bash" | "PowerShell" => {
                    let words = transcript::first_stage(input["command"].as_str().unwrap_or(""));
                    let lead = transcript::leading(&words);
                    FILE_SEARCHES.contains(&lead.strip_suffix(".exe").unwrap_or(&lead))
                }
                _ => false,
            };
            Some(match (files, crate::rules::search(tool, input)) {
                (true, _) => Class::Fixed("files"),
                (false, Some(s)) => Class::Name(s.name.to_string()),
                (false, None) => Class::Fixed("pattern"),
            })
        }
        Category::Read => {
            let Some(read) = crate::rules::file_read(tool, input) else {
                return Some(Class::Fixed("other"));
            };
            let indexed = read_at(&read, cwd).is_some_and(|path| {
                // A file of a worktree removed since, from the folder the call ran in or the
                // file's own folder (`file_at`).
                let rel = repo
                    .file_at(&norm(&path), cwd)
                    .or_else(|| repo.file_at(&norm(&path), path.rsplit_once('/')?.0));
                rel.is_some_and(|r| repo.files.contains_key(&r))
            });
            Some(match (indexed, read.lines) {
                (true, crate::rules::Lines::Whole) => Class::Whole,
                (true, _) => Class::Fixed("ranged"),
                (false, _) if classify(&read.path) == FileKind::Docs => Class::Fixed("doc"),
                (false, _) => Class::Fixed("other_file"),
            })
        }
        _ => None,
    }
}

/// The absolute path of the file `read` reads, from `cwd` and the folders its `cd`s moved to;
/// `None` when one of them starts at `~` (the log does not say where `~` was).
fn read_at(read: &crate::rules::FileRead, cwd: &str) -> Option<String> {
    if read
        .cd
        .iter()
        .chain([&read.path])
        .any(|p| p.starts_with('~'))
    {
        return None;
    }
    let at = |base: &str, p: &str| crate::rules::lexical(&crate::rules::absolute(base, p));
    let base = read.cd.iter().fold(cwd.to_string(), |b, d| at(&b, d));
    Some(at(&base, &read.path))
}

/// What a file-touching call touches, for rule 4.
#[derive(Clone)]
enum Touch {
    /// A path or a command line, lower case with `/`.
    Text(String),
    /// The targets of Beacon's `read`, lower case.
    Targets(Vec<String>),
}

/// A `locate` call, its answer's pointer lines (once it arrived) and the file-touching calls
/// after its assistant message, each with the folder it ran in.
struct Pending {
    repo: usize,
    cwd: String,
    input: Value,
    /// Each pointer line's file and names, as `pointer_lines` reads them.
    answer: Option<Vec<(String, Vec<String>)>>,
    failed: bool,
    touches: Vec<(Touch, String)>,
    repeated: bool,
    /// The assistant message the call was in: its `message.id`, else the log line.
    message: String,
    /// The index in the pending calls of its batch's first call.
    batch: usize,
    /// The touches kept: `FOLLOW_WINDOW`, or the batch's size when larger.
    window: usize,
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
/// that is a name in its pointer lines (`lines`; for a qualified name, [`qualified_line`]).
fn follows(
    t: &Touch,
    paths: &[String],
    names: &HashSet<String>,
    lines: &[(String, Vec<String>)],
) -> bool {
    let named = |s: &str| paths.iter().any(|p| names_path(s, p));
    match t {
        Touch::Text(s) => named(s),
        Touch::Targets(ts) => ts.iter().any(|t| {
            if let Some(q) = qualified_target(t, |p| paths.iter().any(|q| q == p)) {
                return qualified_line(&q, lines).is_some();
            }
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

/// A `read` target that names a symbol by a qualified name (decision 0076), lower case.
struct QualifiedTarget {
    /// As the names of pointer lines hold it: `parent.name`, or `name` without a parent.
    key: String,
    parent: Option<String>,
    name: String,
    /// The target as written (`log::info`).
    written: String,
}

/// The target `t` as a qualified name (`Cart::total`, `Cart#total`, `Cart->total`,
/// `Cart.total`, `util::parse_it`, `log::info`). `None` for a pointer, `path:N`, a target holding
/// `/` or `\` (a path, as `read` takes it), one that is a file or whose part before `#` is
/// (`is_file`), and a word that is no qualified name.
fn qualified_target(t: &str, is_file: impl Fn(&str) -> bool) -> Option<QualifiedTarget> {
    let t = t.trim();
    let single_colon = t.replace("::", "").contains(':');
    if t.contains(['/', '\\']) || single_colon || crate::pointer::parse(t).is_ok() {
        return None;
    }
    if is_file(t) || is_file(t.split('#').next().unwrap_or(t)) {
        return None;
    }
    let q = crate::locate::qualified(t)?;
    let key = match q.parent {
        Some(p) => format!("{p}.{}", q.name),
        None => q.name.to_string(),
    };
    Some(QualifiedTarget {
        key: key.to_lowercase(),
        parent: q.parent.map(str::to_lowercase),
        name: q.name.to_lowercase(),
        written: t.to_lowercase(),
    })
}

/// The file of the first pointer line a qualified `read` target names: one whose names hold
/// `parent.name`; else one whose signature starts with the target as written (`log::info(`), or
/// whose names hold `name` and whose file's module is the parent (`util::parse_it` over
/// `src/util.rs`; `read::module_name`), as `read` finds them (audit 39 N2).
fn qualified_line<'l>(q: &QualifiedTarget, lines: &'l [(String, Vec<String>)]) -> Option<&'l str> {
    let holds = |names: &[String], n: &str| names.iter().any(|x| x == n);
    lines
        .iter()
        .find(|(_, names)| holds(names, &q.key))
        .or_else(|| {
            lines.iter().find(|(path, names)| {
                holds(names, &q.written)
                    || q.parent.as_deref().is_some_and(|p| {
                        holds(names, &q.name) && crate::read::module_name(path) == Some(p)
                    })
            })
        })
        .map(|(path, _)| path.as_str())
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

/// The files an answer's pointer lines name (lower case) and the names in them: the words of
/// each signature before its parameters, type or value (`function cartTotal`, `Cart.total` and
/// `total`), lower case; not the path, the parameters, the doc or the hash.
fn split_answer(lines: &[(String, Vec<String>)]) -> (Vec<String>, HashSet<String>) {
    let paths = lines.iter().map(|(p, _)| p.clone()).collect();
    let names = lines.iter().flat_map(|(_, n)| n.iter().cloned()).collect();
    (paths, names)
}

/// Each pointer line of an answer, in order: its file (lower case) and the names in it, with
/// the signature before its `(` when that holds no whitespace (`log::info`), so a `read` of the
/// name as written follows it.
pub(crate) fn pointer_lines(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(p) = crate::pointer::parse(line) else {
            continue;
        };
        let mut names = Vec::new();
        let body = line.trim().split("  ").nth(1).unwrap_or("");
        if !body.starts_with(['[', '#']) {
            let head = body.split(['(', '<', '=', ':', '{']).next().unwrap_or("");
            for w in head
                .split(|c: char| !(c.is_alphanumeric() || "_$.".contains(c)))
                .filter(|w| !w.is_empty())
            {
                let w = w.to_lowercase();
                names.extend(w.split('.').filter(|p| !p.is_empty()).map(str::to_string));
                names.push(w);
            }
            if let Some((sig, _)) = body.split_once('(') {
                let sig = sig.trim().to_lowercase();
                if !sig.is_empty() && !sig.contains(char::is_whitespace) && !names.contains(&sig) {
                    names.push(sig);
                }
            }
        }
        out.push((p.path.to_lowercase(), names));
    }
    out
}

/// The 1-based place of `file` among an answer's files.
pub(crate) fn rank(files: &[String], file: &str) -> Option<usize> {
    files.iter().position(|f| f == file).map(|i| i + 1)
}

/// The best of a batch's ranks: the smallest, `None` when no answer holds the file.
pub(crate) fn best(ranks: impl Iterator<Item = Option<usize>>) -> Option<usize> {
    ranks.flatten().min()
}

/// The files an answer's pointer lines name, in order, each once.
pub(crate) fn ranked_files(lines: &[(String, Vec<String>)]) -> Vec<String> {
    let mut seen = HashSet::new();
    lines
        .iter()
        .filter(|(p, _)| seen.insert(p.as_str()))
        .map(|(p, _)| p.clone())
        .collect()
}

/// The first file the index holds that a touch names, repo-relative in `norm` form: the path of
/// a Read or Edit; else, in a shell command line, the first argument of the command that counts
/// that is such a file (taken from the folder its `cd` segments move to; a command line that
/// moves to `~`, or an argument under it, names no file, since the log does not say where home
/// was); else, for Beacon's `read`, the first target whose path is such a file, or that is a
/// name in a pointer line of the answer (`lines`), that line's file. `cwd` is the folder the
/// touching call ran in, as the log wrote it.
fn touched_file(
    t: &Touch,
    cwd: &str,
    repo: &Tracked,
    lines: &[(String, Vec<String>)],
) -> Option<String> {
    match t {
        Touch::Text(s) => repo.file_at(s, cwd).or_else(|| {
            let (cd, args) = crate::rules::shell_args(s);
            if cd.iter().any(|d| d.starts_with('~')) {
                return None;
            }
            let base = cd.iter().fold(norm(cwd), |b, d| {
                crate::rules::lexical(&crate::rules::absolute(&b, d))
            });
            args.iter()
                .filter(|a| !a.starts_with(['-', '~']))
                .find_map(|a| repo.file_at(&crate::rules::absolute(&base, a), cwd))
        }),
        Touch::Targets(ts) => ts.iter().find_map(|t| {
            if let Some(q) = qualified_target(t, |p| repo.known.contains(p)) {
                return qualified_line(&q, lines).map(str::to_string);
            }
            let t = t.replace('\\', "/");
            if t.contains(['/', ':', '#']) || repo.known.contains(&t) {
                let path = t.split('#').next().unwrap_or("");
                let path = crate::pointer::parse(path)
                    .map(|p| p.path)
                    .unwrap_or_else(|_| crate::pointer::normalize(path));
                if repo.known.contains(&path) {
                    Some(path)
                } else {
                    repo.file_at(&norm(&path), cwd)
                }
            } else {
                lines
                    .iter()
                    .find(|(_, names)| names.contains(&t))
                    .map(|(p, _)| p.clone())
            }
        }),
    }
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
    subtype: Option<&'a RawValue>,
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
    id: Option<&'a RawValue>,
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
    #[serde(borrow)]
    is_error: Option<&'a RawValue>,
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

/// A record's `message.id` and the blocks of its `message.content`, from one parse. Claude Code
/// writes each tool use of one assistant message on a line of its own, all with the message's
/// id.
fn message_blocks(message: Option<&RawValue>) -> (Option<String>, Vec<Block<'_>>) {
    let Some(m) = message.and_then(|m| serde_json::from_str::<Message>(m.get()).ok()) else {
        return (None, Vec::new());
    };
    (string(m.id), blocks(m.content))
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

/// Whether a built-in `Read`'s result is the file's text: not an error (the read gate's deny is
/// one), and starting with a line as `Read` numbers it (spaces, the number, then a tab or `→`).
/// An image or a PDF (no text), an empty file (a warning) and the note that a file has not
/// changed since it was read are not.
fn returned_text(res: &Block) -> bool {
    if res.is_error.is_some_and(|e| e.get() == "true") {
        return false;
    }
    // The text starts with the string content, else with the first `text` block's text (as
    // `result_text` joins them).
    let literal = match res.content {
        Some(c) if c.get().starts_with('"') => Some(c),
        _ => blocks(res.content)
            .iter()
            .filter(|b| b.is("text"))
            .find_map(|b| b.text.filter(|t| t.get().starts_with('"'))),
    };
    literal.is_some_and(|l| numbered(l.get()))
}

/// Whether a tool result is the read gate's deny (decision 0048): an error whose text says the
/// read was held back. The hook asks the gate only about files over `LARGE_READ_BYTES`.
fn held_back(res: &Block) -> bool {
    res.is_error.is_some_and(|e| e.get() == "true")
        && result_text(res.content).contains("held back")
}

/// Whether the text of a JSON string literal starts with spaces, at least one digit, then a tab
/// or `→`, decoded only as far as that start, so a whole file's text is not copied.
fn numbered(literal: &str) -> bool {
    let mut rest = &literal[1..];
    let chars = std::iter::from_fn(|| {
        let c = rest.chars().next()?;
        let (c, len) = match (c, rest.as_bytes().get(1)) {
            ('\\', Some(b'u')) => (
                char::from_u32(u32::from_str_radix(rest.get(2..6)?, 16).ok()?)?,
                6,
            ),
            ('\\', Some(b't')) => ('\t', 2),
            // Any other escape is none of the characters looked for.
            ('\\', _) => ('\\', 2),
            _ => (c, c.len_utf8()),
        };
        rest = rest.get(len..)?;
        Some(c)
    });
    let mut chars = chars.skip_while(|&c| c == ' ').peekable();
    let mut digits = 0;
    while chars.next_if(char::is_ascii_digit).is_some() {
        digits += 1;
    }
    digits > 0 && matches!(chars.next(), Some('\t' | '→'))
}

/// Reads one transcript line by line.
fn parse(path: &Path, subagent: bool, repos: &[Tracked], since: &str) -> Result<Run> {
    let mut run = Run {
        subagent,
        repos: vec![Figures::default(); repos.len()],
        any: false,
        beacon: false,
        skipped: 0,
        located: Vec::new(),
    };
    let mut seen = vec![false; repos.len()];
    let mut used = vec![false; repos.len()];
    let mut marks: HashMap<String, Mark> = HashMap::new();
    let mut history = HashMap::new();
    // Rule 3: the file each whole built-in `Read` waiting for its result reads, by call id, and
    // the files whose text a whole `Read` returned since their last edit and the last compaction.
    let mut whole_reads: HashMap<String, String> = HashMap::new();
    let mut returned: HashSet<String> = HashSet::new();
    let mut pending: Vec<Pending> = Vec::new();
    let mut places: HashMap<String, Option<usize>> = HashMap::new();
    // The `locate` call the previous tool call was, for the repeats.
    let mut last_locate: Option<usize> = None;

    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    let mut line_no = 0usize;
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        line_no += 1;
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
        // A compaction takes the files' text out of the agent's context: a whole read after it
        // is no repeat, as the read gate forgets on `compact` (decision 0048).
        if kind == "system" && string(v.subtype).as_deref() == Some("compact_boundary") {
            returned.clear();
        }
        if !matches!(kind.as_str(), "assistant" | "user") {
            continue;
        }
        let raw_cwd = string(v.cwd).unwrap_or_default();
        let cwd = norm(&raw_cwd);
        let repo = *places
            .entry(cwd.clone())
            .or_insert_with(|| repo_of(repos, &cwd));
        let here = repo.filter(|_| string(v.timestamp).unwrap_or_default().as_str() >= since);
        if let Some(r) = here {
            seen[r] = true;
        }
        let (message_id, content) = message_blocks(v.message);
        if kind == "user" {
            for res in content.iter().filter(|b| b.is("tool_result")) {
                let Some(id) = string(res.tool_use_id) else {
                    continue;
                };
                // A repeat when the file's text comes back and an earlier whole read returned it
                // too: not after a deny, an error or an image (decision 0034, 2026-11-30).
                let repeat = whole_reads
                    .remove(&id)
                    .is_some_and(|file| returned_text(res) && !returned.insert(file));
                let Some(m) = marks.remove(&id) else {
                    continue;
                };
                let bytes = result_bytes(res.content);
                let f = &mut run.repos[m.repo];
                if let Some(name) = &m.search {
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
                if repeat {
                    f.repeat_reads.calls += 1;
                    f.repeat_reads.bytes += bytes;
                }
                match m.class {
                    Some(Class::Fixed(k)) => f.calls.entry(k).or_default().bytes += bytes,
                    Some(Class::Name(name)) => f.name_calls.entry(name).or_default().bytes += bytes,
                    Some(Class::Whole) if bytes > LARGE_READ_BYTES || held_back(res) => {
                        f.calls.entry("whole_small").or_default().calls -= 1;
                        let large = f.calls.entry("whole_large").or_default();
                        large.calls += 1;
                        large.bytes += bytes;
                    }
                    Some(Class::Whole) => f.calls.entry("whole_small").or_default().bytes += bytes,
                    None => {}
                }
                if let Some(i) = m.locate {
                    pending[i].answer = Some(pointer_lines(&result_text(res.content)));
                    pending[i].failed = res.is_error.is_some_and(|e| e.get() == "true");
                }
            }
            continue;
        }
        let message = message_id.unwrap_or_else(|| format!("line {line_no}"));
        for block in content.iter().filter(|b| b.is("tool_use")) {
            let input: Value = block
                .input
                .and_then(|i| serde_json::from_str(i.get()).ok())
                .unwrap_or(Value::Null);
            let use_ = json!({"name": string(block.name), "input": input});
            let call = transcript::record_call(&use_, &mut history);
            let input = &use_["input"];
            if let Some((file, ..)) = &call.read
                && crate::rules::reads_whole(input)
                && let Some(id) = string(block.id)
            {
                whole_reads.insert(id, file.clone());
            } else if transcript::EDIT_TOOLS.contains(&call.name.as_str())
                && let Some(p) = input["file_path"]
                    .as_str()
                    .or(input["notebook_path"].as_str())
            {
                returned.remove(&norm(p));
            }
            // A call in the same message as a `locate` was made before its answer arrived: no
            // touch of it.
            if let Some(t) = touch_of(&call.name, input) {
                for p in pending
                    .iter_mut()
                    .filter(|p| p.message != message && p.touches.len() < p.window)
                {
                    p.touches.push((t.clone(), raw_cwd.clone()));
                }
            }
            // A `locate` in the same message is part of the same batch, not a repeat.
            if let Some(i) = last_locate.take()
                && call.name.strip_prefix(BEACON) == Some("locate")
                && pending[i].message != message
            {
                pending[i].repeated = true;
            }
            let Some(r) = here else { continue };
            let (f, repo) = (&mut run.repos[r], &repos[r]);
            let mut mark = Mark {
                repo: r,
                search: None,
                whole: None,
                locate: None,
                class: class_of(&call.name, input, &raw_cwd, repo),
            };
            match &mark.class {
                Some(Class::Fixed(k)) => f.calls.entry(*k).or_default().calls += 1,
                Some(Class::Name(name)) => f.name_calls.entry(name.clone()).or_default().calls += 1,
                Some(Class::Whole) => f.calls.entry("whole_small").or_default().calls += 1,
                None => {}
            }
            if let Some(tool) = call.name.strip_prefix(BEACON) {
                used[r] = true;
                *f.beacon_calls.entry(tool.to_string()).or_default() += 1;
                if tool == "locate" {
                    f.locate_calls += 1;
                    // The `locate` calls of one message come one after another (no other
                    // message's call comes between them in the log): a batch. Its window starts
                    // after the message, and holds at least as many touches as it has calls.
                    let batch = match pending.last() {
                        Some(p) if p.repo == r && p.message == message => p.batch,
                        _ => pending.len(),
                    };
                    pending.push(Pending {
                        repo: r,
                        cwd: raw_cwd.clone(),
                        input: input.clone(),
                        answer: None,
                        failed: false,
                        touches: Vec::new(),
                        repeated: false,
                        message: message.clone(),
                        batch,
                        window: FOLLOW_WINDOW,
                    });
                    let size = pending.len() - batch;
                    for p in &mut pending[batch..] {
                        p.window = FOLLOW_WINDOW.max(size);
                    }
                    mark.locate = Some(pending.len() - 1);
                    last_locate = mark.locate;
                }
            }
            if let Some(search) = crate::rules::search(&call.name, input) {
                let name = search.name;
                // Every name is kept; `run` asks the index about each one once, after all the
                // logs are read. The result holds the output of the whole command line: its
                // bytes are the search's only when nothing follows it.
                f.names.entry(name.to_string()).or_default().calls += 1;
                mark.search = search.alone.then(|| name.to_string());
            }
            if let Some(path) =
                crate::rules::whole_read(&call.name, input).and_then(|read| read_at(&read, &cwd))
            {
                mark.whole = repo.indexed_file(&norm(&path)).map(str::to_string);
            }
            if let Some(id) = string(block.id) {
                marks.insert(id, mark);
            }
        }
    }

    for batch in pending.chunk_by(|a, b| a.batch == b.batch) {
        // Every call of a batch holds the same touches; a `read` target that is a name is
        // looked up in all of the batch's answers, in order.
        let first = &batch[0];
        let all: Vec<(String, Vec<String>)> = batch
            .iter()
            .flat_map(|p| p.answer.iter().flatten().cloned())
            .collect();
        let next = first
            .touches
            .iter()
            .take(FOLLOW_WINDOW)
            .find_map(|(t, cwd)| touched_file(t, cwd, &repos[first.repo], &all));
        let repeated = batch.iter().any(|p| p.repeated);
        // Decision 0081: the file touched next that no answer of the batch ranked first, as the
        // ranking score counts a batch (`ranking::run`, the same `rank` and `best`), for the
        // report's `missed_files`.
        let answered: Vec<&[(String, Vec<String>)]> = batch
            .iter()
            .filter(|p| !p.failed)
            .filter_map(|p| p.answer.as_deref())
            .collect();
        if let Some(file) = &next
            && !answered.is_empty()
        {
            let logged = best(answered.iter().map(|l| rank(&ranked_files(l), file)));
            if logged != Some(1) {
                let m = run.repos[first.repo]
                    .missed
                    .entry(file.clone())
                    .or_default();
                m.0 += 1;
                m.1 = best([m.1, logged].into_iter());
            }
        }
        for p in batch {
            follow(&mut run, p, next.clone(), repeated);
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

/// Records one `locate` call of a batch for the ranking score, with the batch's file touched
/// next and repeat, and counts it for rule 4: followed when one of its batch's touches touches
/// a file its answer named.
fn follow(run: &mut Run, p: &Pending, next: Option<String>, repeated: bool) {
    let lines = p.answer.as_deref().unwrap_or_default();
    run.located.push(Located {
        repo: p.repo,
        cwd: p.cwd.clone(),
        input: p.input.clone(),
        failed: p.failed || p.answer.is_none(),
        logged: ranked_files(lines),
        next,
        repeated,
        batch: p.batch,
    });
    let (paths, names) = split_answer(lines);
    if paths.is_empty() {
        return;
    }
    let f = &mut run.repos[p.repo];
    f.locate_with_pointers += 1;
    if !p
        .touches
        .iter()
        .any(|(t, _)| follows(t, &paths, &names, lines))
    {
        f.locate_not_followed += 1;
    }
}

/// Parses the transcripts in parallel. A file last written before the window holds no record
/// in it (a transcript is only appended to) and is not opened; a file that cannot be opened or
/// read (removed since it was listed, say) is skipped. Returns the runs, the files skipped
/// because they could not be read, and those skipped because they were last written before
/// the window.
pub(crate) fn parse_all(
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
    // Only now is the index asked about the names the logs searched for, once each.
    let views: Vec<Vec<View>> = repos
        .iter()
        .zip(&per_repo)
        .map(|(t, f)| match &store {
            Some(s) if !f.names.is_empty() => views(home, s, t),
            _ => Vec::new(),
        })
        .collect();
    let definitions: Vec<HashMap<String, usize>> = per_repo
        .iter_mut()
        .zip(&views)
        .map(|(f, v)| resolve(f, store.as_ref(), v))
        .collect();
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
    let answers = locate_bytes(store.as_ref(), &views, &names);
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
        "max_definitions": MAX_DEFINITIONS,
        "large_read_bytes": LARGE_READ_BYTES,
        "follow_window": FOLLOW_WINDOW,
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
            o.insert("missed_files".into(), missed_files(f, r));
            v
        }).collect::<Vec<_>>(),
        "total": figures_json(&total),
        "top_names": names.iter().zip(answers).map(|((i, name, c), answer)| json!({
            "repo": repos[*i].name,
            "name": name,
            "definitions": definitions[*i].get(name.as_str()).copied().unwrap_or(0),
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
    // Through a temporary file, so the page never reads a report cut short.
    crate::registry::write_atomic(&opts.out, &text)?;
    crate::registry::write_atomic(
        &opts.out.with_extension("json"),
        &serde_json::to_string_pretty(&d)?,
    )?;
    Ok((opts.out.clone(), text))
}

/// A synced worktree still on disk: its checkout, its profile setup, and the code files
/// `locate` may return (the working tree's state, the profile's hidden paths left out), by
/// blob.
struct View {
    checkout: crate::git::Checkout,
    repo: Repo,
    code: HashMap<i64, Vec<String>>,
}

/// The views of a tracked repo's synced worktrees still on disk, the main one first; a
/// worktree whose setup fails is left out.
fn views(home: &Path, store: &Store, t: &Tracked) -> Vec<View> {
    t.synced
        .iter()
        .filter_map(|(id, root)| {
            let (checkout, repo) = view_setup(home, store, root)?;
            let mut code: HashMap<i64, Vec<String>> = HashMap::new();
            for f in crate::store::files_shared(store, *id).ok()?.iter() {
                if crate::locate::visible(f, &repo, "code") {
                    code.entry(f.blob_id).or_default().push(f.path.clone());
                }
            }
            Some(View {
                checkout,
                repo,
                code,
            })
        })
        .collect()
}

/// The checkout and the profile setup of the synced worktree at `root`.
pub(crate) fn view_setup(
    home: &Path,
    store: &Store,
    root: &str,
) -> Option<(crate::git::Checkout, Repo)> {
    let checkout = crate::git::discover(Path::new(root)).ok()?;
    let repo = Repo::load(home, store, &checkout).ok()?;
    Some((checkout, repo))
}

/// The definitions of each of `names` in a repo, counted as the pre-tool hook counts them: one
/// per file and line among the views' code files. One pass over those files' symbols, which
/// the store keeps in memory for `locate` too, so the cost does not grow with the names.
fn definitions(store: &Store, views: &[View], names: &HashSet<&str>) -> HashMap<String, usize> {
    let blobs: HashSet<i64> = views.iter().flat_map(|v| v.code.keys().copied()).collect();
    let blobs: Vec<i64> = blobs.into_iter().collect();
    let symbols = crate::store::symbols_by_blob(store, &blobs).unwrap_or_default();
    let mut at: HashMap<&str, HashSet<(&str, usize)>> = HashMap::new();
    for v in views {
        for (blob, paths) in &v.code {
            for (_, _, s) in symbols.get(blob).into_iter().flat_map(|x| x.iter()) {
                let Some(&name) = names.get(s.name.as_str()) else {
                    continue;
                };
                let places = at.entry(name).or_default();
                places.extend(paths.iter().map(|p| (p.as_str(), s.start)));
            }
        }
    }
    at.into_iter()
        .map(|(n, p)| (n.to_string(), p.len()))
        .collect()
}

/// Sorts the names one repo's sessions searched for: a name with no definition is dropped, one
/// with more than `MAX_DEFINITIONS` goes to the common names, the rest to the searches and stay
/// in `names`. Every search for a name goes to its class in `calls` the same way. Returns the
/// definitions of the names that stay.
fn resolve(f: &mut Figures, store: Option<&Store>, views: &[View]) -> HashMap<String, usize> {
    let names = std::mem::take(&mut f.names);
    let wanted: HashSet<&str> = names.keys().map(String::as_str).collect();
    let mut found = store
        .map(|s| definitions(s, views, &wanted))
        .unwrap_or_default();
    for (name, c) in std::mem::take(&mut f.name_calls) {
        let class = match found.get(&name) {
            None => "name_other",
            Some(&d) if d > MAX_DEFINITIONS => "name_common",
            Some(_) => "name_known",
        };
        add_count(f.calls.entry(class).or_default(), &c);
    }
    for (name, c) in names {
        match found.get(&name).copied() {
            None => {}
            Some(d) if d > MAX_DEFINITIONS => {
                add_count(&mut f.common_names, &c);
                found.remove(&name);
            }
            Some(_) => {
                add_count(&mut f.searches, &c);
                f.names.insert(name, c);
            }
        }
    }
    found
}

/// The bytes of Beacon's `locate` answer for each name, from the index opened read-only and the
/// repo's first view; `None` where there is none, `locate` fails, or the answer holds no
/// pointer line (`nothing found for ...`).
fn locate_bytes(
    store: Option<&Store>,
    views: &[Vec<View>],
    names: &[(usize, &String, &Count)],
) -> Vec<Option<usize>> {
    names
        .iter()
        .map(|(i, name, _)| {
            let (store, v) = (store?, views[*i].first()?);
            let q = Query {
                text: name.to_string(),
                ..Query::default()
            };
            let answer = locate(store, &v.checkout, &v.repo, &q).ok()?;
            let pointers = answer.lines().any(|l| crate::pointer::parse(l).is_ok());
            pointers.then_some(answer.len())
        })
        .collect()
}

/// Rows of the hooks' touch log since `since` in the tracked repos whose action is not one the
/// post-tool and session-start hooks write (the daemon's `hint` and `brief`, and the read
/// gate's `gate-whole`, `gate-repeat`, `gate-then-whole` and `gate-then-ranged`, decision
/// 0048), counted per action. Nothing when the file, the table or the rows are absent, or the
/// table cannot be read as expected.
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

/// Most files a repo's `missed_files` lists (decision 0081).
const MAX_MISSED: usize = 200;

/// A repo's `missed_files`: the files touched next after `locate` answers that did not rank them
/// first, the most missed first (then by path), at most `MAX_MISSED`, each with its count and best
/// rank (null: no answer named it); a code or test file by its path as stored.
fn missed_files(f: &Figures, repo: &Tracked) -> Value {
    let mut list: Vec<(&String, &(u64, Option<usize>))> = f.missed.iter().collect();
    list.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    list.truncate(MAX_MISSED);
    list.into_iter()
        .map(|(path, (count, rank))| {
            json!({
                "path": repo.files.get(path).unwrap_or(path),
                "count": count,
                "best_rank": rank,
            })
        })
        .collect()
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
        "calls": CLASSES
            .iter()
            .map(|(k, _)| (k.to_string(), count_json(&f.calls.get(k).copied().unwrap_or_default())))
            .collect::<serde_json::Map<_, _>>(),
    })
}

/// The report's opening lines: the three byte figures, largest first, then one line on use.
fn summary(t: &Figures) -> Vec<String> {
    let runs = t.main + t.subagent;
    if runs == 0 {
        return vec!["No session or subagent run in a tracked repo in this period.".into()];
    }
    let large = LARGE_READ_BYTES / 1024;
    let mut parts = [
        (
            t.searches,
            "searches for a name Beacon knows".to_string(),
            "No search for a name Beacon knows.".to_string(),
        ),
        (
            t.whole_reads,
            format!("whole reads of indexed code or test files over {large} KB"),
            format!("No whole read of an indexed code or test file over {large} KB."),
        ),
        (
            t.repeat_reads,
            "repeat whole reads of a file already read whole in the same session".to_string(),
            "No file was read whole twice in one session.".to_string(),
        ),
    ];
    parts.sort_by_key(|(c, _, _)| std::cmp::Reverse(c.bytes));
    let mut out: Vec<String> = parts
        .iter()
        .map(|(c, what, none)| {
            if c.calls == 0 {
                none.clone()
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
    let calls: u64 = t.calls.values().map(|c| c.calls).sum();
    if calls > 0 {
        let none = t.calls.get("other").map_or(0, |c| c.calls);
        out.push(format!(
            "{} searches and reads by built-in and shell tools; table 6 says what each was, and {} of them ({}) read no one file.",
            n(calls),
            n(none),
            pct(none, calls)
        ));
    }
    out
}

/// Each repo's row and then the total's, as `cells` makes them from the figures.
fn per_repo(d: &Value, cells: impl Fn(&Value) -> Vec<String>) -> Vec<Vec<String>> {
    repo_rows(rows(&d["repos"]).iter(), &d["total"], |f| vec![cells(f)])
}

/// The rows `cells` makes for each of `repos`' figures, each led by the repo's name, then the
/// total's (`total`) when there is more than one repo.
pub(crate) fn repo_rows<'a>(
    repos: impl Iterator<Item = &'a Value>,
    total: &Value,
    cells: impl Fn(&Value) -> Vec<Vec<String>>,
) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut lead = |name: &str, f: &Value| {
        for r in cells(f) {
            let mut row = vec![name.to_string()];
            row.extend(r);
            out.push(row);
        }
    };
    let mut count = 0;
    for r in repos {
        count += 1;
        lead(s(&r["name"]), r);
    }
    if count > 1 {
        lead("Total", total);
    }
    out
}

/// A report header's line of the logs folders read: each folder when there are at most 3, else
/// how many lie under each parent folder (a logs root, decision 0077), in the order first met,
/// as `- Logs folders: 99 under `<root>`, 18 under `<root>``, with `/`.
pub(crate) fn logs_line(logs: &[&str]) -> String {
    let slashed = |l: &str| crate::home::slashed(l);
    if logs.len() <= 3 {
        let list: Vec<String> = logs.iter().map(|l| format!("`{}`", slashed(l))).collect();
        return format!("- Logs folders: {}", list.join(", "));
    }
    let mut roots: Vec<(String, u64)> = Vec::new();
    for l in logs {
        let l = slashed(l);
        let l = l.trim_end_matches('/');
        let root = l.rsplit_once('/').map_or("", |(root, _)| root).to_string();
        match roots.iter_mut().find(|(r, _)| *r == root) {
            Some((_, count)) => *count += 1,
            None => roots.push((root, 1)),
        }
    }
    let parts: Vec<String> = roots
        .iter()
        .map(|(root, count)| format!("{} under `{root}`", n(*count)))
        .collect();
    format!("- Logs folders: {}", parts.join(", "))
}

/// The Markdown report, rendered from the figures `run` worked out.
pub fn render(d: &Value) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# Beacon misses\n");
    let _ = writeln!(
        o,
        "- Window: {} → {} (the last {} days)",
        s(&d["since"]),
        s(&d["now"]),
        u(&d["days"])
    );
    let logs: Vec<&str> = rows(&d["logs"]).iter().map(s).collect();
    let _ = writeln!(o, "{}", logs_line(&logs));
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
        "The built-in Read of a whole file that returned its text when an earlier whole Read in the same session or subagent run had returned it too, with no edit of it and no compaction in between. A read the read gate held back, an error, an image or an empty file returns no text: it is no repeat and makes none.\n"
    );
    bytes_table(&mut o, "repeat_reads", "Reads");

    let _ = writeln!(o, "## 4. Beacon answers not followed\n");
    if u(&d["total"]["locate"]["calls"]) == 0 {
        let _ = writeln!(o, "No `locate` call in the period.\n");
    } else {
        let _ = writeln!(
            o,
            "A `locate` answer with pointer lines where none of the next {FOLLOW_WINDOW} calls that touch a file (Read, a shell read or search, Edit, Beacon's `read`) touches a file it named. The calls are counted from after the assistant message the `locate` was in (a call made in the same message could not see the answer); for the `locate` calls one message makes at once (a batch), as many as the batch has calls when that is more than {FOLLOW_WINDOW}.\n"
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
            "Notes and read gates the hooks gave in the period, by action: {}.\n",
            line.join(", ")
        );
    }

    let calls = &d["total"]["calls"];
    let all: u64 = CLASSES.iter().map(|(k, _)| u(&calls[k]["count"])).sum();
    if all > 0 {
        let _ = writeln!(o, "## 6. Searches and reads, by what they were\n");
        let _ = writeln!(
            o,
            "Every search and read by a built-in or shell tool, as the baseline counts them (the built-in Read, Grep and Glob; a shell command line led by a read or search command). A name is a plain identifier of {MIN_NAME_CHARS} or more characters, known when defined in 1 to {MAX_DEFINITIONS} places as in table 1, and in more places as the common names; files by name are Glob, `find`, `fd`, `ls` and `Get-ChildItem`. A read is of one file when the rules of the read gate read it so (`Read`, `cat`, `head`, `tail`, `sed -n` or `Get-Content` of one file, after `cd` and `NAME=value` segments whose variables it may use, perhaps with a last `| head -N`); a whole read of an indexed code or test file is large over {} bytes returned or when the read gate held it back (what was asked for, not the reason that came back), and may also count in table 2. The rest read no one file (several files, another pipe, a variable not assigned on the line, `bat`, `less`).\n",
            n(LARGE_READ_BYTES)
        );
        table(
            &mut o,
            &["What", "Calls", "Share", "Bytes returned", "Est. tokens"],
            CLASSES
                .iter()
                .map(|(k, label)| {
                    let c = &calls[k];
                    vec![
                        label.to_string(),
                        n(u(&c["count"])),
                        pct(u(&c["count"]), all),
                        n(u(&c["bytes"])),
                        n(u(&c["bytes"]) / 4),
                    ]
                })
                .collect(),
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

    /// Decision 0077: up to 3 folders are listed, more are counted under each root.
    #[test]
    fn the_logs_line_counts_the_folders_under_each_root() {
        assert_eq!(
            logs_line(&["/u/.claude/projects/a", "/u/.claude/projects/b"]),
            "- Logs folders: `/u/.claude/projects/a`, `/u/.claude/projects/b`"
        );
        // A folder given with a trailing separator counts under its parent (audit 40 F4).
        let mut logs = vec![
            "C:/u/.claude/projects/a/",
            "C:/u/.claude/projects/ab",
            "C:/u/.claude/projects/b/",
            "C:/u/.claude-two/projects/c",
        ];
        if std::path::MAIN_SEPARATOR == '\\' {
            logs.extend([r"C:\u\.claude\projects\d\", r"C:\u\.claude-two\projects\e"]);
        }
        let (default, other) = match logs.len() {
            4 => (3, 1),
            _ => (4, 2),
        };
        assert_eq!(
            logs_line(&logs),
            format!(
                "- Logs folders: {default} under `C:/u/.claude/projects`, {other} under `C:/u/.claude-two/projects`"
            )
        );
        if std::path::MAIN_SEPARATOR == '\\' {
            assert_eq!(
                logs_line(&[r"C:\u\.claude\projects\a"]),
                "- Logs folders: `C:/u/.claude/projects/a`"
            );
        }
    }

    /// Decision 0077: the folders under `~/.claude/projects` and under each remembered root,
    /// each root once (another spelling of a root, or of the default root, is the same root;
    /// audit 40 F1), a root that is gone skipped; an error only when `~/.claude/projects`
    /// cannot be read and no other root can.
    #[test]
    fn logs_folders_come_from_the_default_root_and_the_remembered_ones() {
        let dir = crate::test_folder::fresh(
            std::env::temp_dir().join(format!("beacon-misses-roots-{}", std::process::id())),
        );
        let projects = dir.join("user").join(".claude").join("projects");
        let other = dir.join("user").join(".claude-two").join("projects");
        for f in [projects.join("b"), projects.join("a"), other.join("c")] {
            std::fs::create_dir_all(f).unwrap();
        }
        std::fs::write(other.join("not-a-folder.jsonl"), "").unwrap();
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let user = text(&dir.join("user"));
        let mut remembered = vec![
            other.clone(),
            PathBuf::from(text(&other) + "/"),
            projects.clone(),
            PathBuf::from(format!("{user}/.claude-two/../.claude/projects")),
            PathBuf::from(format!("{user}/.claude//projects")),
            dir.join("gone/projects"),
        ];
        if std::path::MAIN_SEPARATOR == '\\' {
            remembered.push(PathBuf::from(text(&other).replace('\\', "/")));
            remembered.push(PathBuf::from(text(&projects).to_uppercase()));
        }
        let got = logs_under(&projects, &remembered).unwrap();
        assert_eq!(
            got,
            [projects.join("a"), projects.join("b"), other.join("c")]
        );

        let missing = dir.join("nobody/.claude/projects");
        assert_eq!(
            logs_under(&missing, std::slice::from_ref(&other)).unwrap(),
            [other.join("c")]
        );
        let err = logs_under(&missing, &[dir.join("gone/projects")]).unwrap_err();
        assert!(
            format!("{err:#}").contains("cannot read logs folder"),
            "{err:#}"
        );
    }

    /// Audit 40 F2, F3: the file's lines trimmed (spaces, a CR), blank ones, a line cut short,
    /// a relative one and one not ending in `projects` left out, duplicates kept (the readers
    /// take each root once).
    #[test]
    fn the_roots_file_keeps_only_absolute_projects_folders() {
        let root = std::env::temp_dir().join("cfg").join("projects");
        let r = crate::home::slashed(&root.to_string_lossy());
        let cut = &r[..r.len() - 3];
        let text = format!(
            "\n  {r}  \r\n{r}\r\n\nrel/projects\n{r}/p\n{cut}\n{}\n{cut}",
            r.to_uppercase()
        );
        assert_eq!(
            roots_in(&text),
            [
                PathBuf::from(&r),
                PathBuf::from(&r),
                PathBuf::from(r.to_uppercase()),
            ]
        );
    }

    #[test]
    fn result_sizes_are_counted_on_the_raw_text() {
        for text in [
            "",
            "plain",
            "a\nb\t\"q\" \\ /",
            "\u{e9}\u{4e2d}\u{1f600} \u{7f}\u{80}\u{7ff}\u{800}\u{ffff}",
        ] {
            // Each UTF-16 code unit escaped, and as raw UTF-8.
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
        let (_, blocks) = message_blocks(v.message);
        let content = blocks[0].content.unwrap();
        // The result is a slice of the line, not a copy of its text.
        assert!(buf.as_ptr_range().contains(&content.get().as_ptr()));
        assert_eq!(result_bytes(Some(content)), 200_000);
        assert_eq!(string(blocks[0].tool_use_id).as_deref(), Some("t1"));
    }

    #[test]
    fn a_read_returned_text_is_told_from_the_start_of_the_raw_result() {
        let returned = |content: &str, is_error: bool| {
            let line = format!(
                r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":{content},"is_error":{is_error}}}]}}}}"#
            );
            let v: Line = serde_json::from_slice(line.as_bytes()).unwrap();
            let (_, blocks) = message_blocks(v.message);
            returned_text(&blocks[0])
        };
        for (content, text) in [
            (r#""     1\tx""#, true),
            ("\"     1\u{2192}x\"", true),
            (r#""     1\u0009x""#, true),
            (r#""     1→x""#, true),
            (r#"" 1\tx""#, true),
            (r#""1\tx""#, true),
            (r#"[{"type":"text","text":"     1→x"}]"#, true),
            (
                r#"[{"type":"text","text":"x"},{"type":"text","text":"     1→x"}]"#,
                false,
            ),
            (
                r#"[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}]"#,
                false,
            ),
            (
                r#""<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>""#,
                false,
            ),
            (r#""File unchanged since last read.""#, false),
            (r#""     \tx""#, false),
            (r#""     12""#, false),
            (r#""     1\nx""#, false),
        ] {
            assert_eq!(returned(content, false), text, "{content}");
        }
        assert!(!returned(r#""     1\tx""#, true));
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

    /// The file touched next: `..` and `cd ..` resolved, `~` naming no file, and a gone
    /// worktree's files found from the call's folder, but only when that folder is gone.
    #[test]
    fn touched_file_resolves_dots_home_and_gone_folders() {
        let live = std::env::temp_dir().join(format!("beacon-misses-touch-{}", std::process::id()));
        std::fs::create_dir_all(live.join("x")).unwrap();
        // The touch's path is in `norm` form, its folder as the log wrote it.
        let raw = live.to_string_lossy().into_owned();
        let live = norm(&raw);
        let repo = Tracked {
            name: "r".into(),
            common_dir: "d:/r/.git".into(),
            roots: vec!["d:/r".into(), live.clone()],
            synced: Vec::new(),
            indexed: true,
            files: HashMap::new(),
            known: ["src/a.rs".to_string()].into_iter().collect(),
        };
        let at = |cmd: &str, cwd: &str| touched_file(&Touch::Text(cmd.into()), cwd, &repo, &[]);
        let a = Some("src/a.rs".to_string());
        assert_eq!(at("cd .. && cat src/a.rs", "d:/r/sub"), a);
        assert_eq!(at("cat ../src/a.rs", "d:/r/sub"), a);
        assert_eq!(at("cat ./src/../src/a.rs", "d:/r"), a);
        assert_eq!(at("d:/r/sub/../src/a.rs", "d:/r"), a);
        assert_eq!(at("cd ~ && cat src/a.rs", "d:/r"), None);
        assert_eq!(at("cat ~/src/a.rs", "d:/r"), None);
        // A gone worktree inside the main folder: from the call's folder.
        let gone = "d:/r/.claude/worktrees/x";
        assert_eq!(at(&format!("{gone}/src/a.rs"), gone), a);
        assert_eq!(at("sed -n 1,3p src/a.rs", gone), a);
        assert_eq!(at(&format!("{gone}/lib/b.rs"), gone), None);
        // A folder still on disk is not read as a worktree root.
        assert_eq!(at(&format!("{live}/x/src/a.rs"), &format!("{raw}/x")), None);
        // A removed worktree named like a top-level folder (`x/src/a.rs`): the folders above it
        // still on disk are not roots, so its own folder wins.
        std::fs::create_dir_all(format!("{raw}/.claude/worktrees")).unwrap();
        let main = Tracked {
            roots: vec![live.clone()],
            known: ["src/a.rs".to_string(), "x/src/a.rs".to_string()]
                .into_iter()
                .collect(),
            ..repo
        };
        let wt = format!("{raw}/.claude/worktrees/x");
        let read = Touch::Text(norm(&format!("{wt}/src/a.rs")));
        assert_eq!(touched_file(&read, &wt, &main, &[]), a);
        std::fs::remove_dir_all(&raw).unwrap();
    }

    #[test]
    fn follow_check() {
        let lines = pointer_lines(
            "modules: web\nsrc/a.ts:1-3  function cartTotal(items: number[])  [abc1234]\n\
             src/c.ts:4-9  Cart.total(): number  # The sum.  [abc1234]\nnot a pointer",
        );
        let (paths, names) = split_answer(&lines);
        assert_eq!(paths, vec!["src/a.ts", "src/c.ts"]);
        for name in ["carttotal", "cart.total", "total"] {
            assert!(names.contains(name), "{name}: {names:?}");
        }
        for word in ["src", "ts", "items", "number", "sum", "abc1234"] {
            assert!(!names.contains(word), "{word}: {names:?}");
        }
        let text = |s: &str| Touch::Text(s.to_string());
        assert!(follows(&text("d:/r/src/a.ts"), &paths, &names, &lines));
        assert!(follows(
            &text("sed -n 1,3p src/a.ts"),
            &paths,
            &names,
            &lines
        ));
        assert!(!follows(&text("d:/r/src/b.ts"), &paths, &names, &lines));
        assert!(!follows(
            &text("d:/r/legacy-src/a.tsx"),
            &paths,
            &names,
            &lines
        ));
        assert!(!follows(&text("cat src/a.ts.bak"), &paths, &names, &lines));
        let targets = |t: &[&str]| Touch::Targets(t.iter().map(|s| s.to_string()).collect());
        assert!(follows(&targets(&["carttotal"]), &paths, &names, &lines));
        assert!(follows(&targets(&["cart.total"]), &paths, &names, &lines));
        assert!(follows(
            &targets(&["src/a.ts#carttotal"]),
            &paths,
            &names,
            &lines
        ));
        assert!(follows(&targets(&["src/c.ts:4-9"]), &paths, &names, &lines));
        assert!(!follows(&targets(&["other"]), &paths, &names, &lines));
        assert!(!follows(
            &targets(&["src/other.ts"]),
            &paths,
            &names,
            &lines
        ));
        assert!(!follows(
            &targets(&["src/b.ts#carttotal"]),
            &paths,
            &names,
            &lines
        ));
        assert!(!follows(&targets(&["items"]), &paths, &names, &lines));
        // Qualified names in every form `read` takes (decision 0076, audit 39 WO-2).
        for name in ["cart::total", "cart#total", "cart->total", "Cart::total"] {
            assert!(follows(&targets(&[name]), &paths, &names, &lines), "{name}");
        }
        for name in ["other::total", "other#total", "cart\\total", "src/c.ts:4"] {
            let followed = follows(&targets(&[name]), &paths, &names, &lines);
            assert_eq!(followed, name == "src/c.ts:4", "{name}");
        }
        let repo = Tracked {
            name: "r".into(),
            common_dir: "d:/r/.git".into(),
            roots: vec!["d:/r".into()],
            synced: Vec::new(),
            indexed: true,
            files: HashMap::new(),
            known: ["src/a.ts".to_string(), "src/c.ts".to_string()]
                .into_iter()
                .collect(),
        };
        let touched = |t: &str| touched_file(&targets(&[t]), "d:/r", &repo, &lines);
        assert_eq!(touched("Cart::total").as_deref(), Some("src/c.ts"));
        assert_eq!(touched("cart#total").as_deref(), Some("src/c.ts"));
        assert_eq!(touched("other::total"), None);
        assert_eq!(touched("src/a.ts#cartTotal").as_deref(), Some("src/a.ts"));

        // A module-qualified name and a whole name, as `read` finds them (audit 39 N2).
        let lines = pointer_lines(
            "src/util.rs:1-3  pub fn parse_it() -> u8  [abc1234]\n\
             scripts/log.sh:2-4  log::info()  [abc1234]",
        );
        let (paths, names) = split_answer(&lines);
        let followed = |t: &str| follows(&targets(&[t]), &paths, &names, &lines);
        assert!(followed("util::parse_it"));
        assert!(followed("log::info"));
        assert!(!followed("other::parse_it"));
        assert!(!followed("other::info"));
        let touched = |t: &str| touched_file(&targets(&[t]), "d:/r", &repo, &lines);
        assert_eq!(touched("util::parse_it").as_deref(), Some("src/util.rs"));
        assert_eq!(touched("log::info").as_deref(), Some("scripts/log.sh"));
        assert_eq!(touched("other::parse_it"), None);
    }

    /// Decision 0081: `missed_files` lists at most 200 files, the most missed first, then by
    /// path; a code or test file by its stored path, any other in `norm` form.
    #[test]
    fn missed_files_are_capped_by_count() {
        let mut f = Figures::default();
        for i in 0..250u64 {
            f.missed.insert(
                format!("src/f{i:03}.ts"),
                (i % 7 + 1, Some(i as usize % 3 + 2)),
            );
        }
        f.missed.insert("src/cart.ts".into(), (50, None));
        let repo = Tracked {
            name: "r".into(),
            common_dir: "d:/r/.git".into(),
            roots: vec!["d:/r".into()],
            synced: Vec::new(),
            indexed: true,
            files: [("src/cart.ts".to_string(), "src/Cart.ts".to_string())]
                .into_iter()
                .collect(),
            known: HashSet::new(),
        };
        let v = missed_files(&f, &repo);
        let list = v.as_array().unwrap();
        assert_eq!(list.len(), MAX_MISSED);
        assert_eq!(
            list[0],
            json!({"path": "src/Cart.ts", "count": 50, "best_rank": null})
        );
        let counts: Vec<u64> = list.iter().map(|m| m["count"].as_u64().unwrap()).collect();
        assert!(counts.windows(2).all(|w| w[0] >= w[1]), "{counts:?}");
        assert_eq!(
            list[1],
            json!({"path": "src/f006.ts", "count": 7, "best_rank": 2})
        );
        // Merged runs add their counts and keep the best place.
        let mut a = Figures::default();
        a.missed.insert("x.ts".into(), (1, None));
        let mut b = Figures::default();
        b.missed.insert("x.ts".into(), (2, Some(3)));
        a.add(&b);
        a.add(&b);
        assert_eq!(a.missed["x.ts"], (5, Some(3)));
    }
}
