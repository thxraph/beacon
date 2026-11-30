//! The index database: repositories, worktrees, one row per distinct blob, and each worktree's
//! view from path to blob hash.

mod prune;
mod sync;

pub use prune::{PruneStats, drop_worktree, prune};
pub use sync::{
    SyncPlan, SyncScan, SyncStats, apply_sync, plan_sync, scan_sync, sync, sync_except,
};

use crate::git::Hash;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The index is rebuilt from git, so there are no migrations: when the file's `user_version`
/// differs from this, every table is dropped and recreated.
pub(crate) const SCHEMA_VERSION: i64 = 17;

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
CREATE TABLE uses(
    blob_id INTEGER PRIMARY KEY REFERENCES blob(id),
    data BLOB NOT NULL
);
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

/// The statements that delete the rows derived from one blob, its id as `?1` (the full-text
/// rowid is the blob id, see `index::write`); prune and the `never_index` path run them all.
pub(crate) const DERIVED_DELETES: [&str; 5] = [
    "DELETE FROM symbol WHERE blob_id = ?1",
    "DELETE FROM import_edge WHERE blob_id = ?1",
    "DELETE FROM uses WHERE blob_id = ?1",
    "DELETE FROM doc_section WHERE blob_id = ?1",
    "DELETE FROM text_fts WHERE rowid = ?1",
];

/// `view.source` for a git index entry.
const INDEX: i64 = 0;
/// `view.source` for a working-tree overlay entry.
const OVERLAY: i64 = 1;

/// `blob.state` values.
pub(crate) const NOT_INDEXED: i64 = 0;
pub(crate) const INDEXED: i64 = 1;
pub(crate) const SKIPPED: i64 = 2;
/// Every path the last indexing of a worktree saw it at is excluded by that worktree's
/// profile (`never_index`): it has no derived rows.
pub(crate) const EXCLUDED: i64 = 3;

/// The kind `filekind` gives a path, as `blob.kind` and `File::kind` name it.
pub(crate) fn kind_name(path: &str) -> String {
    format!("{:?}", crate::filekind::classify(path)).to_lowercase()
}

/// A worktree's effective files, shared.
pub type SharedFiles = Arc<Vec<File>>;

/// A symbol with its row id and its name in ASCII lower case.
pub type NamedSymbol = (i64, String, StoredSymbol);

