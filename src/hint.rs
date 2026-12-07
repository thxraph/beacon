//! What the `PreToolUse` hook gets from the daemon: a short note beside a search for a name
//! Beacon knows or a whole read of a large indexed file (`hint`), and the block appended to a
//! subagent's prompt (`brief`, also `beacon brief`); and the read gate's deny of the first whole
//! read or a repeat read of such a file (`hint` and `gate`, decision 0048). Notes are capped per
//! session in the daemon's memory, and each one sent is logged in the `touch` table. See
//! docs/decisions/0033-pre-tool-hook-hints-and-briefs.md.

use crate::git::{self, Checkout};
use crate::locate;
use crate::ops::Ops;
use crate::pointer;
use crate::profile::Repo;
use crate::rules::{LARGE_READ_BYTES, MAX_DEFINITIONS, is_identifier};
use crate::store::{self, File, SharedFiles, Store, StoredSection, StoredSymbol};
use anyhow::{Result, bail};
use rusqlite::OptionalExtension;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The first line of every brief; a prompt holding it already is left alone.
pub const MARKER: &str = "[Beacon context]";
/// Longest note beside a tool call, in bytes.
pub const NOTE_MAX: usize = 600;
/// Longest brief, in bytes.
pub const BRIEF_MAX: usize = 1600;
/// Most notes per session and agent.
pub const NOTES_PER_AGENT: usize = 5;
/// Pointer lines in a search note.
const SEARCH_LINES: usize = 3;
/// Symbols named in a read note.
const READ_SYMBOLS: usize = 8;
/// Names a brief looks up, and symbol lines it gives.
const BRIEF_LOOKUPS: usize = 12;
const BRIEF_SYMBOLS: usize = 8;
/// Paths a brief considers.
const BRIEF_PATHS: usize = 64;
/// The part of a prompt a brief reads, in bytes.
const PROMPT_PREFIX: usize = 64 * 1024;
/// Longest pointer body in a note or brief, in characters.
const BODY_CHARS: usize = 100;
/// Longest reason the read gate gives for holding back a whole read, in bytes, and the most
/// symbols its outline names.
pub const DENY_MAX: usize = 1500;
const DENY_SYMBOLS: usize = 40;
/// The whole read's deny line on getting ready for an Edit (decision 0048, 2026-12-05): Claude
/// Code's Edit needs the file read with its built-in Read, a few lines of it are enough, and
/// Beacon's `read` does not count.
const EDIT_FIRST: &str = "Before an Edit, Read just the lines you change (offset and limit): \
                          Edit needs part of the file read with Read; Beacon's read does not \
                          count.";
/// A session not seen for this long is dropped the next time any note is counted.
const IDLE: Duration = Duration::from_secs(24 * 3600);

const METHODS: &[&str] = &["hint", "brief", "gate"];

pub fn is_method(method: &str) -> bool {
    METHODS.contains(&method)
}

/// What each agent of each session was sent: a subagent has its own context, so it has its
/// own names and paths noted and its own count.
#[derive(Default)]
pub struct Hints {
    sessions: Mutex<HashMap<String, Noted>>,
}

struct Noted {
    seen: Instant,
    /// Per agent id ("" for the main agent): the names and paths it was told about.
    agents: HashMap<String, HashSet<String>>,
}

impl Hints {
    /// Whether a note about `key` may still go to `agent` of `session`.
    pub fn allowed(&self, session: &str, agent: &str, key: &str) -> bool {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let keys = sessions.get(session).and_then(|s| s.agents.get(agent));
        keys.is_none_or(|k| !k.contains(key) && k.len() < NOTES_PER_AGENT)
    }

    /// Counts a note about `key` to `agent` of `session` if it is still allowed; returns
    /// whether it was. Drops sessions idle for 24 hours.
    pub fn take(&self, session: &str, agent: &str, key: &str, now: Instant) -> bool {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| now.saturating_duration_since(s.seen) < IDLE);
        let s = sessions
            .entry(session.to_string())
            .or_insert_with(|| Noted {
                seen: now,
                agents: HashMap::new(),
            });
        s.seen = now;
        let keys = s.agents.entry(agent.to_string()).or_default();
        if keys.contains(key) || keys.len() >= NOTES_PER_AGENT {
            return false;
        }
        keys.insert(key.to_string());
        true
    }
}

/// The daemon's `hint` and `brief`. From the hook (`session` given) the answer is the text to
/// add, or null for nothing, and each text sent is logged; from the command line (`brief`
/// without a session) it is always a line of text.
pub fn handle(ops: &Ops, method: &str, params: &Value) -> Result<Value> {
    // The hook says how long it still waits; past that, nothing is sent, counted or logged,
    // so a note it gave up on can be given at the next search.
    let arrived = Instant::now();
    let wait = params["wait_ms"].as_u64().map(Duration::from_millis);
    let late = || wait.is_some_and(|w| arrived.elapsed() >= w);
    let Some(cwd) = params["cwd"].as_str() else {
        bail!("the request has no cwd");
    };
    // The worktree holding a read's file, looked for once.
    let holder = params["path"]
        .as_str()
        .and_then(|p| crate::hook::worktree_of(Path::new(cwd), p));
    let mut outside = false;
    let checkout = match git::discover_fast(Path::new(cwd)) {
        Ok(c) => c,
        // The session's folder is in no repo: the repo of the file read or the folder searched,
        // as the post-tool hook finds it (fourth audit M1). Only when the session has Beacon's
        // tools, by the rule its MCP process applied at start (M6): a note naming tools the
        // session was not given would point at nothing (second look F1).
        Err(e) => {
            if let Some(session) = params["session"].as_str() {
                let pid = params["pid"].as_i64();
                let followed = || {
                    ops.with_state(|s| Ok(crate::hook::followed_at_start(s, session, pid)))
                        .unwrap_or(false)
                };
                if !crate::ops::offers_tools(&ops.list()?, cwd, followed) {
                    return Ok(Value::Null);
                }
            }
            outside = true;
            let mut paths = params["paths"].as_array().into_iter().flatten();
            holder
                .clone()
                .or_else(|| {
                    paths.find_map(|p| crate::hook::worktree_of(Path::new(cwd), p.as_str()?))
                })
                .ok_or(e)?
        }
    };
    // A whole read of a file in another worktree of the same repo, such as a subagent's under
    // `.claude/worktrees/` read from the main checkout, is about that worktree's file: before,
    // its path was looked up in the session folder's view, which never holds it. The note names
    // such a file by its absolute path, and so for a session whose folder is in no worktree:
    // its `read` answers for the worktree its tools serve, which may not be the file's.
    let (checkout, absolute) = match (method, &params["name"], &holder) {
        ("hint" | "gate", Value::Null, Some(c))
            if c.root != checkout.root && c.common_dir == checkout.common_dir =>
        {
            (c.clone(), true)
        }
        _ => (checkout, outside),
    };
    // A file held by another repo's worktree, such as a repo nested in this one, is that repo's:
    // this one's gate and notes do not apply to it (audit 30 G2).
    let foreign = holder.is_some_and(|c| c.root != checkout.root);
    let session = params["session"].as_str();
    let list = ops.list()?;
    if let Some(line) = ops.refusal(&list, &checkout) {
        return Ok(match session {
            None => Value::String(line),
            Some(_) => Value::Null,
        });
    }
    let agent = params["agent"].as_str().unwrap_or_default();
    let tool = params["tool"].as_str().unwrap_or_default();
    // What the request asks, worked out before the store's lock is taken: nothing here needs
    // the store, and a large prompt must not hold the lock.
    let ask = match (method, &params["text"], &params["name"], &params["path"]) {
        ("brief", Value::String(text), _, _) => {
            let text = prefix(text, PROMPT_PREFIX);
            Ask::Brief(names_in(text), paths_in(text, &checkout.root))
        }
        ("hint", _, Value::String(name), _) => {
            // A search aimed only at folders outside the worktree is about another tree.
            let paths: Vec<&str> = params["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !paths.is_empty() && !paths.iter().any(|p| within(&checkout.root, cwd, p)) {
                return Ok(Value::Null);
            }
            Ask::Name(name)
        }
        ("hint" | "gate", _, _, Value::String(raw)) => {
            let Some(Some(rel)) =
                crate::hook::inside(&checkout, Path::new(cwd), raw).filter(|_| !foreign)
            else {
                return Ok(Value::Null);
            };
            // The session's `read` answers for its own folder's worktree; another worktree's
            // file is named by its absolute path.
            let shown = match absolute {
                true => format!("{}/{rel}", checkout.root),
                false => rel.clone(),
            };
            Ask::Path(rel, shown)
        }
        _ => bail!("{method} needs text, name or path"),
    };
    // A hook answers from the index as it is: a refresh could take longer than the hook waits;
    // the worktree is brought up to date after the answer instead.
    let mut unviewed = false;
    let mut outline = None;
    // Whether the gate checks the read: a code, test or Markdown file the repo indexes, whatever the
    // index holds of it yet (decision 0068). The hook asks only about files over 16 KB on disk.
    let mut checked = false;
    // A read the gate is asked about is recorded even when the hook has stopped waiting, since
    // it then runs (ninth audit S3a). Not while the gate is switched off for the repo, by the
    // profile kept in memory: the read then gets what it got before the gate, and a read other
    // than a whole one (method `gate`) gets nothing (eleventh audit W1).
    let asks_gate = params["gate"].as_bool() == Some(true) && matches!(ask, Ask::Path(..));
    let mut gating = false;
    // A read's outline needs no code files: they are not worked out for it.
    let code = !matches!(ask, Ask::Path(..));
    let found = ops.with_code(&checkout, session.is_none(), code, |store, repo, code| {
        gating = asks_gate && crate::gate::enabled(&list, repo.profile.as_ref());
        let allowed = |key: &str| session.is_some_and(|s| ops.hints.allowed(s, agent, key));
        if !gating && (late() || method == "gate") {
            return Ok(None);
        }
        Ok(match (&ask, code) {
            (Ask::Brief(names, paths), Some(code)) => {
                brief(store, repo, code, names, paths)?.map(|b| (b, None))
            }
            (Ask::Name(name), Some(code)) => {
                let key = format!("name:{name}");
                match allowed(&key) {
                    true => search_note(store, repo, code, name)?.map(|n| (n, Some(key))),
                    false => None,
                }
            }
            // A read other than a whole one is checked only as a repeat, which needs no outline
            // (decision 0068).
            (Ask::Path(rel, _), _) if method == "gate" => {
                checked = gated_file(repo, rel);
                None
            }
            // No note is given for a Markdown file: without the gate its outline is not needed.
            (Ask::Path(rel, _), _) if !gating && markdown(rel) => None,
            (Ask::Path(rel, _), _) => {
                let mut lap = crate::trace::Lap::start();
                match read_note(store, &checkout, repo, rel)? {
                    ReadNote::Never => {}
                    ReadNote::Done(o) => (checked, outline) = (true, o),
                    ReadNote::Unviewed => (checked, unviewed) = (true, true),
                }
                lap.lap("outline");
                None
            }
            (_, None) => None,
        })
    })?;
    // A worktree with no view yet: the file is hashed with the store's lock released, and the
    // lock taken again only to begin the snapshot the hash is looked up in (decision 0062).
    if let (Ask::Path(rel, _), true) = (&ask, unviewed)
        && let Some(hash) = unviewed_hash(&checkout, rel, || late() && !gating)?
    {
        outline =
            ops.with_snapshot(|store| blob_outline(store, &hash, Source::File, markdown(rel)))?;
    }
    // The read gate (decision 0048), when the hook asks for it and it is on for the repo. A file
    // with no outline (its new content not indexed yet, say) is still checked for repeats
    // (decision 0068).
    if let (Ask::Path(rel, shown), Some(session), true) = (&ask, session, checked && gating)
        && let Some(answer) = gate(
            ops,
            params,
            method,
            session,
            &checkout,
            rel,
            shown,
            outline.as_ref(),
            &late,
        )
    {
        ops.refresh_later(&checkout);
        return Ok(answer);
    }
    let found = match &ask {
        // By the path the note shows: another worktree's file of the same name is another file.
        Ask::Path(rel, shown) if method == "hint" => {
            let key = format!("path:{shown}");
            outline
                .filter(|_| session.is_some_and(|s| ops.hints.allowed(s, agent, &key)))
                .and_then(|o| size_note(rel, shown, o.lines, &o.symbols))
                .map(|n| (n, Some(key)))
        }
        Ask::Path(..) => None,
        _ => found,
    };
    // The hook answered from the index as it is; the next one should find it up to date.
    if session.is_some() {
        ops.refresh_later(&checkout);
    }
    let Some(session) = session else {
        return Ok(Value::String(found.map_or_else(
            || "nothing in the text names a file or symbol Beacon knows here".to_string(),
            |(b, _)| b,
        )));
    };
    let Some((text, key)) = found else {
        return Ok(Value::Null);
    };
    if late() {
        return Ok(Value::Null);
    }
    if let Some(key) = &key
        && !ops.hints.take(session, agent, key, Instant::now())
    {
        return Ok(Value::Null);
    }
    let action = if method == "brief" { "brief" } else { "hint" };
    let logged = match &ask {
        Ask::Path(rel, _) => Some(rel.as_str()),
        _ => None,
    };
    let _ = ops.with_state(|state| {
        crate::hook::record(
            state,
            session,
            &checkout,
            tool,
            action,
            logged,
            Some(text.len()),
            params["agent"].as_str(),
        )
    });
    Ok(Value::String(text))
}

