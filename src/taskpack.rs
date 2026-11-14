//! Task packs: named lists of paths and symbols for recurring work that crosses modules, kept in
//! `<home>/state.db` per repo and resolved in the caller's worktree each time one is served; and
//! the proposals for them worked out from the hook log. See docs/architecture.md, "Packs and
//! cards".

use crate::git::Checkout;
use crate::pointer;
use crate::profile::Repo;
use crate::state::State;
use crate::store::{File, Store};
use anyhow::{Result, bail};
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The budget of a task pack when the profile gives none.
pub const TASK_BUDGET: usize = 1000;
/// Hook rows older than this many days are not used for proposals.
const WINDOW_DAYS: i64 = 30;
/// Two files are linked when at least this many sessions touched both.
const LINK_SESSIONS: usize = 3;
/// A session counts when it touched at least `MIN` and at most `MAX` distinct files.
const SESSION_MIN: usize = 2;
const SESSION_MAX: usize = 40;
/// A proposal holds at least `MIN` and at most `MAX` files.
const GROUP_MIN: usize = 3;
const GROUP_MAX: usize = 25;
/// Proposals shown.
const PROPOSALS: usize = 10;

/// One item: a repo-relative path, or a path and a symbol name. Never line numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub symbol: Option<String>,
}

impl Item {
    /// `path` or `path#symbol`.
    pub fn parse(text: &str) -> Result<Item> {
        let (path, symbol) = match text.split_once('#') {
            Some((p, s)) => (p, Some(s.trim())),
            None => (text, None),
        };
        let path = pointer::normalize(path);
        if path.is_empty() || symbol.is_some_and(str::is_empty) {
            bail!("not an item: {text:?} (expected path or path#symbol)");
        }
        Ok(Item {
            path,
            symbol: symbol.map(str::to_string),
        })
    }

    /// `path` or `path#symbol`, as the item is typed.
    fn typed(&self) -> String {
        match &self.symbol {
            Some(s) => format!("{}#{s}", self.path),
            None => self.path.clone(),
        }
    }
}

pub struct TaskPack {
    pub name: String,
    pub note: Option<String>,
    pub items: Vec<Item>,
}

