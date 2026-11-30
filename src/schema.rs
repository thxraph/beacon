//! `schema`: a table's shape from the one SQL file the profile's `[schema] source` names, or
//! without one from a dump or the SQL migrations found in the view (decision 0045). The files
//! are cut into statements by a small scanner and only `CREATE TABLE`, `ALTER TABLE`,
//! `CREATE INDEX` and `DROP TABLE` are read; anything else, or anything not understood, is
//! skipped. The parsed schema is kept in the daemon's memory per worktree and parsed again
//! when a file's blob or the set of files changes.

use crate::budget::cut;
use crate::git::{Checkout, Hash, SharedReader};
use crate::locate::{file_text_in, worktree};
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// A `schema` request: a table or column name, and an optional budget.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    pub name: String,
    #[serde(default)]
    pub budget: Option<usize>,
    /// The largest budget, after the default is worked out (MCP calls; decision 0045).
    #[serde(default)]
    pub cap: Option<usize>,
}

/// Per worktree root: the parsed schema, which knows the files (paths and blobs) it was parsed
/// from and whether they were read as migrations; and the dump discovery picked among the
/// dump-named files (their paths and blobs, and the index of the one picked).
/// Shared by the answers running at once (decision 0062): each lock is held only to look up or
/// keep an entry, never while files are read or parsed. An entry is keyed by its files' paths
/// and blobs, so what any answer keeps is right for every answer whose view holds those files.
#[derive(Default)]
pub struct Cache {
    parsed: Mutex<HashMap<String, (bool, Arc<Schema>)>>,
    dumps: Mutex<HashMap<String, (Files, Option<usize>)>>,
}

/// Files by path and blob, in order.
type Files = Vec<(String, Hash)>;

impl Cache {
    /// Drops the worktree's parsed schema.
    pub fn forget(&self, root: &str) {
        lock(&self.parsed).remove(root);
        lock(&self.dumps).remove(root);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Answers a `schema` request for the caller's worktree, from the profile's `[schema] source`
/// or, without one, the files [`discover`] finds.
pub fn schema(
    store: &Store,
    cache: &Cache,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
) -> Result<String> {
    let files = store::files(store, worktree(store, checkout)?)?;
    let found = found(&files, repo, checkout, cache)?;
    let parsed = cache.get(checkout, &found.files, found.migrations)?;
    let budget = crate::budget::capped(q.budget.unwrap_or(repo.budget()), q.cap);
    let answer = if parsed.tables.is_empty() {
        // Not "no table matches", which reads as "the table does not exist" (seventh audit L4).
        match found.files.as_slice() {
            [one] => format!("no CREATE TABLE statement was understood in {}", one.path),
            many => format!(
                "no CREATE TABLE statement was understood in the {} files read",
                many.len()
            ),
        }
    } else {
        parsed.answer(&q.name, budget)
    };
    Ok(crate::locate::noted(&found.head, answer))
}

/// Whether `schema` has a source in the worktree: the profile's `[schema] source` is a file of
/// the view, or without one [`discover`] finds a dump or migrations (`found`, as `schema`
/// itself reads it). The MCP process leaves the tool out when it has none (decision 0010).
pub fn offered(store: &Store, cache: &Cache, checkout: &Checkout, repo: &Repo) -> Result<bool> {
    let files = store::files(store, worktree(store, checkout)?)?;
    Ok(found(&files, repo, checkout, cache).is_ok())
}

/// The files of the view `files` a schema is read from: the profile's `[schema] source`, or
/// without one the files [`discover`] finds; an error when there are none.
fn found<'a>(
    files: &'a [File],
    repo: &Repo,
    checkout: &Checkout,
    cache: &Cache,
) -> Result<Found<'a>> {
    let source = repo
        .profile
        .as_ref()
        .and_then(|l| l.profile.schema.source.as_deref());
    let Some(source) = source else {
        return discover(files, repo, checkout, cache);
    };
    let path = pointer::normalize(source);
    let f = files
        .iter()
        .find(|f| f.path == path)
        .ok_or_else(|| anyhow!("schema source {path} is not a file in this worktree"))?;
    Ok(Found {
        files: vec![f],
        head: String::new(),
        migrations: false,
    })
}

/// The files a schema is read from, the line saying what they are, and whether they are
/// migrations (each read up to its down section).
struct Found<'a> {
    files: Vec<&'a File>,
    head: String,
    migrations: bool,
}

/// Folders whose `.sql` files are migrations for `schema` only, besides
/// [`crate::filekind::MIGRATION_DIRS`]: Drizzle's output folder. Not a migration folder for
/// the index, whose file kinds it would change.
const SCHEMA_MIGRATION_DIRS: &[&str] = &["drizzle"];
/// Folders inside a migration folder that hold down migrations.
const DOWN_DIRS: &[&str] = &["down", "undo", "rollback", "revert"];
/// Most migration folders the first line names.
const HEAD_ROOTS: usize = 3;
/// Folders of test data, besides [`crate::filekind::TEST_DIRS`]: their SQL is not the repo's
/// schema (second look LL3).
const FIXTURE_DIRS: &[&str] = &[
    "fixtures",
    "fixture",
    "__fixtures__",
    "testdata",
    "spec",
    "specs",
];

/// Where discovery puts a path.
enum Place {
    /// Not a `.sql` file, or one under a vendored, generated, test or fixture folder.
    Skip,
    /// Under a migration folder: the index of that folder among the path's folders.
    Migration(usize),
    /// A dump-named file ([`dump_named`]) outside migration folders.
    Dump,
    Other,
}

/// Where discovery puts `path` (repo-relative, with `/`), by its path alone.
fn place(path: &str) -> Place {
    let is_sql = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("sql"));
    if !is_sql {
        return Place::Skip;
    }
    let dirs: Vec<String> = path.split('/').map(str::to_lowercase).collect();
    let dirs = &dirs[..dirs.len() - 1];
    let skipped = |d: &str| {
        d == "vendor"
            || crate::filekind::GENERATED_DIRS.contains(&d)
            || crate::filekind::TEST_DIRS.contains(&d)
            || FIXTURE_DIRS.contains(&d)
    };
    if dirs.iter().any(|d| skipped(d)) {
        return Place::Skip;
    }
    let root = dirs.iter().position(|d| {
        crate::filekind::MIGRATION_DIRS.contains(&d.as_str())
            || SCHEMA_MIGRATION_DIRS.contains(&d.as_str())
    });
    match root {
        Some(at) => Place::Migration(at),
        None if dump_named(path) => Place::Dump,
        None => Place::Other,
    }
}

