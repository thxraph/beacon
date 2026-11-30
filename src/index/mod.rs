//! Fills symbols, import edges, uses, Markdown sections and full-text rows for every blob of a
//! worktree that the store has not indexed yet.

mod check;
pub mod md;
mod php;
mod php_uses;
mod python;
mod python_uses;
mod rust;
mod rust_uses;
mod shell;
mod sql;
mod ts;
pub mod uses;

use crate::git::{Checkout, Hash, SharedReader};
use crate::imports::Imports;
use crate::store::{DERIVED_DELETES, EXCLUDED, INDEXED, NOT_INDEXED, SKIPPED, Store, kind_name};
use anyhow::{Result, anyhow};
use rayon::prelude::*;
use rusqlite::params;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub use check::check;

/// Files larger than this are skipped.
pub(crate) const MAX_SIZE: usize = 1024 * 1024;
/// A content whose syntax tree is deeper than this (the root at depth 1) gets no symbols,
/// imports or uses, only its text row: no extractor walks it, so none can overflow a stack or
/// take quadratic time on it, present or future. Real code stays far below (this repo's own
/// Rust, TypeScript and JavaScript reach 43, a minified bundle's comma sequences are flat): a
/// TypeScript `else if` chain of 990 branches (two levels each) or a sum of 1,990 terms (one
/// each) fits, one of 1,000 branches (depth 2,006) or 2,000 terms (2,003) does not and keeps
/// its text row only. A naive recursive walk of a tree this deep takes 0.45 MB of stack in a
/// release build and 0.77 MB in a debug build, within a 2 MB thread's stack (rayon's and the
/// daemon's) with room for frames twice as large.
pub const MAX_DEPTH: usize = 2_000;
/// A NUL byte in this many leading bytes marks a file as binary.
const BINARY_PROBE: usize = 8000;
/// Blobs read and parsed in parallel, then written in one transaction. The daemon holds the
/// store's lock for each write alone, so this bounds what a call in another worktree waits:
/// about 10 ms for 128 TypeScript files of the speed corpus, against 50 to 130 ms for the 512
/// it was before (decision 0060).
const BATCH: usize = 128;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub indexed: usize,
    pub skipped: usize,
    /// Overlay files whose content changed since the last sync.
    pub left_pending: usize,
    pub symbols: usize,
    pub import_edges: usize,
    pub doc_sections: usize,
    pub millis: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub parent: Option<String>,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    pub exported: bool,
    pub doc: Option<String>,
}

/// Symbols, import specifiers and uses of one file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Extracted {
    pub symbols: Vec<Symbol>,
    pub imports: Vec<String>,
    /// For a language with imports (`Language::imports`): import bindings, exports, what each
    /// symbol uses and which symbols are test code.
    pub uses: uses::Uses,
}

/// One thread's tree-sitter parsers.
pub struct Extractor {
    parser: tree_sitter::Parser,
}

impl Default for Extractor {
    fn default() -> Self {
        Extractor {
            parser: tree_sitter::Parser::new(),
        }
    }
}

/// How the indexer reads a language's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grammar {
    TypeScript,
    Tsx,
    Rust,
    Shell,
    Python,
    Php,
    Sql,
    /// Sections by heading (`md::sections`), no tree-sitter grammar.
    Markdown,
}

/// One language the indexer parses. A file of any other extension gets its text row only.
#[derive(Debug)]
pub struct Language {
    pub name: &'static str,
    /// Lowercase, without the dot.
    pub extensions: &'static [&'static str],
    /// The `blob.lang` its contents are stored under; `None`: the extension itself.
    pub stored: Option<&'static str>,
    /// What Beacon reads from its files.
    pub reads: &'static str,
    grammar: Grammar,
    /// Whether its files have import edges and a `uses` row, and how their specifiers resolve
    /// (`imports`, decision 0041).
    pub imports: Option<Imports>,
    /// The format of the rows its extractor writes, `FORMAT` beside that extractor, which
    /// `index.db` records per language: contents indexed under another are indexed again
    /// (decision 0067).
    pub format: i64,
}

impl Language {
    /// Whether contents stored with `blob.lang` = `lang` are of this language.
    pub fn holds(&self, lang: &str) -> bool {
        self.stored
            .map_or(self.extensions.contains(&lang), |s| s == lang)
    }

    /// Every `blob.lang` its contents may be stored under: its own, and its extensions, which
    /// contents indexed before it was a language of this list carry.
    pub(crate) fn stored_as(&self) -> Vec<&'static str> {
        self.stored
            .into_iter()
            .chain(self.extensions.iter().copied())
            .collect()
    }
}