/// What a `hint` or `brief` request asks about.
enum Ask<'a> {
    /// The names and the repo-relative paths a prompt names.
    Brief(Vec<String>, Vec<String>),
    /// A search for this name.
    Name(&'a str),
    /// A whole read of this repo-relative path, and the path the note names it by.
    Path(String, String),
}

/// Whether `path` (absolute) lies in the worktree at `root`, by its text with `.` and `..`
/// resolved, ignoring case: under `root`, or under `cwd`, the folder the hook ran in, which is
/// inside it. Globs and paths that do not exist yet count by their text.
fn within(root: &str, cwd: &str, path: &str) -> bool {
    let p = crate::profile::same_dir(&crate::rules::lexical(path));
    [root, cwd].iter().any(|base| {
        let b = crate::profile::same_dir(&crate::rules::lexical(base));
        p.strip_prefix(&b)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// The start of `text`, at most `max` bytes, cut on a character boundary.
fn prefix(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The code files of one worktree's effective view that `locate` may return (indexed, not
/// hidden by the profile), by blob. The daemon keeps one per worktree while its profile and view
/// stay the same.
pub struct Code {
    files: SharedFiles,
    by_blob: HashMap<i64, Vec<usize>>,
}

impl Code {
    /// The code files of the view of the worktree with id `worktree`.
    pub fn of(store: &Store, worktree: i64, repo: &Repo) -> Result<Code> {
        let files = store::files_shared(store, worktree)?;
        let mut by_blob: HashMap<i64, Vec<usize>> = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            if locate::visible(f, repo, "code") {
                by_blob.entry(f.blob_id).or_default().push(i);
            }
        }
        Ok(Code { files, by_blob })
    }

    /// The symbols named exactly `name` in these files, each with every file holding its blob,
    /// through the `symbol_name` index; in no particular order.
    pub fn named(&self, store: &Store, name: &str) -> Result<Vec<(&File, StoredSymbol)>> {
        let mut out = Vec::new();
        for s in store::symbols_named(store, name)? {
            for &i in self.by_blob.get(&s.blob_id).into_iter().flatten() {
                out.push((&self.files[i], s.clone()));
            }
        }
        Ok(out)
    }
}

/// The definitions of `name`: the symbols named exactly so in the code files of the worktree's
/// effective view that `locate` may return, each with a file holding it; empty when the
/// worktree was never synced. For many names of one worktree, build [`Code::of`] once and call
/// [`Code::named`].
pub fn definitions(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    name: &str,
) -> Result<Vec<(File, StoredSymbol)>> {
    let Some(id) = store.worktree_id(&checkout.root)? else {
        return Ok(Vec::new());
    };
    let code = Code::of(store, id, repo)?;
    let found = code.named(store, name)?;
    Ok(found.into_iter().map(|(f, s)| (f.clone(), s)).collect())
}

/// `locate`'s ranking of the code symbols named exactly `name` (with `parent`, only methods of
/// it): the order its stage 1 gives them, best first, one per file and line.
fn exact(
    store: &Store,
    repo: &Repo,
    code: &Code,
    name: &str,
    parent: Option<&str>,
) -> Result<Vec<(File, StoredSymbol)>> {
    // The modules a query of this one word picks, as `locate::scope` works them out.
    let terms = locate::terms_of(name);
    let picked: Vec<&str> = repo
        .modules
        .iter()
        .filter(|m| locate::picks(m, &terms))
        .map(|m| m.name.as_str())
        .collect();
    let found: Vec<(&File, StoredSymbol)> = code
        .named(store, name)?
        .into_iter()
        .filter(|(_, s)| parent.is_none_or(|p| s.parent.as_deref() == Some(p)))
        .collect();
    let hits = locate::rank_definitions(found, |f| {
        let in_picked = repo
            .module_of(&f.path)
            .is_some_and(|m| picked.contains(&m.name.as_str()));
        locate::place_bonus(&f.path, &terms, in_picked)
    });
    Ok(hits.into_iter().map(|(f, s)| (f.clone(), s)).collect())
}

/// A symbol's pointer line, its body without the doc and cut to `BODY_CHARS`.
fn line(f: &File, s: &StoredSymbol) -> String {
    let body = pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), None);
    let body = pointer::clip(&body, BODY_CHARS);
    pointer::format(&f.path, s.start, s.end, &body, &f.hash)
}

/// A symbol's line in a brief: its place, kind and the name the prompt gave, nothing of its
/// text. A brief stands in a subagent's prompt, where the task stands, so it carries no
/// signature, initialiser or string from the repo's files.
fn brief_line(f: &File, s: &StoredSymbol, word: &str) -> String {
    pointer::format(
        &f.path,
        s.start,
        s.end,
        &format!("{} {word}", s.kind),
        &f.hash,
    )
}

/// `1 more definition`, `2 more definitions of <name>`.
fn more_definitions(n: usize, of: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    match of {
        "" => format!("{n} more definition{s}"),
        _ => format!("{n} more definition{s} of {of}"),
    }
}

/// `path:start-end`, as `read` takes it.
fn range(f: &File, s: &StoredSymbol) -> String {
    format!("{}:{}-{}", f.path, s.start, s.end)
}

/// The note beside a search for `name`, when it is the exact name of a symbol in the
/// worktree's code defined in at most `MAX_DEFINITIONS` places: up to three pointer lines,
/// best first, within `NOTE_MAX` bytes.
fn search_note(store: &Store, repo: &Repo, code: &Code, name: &str) -> Result<Option<String>> {
    let hits = exact(store, repo, code, name, None)?;
    if hits.len() > MAX_DEFINITIONS {
        return Ok(None);
    }
    let Some((f, s)) = hits.first() else {
        return Ok(None);
    };
    let tail = format!(
        "Beacon's read tool with {} returns just those lines; its locate tool finds a name like this in one call, and its occurrences tool lists every line using it.",
        range(f, s)
    );
    let mut shown = hits.len().min(SEARCH_LINES);
    loop {
        let lines: Vec<String> = hits[..shown].iter().map(|(f, s)| line(f, s)).collect();
        let more = match hits.len() - shown {
            0 => String::new(),
            n => format!("\n({})", more_definitions(n, "")),
        };
        let note = format!("Beacon knows {name}:\n{}{more}\n{tail}", lines.join("\n"));
        if note.len() <= NOTE_MAX || shown == 1 {
            return Ok((note.len() <= NOTE_MAX).then_some(note));
        }
        shown -= 1;
    }
}

/// What `read_note` found under the store's lock.
pub(crate) enum ReadNote {
    /// Not a file the read gate checks or a note is given for (`gated_file`).
    Never,
    /// The file's outline, or none: not indexed (yet), not in the view, or not over 16 KB.
    Done(Option<Outline>),
    /// The worktree has no view yet: the file is to be hashed (`unviewed_hash`) with the lock
    /// released, and its blob looked up (`blob_outline`).
    Unviewed,
}

/// What a read note and the read gate tell of a large indexed file: its line count and its
/// symbols, in file order; of a Markdown file, its sections instead.
pub(crate) struct Outline {
    lines: usize,
    symbols: Vec<StoredSymbol>,
    sections: Vec<StoredSection>,
    /// The blob it was read from.
    hash: git::Hash,
    /// Where that blob came from, for telling whether it is the file on disk now.
    source: Source,
}

/// Where an outline's blob came from (second look X2).
#[derive(Clone, Copy)]
enum Source {
    /// The view's git index row.
    Index,
    /// The view's overlay row, with the size and modification time sync kept with it, if any.
    Overlay(Option<git::Stat>),
    /// A worktree with no view: the git index entry's blob, which `unviewed_hash` found the
    /// file is.
    File,
}

/// The outline of `path` for a whole read's note or the read gate, when it is an indexed code,
/// test or Markdown file larger than `LARGE_READ_BYTES`.
pub(crate) fn read_note(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    path: &str,
) -> Result<ReadNote> {
    if !gated_file(repo, path) {
        return Ok(ReadNote::Never);
    }
    // A worktree no Beacon tool has run in has no view until the refresh after the hook's
    // first answer.
    let Some(id) = store.worktree_id(&checkout.root)? else {
        return Ok(ReadNote::Unviewed);
    };
    let files = store::files_shared(store, id)?;
    Ok(ReadNote::Done(
        match files.iter().find(|f| f.path == path) {
            Some(f) => {
                let source = match f.overlay {
                    true => Source::Overlay(store::overlay_stat(store, id, path)?),
                    false => Source::Index,
                };
                blob_outline(store, &f.hash, source, markdown(path))?
            }
            None => None,
        },
    ))
}

/// Whether the read gate checks reads of `path` (when over 16 KB on disk): a code, test or
/// Markdown file the repo's profile does not keep out of the index.
fn gated_file(repo: &Repo, path: &str) -> bool {
    (matches!(store::kind_name(path).as_str(), "code" | "test") || markdown(path))
        && !repo.never_indexed(path)
}

/// Whether `path` is a Markdown file the index keeps sections of (`md::keeps_sections`).
fn markdown(path: &str) -> bool {
    crate::index::md::keeps_sections(&store::kind_name(path), path)
}

/// For a worktree with no view yet, the blob of its file `path` as it is now, when the view
/// would hold it (a regular file of the worktree's git index), the file is that entry's blob
/// (`git::unchanged_blob`: by its stat, else by its bytes as they are) and an indexed blob over
/// `LARGE_READ_BYTES` can come from it; `None` once the hook has given up (`late`). A changed
/// file, or one git would convert, gets nothing: no clean filter (git-lfs, for one) or other
/// conversion runs on this path, since one may write into the repo (decision 0003). Run without
/// the store's lock: it opens the repo, reads its git index and at most reads the file. A
/// subagent's new worktree shares nearly every content with the checkout it was made from.
fn unviewed_hash(
    checkout: &Checkout,
    path: &str,
    late: impl Fn() -> bool,
) -> Result<Option<git::Hash>> {
    let size = match std::fs::metadata(Path::new(&checkout.root).join(path)) {
        Ok(m) if m.is_file() => m.len(),
        _ => return Ok(None),
    };
    // The blob of a file git converted when it was added (CRLF to LF) is at most half smaller;
    // a blob over `index::MAX_SIZE` is never indexed.
    if !worth_hashing(size) || late() {
        return Ok(None);
    }
    Ok(match git::unchanged_blob(checkout, path)? {
        Some(git::Unchanged::Stat(hash) | git::Unchanged::Content(hash)) => Some(hash),
        None => None,
    })
}

/// Whether a working-tree file of `size` bytes can give an indexed blob a read note is given
/// for: over `LARGE_READ_BYTES`, at most twice `index::MAX_SIZE`.
fn worth_hashing(size: u64) -> bool {
    size > LARGE_READ_BYTES && size <= 2 * crate::index::MAX_SIZE as u64
}

/// The outline of the blob `hash` from `source`, when it is indexed and larger than
/// `LARGE_READ_BYTES`: its symbols, or its sections when it is `markdown`.
fn blob_outline(
    store: &Store,
    hash: &git::Hash,
    source: Source,
    markdown: bool,
) -> Result<Option<Outline>> {
    let row: Option<(i64, i64, Option<i64>, Option<i64>)> = store
        .conn
        .query_row(
            "SELECT id, state, size, lines FROM blob WHERE hash = ?1",
            [&hash[..]],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (blob, lines) = match row {
        Some((id, store::INDEXED, Some(size), lines)) if size as u64 > LARGE_READ_BYTES => {
            (id, lines.unwrap_or(0) as usize)
        }
        _ => return Ok(None),
    };
    let (symbols, sections) = match markdown {
        true => (Vec::new(), store::sections_of(store, blob)?),
        false => (store::symbols_of(store, blob)?, Vec::new()),
    };
    Ok(Some(Outline {
        lines,
        symbols,
        sections,
        hash: *hash,
        source,
    }))
}

/// The text of a read note for `path` of `lines` lines and `symbols` (in file order), naming
/// `shown` in the `read` example; `None` when there is no symbol to name or the note cannot fit
/// in `NOTE_MAX` bytes.
fn size_note(path: &str, shown: &str, lines: usize, symbols: &[StoredSymbol]) -> Option<String> {
    outline_text(path, shown, lines, symbols, READ_SYMBOLS, NOTE_MAX)
}

/// The reason the read gate gives for holding back the first whole read of `path` by `tool`,
/// within `DENY_MAX` bytes (decision 0068): first the one or two symbols the agent most likely
/// wants (`wanted`, from `recent`, what its last `locate` calls asked and pointed to), each with
/// the exact ranged `Read` and Beacon's `read` that return it; then the other symbols, up to
/// `DENY_SYMBOLS` of them, largest first; then `EDIT_FIRST`, how to get ready for an Edit; then
/// what the same read tried again does. To fit, the other symbols are dropped from the end, then
/// the second pick, then the first; then the same again without `EDIT_FIRST`. `None` when no
/// symbol can be named. `r`: what the same read tried again returns, as the reason says:
/// all of the file, only part of it when that is known (second look X3), else what the tool may
/// cut. A Markdown file's outline is its sections (`deny_sections_text`).
fn deny_whole_text(
    path: &str,
    shown: &str,
    o: &Outline,
    tool: &str,
    r: &crate::gate::Returned,
    recent: &crate::gate::Recent,
) -> Option<String> {
    let again = match (r.lines == Some(crate::rules::Lines::Whole), tool, r.cut) {
        (true, _, _) => {
            "If you really need all of it, read the whole file again: the same read goes ahead \
             the second time."
        }
        (false, "Read", true) => {
            "The same read tried again goes ahead, but Read returns only the start of a file \
             this large (at most 2,000 lines and 25,000 tokens; nothing of a file over 256 KB): \
             read the rest with offset and limit."
        }
        (false, "Read", false) => {
            "The same read tried again goes ahead, but Read may return only the start of a file \
             this large (a PARTIAL view, at most 25,000 tokens): if so, read the rest with offset \
             and limit."
        }
        (false, _, true) => {
            "The same read tried again goes ahead, but the shell keeps at most 30,000 characters \
             of a command's output, and this file is larger: read it in parts with Read's offset \
             and limit."
        }
        (false, _, false) => {
            "The same read tried again goes ahead; the shell keeps at most 30,000 characters of \
             a command's output."
        }
    };
    if !o.sections.is_empty() {
        return deny_sections_text(path, shown, o, again, recent);
    }
    let (ranked, within) = largest(&o.symbols, o.lines);
    let within = within.map_or_else(String::new, |s| {
        format!(", most of them in {} {}-{}", qualified(s), s.start, s.end)
    });
    let head = format!(
        "Beacon: {path} has {} lines{within}. This whole read was held back to save context: \
         read only the part you need, for example:",
        o.lines
    );
    let any = format!("Any lines: Beacon's read with {shown}:<start>-<end>.");
    // How to get ready for an Edit is dropped last: only when not one ranged read fits beside it.
    for edit in [format!("\n{EDIT_FIRST}"), String::new()] {
        let mut picks = wanted(&o.symbols, o.lines, &o.hash, &ranked, recent);
        while !picks.is_empty() {
            let reads: Vec<String> = picks
                .iter()
                .map(|(s, why)| {
                    let name = qualified(s);
                    pick_line(&name, s.start, s.end, why, &format!("{shown}#{name}"))
                })
                .collect();
            let reads = reads.join("\n");
            // The other symbols, largest first, dropped from the end until the reason fits.
            let others: Vec<&StoredSymbol> = ranked
                .iter()
                .filter(|s| !picks.iter().any(|(p, _)| std::ptr::eq(*p, **s)))
                .copied()
                .collect();
            for count in (0..=others.len().min(DENY_SYMBOLS)).rev() {
                let list = match count {
                    0 => String::new(),
                    _ => {
                        let names: Vec<String> = others[..count]
                            .iter()
                            .map(|s| format!("{} {}-{}", qualified(s), s.start, s.end))
                            .collect();
                        let more = match others.len() - count {
                            0 => String::new(),
                            n => format!(" and {n} more"),
                        };
                        format!("Other symbols: {}{more}. ", names.join(", "))
                    }
                };
                let text = format!("{head}\n{reads}\n{list}{any}{edit}\n{again}");
                if text.len() <= DENY_MAX {
                    return Some(text);
                }
            }
            picks.pop();
        }
    }
    None
}

/// The whole read's deny for a Markdown file (decision 0048, 2026-12-04), within `DENY_MAX`
/// bytes: first the one or two sections the agent most likely wants by what its last `locate`
/// calls pointed to or asked (`wanted`; no section is guessed), each with the ranged `Read` and
/// Beacon's `read` that return it; then the file's headings, indented by level, with their lines;
/// then `EDIT_FIRST` and `again`. To fit, the deepest levels of headings are dropped first, down
/// to the shallowest level whose headings, with those above it, still split the file (`splits`,
/// audit 38 S1); at that level headings are cut from the end (counted), never before the first
/// one whose section is at most half the file; then the second pick, then the first; then the
/// same again without `EDIT_FIRST`; else no deny. `None` too when the file is not split.
fn deny_sections_text(
    path: &str,
    shown: &str,
    o: &Outline,
    again: &str,
    recent: &crate::gate::Recent,
) -> Option<String> {
    let heads: Vec<&StoredSection> = o.sections.iter().filter(|s| s.level > 0).collect();
    if !splits(&heads, o.lines) {
        return None;
    }
    let half = |s: &StoredSection| (s.end.saturating_sub(s.start) + 1) * 2 <= o.lines;
    let top = heads.iter().map(|s| s.level).min()?;
    let deepest = heads.iter().map(|s| s.level).max()?;
    // The shallowest level whose headings, with those above it, split the file (the deepest
    // does, as the whole outline does).
    let cut = (top..=deepest).find(|&d| {
        let above: Vec<&StoredSection> = heads.iter().copied().filter(|s| s.level <= d).collect();
        splits(&above, o.lines)
    })?;
    // How many sections `read` would find by each heading and each trail (`docs::named`).
    let mut by_heading: HashMap<String, usize> = HashMap::new();
    let mut by_trail: HashMap<String, usize> = HashMap::new();
    for s in &o.sections {
        let heading = crate::docs::last_heading(&s.trail).to_lowercase();
        *by_heading.entry(heading).or_default() += 1;
        *by_trail.entry(s.trail.to_lowercase()).or_default() += 1;
    }
    // A heading another section shares is named by its trail; a trail another section shares,
    // or an empty heading, is read by its lines.
    let pick = |s: &StoredSection, why: &str| {
        let heading = crate::docs::last_heading(&s.trail);
        let (name, target) = if heading.is_empty() || by_trail[&s.trail.to_lowercase()] > 1 {
            (s.trail.as_str(), format!("{shown}:{}-{}", s.start, s.end))
        } else if by_heading[&heading.to_lowercase()] > 1 {
            (s.trail.as_str(), format!("{shown}#{}", s.trail))
        } else {
            (heading, format!("{shown}#{heading}"))
        };
        pick_line(name, s.start, s.end, why, &target)
    };
    let intro = format!(
        "Beacon: {path} has {} lines in {} sections. This whole read was held back to save \
         context: read only the sections you need",
        o.lines,
        heads.len()
    );
    let any = match by_heading.values().any(|n| *n > 1) {
        false => format!(
            "Any section: Beacon's read with {shown}#<heading>, or Read with offset <start> and \
             limit <lines>."
        ),
        true => format!(
            "Any section: Beacon's read with {shown}#<heading> (a repeated heading by its trail, \
             <parent> > <heading>, or by {shown}:<start>-<end>), or Read with offset <start> and \
             limit <lines>."
        ),
    };
    // How to get ready for an Edit is dropped last: only when not even the outline fits beside it.
    for any in [format!("{any}\n{EDIT_FIRST}"), any.clone()] {
        let mut picks = wanted(&o.sections, o.lines, &o.hash, &[], recent);
        loop {
            let reads: Vec<String> = picks.iter().map(|(s, why)| pick(s, why)).collect();
            let lead = match reads.is_empty() {
                true => format!("{intro}."),
                false => format!("{intro}, for example:\n{}", reads.join("\n")),
            };
            let fixed = format!("{lead}\nSections:\n").len() + 1 + any.len() + 1 + again.len();
            let room = DENY_MAX.saturating_sub(fixed);
            for depth in (cut..=deepest).rev() {
                let listed = heads.iter().filter(|s| s.level <= depth);
                let total = listed.clone().count();
                // The fewest headings to list at the cut level: up to the first that splits.
                let fewest = match depth == cut {
                    true => listed
                        .clone()
                        .position(|s| half(s))
                        .map_or(total, |i| i + 1),
                    false => total,
                };
                // One pass: headings are added while they fit, so a huge outline costs what fits.
                let mut lines: Vec<String> = Vec::new();
                let mut used = 0;
                let mut fits = None;
                for s in listed {
                    let indent = "  ".repeat(usize::from(s.level - top));
                    let heading = crate::docs::last_heading(&s.trail);
                    let line = format!("{indent}{heading} {}-{}", s.start, s.end);
                    used += line.len() + usize::from(!lines.is_empty());
                    if used > room {
                        break;
                    }
                    lines.push(line);
                    let more = match heads.len() - lines.len() {
                        0 => 0,
                        n => format!("\n({n} more headings left out)").len(),
                    };
                    if lines.len() >= fewest && used + more <= room {
                        fits = Some(lines.len());
                    }
                }
                if let Some(count) = fits {
                    let more = match heads.len() - count {
                        0 => String::new(),
                        n => format!("\n({n} more headings left out)"),
                    };
                    return Some(format!(
                        "{lead}\nSections:\n{}{more}\n{any}\n{again}",
                        lines[..count].join("\n")
                    ));
                }
            }
            if picks.pop().is_none() {
                break;
            }
        }
    }
    None
}

/// Whether the headings `heads` split a file of `lines` lines enough to outline it: the sections
/// of at most half the file cover, together, at least half of its lines (no heading, one title
/// over it all, or one short section after a long preamble do not).
fn splits(heads: &[&StoredSection], lines: usize) -> bool {
    let mut parts: Vec<(usize, usize)> = heads
        .iter()
        .filter(|s| (s.end.saturating_sub(s.start) + 1) * 2 <= lines)
        .map(|s| (s.start, s.end))
        .collect();
    parts.sort_unstable();
    let (mut covered, mut reach) = (0, 0);
    for (a, b) in parts {
        let a = a.max(reach + 1);
        if b >= a {
            covered += b + 1 - a;
        }
        reach = reach.max(b);
    }
    lines > 0 && covered * 2 >= lines
}

/// One line of the whole read's deny offering a part of the file: its `name`, lines and why,
/// with the ranged `Read` and Beacon's `read` of `target` that return it (decision 0068).
fn pick_line(name: &str, start: usize, end: usize, why: &str, target: &str) -> String {
    format!(
        "- {name} {start}-{end}{why}: Read with offset {start} and limit {}, or Beacon's read \
         with {target}",
        end + 1 - start
    )
}

/// A part of a file the whole read's deny may name first: a symbol, or a Markdown section.
trait Part {
    /// Its first and last lines.
    fn lines(&self) -> (usize, usize);
    /// What a query word is matched against: a symbol's name, a section's heading.
    fn name(&self) -> &str;
}

impl Part for StoredSymbol {
    fn lines(&self) -> (usize, usize) {
        (self.start, self.end)
    }
    fn name(&self) -> &str {
        &self.name
    }
}

impl Part for StoredSection {
    fn lines(&self) -> (usize, usize) {
        (self.start, self.end)
    }
    fn name(&self) -> &str {
        crate::docs::last_heading(&self.trail)
    }
}

/// The most symbols the whole read's deny names first, with their ranged reads.
const WANTED: usize = 2;

/// The parts of a file of `lines` lines (its symbols or sections, `items`, of the blob `hash`)
/// the agent most likely wants (decision 0068), at most `WANTED`, each with why when it is not a
/// guess: first the smallest holding the lines of each pointer its last `locate` answers named in
/// the file, newest first, when the pointer's hash is a prefix of the outline's blob (into this
/// version of the file); then those whose names hold a word of its last queries (the name itself
/// first); then the largest of `ranked`. None spans more than half the file (reading it would be
/// reading the file) unless every one does.
fn wanted<'a, T: Part>(
    items: &'a [T],
    lines: usize,
    hash: &git::Hash,
    ranked: &[&'a T],
    recent: &crate::gate::Recent,
) -> Vec<(&'a T, &'static str)> {
    let span = |s: &T| s.lines().1.saturating_sub(s.lines().0) + 1;
    let part = |s: &&T| span(s) * 2 <= lines;
    let mut picks: Vec<(&T, &'static str)> = Vec::new();
    let mut add = |s: &'a T, why: &'static str| {
        if picks.len() < WANTED && !picks.iter().any(|(p, _)| std::ptr::eq(*p, s)) {
            picks.push((s, why));
        }
    };
    // A pointer into another version of the file (made before an edit) names other lines.
    let blob = crate::pointer::hex(hash);
    for &(a, b, _) in recent.pointers.iter().filter(|(.., h)| blob.starts_with(h)) {
        if let Some(s) = items
            .iter()
            .filter(part)
            .filter(|s| s.lines().0 <= a && b <= s.lines().1)
            .min_by_key(|s| span(s))
        {
            add(s, " (your last locate pointed here)");
        }
    }
    for w in &recent.words {
        let mut named: Vec<&T> = items
            .iter()
            .filter(part)
            .filter(|s| s.name().to_lowercase().contains(w.as_str()))
            .collect();
        named.sort_by_key(|s| (s.name().to_lowercase() != *w, s.lines().0));
        for s in named {
            add(s, " (named like your last locate query)");
        }
    }
    for s in ranked.iter().filter(|s| part(s)) {
        add(s, "");
    }
    // Every symbol spans more than half of it: the largest, as before.
    if let Some(s) = ranked.first() {
        add(s, "");
    }
    picks
}

/// The reason the read gate gives for holding back a repeat read of `lines` of `shown`.
fn deny_repeat_text(shown: &str, lines: crate::rules::Lines) -> String {
    format!(
        "Beacon held back this read: you already read {} of {shown} in this session, and the \
         file has not changed since. Use what you read then. If you really need it again, make \
         the same read again: it goes ahead the second time.",
        crate::gate::describe(lines)
    )
}

/// Whether the outline `o`'s blob is the file `rel` (at `full`) on disk now (ninth audit S2), by
/// sync's own rule (second look X2): an overlay row's blob when the file's size and modification
/// time are the ones sync kept with it, a git index row's blob when the file is still that
/// entry's (`git::unchanged_blob`), an unviewed worktree's blob as `unviewed_hash` just found it.
/// Nothing is hashed through git's filters, so line endings git converts change nothing; anything
/// else is not current, and the whole read goes ahead.
fn current(checkout: &Checkout, rel: &str, full: &Path, o: &Outline) -> bool {
    match o.source {
        Source::File => true,
        Source::Overlay(kept) => kept.is_some() && git::file_stat(full) == kept,
        Source::Index => matches!(
            git::unchanged_blob(checkout, rel),
            Ok(Some(git::Unchanged::Stat(h) | git::Unchanged::Content(h))) if h == o.hash
        ),
    }
}

/// The read gate's answer (decision 0048) for a read of `rel` (`shown` as the agent's `read`
/// takes it) with the outline `o`, if the index has one: `{"deny": reason}` for the first whole
/// read (the hook's `hint`; only with an outline) or a repeat read (with or without one, decision
/// 0068), null when the read goes ahead (a whole read the gate lets through gets no note
/// either). Each answer that holds a read back, and the read
/// that goes ahead after a held-back whole read, is logged in `touch` (`gate-whole`,
/// `gate-repeat`, `gate-then-whole`, `gate-then-ranged`). `None` when the gate does not apply:
/// the hook did not ask for it (an older hook, or an agent whose definition cannot call
/// Beacon's tools), the request names no lines, or the file cannot be read. The caller does not
/// call it while the gate is switched off for the repo (`gate::enabled`).
///
/// A read that goes ahead is recorded as what the tool returns of it, measured from the file on
/// disk (`gate::measure`, second look X1). A whole read is held back for its outline only when
/// the outline's blob is the file on disk (`current`, ninth audit S2): after an edit the view may
/// still hold the old content, whose line numbers would send the agent to the wrong lines. A deny
/// the hook stopped waiting for while its row was written is taken back, row and all (S3b): the
/// read runs.
#[allow(clippy::too_many_arguments)]
fn gate(
    ops: &Ops,
    params: &Value,
    method: &str,
    session: &str,
    checkout: &Checkout,
    rel: &str,
    shown: &str,
    o: Option<&Outline>,
    late: &impl Fn() -> bool,
) -> Option<Value> {
    if params["gate"].as_bool() != Some(true) {
        return None;
    }
    let lines = crate::gate::from_value(&params["range"])?;
    let full = format!("{}/{rel}", checkout.root);
    let stamp = crate::gate::stamp(Path::new(&full))?;
    let tool = params["tool"].as_str().unwrap_or_default();
    // An older hook sends no `plain`: its reads are taken as plain, as before.
    let plain = params["plain"].as_bool() != Some(false);
    let returned = crate::gate::measure(Path::new(&full), stamp.0, tool, lines, plain);
    let recorded = returned.lines;
    let agent = params["agent"].as_str();
    let whole = match (method, o) {
        ("hint", Some(o))
            if lines == crate::rules::Lines::Whole
                && !late()
                && current(checkout, rel, Path::new(&full), o) =>
        {
            let recent = ops
                .gates
                .recent(session, agent.unwrap_or_default(), &checkout.root, rel);
            deny_whole_text(rel, shown, o, tool, &returned, &recent)
        }
        _ => None,
    };
    let verdict = ops.gates.check(
        session,
        agent.unwrap_or_default(),
        &full,
        stamp,
        lines,
        recorded,
        whole.is_some(),
        Instant::now(),
        late,
    );
    let (action, reason) = match (verdict, whole) {
        (crate::gate::Verdict::DenyWhole, Some(text)) => ("gate-whole", Some(text)),
        (crate::gate::Verdict::DenyRepeat, _) => {
            ("gate-repeat", Some(deny_repeat_text(shown, lines)))
        }
        (crate::gate::Verdict::Pass(Some(follow)), _) => (follow, None),
        _ => return Some(Value::Null),
    };
    let log = |action: &str, bytes: Option<usize>| {
        ops.with_state(|state| {
            crate::hook::record(
                state,
                session,
                checkout,
                tool,
                action,
                Some(rel),
                bytes,
                agent,
            )?;
            Ok(state.conn().last_insert_rowid())
        })
    };
    let row = log(action, reason.as_ref().map(String::len));
    let Some(reason) = reason else {
        return Some(Value::Null);
    };
    if late() {
        if let Ok(row) = row {
            let _ = ops.with_state(|state| {
                state
                    .conn()
                    .execute("DELETE FROM touch WHERE rowid = ?1", [row])?;
                Ok(())
            });
        }
        let undone = ops.gates.undo(
            session,
            agent.unwrap_or_default(),
            &full,
            stamp,
            lines,
            recorded,
            action == "gate-whole",
        );
        if let Some(crate::gate::Verdict::Pass(Some(follow))) = undone {
            let _ = log(follow, None);
        }
        return Some(Value::Null);
    }
    Some(serde_json::json!({ "deny": reason }))
}

/// A read note's text for `path` of `lines` lines and `symbols`, naming at most `most` symbols
/// within `max` bytes.
fn outline_text(
    path: &str,
    shown: &str,
    lines: usize,
    symbols: &[StoredSymbol],
    most: usize,
    max: usize,
) -> Option<String> {
    let (ranked, within) = largest(symbols, lines);
    let first = ranked.first()?;
    let within = within.map_or_else(String::new, |s| {
        format!(", most of them in {} {}-{}", qualified(s), s.start, s.end)
    });
    let tail = format!(
        "Beacon's read tool with {shown}#{} returns one symbol.",
        qualified(first)
    );
    let mut count = ranked.len().min(most);
    loop {
        let names: Vec<String> = ranked[..count]
            .iter()
            .map(|s| format!("{} {}-{}", qualified(s), s.start, s.end))
            .collect();
        let more = match ranked.len() - count {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        let note = format!(
            "Beacon: {path} has {lines} lines{within}. Largest symbols: {}{more}. {tail}",
            names.join(", ")
        );
        if note.len() <= max || count == 1 {
            return (note.len() <= max).then_some(note);
        }
        count -= 1;
    }
}

/// A symbol's name as `read` takes it after `#`: `Parent.name` for a method or another
/// member, else its name.
fn qualified(s: &StoredSymbol) -> String {
    match &s.parent {
        Some(p) => format!("{p}.{}", s.name),
        None => s.name.clone(),
    }
}

/// The symbols a read note offers, largest first (by lines, then in file order): those no other
/// symbol of the file encloses, such as functions, classes, and in Rust the methods of `impl`
/// blocks. One of them spanning more than half the file's `lines` (a class that is the whole
/// file) is replaced by the symbols directly inside it, its methods; it is returned beside them.
fn largest(symbols: &[StoredSymbol], lines: usize) -> (Vec<&StoredSymbol>, Option<&StoredSymbol>) {
    let span = |s: &StoredSymbol| s.end.saturating_sub(s.start) + 1;
    let mut outer = outermost(symbols.iter());
    let big = outer
        .iter()
        .position(|s| span(s) * 2 > lines)
        .map(|i| outer[i]);
    let mut within = None;
    if let Some(big) = big {
        let inner = outermost(
            symbols
                .iter()
                .filter(|s| big.start <= s.start && s.end <= big.end)
                // Strictly inside: a symbol with the same lines (another declarator of the
                // same statement) is not one of its parts.
                .filter(|s| (s.start, s.end) != (big.start, big.end)),
        );
        if !inner.is_empty() {
            outer.retain(|s| !std::ptr::eq(*s, big));
            outer.extend(inner);
            within = Some(big);
        }
    }
    outer.sort_by(|a, b| span(b).cmp(&span(a)).then(a.start.cmp(&b.start)));
    (outer, within)
}

/// Of `symbols`, those no other one of them encloses, in file order. A symbol with the same
/// lines as an earlier one counts as enclosed by it.
fn outermost<'a>(symbols: impl Iterator<Item = &'a StoredSymbol>) -> Vec<&'a StoredSymbol> {
    let mut sorted: Vec<&StoredSymbol> = symbols.collect();
    // By start, the longest first: a symbol is enclosed when one seen before ends at or after it.
    sorted.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut reach = 0;
    let mut out = Vec::new();
    for s in sorted {
        if s.end > reach {
            out.push(s);
        }
        reach = reach.max(s.end);
    }
    out
}

/// The block for a subagent's prompt `text`: what Beacon knows about the files and symbols it
/// names, starting with `MARKER`, within `BRIEF_MAX` bytes; `None` when it names nothing
/// Beacon knows. Shared by the hook and `beacon brief`.
fn brief(
    store: &Store,
    repo: &Repo,
    code: &Code,
    names: &[String],
    paths: &[String],
) -> Result<Option<String>> {
    // The view is in path order (byte order, as SQLite sorts it).
    let files = &code.files;
    let named: Vec<&File> = paths
        .iter()
        .filter_map(|p| {
            let i = files.binary_search_by(|f| f.path.as_str().cmp(p)).ok()?;
            Some(&files[i])
        })
        .filter(|f| !repo.never_indexed(&f.path))
        .collect();
    let mut symbols = Vec::new();
    for word in names {
        let (parent, name) = match word.split_once('.') {
            Some((p, n)) => (Some(p), n),
            None => (None, word.as_str()),
        };
        let hits = exact(store, repo, code, name, parent)?;
        if hits.len() > MAX_DEFINITIONS {
            continue;
        }
        if let Some((f, s)) = hits.first() {
            symbols.push((f.clone(), s.clone(), word.clone(), hits.len() - 1));
        }
        if symbols.len() == BRIEF_SYMBOLS {
            break;
        }
    }
    if named.is_empty() && symbols.is_empty() {
        return Ok(None);
    }
    // The named files first, so on a tie a named file's module wins over a symbol's, and among
    // equals the first named.
    let mut votes: Vec<(&str, usize)> = Vec::new();
    let paths = named
        .iter()
        .map(|f| f.path.as_str())
        .chain(symbols.iter().map(|(f, ..)| f.path.as_str()));
    for p in paths {
        if let Some(m) = repo.module_of(p) {
            match votes.iter_mut().find(|(n, _)| *n == m.name) {
                Some(v) => v.1 += 1,
                None => votes.push((&m.name, 1)),
            }
        }
    }
    // Most votes; the first seen on a tie.
    let module = votes
        .iter()
        .fold(None, |best: Option<(&str, usize)>, &(n, c)| match best {
            Some((_, b)) if b >= c => best,
            _ => Some((n, c)),
        })
        .map(|(n, _)| n);
    let mut symbol_lines: Vec<String> = symbols
        .iter()
        .map(|(f, s, word, more)| match more {
            0 => brief_line(f, s, word),
            n => format!(
                "{}\n  ({})",
                brief_line(f, s, word),
                more_definitions(*n, word)
            ),
        })
        .collect();
    let mut file_lines: Vec<String> = named
        .iter()
        .map(|f| match repo.module_of(&f.path) {
            Some(m) => format!("{}: module {}, {} lines", f.path, m.name, f.lines),
            None => format!("{}: {} lines", f.path, f.lines),
        })
        .collect();
    // Only as many file lines as could fit at all.
    let mut room = BRIEF_MAX;
    file_lines.retain(|l| match room.checked_sub(l.len() + 1) {
        Some(left) => {
            room = left;
            true
        }
        None => {
            room = 0;
            false
        }
    });
    let module_line = module.map(|m| {
        // The profile's placeholder is for Beacon's own runs; a subagent gets the words.
        let test = repo
            .profile
            .as_ref()
            .and_then(|l| l.profile.tests.command.as_deref())
            .map(|c| format!("; tests run with {}", c.replace("{files}", "<test files>")))
            .unwrap_or_default();
        format!("Most of it is in module {m}: its pack is `pack {m}`{test}.")
    });
    let close = "Beacon's tools locate, read and impact answer where things are, what the lines are and who uses them, in place of grep and cat.";
    loop {
        let mut out = vec![MARKER.to_string()];
        if !symbol_lines.is_empty() {
            out.push("Symbols this task names:".to_string());
            out.extend(symbol_lines.iter().cloned());
        }
        if !file_lines.is_empty() {
            out.push("Files this task names:".to_string());
            out.extend(file_lines.iter().cloned());
        }
        out.extend(module_line.iter().cloned());
        out.push(close.to_string());
        let block = out.join("\n");
        if block.len() <= BRIEF_MAX {
            return Ok(Some(block));
        }
        // Cut from the end of the longer list until it fits.
        if symbol_lines.len() >= file_lines.len() && !symbol_lines.is_empty() {
            symbol_lines.pop();
        } else if file_lines.pop().is_none() {
            return Ok(None);
        }
        if symbol_lines.is_empty() && file_lines.is_empty() {
            return Ok(None);
        }
    }
}

/// Characters stripped from both ends of a word of a prompt.
const EDGES: &[char] = &[
    '`', '\'', '"', '(', ')', '[', ']', '{', '}', '<', '>', ',', ';', ':', '.', '!', '?', '*',
];

/// The repo-relative paths a prompt names, at most `BRIEF_PATHS`: words holding `/` or `\`,
/// without surrounding punctuation, a leading `./`, a trailing `:line` or `:start-end`, or the
/// worktree's root.
pub(crate) fn paths_in(text: &str, root: &str) -> Vec<String> {
    let root = format!("{root}/");
    let mut out: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for word in text.split_whitespace() {
        let w = word.trim_start_matches(|c| c != '.' && EDGES.contains(&c));
        let mut w = w.trim_end_matches(EDGES).replace('\\', "/");
        if !w.contains('/') {
            continue;
        }
        if let Some((p, tail)) = w.rsplit_once(':')
            && !tail.is_empty()
            && tail.chars().all(|c| c.is_ascii_digit() || c == '-')
        {
            w = p.to_string();
        }
        if let Some(rest) = strip_prefix_ignoring_case(&w, &root) {
            w = rest.to_string();
        }
        let w = w.strip_prefix("./").unwrap_or(&w).to_string();
        if !w.is_empty() && seen.insert(w.clone()) {
            out.push(w);
            if out.len() == BRIEF_PATHS {
                break;
            }
        }
    }
    out
}

/// `w` without `prefix` at its start, compared character by character ignoring case; cut where
/// the match ends in `w` itself, since a lower-cased character can be longer or shorter.
fn strip_prefix_ignoring_case<'a>(w: &'a str, prefix: &str) -> Option<&'a str> {
    let mut rest = w.chars();
    for p in prefix.chars() {
        let c = rest.next()?;
        if !c.to_lowercase().eq(p.to_lowercase()) {
            return None;
        }
    }
    Some(rest.as_str())
}

