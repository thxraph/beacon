//! `schema`: a table's shape from the one SQL file the profile's `[schema] source` names, or
//! without one from a dump or the SQL migrations found in the view (decision 0045). The files
//! are cut into statements by a small scanner and only `CREATE TABLE`, `ALTER TABLE`,
//! `CREATE INDEX` and `DROP TABLE` are read; anything else, or anything not understood, is
//! skipped. The parsed schema is kept in the daemon's memory per worktree and parsed again
//! when a file's blob or the set of files changes.

use crate::budget::cut;
use crate::git::{Checkout, Hash, SharedReader};
use crate::locate::{file_text, worktree};
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A `schema` request: a table or column name, and an optional budget.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    pub name: String,
    #[serde(default)]
    pub budget: Option<usize>,
}

/// Per worktree root: the schema, which knows the files (paths and blobs) it was parsed from.
#[derive(Default)]
pub struct Cache(HashMap<String, Schema>);

impl Cache {
    /// Drops the worktree's parsed schema.
    pub fn forget(&mut self, root: &str) {
        self.0.remove(root);
    }
}

/// Answers a `schema` request for the caller's worktree, from the profile's `[schema] source`
/// or, without one, the files [`discover`] finds.
pub fn schema(
    store: &Store,
    cache: &mut Cache,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
) -> Result<String> {
    let files = store::files(store, worktree(store, checkout)?)?;
    let source = repo
        .profile
        .as_ref()
        .and_then(|l| l.profile.schema.source.as_deref());
    let (sources, head) = match source {
        Some(source) => {
            let path = pointer::normalize(source);
            let f = files
                .iter()
                .find(|f| f.path == path)
                .ok_or_else(|| anyhow!("schema source {path} is not a file in this worktree"))?;
            (vec![f], String::new())
        }
        None => discover(&files, repo)?,
    };
    let parsed = cache.get(checkout, &sources)?;
    let answer = parsed.answer(&q.name, q.budget.unwrap_or(repo.budget()));
    Ok(crate::locate::noted(&head, answer))
}

/// Folder names whose `.sql` files are migrations.
const MIGRATION_FOLDERS: &[&str] = &["migrations", "migration", "drizzle"];
/// Words in the name of a `.sql` file that holds the whole schema.
const DUMP_WORDS: &[&str] = &["schema", "structure", "dump"];

/// The schema's files when the profile names none, with the line saying what was read
/// (decision 0045): the one `.sql` file outside migration folders whose name holds `schema`,
/// `structure` or `dump`; else every `.sql` file under a folder named `migrations`,
/// `migration` or `drizzle`, in path order, down migrations (`down.sql`, `*.down.sql`,
/// `*_down.sql`) left out. Files the profile never indexes are not looked at.
fn discover<'a>(files: &'a [File], repo: &Repo) -> Result<(Vec<&'a File>, String)> {
    let name = |f: &File| f.path.rsplit('/').next().unwrap_or_default().to_lowercase();
    // The migration folder holding the file, as a path.
    let root = |f: &File| {
        let dirs: Vec<&str> = f.path.split('/').collect();
        let at = dirs[..dirs.len() - 1]
            .iter()
            .position(|d| MIGRATION_FOLDERS.contains(&d.to_lowercase().as_str()))?;
        Some(dirs[..=at].join("/"))
    };
    let mut dumps = Vec::new();
    let mut migrations = Vec::new();
    for f in files {
        let file = name(f);
        if !file.ends_with(".sql") || repo.never_indexed(&f.path) {
            continue;
        }
        if let Some(root) = root(f) {
            let stem = &file[..file.len() - 4];
            if !(stem == "down" || stem.ends_with(".down") || stem.ends_with("_down")) {
                migrations.push((f, root));
            }
        } else if DUMP_WORDS.iter().any(|w| file.contains(w)) {
            dumps.push(f);
        }
    }
    let unset = "the profile names no [schema] source";
    if let [one] = dumps.as_slice() {
        return Ok((vec![*one], format!("{unset}; read {}", one.path)));
    }
    if !migrations.is_empty() {
        migrations.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        let mut roots: Vec<&str> = migrations.iter().map(|(_, r)| r.as_str()).collect();
        roots.sort_unstable();
        roots.dedup();
        let head = format!(
            "{unset}; read the {} migration files under {} in path order",
            migrations.len(),
            roots.join(", ")
        );
        return Ok((migrations.into_iter().map(|(f, _)| f).collect(), head));
    }
    if !dumps.is_empty() {
        let paths: Vec<&str> = dumps.iter().map(|f| f.path.as_str()).collect();
        bail!(
            "{unset}, and several files could be the schema: {}; set [schema] source in the profile to one (docs/profile.md)",
            paths.join(", ")
        );
    }
    bail!(
        "{unset}, and none was found: no .sql file named with schema, structure or dump, and no .sql file under a migrations, migration or drizzle folder; set [schema] source in the profile (docs/profile.md)"
    )
}

