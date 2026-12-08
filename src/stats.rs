//! The daemon methods behind `beacon stats` and the page's statistics views: what Beacon holds
//! (`stats.overview`), how it was used (`stats.activity`), what `read` kept out of context
//! (`stats.savings`), the newest baseline (`stats.baseline`), the newest benchmark results
//! (`stats.bench`) and the misses reports (`stats.misses`); for the card map, the sessions that
//! edited a repo lately and its files' heat (`stats.recent`, `stats.heat`, decision 0081). Each
//! answers JSON from data Beacon already records; `render` turns it into the command's text. See
//! docs/ui.md.

use crate::hook::Served;
use crate::ops::Ops;
use crate::profile::same_dir;
use crate::report::{n, pct, percentile, size, table, u};
use crate::state::{self, State};
use crate::store;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The daemon methods of this module.
pub const METHODS: &[&str] = &[
    "stats.overview",
    "stats.activity",
    "stats.savings",
    "stats.baseline",
    "stats.bench",
    "stats.misses",
    "stats.recent",
    "stats.heat",
];

/// Whether `method` is one of this module's.
pub fn is_method(method: &str) -> bool {
    METHODS.contains(&method)
}

pub fn handle(ops: &Ops, method: &str, params: &Value) -> Result<Value> {
    match method {
        "stats.overview" => overview(ops, params["attention_only"] == json!(true)),
        "stats.activity" => activity(ops, params),
        "stats.savings" => savings(ops, params),
        "stats.baseline" => baseline(ops.home()),
        "stats.bench" => bench(ops.home()),
        "stats.misses" => misses(ops.home()),
        "stats.recent" | "stats.heat" => recent(ops, method, params),
        _ => bail!("unknown method {method}"),
    }
}

/// The daemon's version, build (the git commit it was built from), pid, uptime and home folder.
pub(crate) fn daemon_info(ops: &Ops) -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "build": env!("BEACON_BUILD"),
        "pid": std::process::id(),
        "uptime_seconds": ops.started.elapsed().as_secs(),
        "home": ops.home().to_string_lossy(),
    })
}

/// The parts the index file's bytes are grouped into, in the order they are shown.
const PARTS: [&str; 7] = [
    "search text",
    "symbols",
    "symbol uses",
    "doc sections",
    "views",
    "the rest",
    "free space",
];

/// The part a table or index of `index.db` belongs to (an index of `PARTS`).
fn part_of(name: &str) -> usize {
    match name {
        _ if name.starts_with("text_fts") => 0,
        _ if name.starts_with("symbol") => 1,
        "uses" => 2,
        _ if name.starts_with("doc_section") => 3,
        "view" | "view_hash" => 4,
        "(free pages)" => 6,
        _ => 5,
    }
}

/// The condition that keeps a `view v` row of its worktree's effective view (decision 0005): an
/// overlay row, or an index row no overlay row of the same path shadows. The indexer indexes
/// only these, so a content only shadowed rows hold is not still to index.
const EFFECTIVE: &str = "(v.source = 1 OR NOT EXISTS (SELECT 1 FROM view o
    WHERE o.worktree_id = v.worktree_id AND o.source = 1 AND o.path = v.path))";

/// What the page's answers keep between calls, one per daemon (decision 0065).
#[derive(Default)]
pub(crate) struct PageKept {
    /// Per worktree id: its symbols as `repo.list` counts them, with the worktree's change
    /// counter they were counted at and its root.
    pub(crate) symbols: Mutex<HashMap<i64, (u64, String, u64)>>,
    /// `stats.overview`'s read-only connection to the index file, and what it last read there
    /// with the file's `data_version` it read it at.
    index: Mutex<Option<KeptIndex>>,
}

/// A read-only connection to the index file and what was last read through it.
type KeptIndex = (Connection, Option<(i64, Arc<IndexFigures>)>);

/// What `stats.overview` reads of the whole index file.
struct IndexFigures {
    /// The bytes of each of `PARTS`.
    parts: [i64; PARTS.len()],
    /// The answer's `totals` but the repos; `worktrees` is null, in its place.
    totals: Value,
    /// The indexed contents per `blob.lang`.
    by_lang: Vec<(String, u64)>,
}

/// The figures of the whole index file, read again only when another connection (the daemon's
/// writer, another process) committed since the last read, which the file's `data_version`
/// tells a connection kept open (decision 0065). The pages of every table (`dbstat` reads every
/// one) and the count of the files were most of `stats.overview`'s time.
fn index_figures(ops: &Ops, path: &Path) -> Result<Arc<IndexFigures>> {
    let mut kept = ops.page.index.lock().unwrap_or_else(|e| e.into_inner());
    // A read left open (a panic between `BEGIN` and `COMMIT`) would fail every later `BEGIN` and
    // hold the write-ahead log back: start again on a new connection (audit 27 P3).
    if kept.as_ref().is_some_and(|(conn, _)| !conn.is_autocommit()) {
        *kept = None;
    }
    // Its own connection, not one of the answers' pooled readers (decision 0062): a
    // `data_version` compares only with an earlier one of the same connection.
    let (conn, figures) = match kept.as_mut() {
        Some(k) => k,
        None => kept.insert((store::Store::read_connection(path)?, None)),
    };
    let version: i64 = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    if let Some((at, f)) = figures
        && *at == version
    {
        crate::trace::add("kept", 1);
        return Ok(f.clone());
    }
    // One read transaction, so the parts and the totals describe one state of the file.
    conn.execute_batch("BEGIN")?;
    let read = read_index_figures(conn);
    if conn.execute_batch("COMMIT").is_err() || read.is_err() {
        *kept = None;
        return read.map(Arc::new);
    }
    let f = Arc::new(read?);
    *figures = Some((version, f.clone()));
    Ok(f)
}

fn read_index_figures(conn: &Connection) -> Result<IndexFigures> {
    let mut parts = [0i64; PARTS.len()];
    for (name, bytes) in store::sizes(conn)? {
        parts[part_of(&name)] += bytes;
    }
    let count =
        |sql: &str| -> Result<u64> { Ok(conn.query_row(sql, [], |r| r.get::<_, i64>(0))? as u64) };
    let mut states = [0u64; 4];
    let mut stmt = conn.prepare("SELECT state, COUNT(*) FROM blob GROUP BY state")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (state, c) = row?;
        if let Some(s) = states.get_mut(state as usize) {
            *s = c as u64;
        }
    }
    let totals = json!({
        "worktrees": null,
        // The effective views: overlay rows win over index rows, deleted paths are absent. The
        // rows with a hash less the index rows an overlay row shadows; `CROSS JOIN` keeps the
        // few overlay rows the outer loop (testing `EFFECTIVE` on every row looks up an overlay
        // row for each, seconds on a large index).
        "files": count(
            "SELECT (SELECT COUNT(*) FROM view WHERE hash IS NOT NULL)
                 - (SELECT COUNT(*) FROM view o CROSS JOIN view i ON i.worktree_id = o.worktree_id
                    AND i.path = o.path AND i.source = 0 WHERE o.source = 1 AND i.hash IS NOT NULL)"
        )?,
        "contents": states.iter().sum::<u64>(),
        "indexed": states[store::INDEXED as usize],
        "skipped": states[store::SKIPPED as usize],
        // Those an effective view holds: the committed content of a file modified in every
        // worktree that holds it waits, and is in `contents` only.
        "pending": count(&format!(
            "SELECT COUNT(DISTINCT b.id) FROM blob b CROSS JOIN view v ON v.hash = b.hash
             WHERE b.state = {} AND {EFFECTIVE}",
            store::NOT_INDEXED
        ))?,
        // Kept from indexing by the profile's `never_index`: neither pending nor attention.
        "excluded": states[store::EXCLUDED as usize],
        "symbols": count("SELECT COUNT(*) FROM symbol")?,
        "doc_sections": count("SELECT COUNT(*) FROM doc_section")?,
    });
    let by_lang: Vec<(String, u64)> = conn
        .prepare("SELECT COALESCE(lang, ''), COUNT(*) FROM blob WHERE state = ?1 GROUP BY lang")?
        .query_map([store::INDEXED], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? as u64))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(IndexFigures {
        parts,
        totals,
        by_lang,
    })
}