/// Whether discovery would read `path` as a dump candidate, by its path alone: `beacon init`
/// proposes `[schema] source` only among these (second look LL5).
pub fn dump_candidate(path: &str) -> bool {
    matches!(place(path), Place::Dump)
}

/// Whether `path` names a schema dump: a `.sql` file (any case) whose name, split into words
/// at non-letters and at a lower-case letter followed by a capital, has the word `structure`,
/// or a word ending in `schema` or `dump`: `db/schema.sql`, `structure_dump.sql`,
/// `DatabaseSchema.sql`, `dbschema.sql`, `pgdump.sql`, not `seed_infrastructure.sql`.
/// Discovery and `beacon init` share it (decision 0045).
pub fn dump_named(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if !ext.eq_ignore_ascii_case("sql") {
        return false;
    }
    let mut words: Vec<String> = Vec::new();
    let mut prev_lower = false;
    for c in stem.chars() {
        if !c.is_ascii_alphabetic() {
            prev_lower = false;
            words.push(String::new());
            continue;
        }
        if words.is_empty() || (prev_lower && c.is_ascii_uppercase()) {
            words.push(String::new());
        }
        prev_lower = c.is_ascii_lowercase();
        words
            .last_mut()
            .expect("pushed")
            .push(c.to_ascii_lowercase());
    }
    words
        .iter()
        .any(|w| w == "structure" || w.ends_with("schema") || w.ends_with("dump"))
}

/// Of the texts, the index of the one with the most `CREATE TABLE` statements understood, if
/// it has at least `least`; the first of those with most on a tie. Discovery and `beacon init`
/// share it.
pub fn most_tables<'t>(texts: impl IntoIterator<Item = &'t str>, least: usize) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (i, text) in texts.into_iter().enumerate() {
        let n = parse(text).table_count();
        if n >= least.max(1) && best.is_none_or(|(_, b)| n > b) {
            best = Some((i, n));
        }
    }
    best.map(|(i, _)| i)
}

/// The schema's files when the profile names none (decision 0045). Only files `locate` could
/// return are looked at: not excluded by the profile (`never_index`, `exclude.search`), and
/// not under a `vendor` folder or a folder the index treats as generated (`node_modules`,
/// `dist`, `build`, `target`).
///
/// 1. Of the dump-named files ([`dump_named`]) outside migration folders, the one with the
///    most `CREATE TABLE` statements, at least one ([`most_tables`]).
/// 2. Else every `.sql` file under a migration folder, in version order ([`natural`]), each
///    read up to its down section; down migrations are left out and counted: files under a
///    `down`, `undo`, `rollback` or `revert` folder inside it, Flyway's undo files `U<n>__…`,
///    and `down.sql`, `*.down.sql` or `*_down.sql` beside their up twin (`up.sql`,
///    `*.up.sql`, `*_up.sql` or the same name without the suffix).
/// 3. Else an error saying where it looked and which key to set.
fn discover<'a>(
    files: &'a [File],
    repo: &Repo,
    checkout: &Checkout,
    cache: &Cache,
) -> Result<Found<'a>> {
    let mut dumps = Vec::new();
    // (file, its migration folder, its folder, its stem lower case)
    let mut migrations: Vec<(&File, String, &str, String)> = Vec::new();
    for f in files {
        let at = match place(&f.path) {
            Place::Skip | Place::Other => continue,
            _ if repo.never_indexed(&f.path) || repo.hidden(&f.path) => continue,
            Place::Dump => {
                dumps.push(f);
                continue;
            }
            Place::Migration(at) => at,
        };
        let dirs: Vec<&str> = f.path.split('/').collect();
        let (dirs, name) = dirs.split_at(dirs.len() - 1);
        let folder = &f.path[..f.path.len() - name[0].len()];
        let stem = name[0][..name[0].len() - 4].to_lowercase();
        let down_dir = dirs[at + 1..]
            .iter()
            .any(|d| DOWN_DIRS.iter().any(|w| d.eq_ignore_ascii_case(w)));
        let stem = if down_dir { String::new() } else { stem };
        migrations.push((f, dirs[..=at].join("/"), folder, stem));
    }
    let unset = "the profile names no [schema] source";
    if let Some(i) = cache.dump(checkout, &dumps)? {
        return Ok(Found {
            files: vec![dumps[i]],
            head: format!("{unset}; read {}", dumps[i].path),
            migrations: false,
        });
    }
    // Down migrations: an empty stem marks one under a down folder.
    let ups: std::collections::HashSet<(&str, &str)> = migrations
        .iter()
        .map(|(_, _, folder, stem)| (*folder, stem.as_str()))
        .collect();
    let twin = |folder: &str, stem: &str| {
        let has = |s: &str| ups.contains(&(folder, s));
        if stem == "down" {
            return has("up");
        }
        [".down", "_down"].iter().any(|suffix| {
            stem.strip_suffix(suffix).is_some_and(|base| {
                has(base) || has(&format!("{base}{}", suffix.replace("down", "up")))
            })
        })
    };
    let flyway_undo = |stem: &str| {
        stem.strip_prefix('u').is_some_and(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            digits > 0 && rest[digits..].starts_with("__")
        })
    };
    let total = migrations.len();
    let mut ups: Vec<(&File, String)> = migrations
        .iter()
        .filter(|(_, _, folder, stem)| {
            !(stem.is_empty() || flyway_undo(stem) || twin(folder, stem))
        })
        .map(|(f, root, _, _)| (*f, root.clone()))
        .collect();
    if !ups.is_empty() {
        ups.sort_by(|a, b| natural(&a.0.path, &b.0.path));
        let mut roots: Vec<&str> = ups.iter().map(|(_, r)| r.as_str()).collect();
        roots.sort_unstable();
        roots.dedup();
        let mut named = roots[..roots.len().min(HEAD_ROOTS)].join(", ");
        if roots.len() > HEAD_ROOTS {
            named.push_str(&format!(" and {} more folders", roots.len() - HEAD_ROOTS));
        }
        let n = ups.len();
        let mut head = format!(
            "{unset}; read {n} migration {} under {named} in version order",
            if n == 1 { "file" } else { "files" }
        );
        let down = total - n;
        if down > 0 {
            head.push_str(&format!(
                ", {down} down {} left out",
                if down == 1 { "migration" } else { "migrations" }
            ));
        }
        return Ok(Found {
            files: ups.into_iter().map(|(f, _)| f).collect(),
            head,
            migrations: true,
        });
    }
    bail!(
        "{unset}, and none was found: no .sql file named with the word schema, structure or dump holding a CREATE TABLE, and no .sql file under a migrations, migration or drizzle folder (vendored, generated and excluded files left out); set [schema] source in the profile (docs/profile.md)"
    )
}