impl Cache {
    fn get(&mut self, checkout: &Checkout, sources: &[&File]) -> Result<&Schema> {
        let fresh = self.0.get(&checkout.root).is_some_and(|s| {
            s.files.len() == sources.len()
                && s.files
                    .iter()
                    .zip(sources)
                    .all(|((p, h), f)| *p == f.path && *h == f.hash)
        });
        if !fresh {
            let reader = SharedReader::open(checkout)?.reader();
            let mut texts = Vec::with_capacity(sources.len());
            for f in sources {
                let text = file_text(&reader, f)?.ok_or_else(|| {
                    anyhow!("{} changed since the last refresh; try again", f.path)
                })?;
                texts.push(text);
            }
            let named: Vec<(&str, Hash, &str)> = sources
                .iter()
                .zip(&texts)
                .map(|(f, t)| (f.path.as_str(), f.hash, t.as_str()))
                .collect();
            self.0.insert(checkout.root.clone(), parse_files(&named));
        }
        Ok(&self.0[&checkout.root])
    }
}

/// The tables of one or more schema files, in file order.
#[derive(Debug, Default)]
pub struct Schema {
    /// The files read, in order: path and blob.
    files: Vec<(String, Hash)>,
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
            let p = P::new(&st.text);
            if p.is(0, "create") {
                s.create(&p, &st, file);
            } else if p.is(0, "alter") && p.is(1, "table") {
                s.alter(&p);
            } else if p.is(0, "drop") && p.is(1, "table") {
                s.drop(&p);
            }
        }
    }
    s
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

impl Schema {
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
        if p.is(i, "if") {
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
        let t = &mut self.tables[ti];
        for (a, b) in p.items(i, p.k.len()) {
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
                if let Some((col, cons)) = p.column(j, b) {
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
                if let Some(name) = p.ident(j) {
                    t.columns.retain(|c| !c.name.eq_ignore_ascii_case(&name));
                }
            } else if p.is(a, "rename") {
                if p.is(a + 1, "to") {
                    if let Some(name) = p.ident(a + 2) {
                        t.name = name;
                    }
                    continue;
                }
                let j = if p.is(a + 1, "column") { a + 2 } else { a + 1 };
                if let (Some(old), true, Some(new)) =
                    (p.ident(j), p.is(j + 1, "to"), p.ident(j + 2))
                    && let Some(col) = t.column(&old)
                {
                    col.name = new;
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

/// The index just past the quote closing the one at `i` (`''` or `""` is an escaped quote; in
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
            b'\'' | b'"' => quoted_end(b, i, c),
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
                b'"' => {
                    i = quoted_end(b, i, c);
                    let inner = &t[s + 1..i.max(s + 1)];
                    w = inner
                        .strip_suffix('"')
                        .unwrap_or(inner)
                        .replace("\"\"", "\"");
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