/// The languages the indexer parses, in the order they are shown. Adding one is a row here,
/// its `Grammar`, its arms in `Extractor::parse` and `Extractor::from_tree`, and its extractor
/// (docs/adding-a-language.md).
pub const LANGUAGES: &[Language] = &[
    Language {
        name: "TypeScript",
        extensions: &["ts", "mts", "cts"],
        stored: Some("typescript"),
        reads: "symbols, imports, uses",
        grammar: Grammar::TypeScript,
        imports: Some(Imports::TypeScript),
        format: ts::FORMAT,
    },
    Language {
        name: "TSX",
        extensions: &["tsx"],
        stored: Some("tsx"),
        reads: "symbols, imports, uses",
        grammar: Grammar::Tsx,
        imports: Some(Imports::TypeScript),
        format: ts::FORMAT,
    },
    Language {
        name: "JavaScript",
        extensions: &["js", "jsx", "mjs", "cjs"],
        stored: Some("javascript"),
        reads: "symbols, imports, uses",
        grammar: Grammar::Tsx,
        imports: Some(Imports::TypeScript),
        format: ts::FORMAT,
    },
    Language {
        name: "Rust",
        extensions: &["rs"],
        stored: Some("rust"),
        reads: "symbols, imports, uses",
        grammar: Grammar::Rust,
        imports: Some(Imports::Rust),
        format: rust::FORMAT,
    },
    Language {
        name: "Python",
        extensions: &["py", "pyi"],
        stored: Some("python"),
        reads: "symbols, imports, uses",
        grammar: Grammar::Python,
        imports: Some(Imports::Python),
        format: python::FORMAT,
    },
    Language {
        name: "PHP",
        extensions: &["php"],
        stored: Some("php"),
        reads: "symbols, imports, uses",
        grammar: Grammar::Php,
        imports: Some(Imports::Php),
        format: php::FORMAT,
    },
    Language {
        name: "Shell",
        extensions: &["sh", "bash"],
        stored: Some("shell"),
        reads: "functions",
        grammar: Grammar::Shell,
        imports: None,
        format: shell::FORMAT,
    },
    Language {
        name: "SQL",
        extensions: &["sql"],
        stored: Some("sql"),
        reads: "CREATE statements",
        grammar: Grammar::Sql,
        imports: None,
        format: sql::FORMAT,
    },
    Language {
        name: "Markdown",
        extensions: &["md", "mdx", "markdown"],
        stored: None,
        reads: "sections by heading",
        grammar: Grammar::Markdown,
        imports: None,
        format: md::FORMAT,
    },
];

/// The language of `path` by its extension.
fn language(path: &str) -> Option<&'static Language> {
    let ext = extension(path);
    LANGUAGES
        .iter()
        .find(|l| l.extensions.contains(&ext.as_str()))
}

fn grammar(path: &str) -> Option<Grammar> {
    language(path).map(|l| l.grammar)
}

/// The language with imports of `path`, by its extension (`imports::of`). Allocates nothing:
/// the import graph asks once per import edge.
pub(crate) fn imports_of(path: &str) -> Option<Imports> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (_, ext) = name.rsplit_once('.')?;
    LANGUAGES
        .iter()
        .find(|l| l.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
        .and_then(|l| l.imports)
}

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_lowercase())
}

/// The language name stored in `blob.lang`: its row's, else the bare lowercase extension.
fn lang(path: &str) -> String {
    match language(path).and_then(|l| l.stored) {
        Some(s) => s.to_string(),
        None => extension(path),
    }
}

impl Extractor {
    /// Symbols and imports of a file, chosen by its extension; empty when there is no grammar
    /// (Markdown's sections are read apart) or its syntax tree is deeper than `MAX_DEPTH`.
    pub fn extract(&mut self, path: &str, src: &[u8]) -> Extracted {
        self.extract_within(path, src).unwrap_or_default()
    }

    /// Like `extract`, but `None` for a content whose syntax tree is deeper than `MAX_DEPTH`,
    /// which `extract` cannot tell from a file with nothing in it.
    pub fn extract_within(&mut self, path: &str, src: &[u8]) -> Option<Extracted> {
        let Some((g, tree)) = self.parse(path, src) else {
            return Some(Extracted::default());
        };
        let log = PANIC_LOG.get().map(PathBuf::as_path);
        // No extractor walks a tree deeper than `MAX_DEPTH`: the content keeps its text row.
        if too_deep(log, path, src, &tree) {
            return None;
        }
        // A panic in one file's extraction leaves that content without symbols and rows, and
        // the rest of the worktree indexed (fifth audit U2); the daemon's log says so (V12).
        let got = contained(log, path, src, || Self::from_tree(g, &tree, src));
        #[cfg(debug_assertions)]
        if let Err(broken) = check::check(&got, src) {
            panic!("the extraction of {path} breaks an invariant of `Extracted`: {broken}");
        }
        Some(got)
    }

    /// Whether `src` at `path` has a syntax tree deeper than `MAX_DEPTH`, so `extract` gives it
    /// nothing; parsed, not extracted, and not logged.
    pub fn is_too_deep(&mut self, path: &str, src: &[u8]) -> bool {
        self.parse(path, src)
            .is_some_and(|(_, tree)| deeper_than(&tree, MAX_DEPTH))
    }