/// `a` and `b` compared byte by byte, but with runs of digits compared as numbers, so that
/// `V2__x.sql` comes before `V10__x.sql`; timestamps of one length order as before.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    loop {
        match (x.first(), y.first()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let n = x.iter().take_while(|c| c.is_ascii_digit()).count();
                let m = y.iter().take_while(|c| c.is_ascii_digit()).count();
                let (p, q) = (unpadded(&x[..n]), unpadded(&y[..m]));
                let o = p.len().cmp(&q.len()).then(p.cmp(q)).then(n.cmp(&m));
                if o != Ordering::Equal {
                    return o;
                }
                (x, y) = (&x[n..], &y[m..]);
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(d);
                }
                (x, y) = (&x[1..], &y[1..]);
            }
        }
    }
}

/// Digits without their leading zeros.
fn unpadded(digits: &[u8]) -> &[u8] {
    let zeros = digits.iter().take_while(|&&c| c == b'0').count();
    &digits[zeros..]
}

/// The comment lines that start a migration file's down section: goose, sql-migrate, dbmate
/// and tern, lower case without whitespace, so `--+goose Down` counts as `-- +goose Down`.
const DOWN_MARKERS: &[&str] = &[
    "--+goosedown",
    "--+migratedown",
    "--migrate:down",
    "----createabove/dropbelow----",
];

/// `text` up to the line that starts its down section, if one does.
fn up_part(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with("--") {
            let t: String = t
                .chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect();
            if DOWN_MARKERS.contains(&t.as_str()) {
                return &text[..at];
            }
        }
        at += line.len();
    }
    text
}

impl Cache {
    /// The index in `dumps` of the dump to read ([`most_tables`]), worked out again only when
    /// the dump-named files change.
    fn dump(&self, checkout: &Checkout, dumps: &[&File]) -> Result<Option<usize>> {
        let key: Files = dumps.iter().map(|f| (f.path.clone(), f.hash)).collect();
        if let Some((k, picked)) = lock(&self.dumps).get(&checkout.root)
            && *k == key
        {
            return Ok(*picked);
        }
        let texts = texts(checkout, dumps, false)?;
        let picked = most_tables(texts.iter().map(String::as_str), 1);
        lock(&self.dumps).insert(checkout.root.clone(), (key, picked));
        Ok(picked)
    }

    fn get(&self, checkout: &Checkout, sources: &[&File], migrations: bool) -> Result<Arc<Schema>> {
        if let Some((m, s)) = lock(&self.parsed).get(&checkout.root)
            && *m == migrations
            && s.files.len() == sources.len()
            && s.files
                .iter()
                .zip(sources)
                .all(|((p, h), f)| *p == f.path && *h == f.hash)
        {
            return Ok(s.clone());
        }
        let texts = texts(checkout, sources, migrations)?;
        let named: Vec<(&str, Hash, &str)> = sources
            .iter()
            .zip(&texts)
            .map(|(f, t)| (f.path.as_str(), f.hash, t.as_str()))
            .collect();
        let parsed = Arc::new(parse_files(&named));
        lock(&self.parsed).insert(checkout.root.clone(), (migrations, parsed.clone()));
        Ok(parsed)
    }
}

/// The files' texts, through one reader and one view of the working tree; with `migrations`,
/// each up to its down section.
fn texts(checkout: &Checkout, files: &[&File], migrations: bool) -> Result<Vec<String>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let reader = SharedReader::open(checkout)?.reader();
    let mut worktree = None;
    files
        .iter()
        .map(|f| {
            let text = file_text_in(&reader, &mut worktree, f)?
                .ok_or_else(|| anyhow!("{} changed since the last refresh; try again", f.path))?;
            Ok(if migrations {
                up_part(&text).to_string()
            } else {
                text
            })
        })
        .collect()
}

/// The tables of one or more schema files, in file order.
#[derive(Debug, Default)]
pub struct Schema {
    /// The files read, in order: path and blob.
    files: Files,
    tables: Vec<Table>,
}

impl Schema {
    /// How many `CREATE TABLE` statements were understood.
    pub fn table_count(&self) -> usize {
        self.tables.len()
    }
}

#[derive(Debug)]
struct Table {
    schema: Option<String>,
    name: String,
    /// The file of the `CREATE TABLE` statement, in `Schema::files`, and its lines.
    file: usize,
    start: usize,
    end: usize,
    columns: Vec<Column>,
    cons: Vec<Cons>,
    indexes: Vec<String>,
}

#[derive(Debug, Default)]
struct Column {
    name: String,
    ty: String,
    not_null: bool,
    default: Option<String>,
    identity: bool,
    fk: Option<Ref>,
}

/// The target of a foreign key, as written.
#[derive(Debug)]
struct Ref {
    schema: Option<String>,
    name: String,
    cols: Vec<String>,
}

#[derive(Debug)]
enum Cons {
    Pk(Vec<String>),
    Unique(Vec<String>),
    /// The parenthesised expression as written.
    Check(String),
    Fk(Vec<String>, Ref),
}

/// Parses one schema file with no path. Never fails: a statement that is not understood is
/// skipped.
pub fn parse(src: &str) -> Schema {
    parse_files(&[("", [0; 20], src)])
}

/// Parses schema files (path, blob, text) as one script, in order: a dump, or migrations
/// (decision 0045). Never fails: a statement that is not understood is skipped.
pub fn parse_files(files: &[(&str, Hash, &str)]) -> Schema {
    let mut s = Schema::default();
    for (file, (path, hash, src)) in files.iter().enumerate() {
        s.files.push((path.to_string(), *hash));
        for st in statements(src) {
            s.statement(&st, file);
        }
    }
    s
}