/// `stats.overview`; with `attention_only`, only `attention`: the page's count of the items, which
/// skips the index file's pages (`dbstat` reads every one), the totals and the languages.
fn overview(ops: &Ops, attention_only: bool) -> Result<Value> {
    let home = ops.home();
    let path = home.join("index.db");
    let file_bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
    let mut lap = crate::trace::Lap::start();
    // Before taking the store: `repo.list` takes it itself.
    let list = crate::repo::handle(ops, "repo.list", &json!({"counts": !attention_only}))?;
    lap.lap("repos");
    let repos = list["repos"].as_array().cloned().unwrap_or_default();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut by_state: BTreeMap<String, u64> = ["active", "paused", "unlisted"]
        .iter()
        .map(|s| (s.to_string(), 0))
        .collect();
    let mut attention = Vec::new();
    let mut gone = Vec::new();
    // The repos Beacon serves (decision 0027): `repo.sync` refuses the others.
    let mut unserved = HashSet::new();
    let ignored = list["unlisted"] == json!("ignore");
    for r in &repos {
        let dir = r["repo"].as_str().unwrap_or_default().to_string();
        let name = r["name"].as_str().unwrap_or_default().to_string();
        let state = r["state"].as_str().unwrap_or_default();
        *by_state.entry(state.to_string()).or_default() += 1;
        if state == "paused" || (state == "unlisted" && ignored) {
            unserved.insert(same_dir(&dir));
        }
        if r["exists"] == json!(false) {
            let fix = step(
                "repo.remove",
                json!({"repo": dir}),
                format!("beacon repo remove {}", arg(&name)),
            );
            attention.push(concern(
                "folder_gone",
                &dir,
                &name,
                format!("The folder of {name} is gone ({dir})."),
                Some(vec![fix]),
            ));
            gone.push(same_dir(&dir));
        }
        if let Some(e) = r["profile_error"].as_str() {
            let mut c = concern(
                "profile",
                &dir,
                &name,
                format!("The profile of {name} does not parse: {e}"),
                None,
            );
            // Marks the sentence as a profile's error, which `ui::strip_source` replaces for
            // another computer (second look W1).
            c["profile_error"] = json!(e);
            attention.push(c);
        }
        names.insert(same_dir(&dir), name);
    }
    let name_of = |dir: &str| {
        names
            .get(&same_dir(dir))
            .cloned()
            .unwrap_or_else(|| crate::repo::name_of_dir(home, dir))
    };
    let served = |dir: &str| !unserved.contains(&same_dir(dir));
    // What the store holds that needs attention, turned into items after the store is let go:
    // the fixes look profiles up through `repo`, which takes the store itself.
    let mut left_out: Vec<(String, String, String)> = Vec::new();
    let mut pending: Vec<(String, i64)> = Vec::new();
    let mut pending_roots: Vec<(String, String)> = Vec::new();
    let worktrees = ops.with_snapshot(|store| {
        let conn = &store.conn;
        let worktrees: Vec<(String, String)> = conn
            .prepare("SELECT w.root, r.common_dir FROM worktree w JOIN repo r ON r.id = w.repo_id ORDER BY w.root")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (root, dir) in &worktrees {
            if !Path::new(root).is_dir() && !gone.contains(&same_dir(dir)) {
                let fix = step(
                    "repo.forget",
                    json!({"root": root}),
                    format!("beacon repo forget {}", arg(root)),
                );
                let mut c = concern(
                    "worktree_gone",
                    dir,
                    &name_of(dir),
                    format!("The worktree {root} is gone; the next cleanup drops it."),
                    Some(vec![fix]),
                );
                c["root"] = json!(root);
                attention.push(c);
            }
        }
        left_out = conn
            .prepare(
                "SELECT w.root, r.common_dir, l.path FROM left_out l
                 JOIN worktree w ON w.id = l.worktree_id JOIN repo r ON r.id = w.repo_id
                 ORDER BY w.root, l.path",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // `CROSS JOIN` keeps `blob` the outer loop, so `b.state = 0` leaves few rows to look up
        // in `view` by hash; otherwise SQLite may scan all of `view` and test `EFFECTIVE` on
        // every row (no index on `blob.state`).
        pending = conn
            .prepare(&format!(
                "SELECT r.common_dir, COUNT(DISTINCT b.id) FROM blob b
                 CROSS JOIN view v ON v.hash = b.hash JOIN worktree w ON w.id = v.worktree_id
                 JOIN repo r ON r.id = w.repo_id
                 WHERE b.state = 0 AND {EFFECTIVE} GROUP BY r.common_dir ORDER BY r.common_dir"
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        pending_roots = conn
            .prepare(&format!(
                "SELECT DISTINCT r.common_dir, w.root FROM blob b
                 CROSS JOIN view v ON v.hash = b.hash JOIN worktree w ON w.id = v.worktree_id
                 JOIN repo r ON r.id = w.repo_id
                 WHERE b.state = 0 AND {EFFECTIVE} ORDER BY w.root"
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(worktrees.len())
    })?;
    lap.lap("attention");
    // Per repo: whether the profile `repo.exclude` edits is a home profile or none; per worktree:
    // whether its own profile is (audit L2: looked up once each).
    let mut main_editable: HashMap<String, Option<bool>> = HashMap::new();
    let mut root_editable: HashMap<String, Option<bool>> = HashMap::new();
    for (root, dir, folder) in left_out {
        let name = name_of(&dir);
        let mut text = format!(
            "{root}: {folder}/ is left out of the index for size (more than {} untracked files).",
            crate::git::UNTRACKED_FOLDER_LIMIT
        );
        let pattern = crate::profile::folder_pattern(&folder);
        // A worktree or repo that is gone has its own line, whose fix drops this one (audit F2).
        let here = Path::new(&root).is_dir() && !gone.contains(&same_dir(&dir));
        let editable = if here {
            let main = *main_editable
                .entry(same_dir(&dir))
                .or_insert_with(|| main_profile_editable(ops, &dir));
            let own = *root_editable
                .entry(same_dir(&root))
                .or_insert_with(|| own_profile_editable(ops.home(), &dir, &root));
            main.zip(own).map(|(m, o)| m && o)
        } else {
            None
        };
        if editable == Some(false) {
            text.push_str(&format!(
                " Its profile is the repo's own .beacon.toml, which Beacon does not change; add {pattern} to its never_index to keep the folder out."
            ));
        }
        let fix = (served(&dir) && editable == Some(true)).then(|| {
            vec![
                step(
                    "repo.exclude",
                    json!({"repo": dir, "never": [pattern]}),
                    format!(
                        "beacon repo exclude {} --never {}",
                        arg(&name),
                        arg(&pattern)
                    ),
                ),
                step(
                    "repo.sync",
                    json!({"root": root}),
                    format!("beacon repo sync {}", arg(&root)),
                ),
            ]
        });
        let mut c = concern("left_out", &dir, &name, text, fix);
        c["root"] = json!(root);
        c["folder"] = json!(folder);
        attention.push(c);
    }
    for (dir, c) in pending {
        let name = name_of(&dir);
        let fix: Vec<Value> = pending_roots
            .iter()
            .filter(|(d, root)| d == &dir && served(d) && Path::new(root).is_dir())
            .map(|(_, root)| {
                step(
                    "repo.sync",
                    json!({"root": root}),
                    format!("beacon repo sync {}", arg(root)),
                )
            })
            .collect();
        attention.push(concern(
            "pending",
            &dir,
            &name,
            format!(
                "{} contents of {name} are still to index; the next call in it indexes them.",
                n(c as u64)
            ),
            (!fix.is_empty()).then_some(fix),
        ));
    }
    if attention_only {
        return Ok(json!({ "attention": attention }));
    }
    let index = index_figures(ops, &path)?;
    lap.lap("index");
    let parts = index.parts;
    let (languages, text_only, text_only_more) = languages(index.by_lang.clone());
    let mut totals = index.totals.clone();
    totals["worktrees"] = json!(worktrees);
    totals["repos"] = json!(repos.len());
    totals["repos_by_state"] = json!(by_state);
    Ok(json!({
        "daemon": daemon_info(ops),
        "index": {
            "file": path.to_string_lossy(),
            "file_bytes": file_bytes,
            // The pages the tables and indexes use, write-ahead log included.
            "bytes": parts.iter().sum::<i64>(),
            "parts": PARTS.iter().zip(parts).map(|(name, bytes)| json!({"name": name, "bytes": bytes})).collect::<Vec<_>>(),
        },
        "totals": totals,
        "languages": languages,
        "text_only": text_only,
        "text_only_more": text_only_more,
        "attention": attention,
    }))
}

/// The extensions of text-only contents shown, most contents first.
const TEXT_ONLY_SHOWN: usize = 10;

/// From the indexed contents per `blob.lang`: each parsed language's row with its contents, the
/// extensions read as text only (no row holds them; contents without an extension left out)
/// and how many further such extensions there are.
fn languages(by_lang: Vec<(String, u64)>) -> (Vec<Value>, Vec<Value>, usize) {
    let langs = crate::index::LANGUAGES;
    let mut contents = vec![0u64; langs.len()];
    let mut text_only: Vec<(String, u64)> = Vec::new();
    for (lang, c) in by_lang {
        match langs.iter().position(|l| l.holds(&lang)) {
            Some(i) => contents[i] += c,
            None if !lang.is_empty() => text_only.push((lang, c)),
            None => {}
        }
    }
    text_only.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let more = text_only.len().saturating_sub(TEXT_ONLY_SHOWN);
    text_only.truncate(TEXT_ONLY_SHOWN);
    (
        langs
            .iter()
            .zip(contents)
            .map(|(l, c)| json!({"name": l.name, "extensions": l.extensions, "reads": l.reads, "contents": c}))
            .collect(),
        text_only
            .into_iter()
            .map(|(ext, c)| json!({"ext": ext, "contents": c}))
            .collect(),
        more,
    )
}

/// One thing that needs attention: its kind (`folder_gone`, `profile`, `worktree_gone`,
/// `left_out`, `pending`), the repo, the sentence, and the steps that fix it in order, or null
/// when there is no fix to run.
fn concern(kind: &str, dir: &str, name: &str, text: String, fix: Option<Vec<Value>>) -> Value {
    json!({"kind": kind, "repo": dir, "name": name, "text": text, "fix": fix})
}

/// One step of a fix: the daemon method, its params, and the command that does the same.
fn step(method: &str, params: Value, command: String) -> Value {
    json!({"method": method, "params": params, "command": command})
}

/// An argument of a command shown for typing, the same in bash and PowerShell (audit L1): as it
/// is when it holds only characters neither shell reads specially; else in single quotes, which
/// both take literally; a value holding a single quote in double quotes when it holds none of
/// the characters either shell expands there (`$`, a backtick, `"`, `\`, `!`); else, as no form
/// means the same in both, in bash's single quotes (`'\''` for each quote).
fn arg(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@+,=".contains(c);
    // PowerShell also takes the typographic quotes as quotes.
    let single = |c: char| "'\u{2018}\u{2019}\u{201a}\u{201b}".contains(c);
    let expands = |c: char| "$`\"\\!\u{201c}\u{201d}\u{201e}".contains(c);
    if !s.is_empty() && s.chars().all(plain) {
        s.to_string()
    } else if !s.chars().any(single) {
        format!("'{s}'")
    } else if !s.chars().any(expands) {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Whether the profile `repo.exclude` edits for the repo `dir` (its main checkout's, lookup
/// order of decision 0013) is a home profile or none: `Some(false)` when it is the repo's own
/// `.beacon.toml`, which Beacon never writes (`repo.exclude` would copy it to the home and edit
/// the copy, which from then on hides the in-repo file); `None` when a profile does not parse
/// or the repo cannot be found.
fn main_profile_editable(ops: &Ops, dir: &str) -> Option<bool> {
    let main = crate::repo::main_checkout(ops, None, dir).ok()?;
    home_or_none(ops.home(), &main)
}

/// As [`main_profile_editable`], for the profile of the worktree `root` itself, whose own
/// `.beacon.toml` (lookup step 3) can differ from the main checkout's.
fn own_profile_editable(home: &Path, dir: &str, root: &str) -> Option<bool> {
    let here = crate::git::Checkout {
        common_dir: dir.to_string(),
        root: root.to_string(),
        index_file: PathBuf::new(),
    };
    home_or_none(home, &here)
}

/// Whether the profile that applies to `c` is a home profile or none; `None` when one does not
/// parse.
fn home_or_none(home: &Path, c: &crate::git::Checkout) -> Option<bool> {
    let found = crate::profile::find(home, c).ok()?;
    Some(found.is_none_or(|l| l.file.starts_with(home.join("profiles"))))
}

/// The offset days are cut at: the machine's local offset now when `time` can tell it (it
/// cannot in a multi-threaded process on Linux), else UTC.
pub fn day_offset() -> (&'static str, i64) {
    match time::UtcOffset::current_local_offset() {
        Ok(o) => ("local", i64::from(o.whole_seconds())),
        Err(_) => ("UTC", 0),
    }
}

/// The day number of unix seconds `t` at `offset` seconds east of UTC.
fn day(t: i64, offset: i64) -> i64 {
    (t + offset).div_euclid(86_400)
}

/// `YYYY-MM-DD` of a day number.
fn date(day: i64) -> String {
    let d = time::OffsetDateTime::from_unix_timestamp(day * 86_400)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

/// The first second of the period of `days` whole days ending today (0: everything).
pub fn period_start(now: i64, days: u64, offset: i64) -> i64 {
    if days == 0 {
        return 0;
    }
    (day(now, offset) - days as i64 + 1) * 86_400 - offset
}

/// The repo value the rows store for a `repo` argument: a stored common dir it names, else
/// the repo it resolves to as `beacon repo` resolves one.
fn repo_key(ops: &Ops, state: Option<&State>, cwd: Option<&str>, arg: &str) -> Result<String> {
    let mut stored: Vec<String> = Vec::new();
    if let Some(s) = state {
        for table in ["ledger", "touch"] {
            if s.has_table(table)? {
                let sql = format!("SELECT DISTINCT repo FROM {table} WHERE repo IS NOT NULL");
                let mut stmt = s.conn().prepare(&sql)?;
                for r in stmt.query_map([], |r| r.get::<_, String>(0))? {
                    stored.push(r?);
                }
            }
        }
    }
    let find = |dir: &str| {
        stored
            .iter()
            .find(|s| same_dir(s) == same_dir(dir))
            .cloned()
    };
    if let Some(s) = find(arg) {
        return Ok(s);
    }
    let dir = crate::repo::resolve(ops, cwd, arg)?;
    Ok(find(&dir).unwrap_or(dir))
}

fn activity(ops: &Ops, params: &Value) -> Result<Value> {
    let home = ops.home();
    let days = params["days"].as_u64().unwrap_or(7);
    let (zone, offset) = day_offset();
    let now = crate::note::now();
    let since = period_start(now, days, offset);
    // Read-only on the side, so these queries never wait for or hold the daemon's own
    // connection, which records every tool call (decision 0030).
    let mut lap = crate::trace::Lap::start();
    let state = State::open_read_only(&home.join("state.db"))?;
    let state = state.as_ref();
    let repo = match params["repo"].as_str().filter(|r| !r.is_empty()) {
        Some(arg) => Some(repo_key(ops, state, params["cwd"].as_str(), arg)?),
        None => None,
    };
    let repo = repo.as_deref();

    // The figures count the agents' calls; the command line's are shown apart, as `cli`.
    let (cli, rows): (Vec<_>, Vec<_>) = match state {
        Some(s) => s.calls(since, repo)?.into_iter().partition(|r| r.cli),
        None => Default::default(),
    };
    lap.lap("calls");
    let cli = state::by_tool(&cli);
    let cli = json!({
        "calls": cli.values().map(|t| t.calls).sum::<u64>(),
        "tokens": cli.values().map(|t| t.tokens).sum::<u64>(),
        "tools": cli.iter().map(|(name, t)| json!({
            "tool": name,
            "calls": t.calls,
            "failed": t.failed,
            "tokens": t.tokens,
            "median_ms": percentile(t.millis.clone(), 50),
        })).collect::<Vec<_>>(),
    });
    let tools = state::by_tool(&rows);
    let tool_rows: Vec<Value> = tools
        .iter()
        .map(|(name, t)| {
            json!({
                "tool": name,
                "calls": t.calls,
                "tokens": t.tokens,
                "bytes": t.bytes,
                "median_ms": percentile(t.millis.clone(), 50),
                "p90_ms": percentile(t.millis.clone(), 90),
                "p95_ms": percentile(t.millis.clone(), 95),
                "p99_ms": percentile(t.millis.clone(), 99),
                "failed": t.failed,
            })
        })
        .collect();

    let today = day(now, offset);
    // Rows are in call order, which is not quite time order.
    let first = match (days, rows.iter().map(|r| r.time).min()) {
        (0, Some(t)) => day(t, offset).min(today),
        (0, None) => today,
        _ => day(since, offset),
    };
    let mut per_day: BTreeMap<i64, BTreeMap<String, (u64, u64)>> =
        (first..=today).map(|d| (d, BTreeMap::new())).collect();
    let mut failed: HashMap<i64, u64> = HashMap::new();
    for r in &rows {
        let d = day(r.time, offset);
        if let Some(tools) = per_day.get_mut(&d) {
            let e = tools.entry(r.tool.clone()).or_default();
            e.0 += 1;
            e.1 += r.tokens;
            *failed.entry(d).or_default() += u64::from(!r.ok);
        }
    }
    // The sessions that called a Beacon tool each day; the command line's calls are no session.
    let mut sessions: HashMap<i64, HashSet<String>> = HashMap::new();
    if let Some(s) = state
        && s.has_table("ledger")?
    {
        let mut stmt = s.conn().prepare(
            "SELECT time, session FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli'",
        )?;
        for row in stmt.query_map(params![since, repo], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })? {
            let (t, session) = row?;
            sessions.entry(day(t, offset)).or_default().insert(session);
        }
    }
    let per_day: Vec<Value> = per_day
        .into_iter()
        .map(|(d, tools)| {
            let tools: Map<String, Value> = tools
                .into_iter()
                .map(|(t, (calls, tokens))| (t, json!({"calls": calls, "tokens": tokens})))
                .collect();
            json!({
                "date": date(d),
                "tools": tools,
                "failed": failed.get(&d).copied().unwrap_or(0),
                "sessions": sessions.get(&d).map_or(0, HashSet::len),
            })
        })
        .collect();

    let read_whole = match state {
        Some(s) => s.read_whole(since, repo)?.map(|w| {
            json!({
                "tokens": w.tokens,
                "whole_tokens": w.whole_tokens,
                "share": pct(w.tokens, w.whole_tokens),
            })
        }),
        None => None,
    };

    let (session_count, recent) = match state {
        Some(s) if s.has_table("ledger")? => (
            s.conn().query_row(
                "SELECT COUNT(DISTINCT session) FROM ledger
                 WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli'",
                params![since, repo],
                |r| r.get::<_, i64>(0),
            )? as u64,
            s.sessions(since, repo, 20)?,
        ),
        _ => (0, Vec::new()),
    };
    // The repo of each session's latest call in the period, in one query; none when that call
    // failed before a repo was found.
    let mut latest: HashMap<String, Option<String>> = HashMap::new();
    if let Some(s) = state
        && !recent.is_empty()
    {
        let mut stmt = s.conn().prepare(
            "SELECT l.session, l.repo FROM ledger l JOIN (SELECT MAX(id) AS id FROM ledger
                 WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli'
                 GROUP BY session) m ON l.id = m.id",
        )?;
        for row in stmt.query_map(params![since, repo], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })? {
            let (session, dir) = row?;
            latest.insert(session, dir);
        }
    }
    lap.lap("sessions");
    let known = listed_filter(ops, params)?;
    let mut names = crate::repo::Names::new(home);
    let recent: Vec<Value> = recent
        .into_iter()
        .map(|s| {
            let dir = latest.get(&s.session).cloned().flatten();
            let (dir, name) = match dir {
                Some(d) if !shown(&known, &d) => (None, Some(NOT_LISTED.to_string())),
                Some(d) => {
                    let name = names.of(&d);
                    (Some(d), Some(name))
                }
                None => (None, None),
            };
            json!({
                "session": s.session,
                "first": s.first,
                "last": s.last,
                "calls": s.calls,
                "tokens": s.tokens,
                "repo": dir,
                "name": name,
            })
        })
        .collect();
    lap.lap("recent");

    let hooks = match state {
        Some(s) => hooks(home, s, since, repo)?,
        None => no_hooks(false),
    };
    lap.lap("hooks");

    Ok(json!({
        "days": days,
        "since": since,
        "now": now,
        "zone": zone,
        "utc_offset_seconds": offset,
        "repo": repo.map(|r| json!({"repo": r, "name": crate::repo::name_of_dir(home, r)})),
        "totals": {
            "calls": rows.len(),
            "tokens": tools.values().map(|t| t.tokens).sum::<u64>(),
            "failed": tools.values().map(|t| t.failed).sum::<u64>(),
        },
        "tools": tool_rows,
        "cli": cli,
        "per_day": per_day,
        "read_whole": read_whole,
        "sessions": {"count": session_count, "recent": recent},
        "hooks": hooks,
    }))
}

/// The hook part of `stats.activity`. Its sessions are split by the repo list; the bytes
/// opened (Beacon's `read` among them) and the files read most count the repos of
/// [`crate::hook::Figures::scope`], as the action table does.
fn hooks(home: &Path, s: &State, since: i64, repo: Option<&str>) -> Result<Value> {
    let list = crate::registry::load(home)?;
    let Some(f) = crate::hook::figures(s, since, repo, &list)? else {
        let any: i64 = if s.has_table("touch")? {
            s.conn()
                .query_row("SELECT EXISTS(SELECT 1 FROM touch)", [], |r| r.get(0))?
        } else {
            0
        };
        return Ok(no_hooks(any > 0));
    };
    let through = |t: crate::hook::Through| json!({"rows": t.rows, "bytes": t.bytes});
    let actions: Vec<Value> = f
        .actions
        .iter()
        .map(|(a, built_in, shell)| {
            json!({"action": a, "built_in": through(*built_in), "shell": through(*shell)})
        })
        .collect();
    let (_, read_built_in, read_shell) = f.actions[0];
    let scope = f.scope;
    let in_scope = |dir: &str| crate::hook::served_as(&list, dir) == scope;
    let mut beacon_read = 0;
    if s.has_table("ledger")? {
        let mut stmt = s.conn().prepare(
            "SELECT repo, SUM(served_bytes) FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND tool = 'read'
               AND session != 'cli' GROUP BY repo",
        )?;
        // A call that failed before a repo was found has none, and is in no scope.
        for row in stmt.query_map(params![since, repo], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (dir, bytes) = row?;
            if dir.is_some_and(|d| in_scope(&d)) {
                beacon_read += bytes as u64;
            }
        }
    }
    let mut stmt = s.conn().prepare(
        "SELECT repo, path, COUNT(*), MAX(bytes) FROM touch
         WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND action = 'read' AND path IS NOT NULL
         GROUP BY repo, path ORDER BY 3 DESC, 4 DESC, path",
    )?;
    let mut names = crate::repo::Names::new(home);
    let most_read: Vec<Value> = stmt
        .query_map(params![since, repo], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?
        .filter(|row| row.as_ref().map_or(true, |(dir, ..)| in_scope(dir)))
        .take(10)
        .map(|row| {
            let (dir, path, reads, bytes) = row?;
            Ok(json!({
                "repo": dir,
                "name": names.of(&dir),
                "path": path,
                "reads": reads,
                "largest_bytes": bytes,
            }))
        })
        .collect::<Result<_>>()?;
    Ok(json!({
        "recorded": true,
        "sessions": f.sessions,
        "used_beacon": f.used,
        "tracked_sessions": f.tracked,
        "tracked_used_beacon": f.tracked_used,
        "unserved_sessions": f.unserved,
        "unserved_used_beacon": f.unserved_used,
        "scope": match f.scope {
            Served::Listed => "listed",
            Served::Tracked => "tracked",
            Served::Not => "not_served",
        },
        "actions": actions,
        "opened": {
            "beacon_read": beacon_read,
            "built_in_read": read_built_in.bytes.unwrap_or(0),
            "shell_read": read_shell.bytes.unwrap_or(0),
        },
        "most_read": most_read,
    }))
}

/// The hook part when the hooks recorded nothing in the period; `ever` says whether they
/// recorded anything at all.
fn no_hooks(ever: bool) -> Value {
    let reason = if ever {
        "The hooks recorded nothing in this period."
    } else {
        "The hooks have recorded nothing: they are not installed (`beacon init` installs them), or no session has run since."
    };
    json!({"recorded": false, "reason": reason})
}

/// The name a LAN peer gets for a repo Beacon no longer knows, in place of its name and path.
pub const NOT_LISTED: &str = "a repo not in the list";

/// With `listed_only` (which the page's listener sets for another computer, and only for one;
/// audit 15 U2), the repos Beacon knows (listed, or in the index) as `repo.list` gives them;
/// `None` otherwise. Ledger rows outlive a removed repo, and a LAN peer is shown only repos it
/// could name (decision 0043), as the hooks panel keeps to its scope.
fn listed_filter(ops: &Ops, params: &Value) -> Result<Option<HashSet<String>>> {
    if params["listed_only"].as_bool() != Some(true) {
        return Ok(None);
    }
    Ok(Some(crate::repo::known_dirs(ops)?.into_iter().collect()))
}

/// Whether the stored repo `dir` may be shown by its path and name.
fn shown(known: &Option<HashSet<String>>, dir: &str) -> bool {
    known.as_ref().is_none_or(|k| k.contains(&same_dir(dir)))
}

/// What `read` sent against the whole files its targets named, in tokens (bytes / 4), and what
/// never loaded: each row's whole files less what it sent, never below zero, summed (audit 15
/// U1), so a total is the sum of its days and of its repos, and a read whose answer outgrew its
/// files (a failed read has `full_bytes` 0) counts 0 rather than eating other reads' figure.
#[derive(Default, Clone, Copy)]
struct Kept {
    sent: u64,
    whole: u64,
    never: u64,
}

impl Kept {
    fn add(&mut self, sent: u64, whole: u64) {
        self.sent += sent;
        self.whole += whole;
        self.never += whole.saturating_sub(sent);
    }

    fn json(self) -> Value {
        json!({
            "sent": self.sent,
            "whole": self.whole,
            "never_loaded": self.never,
        })
    }
}

/// Where `stats.savings` puts a ledger row's repo: the stored common dir (none for a call that
/// failed before a repo was found), or, for a LAN peer, one row for every repo no longer known.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum RepoRow {
    Dir(Option<String>),
    NotListed,
}

/// One repo's part of `stats.savings`.
#[derive(Default)]
struct RepoKept {
    sessions: BTreeSet<String>,
    calls: u64,
    tokens: u64,
    kept: Kept,
}

/// The read gate's actions in the hooks' `touch` rows (decision 0048), by the key
/// `stats.savings` gives each count under.
const GATE_ACTIONS: [(&str, &str); 4] = [
    ("gate-whole", "whole"),
    ("gate-then-ranged", "then_ranged"),
    ("gate-then-whole", "then_whole"),
    ("gate-repeat", "repeat"),
];

/// The read gate's two queries on the `touch` rows (`stats.savings`): when a gate action was
/// first recorded (`?1` the repo or NULL), and how many of each there were in the period (`?1`
/// its start, `?2` the repo or NULL). Step 9's test checks both use the `touch_action` index.
pub(crate) fn gate_sql() -> [String; 2] {
    let list = GATE_ACTIONS.map(|(a, _)| format!("'{a}'")).join(", ");
    [
        format!(
            "SELECT MIN(time) FROM touch WHERE action IN ({list}) AND (?1 IS NULL OR repo = ?1)"
        ),
        format!(
            "SELECT action, COUNT(*) FROM touch
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND action IN ({list}) GROUP BY action"
        ),
    ]
}

/// `stats.savings`: for the period (`days` as `stats.activity` takes it, 0 from the first
/// call) and optionally one `repo`, what `read` sent against the whole files it named (the
/// ledger's `full_bytes`; only rows that recorded them), in total, per day, per repo, and every
/// tool's calls and tokens; and the read gate's counts from the hooks' rows. The command line's
/// calls (session `cli`) are left out, as the ledger leaves them out of its sessions. A `read`
/// row's whole files are its `full_bytes` / 4 rounded up, as its answer's tokens are; "never
/// loaded" is each row's whole files less what it sent, never below zero, summed (`Kept`). For a
/// LAN peer (`listed_only`) the repos Beacon no longer knows are one row, `NOT_LISTED`, with no
/// path. An upper bound, not a measured saving: an agent might have read a range anyway.
fn savings(ops: &Ops, params: &Value) -> Result<Value> {
    let home = ops.home();
    let days = params["days"].as_u64().unwrap_or(7);
    let (zone, offset) = day_offset();
    let now = crate::note::now();
    let since = period_start(now, days, offset);
    // Read-only on the side, as `stats.activity` (decision 0030).
    let state = State::open_read_only(&home.join("state.db"))?;
    let state = state.as_ref();
    let repo = match params["repo"].as_str().filter(|r| !r.is_empty()) {
        Some(arg) => Some(repo_key(ops, state, params["cwd"].as_str(), arg)?),
        None => None,
    };
    let repo = repo.as_deref();
    let known = listed_filter(ops, params)?;

    let mut first = None;
    let mut totals = Kept::default();
    let mut repo_dirs: BTreeSet<String> = BTreeSet::new();
    let (mut calls, mut tokens) = (0u64, 0u64);
    let mut sessions: BTreeSet<String> = BTreeSet::new();
    let mut per_day: BTreeMap<i64, Kept> = BTreeMap::new();
    let mut per_repo: BTreeMap<RepoRow, RepoKept> = BTreeMap::new();
    let mut per_tool: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    if let Some(s) = state
        && s.has_table("ledger")?
    {
        first = s.conn().query_row(
            "SELECT MIN(time) FROM ledger WHERE session != 'cli' AND (?1 IS NULL OR repo = ?1)",
            params![repo],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        // A file from before state step 5 has no `full_bytes`.
        let has_full: bool = s.conn().query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('ledger') WHERE name = 'full_bytes'",
            [],
            |r| r.get(0),
        )?;
        let sql = format!(
            "SELECT time, session, repo, tool, tokens, {} FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli'",
            if has_full { "full_bytes" } else { "NULL" }
        );
        let mut stmt = s.conn().prepare(&sql)?;
        let rows = stmt.query_map(params![since, repo], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)? as u64,
                r.get::<_, Option<i64>>(5)?,
            ))
        })?;
        for row in rows {
            let (time, session, dir, tool, t, full) = row?;
            calls += 1;
            tokens += t;
            let tool_row = per_tool.entry(tool.clone()).or_default();
            tool_row.0 += 1;
            tool_row.1 += t;
            let key = match dir {
                Some(d) if !shown(&known, &d) => {
                    repo_dirs.insert(same_dir(&d));
                    RepoRow::NotListed
                }
                Some(d) => {
                    repo_dirs.insert(same_dir(&d));
                    RepoRow::Dir(Some(d))
                }
                None => RepoRow::Dir(None),
            };
            let r = per_repo.entry(key).or_default();
            r.calls += 1;
            r.tokens += t;
            r.sessions.insert(session.clone());
            sessions.insert(session);
            if let (true, Some(full)) = (tool == "read", full) {
                let whole = (full.max(0) as u64).div_ceil(4);
                totals.add(t, whole);
                r.kept.add(t, whole);
                per_day.entry(day(time, offset)).or_default().add(t, whole);
            }
        }
    }

    let today = day(now, offset);
    let start = match (days, first) {
        (0, Some(t)) => day(t, offset).min(today),
        (0, None) => today,
        _ => day(since, offset),
    };
    let per_day: Vec<Value> = (start..=today)
        .map(|d| {
            let mut v = per_day.get(&d).copied().unwrap_or_default().json();
            v["date"] = json!(date(d));
            v
        })
        .collect();
    let repos_count = repo_dirs.len();
    let mut names = crate::repo::Names::new(home);
    let mut repos: Vec<(u64, String, Value)> = per_repo
        .into_iter()
        .map(|(key, r)| {
            let (dir, name) = match key {
                RepoRow::Dir(dir) => {
                    let name = dir.as_deref().map(|d| names.of(d));
                    (dir, name)
                }
                RepoRow::NotListed => (None, Some(NOT_LISTED.to_string())),
            };
            let never = r.kept.never;
            let mut v = r.kept.json();
            v["repo"] = json!(dir);
            v["name"] = json!(name);
            v["sessions"] = json!(r.sessions.len());
            v["calls"] = json!(r.calls);
            v["tokens"] = json!(r.tokens);
            (never, name.unwrap_or_default(), v)
        })
        .collect();
    repos.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut tools: Vec<(String, (u64, u64))> = per_tool.into_iter().collect();
    tools.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));

    let mut gate = json!({"first": null});
    for (_, key) in GATE_ACTIONS {
        gate[key] = json!(0);
    }
    if let Some(s) = state
        && s.has_table("touch")?
    {
        let [first, counts] = gate_sql();
        gate["first"] = json!(
            s.conn()
                .query_row(&first, params![repo], |r| r.get::<_, Option<i64>>(0))?
        );
        let mut stmt = s.conn().prepare(&counts)?;
        for row in stmt.query_map(params![since, repo], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (action, count) = row?;
            if let Some((_, key)) = GATE_ACTIONS.iter().find(|(a, _)| *a == action) {
                gate[*key] = json!(count);
            }
        }
    }

    let mut total = totals.json();
    total["calls"] = json!(calls);
    total["tokens"] = json!(tokens);
    total["sessions"] = json!(sessions.len());
    total["repos"] = json!(repos_count);
    Ok(json!({
        "days": days,
        "since": since,
        "now": now,
        "first": first,
        "zone": zone,
        "utc_offset_seconds": offset,
        "repo": repo.map(|r| json!({"repo": r, "name": crate::repo::name_of_dir(home, r)})),
        "totals": total,
        "per_day": per_day,
        "repos": repos.into_iter().map(|r| r.2).collect::<Vec<_>>(),
        "tools": tools
            .into_iter()
            .map(|(tool, (calls, tokens))| json!({"tool": tool, "calls": calls, "tokens": tokens}))
            .collect::<Vec<_>>(),
        "gate": gate,
    }))
}