    /// The grammar of `path` and the tree of `src`; `None` without a tree-sitter grammar.
    fn parse(&mut self, path: &str, src: &[u8]) -> Option<(Grammar, tree_sitter::Tree)> {
        let g = grammar(path)?;
        let language: tree_sitter::Language = match g {
            Grammar::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Grammar::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Grammar::Rust => tree_sitter_rust::LANGUAGE.into(),
            Grammar::Shell => tree_sitter_bash::LANGUAGE.into(),
            Grammar::Python => tree_sitter_python::LANGUAGE.into(),
            // HTML around `<?php` blocks is text; the PHP-only grammar has no HTML.
            Grammar::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Grammar::Sql => tree_sitter_sequel::LANGUAGE.into(),
            Grammar::Markdown => return None,
        };
        self.parser
            .set_language(&language)
            .expect("grammar matches the tree-sitter version");
        let tree = self.parser.parse(src, None)?;
        Some((g, tree))
    }

    fn from_tree(g: Grammar, tree: &tree_sitter::Tree, src: &[u8]) -> Extracted {
        match g {
            Grammar::Rust => rust_uses::extract(tree, src),
            Grammar::Shell => Extracted {
                symbols: shell::symbols(tree, src),
                ..Extracted::default()
            },
            Grammar::Python => python_uses::extract(tree, src),
            Grammar::Php => php_uses::extract(tree, src),
            Grammar::Sql => Extracted {
                symbols: sql::symbols(tree, src),
                ..Extracted::default()
            },
            _ => ts::extract(tree, src),
        }
    }
}

/// One blob to look at, through the path chosen to read it.
struct Job {
    blob_id: i64,
    hash: Hash,
    /// The blob's state when the job was planned; its outcome is written only while it is the
    /// same (decision 0060).
    state: i64,
    path: String,
    overlay: bool,
    kind: String,
}

enum Outcome {
    Pending,
    Skipped,
    Indexed {
        lang: String,
        lines: usize,
        size: usize,
        text: String,
        extracted: Box<Extracted>,
        sections: Vec<md::Section>,
    },
}

pub fn index_worktree(store: &mut Store, checkout: &Checkout) -> Result<IndexStats> {
    index_worktree_except(store, checkout, &|_| false)
}

/// Indexes the worktree, never reading a file whose path `never` accepts. A content whose
/// every path in the view `never` accepts gets no rows: it is marked excluded, and one indexed
/// before loses its rows unless another view holds it at a path that may be indexed.
pub fn index_worktree_except(
    store: &mut Store,
    checkout: &Checkout,
    never: &dyn Fn(&str) -> bool,
) -> Result<IndexStats> {
    let mut run = Run::plan(store, checkout, never)?;
    let shared = SharedReader::open(checkout)?;
    while let Some(batch) = run.extract(&shared) {
        run.write(store, batch)?;
    }
    Ok(run.finish())
}

/// One indexing run of a worktree in steps, so that the daemon holds the store's lock only to
/// plan it and to write each batch, and reads and parses each batch without it (decision 0060).
pub struct Run {
    wt: i64,
    jobs: Vec<Job>,
    /// How many jobs `extract` handed out.
    next: usize,
    stats: IndexStats,
    start: std::time::Instant,
}

/// A batch of a [`Run`], read and parsed.
pub struct Batch {
    from: usize,
    outcomes: Vec<Outcome>,
}

impl Run {
    /// The blobs of the worktree's view to look at; the ones whose every path `never` accepts
    /// are marked excluded now (a write).
    pub fn plan(
        store: &mut Store,
        checkout: &Checkout,
        never: &dyn Fn(&str) -> bool,
    ) -> Result<Run> {
        let start = std::time::Instant::now();
        let wt = store
            .worktree_id(&checkout.root)?
            .ok_or_else(|| anyhow!("{} was never synced", checkout.root))?;
        let (jobs, excluded) = pending_jobs(store, wt, never)?;
        exclude(store, wt, never, &excluded)?;
        Ok(Run {
            wt,
            jobs,
            next: 0,
            stats: IndexStats::default(),
            start,
        })
    }

    /// Whether the run has no blob to read and parse.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Reads and parses the next batch, without the store; `None` once every job was handed out.
    pub fn extract(&mut self, shared: &SharedReader) -> Option<Batch> {
        let batch = self.jobs[self.next..].chunks(BATCH).next()?;
        let outcomes: Vec<Outcome> = batch
            .par_iter()
            .map_init(
                || (shared.reader(), Extractor::default()),
                |(reader, extractor), job| process(reader, extractor, job),
            )
            .collect();
        let from = self.next;
        self.next += batch.len();
        Some(Batch { from, outcomes })
    }