/// The body of the first dollar-quoted string in `text` (`$$ … $$`, `$tag$ … $tag$`); `None`
/// when it is not closed, as in a half-written migration (second look LL1). A tag starts and
/// ends with `$`, so every slice here falls on a character boundary.
fn dollar_body(text: &str) -> Option<&str> {
    let b = text.as_bytes();
    let i = (0..b.len()).find(|&i| b[i] == b'$' && dollar_tag(b, i).is_some())?;
    let n = dollar_tag(b, i)?;
    let tag = &text[i..i + n];
    let body = &text[i + n..];
    body.find(tag).map(|at| &body[..at])
}

impl Table {
    fn display(&self) -> String {
        match &self.schema {
            Some(s) => format!("{s}.{}", self.name),
            None => self.name.clone(),
        }
    }

    fn column(&mut self, name: &str) -> Option<&mut Column> {
        self.columns
            .iter_mut()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Adds a constraint; a single-column foreign key goes on its column when it has none.
    fn add(&mut self, c: Cons) {
        if let Cons::Fk(cols, r) = c {
            match cols.as_slice() {
                [one] if self.column(one).is_some_and(|c| c.fk.is_none()) => {
                    self.column(one).expect("checked").fk = Some(r);
                }
                _ => self.cons.push(Cons::Fk(cols, r)),
            }
        } else {
            self.cons.push(c);
        }
    }
}

fn same(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => true,
        _ => false,
    }
}

impl Cons {
    /// The columns the constraint names, but for a check, whose expression is kept as text.
    fn cols_mut(&mut self) -> Option<&mut Vec<String>> {
        match self {
            Cons::Pk(cols) | Cons::Unique(cols) | Cons::Fk(cols, _) => Some(cols),
            Cons::Check(_) => None,
        }
    }

    fn names(&mut self, col: &str) -> bool {
        self.cols_mut()
            .is_some_and(|cols| cols.iter().any(|c| c.eq_ignore_ascii_case(col)))
    }
}

/// `cols` with `old` renamed to `new`.
fn rename_in(cols: &mut [String], old: &str, new: &str) {
    for c in cols.iter_mut().filter(|c| c.eq_ignore_ascii_case(old)) {
        *c = new.to_string();
    }
}

impl Schema {
    /// Reads one statement: the four kinds, and the statements inside a `DO` block's body,
    /// which Drizzle uses to guard foreign keys (seventh audit L13).
    fn statement(&mut self, st: &Stmt, file: usize) {
        let p = P::new(&st.text);
        if p.is(0, "create") {
            self.create(&p, st, file);
        } else if p.is(0, "alter") && p.is(1, "table") {
            self.alter(&p);
        } else if p.is(0, "drop") && p.is(1, "table") {
            self.drop(&p);
        } else if p.is(0, "do")
            && let Some(body) = dollar_body(&st.text)
        {
            for inner in statements(body) {
                let text = inner.text.trim_start();
                let text = match text.split_once(char::is_whitespace) {
                    Some((first, rest)) if first.eq_ignore_ascii_case("begin") => rest,
                    _ => text,
                };
                let inner = Stmt {
                    text: text.to_string(),
                    start: st.start,
                    end: st.end,
                };
                self.statement(&inner, file);
            }
        }
    }

    /// Removes every foreign key, inline or a constraint, that resolves to table `ti` and names
    /// its column `col`: the column was dropped (second look LL7).
    fn drop_refs_to(&mut self, ti: usize, col: &str) {
        let names = |r: &Ref| r.cols.iter().any(|c| c.eq_ignore_ascii_case(col));
        let mut gone = Vec::new();
        for (u, t) in self.tables.iter().enumerate() {
            let from = t.schema.as_deref();
            let hit =
                |r: &Ref| names(r) && self.resolve(r.schema.as_deref(), &r.name, from) == Some(ti);
            let columns: Vec<usize> = (0..t.columns.len())
                .filter(|&i| t.columns[i].fk.as_ref().is_some_and(hit))
                .collect();
            let cons: Vec<usize> = (0..t.cons.len())
                .filter(|&k| matches!(&t.cons[k], Cons::Fk(_, r) if hit(r)))
                .collect();
            gone.push((u, columns, cons));
        }
        for (u, columns, cons) in gone {
            let t = &mut self.tables[u];
            for i in columns {
                t.columns[i].fk = None;
            }
            for k in cons.into_iter().rev() {
                t.cons.remove(k);
            }
        }
    }

    /// Applies `f` to every foreign key, inline or a constraint, that resolves to table `ti`.
    fn refs_to(&mut self, ti: usize, f: impl Fn(&mut Ref)) {
        let mut hits = Vec::new();
        for (u, t) in self.tables.iter().enumerate() {
            let from = t.schema.as_deref();
            let to_ti = |r: &Ref| self.resolve(r.schema.as_deref(), &r.name, from) == Some(ti);
            for (i, c) in t.columns.iter().enumerate() {
                if c.fk.as_ref().is_some_and(to_ti) {
                    hits.push((u, Some(i), 0));
                }
            }
            for (k, c) in t.cons.iter().enumerate() {
                if matches!(c, Cons::Fk(_, r) if to_ti(r)) {
                    hits.push((u, None, k));
                }
            }
        }
        for (u, col, k) in hits {
            let t = &mut self.tables[u];
            let r = match col {
                Some(i) => t.columns[i].fk.as_mut(),
                None => match &mut t.cons[k] {
                    Cons::Fk(_, r) => Some(r),
                    _ => None,
                },
            };
            if let Some(r) = r {
                f(r);
            }
        }
    }

    /// The table a reference names. With a schema: that schema's table, else an unqualified
    /// one. Without: the one in `from`'s schema, else the first of that name.
    fn resolve(&self, schema: Option<&str>, name: &str, from: Option<&str>) -> Option<usize> {
        let pos = |f: &dyn Fn(&Table) -> bool| {
            self.tables
                .iter()
                .position(|t| t.name.eq_ignore_ascii_case(name) && f(t))
        };
        match schema {
            Some(_) => {
                pos(&|t| same(t.schema.as_deref(), schema)).or_else(|| pos(&|t| t.schema.is_none()))
            }
            None => pos(&|t| same(t.schema.as_deref(), from)).or_else(|| pos(&|_| true)),
        }
    }