/// The repo's task pack names, sorted.
pub fn names(state: &State, c: &Checkout) -> Result<Vec<String>> {
    let mut stmt = state
        .conn()
        .prepare("SELECT name FROM task_pack WHERE repo = ?1 ORDER BY name")?;
    let rows = stmt.query_map([&c.common_dir], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The repo's task pack of that name, with its items in the stored order.
pub fn get(state: &State, c: &Checkout, name: &str) -> Result<Option<TaskPack>> {
    let conn = state.conn();
    let found = conn.query_row(
        "SELECT id, note FROM task_pack WHERE repo = ?1 AND name = ?2",
        params![c.common_dir, name],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
    );
    let (id, note) = match found {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut stmt = conn
        .prepare("SELECT path, symbol FROM task_pack_item WHERE pack_id = ?1 ORDER BY position")?;
    let items = stmt
        .query_map([id], |r| {
            Ok(Item {
                path: r.get(0)?,
                symbol: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(TaskPack {
        name: name.to_string(),
        note,
        items,
    }))
}

/// The files of every task pack of the repo, one set per pack.
fn saved_file_sets(state: &State, c: &Checkout) -> Result<Vec<BTreeSet<String>>> {
    let mut stmt = state.conn().prepare(
        "SELECT p.id, i.path FROM task_pack p JOIN task_pack_item i ON i.pack_id = p.id
         WHERE p.repo = ?1",
    )?;
    let rows = stmt.query_map([&c.common_dir], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut sets: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        let (id, path) = row?;
        sets.entry(id).or_default().insert(path);
    }
    Ok(sets.into_values().collect())
}

/// The caller's view, to resolve items in.
pub struct View<'a> {
    pub store: &'a Store,
    pub repo: &'a Repo,
    pub by_path: HashMap<&'a str, &'a File>,
}

impl<'a> View<'a> {
    pub fn new(store: &'a Store, repo: &'a Repo, files: &'a [File]) -> View<'a> {
        View {
            store,
            repo,
            by_path: files.iter().map(|f| (f.path.as_str(), f)).collect(),
        }
    }

    /// The item's pointer line as `locate` prints it, or why it does not resolve.
    fn line(&self, item: &Item) -> Result<std::result::Result<String, String>> {
        let path = &item.path;
        let Some(f) = self.by_path.get(path.as_str()) else {
            return Ok(Err(format!("{path} is not a file in this worktree")));
        };
        if self.repo.never_indexed(path) {
            return Ok(Err(format!("{path} is excluded by the profile")));
        }
        let Some(name) = &item.symbol else {
            return Ok(Ok(pointer::format(
                path,
                1,
                f.lines.max(1),
                "file",
                &f.hash,
            )));
        };
        Ok(
            match crate::read::named(self.store, f, name)?.into_iter().next() {
                Some(s) => Ok(pointer::format(path, s.start, s.end, &s.body, &f.hash)),
                None => Err(format!("no symbol named {name} in {path}")),
            },
        )
    }
}

/// `beacon pack <name>` for a task pack: a pointer line per item that resolves in the view, in
/// the stored order, then a `missing:` line per item that does not, cut to `budget`.
pub fn serve(view: &View, pack: &TaskPack, budget: usize) -> Result<String> {
    let mut head = format!("task pack {}", pack.name);
    if let Some(note) = &pack.note {
        head.push_str(&format!("  # {note}"));
    }
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    for item in &pack.items {
        match view.line(item)? {
            Ok(line) => lines.push(line),
            Err(_) => missing.push(match &item.symbol {
                Some(s) => format!("missing: {} {s}", item.path),
                None => format!("missing: {}", item.path),
            }),
        }
    }
    lines.extend(missing);
    let max = budget * 4;
    let mark = |left: usize| format!("… {left} more left out (budget {budget})");
    let total: usize = head.len() + lines.iter().map(|l| l.len() + 1).sum::<usize>();
    let mut out = head;
    if total <= max {
        for l in &lines {
            out.push('\n');
            out.push_str(l);
        }
        return Ok(out);
    }
    let room = max.saturating_sub(mark(lines.len()).len() + 1);
    let mut shown = 0;
    for l in &lines {
        if out.len() + 1 + l.len() > room {
            break;
        }
        out.push('\n');
        out.push_str(l);
        shown += 1;
    }
    out.push('\n');
    out.push_str(&mark(lines.len() - shown));
    Ok(out)
}

/// A task pack or contract card name is a plain word: letters, digits, `-`, `_`, `.` and `@`,
/// not starting with `.`.
pub fn plain(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.@".contains(c))
}

/// `beacon pack --save`: checks the name and every item against the view, then creates or
/// replaces the task pack. Nothing is saved when anything fails.
pub fn save(
    state: &State,
    c: &Checkout,
    view: &View,
    name: &str,
    note: Option<&str>,
    items: &[Item],
    now: i64,
) -> Result<String> {
    if !plain(name) {
        bail!(
            "{name:?} is not a task pack name: use letters, digits, -, _, . and @, not starting with ."
        );
    }
    if view.repo.modules.iter().any(|m| m.name == name) {
        bail!("{name} is a module; give the task pack another name");
    }
    if items.is_empty() {
        bail!("a task pack needs at least one item");
    }
    let mut bad = Vec::new();
    for item in items {
        if let Err(why) = view.line(item)? {
            bad.push(format!("{} ({why})", item.typed()));
        }
    }
    if !bad.is_empty() {
        bail!("not saved; these items do not resolve: {}", bad.join(", "));
    }
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    let tx = rusqlite::Transaction::new_unchecked(
        state.conn(),
        rusqlite::TransactionBehavior::Immediate,
    )?;
    delete(&tx, c, name)?;
    tx.execute(
        "INSERT INTO task_pack(repo, name, note, created) VALUES (?1, ?2, ?3, ?4)",
        params![c.common_dir, name, note, now],
    )?;
    let id = tx.last_insert_rowid();
    for (i, item) in items.iter().enumerate() {
        tx.execute(
            "INSERT INTO task_pack_item(pack_id, position, path, symbol) VALUES (?1, ?2, ?3, ?4)",
            params![id, i as i64, item.path, item.symbol],
        )?;
    }
    tx.commit()?;
    Ok(format!("saved task pack {name} ({} items)", items.len()))
}

/// Deletes the repo's task pack of that name; whether there was one.
fn delete(conn: &rusqlite::Connection, c: &Checkout, name: &str) -> Result<bool> {
    conn.execute(
        "DELETE FROM task_pack_item WHERE pack_id IN
           (SELECT id FROM task_pack WHERE repo = ?1 AND name = ?2)",
        params![c.common_dir, name],
    )?;
    Ok(conn.execute(
        "DELETE FROM task_pack WHERE repo = ?1 AND name = ?2",
        params![c.common_dir, name],
    )? > 0)
}

/// `beacon pack --remove`.
pub fn remove(state: &State, c: &Checkout, name: &str) -> Result<String> {
    let tx = rusqlite::Transaction::new_unchecked(
        state.conn(),
        rusqlite::TransactionBehavior::Immediate,
    )?;
    if !delete(&tx, c, name)? {
        bail!("no task pack named {name} in this repo");
    }
    tx.commit()?;
    Ok(format!("removed task pack {name}"))
}

/// A set of files that several sessions touched together.
pub struct Proposal {
    /// Sorted.
    pub files: Vec<String>,
    /// Sessions that touched at least half of the files.
    pub sessions: usize,
}

/// What a file is counted in when checking that a proposal spans the repo: its module, or when
/// the repo has no modules its top-level folder.
fn area(repo: &Repo, path: &str) -> Option<String> {
    if repo.modules.is_empty() {
        path.split_once('/').map(|(top, _)| top.to_string())
    } else {
        repo.module_of(path).map(|m| m.name.clone())
    }
}

/// The proposals from the hook log at unix time `now`, best first, at most 10; `None` when the
/// hooks never recorded anything for the repo.
pub fn proposals(
    state: &State,
    c: &Checkout,
    view: &View,
    now: i64,
) -> Result<Option<Vec<Proposal>>> {
    let conn = state.conn();
    let any: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM touch WHERE repo = ?1)",
        [&c.common_dir],
        |r| r.get(0),
    )?;
    if any == 0 {
        return Ok(None);
    }
    // Per session, the distinct files of the view it read or edited.
    let mut stmt = conn.prepare(
        "SELECT DISTINCT session, path FROM touch
         WHERE repo = ?1 AND time >= ?2 AND action IN ('read', 'edit') AND path IS NOT NULL",
    )?;
    let rows = stmt.query_map(params![c.common_dir, now - WINDOW_DAYS * 86_400], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut sessions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        let (session, path) = row?;
        if view.by_path.contains_key(path.as_str()) {
            sessions.entry(session).or_default().insert(path);
        }
    }
    let sessions: Vec<BTreeSet<String>> = sessions
        .into_values()
        .filter(|s| (SESSION_MIN..=SESSION_MAX).contains(&s.len()))
        .collect();

    // A file touched by more than half of the sessions (a handoff every session reads) links
    // only to files as frequent, so it cannot join groups that have nothing else in common.
    let mut touched: BTreeMap<&str, usize> = BTreeMap::new();
    for p in sessions.iter().flatten() {
        *touched.entry(p).or_default() += 1;
    }
    let frequent = |p: &str| 2 * touched[p] > sessions.len();

    // Links: pairs of files at least three sessions touched.
    let mut pairs: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for s in &sessions {
        let files: Vec<&str> = s.iter().map(String::as_str).collect();
        for (k, a) in files.iter().enumerate() {
            for b in files[k + 1..].iter().filter(|b| frequent(b) == frequent(a)) {
                *pairs.entry((a, b)).or_default() += 1;
            }
        }
    }
    let mut links: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for ((a, b), n) in pairs {
        if n >= LINK_SESSIONS {
            links.entry(a).or_default().push(b);
            links.entry(b).or_default().push(a);
        }
    }

    // Connected groups of linked files, each sorted.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut groups: Vec<Vec<String>> = Vec::new();
    for &start in links.keys() {
        if !seen.insert(start) {
            continue;
        }
        let mut group = vec![start];
        let mut todo = vec![start];
        while let Some(f) = todo.pop() {
            for &next in &links[f] {
                if seen.insert(next) {
                    group.push(next);
                    todo.push(next);
                }
            }
        }
        group.sort_unstable();
        groups.push(group.into_iter().map(str::to_string).collect());
    }

    let saved = saved_file_sets(state, c)?;
    let mut out: Vec<Proposal> = groups
        .into_iter()
        .filter(|g| (GROUP_MIN..=GROUP_MAX).contains(&g.len()))
        .filter(|g| {
            let areas: BTreeSet<String> = g.iter().filter_map(|p| area(view.repo, p)).collect();
            areas.len() >= 2
        })
        .filter(|g| !saved.iter().any(|s| g.iter().all(|p| s.contains(p))))
        .map(|files| {
            let sessions = sessions
                .iter()
                .filter(|s| 2 * files.iter().filter(|p| s.contains(*p)).count() >= files.len())
                .count();
            Proposal { files, sessions }
        })
        .collect();
    out.sort_by(|a, b| {
        (b.sessions, b.files.len())
            .cmp(&(a.sessions, a.files.len()))
            .then_with(|| a.files.cmp(&b.files))
    });
    out.truncate(PROPOSALS);
    Ok(Some(out))
}

/// What `beacon pack --proposals` prints.
pub fn render_proposals(view: &View, proposals: Option<&[Proposal]>) -> String {
    let Some(proposals) = proposals else {
        return "no proposals: the hooks have not recorded any sessions for this repo".into();
    };
    if proposals.is_empty() {
        return "no proposals yet".into();
    }
    let mut blocks = Vec::new();
    for (i, p) in proposals.iter().enumerate() {
        let areas: BTreeSet<String> = p.files.iter().filter_map(|f| area(view.repo, f)).collect();
        let what = if view.repo.modules.is_empty() {
            "folders"
        } else {
            "modules"
        };
        let mut block = format!(
            "{}. {} files in {what} {}, touched together by {} sessions",
            i + 1,
            p.files.len(),
            areas.into_iter().collect::<Vec<_>>().join(", "),
            p.sessions
        );
        for f in &p.files {
            match area(view.repo, f) {
                Some(a) => block.push_str(&format!("\n   {f}  ({a})")),
                None => block.push_str(&format!("\n   {f}")),
            }
        }
        block.push_str(&format!(
            "\n   approve: beacon pack --approve {} --name <name>",
            i + 1
        ));
        blocks.push(block);
    }
    blocks.join("\n\n")
}

/// `beacon pack --approve <n> --name <name>`: saves proposal `n`, worked out again, as a task
/// pack of file items.
pub fn approve(
    state: &State,
    c: &Checkout,
    view: &View,
    n: usize,
    name: &str,
    note: Option<&str>,
    now: i64,
) -> Result<String> {
    let proposals = proposals(state, c, view, now)?.unwrap_or_default();
    let Some(p) = n.checked_sub(1).and_then(|i| proposals.get(i)) else {
        bail!(
            "no proposal {n}; there are {}: run beacon pack --proposals",
            proposals.len()
        );
    };
    let items: Vec<Item> = p
        .files
        .iter()
        .map(|f| Item {
            path: f.clone(),
            symbol: None,
        })
        .collect();
    save(state, c, view, name, note, &items, now)
}
