//! Fills symbols, import edges, Markdown sections and full-text rows for every blob of a worktree that the store
//! has not indexed yet.

pub mod md;
mod sql;
mod ts;

use crate::git::{Checkout, Hash, SharedReader};
use crate::store::{INDEXED, NOT_INDEXED, SKIPPED, Store};
use anyhow::{Result, anyhow};
use rayon::prelude::*;
use rusqlite::params;
use std::collections::HashSet;

/// Files larger than this are skipped.
const MAX_SIZE: usize = 1024 * 1024;
/// A NUL byte in this many leading bytes marks a file as binary.
const BINARY_PROBE: usize = 8000;
/// Blobs read and parsed in parallel, then written in one transaction.
const BATCH: usize = 512;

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

/// Symbols and import specifiers of one file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Extracted {
    pub symbols: Vec<Symbol>,
    pub imports: Vec<String>,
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

enum Grammar {
    TypeScript,
    Tsx,
    Sql,
}

fn grammar(path: &str) -> Option<Grammar> {
    match extension(path).as_str() {
        "ts" | "mts" | "cts" => Some(Grammar::TypeScript),
        "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Grammar::Tsx),
        "sql" => Some(Grammar::Sql),
        _ => None,
    }
}

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_lowercase())
}

/// The language name stored in `blob.lang`.
fn lang(path: &str) -> String {
    match extension(path).as_str() {
        "ts" | "mts" | "cts" => "typescript".to_string(),
        "tsx" => "tsx".to_string(),
        "js" | "jsx" | "mjs" | "cjs" => "javascript".to_string(),
        ext => ext.to_string(),
    }
}

impl Extractor {
    /// Symbols and imports of a file, chosen by its extension; empty when there is no grammar.
    pub fn extract(&mut self, path: &str, src: &[u8]) -> Extracted {
        let Some(g) = grammar(path) else {
            return Extracted::default();
        };
        let language: tree_sitter::Language = match g {
            Grammar::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Grammar::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Grammar::Sql => tree_sitter_sequel::LANGUAGE.into(),
        };
        self.parser
            .set_language(&language)
            .expect("grammar matches the tree-sitter version");
        let Some(tree) = self.parser.parse(src, None) else {
            return Extracted::default();
        };
        match g {
            Grammar::Sql => Extracted {
                symbols: sql::symbols(&tree, src),
                imports: Vec::new(),
            },
            _ => ts::extract(&tree, src),
        }
    }
}

/// One blob to look at, through the path chosen to read it.
struct Job {
    blob_id: i64,
    hash: Hash,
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
        extracted: Extracted,
        sections: Vec<md::Section>,
    },
}

pub fn index_worktree(store: &mut Store, checkout: &Checkout) -> Result<IndexStats> {
    index_worktree_except(store, checkout, &|_| false)
}

/// Indexes the worktree, never reading a file whose path `never` accepts; its blob is left
/// not indexed unless another path in the view holds the same content.
pub fn index_worktree_except(
    store: &mut Store,
    checkout: &Checkout,
    never: &dyn Fn(&str) -> bool,
) -> Result<IndexStats> {
    let start = std::time::Instant::now();
    let wt = store
        .worktree_id(&checkout.root)?
        .ok_or_else(|| anyhow!("{} was never synced", checkout.root))?;
    let jobs = pending_jobs(store, wt, never)?;
    let shared = SharedReader::open(checkout)?;
    let mut stats = IndexStats::default();
    for batch in jobs.chunks(BATCH) {
        let outcomes: Vec<Outcome> = batch
            .par_iter()
            .map_init(
                || (shared.reader(), Extractor::default()),
                |(reader, extractor), job| process(reader, extractor, job),
            )
            .collect();
        write(store, wt, batch, outcomes, &mut stats)?;
        store.changed(false);
    }
    stats.millis = start.elapsed().as_millis();
    Ok(stats)
}

/// Each not-yet-indexed blob of the worktree's effective view once, read through its first
/// index-sourced path if it has one, so the object database is preferred to the working tree.
fn pending_jobs(store: &Store, wt: i64, never: &dyn Fn(&str) -> bool) -> Result<Vec<Job>> {
    let mut stmt = store.conn.prepare(
        "SELECT b.id, b.hash, v.path, v.source, b.kind FROM view v JOIN blob b ON b.hash = v.hash
         WHERE v.worktree_id = ?1 AND b.state = ?2 AND (v.source = 1 OR NOT EXISTS
             (SELECT 1 FROM view o WHERE o.worktree_id = ?1 AND o.source = 1 AND o.path = v.path))
         ORDER BY b.id, v.source, v.path",
    )?;
    let rows = stmt.query_map(params![wt, NOT_INDEXED], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut seen = HashSet::new();
    let mut jobs = Vec::new();
    for row in rows {
        let (blob_id, hash, path, source, kind) = row?;
        if !never(&path) && seen.insert(blob_id) {
            jobs.push(Job {
                blob_id,
                hash: hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| anyhow!("a stored hash is not 20 bytes long"))?,
                path,
                overlay: source == 1,
                kind,
            });
        }
    }
    Ok(jobs)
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
    let extracted = extractor.extract(&job.path, &bytes);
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

fn write(
    store: &mut Store,
    wt: i64,
    batch: &[Job],
    outcomes: Vec<Outcome>,
    stats: &mut IndexStats,
) -> Result<()> {
    let tx = store.conn.transaction()?;
    {
        let mut skip = tx.prepare("UPDATE blob SET state = ?2 WHERE id = ?1")?;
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
        let mut sec = tx.prepare(
            "INSERT INTO doc_section(blob_id, level, trail, start_line, end_line, own_end)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (job, outcome) in batch.iter().zip(outcomes) {
            match outcome {
                Outcome::Pending => {
                    if job.overlay {
                        rehash.execute(params![wt, job.path])?;
                    }
                    stats.left_pending += 1;
                }
                Outcome::Skipped => {
                    skip.execute(params![job.blob_id, SKIPPED])?;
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
    Ok(())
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