pub struct Store {
    pub(crate) conn: Connection,
    /// Per worktree id: its change counter (decision 0058), moved by every write that changes
    /// what its view holds: a sync that changed its view, indexing that wrote a blob it holds,
    /// a profile reload. What is kept for a worktree under an older value is stale. A worktree
    /// without an entry is at 0. In memory only.
    counters: HashMap<i64, u64>,
    /// The last value given to a counter; none is given twice, so nothing kept for a removed
    /// worktree matches a new one, whatever id its row gets.
    last: u64,
    /// Per worktree id: its effective files and the counter they were read at.
    files: RefCell<HashMap<i64, (u64, SharedFiles)>>,
    /// Per indexed blob id: its symbols, each with its row id and its name in ASCII lower case.
    /// An indexed blob's symbols never change; a write that removes blobs or their symbols
    /// drops those blobs' entries, since a removed blob's id can be given to a new blob.
    symbols: RefCell<HashMap<i64, Arc<Vec<NamedSymbol>>>>,
    /// Per indexed blob id: its test code from its `uses` row ([`test_ranges`]), kept and
    /// dropped as `symbols` is.
    tests: RefCell<HashMap<i64, Arc<TestRanges>>>,
    /// Per worktree id: what each folder the last sync left out was left out on.
    pub(crate) proofs: HashMap<i64, HashMap<String, crate::git::Proof>>,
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
    /// Of those, the ones the profile's `never_index` keeps from being indexed.
    pub excluded: usize,
    /// Symbols of the indexed blobs.
    pub symbols: usize,
    /// Markdown sections of the indexed blobs.
    pub doc_sections: usize,
    /// Untracked folders the last sync left out, without a trailing `/`.
    pub left_out: Vec<String>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        let conn = Connection::open(path).with_context(|| path.display().to_string())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // No fsync of the WAL per commit: a power loss may drop the last commits, which the
        // next sync makes again; a crash cannot (decision 0005).
        conn.pragma_update(None, "synchronous", "NORMAL")?;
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
        Ok(Store {
            conn,
            counters: HashMap::new(),
            last: 0,
            files: Default::default(),
            symbols: Default::default(),
            tests: Default::default(),
            proofs: HashMap::new(),
        })
    }

    /// Opens an existing index read-only, beside a running daemon; `None` when there is none.
    /// Fails when the file is from a build with another format, which only a writer rebuilds.
    pub fn open_read_only(path: &Path) -> Result<Option<Store>> {
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| path.display().to_string())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            anyhow::bail!(
                "{} has index format {version}, this build reads {SCHEMA_VERSION}; any Beacon call that indexes rebuilds it",
                path.display()
            );
        }
        Ok(Some(Store {
            conn,
            counters: HashMap::new(),
            last: 0,
            files: Default::default(),
            symbols: Default::default(),
            tests: Default::default(),
            proofs: HashMap::new(),
        }))
    }

    /// The worktree's change counter (decision 0058): what was kept for it under another
    /// value is stale.
    pub(crate) fn generation(&self, worktree_id: i64) -> u64 {
        self.counters.get(&worktree_id).copied().unwrap_or(0)
    }

    /// Notes a write that changed what the worktree's view holds.
    pub(crate) fn bump(&mut self, worktree_id: i64) {
        self.last += 1;
        self.counters.insert(worktree_id, self.last);
    }

    /// Notes a write that changed the blobs `ids` (their state, or their rows): every worktree
    /// whose view holds one of them moves.
    pub(crate) fn bump_holders(&mut self, ids: &[i64]) -> Result<()> {
        let mut holders = HashSet::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT DISTINCT v.worktree_id FROM view v
                 WHERE v.hash = (SELECT hash FROM blob WHERE id = ?1)",
            )?;
            for id in ids {
                for wt in stmt.query_map([id], |r| r.get::<_, i64>(0))? {
                    holders.insert(wt?);
                }
            }
        }
        for wt in holders {
            self.bump(wt);
        }
        Ok(())
    }

    /// Drops what is kept in memory for the blobs `removed`, deleted or stripped of their
    /// symbols, since a removed blob's id can be given to a new blob.
    pub(crate) fn forget_blobs(&mut self, removed: &[i64]) {
        for id in removed {
            self.symbols.get_mut().remove(id);
            self.tests.get_mut().remove(id);
        }
    }

    /// Drops what is kept in memory for a removed worktree: its counter, file list and proofs.
    pub(crate) fn forget_worktree(&mut self, worktree_id: i64) {
        self.counters.remove(&worktree_id);
        self.files.get_mut().remove(&worktree_id);
        self.proofs.remove(&worktree_id);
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
    sizes(&conn)
}

/// [`table_sizes`] through an open connection.
pub(crate) fn sizes(conn: &Connection) -> Result<Vec<(String, i64)>> {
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
    /// The kind of this path (not of the first path the content was seen at).
    pub kind: String,
    pub indexed: bool,
    pub lines: usize,
}

/// The effective view joined to the blob table, in path order.
pub fn files(store: &Store, worktree_id: i64) -> Result<Vec<File>> {
    Ok(files_shared(store, worktree_id)?.as_ref().clone())
}

/// Like [`files`], shared: read from the database only when the worktree's counter moved since
/// the last call for it (decision 0058).
pub fn files_shared(store: &Store, worktree_id: i64) -> Result<SharedFiles> {
    let generation = store.generation(worktree_id);
    if let Some((at, files)) = store.files.borrow().get(&worktree_id)
        && *at == generation
    {
        return Ok(files.clone());
    }
    let files = Arc::new(read_files(store, worktree_id)?);
    store
        .files
        .borrow_mut()
        .insert(worktree_id, (generation, files.clone()));
    Ok(files)
}