    /// Writes a batch `extract` gave, in one transaction. A blob whose state another run changed
    /// since the plan (another worktree's indexing wrote it first, or it was excluded) keeps
    /// what that run wrote; a content left pending drops this worktree's stat for its file
    /// either way. Every worktree whose view holds a blob written moves its counter.
    pub fn write(&mut self, store: &mut Store, batch: Batch) -> Result<()> {
        let jobs = &self.jobs[batch.from..batch.from + batch.outcomes.len()];
        let written = write(store, self.wt, jobs, batch.outcomes, &mut self.stats)?;
        store.bump_holders(&written)
    }

    pub fn finish(mut self) -> IndexStats {
        self.stats.millis = self.start.elapsed().as_millis();
        self.stats
    }
}

/// Whether a content at `path`, of `kind`, gets symbols and rows.
fn indexable(kind: &str, path: &str) -> bool {
    kind == "code" || kind == "test" || (kind == "docs" && md::is_markdown(path))
}

/// The blobs of the worktree's effective view to look at, each once: those not yet indexed,
/// and those excluded or skipped for their kind, since a path in the view may now allow them.
/// A blob is read through its first path that `never` refuses and whose kind is indexed
/// (index-sourced first, so the object database is preferred to the working tree), else
/// skipped for the kind of its first path `never` refuses. Also the ids of the blobs not yet
/// excluded whose every path `never` accepts.
fn pending_jobs(
    store: &Store,
    wt: i64,
    never: &dyn Fn(&str) -> bool,
) -> Result<(Vec<Job>, Vec<i64>)> {
    let mut stmt = store.conn.prepare(
        "SELECT b.id, b.hash, v.path, v.source, b.state FROM view v JOIN blob b ON b.hash = v.hash
         WHERE v.worktree_id = ?1
             AND (b.state IN (?2, ?3) OR (b.state = ?4 AND b.kind NOT IN ('code', 'test', 'docs')))
             AND (v.source = 1 OR NOT EXISTS (SELECT 1 FROM view o
                 WHERE o.worktree_id = ?1 AND o.source = 1 AND o.path = v.path))
         ORDER BY b.id, v.source, v.path",
    )?;
    let rows = stmt.query_map(params![wt, NOT_INDEXED, EXCLUDED, SKIPPED], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    // Per blob, in id order: its id, hash, state and (path, source) rows.
    type Rows = (i64, Vec<u8>, i64, Vec<(String, i64)>);
    let mut blobs: Vec<Rows> = Vec::new();
    for row in rows {
        let (blob_id, hash, path, source, state) = row?;
        match blobs.last_mut() {
            Some(last) if last.0 == blob_id => last.3.push((path, source)),
            _ => blobs.push((blob_id, hash, state, vec![(path, source)])),
        }
    }
    let mut jobs = Vec::new();
    let mut excluded = Vec::new();
    for (blob_id, hash, state, paths) in blobs {
        let allowed: Vec<(String, String, i64)> = paths
            .into_iter()
            .filter(|(path, _)| !never(path))
            .map(|(path, source)| (kind_name(&path), path, source))
            .collect();
        let Some((kind, path, source)) = allowed
            .iter()
            .find(|(kind, path, _)| indexable(kind, path))
            .or(allowed.first())
            .cloned()
        else {
            if state != EXCLUDED {
                excluded.push(blob_id);
            }
            continue;
        };
        if state == SKIPPED && !indexable(&kind, &path) {
            continue;
        }
        jobs.push(Job {
            blob_id,
            hash: hash
                .as_slice()
                .try_into()
                .map_err(|_| anyhow!("a stored hash is not 20 bytes long"))?,
            state,
            path,
            overlay: source == 1,
            kind,
        });
    }
    Ok((jobs, excluded))
}

/// Marks `blobs` excluded, and so every indexed blob of the worktree's view whose every path
/// there `never` accepts, unless another worktree holds it at a path that may be indexed: one
/// of another repo (whose profile this one does not know), or one `never` refuses. The rows
/// derived from an indexed blob are dropped.
fn exclude(store: &mut Store, wt: i64, never: &dyn Fn(&str) -> bool, blobs: &[i64]) -> Result<()> {
    let mut paths: Vec<(i64, Vec<String>)> = Vec::new();
    {
        let mut stmt = store.conn.prepare(
            "SELECT b.id, v.path FROM view v JOIN blob b ON b.hash = v.hash
             WHERE v.worktree_id = ?1 AND b.state = ?2 AND (v.source = 1 OR NOT EXISTS
                 (SELECT 1 FROM view o WHERE o.worktree_id = ?1 AND o.source = 1 AND o.path = v.path))
             ORDER BY b.id",
        )?;
        for row in stmt.query_map(params![wt, INDEXED], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (id, path): (i64, String) = row?;
            match paths.last_mut() {
                Some(last) if last.0 == id => last.1.push(path),
                _ => paths.push((id, vec![path])),
            }
        }
    }
    let candidates: Vec<i64> = paths
        .into_iter()
        .filter(|(_, p)| p.iter().all(|p| never(p)))
        .map(|(id, _)| id)
        .collect();
    if blobs.is_empty() && candidates.is_empty() {
        return Ok(());
    }
    let tx = store.conn.transaction()?;
    let mut dropped = Vec::new();
    {
        let mut elsewhere = tx.prepare(
            "SELECT w.repo_id = (SELECT repo_id FROM worktree WHERE id = ?2), v.path
             FROM view v JOIN worktree w ON w.id = v.worktree_id JOIN blob b ON b.hash = v.hash
             WHERE b.id = ?1 AND v.worktree_id != ?2",
        )?;
        let mut mark = tx.prepare("UPDATE blob SET state = ?2 WHERE id = ?1")?;
        for id in blobs {
            mark.execute(params![id, EXCLUDED])?;
        }
        let mut derived = DERIVED_DELETES
            .iter()
            .map(|sql| tx.prepare(sql))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in candidates {
            let held: Vec<(bool, String)> = elsewhere
                .query_map(params![id, wt], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            if held.iter().any(|(same, path)| !same || !never(path)) {
                continue;
            }
            for stmt in &mut derived {
                stmt.execute([id])?;
            }
            mark.execute(params![id, EXCLUDED])?;
            dropped.push(id);
        }
    }
    tx.commit()?;
    if !blobs.is_empty() || !dropped.is_empty() {
        // Dropped symbols must leave the in-memory symbols too.
        store.forget_blobs(&dropped);
        store.bump_holders(&[blobs, &dropped[..]].concat())?;
    }
    Ok(())
}

fn process(reader: &crate::git::Reader, extractor: &mut Extractor, job: &Job) -> Outcome {
    let markdown = job.kind == "docs" && md::is_markdown(&job.path);
    if job.kind != "code" && job.kind != "test" && !markdown {
        return Outcome::Skipped;
    }
    // A content that cannot be read now (a locked file, a blob missing from a partial clone)
    // stays pending.
    // Sizes are checked before a content is read whole.
    let bytes = if job.overlay {
        match reader.worktree_file_within(&job.path, MAX_SIZE as u64) {
            Ok(Some(c)) if c.hash == job.hash => match c.content {
                Some(bytes) => bytes,
                None => return Outcome::Skipped,
            },
            _ => return Outcome::Pending,
        }
    } else {
        match reader.blob_size(&job.hash) {
            Ok(size) if size > MAX_SIZE as u64 => return Outcome::Skipped,
            Ok(_) => {}
            Err(_) => return Outcome::Pending,
        }
        match reader.blob(&job.hash) {
            Ok(bytes) => bytes,
            Err(_) => return Outcome::Pending,
        }
    };
    if bytes.len() > MAX_SIZE || bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Outcome::Skipped;
    }
    let extracted = Box::new(extractor.extract(&job.path, &bytes));
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let sections = if markdown {
        md::sections(&text)
    } else {
        Vec::new()
    };
    Outcome::Indexed {
        lang: lang(&job.path),
        lines: count_lines(&bytes),
        size: bytes.len(),
        text,
        extracted,
        sections,
    }
}

fn count_lines(bytes: &[u8]) -> usize {
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    newlines + usize::from(bytes.last().is_some_and(|&b| b != b'\n'))
}

/// Writes the outcomes of `batch` whose blob is still in the state it was planned in, and drops
/// the stat of each overlay file left pending whatever its blob's state; returns the ids of the
/// blobs it indexed or skipped (one left pending keeps its state).
fn write(
    store: &mut Store,
    wt: i64,
    batch: &[Job],
    outcomes: Vec<Outcome>,
    stats: &mut IndexStats,
) -> Result<Vec<i64>> {
    let mut written = Vec::new();
    let tx = store.conn.transaction()?;
    {
        let mut planned = tx.prepare(
            "SELECT EXISTS(SELECT 1 FROM blob WHERE id = ?1 AND hash = ?2 AND state = ?3)",
        )?;
        // The kind of the path it was skipped through tells a content skipped for its kind
        // (looked at again when another path may allow it) from one skipped for its content.
        let mut skip = tx.prepare("UPDATE blob SET state = ?2, kind = ?3 WHERE id = ?1")?;
        // A hash the sync reused by size and time may be stale: hash the file next time.
        let mut rehash = tx.prepare(
            "UPDATE view SET size = NULL, mtime = NULL WHERE worktree_id = ?1 AND path = ?2
                 AND source = 1",
        )?;
        let mut done = tx.prepare(
            "UPDATE blob SET state = ?2, lang = ?3, lines = ?4, size = ?5 WHERE id = ?1",
        )?;
        let mut fts = tx.prepare("INSERT INTO text_fts(rowid, body) VALUES (?1, ?2)")?;
        let mut sym = tx.prepare(
            "INSERT INTO symbol(blob_id, name, kind, parent, signature, start_line, end_line,
                 exported, doc) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        let mut imp = tx.prepare("INSERT INTO import_edge(blob_id, target) VALUES (?1, ?2)")?;
        let mut uses = tx.prepare("INSERT INTO uses(blob_id, data) VALUES (?1, ?2)")?;
        let mut sec = tx.prepare(
            "INSERT INTO doc_section(blob_id, level, trail, start_line, end_line, own_end)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (job, outcome) in batch.iter().zip(outcomes) {
            // A content left pending writes nothing to its blob: its stat is dropped whatever
            // another run wrote meanwhile (audit 22 L3).
            if !matches!(outcome, Outcome::Pending) {
                let still: bool = planned
                    .query_row(params![job.blob_id, &job.hash[..], job.state], |r| r.get(0))?;
                if !still {
                    continue;
                }
                written.push(job.blob_id);
            }
            match outcome {
                Outcome::Pending => {
                    if job.overlay {
                        rehash.execute(params![wt, job.path])?;
                    }
                    stats.left_pending += 1;
                }
                Outcome::Skipped => {
                    skip.execute(params![job.blob_id, SKIPPED, job.kind])?;
                    stats.skipped += 1;
                }
                Outcome::Indexed {
                    lang,
                    lines,
                    size,
                    text,
                    extracted,
                    sections,
                } => {
                    done.execute(params![
                        job.blob_id,
                        INDEXED,
                        lang,
                        lines as i64,
                        size as i64
                    ])?;
                    fts.execute(params![job.blob_id, text])?;
                    for s in &extracted.symbols {
                        sym.execute(params![
                            job.blob_id,
                            s.name,
                            s.kind,
                            s.parent,
                            s.signature,
                            s.start_line as i64,
                            s.end_line as i64,
                            s.exported,
                            s.doc
                        ])?;
                    }
                    for target in &extracted.imports {
                        imp.execute(params![job.blob_id, target])?;
                    }
                    if !extracted.uses.is_empty() {
                        uses.execute(params![job.blob_id, extracted.uses.encode()])?;
                    }
                    for s in &sections {
                        sec.execute(params![
                            job.blob_id,
                            s.level,
                            s.trail,
                            s.start_line as i64,
                            s.end_line as i64,
                            s.own_end as i64
                        ])?;
                    }
                    stats.indexed += 1;
                    stats.doc_sections += sections.len();
                    stats.symbols += extracted.symbols.len();
                    stats.import_edges += extracted.imports.len();
                }
            }
        }
    }
    tx.commit()?;
    Ok(written)
}

/// Where a contained extraction panic or a content too deep to extract is written: the daemon's
/// `daemon.log`, set when it starts (`log_panics_to`); nowhere in any other process.
static PANIC_LOG: OnceLock<PathBuf> = OnceLock::new();

/// Writes each contained extraction panic (fifth audit V12) and each content too deep to
/// extract of this process to `log`.
pub fn log_panics_to(log: PathBuf) {
    let _ = PANIC_LOG.set(log);
}

/// Writes the line `line` gives to `log`, when there is one, at most once per content (`src`):
/// a content left without symbols keeps no rows and is not extracted again until it changes,
/// so nothing else would tell why a file has no symbols.
fn log_once(log: Option<&Path>, src: &[u8], line: impl FnOnce() -> String) {
    /// The contents whose line was written, by hash.
    static WRITTEN: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
    let Some(log) = log else {
        return;
    };
    let mut h = std::hash::DefaultHasher::new();
    h.write(src);
    let first = match WRITTEN.lock() {
        Ok(mut written) => written.insert(h.finish()),
        Err(_) => true,
    };
    if first {
        crate::daemon::write_log(log, &line());
    }
}

/// Whether `tree` is deeper than `MAX_DEPTH`; if so, written to `log` once per content as one
/// line with `path` (`log_once`).
fn too_deep(log: Option<&Path>, path: &str, src: &[u8], tree: &tree_sitter::Tree) -> bool {
    if !deeper_than(tree, MAX_DEPTH) {
        return false;
    }
    log_once(log, src, || {
        format!(
            "extraction skipped: {path}: its syntax tree is deeper than {MAX_DEPTH} levels, so it \
             has its text row only"
        )
    });
    true
}

/// Whether a node of `tree` lies deeper than `limit` (the root at depth 1), by one cursor walk
/// without recursion. A subtree whose node count leaves it unable to reach the limit is not
/// entered, so a usual file costs a look at a few nodes per level, and a deep one a walk down
/// to the limit.
fn deeper_than(tree: &tree_sitter::Tree, limit: usize) -> bool {
    let mut cursor = tree.walk();
    let mut depth = 1;
    loop {
        // Its deepest node is at most `descendant_count - 1` levels below it (the count holds
        // the node itself and is stored, not counted).
        if depth + cursor.node().descendant_count() - 1 > limit && cursor.goto_first_child() {
            depth += 1;
            if depth > limit {
                return true;
            }
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return false;
            }
            depth -= 1;
        }
    }
}

