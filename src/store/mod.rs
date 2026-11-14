//! The index database: repositories, worktrees, one row per distinct blob, and each worktree's
//! view from path to blob hash.

mod prune;
mod sync;

pub use prune::{PruneStats, prune};
pub use sync::{SyncStats, sync, sync_except};

use crate::git::Hash;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::Duration;

/// The index is rebuilt from git, so there are no migrations: when the file's `user_version`
/// differs from this, every table is dropped and recreated.
const SCHEMA_VERSION: i64 = 5;

const SCHEMA: &str = "
CREATE TABLE repo(
    id INTEGER PRIMARY KEY,
    common_dir TEXT UNIQUE NOT NULL
);
CREATE TABLE worktree(
    id INTEGER PRIMARY KEY,
    repo_id INTEGER NOT NULL REFERENCES repo(id),
    root TEXT UNIQUE NOT NULL,
    index_stamp TEXT
);
CREATE TABLE blob(
    id INTEGER PRIMARY KEY,
    hash BLOB UNIQUE NOT NULL,
    kind TEXT NOT NULL,
    state INTEGER NOT NULL,
    lang TEXT,
    lines INTEGER,
    size INTEGER
);
CREATE TABLE view(
    worktree_id INTEGER NOT NULL REFERENCES worktree(id),
    path TEXT NOT NULL,
    source INTEGER NOT NULL,
    hash BLOB,
    size INTEGER,
    mtime INTEGER,
    PRIMARY KEY (worktree_id, path, source)
) WITHOUT ROWID;
CREATE INDEX view_hash ON view(hash);
CREATE TABLE left_out(
    worktree_id INTEGER NOT NULL REFERENCES worktree(id),
    path TEXT NOT NULL,
    PRIMARY KEY (worktree_id, path)
) WITHOUT ROWID;
CREATE TABLE symbol(
    id INTEGER PRIMARY KEY,
    blob_id INTEGER NOT NULL REFERENCES blob(id),
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    parent TEXT,
    signature TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    exported INTEGER NOT NULL,
    doc TEXT
);
CREATE INDEX symbol_name ON symbol(name);
CREATE INDEX symbol_blob ON symbol(blob_id);
CREATE TABLE import_edge(
    blob_id INTEGER NOT NULL REFERENCES blob(id),
    target TEXT NOT NULL
);
CREATE INDEX import_edge_blob ON import_edge(blob_id);
CREATE TABLE doc_section(
    id INTEGER PRIMARY KEY,
    blob_id INTEGER NOT NULL REFERENCES blob(id),
    level INTEGER NOT NULL,
    trail TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    own_end INTEGER NOT NULL
);
CREATE INDEX doc_section_blob ON doc_section(blob_id);
CREATE VIRTUAL TABLE text_fts USING fts5(
    body,
    content = '',
    contentless_delete = 1,
    detail = none,
    tokenize = 'trigram'
);
";

/// `view.source` for a git index entry.
const INDEX: i64 = 0;
/// `view.source` for a working-tree overlay entry.
const OVERLAY: i64 = 1;

/// `blob.state` values.
pub(crate) const NOT_INDEXED: i64 = 0;
pub(crate) const INDEXED: i64 = 1;
pub(crate) const SKIPPED: i64 = 2;

pub struct Store {
    pub(crate) conn: Connection,
}

/// What `beacon status` shows for one worktree.
pub struct WorktreeInfo {
    pub tracked: usize,
    pub overlay: usize,
    /// Distinct blobs in the worktree's effective view.
    pub blobs: usize,
    /// Of those, the ones not yet indexed.
    pub unindexed: usize,
    pub indexed: usize,
    pub skipped: usize,
    /// Symbols of the indexed blobs.
    pub symbols: usize,
    /// Markdown sections of the indexed blobs.
    pub doc_sections: usize,
    /// Untracked folders the last sync left out, without a trailing `/`.
    pub left_out: Vec<String>,
}

impl Store {
    /// Opens `<home>/index.db`.
    pub fn open_default() -> Result<Store> {
        Store::open(&crate::home::dir()?.join("index.db"))
    }

    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        let conn = Connection::open(path).with_context(|| path.display().to_string())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            let tables: Vec<String> = conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            conn.pragma_update(None, "foreign_keys", false)?;
            for t in tables {
                // Dropping an FTS table drops its shadow tables, which are in this list too.
                conn.execute_batch(&format!("DROP TABLE IF EXISTS \"{t}\";"))?;
            }
            conn.pragma_update(None, "foreign_keys", true)?;
            // The dropped tables' pages stay in the file as free pages; hand them back, or an
            // index rebuilt under a smaller schema keeps its old size.
            conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
            conn.execute_batch(SCHEMA)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Store { conn })
    }

    /// The worktree row's id for a root, if it was ever synced.
    pub fn worktree_id(&self, root: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM worktree WHERE root = ?1", [root], |r| {
                r.get(0)
            })
            .optional()?)
    }
}