/// The files in `dir` named `<prefix><YYYY-MM-DD><ext>` with their dates, newest first; any
/// other name (a copy, a backup) is left out.
pub(crate) fn reports(dir: &Path, prefix: &str, ext: &str) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let dated = |d: &str| {
        d.len() == 10
            && d.bytes().enumerate().all(|(i, c)| {
                if i == 4 || i == 7 {
                    c == b'-'
                } else {
                    c.is_ascii_digit()
                }
            })
    };
    let mut found: Vec<(PathBuf, String)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let date = name.strip_prefix(prefix)?.strip_suffix(ext)?.to_string();
            dated(&date).then(|| (e.path(), date))
        })
        .collect();
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found
}

/// The newest file in `dir` named `baseline-<date><ext>`.
fn newest_report(dir: &Path, ext: &str) -> Option<(PathBuf, String)> {
    reports(dir, "baseline-", ext).into_iter().next()
}

fn baseline(home: &Path) -> Result<Value> {
    let dir = home.join("reports");
    if let Some((file, date)) = newest_report(&dir, ".json") {
        let text = std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
        let report: Value =
            serde_json::from_str(&text).with_context(|| file.display().to_string())?;
        return Ok(json!({"file": file.to_string_lossy(), "date": date, "report": report}));
    }
    let markdown = newest_report(&dir, ".md");
    let message = match &markdown {
        Some((file, _)) => format!(
            "the newest baseline, {}, has no JSON beside it; run `beacon baseline` again to see it here",
            file.display()
        ),
        None => "no baseline yet; run `beacon baseline --logs <Claude Code project folder>`".into(),
    };
    Ok(json!({
        "file": null,
        "markdown": markdown.map(|(f, d)| json!({"file": f.to_string_lossy(), "date": d})),
        "message": message,
    }))
}

