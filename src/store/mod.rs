//! The index database: repositories, worktrees, one row per distinct blob, and each worktree's
//! view from path to blob hash.

mod sync;

pub use sync::{SyncStats, sync};

use crate::git::Hash;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::Duration;

/// The index is rebuilt from git, so there are no migrations: when the file's `user_version`
/// differs from this, every table is dropped and recreated.
const SCHEMA_VERSION: i64 = 2;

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
    PRIMARY KEY (worktree_id, path, source)
) WITHOUT ROWID;
CREATE INDEX view_hash ON view(hash);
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
CREATE VIRTUAL TABLE text_fts USING fts5(
    body,
    content = '',
    contentless_delete = 1,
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
                conn.execute_batch(&format!("DROP TABLE \"{t}\";"))?;
            }
            conn.pragma_update(None, "foreign_keys", true)?;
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
    let (mut unindexed, mut indexed, mut skipped, mut symbols) = (0, 0, 0, 0);
    let mut stmt = store.conn.prepare(
        "SELECT state, (SELECT COUNT(*) FROM symbol WHERE blob_id = blob.id) FROM blob
         WHERE hash = ?1",
    )?;
    for h in &hashes {
        let row: Option<(i64, i64)> = stmt
            .query_row([&h[..]], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        match row {
            Some((INDEXED, n)) => {
                indexed += 1;
                symbols += n as usize;
            }
            Some((SKIPPED, _)) => skipped += 1,
            _ => unindexed += 1,
        }
    }
    Ok(WorktreeInfo {
        tracked: count(INDEX)?,
        overlay: count(OVERLAY)?,
        blobs: hashes.len(),
        unindexed,
        indexed,
        skipped,
        symbols,
    })
}

fn to_hash(bytes: &[u8]) -> Result<Hash> {
    bytes
        .try_into()
        .context("a stored hash is not 20 bytes long")
}