    fn create(&mut self, p: &P, st: &Stmt, file: usize) -> Option<()> {
        let mut i = 1;
        let unique = p.is(i, "unique");
        if unique {
            i += 1;
        }
        if p.is(i, "index") {
            return self.index(p, i + 1, unique);
        }
        while ["global", "local", "temp", "temporary", "unlogged"].contains(&p.word(i)) {
            i += 1;
        }
        if !p.is(i, "table") {
            return None;
        }
        i += 1;
        let if_not_exists = p.is(i, "if");
        if if_not_exists {
            i += 3;
        }
        let (schema, name) = p.name(&mut i)?;
        if p.kind(i) != Some(K::Open) {
            return None;
        }
        let close = p.close(i);
        let mut t = Table {
            schema,
            name,
            file,
            start: st.start,
            end: st.end,
            columns: Vec::new(),
            cons: Vec::new(),
            indexes: Vec::new(),
        };
        for (a, b) in p.items(i + 1, close) {
            if p.starts_cons(a) {
                if let Some(c) = p.cons(a, b) {
                    t.add(c);
                }
            } else if let Some((col, cons)) = p.column(a, b) {
                t.columns.push(col);
                for c in cons {
                    t.add(c);
                }
            }
        }
        match self.tables.iter().position(|o| {
            o.name.eq_ignore_ascii_case(&t.name) && same(o.schema.as_deref(), t.schema.as_deref())
        }) {
            // A replayed `CREATE TABLE IF NOT EXISTS` keeps the table (seventh audit L8).
            Some(_) if if_not_exists => {}
            Some(o) => self.tables[o] = t,
            None => self.tables.push(t),
        }
        Some(())
    }

    fn alter(&mut self, p: &P) -> Option<()> {
        let mut i = 2;
        if p.is(i, "if") {
            i += 2;
        }
        if p.is(i, "only") {
            i += 1;
        }
        let (schema, name) = p.name(&mut i)?;
        let ti = self.resolve(schema.as_deref(), &name, None)?;
        for (a, b) in p.items(i, p.k.len()) {
            let t = &mut self.tables[ti];
            if p.is(a, "add") {
                let mut j = a + 1;
                if p.starts_cons(j) {
                    if let Some(c) = p.cons(j, b) {
                        t.add(c);
                    }
                    continue;
                }
                if p.is(j, "column") {
                    j += 1;
                }
                if p.is(j, "if") {
                    j += 3;
                }
                // A column the table has is not added twice (`ADD COLUMN IF NOT EXISTS`).
                if let Some((col, cons)) = p.column(j, b)
                    && t.column(&col.name).is_none()
                {
                    t.columns.push(col);
                    for c in cons {
                        t.add(c);
                    }
                }
            } else if p.is(a, "alter") {
                let mut j = a + 1;
                if p.is(j, "column") {
                    j += 1;
                }
                let Some(col) = p.ident(j).and_then(|n| t.column(&n)) else {
                    continue;
                };
                match (p.word(j + 1), p.word(j + 2)) {
                    ("add", "generated") => col.identity = true,
                    ("set", "default") => col.default = Some(p.render(j + 3, b)),
                    ("drop", "default") => col.default = None,
                    ("set", "not") => col.not_null = true,
                    ("drop", "not") => col.not_null = false,
                    _ => {}
                }
            } else if p.is(a, "drop") && !p.is(a + 1, "constraint") {
                // `drop [column] [if exists] c`, as migrations write it.
                let mut j = a + 1;
                if p.is(j, "column") {
                    j += 1;
                }
                if p.is(j, "if") {
                    j += 2;
                }
                // The column, the constraints that name it and the foreign keys to it go
                // (seventh audit L7, second look LL7).
                if let Some(name) = p.ident(j) {
                    t.columns.retain(|c| !c.name.eq_ignore_ascii_case(&name));
                    t.cons.retain_mut(|c| !c.names(&name));
                    self.drop_refs_to(ti, &name);
                }
            } else if p.is(a, "rename") {
                // Foreign keys to the table or column follow the new name (seventh audit L7).
                if p.is(a + 1, "to") {
                    if let Some(new) = p.ident(a + 2) {
                        self.refs_to(ti, |r| r.name = new.clone());
                        self.tables[ti].name = new;
                    }
                    continue;
                }
                let j = if p.is(a + 1, "column") { a + 2 } else { a + 1 };
                if let (Some(old), true, Some(new)) =
                    (p.ident(j), p.is(j + 1, "to"), p.ident(j + 2))
                    && let Some(col) = t.column(&old)
                {
                    col.name = new.clone();
                    for c in &mut t.cons {
                        if let Some(cols) = c.cols_mut() {
                            rename_in(cols, &old, &new);
                        }
                    }
                    self.refs_to(ti, |r| rename_in(&mut r.cols, &old, &new));
                }
            }
        }
        Some(())
    }

    /// `drop table [if exists] a, b`: the tables leave the schema.
    fn drop(&mut self, p: &P) {
        let mut i = 2;
        if p.is(i, "if") {
            i += 2;
        }
        for (a, _) in p.items(i, p.k.len()) {
            let mut j = a;
            if let Some((schema, name)) = p.name(&mut j)
                && let Some(t) = self.resolve(schema.as_deref(), &name, None)
            {
                self.tables.remove(t);
            }
        }
    }

    fn index(&mut self, p: &P, mut i: usize, unique: bool) -> Option<()> {
        if p.is(i, "concurrently") {
            i += 1;
        }
        if p.is(i, "if") {
            i += 3;
        }
        let mut line = if unique { "unique index" } else { "index" }.to_string();
        if !p.is(i, "on") {
            line.push(' ');
            line.push_str(&p.ident(i)?);
            i += 1;
        }
        if !p.is(i, "on") {
            return None;
        }
        i += 1;
        if p.is(i, "only") {
            i += 1;
        }
        let (schema, table) = p.name(&mut i)?;
        if p.is(i, "using") {
            if p.word(i + 1) != "btree" {
                line.push_str(&format!(" using {}", p.word(i + 1)));
            }
            i += 2;
        }
        if p.kind(i) != Some(K::Open) {
            return None;
        }
        let close = p.close(i);
        line.push(' ');
        line.push_str(&p.render(i, close + 1));
        if let Some(w) = (close + 1..p.k.len()).find(|&j| p.is(j, "where")) {
            line.push_str(" where ");
            line.push_str(&p.render(w + 1, p.k.len()));
        }
        let t = self.resolve(schema.as_deref(), &table, None)?;
        self.tables[t].indexes.push(line);
        Some(())
    }