/// An identifier or `Class.method` of at least four characters.
fn is_name(w: &str) -> bool {
    w.len() >= 4
        && match w.split_once('.') {
            Some((a, b)) => is_identifier(a) && is_identifier(b),
            None => is_identifier(w),
        }
}

/// Whether a word of running text reads as a code name: camelCase or CamelCase (a lower-case
/// letter or a digit followed by an upper-case one, and some lower-case letter), snake_case, or
/// `Class.method` with a capital first.
fn looks_like_code(w: &str) -> bool {
    if let Some((a, _)) = w.split_once('.') {
        return a.starts_with(|c: char| c.is_ascii_uppercase());
    }
    let b = w.as_bytes();
    let camel = b
        .windows(2)
        .any(|p| (p[0].is_ascii_lowercase() || p[0].is_ascii_digit()) && p[1].is_ascii_uppercase())
        && b.iter().any(u8::is_ascii_lowercase);
    let snake = w.trim_matches('_').contains('_') && w.chars().any(|c| c.is_ascii_alphabetic());
    camel || snake
}

/// The names a prompt may mean as symbols, in the order they are looked up, at most
/// `BRIEF_LOOKUPS`: backticked names first (a trailing `()` dropped), then code-like words of
/// the running text, each once.
pub(crate) fn names_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |w: &str| {
        if is_name(w) && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
        out.len() == BRIEF_LOOKUPS
    };
    for (i, quoted) in text.split('`').enumerate() {
        if i % 2 == 1 && push(quoted.trim().trim_end_matches("()")) {
            return out;
        }
    }
    let words = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'));
    for w in words {
        let w = w.trim_matches('.');
        if looks_like_code(w) && push(w) {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(name: &str, parent: Option<&str>, start: usize, end: usize) -> StoredSymbol {
        StoredSymbol {
            blob_id: 1,
            name: name.to_string(),
            kind: "function".to_string(),
            parent: parent.map(str::to_string),
            signature: String::new(),
            start,
            end,
            exported: true,
            doc: None,
        }
    }

    /// The largest symbols come first, so a file that opens with one-line constants names its
    /// big functions, and the `read` example is the largest.
    #[test]
    fn a_read_note_lists_the_largest_symbols_first() {
        let symbols = [
            sym("ALPHA", None, 1, 1),
            sym("BETA", None, 2, 2),
            sym("GAMMA", None, 3, 3),
            sym("small", None, 5, 20),
            sym("huge", None, 22, 180),
            sym("middle", None, 182, 300),
        ];
        assert_eq!(
            size_note("src/a.ts", "src/a.ts", 300, &symbols).as_deref(),
            Some(
                "Beacon: src/a.ts has 300 lines. Largest symbols: huge 22-180, middle 182-300, \
                 small 5-20, ALPHA 1-1, BETA 2-2, GAMMA 3-3. Beacon's read tool with \
                 src/a.ts#huge returns one symbol."
            )
        );
    }

    /// A cart class that is most of its file, and a helper after it.
    fn cart() -> Outline {
        Outline {
            lines: 420,
            symbols: vec![
                sym("Cart", None, 1, 400),
                sym("total", Some("Cart"), 10, 60),
                sym("applyDiscount", Some("Cart"), 61, 90),
                sym("render", Some("Cart"), 91, 300),
                sym("helper", None, 401, 420),
            ],
            sections: Vec::new(),
            hash: [0; 20],
            source: Source::Index,
        }
    }

    /// What the agent's last `locate` calls told: pointers into `cart()`'s version of the file
    /// (its blob `[0; 20]`), and words.
    fn recent(pointers: &[(usize, usize)], words: &[&str]) -> crate::gate::Recent {
        crate::gate::Recent {
            pointers: pointers
                .iter()
                .map(|&(a, b)| (a, b, "0000000".to_string()))
                .collect(),
            words: words.iter().map(|w| w.to_string()).collect(),
        }
    }

    /// The whole read's deny for `cart()` and `recent`, `Read` returning all of it.
    fn cart_denied(recent: &crate::gate::Recent) -> String {
        let all = crate::gate::Returned {
            lines: Some(crate::rules::Lines::Whole),
            cut: false,
        };
        deny_whole_text("src/cart.ts", "src/cart.ts", &cart(), "Read", &all, recent).unwrap()
    }

    /// Decision 0068: the whole read's deny names first, with the ranged reads that return it,
    /// the symbol the agent's last `locate` pointed to (the smallest holding the pointer's lines,
    /// never one that is most of the file), then the largest; the others after.
    #[test]
    fn a_whole_read_deny_names_what_locate_pointed_to_first() {
        assert_eq!(
            cart_denied(&recent(&[(61, 90), (1, 400)], &["render"])),
            "Beacon: src/cart.ts has 420 lines, most of them in Cart 1-400. This whole read was \
             held back to save context: read only the part you need, for example:\n\
             - Cart.applyDiscount 61-90 (your last locate pointed here): Read with offset 61 and \
             limit 30, or Beacon's read with src/cart.ts#Cart.applyDiscount\n\
             - Cart.render 91-300 (named like your last locate query): Read with offset 91 and \
             limit 210, or Beacon's read with src/cart.ts#Cart.render\n\
             Other symbols: Cart.total 10-60, helper 401-420. Any lines: Beacon's read with \
             src/cart.ts:<start>-<end>.\n\
             Before an Edit, Read just the lines you change (offset and limit): Edit needs part \
             of the file read with Read; Beacon's read does not count.\n\
             If you really need all of it, read the whole file again: the same read goes ahead \
             the second time."
        );
    }

    /// Without a pointer into the file: a symbol named like a word of the agent's last queries,
    /// the name itself before one that only holds it; with nothing known, the largest two.
    #[test]
    fn a_whole_read_deny_falls_back_on_query_words_then_the_largest() {
        let named = cart_denied(&recent(&[], &["helper", "discount"]));
        let lines: Vec<&str> = named.lines().collect();
        assert!(
            lines[1].starts_with("- helper 401-420 (named like your last locate query): Read with offset 401 and limit 20,"),
            "{named}"
        );
        assert!(
            lines[2].starts_with("- Cart.applyDiscount 61-90 (named like your last locate query):"),
            "{named}"
        );
        let guessed = cart_denied(&recent(&[], &[]));
        let lines: Vec<&str> = guessed.lines().collect();
        assert!(lines[1].starts_with("- Cart.render 91-300: Read with offset 91 and limit 210,"));
        assert!(lines[2].starts_with("- Cart.total 10-60: Read with offset 10 and limit 51,"));
        assert!(
            lines[3].starts_with("Other symbols: Cart.applyDiscount 61-90, helper 401-420."),
            "{guessed}"
        );
    }

    /// Audit 30 G3: a pointer whose hash is not a prefix of the outline's blob was made of
    /// another version of the file (before an edit moved its lines): it is not used, and the
    /// words, then the largest, are picked; a pointer into this version is picked.
    #[test]
    fn a_whole_read_deny_uses_only_pointers_into_this_version() {
        let with = |hash: &str, words: &[&str]| crate::gate::Recent {
            pointers: vec![(61, 90, hash.to_string())],
            words: words.iter().map(|w| w.to_string()).collect(),
        };
        let line = |text: &str, i: usize| text.lines().nth(i).unwrap().to_string();
        let stale = cart_denied(&with("abc1234", &["helper"]));
        assert!(
            line(&stale, 1).starts_with("- helper 401-420 (named like your last locate query):"),
            "{stale}"
        );
        assert!(!stale.contains("pointed here"), "{stale}");
        let stale = cart_denied(&with("abc1234", &[]));
        assert!(
            line(&stale, 1).starts_with("- Cart.render 91-300: Read"),
            "{stale}"
        );
        let full = "0".repeat(40);
        for hash in ["0000", full.as_str()] {
            let current = cart_denied(&with(hash, &["helper"]));
            assert!(
                line(&current, 1)
                    .starts_with("- Cart.applyDiscount 61-90 (your last locate pointed here):"),
                "{current}"
            );
        }
    }

    /// The deny stays within `DENY_MAX`: the other symbols are dropped from the end and counted,
    /// then the second ranged read; a file whose one symbol cannot be named in it is not held
    /// back.
    #[test]
    fn a_whole_read_deny_stays_within_its_cap() {
        let all = crate::gate::Returned {
            lines: Some(crate::rules::Lines::Whole),
            cut: false,
        };
        let symbols: Vec<StoredSymbol> = (0..60)
            .map(|i| {
                sym(
                    &format!("function_with_a_long_name_{i:02}"),
                    None,
                    i * 10 + 1,
                    i * 10 + 10,
                )
            })
            .collect();
        let o = Outline {
            lines: 600,
            symbols,
            sections: Vec::new(),
            hash: [0; 20],
            source: Source::Index,
        };
        let text = deny_whole_text(
            "src/long.ts",
            "src/long.ts",
            &o,
            "Read",
            &all,
            &recent(&[], &[]),
        )
        .unwrap();
        assert!(text.len() <= DENY_MAX, "{}", text.len());
        assert!(text.contains(" more. Any lines:"), "{text}");
        assert_eq!(text.lines().filter(|l| l.starts_with("- ")).count(), 2);
        let long = "x".repeat(DENY_MAX);
        let one = Outline {
            lines: 600,
            symbols: vec![sym(&long, None, 1, 10)],
            sections: Vec::new(),
            hash: [0; 20],
            source: Source::Index,
        };
        assert_eq!(
            deny_whole_text(
                "src/long.ts",
                "src/long.ts",
                &one,
                "Read",
                &all,
                &recent(&[], &[])
            ),
            None
        );
    }

    fn sec(level: u8, trail: &str, start: usize, end: usize) -> StoredSection {
        StoredSection {
            blob_id: 1,
            level,
            trail: trail.to_string(),
            start,
            end,
            own_end: end,
        }
    }

    /// A Markdown file of 400 lines: text before its first heading, then one title over the
    /// rest, and two sections named `Linux`.
    fn guide(sections: Vec<StoredSection>) -> Outline {
        Outline {
            lines: 400,
            symbols: Vec::new(),
            sections,
            hash: [0; 20],
            source: Source::Index,
        }
    }

    fn guide_sections() -> Vec<StoredSection> {
        vec![
            sec(0, "(top)", 1, 2),
            sec(1, "Guide", 3, 400),
            sec(2, "Guide > Install", 5, 120),
            sec(3, "Guide > Install > Windows", 20, 60),
            sec(3, "Guide > Install > Linux", 61, 120),
            sec(2, "Guide > Usage", 121, 300),
            sec(3, "Guide > Usage > Linux", 200, 300),
            sec(2, "Guide > Notes", 301, 400),
        ]
    }

    fn guide_denied(o: &Outline, recent: &crate::gate::Recent) -> Option<String> {
        let all = crate::gate::Returned {
            lines: Some(crate::rules::Lines::Whole),
            cut: false,
        };
        deny_whole_text("docs/guide.md", "docs/guide.md", o, "Read", &all, recent)
    }

    /// Decision 0048, 2026-12-04: a Markdown file's whole read is held back with its headings,
    /// indented by level, with their lines; first the section the agent's last `locate` pointed
    /// into (the smallest holding the pointer) and one whose heading holds a word of its queries.
    #[test]
    fn a_markdown_deny_gives_the_sections() {
        let text = guide_denied(&guide(guide_sections()), &recent(&[(25, 30)], &["usage"]));
        assert_eq!(
            text.as_deref(),
            Some(
                "Beacon: docs/guide.md has 400 lines in 7 sections. This whole read was held back \
                 to save context: read only the sections you need, for example:\n\
                 - Windows 20-60 (your last locate pointed here): Read with offset 20 and limit \
                 41, or Beacon's read with docs/guide.md#Windows\n\
                 - Usage 121-300 (named like your last locate query): Read with offset 121 and \
                 limit 180, or Beacon's read with docs/guide.md#Usage\n\
                 Sections:\n\
                 Guide 3-400\n  Install 5-120\n    Windows 20-60\n    Linux 61-120\n  \
                 Usage 121-300\n    Linux 200-300\n  Notes 301-400\n\
                 Any section: Beacon's read with docs/guide.md#<heading> (a repeated heading by \
                 its trail, <parent> > <heading>, or by docs/guide.md:<start>-<end>), or Read \
                 with offset <start> and limit <lines>.\n\
                 Before an Edit, Read just the lines you change (offset and limit): Edit needs \
                 part of the file read with Read; Beacon's read does not count.\n\
                 If you really need all of it, read the whole file again: the same read goes \
                 ahead the second time."
            )
        );
    }

    /// Decision 0048, 2026-12-05: how to get ready for an Edit is what the whole read's deny
    /// drops last: a deny that fits only without it is given without it, for code and for
    /// Markdown alike.
    #[test]
    fn a_whole_read_deny_drops_the_edit_line_last() {
        let all = crate::gate::Returned {
            lines: Some(crate::rules::Lines::Whole),
            cut: false,
        };
        let none = recent(&[], &[]);
        let code = |n: usize| {
            let o = Outline {
                lines: 600,
                symbols: vec![sym(&"x".repeat(n), None, 1, 10)],
                sections: Vec::new(),
                hash: [0; 20],
                source: Source::Index,
            };
            deny_whole_text("src/long.ts", "src/long.ts", &o, "Read", &all, &none)
        };
        let short = code(10).unwrap();
        assert!(
            short.contains(&format!("\n{EDIT_FIRST}\nIf you really")),
            "{short}"
        );
        // The longest name that still fits: its ranged read is kept, the edit line goes.
        let last = (10..DENY_MAX).rev().find_map(code).unwrap();
        assert!(
            last.len() <= DENY_MAX && !last.contains(EDIT_FIRST),
            "{last}"
        );
        assert!(last.contains("- xxxxxxxxxx"), "{last}");
        // The sections, then the pick, go before the edit line.
        let markdown = |n: usize| {
            let path = format!("docs/{}.md", "x".repeat(n));
            let o = guide(guide_sections());
            deny_whole_text(&path, &path, &o, "Read", &all, &recent(&[(25, 30)], &[]))
        };
        assert!(markdown(10).unwrap().contains(EDIT_FIRST));
        assert!(
            (10..DENY_MAX)
                .filter_map(markdown)
                .any(|t| t.contains(EDIT_FIRST) && !t.contains("pointed here"))
        );
        let last = (10..DENY_MAX).rev().find_map(markdown).unwrap();
        assert!(
            last.len() <= DENY_MAX && !last.contains(EDIT_FIRST),
            "{last}"
        );
        assert!(!last.contains("(your last locate pointed here)"), "{last}");
    }

    /// No section is guessed: with nothing known the outline alone; a heading two sections
    /// share is named by its trail, which `read` takes.
    #[test]
    fn a_markdown_deny_names_a_shared_heading_by_its_trail() {
        let o = guide(guide_sections());
        let plain = guide_denied(&o, &recent(&[], &[])).unwrap();
        assert!(
            plain.starts_with(
                "Beacon: docs/guide.md has 400 lines in 7 sections. This whole read was held \
                 back to save context: read only the sections you need.\nSections:\nGuide 3-400\n"
            ),
            "{plain}"
        );
        let linux = guide_denied(&o, &recent(&[], &["linux"])).unwrap();
        let lines: Vec<&str> = linux.lines().collect();
        assert_eq!(
            lines[1],
            "- Guide > Install > Linux 61-120 (named like your last locate query): Read with \
             offset 61 and limit 60, or Beacon's read with docs/guide.md#Guide > Install > Linux"
        );
        assert!(
            lines[2].starts_with("- Guide > Usage > Linux 200-300 (named like"),
            "{linux}"
        );
    }

    /// A Markdown file is not held back when its headings do not split it: none at all, or one
    /// title over the whole file.
    #[test]
    fn a_markdown_file_its_headings_do_not_split_is_not_held_back() {
        let none = recent(&[], &[]);
        assert_eq!(
            guide_denied(&guide(vec![sec(0, "(top)", 1, 400)]), &none),
            None
        );
        let title = vec![sec(0, "(top)", 1, 2), sec(1, "Guide", 3, 400)];
        assert_eq!(guide_denied(&guide(title), &none), None);
    }

    /// Within `DENY_MAX`: the deepest level of headings goes first, and is counted; then, at
    /// the top level, headings from the end.
    #[test]
    fn a_markdown_deny_stays_within_its_cap() {
        let mut sections = vec![sec(1, "Handbook", 1, 1000)];
        for i in 0..30 {
            let start = 2 + i * 33;
            sections.push(sec(
                2,
                &format!("Handbook > Part {i:02}"),
                start,
                start + 32,
            ));
            for j in 0..4 {
                let at = start + 1 + j * 8;
                sections.push(sec(
                    3,
                    &format!("Handbook > Part {i:02} > Detail {i:02}.{j} with a longer heading"),
                    at,
                    at + 7,
                ));
            }
        }
        let mut o = guide(sections);
        o.lines = 1000;
        let text = guide_denied(&o, &recent(&[], &[])).unwrap();
        assert!(text.len() <= DENY_MAX, "{}", text.len());
        assert!(
            text.contains("\n  Part 29 959-991\n(120 more headings left out)\n"),
            "{text}"
        );
        assert!(!text.contains("Detail"), "{text}");
        // Only top-level headings, too many for the cap: cut from the end.
        let flat: Vec<StoredSection> = (0..200)
            .map(|i| {
                sec(
                    1,
                    &format!("Chapter {i:03} of the book"),
                    i * 5 + 1,
                    i * 5 + 5,
                )
            })
            .collect();
        let mut o = guide(flat);
        o.lines = 1000;
        let text = guide_denied(&o, &recent(&[], &[])).unwrap();
        assert!(text.len() <= DENY_MAX, "{}", text.len());
        assert!(text.contains("\nChapter 000 of the book 1-5\n"), "{text}");
        assert!(
            text.contains(" more headings left out)\nAny section:"),
            "{text}"
        );
    }

    /// A title over 60 releases of 33 lines each, as a changelog.
    fn changelog() -> Outline {
        let mut sections = vec![sec(1, "Changelog", 1, 2000)];
        for i in 0..60 {
            let start = 2 + i * 33;
            let trail = format!("Changelog > [0.9.{i:02}] - 2026-01-{i:02}");
            sections.push(sec(2, &trail, start, start + 32));
        }
        let mut o = guide(sections);
        o.lines = 2000;
        o
    }

    /// Audit 38, 1: headings are cut from the end at the shallowest level that still splits the
    /// file, not dropped down to a title alone; with two picks too.
    #[test]
    fn a_markdown_deny_cuts_at_the_level_that_splits_the_file() {
        let text = guide_denied(&changelog(), &recent(&[], &[])).unwrap();
        assert!(text.len() <= DENY_MAX, "{}", text.len());
        assert!(
            text.contains("\nChangelog 1-2000\n  [0.9.00] - 2026-01-00 2-34\n  [0.9.01]"),
            "{text}"
        );
        let listed = text.lines().filter(|l| l.starts_with("  [0.9.")).count();
        assert!(listed > 20, "{text}");
        assert!(
            text.contains(&format!("\n({} more headings left out)\n", 60 - listed)),
            "{text}"
        );
        // Two picks: a pointer, and a query word every heading holds.
        let picked = guide_denied(&changelog(), &recent(&[(400, 410)], &["2026"])).unwrap();
        assert!(picked.len() <= DENY_MAX, "{}", picked.len());
        assert_eq!(picked.lines().filter(|l| l.starts_with("- ")).count(), 2);
        assert!(
            picked.contains("\nChangelog 1-2000\n  [0.9.00] - 2026-01-00 2-34\n"),
            "{picked}"
        );
        assert!(picked.contains(" more headings left out)\n"), "{picked}");
    }

    /// Audit 38, 4: a pick whose trail another section shares, or whose heading is empty, is
    /// read by its lines: `read` would return the first section of that name.
    #[test]
    fn a_markdown_pick_read_does_not_tell_apart_is_given_by_its_lines() {
        let o = guide(vec![
            sec(1, "Guide", 1, 400),
            sec(2, "Guide > Example", 10, 50),
            sec(2, "Guide > ", 51, 150),
            sec(2, "Guide > Example", 151, 250),
            sec(2, "Guide > Notes", 251, 400),
        ]);
        let text = guide_denied(&o, &recent(&[(210, 220), (60, 70)], &[])).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1],
            "- Guide > Example 151-250 (your last locate pointed here): Read with offset 151 and \
             limit 100, or Beacon's read with docs/guide.md:151-250"
        );
        assert_eq!(
            lines[2],
            "- Guide >  51-150 (your last locate pointed here): Read with offset 51 and limit \
             100, or Beacon's read with docs/guide.md:51-150"
        );
    }

    /// Audit 38, 5: held back only when the sections of at most half the file cover at least
    /// half of it: not for one short section after a long preamble, nor for a title with one
    /// short section.
    #[test]
    fn a_markdown_file_mostly_unsplit_is_not_held_back() {
        let none = recent(&[], &[]);
        let mut late = guide(vec![sec(0, "(top)", 1, 900), sec(1, "Appendix", 901, 1000)]);
        late.lines = 1000;
        assert_eq!(guide_denied(&late, &none), None);
        let mut license = guide(vec![
            sec(1, "Project", 1, 2000),
            sec(2, "Project > License", 1996, 2000),
        ]);
        license.lines = 2000;
        assert_eq!(guide_denied(&license, &none), None);
    }

    /// Audit 38 S1: a title, three short sections and one over most of the file with dated
    /// entries (a handoff's shape): the cut is at the entries' level, the first level whose
    /// headings split the file, so they are listed from the start as far as they fit.
    #[test]
    fn a_markdown_deny_cuts_where_the_headings_split_the_file() {
        let mut sections = vec![
            sec(1, "Handoff", 1, 528),
            sec(2, "Handoff > Current state", 5, 30),
            sec(2, "Handoff > Next steps", 31, 41),
            sec(2, "Handoff > Open questions", 42, 71),
            sec(2, "Handoff > Session log", 72, 528),
        ];
        for i in 0..30 {
            let start = 73 + i * 15;
            let trail = format!(
                "Handoff > Session log > 2026-11-{:02}, a session: the gate and the page",
                30 - i
            );
            sections.push(sec(3, &trail, start, start + 14));
        }
        let mut o = guide(sections);
        o.lines = 528;
        let text = guide_denied(&o, &recent(&[], &[])).unwrap();
        assert!(text.len() <= DENY_MAX, "{}", text.len());
        assert!(
            text.contains(
                "\nHandoff 1-528\n  Current state 5-30\n  Next steps 31-41\n  Open questions \
                 42-71\n  Session log 72-528\n    2026-11-30, a session: the gate and the page \
                 73-87\n    2026-11-29, a session: the gate and the page 88-102\n"
            ),
            "{text}"
        );
        let listed = text.lines().filter(|l| l.starts_with("    2026-")).count();
        assert!((15..30).contains(&listed), "{text}");
        assert!(
            text.contains(&format!("\n({} more headings left out)\n", 30 - listed)),
            "{text}"
        );
    }

    /// Audit 38, 2: the outline is fitted in one pass: 20,000 headings take well under a second,
    /// in a debug build too (the first version took 2 s in a release build; S2).
    #[test]
    fn a_markdown_deny_of_many_headings_is_quick() {
        let sections: Vec<StoredSection> = (0..20_000)
            .map(|i| sec(1, &format!("Entry {i:06}"), i * 10 + 1, i * 10 + 10))
            .collect();
        let mut o = guide(sections);
        o.lines = 200_000;
        let started = Instant::now();
        let text = guide_denied(&o, &recent(&[], &[])).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert!(text.len() <= DENY_MAX, "{}", text.len());
        assert!(text.contains("\nEntry 000000 1-10\n"), "{text}");
    }

    /// At most `READ_SYMBOLS` are named, then how many more there are; symbols inside another
    /// one (a nested function) are not counted.
    #[test]
    fn a_read_note_names_eight_and_counts_the_rest() {
        let mut symbols: Vec<StoredSymbol> = (0..20)
            .map(|i| sym(&format!("f{i}"), None, i * 100 + 1, i * 100 + 1 + i))
            .collect();
        symbols.push(sym("nested", None, 1902, 1903));
        let note = size_note("a.py", "a.py", 2000, &symbols).unwrap();
        assert_eq!(
            note,
            "Beacon: a.py has 2000 lines. Largest symbols: f19 1901-1920, f18 1801-1819, \
             f17 1701-1718, f16 1601-1617, f15 1501-1516, f14 1401-1415, f13 1301-1314, \
             f12 1201-1213 and 12 more. Beacon's read tool with a.py#f19 returns one symbol."
        );
    }

    /// Long names are dropped from the end until the note fits `NOTE_MAX`, and counted in the
    /// tail; a note that cannot fit even one is not sent.
    #[test]
    fn a_read_note_stays_within_its_cap() {
        let long = |i: usize| format!("{}{i}", "a_rather_long_function_name_".repeat(3));
        let symbols: Vec<StoredSymbol> = (0..10)
            .map(|i| sym(&long(i), None, i * 50 + 1, i * 50 + 40 - i))
            .collect();
        let note = size_note("src/b.ts", "src/b.ts", 500, &symbols).unwrap();
        assert!(note.len() <= NOTE_MAX, "{}", note.len());
        let named = note.matches("a_rather_long_function_name_a_rather").count();
        // The names listed, and the one in the `read` example.
        assert!((2..READ_SYMBOLS).contains(&(named - 1)), "{note}");
        assert!(
            note.contains(&format!(" and {} more.", 10 - (named - 1))),
            "{note}"
        );
        assert!(note.contains(&format!("#{} returns", long(0))), "{note}");
        let path = "p/".repeat(300);
        assert_eq!(size_note(&path, &path, 500, &symbols), None);
        assert_eq!(size_note("a.ts", "a.ts", 500, &[]), None);
    }

    /// A class that is most of the file gives its methods as `Class.method`; Rust's methods,
    /// outside their type's lines, are named so too.
    #[test]
    fn a_read_note_opens_a_class_that_is_most_of_the_file() {
        let symbols = [
            sym("helper", None, 1, 10),
            sym("Store", None, 12, 500),
            sym("open", Some("Store"), 13, 60),
            sym("query", Some("Store"), 61, 400),
            sym("inner", None, 100, 120),
            sym("close", Some("Store"), 401, 499),
        ];
        assert_eq!(
            size_note("src/store.ts", "/r/wt/src/store.ts", 510, &symbols).as_deref(),
            Some(
                "Beacon: src/store.ts has 510 lines, most of them in Store 12-500. Largest \
                 symbols: Store.query 61-400, Store.close 401-499, Store.open 13-60, helper 1-10. \
                 Beacon's read tool with /r/wt/src/store.ts#Store.query returns one symbol."
            )
        );
        let rust = [
            sym("Ops", None, 1, 5),
            sym("new", Some("Ops"), 8, 20),
            sym("run", Some("Ops"), 21, 200),
        ];
        assert_eq!(
            size_note("src/ops.rs", "src/ops.rs", 400, &rust).as_deref(),
            Some(
                "Beacon: src/ops.rs has 400 lines. Largest symbols: Ops.run 21-200, Ops.new 8-20, \
                 Ops 1-5. Beacon's read tool with src/ops.rs#Ops.run returns one symbol."
            )
        );
    }

    /// Audit 7 N4: two declarators of one statement have the same lines; the statement is
    /// listed once, not opened into the other name.
    #[test]
    fn a_read_note_lists_one_name_for_symbols_of_the_same_lines() {
        let symbols = [
            sym("routes", None, 1, 400),
            sym("extra", None, 1, 400),
            sym("helper", None, 402, 450),
        ];
        assert_eq!(
            size_note("src/r.ts", "src/r.ts", 450, &symbols).as_deref(),
            Some(
                "Beacon: src/r.ts has 450 lines. Largest symbols: routes 1-400, helper 402-450. \
                 Beacon's read tool with src/r.ts#routes returns one symbol."
            )
        );
    }

    /// Audit 7 N1 and N2: in a worktree with no view, a file is hashed only when it can give a
    /// note (larger than 16 KB, at most twice the largest indexed size), when the view would
    /// hold it (tracked), and while the hook still waits.
    #[test]
    fn an_unviewed_file_is_hashed_only_when_a_note_can_come_of_it() {
        let dir = std::env::temp_dir().join(format!("beacon-hint-{}-unviewed", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        run(&["init", "-q"]);
        run(&["config", "core.autocrlf", "false"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@example.com"]);
        let line = "export const x = 1234567; // keep it long, keep it long\n";
        std::fs::write(dir.join("big.ts"), line.repeat(400)).unwrap();
        std::fs::write(dir.join("small.ts"), line).unwrap();
        let huge = line.repeat(40_000);
        assert!(huge.len() > 2 * crate::index::MAX_SIZE);
        std::fs::write(dir.join("huge.ts"), huge).unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "one"]);
        std::fs::write(dir.join("copy.ts"), line.repeat(400)).unwrap();
        let c = git::discover_fast(&dir).unwrap();
        let big = git::tracked(&c)
            .unwrap()
            .into_iter()
            .find(|(p, _)| p == "big.ts")
            .map(|(_, h)| h);
        assert!(big.is_some());
        assert_eq!(unviewed_hash(&c, "big.ts", || false).unwrap(), big);
        assert_eq!(unviewed_hash(&c, "big.ts", || true).unwrap(), None);
        for path in ["small.ts", "huge.ts", "copy.ts", "gone.ts"] {
            assert_eq!(unviewed_hash(&c, path, || false).unwrap(), None, "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Second look NN3: an unchanged tracked file is known by the index entry's id when its
    /// stat matches (the file is not read), a changed one gets nothing, and the repo's clean
    /// filter never runs on this path, since one may write into the repo.
    #[test]
    fn an_unviewed_file_is_its_index_entry_and_no_filter_runs() {
        let dir = std::env::temp_dir().join(format!("beacon-hint-{}-stat", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        run(&["init", "-q"]);
        run(&["config", "core.autocrlf", "false"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@example.com"]);
        // A clean filter that leaves a mark each time it runs.
        run(&["config", "filter.mark.clean", "touch filter-ran; cat"]);
        std::fs::write(dir.join(".gitattributes"), "*.ts filter=mark\n").unwrap();
        let line = "export const x = 1234567; // keep it long, keep it long\n";
        for name in ["big.ts", "edited.ts"] {
            std::fs::write(dir.join(name), line.repeat(400)).unwrap();
        }
        // The index written in a later second than the files: their entries are not racy.
        std::thread::sleep(Duration::from_millis(1100));
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "one"]);
        let mark = dir.join("filter-ran");
        assert!(mark.exists(), "git ran the filter when adding");
        std::fs::remove_file(&mark).unwrap();
        std::fs::write(dir.join("edited.ts"), line.repeat(401)).unwrap();
        let c = git::discover_fast(&dir).unwrap();
        let tracked = git::tracked(&c).unwrap();
        let id = |p: &str| tracked.iter().find(|t| t.0 == p).map(|t| t.1).unwrap();
        assert_eq!(
            git::unchanged_blob(&c, "big.ts").unwrap(),
            Some(git::Unchanged::Stat(id("big.ts")))
        );
        assert_eq!(
            unviewed_hash(&c, "big.ts", || false).unwrap(),
            Some(id("big.ts"))
        );
        assert_eq!(git::unchanged_blob(&c, "edited.ts").unwrap(), None);
        assert_eq!(unviewed_hash(&c, "edited.ts", || false).unwrap(), None);
        // Touched, same bytes: the stat no longer matches, the bytes are read as they are.
        std::fs::write(dir.join("big.ts"), line.repeat(400)).unwrap();
        assert_eq!(
            git::unchanged_blob(&c, "big.ts").unwrap(),
            Some(git::Unchanged::Content(id("big.ts")))
        );
        assert!(!mark.exists(), "the filter ran on the hint's path");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notes_are_capped_per_key_and_per_agent() {
        let h = Hints::default();
        let now = Instant::now();
        assert!(h.take("s", "", "name:alpha", now));
        assert!(!h.allowed("s", "", "name:alpha"));
        assert!(!h.take("s", "", "name:alpha", now));
        // A subagent has its own context: it is told too.
        assert!(h.allowed("s", "agent-1", "name:alpha"));
        for i in 0..4 {
            assert!(h.take("s", "", &format!("k{i}"), now));
        }
        assert!(!h.take("s", "", "k9", now));
        assert!(h.take("s", "agent-1", "k9", now));
        assert!(h.take("t", "", "name:alpha", now));
        // Idle sessions go.
        assert!(h.take("u", "", "x", now + IDLE));
        assert!(h.allowed("s", "", "name:alpha"));
    }

    #[test]
    fn names_backticked_first_then_code_words() {
        let text = "Fix `parse` and `formatRow()` in the UserService.findOne path; see \
                    load_config and getUser, mod5Fn9, The Users table, A4 and B2B. Also `parse`                     again and `a.b`.";
        assert_eq!(
            names_in(text),
            [
                "parse",
                "formatRow",
                "UserService.findOne",
                "load_config",
                "getUser",
                "mod5Fn9"
            ]
        );
    }

    /// A path under a root whose lower case is longer (`İ`) or shorter (the Kelvin sign) is cut
    /// where the root ends in the word itself (third audit H7).
    #[test]
    fn a_root_that_changes_length_in_lower_case() {
        assert_eq!(paths_in("/r/İx/ürün/a.ts", "/r/İx"), ["ürün/a.ts"]);
        assert_eq!(paths_in("see /r/İx/src/b.ts", "/r/İx"), ["src/b.ts"]);
        assert_eq!(paths_in("/r/\u{212A}x/src/b.ts", "/r/kx"), ["src/b.ts"]);
        assert_eq!(paths_in("/r/other/b.ts", "/r/İx"), ["/r/other/b.ts"]);
    }

    /// A prompt of 1.5 MB of distinct names, or naming 20,000 files, costs a bounded time: the
    /// names stop at the lookups a brief makes, the paths at `BRIEF_PATHS` (third audit H1).
    #[test]
    fn a_huge_prompt_is_read_in_bounded_time() {
        let names: String = (0..100_000).map(|i| format!("someName{i} ")).collect();
        assert!(names.len() > 1_000_000);
        let files: String = (0..20_000)
            .map(|i| format!("packages/p{}/src/file{i}.ts\n", i % 40))
            .collect();
        let start = Instant::now();
        assert_eq!(names_in(&names).len(), BRIEF_LOOKUPS);
        assert_eq!(paths_in(&files, "/r").len(), BRIEF_PATHS);
        assert_eq!(paths_in(&names, "/r").len(), 0);
        let took = start.elapsed();
        assert!(took < Duration::from_millis(500), "took {took:?}");
        assert_eq!(prefix("aé", 2), "a");
    }

    #[test]
    fn paths_are_made_repo_relative() {
        let text = "Look at `src/a.ts`, src\\b\\c.ts:12-30 and ./d/e.ts. Also /r/root/f/g.ts and \
                    (h/i.ts) and a/b/ again src/a.ts";
        assert_eq!(
            paths_in(text, "/r/Root"),
            [
                "src/a.ts",
                "src/b/c.ts",
                "d/e.ts",
                "f/g.ts",
                "h/i.ts",
                "a/b/"
            ]
        );
    }
}