/// What `extract` gives, or nothing when it panics. A panic is written to `log` as one line
/// with `path` and the panic's message, once per content (`log_once`).
fn contained<T: Default>(
    log: Option<&Path>,
    path: &str,
    src: &[u8],
    extract: impl FnOnce() -> T,
) -> T {
    let panic = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(extract)) {
        Ok(got) => return got,
        Err(panic) => panic,
    };
    log_once(log, src, || {
        let msg = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("a panic without a message");
        let msg = scrub(msg, &String::from_utf8_lossy(src));
        format!("extraction panicked: {path}: {msg}")
    });
    T::default()
}

/// A panic message's first line, at most 300 characters, with each text in backticks or single
/// quotes that is not a plain Rust path, or that `src` holds, left out (`…`): the standard
/// library's string-slicing panics quote the string, and no file content goes into the log.
fn scrub(msg: &str, src: &str) -> String {
    let line: String = msg.lines().next().unwrap_or("").chars().take(300).collect();
    let mut out = String::new();
    let mut rest = line.as_str();
    while let Some(open) = rest.find(['`', '\'']) {
        let q = rest[open..].chars().next().unwrap_or('`');
        out.push_str(&rest[..=open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find(q) else {
            out.push('…');
            return out;
        };
        let quoted = &after[..close];
        let plain = quoted
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:<>()&".contains(c));
        if plain && !quoted.is_empty() && !src.contains(quoted) {
            out.push_str(quoted);
        } else {
            out.push('…');
        }
        out.push(q);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Per class-like symbol (by position: any symbol but a method or a function), the names of its
/// methods: those after it, up to the next top-level symbol and within its lines, whose parent
/// it is; a later (nested) class of the method's parent's name takes it over, as the nearest one
/// holds it (decision 0069). Python's and PHP's receiver uses are kept only for these.
fn methods_by_class(symbols: &[Symbol]) -> HashMap<u32, HashSet<&str>> {
    let mut owner: Vec<Option<u32>> = vec![None; symbols.len()];
    for (c, class) in symbols.iter().enumerate() {
        if matches!(class.kind, "method" | "function") {
            continue;
        }
        for (j, x) in symbols.iter().enumerate().skip(c + 1) {
            if x.parent.is_none() || x.start_line > class.end_line {
                break;
            }
            if x.kind == "method" && x.parent.as_deref() == Some(class.name.as_str()) {
                owner[j] = Some(c as u32);
            }
        }
    }
    let mut out: HashMap<u32, HashSet<&str>> = HashMap::new();
    for (j, c) in owner.into_iter().enumerate() {
        if let Some(c) = c {
            out.entry(c).or_default().insert(symbols[j].name.as_str());
        }
    }
    out
}

/// Whitespace collapsed to single spaces, at most 200 characters.
fn tidy(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(200).collect()
}

/// The first line of a node's text, tidied.
fn first_line(src: &[u8], node: tree_sitter::Node) -> String {
    let text = node_text(src, node);
    tidy(text.lines().next().unwrap_or(""))
}

fn node_text(src: &[u8], node: tree_sitter::Node) -> String {
    String::from_utf8_lossy(&src[node.byte_range()]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fifth audit U2: a panic while extracting one file gives that file nothing, not a failure.
    #[test]
    fn a_panic_in_extraction_is_contained() {
        let got: Extracted = contained(None, "a.rs", b"x", || panic!("a broken extractor"));
        assert!(got.symbols.is_empty() && got.imports.is_empty());
        assert_eq!(contained(None, "a.rs", b"x", || 7), 7);
    }

    /// Fifth audit V12: a contained panic writes one line to the log, with the path and the
    /// message and no file content, once per content.
    #[test]
    fn a_contained_panic_is_logged_once_per_content_v12() {
        let dir = std::env::temp_dir().join(format!("beacon-panic-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("daemon.log");
        let _ = std::fs::remove_file(&log);
        let src = "fn secret_body_v12() { é }";
        let at = src.find('é').unwrap() + 1;
        for _ in 0..2 {
            let _: Extracted = contained(Some(&log), "src/odd.rs", src.as_bytes(), || {
                panic!(
                    "byte index {at} is not a char boundary of `{src}` called `Option::unwrap()`"
                )
            });
        }
        // Another content at the same path is another line.
        let _: Extracted = contained(Some(&log), "src/odd.rs", b"other", || panic!("plain"));
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(
            lines[0].ends_with(&format!(
                " extraction panicked: src/odd.rs: byte index {at} is not a char boundary of `…` called `Option::unwrap()`"
            )),
            "{text}"
        );
        assert!(!text.contains("secret_body_v12"), "{text}");
        assert!(lines[1].ends_with(" extraction panicked: src/odd.rs: plain"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The depth of `tree` by a walk of every node, to check `deeper_than`'s shortcut against.
    fn full_depth(tree: &tree_sitter::Tree) -> usize {
        let mut cursor = tree.walk();
        let (mut depth, mut max) = (1, 1);
        loop {
            if cursor.goto_first_child() {
                depth += 1;
                max = max.max(depth);
                continue;
            }
            loop {
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    return max;
                }
                depth -= 1;
            }
        }
    }

    fn parse_ts(src: &str) -> tree_sitter::Tree {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
            .unwrap();
        parser.parse(src, None).unwrap()
    }

    /// A tree is deeper than a limit exactly when its deepest node is below it, whatever the
    /// subtrees the walk skips by their node count.
    #[test]
    fn the_depth_pass_tells_a_tree_deeper_than_the_limit() {
        let sources = [
            String::new(),
            include_str!("../../tests/fixtures/sample.ts").to_string(),
            include_str!("../../tests/fixtures/uses.ts").to_string(),
            format!("const a = {}1{};\n", "[".repeat(50), "]".repeat(50)),
            // The deep part after a long shallow one, and inside the last top-level statement.
            format!(
                "{}export function f() {{ const a = {}1{}; }}\n",
                "const x = 1;\n".repeat(200),
                "(".repeat(300),
                ")".repeat(300)
            ),
        ];
        for src in &sources {
            let tree = parse_ts(src);
            let depth = full_depth(&tree);
            assert!(depth > 1 || src.is_empty(), "{depth}");
            for limit in [1, depth - 1, depth, depth + 1, 4 * depth] {
                assert_eq!(
                    deeper_than(&tree, limit.max(1)),
                    depth > limit.max(1),
                    "depth {depth}, limit {limit}"
                );
            }
        }
    }

    /// A content too deep to extract keeps nothing but its text row, and the log says so once
    /// per content, with the path and no file content.
    #[test]
    fn a_content_too_deep_is_logged_once_per_content() {
        let dir = std::env::temp_dir().join(format!("beacon-depth-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("daemon.log");
        let _ = std::fs::remove_file(&log);
        let deep = format!(
            "const secret_body_depth = {}1{};\n",
            "[".repeat(MAX_DEPTH),
            "]".repeat(MAX_DEPTH)
        );
        let tree = parse_ts(&deep);
        for _ in 0..2 {
            assert!(too_deep(Some(&log), "src/deep.ts", deep.as_bytes(), &tree));
        }
        let shallow = "const a = [[1]];\n";
        assert!(!too_deep(
            Some(&log),
            "src/ok.ts",
            shallow.as_bytes(),
            &parse_ts(shallow)
        ));
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(
            text.trim_end().ends_with(&format!(
                " extraction skipped: src/deep.ts: its syntax tree is deeper than {MAX_DEPTH} \
                 levels, so it has its text row only"
            )),
            "{text}"
        );
        assert!(!text.contains("secret_body_depth"), "{text}");
        assert_eq!(
            Extractor::default().extract("src/deep.ts", deep.as_bytes()),
            Extracted::default()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_extension_is_stored_under_its_language_and_in_one_row() {
        for (i, l) in LANGUAGES.iter().enumerate() {
            for ext in l.extensions {
                assert_eq!(*ext, ext.to_lowercase());
                let stored = lang(&format!("src/a.{}", ext.to_uppercase()));
                assert_eq!(stored, l.stored.unwrap_or(ext), "{ext}");
                assert!(l.holds(&stored), "{ext}");
                for (j, o) in LANGUAGES.iter().enumerate() {
                    if i != j {
                        assert!(!o.extensions.contains(ext), "{ext} is in two rows");
                        assert!(!o.holds(&stored), "{stored} is held by two rows");
                    }
                }
            }
        }
        // Every extension of the table is indexed: `filekind` classes a plain path as code or docs.
        for l in LANGUAGES {
            for ext in l.extensions {
                let kind = crate::filekind::classify(&format!("src/a.{ext}"));
                assert!(
                    matches!(
                        kind,
                        crate::filekind::FileKind::Code | crate::filekind::FileKind::Docs
                    ),
                    "src/a.{ext} is {kind:?}, so its files are never indexed"
                );
            }
        }
        // The stored values as they were before the table.
        for (path, stored) in [
            ("a.ts", "typescript"),
            ("a.mts", "typescript"),
            ("a.tsx", "tsx"),
            ("a.jsx", "javascript"),
            ("a.cjs", "javascript"),
            ("a.sql", "sql"),
            ("a.py", "python"),
            ("a.PYI", "python"),
            ("a.md", "md"),
            ("a.markdown", "markdown"),
            // `rs` until Rust was parsed.
            ("a.rs", "rust"),
            ("Makefile", ""),
        ] {
            assert_eq!(lang(path), stored, "{path}");
        }
        // Shell, whose contents were stored as `sh` before its row.
        for path in ["a.sh", "b/a.bash"] {
            assert_eq!(lang(path), "shell", "{path}");
            assert_eq!(grammar(path), Some(Grammar::Shell), "{path}");
            assert_eq!(imports_of(path), None, "{path}");
        }
        // PHP, whose contents were stored as `php` with no symbols before its row.
        for path in ["a.php", "b/A.PHP"] {
            assert_eq!(lang(path), "php", "{path}");
            assert_eq!(grammar(path), Some(Grammar::Php), "{path}");
            assert_eq!(imports_of(path), Some(Imports::Php), "{path}");
        }
    }
}