    fn show_ref(&self, r: &Ref, from: Option<&str>) -> String {
        let table = match self.resolve(r.schema.as_deref(), &r.name, from) {
            Some(i) => self.tables[i].display(),
            None => match &r.schema {
                Some(s) => format!("{s}.{}", r.name),
                None => r.name.clone(),
            },
        };
        if r.cols.is_empty() {
            table
        } else {
            format!("{table}({})", r.cols.join(", "))
        }
    }

    /// A column without its name: type, `not null`, `default …`, `identity`, ` -> t(c)`.
    fn show_column(&self, t: &Table, c: &Column) -> String {
        let mut out = c.ty.clone();
        if c.not_null {
            out.push_str(" not null");
        }
        if let Some(d) = &c.default {
            out.push_str(&format!(" default {d}"));
        }
        if c.identity {
            out.push_str(" identity");
        }
        if let Some(r) = &c.fk {
            out.push_str(&format!(" -> {}", self.show_ref(r, t.schema.as_deref())));
        }
        out.trim_start().to_string()
    }

    /// Tables with a foreign key to table `ti`: `t(cols)`, sorted.
    fn referenced_by(&self, ti: usize) -> Vec<String> {
        let mut out = Vec::new();
        for u in &self.tables {
            let from = u.schema.as_deref();
            let fks = u
                .columns
                .iter()
                .filter_map(|c| c.fk.as_ref().map(|r| (c.name.clone(), r)))
                .chain(u.cons.iter().filter_map(|k| match k {
                    Cons::Fk(cols, r) => Some((cols.join(", "), r)),
                    _ => None,
                }));
            for (cols, r) in fks {
                if self.resolve(r.schema.as_deref(), &r.name, from) == Some(ti) {
                    out.push(format!("{}({cols})", u.display()));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn block(&self, ti: usize) -> Vec<String> {
        let t = &self.tables[ti];
        let (path, hash) = &self.files[t.file];
        let mut lines = vec![pointer::format(path, t.start, t.end, &t.display(), hash)];
        for c in &t.columns {
            lines.push(format!("{} {}", c.name, self.show_column(t, c)));
        }
        for k in &t.cons {
            lines.push(match k {
                Cons::Pk(cols) => format!("primary key ({})", cols.join(", ")),
                Cons::Unique(cols) => format!("unique ({})", cols.join(", ")),
                Cons::Check(e) => format!("check {e}"),
                Cons::Fk(cols, r) => format!(
                    "foreign key ({}) -> {}",
                    cols.join(", "),
                    self.show_ref(r, t.schema.as_deref())
                ),
            });
        }
        lines.extend(t.indexes.iter().cloned());
        let refs = self.referenced_by(ti);
        if !refs.is_empty() {
            lines.push(format!("referenced by: {}", refs.join(", ")));
        }
        lines
    }

    /// The answer for `name`: the tables of that name, else the columns of that name, else the
    /// tables whose name contains it; cut to `budget`.
    pub fn answer(&self, name: &str, budget: usize) -> String {
        let q = name.trim().replace('"', "");
        let (qs, qn) = match q.rsplit_once('.') {
            Some((s, n)) => (Some(s), n),
            None => (None, q.as_str()),
        };
        let tables: Vec<usize> = (0..self.tables.len())
            .filter(|&i| {
                let t = &self.tables[i];
                t.name.eq_ignore_ascii_case(qn) && (qs.is_none() || same(t.schema.as_deref(), qs))
            })
            .collect();
        if !tables.is_empty() {
            let mut lines = Vec::new();
            for (n, &i) in tables.iter().enumerate() {
                if n > 0 {
                    lines.push(String::new());
                }
                lines.extend(self.block(i));
            }
            return cut("", lines, budget);
        }
        let mut cols: Vec<(String, String)> = Vec::new();
        for t in &self.tables {
            for c in t.columns.iter().filter(|c| c.name.eq_ignore_ascii_case(&q)) {
                cols.push((
                    format!("{}.{}", t.display(), c.name),
                    self.show_column(t, c),
                ));
            }
        }
        if !cols.is_empty() {
            cols.sort();
            return cut(
                "",
                cols.into_iter().map(|(a, b)| format!("{a}  {b}")),
                budget,
            );
        }
        let ql = q.to_lowercase();
        let mut like: Vec<&Table> = self
            .tables
            .iter()
            .filter(|t| {
                let n = if qs.is_some() {
                    t.display()
                } else {
                    t.name.clone()
                };
                n.to_lowercase().contains(&ql)
            })
            .collect();
        if like.is_empty() {
            return format!("no table or column matches \"{name}\"");
        }
        like.sort_by_key(|t| t.display());
        let lines = like.iter().map(|t| {
            format!(
                "{}  {} columns  {}:{}-{}",
                t.display(),
                t.columns.len(),
                self.files[t.file].0,
                t.start,
                t.end
            )
        });
        cut("", lines.collect::<Vec<_>>(), budget)
    }
}

// The statement scanner.

/// One statement: its text with comments replaced by a space, and its first and last line.
struct Stmt {
    text: String,
    start: usize,
    end: usize,
}

/// The index just past the quote closing the one at `i` (`''`, `""` or ` `` ` is an escaped quote; in
/// an escape string `E'…'` a backslash escapes the next character).
fn quoted_end(b: &[u8], i: usize, q: u8) -> usize {
    let escapes =
        q == b'\'' && i > 0 && matches!(b[i - 1], b'E' | b'e') && (i < 2 || !ident_char(b[i - 2]));
    let mut j = i + 1;
    while j < b.len() {
        if escapes && b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == q {
            if b.get(j + 1) == Some(&q) {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    b.len()
}

fn ident_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

/// The length of a dollar-quote tag (`$$` or `$tag$`) starting at `i`, if one does.
fn dollar_tag(b: &[u8], i: usize) -> Option<usize> {
    if i > 0 && ident_char(b[i - 1]) {
        return None;
    }
    let mut j = i + 1;
    if b.get(j).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    while j < b.len() && ident_char(b[j]) && b[j] != b'$' {
        j += 1;
    }
    (b.get(j) == Some(&b'$')).then_some(j + 1 - i)
}

/// The index just past the dollar-quoted string whose tag of length `n` starts at `i`.
fn dollar_end(src: &str, i: usize, n: usize) -> usize {
    let tag = &src[i..i + n];
    src[i + n..]
        .find(tag)
        .map_or(src.len(), |at| i + n + at + n)
}

/// Splits `src` into statements at `;` outside quotes, dollar-quoted strings and comments.
fn statements(src: &str) -> Vec<Stmt> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut text: Vec<u8> = Vec::new();
    let (mut line, mut start, mut i) = (1, 0, 0);
    while i < b.len() {
        let c = b[i];
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            text.push(b' ');
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    line += usize::from(b[i] == b'\n');
                    i += 1;
                }
            }
            text.push(b' ');
            continue;
        }
        if start == 0 && !c.is_ascii_whitespace() && c != b';' {
            start = line;
        }
        let end = match c {
            b'\'' | b'"' | b'`' => quoted_end(b, i, c),
            b'$' => dollar_tag(b, i).map_or(i + 1, |n| dollar_end(src, i, n)),
            _ => i + 1,
        };
        if c == b';' {
            if start != 0 {
                out.push(Stmt {
                    text: String::from_utf8_lossy(&text).into_owned(),
                    start,
                    end: line,
                });
            }
            text.clear();
            start = 0;
        } else {
            let part = &b[i..end];
            line += part.iter().filter(|&&c| c == b'\n').count();
            text.extend_from_slice(part);
        }
        i = end;
    }
    if start != 0 {
        out.push(Stmt {
            text: String::from_utf8_lossy(&text).into_owned(),
            start,
            end: line,
        });
    }
    out
}

// The statement parser.

#[derive(Debug, Clone, Copy, PartialEq)]
enum K {
    /// An unquoted word, lower-cased in `w`.
    Word,
    /// A quoted identifier, unquoted in `w`.
    Quoted,
    Str,
    Open,
    Close,
    Comma,
    Dot,
    Other,
}

struct Tok {
    k: K,
    s: usize,
    e: usize,
    w: String,
}

/// Words that end a column's type and start one of its clauses.
const CLAUSES: &[&str] = &[
    "not",
    "null",
    "default",
    "primary",
    "references",
    "unique",
    "check",
    "constraint",
    "generated",
    "collate",
];

/// Words after `references t(c)` that belong to the foreign key.
const FK_TAIL: &[&str] = &[
    "on",
    "delete",
    "update",
    "cascade",
    "restrict",
    "no",
    "action",
    "set",
    "null",
    "default",
    "match",
    "full",
    "simple",
    "partial",
    "deferrable",
    "initially",
    "deferred",
    "immediate",
];

/// Whitespace runs outside quotes collapsed to one space.
fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut quote = None;
    let mut space = false;
    for c in s.chars() {
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        if c == '\'' || c == '"' {
            quote = Some(c);
        }
        out.push(c);
    }
    out
}

/// One statement's tokens.
struct P<'a> {
    t: &'a str,
    k: Vec<Tok>,
}

impl<'a> P<'a> {
    fn new(t: &'a str) -> P<'a> {
        let b = t.as_bytes();
        let mut k = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            let s = i;
            let mut w = String::new();
            let kind = match c {
                // `"name"`, or MySQL's and SQLite's `` `name` `` (seventh audit L4).
                b'"' | b'`' => {
                    i = quoted_end(b, i, c);
                    let inner = &t[s + 1..i.max(s + 1)];
                    let q = char::from(c);
                    w = inner
                        .strip_suffix(q)
                        .unwrap_or(inner)
                        .replace(&format!("{q}{q}"), &q.to_string());
                    K::Quoted
                }
                b'\'' => {
                    i = quoted_end(b, i, c);
                    K::Str
                }
                b'$' if dollar_tag(b, i).is_some() => {
                    i = dollar_end(t, i, dollar_tag(b, i).expect("checked"));
                    K::Str
                }
                b'(' | b')' | b',' | b'.' => {
                    i += 1;
                    match c {
                        b'(' => K::Open,
                        b')' => K::Close,
                        b',' => K::Comma,
                        _ => K::Dot,
                    }
                }
                c if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 => {
                    while i < b.len() && ident_char(b[i]) {
                        i += 1;
                    }
                    w = t[s..i].to_ascii_lowercase();
                    K::Word
                }
                b'0'..=b'9' => {
                    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                        i += 1;
                    }
                    K::Other
                }
                b':' if b.get(i + 1) == Some(&b':') => {
                    i += 2;
                    K::Other
                }
                _ => {
                    i += 1;
                    K::Other
                }
            };
            k.push(Tok {
                k: kind,
                s,
                e: i,
                w,
            });
        }
        P { t, k }
    }