/// Every `misses-<date>.json` that `beacon misses` wrote, newest first, and the newest one's
/// figures; or, when the newest cannot be read or lacks what the page draws (a file cut short,
/// one of another version), `error` saying why in place of the figures.
fn misses(home: &Path) -> Result<Value> {
    let list = reports(&home.join("reports"), "misses-", ".json");
    let names: Vec<Value> = list
        .iter()
        .map(|(f, d)| json!({"file": f.to_string_lossy(), "date": d}))
        .collect();
    let Some((file, date)) = list.first() else {
        return Ok(json!({
            "file": null,
            "reports": names,
            "message": "no misses report yet; run `beacon misses`",
        }));
    };
    let report = std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()))
        .and_then(|r| match unusable(&r) {
            Some(why) => Err(why),
            None => Ok(r),
        });
    Ok(match report {
        Ok(r) => {
            json!({"file": file.to_string_lossy(), "date": date, "report": r, "reports": names})
        }
        Err(e) => {
            json!({"file": file.to_string_lossy(), "date": date, "error": e, "reports": names})
        }
    })
}

/// `stats.recent {repo, days}` (default 7 days) and `stats.heat {repo, days, session?}` (default
/// 14 days), read from the hooks' touch log on the side (decision 0081); local only, since a
/// handoff's text can say anything. With no state file yet: no session and no row.
fn recent(ops: &Ops, method: &str, params: &Value) -> Result<Value> {
    let Some(arg) = params["repo"].as_str().filter(|r| !r.is_empty()) else {
        bail!("{method} needs a repo");
    };
    // The common dir as the hooks and the board have it: discovered from the main checkout, as
    // the graph methods find their worktree (no scan of the rows for the stored spellings).
    let main = crate::repo::main_checkout(ops, params["cwd"].as_str(), arg)?;
    let repo = crate::git::discover_fast(Path::new(&main.root))?.common_dir;
    let state = State::open_read_only(&ops.home().join("state.db"))?;
    let now = crate::note::now();
    let recent = method == "stats.recent";
    let days = params["days"].as_u64().unwrap_or(if recent {
        crate::recent::RECENT_DAYS
    } else {
        crate::recent::HEAT_DAYS
    });
    let Some(state) = state else {
        return Ok(if recent {
            json!({"days": days, "since": now - days as i64 * 86_400, "sessions": []})
        } else {
            json!({})
        });
    };
    if recent {
        return Ok((*crate::recent::recent(&state, ops.home(), &repo, days, now)?).clone());
    }
    let session = params["session"].as_str();
    let heat = crate::recent::heat(&state, ops.home(), &repo, days, session, now)?;
    Ok(json!(*heat))
}