fn read_files(store: &Store, worktree_id: i64) -> Result<Vec<File>> {
    let mut stmt = store.conn.prepare(
        "SELECT v.path, v.hash, v.source, b.id, b.state, b.lines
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
            r.get::<_, i64>(4)?,
            r.get::<_, Option<i64>>(5)?,
        ))
    })?;
    rows.map(|row| {
        let (path, hash, source, blob_id, state, lines) = row?;
        Ok(File {
            kind: kind_name(&path),
            path,
            hash: to_hash(&hash)?,
            overlay: source == OVERLAY,
            blob_id,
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

/// [`SYMBOL_COLUMNS`] and the row id last.
const SYMBOL_ID_COLUMNS: &str =
    "blob_id, name, parent, signature, start_line, end_line, exported, doc, kind, id FROM symbol";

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

/// Every symbol named exactly `name` (case-sensitive), of any blob, in row order, through the
/// `symbol_name` index.
pub fn symbols_named(store: &Store, name: &str) -> Result<Vec<StoredSymbol>> {
    let sql = format!("SELECT {SYMBOL_COLUMNS} WHERE name = ?1 ORDER BY id");
    let mut stmt = store.conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([name], symbol_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The symbols of the indexed blobs `blobs` whose name contains `text`, ignoring ASCII case
/// (what `name LIKE '%text%'` matches), in row order. Symbols are kept in memory per blob
/// after the first call that needs them.
pub fn symbols_named_like_in(
    store: &Store,
    blobs: &[i64],
    text: &str,
) -> Result<Vec<StoredSymbol>> {
    load_symbols(store, blobs)?;
    let cache = store.symbols.borrow();
    let text = text.to_ascii_lowercase();
    let mut found: Vec<(i64, &StoredSymbol)> = blobs
        .iter()
        .filter_map(|b| cache.get(b))
        .flat_map(|symbols| symbols.iter())
        .filter(|(_, name, _)| name.contains(text.as_str()))
        .map(|(id, _, s)| (*id, s))
        .collect();
    found.sort_unstable_by_key(|(id, _)| *id);
    Ok(found.into_iter().map(|(_, s)| s.clone()).collect())
}

/// The symbols of each of the indexed blobs `blobs`, in the order the indexer wrote them (row
/// id order), shared with what the store keeps in memory.
pub fn symbols_by_blob(
    store: &Store,
    blobs: &[i64],
) -> Result<HashMap<i64, Arc<Vec<NamedSymbol>>>> {
    load_symbols(store, blobs)?;
    let cache = store.symbols.borrow();
    Ok(blobs
        .iter()
        .filter_map(|b| cache.get(b).map(|s| (*b, s.clone())))
        .collect())
}

/// A blob's test code as its `uses` row lists it: all of it (`#![cfg(test)]`), and the lines of
/// each item listed (`#[cfg(test)]`, `#[test]`), which hold all inside them.
#[derive(Debug, Default)]
pub struct TestRanges {
    pub whole: bool,
    pub ranges: Vec<(usize, usize)>,
}

/// The test code of the indexed blob `blob` (none without a `uses` row), kept in memory after
/// the first call: a blob's row never changes.
pub fn test_ranges(store: &Store, blob: i64) -> Result<Arc<TestRanges>> {
    if let Some(t) = store.tests.borrow().get(&blob) {
        return Ok(t.clone());
    }
    let data: Option<Vec<u8>> = store
        .conn
        .prepare_cached("SELECT data FROM uses WHERE blob_id = ?1")?
        .query_row([blob], |r| r.get(0))
        .optional()?;
    let mut t = TestRanges::default();
    let row = match data {
        Some(data) => crate::index::uses::Row::decode(&data)?,
        None => Default::default(),
    };
    if !row.tests.is_empty() {
        // `Uses::tests` names symbols by their position in the order the indexer wrote them.
        let symbols = symbols_by_blob(store, &[blob])?;
        let written = symbols.get(&blob).map_or(&[][..], |s| &s[..]);
        for &k in &row.tests {
            if k == crate::index::uses::WHOLE_FILE {
                t.whole = true;
            } else if let Some((_, _, s)) = written.get(k as usize) {
                t.ranges.push((s.start, s.end));
            }
        }
    }
    let t = Arc::new(t);
    store.tests.borrow_mut().insert(blob, t.clone());
    Ok(t)
}

/// Puts the symbols of each indexed blob of `blobs` not yet in memory there, in row id order:
/// one query per blob when there are few, else one pass over the symbol table. A blob that is
/// not indexed is left out: it has no symbols now, and indexing it later does not clear what
/// is kept.
fn load_symbols(store: &Store, blobs: &[i64]) -> Result<()> {
    let mut cache = store.symbols.borrow_mut();
    let mut missing: std::collections::HashSet<i64> = blobs
        .iter()
        .copied()
        .filter(|b| !cache.contains_key(b))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let indexed: std::collections::HashSet<i64> = if missing.len() <= 100 {
        let mut stmt = store
            .conn
            .prepare_cached("SELECT id FROM blob WHERE id = ?1 AND state = ?2")?;
        let mut found = std::collections::HashSet::new();
        for b in &missing {
            if stmt.exists(params![b, INDEXED])? {
                found.insert(*b);
            }
        }
        found
    } else {
        store
            .conn
            .prepare("SELECT id FROM blob WHERE state = ?1")?
            .query_map([INDEXED], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    missing.retain(|b| indexed.contains(b));
    if missing.is_empty() {
        return Ok(());
    }
    let mut loaded: HashMap<i64, Vec<NamedSymbol>> =
        missing.iter().map(|&b| (b, Vec::new())).collect();
    let mut add = |id: i64, s: StoredSymbol| {
        if let Some(list) = loaded.get_mut(&s.blob_id) {
            list.push((id, s.name.to_ascii_lowercase(), s));
        }
    };
    if missing.len() <= 100 {
        let sql = format!("SELECT {SYMBOL_ID_COLUMNS} WHERE blob_id = ?1");
        let mut stmt = store.conn.prepare_cached(&sql)?;
        for b in &missing {
            for row in stmt.query_map([b], |r| Ok((r.get::<_, i64>(9)?, symbol_row(r)?)))? {
                let (id, s) = row?;
                add(id, s);
            }
        }
    } else {
        let sql = format!("SELECT {SYMBOL_ID_COLUMNS}");
        let mut stmt = store.conn.prepare(&sql)?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(9)?, symbol_row(r)?)))? {
            let (id, s) = row?;
            add(id, s);
        }
    }
    for (b, mut list) in loaded {
        list.sort_unstable_by_key(|(id, _, _)| *id);
        cache.insert(b, Arc::new(list));
    }
    Ok(())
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

/// Sections of the blobs in the worktree's view (index or overlay rows) whose trail contains
/// `text`, ignoring ASCII case.
pub fn sections_with_trail_like(
    store: &Store,
    worktree_id: i64,
    text: &str,
) -> Result<Vec<StoredSection>> {
    let mut stmt = store.conn.prepare_cached(
        "SELECT DISTINCT s.blob_id, s.level, s.trail, s.start_line, s.end_line, s.own_end
         FROM view v JOIN blob b ON b.hash = v.hash JOIN doc_section s ON s.blob_id = b.id
         WHERE v.worktree_id = ?1 AND s.trail LIKE ?2 ESCAPE '\\'",
    )?;
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let rows = stmt.query_map(params![worktree_id, format!("%{escaped}%")], section_row)?;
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

/// Blobs whose hash lies between two hashes, through the unique index on `hash`.
const PREFIX_SQL: &str = "SELECT id FROM blob WHERE hash BETWEEN ?1 AND ?2";

/// Ids of the blobs whose hash starts with the hex `prefix` (at most 40 hex digits), of any
/// repo: an old blob a stale pointer names is in no view any more.
pub fn blobs_with_prefix(store: &Store, prefix: &str) -> Result<Vec<i64>> {
    let bound = |fill: char| -> Result<Vec<u8>> {
        let full: String = prefix
            .chars()
            .chain(std::iter::repeat(fill))
            .take(40)
            .collect();
        (0..40)
            .step_by(2)
            .map(|i| u8::from_str_radix(&full[i..i + 2], 16).context("not a hex hash prefix"))
            .collect()
    };
    let mut stmt = store.conn.prepare_cached(PREFIX_SQL)?;
    let rows = stmt.query_map(params![bound('0')?, bound('f')?], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Drops the size and modification time kept with a worktree's overlay row, so the next sync
/// hashes that file again instead of reusing a hash that turned out to be stale.
pub fn forget_stat(store: &Store, worktree_id: i64, path: &str) -> Result<()> {
    store.conn.execute(
        "UPDATE view SET size = NULL, mtime = NULL WHERE worktree_id = ?1 AND path = ?2 AND source = ?3",
        params![worktree_id, path, OVERLAY],
    )?;
    Ok(())
}

/// The size and modification time sync kept with a worktree's overlay row for `path`, when it
/// kept them (the stat taken before the file was hashed).
pub fn overlay_stat(
    store: &Store,
    worktree_id: i64,
    path: &str,
) -> Result<Option<crate::git::Stat>> {
    let row: Option<(Option<i64>, Option<i64>)> = store
        .conn
        .query_row(
            "SELECT size, mtime FROM view WHERE worktree_id = ?1 AND path = ?2 AND source = ?3",
            params![worktree_id, path, OVERLAY],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(size, mtime)| Some((size? as u64, mtime?))))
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
    let (mut unindexed, mut indexed, mut skipped, mut excluded) = (0, 0, 0, 0);
    let (mut symbols, mut doc_sections) = (0, 0);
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
            Some((EXCLUDED, _, _)) => excluded += 1,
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
        excluded,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_prefix_is_looked_up_through_the_hash_index() {
        let dir = std::env::temp_dir().join(format!("beacon-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir.join("index.db")).unwrap();
        for (i, b) in [0xabu8, 0xac, 0x12].iter().enumerate() {
            let mut hash = [*b; 20];
            hash[1] = 0xcd;
            store
                .conn
                .execute(
                    "INSERT INTO blob(id, hash, kind, state) VALUES (?1, ?2, 'code', 0)",
                    params![i as i64 + 1, &hash[..]],
                )
                .unwrap();
        }
        assert_eq!(blobs_with_prefix(&store, "abcdaba").unwrap(), vec![1]);
        assert_eq!(blobs_with_prefix(&store, "ABCD").unwrap(), vec![1]);
        assert_eq!(blobs_with_prefix(&store, "acc").unwrap(), vec![2]);
        assert!(blobs_with_prefix(&store, "abce").unwrap().is_empty());
        let plan: String = store
            .conn
            .query_row(
                &format!("EXPLAIN QUERY PLAN {PREFIX_SQL}"),
                params![b"", b""],
                |r| r.get(3),
            )
            .unwrap();
        assert!(plan.contains("INDEX"), "{plan}");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// WAL with `synchronous=NORMAL` (1): commits do not fsync the WAL (decision 0005).
    #[test]
    fn the_store_is_opened_with_synchronous_normal() {
        let dir = std::env::temp_dir().join(format!("beacon-sync-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir.join("index.db")).unwrap();
        let mode: i64 = store
            .conn
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap();
        let journal: String = store
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!((mode, journal.as_str()), (1, "wal"));
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