    fn kind(&self, i: usize) -> Option<K> {
        self.k.get(i).map(|t| t.k)
    }

    /// The unquoted word at `i`, or "".
    fn word(&self, i: usize) -> &str {
        match self.k.get(i) {
            Some(t) if t.k == K::Word => &t.w,
            _ => "",
        }
    }

    fn is(&self, i: usize, w: &str) -> bool {
        self.word(i) == w
    }

    fn ident(&self, i: usize) -> Option<String> {
        self.k
            .get(i)
            .filter(|t| matches!(t.k, K::Word | K::Quoted))
            .map(|t| t.w.clone())
    }

    /// `[schema.]name` at `i`, moving `i` past it; of `a.b.c` the last two parts.
    fn name(&self, i: &mut usize) -> Option<(Option<String>, String)> {
        let mut parts = vec![self.ident(*i)?];
        *i += 1;
        while self.kind(*i) == Some(K::Dot) {
            parts.push(self.ident(*i + 1)?);
            *i += 2;
        }
        let name = parts.pop()?;
        Some((parts.pop(), name))
    }

    /// The index of the `)` matching the `(` at `open`, or the end.
    fn close(&self, open: usize) -> usize {
        let mut depth = 0;
        for (j, token) in self.k.iter().enumerate().skip(open) {
            match token.k {
                K::Open => depth += 1,
                K::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return j;
                    }
                }
                _ => {}
            }
        }
        self.k.len()
    }

    /// Tokens `a..b` as written, whitespace collapsed.
    fn render(&self, a: usize, b: usize) -> String {
        let b = b.min(self.k.len());
        if a >= b {
            return String::new();
        }
        collapse(&self.t[self.k[a].s..self.k[b - 1].e])
    }

    /// The ranges of `a..b` between top-level commas, empty ones left out.
    fn items(&self, a: usize, b: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let (mut depth, mut from) = (0i32, a);
        for (j, token) in self.k.iter().enumerate().take(b).skip(a) {
            match token.k {
                K::Open => depth += 1,
                K::Close => depth -= 1,
                K::Comma if depth == 0 => {
                    if from < j {
                        out.push((from, j));
                    }
                    from = j + 1;
                }
                _ => {}
            }
        }
        if from < b {
            out.push((from, b));
        }
        out
    }

    /// The items of the parenthesised list at `open`, each an identifier or as written.
    fn list(&self, open: usize) -> (Vec<String>, usize) {
        let close = self.close(open);
        let names = self
            .items(open + 1, close)
            .into_iter()
            .map(|(a, b)| match self.ident(a) {
                Some(n) if b == a + 1 => n,
                _ => self.render(a, b),
            })
            .collect();
        (names, close)
    }

    fn find_open(&self, a: usize, b: usize) -> Option<usize> {
        (a..b).find(|&j| self.k[j].k == K::Open)
    }

    fn starts_cons(&self, i: usize) -> bool {
        ["constraint", "check", "unique", "like"].contains(&self.word(i))
            // `exclude` is also a column name: a constraint only before `using` or `(`.
            || self.is(i, "exclude")
                && (self.is(i + 1, "using") || self.kind(i + 1) == Some(K::Open))
            || (self.is(i, "primary") || self.is(i, "foreign")) && self.is(i + 1, "key")
    }

    /// A table constraint in `a..b`, if it is one this tool shows.
    fn cons(&self, a: usize, b: usize) -> Option<Cons> {
        let mut i = a;
        if self.is(i, "constraint") {
            i += 2;
        }
        let open = self.find_open(i, b)?;
        match self.word(i) {
            "primary" => Some(Cons::Pk(self.list(open).0)),
            "unique" => Some(Cons::Unique(self.list(open).0)),
            "check" => Some(Cons::Check(self.render(open, self.close(open) + 1))),
            "foreign" => {
                let (cols, close) = self.list(open);
                let mut j = close + 1;
                if !self.is(j, "references") {
                    return None;
                }
                j += 1;
                Some(Cons::Fk(cols, self.reference(&mut j)?))
            }
            _ => None,
        }
    }

    /// `name [(cols)]` after `references`.
    fn reference(&self, j: &mut usize) -> Option<Ref> {
        let (schema, name) = self.name(j)?;
        let mut cols = Vec::new();
        if self.kind(*j) == Some(K::Open) {
            let (c, close) = self.list(*j);
            cols = c;
            *j = close + 1;
        }
        Some(Ref { schema, name, cols })
    }

    /// A column definition in `a..b`, with the constraints written inline on it.
    fn column(&self, a: usize, b: usize) -> Option<(Column, Vec<Cons>)> {
        let name = self.ident(a)?;
        let at_clause = |j: usize| {
            let w = self.word(j);
            CLAUSES.contains(&w) && (w != "not" || self.is(j + 1, "null"))
        };
        let mut j = a + 1;
        let mut depth = 0;
        while j < b {
            match self.k[j].k {
                K::Open => depth += 1,
                K::Close => depth -= 1,
                _ if depth == 0 && at_clause(j) => break,
                _ => {}
            }
            j += 1;
        }
        let mut col = Column {
            ty: self.render(a + 1, j).to_lowercase(),
            name,
            ..Column::default()
        };
        let mut cons = Vec::new();
        let skip_group = |j: usize| {
            if self.kind(j) == Some(K::Open) {
                self.close(j) + 1
            } else {
                j + 1
            }
        };
        while j < b {
            match self.word(j) {
                "constraint" => j += 2,
                "not" if self.is(j + 1, "null") => {
                    col.not_null = true;
                    j += 2;
                }
                "default" => {
                    let from = j + 1;
                    j = skip_group(from);
                    while j < b && !(at_clause(j) && !self.is(j, "null")) {
                        j = skip_group(j);
                    }
                    let d = self.render(from, j.min(b));
                    // pg_dump casts a literal to the column's own type: `'new'::text`.
                    let cast = format!("::{}", col.ty);
                    col.default = Some(d.strip_suffix(&cast).unwrap_or(&d).to_string());
                }
                "primary" => {
                    cons.push(Cons::Pk(vec![col.name.clone()]));
                    j += 2;
                }
                "unique" => {
                    cons.push(Cons::Unique(vec![col.name.clone()]));
                    j += 1;
                }
                "check" if self.kind(j + 1) == Some(K::Open) => {
                    let close = self.close(j + 1);
                    cons.push(Cons::Check(self.render(j + 1, close + 1)));
                    j = close + 1;
                }
                "references" => {
                    j += 1;
                    col.fk = Some(self.reference(&mut j)?);
                    while j < b
                        && (FK_TAIL.contains(&self.word(j))
                            || self.is(j, "not") && self.is(j + 1, "deferrable"))
                    {
                        j += 1;
                    }
                }
                "generated" => {
                    j += 1;
                    while j < b {
                        if self.is(j, "identity") {
                            col.identity = true;
                            j = if self.kind(j + 1) == Some(K::Open) {
                                skip_group(j + 1)
                            } else {
                                j + 1
                            };
                            break;
                        } else if self.kind(j) == Some(K::Open) {
                            j = skip_group(j);
                        } else if ["always", "by", "default", "as", "stored"]
                            .contains(&self.word(j))
                        {
                            j += 1;
                        } else {
                            break;
                        }
                    }
                }
                "collate" => {
                    j += 1;
                    self.name(&mut j);
                }
                _ => j += 1,
            }
        }
        Some((col, cons))
    }
}