/// Bytes per table and index of the database at `path`, largest first, then `(free pages)`.
/// Opens the file read-only.
pub fn table_sizes(path: &Path) -> Result<Vec<(String, i64)>> {
    if !path.is_file() {
        anyhow::bail!("no index file at {}", path.display());
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| path.display().to_string())?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let mut rows: Vec<(String, i64)> = conn
        .prepare("SELECT name, SUM(pgsize) FROM dbstat GROUP BY name ORDER BY 2 DESC, 1")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let free: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let page: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    rows.push(("(free pages)".to_string(), free * page));
    Ok(rows)
}

/// The worktree's files: its overlay rows win over its index rows, deleted paths are absent.
pub fn effective(store: &Store, worktree_id: i64) -> Result<Vec<(String, Hash)>> {
    let mut stmt = store.conn.prepare(
        "SELECT path, hash FROM view WHERE worktree_id = ?1 AND source = ?3 AND hash IS NOT NULL
         UNION ALL
         SELECT path, hash FROM view i WHERE worktree_id = ?1 AND source = ?2 AND NOT EXISTS
             (SELECT 1 FROM view o WHERE o.worktree_id = ?1 AND o.source = ?3 AND o.path = i.path)
         ORDER BY path",
    )?;
    let rows = stmt.query_map(params![worktree_id, INDEX, OVERLAY], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    rows.map(|row| {
        let (path, hash) = row?;
        Ok((path, to_hash(&hash)?))
    })
    .collect()
}

/// One file of a worktree's effective view, with its blob row.
#[derive(Debug, Clone)]
pub struct File {
    pub path: String,
    pub hash: Hash,
    /// Read from the working tree rather than the object database.
    pub overlay: bool,
    pub blob_id: i64,
    pub kind: String,
    pub indexed: bool,
    pub lines: usize,
}

/// The effective view joined to the blob table, in path order.
pub fn files(store: &Store, worktree_id: i64) -> Result<Vec<File>> {
    let mut stmt = store.conn.prepare(
        "SELECT v.path, v.hash, v.source, b.id, b.kind, b.state, b.lines
         FROM view v JOIN blob b ON b.hash = v.hash
         WHERE v.worktree_id = ?1 AND (v.source = ?2 OR NOT EXISTS
             (SELECT 1 FROM view o WHERE o.worktree_id = ?1 AND o.source = ?2 AND o.path = v.path))
         ORDER BY v.path",
    )?;
    let rows = stmt.query_map(params![worktree_id, OVERLAY], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, Option<i64>>(6)?,
        ))
    })?;
    rows.map(|row| {
        let (path, hash, source, blob_id, kind, state, lines) = row?;
        Ok(File {
            path,
            hash: to_hash(&hash)?,
            overlay: source == OVERLAY,
            blob_id,
            kind,
            indexed: state == INDEXED,
            lines: lines.unwrap_or(0) as usize,
        })
    })
    .collect()
}

/// A stored symbol.
#[derive(Debug, Clone)]
pub struct StoredSymbol {
    pub blob_id: i64,
    pub name: String,
    /// What the indexer called it: `function`, `class`, `method`, `type`, `const`, `table`, ….
    pub kind: String,
    pub parent: Option<String>,
    pub signature: String,
    pub start: usize,
    pub end: usize,
    pub exported: bool,
    pub doc: Option<String>,
}

const SYMBOL_COLUMNS: &str =
    "blob_id, name, parent, signature, start_line, end_line, exported, doc, kind FROM symbol";

fn symbol_row(r: &rusqlite::Row) -> rusqlite::Result<StoredSymbol> {
    Ok(StoredSymbol {
        blob_id: r.get(0)?,
        name: r.get(1)?,
        parent: r.get(2)?,
        signature: r.get(3)?,
        start: r.get::<_, i64>(4)? as usize,
        end: r.get::<_, i64>(5)? as usize,
        exported: r.get(6)?,
        doc: r.get(7)?,
        kind: r.get(8)?,
    })
}