/// Why a misses report cannot be drawn: the first field the page and `render` read that is
/// missing or of another type.
fn unusable(r: &Value) -> Option<String> {
    if !r.is_object() {
        return Some("it is not a JSON object".into());
    }
    let missing = |k: &str| Some(format!("it has no `{k}` field of the expected type"));
    for k in ["since", "now"] {
        if !r[k].is_string() {
            return missing(k);
        }
    }
    for k in ["summary", "repos", "top_names", "top_files", "note_actions"] {
        if !r[k].is_array() {
            return missing(k);
        }
    }
    if !r["total"].is_object() {
        return missing("total");
    }
    None
}

/// One benchmark run as `stats.bench` shows it.
struct BenchRun {
    task: String,
    arm: String,
    measured: bool,
    passed: bool,
    turns: u64,
    input: u64,
}

fn bench(home: &Path) -> Result<Value> {
    let mut suites = Vec::new();
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(home.join("bench")) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort();
    for suite in dirs {
        let newest = std::fs::read_dir(suite.join("results"))
            .ok()
            .and_then(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.join("runs.jsonl").is_file())
                    .max()
            });
        let Some(results) = newest else { continue };
        let text = std::fs::read_to_string(results.join("runs.jsonl"))
            .with_context(|| results.display().to_string())?;
        let mut runs = Vec::new();
        let mut parsed = Vec::new();
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let f = &v["figures"];
            let u = |k: &str| f[k].as_u64().unwrap_or(0);
            let run = BenchRun {
                task: v["task"].as_str().unwrap_or_default().to_string(),
                arm: v["arm"].as_str().unwrap_or_default().to_string(),
                measured: crate::bench::counts_toward_medians(
                    v["status"].as_str().unwrap_or_default(),
                    v["no_transcript"].as_bool().unwrap_or(false),
                ),
                passed: v["passed"].as_bool().unwrap_or(false),
                turns: u("turns"),
                input: u("input") + u("cache_write") + u("cache_read"),
            };
            runs.push(json!({
                "task": run.task,
                "arm": run.arm,
                "n": v["n"],
                "status": v["status"],
                "passed": run.passed,
                "turns": run.turns,
                "input_tokens": run.input,
                "cost_usd": v["cost_usd"],
            }));
            parsed.push(run);
        }
        let mut tasks: Vec<&str> = parsed.iter().map(|r| r.task.as_str()).collect();
        tasks.sort();
        tasks.dedup();
        let arm = |task: &str, arm: &str| -> Option<Value> {
            let rs: Vec<&BenchRun> = parsed
                .iter()
                .filter(|r| r.task == task && r.arm == arm)
                .collect();
            if rs.is_empty() {
                return None;
            }
            let m: Vec<&&BenchRun> = rs.iter().filter(|r| r.measured).collect();
            Some(json!({
                "runs": rs.len(),
                "passed": rs.iter().filter(|r| r.passed).count(),
                "median_turns": percentile(m.iter().map(|r| r.turns).collect(), 50),
                "median_input_tokens": percentile(m.iter().map(|r| r.input).collect(), 50),
            }))
        };
        let both: Vec<Value> = tasks
            .iter()
            .filter_map(|t| {
                let (off, on) = (arm(t, "off")?, arm(t, "on")?);
                Some(json!({"task": t, "off": off, "on": on}))
            })
            .collect();
        suites.push(json!({
            "suite": suite.file_name().map(|n| n.to_string_lossy().into_owned()),
            "results": results.file_name().map(|n| n.to_string_lossy().into_owned()),
            "folder": results.to_string_lossy(),
            "runs": runs,
            "both": both,
        }));
    }
    Ok(json!({"suites": suites}))
}