/// A blob's symbols in line order.
pub fn symbols_of(store: &Store, blob_id: i64) -> Result<Vec<StoredSymbol>> {
    let sql = format!("SELECT {SYMBOL_COLUMNS} WHERE blob_id = ?1 ORDER BY start_line, id");
    let mut stmt = store.conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([blob_id], symbol_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Symbols of any blob whose name contains `text`, ignoring ASCII case.
pub fn symbols_named_like(store: &Store, text: &str) -> Result<Vec<StoredSymbol>> {
    let sql = format!("SELECT {SYMBOL_COLUMNS} WHERE name LIKE ?1 ESCAPE '\\'");
    let mut stmt = store.conn.prepare_cached(&sql)?;
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let rows = stmt.query_map([format!("%{escaped}%")], symbol_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A stored Markdown section.
#[derive(Debug, Clone)]
pub struct StoredSection {
    pub blob_id: i64,
    pub level: u8,
    pub trail: String,
    pub start: usize,
    pub end: usize,
    pub own_end: usize,
}

const SECTION_COLUMNS: &str =
    "blob_id, level, trail, start_line, end_line, own_end FROM doc_section";

fn section_row(r: &rusqlite::Row) -> rusqlite::Result<StoredSection> {
    Ok(StoredSection {
        blob_id: r.get(0)?,
        level: r.get(1)?,
        trail: r.get(2)?,
        start: r.get::<_, i64>(3)? as usize,
        end: r.get::<_, i64>(4)? as usize,
        own_end: r.get::<_, i64>(5)? as usize,
    })
}

/// A blob's Markdown sections in line order.
pub fn sections_of(store: &Store, blob_id: i64) -> Result<Vec<StoredSection>> {
    let sql = format!("SELECT {SECTION_COLUMNS} WHERE blob_id = ?1 ORDER BY start_line");
    let mut stmt = store.conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([blob_id], section_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Sections of any blob whose trail contains `text`, ignoring ASCII case.
pub fn sections_with_trail_like(store: &Store, text: &str) -> Result<Vec<StoredSection>> {
    let sql = format!("SELECT {SECTION_COLUMNS} WHERE trail LIKE ?1 ESCAPE '\\'");
    let mut stmt = store.conn.prepare_cached(&sql)?;
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let rows = stmt.query_map([format!("%{escaped}%")], section_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Ids of the blobs whose text may contain every one of `terms` (case-insensitive), in id order.
///
/// The table keeps no positions (`detail = none`), so a term is matched as the set of its
/// trigrams: every blob holding all of them is returned, including some that do not hold the
/// term itself. Callers check the text. Terms shorter than three characters match nothing.
pub fn blobs_containing(store: &Store, terms: &[String]) -> Result<Vec<i64>> {
    let mut trigrams: Vec<String> = Vec::new();
    for t in terms {
        let chars: Vec<char> = t.chars().collect();
        if chars.len() < 3 {
            return Ok(Vec::new());
        }
        for w in chars.windows(3) {
            let quoted = format!("\"{}\"", w.iter().collect::<String>().replace('"', "\"\""));
            if !trigrams.contains(&quoted) {
                trigrams.push(quoted);
            }
        }
    }
    if trigrams.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = store
        .conn
        .prepare_cached("SELECT rowid FROM text_fts WHERE text_fts MATCH ?1 ORDER BY rowid")?;
    let rows = stmt.query_map([trigrams.join(" AND ")], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Ids of the blobs whose hash starts with the hex `prefix`.
pub fn blobs_with_prefix(store: &Store, prefix: &str) -> Result<Vec<i64>> {
    let mut stmt = store
        .conn
        .prepare_cached("SELECT id FROM blob WHERE lower(hex(hash)) LIKE ?1 || '%'")?;
    let rows = stmt.query_map([prefix.to_ascii_lowercase()], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Blobs not yet indexed.
pub fn pending(store: &Store) -> Result<usize> {
    let n: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM blob WHERE state = 0", [], |r| {
            r.get(0)
        })?;
    Ok(n as usize)
}

pub fn worktree_info(store: &Store, worktree_id: i64) -> Result<WorktreeInfo> {
    let count = |source: i64| -> Result<usize> {
        let n: i64 = store.conn.query_row(
            "SELECT COUNT(*) FROM view WHERE worktree_id = ?1 AND source = ?2",
            params![worktree_id, source],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    };
    let hashes: std::collections::HashSet<Hash> = effective(store, worktree_id)?
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    let (mut unindexed, mut indexed, mut skipped, mut symbols, mut doc_sections) = (0, 0, 0, 0, 0);
    let mut stmt = store.conn.prepare(
        "SELECT state, (SELECT COUNT(*) FROM symbol WHERE blob_id = blob.id),
             (SELECT COUNT(*) FROM doc_section WHERE blob_id = blob.id) FROM blob
         WHERE hash = ?1",
    )?;
    for h in &hashes {
        let row: Option<(i64, i64, i64)> = stmt
            .query_row([&h[..]], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        match row {
            Some((INDEXED, n, d)) => {
                indexed += 1;
                symbols += n as usize;
                doc_sections += d as usize;
            }
            Some((SKIPPED, _, _)) => skipped += 1,
            _ => unindexed += 1,
        }
    }
    let left_out = store
        .conn
        .prepare("SELECT path FROM left_out WHERE worktree_id = ?1 ORDER BY path")?
        .query_map([worktree_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(WorktreeInfo {
        tracked: count(INDEX)?,
        overlay: count(OVERLAY)?,
        blobs: hashes.len(),
        unindexed,
        indexed,
        skipped,
        symbols,
        doc_sections,
        left_out,
    })
}

fn to_hash(bytes: &[u8]) -> Result<Hash> {
    bytes
        .try_into()
        .context("a stored hash is not 20 bytes long")
}