fn num(v: &Value) -> String {
    v.as_u64().map_or("-".to_string(), n)
}

pub(crate) fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

/// The text `beacon stats` prints for a method's JSON answer.
pub fn render(method: &str, v: &Value) -> String {
    let mut o = String::new();
    match method {
        "stats.overview" => {
            let d = &v["daemon"];
            o.push_str(&format!(
                "daemon: v{}, pid {}, up {}s, home {}\n",
                d["version"].as_str().unwrap_or_default(),
                d["pid"],
                d["uptime_seconds"],
                d["home"].as_str().unwrap_or_default()
            ));
            let i = &v["index"];
            o.push_str(&format!(
                "index: {} in tables, indexes and free pages; the file itself {}\n\n",
                size(u(&i["bytes"])),
                size(u(&i["file_bytes"]))
            ));
            let total: u64 = arr(&i["parts"])
                .iter()
                .filter_map(|p| p["bytes"].as_u64())
                .sum();
            table(
                &mut o,
                &["part", "bytes", "share"],
                arr(&i["parts"])
                    .iter()
                    .map(|p| {
                        vec![
                            p["name"].as_str().unwrap_or_default().to_string(),
                            num(&p["bytes"]),
                            pct(p["bytes"].as_u64().unwrap_or(0), total),
                        ]
                    })
                    .collect(),
            );
            let t = &v["totals"];
            let s = &t["repos_by_state"];
            o.push_str(&format!(
                "repos: {} ({} active, {} paused, {} unlisted); worktrees synced: {}\n",
                num(&t["repos"]),
                num(&s["active"]),
                num(&s["paused"]),
                num(&s["unlisted"]),
                num(&t["worktrees"])
            ));
            o.push_str(&format!(
                "files in views: {}; distinct contents: {} ({} indexed, {} skipped, {} never indexed by the profile, {} to index)\n",
                num(&t["files"]),
                num(&t["contents"]),
                num(&t["indexed"]),
                num(&t["skipped"]),
                num(&t["excluded"]),
                num(&t["pending"])
            ));
            o.push_str(&format!(
                "symbols: {}; doc sections: {}\n\n",
                num(&t["symbols"]),
                num(&t["doc_sections"])
            ));
            table(
                &mut o,
                &["language", "extensions", "Beacon reads", "contents"],
                arr(&v["languages"])
                    .iter()
                    .map(|l| {
                        vec![
                            l["name"].as_str().unwrap_or_default().to_string(),
                            arr(&l["extensions"])
                                .iter()
                                .filter_map(|e| e.as_str())
                                .collect::<Vec<_>>()
                                .join(" "),
                            l["reads"].as_str().unwrap_or_default().to_string(),
                            num(&l["contents"]),
                        ]
                    })
                    .collect(),
            );
            let mut text_only: Vec<String> = arr(&v["text_only"])
                .iter()
                .map(|x| {
                    format!(
                        "{} {}",
                        x["ext"].as_str().unwrap_or_default(),
                        num(&x["contents"])
                    )
                })
                .collect();
            if let Some(more) = v["text_only_more"].as_u64().filter(|&m| m > 0) {
                text_only.push(format!("… {} more", n(more)));
            }
            if !text_only.is_empty() {
                o.push_str(&format!(
                    "text only (lines found by locate, no symbols): {}\n\n",
                    text_only.join(" · ")
                ));
            }
            let attention = arr(&v["attention"]);
            if attention.is_empty() {
                o.push_str("nothing needs attention");
            } else {
                o.push_str("needs attention:");
                for a in attention {
                    o.push_str(&format!(
                        "\n- {}: {}",
                        a["name"].as_str().unwrap_or_default(),
                        a["text"].as_str().unwrap_or_default()
                    ));
                    let fix: Vec<String> = arr(&a["fix"])
                        .iter()
                        .filter_map(|s| s["command"].as_str().map(str::to_string))
                        .collect();
                    if !fix.is_empty() {
                        o.push_str(&format!("\n  fix: {}", fix.join("; ")));
                    }
                }
            }
        }
        "stats.activity" => {
            let period = match v["days"].as_u64() {
                Some(0) => "all recorded days".to_string(),
                Some(1) => "today".to_string(),
                Some(d) => format!("the last {d} days"),
                None => String::new(),
            };
            let repo = v["repo"]["name"]
                .as_str()
                .map_or(String::new(), |r| format!(" in {r}"));
            let t = &v["totals"];
            o.push_str(&format!(
                "{} calls, {} tokens served to agents{repo} in {period} (days cut in {} time)\n\n",
                num(&t["calls"]),
                num(&t["tokens"]),
                v["zone"].as_str().unwrap_or_default()
            ));
            let tools = arr(&v["tools"]);
            if tools.is_empty() {
                o.push_str("no agent calls recorded\n\n");
            } else {
                table(
                    &mut o,
                    &["tool", "calls", "tokens", "median ms", "p95 ms", "failed"],
                    tools
                        .iter()
                        .map(|t| {
                            vec![
                                t["tool"].as_str().unwrap_or_default().to_string(),
                                num(&t["calls"]),
                                num(&t["tokens"]),
                                num(&t["median_ms"]),
                                num(&t["p95_ms"]),
                                num(&t["failed"]),
                            ]
                        })
                        .collect(),
                );
                let names: Vec<String> = tools
                    .iter()
                    .filter_map(|t| t["tool"].as_str().map(str::to_string))
                    .collect();
                let mut head: Vec<&str> = vec!["date"];
                head.extend(names.iter().map(|s| s.as_str()));
                head.push("tokens");
                table(
                    &mut o,
                    &head,
                    arr(&v["per_day"])
                        .iter()
                        .map(|d| {
                            let mut row = vec![d["date"].as_str().unwrap_or_default().to_string()];
                            let mut tokens = 0;
                            for name in &names {
                                let e = &d["tools"][name];
                                row.push(e["calls"].as_u64().map_or("0".into(), n));
                                tokens += e["tokens"].as_u64().unwrap_or(0);
                            }
                            row.push(n(tokens));
                            row
                        })
                        .collect(),
                );
            }
            if let Some(w) = v["read_whole"].as_object() {
                o.push_str(&format!(
                    "read served {} tokens; reading the same files whole would be {} tokens ({} of that)\n\n",
                    num(&w["tokens"]),
                    num(&w["whole_tokens"]),
                    w["share"].as_str().unwrap_or_default()
                ));
            }
            let cli = &v["cli"];
            let calls = cli["calls"].as_u64().unwrap_or(0);
            if calls > 0 {
                o.push_str(&state::cli_line(calls, cli["tokens"].as_u64().unwrap_or(0)));
                o.push_str("\n\n");
            }
            let s = &v["sessions"];
            o.push_str(&format!(
                "sessions that called a Beacon tool: {}\n\n",
                num(&s["count"])
            ));
            let recent = arr(&s["recent"]);
            if !recent.is_empty() {
                table(
                    &mut o,
                    &["session", "first (UTC)", "last (UTC)", "calls", "tokens"],
                    recent
                        .iter()
                        .map(|r| {
                            vec![
                                r["session"].as_str().unwrap_or_default().to_string(),
                                state::utc(r["first"].as_i64().unwrap_or(0)),
                                state::utc(r["last"].as_i64().unwrap_or(0)),
                                num(&r["calls"]),
                                num(&r["tokens"]),
                            ]
                        })
                        .collect(),
                );
            }
            let h = &v["hooks"];
            if h["recorded"] != json!(true) {
                o.push_str(h["reason"].as_str().unwrap_or_default());
            } else {
                let count = |k: &str| h[k].as_u64().unwrap_or(0);
                let f = crate::hook::Figures {
                    sessions: count("sessions"),
                    used: count("used_beacon"),
                    tracked: count("tracked_sessions"),
                    tracked_used: count("tracked_used_beacon"),
                    unserved: count("unserved_sessions"),
                    unserved_used: count("unserved_used_beacon"),
                    scope: match h["scope"].as_str() {
                        Some("tracked") => Served::Tracked,
                        Some("not_served") => Served::Not,
                        _ => Served::Listed,
                    },
                    actions: Default::default(),
                };
                o.push_str(&crate::hook::sessions_lines(&f));
                o.push_str(&format!(
                    "what the hooks recorded in {}:\n\n",
                    f.scope_words()
                ));
                let op = &h["opened"];
                table(
                    &mut o,
                    &["files opened through", "bytes"],
                    vec![
                        vec!["Beacon read".into(), num(&op["beacon_read"])],
                        vec!["built-in Read".into(), num(&op["built_in_read"])],
                        vec!["shell commands".into(), num(&op["shell_read"])],
                    ],
                );
                let most = arr(&h["most_read"]);
                if !most.is_empty() {
                    table(
                        &mut o,
                        &["read most outside Beacon", "repo", "reads", "largest bytes"],
                        most.iter()
                            .map(|m| {
                                vec![
                                    m["path"].as_str().unwrap_or_default().to_string(),
                                    m["name"].as_str().unwrap_or_default().to_string(),
                                    num(&m["reads"]),
                                    num(&m["largest_bytes"]),
                                ]
                            })
                            .collect(),
                    );
                }
            }
        }
        "stats.savings" => {
            let period = match v["days"].as_u64() {
                Some(0) => "since the first call".to_string(),
                Some(1) => "today".to_string(),
                Some(d) => format!("in the last {d} days"),
                None => String::new(),
            };
            let repo = v["repo"]["name"]
                .as_str()
                .map_or(String::new(), |r| format!(" in {r}"));
            let t = &v["totals"];
            let whole = t["whole"].as_u64().unwrap_or(0);
            let never = t["never_loaded"].as_u64().unwrap_or(0);
            o.push_str(&format!(
                "read sent {} tokens against {} in the whole files it named: {} never loaded ({} of the whole files){repo} {period} (days cut in {} time)\n",
                num(&t["sent"]),
                n(whole),
                n(never),
                pct(never, whole),
                v["zone"].as_str().unwrap_or_default()
            ));
            o.push_str(&format!(
                "all tools: {} calls, {} tokens sent; {} sessions in {} repos (command-line calls not counted)\n",
                num(&t["calls"]),
                num(&t["tokens"]),
                num(&t["sessions"]),
                num(&t["repos"])
            ));
            o.push_str(
                "an upper bound at 4 bytes a token, `read` only: an agent might have read a range anyway\n\n",
            );
            table(
                &mut o,
                &["date", "sent", "never loaded", "whole files"],
                arr(&v["per_day"])
                    .iter()
                    .map(|d| {
                        vec![
                            d["date"].as_str().unwrap_or_default().to_string(),
                            num(&d["sent"]),
                            num(&d["never_loaded"]),
                            num(&d["whole"]),
                        ]
                    })
                    .collect(),
            );
            let repos = arr(&v["repos"]);
            if !repos.is_empty() {
                table(
                    &mut o,
                    &[
                        "repo",
                        "sessions",
                        "calls",
                        "tokens",
                        "read sent",
                        "never loaded",
                    ],
                    repos
                        .iter()
                        .map(|r| {
                            vec![
                                r["name"].as_str().unwrap_or("(no repo)").to_string(),
                                num(&r["sessions"]),
                                num(&r["calls"]),
                                num(&r["tokens"]),
                                num(&r["sent"]),
                                num(&r["never_loaded"]),
                            ]
                        })
                        .collect(),
                );
                table(
                    &mut o,
                    &["tool", "calls", "tokens"],
                    arr(&v["tools"])
                        .iter()
                        .map(|t| {
                            vec![
                                t["tool"].as_str().unwrap_or_default().to_string(),
                                num(&t["calls"]),
                                num(&t["tokens"]),
                            ]
                        })
                        .collect(),
                );
            }
            let g = &v["gate"];
            o.push_str(&format!(
                "read gate: {} whole reads held back, then {} read a range and {} the whole file; {} repeat reads held back",
                num(&g["whole"]),
                num(&g["then_ranged"]),
                num(&g["then_whole"]),
                num(&g["repeat"])
            ));
        }
        "stats.baseline" => {
            let Some(r) = v["report"].as_object() else {
                return v["message"].as_str().unwrap_or_default().to_string();
            };
            let t = &r["totals"];
            let total = t["input_total"].as_u64().unwrap_or(0);
            let turns = t["turns"].as_u64().unwrap_or(0);
            o.push_str(&format!(
                "baseline of {} ({})\nwindow: {} to {}\n",
                v["date"].as_str().unwrap_or_default(),
                v["file"].as_str().unwrap_or_default(),
                r["since"].as_str().unwrap_or_default(),
                r["now"].as_str().unwrap_or_default()
            ));
            o.push_str(&format!(
                "input tokens: {}; re-read from cache: {}; tokens per turn: {}\n\n",
                n(total),
                pct(t["input_cache_read"].as_u64().unwrap_or(0), total),
                total.checked_div(turns).map_or("-".to_string(), n)
            ));
            let bytes = t["tool_output_bytes"].as_u64().unwrap_or(0);
            table(
                &mut o,
                &["tool output", "calls", "bytes", "share"],
                arr(&r["categories"])
                    .iter()
                    .map(|c| {
                        vec![
                            c["name"].as_str().unwrap_or_default().to_string(),
                            num(&c["calls"]),
                            num(&c["bytes"]),
                            pct(c["bytes"].as_u64().unwrap_or(0), bytes),
                        ]
                    })
                    .collect(),
            );
            table(
                &mut o,
                &["agent type", "runs", "median turns", "median input tokens"],
                arr(&r["agent_types"])
                    .iter()
                    .map(|a| {
                        vec![
                            a["agent_type"].as_str().unwrap_or_default().to_string(),
                            num(&a["runs"]),
                            num(&a["median_turns"]),
                            num(&a["median_input_total"]),
                        ]
                    })
                    .collect(),
            );
        }
        "stats.misses" => {
            if let Some(e) = v["error"].as_str() {
                return format!(
                    "the newest misses report, {}, cannot be read: {e}; run `beacon misses` again",
                    v["file"].as_str().unwrap_or_default()
                );
            }
            let Some(r) = v["report"].as_object() else {
                return v["message"].as_str().unwrap_or_default().to_string();
            };
            o.push_str(&format!(
                "misses report of {} ({})

",
                v["date"].as_str().unwrap_or_default(),
                v["file"].as_str().unwrap_or_default()
            ));
            o.push_str(&crate::misses::render(&Value::Object(r.clone())));
        }
        "stats.bench" => {
            let suites = arr(&v["suites"]);
            if suites.is_empty() {
                return "no benchmark results yet".to_string();
            }
            for s in suites {
                o.push_str(&format!(
                    "suite {}, results {}\n\n",
                    s["suite"].as_str().unwrap_or_default(),
                    s["results"].as_str().unwrap_or_default()
                ));
                table(
                    &mut o,
                    &["task", "arm", "check", "turns", "input tokens", "cost"],
                    arr(&s["runs"])
                        .iter()
                        .map(|r| {
                            vec![
                                r["task"].as_str().unwrap_or_default().to_string(),
                                r["arm"].as_str().unwrap_or_default().to_string(),
                                if r["passed"] == json!(true) {
                                    "passed".into()
                                } else {
                                    "failed".into()
                                },
                                num(&r["turns"]),
                                num(&r["input_tokens"]),
                                r["cost_usd"]
                                    .as_f64()
                                    .map_or("-".into(), |c| format!("${c:.2}")),
                            ]
                        })
                        .collect(),
                );
                let both = arr(&s["both"]);
                if !both.is_empty() {
                    table(
                        &mut o,
                        &[
                            "task",
                            "turns off",
                            "turns on",
                            "input off",
                            "input on",
                            "passed off",
                            "passed on",
                        ],
                        both.iter()
                            .map(|b| {
                                let (off, on) = (&b["off"], &b["on"]);
                                vec![
                                    b["task"].as_str().unwrap_or_default().to_string(),
                                    num(&off["median_turns"]),
                                    num(&on["median_turns"]),
                                    num(&off["median_input_tokens"]),
                                    num(&on["median_input_tokens"]),
                                    format!("{} of {}", off["passed"], off["runs"]),
                                    format!("{} of {}", on["passed"], on["runs"]),
                                ]
                            })
                            .collect(),
                    );
                }
            }
        }
        _ => return v.to_string(),
    }
    o.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_only_keeps_the_ten_largest_extensions_and_counts_the_rest() {
        let mut by_lang: Vec<(String, u64)> = (0..12).map(|i| (format!("x{i:02}"), 1)).collect();
        by_lang.extend([
            ("rs".into(), 5),
            ("py".into(), 5),
            (String::new(), 9),
            ("typescript".into(), 4),
            ("mdx".into(), 2),
            ("md".into(), 1),
        ]);
        let (languages, text_only, more) = languages(by_lang);
        assert_eq!(languages[0]["contents"], json!(4));
        let markdown = languages.iter().find(|l| l["name"] == "Markdown").unwrap();
        assert_eq!(markdown["contents"], json!(3));
        assert_eq!(text_only.len(), 10);
        assert_eq!(text_only[0], json!({"ext": "py", "contents": 5}));
        assert_eq!(text_only[1], json!({"ext": "rs", "contents": 5}));
        assert_eq!(text_only[2], json!({"ext": "x00", "contents": 1}));
        assert_eq!(more, 4);
    }

    /// Audit L1: a shown argument means the same in bash and PowerShell.
    #[test]
    fn shown_arguments_are_quoted_for_both_shells() {
        assert_eq!(arg("C:/work/shop"), "C:/work/shop");
        assert_eq!(arg("big/**"), "'big/**'");
        assert_eq!(arg("$tmp/**"), "'$tmp/**'");
        assert_eq!(arg("my repo"), "'my repo'");
        assert_eq!(arg("it's"), "\"it's\"");
        assert_eq!(arg("it's $x"), r"'it'\''s $x'");
        assert_eq!(arg(""), "''");
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A repo `shop` with one committed file, indexed by a daemon whose home is in `dir` (removed
    /// when the test ends): the daemon, the file and the call's parameters.
    fn indexed_shop(dir: &Path) -> (Ops, PathBuf, Value) {
        crate::test_folder::fresh(dir.to_path_buf());
        let (home, shop) = (dir.join("home"), dir.join("shop"));
        std::fs::create_dir_all(shop.join("src")).unwrap();
        git(&shop, &["init", "-q"]);
        for (k, v) in [
            ("core.autocrlf", "false"),
            ("user.name", "t"),
            ("user.email", "t@example.com"),
        ] {
            git(&shop, &["config", k, v]);
        }
        let cart = shop.join("src/cart.ts");
        std::fs::write(&cart, "export function cartTotal() {}\n").unwrap();
        git(&shop, &["add", "."]);
        git(&shop, &["commit", "-q", "-m", "one"]);
        let ops = Ops::open(&home).unwrap();
        let cwd = json!({"cwd": shop.to_string_lossy()});
        ops.handle("index", cwd.clone()).unwrap();
        (ops, cart, cwd)
    }

    /// Decision 0065: the figures are kept while the index file's `data_version` holds, and a
    /// commit through the daemon's own writer moves it, so the next call reads them again.
    #[test]
    fn the_kept_figures_are_reused_until_the_daemon_writes() {
        let dir = std::env::temp_dir().join(format!("beacon-stats-kept-{}", std::process::id()));
        let (ops, cart, cwd) = indexed_shop(&dir);
        let path = dir.join("home/index.db");

        let first = index_figures(&ops, &path).unwrap();
        let again = index_figures(&ops, &path).unwrap();
        assert!(Arc::ptr_eq(&first, &again), "no write, yet read again");

        std::fs::write(
            &cart,
            "export function cartTotal() {}\nexport function cartCount() {}\n",
        )
        .unwrap();
        ops.handle("index", cwd).unwrap();
        let after = index_figures(&ops, &path).unwrap();
        assert!(
            !Arc::ptr_eq(&first, &after),
            "the daemon's write was not seen"
        );
        assert_ne!(after.totals["symbols"], first.totals["symbols"]);
        assert_ne!(after.totals["contents"], first.totals["contents"]);
    }

    /// Audit 27 P3: a kept connection left inside a read transaction (as a panic between `BEGIN`
    /// and `COMMIT` would leave it) is replaced, so the next call still reads the new figures.
    #[test]
    fn a_read_left_open_on_the_kept_connection_is_not_reused() {
        let dir = std::env::temp_dir().join(format!("beacon-stats-open-{}", std::process::id()));
        let (ops, cart, cwd) = indexed_shop(&dir);
        let path = dir.join("home/index.db");
        let first = index_figures(&ops, &path).unwrap();
        {
            let kept = ops.page.index.lock().unwrap();
            let conn = &kept.as_ref().unwrap().0;
            conn.execute_batch("BEGIN").unwrap();
            conn.query_row("SELECT COUNT(*) FROM blob", [], |r| r.get::<_, i64>(0))
                .unwrap();
        }
        std::fs::write(
            &cart,
            "export function cartTotal() {}\nexport function cartCount() {}\n",
        )
        .unwrap();
        ops.handle("index", cwd).unwrap();
        let after = index_figures(&ops, &path).unwrap();
        assert_ne!(after.totals["symbols"], first.totals["symbols"]);
        let kept = ops.page.index.lock().unwrap();
        assert!(kept.as_ref().unwrap().0.is_autocommit());
    }
}
