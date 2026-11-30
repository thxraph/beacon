//! The index database: repositories, worktrees, one row per distinct blob, and each worktree's
//! view from path to blob hash.

mod prune;
mod sync;

pub use prune::{PruneStats, drop_worktree, prune};
pub use sync::{
    SyncPlan, SyncScan, SyncStats, apply_sync, plan_sync, scan_sync, sync, sync_except,
};

use crate::git::Hash;
use crate::index::{LANGUAGES, Language};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The index is rebuilt from git, so there are no migrations: when the file's `user_version`
/// differs from this, every table is dropped and recreated. It is the shape of the tables; what
/// one language's extractor writes into them has a number of its own, `Language::format`, and
/// a change of that one re-indexes that language's contents only (decision 0067).
pub(crate) const SCHEMA_VERSION: i64 = 18;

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
CREATE TABLE lang_format(
    lang TEXT PRIMARY KEY,
    format INTEGER NOT NULL
) WITHOUT ROWID;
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
    /// What the store keeps in memory, shared by the daemon's writer and its read connections
    /// ([`Store::snapshot`], decision 0062).
    memory: Arc<Mutex<Memory>>,
    /// A read connection's snapshot: the counters as its read transaction began. `None` for
    /// the writer, which reads them live.
    seen: Option<Seen>,
    /// Per worktree id: what each folder the last sync left out was left out on (the writer's).
    pub(crate) proofs: HashMap<i64, HashMap<String, crate::git::Proof>>,
    /// The clearing of the contents indexed under another format of their language than this
    /// build's, while it lasts (decision 0067).
    reformat: Option<Reformat>,
}

/// Blobs cleared per transaction by [`Store::reformat_batch`]: about 35 ms in a release build,
/// mostly the full-text rows' deletion, which costs about 0.25 ms per blob (decision 0067).
const REFORMAT_BATCH: usize = 128;

/// The clearing of the contents of the languages whose format changed, batch by batch.
struct Reformat {
    /// Each language, with the format its rows were written with (`None`: none recorded).
    languages: Vec<(&'static Language, Option<i64>)>,
    /// The `blob.lang` values their contents are stored under.
    langs: Vec<&'static str>,
    /// The highest blob id when it began: a blob above it was indexed by this build.
    last: i64,
    /// The blob id the next batch starts after.
    after: i64,
    cleared: usize,
    started: Instant,
}

/// What the clearing of the contents of the languages whose format changed did.
#[derive(Debug)]
pub struct Reformatted {
    /// Each language's name, the format its rows were written with (`None`: none recorded) and
    /// this build's.
    pub languages: Vec<(&'static str, Option<i64>, i64)>,
    /// The indexed contents cleared, now waiting to be indexed again.
    pub cleared: usize,
    pub millis: u128,
}

impl std::fmt::Display for Reformatted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let languages: Vec<String> = self
            .languages
            .iter()
            .map(|(name, old, new)| {
                let old = old.map_or("none".to_string(), |v| v.to_string());
                format!("the index format of {name} moved from {old} to {new}")
            })
            .collect();
        write!(
            f,
            "{}: cleared {} indexed contents in {} ms; each worktree's next refresh indexes \
             them again",
            languages.join("; "),
            self.cleared,
            self.millis
        )
    }
}

/// The languages whose stored format, in `lang_format`, differs from this build's, each with
/// the stored one (`None`: none recorded).
pub(crate) fn stale_languages(conn: &Connection) -> Result<Vec<(&'static Language, Option<i64>)>> {
    let stored: HashMap<String, i64> = conn
        .prepare("SELECT lang, format FROM lang_format")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(LANGUAGES
        .iter()
        .map(|l| (l, stored.get(l.name).copied()))
        .filter(|(l, old)| *old != Some(l.format))
        .collect())
}

/// Records this build's format of every language in `lang_format`, in place of what it held.
fn record_formats(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM lang_format", [])?;
    {
        let mut insert = tx.prepare("INSERT INTO lang_format(lang, format) VALUES (?1, ?2)")?;
        for l in LANGUAGES {
            insert.execute(params![l.name, l.format])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// What the store keeps in memory. Its lock is held only to look up, copy or change these,
/// never across a query or another lock.
#[derive(Default)]
struct Memory {
    /// Per worktree id: its change counter (decision 0058), moved by every write that changes
    /// what its view holds: a sync that changed its view, indexing that wrote a blob it holds,
    /// a profile reload, its removal. What is kept for a worktree under another value is
    /// stale. A worktree without an entry is at 0.
    counters: HashMap<i64, u64>,
    /// The last value given to a counter; none is given twice, so nothing kept for a removed
    /// worktree matches a new one, whatever id its row gets.
    last: u64,
    /// Moved by every write that changes a blob's state or its rows (indexing, an exclusion, a
    /// removal): the blobs' entries below are stamped with it (decision 0062).
    blob_writes: u64,
    /// `blob_writes` as the last write that removed blobs or their rows left it: a snapshot
    /// older than it may not keep what it read of blobs, whose ids may have been given again.
    removed: u64,
    /// Per worktree id: its effective files and the counter they were read at.
    files: HashMap<i64, (u64, SharedFiles)>,
    /// Per indexed blob id: its symbols, each with its row id and its name in ASCII lower case,
    /// stamped with the `blob_writes` of the snapshot they were read from (a snapshot as old or
    /// newer may use them). An indexed blob's symbols never change while it stays indexed; a
    /// write that removes blobs or their symbols drops those blobs' entries, since a removed
    /// blob's id can be given to a new blob and a cleared blob is indexed again (decision 0067).
    symbols: HashMap<i64, (u64, Arc<Vec<NamedSymbol>>)>,
    /// Per indexed blob id with a `uses` row: its test code ([`test_ranges`]), stamped, kept
    /// and dropped as `symbols` is.
    tests: HashMap<i64, (u64, Arc<TestRanges>)>,
    /// Overlay stats a read connection found stale ([`forget_stat`]), dropped by the writer
    /// at its next hold ([`Store::drop_stale_stats`]).
    stale_stats: Vec<(i64, String)>,
}

/// What a read connection's snapshot saw of [`Memory`] as its read transaction began.
struct Seen {
    counters: HashMap<i64, u64>,
    blob_writes: u64,
    /// The file lists this snapshot got, which stay right for its whole life, while `Memory`
    /// may go on to a newer list.
    files: std::cell::RefCell<HashMap<i64, SharedFiles>>,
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
    /// Opens the index, rebuilt when its tables have another shape than this build's, with the
    /// contents of each language indexed under another format of that language cleared.
    pub fn open(path: &Path) -> Result<Store> {
        let mut store = Store::open_deferred(path)?;
        while store.reformatting() {
            store.reformat_batch()?;
        }
        Ok(store)
    }

    /// Like [`Store::open`], leaving the contents of the languages whose format changed to
    /// [`Store::reformat_batch`] (the daemon's, batch by batch under its lock, decision 0067).
    pub(crate) fn open_deferred(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        let mut conn = Connection::open(path).with_context(|| path.display().to_string())?;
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
            record_formats(&mut conn)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        let languages = stale_languages(&conn)?;
        let reformat = if languages.is_empty() {
            None
        } else {
            let last: Option<i64> = conn.query_row("SELECT MAX(id) FROM blob", [], |r| r.get(0))?;
            Some(Reformat {
                langs: languages.iter().flat_map(|(l, _)| l.stored_as()).collect(),
                languages,
                last: last.unwrap_or(0),
                after: 0,
                cleared: 0,
                started: Instant::now(),
            })
        };
        Ok(Store {
            conn,
            memory: Default::default(),
            seen: None,
            proofs: HashMap::new(),
            reformat,
        })
    }

    /// Whether contents indexed under another format of their language than this build's are
    /// still to be cleared ([`Store::reformat_batch`]).
    pub fn reformatting(&self) -> bool {
        self.reformat.is_some()
    }

    /// Clears the next batch of the indexed contents of the languages whose format changed, in
    /// one transaction: their derived rows are deleted and they are marked not indexed, so the
    /// next refresh of each worktree holding them indexes them again (decision 0060); those
    /// worktrees' counters move and what is kept in memory for the blobs is dropped (decisions
    /// 0058 and 0062). After the last batch this build's formats are recorded and what was done
    /// is returned; `None` before then and when there is nothing to clear.
    pub fn reformat_batch(&mut self) -> Result<Option<Reformatted>> {
        let Some(r) = &self.reformat else {
            return Ok(None);
        };
        let marks = vec!["?"; r.langs.len()].join(", ");
        let sql = format!(
            "SELECT id FROM blob WHERE id > ?1 AND id <= ?2 AND state = ?3 AND lang IN ({marks})
             ORDER BY id LIMIT {REFORMAT_BATCH}"
        );
        let mut values: Vec<rusqlite::types::Value> =
            vec![r.after.into(), r.last.into(), INDEXED.into()];
        values.extend(r.langs.iter().map(|l| l.to_string().into()));
        let ids: Vec<i64> = self
            .conn
            .prepare(&sql)?
            .query_map(rusqlite::params_from_iter(values), |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if !ids.is_empty() {
            let tx = self.conn.transaction()?;
            {
                let mut derived = DERIVED_DELETES
                    .iter()
                    .map(|sql| tx.prepare(sql))
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let mut mark = tx.prepare(
                    "UPDATE blob SET state = ?2, lang = NULL, lines = NULL, size = NULL
                     WHERE id = ?1",
                )?;
                for id in &ids {
                    for stmt in &mut derived {
                        stmt.execute([id])?;
                    }
                    mark.execute(params![id, NOT_INDEXED])?;
                }
            }
            tx.commit()?;
            self.forget_blobs(&ids);
            self.bump_holders(&ids)?;
        }
        let r = self.reformat.as_mut().expect("checked above");
        r.cleared += ids.len();
        if let Some(&id) = ids.last() {
            r.after = id;
        }
        if ids.len() == REFORMAT_BATCH {
            return Ok(None);
        }
        record_formats(&mut self.conn)?;
        let r = self.reformat.take().expect("checked above");
        Ok(Some(Reformatted {
            languages: r
                .languages
                .iter()
                .map(|(l, old)| (l.name, *old, l.format))
                .collect(),
            cleared: r.cleared,
            millis: r.started.elapsed().as_millis(),
        }))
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
            memory: Default::default(),
            seen: None,
            proofs: HashMap::new(),
            reformat: None,
        }))
    }

    /// Opens a read-only connection to the index at `path`, which the writer has opened (and
    /// rebuilt if its format differed), for [`Store::snapshot`].
    pub(crate) fn read_connection(path: &Path) -> Result<Connection> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
            | rusqlite::OpenFlags::SQLITE_OPEN_URI;
        let conn =
            Connection::open_with_flags(path, flags).with_context(|| path.display().to_string())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(conn)
    }

    /// A store reading through `conn` (from [`Store::read_connection`]) in one read
    /// transaction begun now, sharing this writer's memory, with the counters as they are now
    /// (decision 0062). Call while no write can commit (the daemon: under the store's lock), so
    /// the transaction's snapshot and the counters it keeps describe the same state. End it with
    /// [`Store::end_snapshot`].
    pub(crate) fn snapshot(&self, conn: Connection) -> Result<Store> {
        conn.execute_batch("BEGIN")?;
        // A read transaction takes its snapshot at its first read.
        conn.query_row("SELECT COUNT(*) FROM repo", [], |r| r.get::<_, i64>(0))?;
        let seen = {
            let m = self.memory();
            Seen {
                counters: m.counters.clone(),
                blob_writes: m.blob_writes,
                files: Default::default(),
            }
        };
        Ok(Store {
            conn,
            memory: self.memory.clone(),
            seen: Some(seen),
            proofs: HashMap::new(),
            reformat: None,
        })
    }

    /// Ends a snapshot's read transaction and gives its connection back; `None` when the
    /// transaction could not be ended, so the connection is not used again.
    pub(crate) fn end_snapshot(self) -> Option<Connection> {
        let conn = self.conn;
        (conn.execute_batch("COMMIT").is_ok() && conn.is_autocommit()).then_some(conn)
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The worktree's change counter (decision 0058): what was kept for it under another
    /// value is stale. A snapshot's is the one it began at.
    pub(crate) fn generation(&self, worktree_id: i64) -> u64 {
        match &self.seen {
            Some(seen) => seen.counters.get(&worktree_id).copied(),
            None => self.memory().counters.get(&worktree_id).copied(),
        }
        .unwrap_or(0)
    }

    /// `Memory::blob_writes` as this store sees it.
    fn blob_writes(&self) -> u64 {
        match &self.seen {
            Some(seen) => seen.blob_writes,
            None => self.memory().blob_writes,
        }
    }

    /// Notes a write that changed what the worktree's view holds.
    pub(crate) fn bump(&mut self, worktree_id: i64) {
        let mut m = self.memory();
        m.last += 1;
        let last = m.last;
        m.counters.insert(worktree_id, last);
    }

    /// Drops the overlay stats read connections found stale (`forget_stat`). The daemon calls
    /// it each time it takes the store's lock, before anything reads the view.
    pub(crate) fn drop_stale_stats(&self) -> Result<()> {
        let stale = std::mem::take(&mut self.memory().stale_stats);
        for (worktree_id, path) in stale {
            forget_stat(self, worktree_id, &path)?;
        }
        Ok(())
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
        self.memory().blob_writes += 1;
        for wt in holders {
            self.bump(wt);
        }
        Ok(())
    }

    /// Drops what is kept in memory for the blobs `removed`, deleted or stripped of their
    /// symbols, since a removed blob's id can be given to a new blob; a snapshot begun before
    /// keeps nothing more of any blob (decision 0062).
    pub(crate) fn forget_blobs(&mut self, removed: &[i64]) {
        if removed.is_empty() {
            return;
        }
        let mut m = self.memory();
        m.blob_writes += 1;
        m.removed = m.blob_writes;
        for id in removed {
            m.symbols.remove(id);
            m.tests.remove(id);
        }
    }

    /// Drops what is kept in memory for a removed worktree: its file list and proofs. Its
    /// counter moves, so a list a snapshot begun before reads for that id is never taken for
    /// a new worktree's that gets the id again (decision 0062).
    pub(crate) fn forget_worktree(&mut self, worktree_id: i64) {
        self.bump(worktree_id);
        self.memory().files.remove(&worktree_id);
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
/// the last call for it (decision 0058). A snapshot uses and keeps the list of the counter it
/// began at; a list read at an older counter never replaces one read at a newer (decision 0062).
pub fn files_shared(store: &Store, worktree_id: i64) -> Result<SharedFiles> {
    let generation = store.generation(worktree_id);
    if let Some(files) = store
        .seen
        .as_ref()
        .and_then(|s| s.files.borrow().get(&worktree_id).cloned())
    {
        return Ok(files);
    }
    let kept = match store.memory().files.get(&worktree_id) {
        Some((at, files)) if *at == generation => Some(files.clone()),
        _ => None,
    };
    let files = match kept {
        Some(files) => files,
        None => {
            let files = Arc::new(read_files(store, worktree_id)?);
            let mut m = store.memory();
            if m.files
                .get(&worktree_id)
                .is_none_or(|(at, _)| *at < generation)
            {
                m.files.insert(worktree_id, (generation, files.clone()));
            }
            files
        }
    };
    if let Some(seen) = &store.seen {
        seen.files.borrow_mut().insert(worktree_id, files.clone());
    }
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
    let symbols = load_symbols(store, blobs)?;
    let text = text.to_ascii_lowercase();
    let mut found: Vec<(i64, &StoredSymbol)> = blobs
        .iter()
        .filter_map(|b| symbols.get(b))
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
    load_symbols(store, blobs)
}

/// A blob's test code as its `uses` row lists it: all of it (`#![cfg(test)]`), and the lines of
/// each item listed (`#[cfg(test)]`, `#[test]`), which hold all inside them.
#[derive(Debug, Default)]
pub struct TestRanges {
    pub whole: bool,
    pub ranges: Vec<(usize, usize)>,
}

/// The test code of the indexed blob `blob` (none without a `uses` row), kept in memory after
/// the first call when it has a row: a blob's row never changes. A blob without one is looked
/// up again each time, since it may be one not indexed yet (decision 0062).
pub fn test_ranges(store: &Store, blob: i64) -> Result<Arc<TestRanges>> {
    let seen = store.blob_writes();
    if let Some((at, t)) = store.memory().tests.get(&blob)
        && *at <= seen
    {
        return Ok(t.clone());
    }
    let data: Option<Vec<u8>> = store
        .conn
        .prepare_cached("SELECT data FROM uses WHERE blob_id = ?1")?
        .query_row([blob], |r| r.get(0))
        .optional()?;
    let mut t = TestRanges::default();
    let Some(data) = data else {
        return Ok(Arc::new(t));
    };
    let row = crate::index::uses::Row::decode(&data)?;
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
    keep_stamped(&mut store.memory(), seen, |m| &mut m.tests, blob, &t);
    Ok(t)
}

/// Keeps `value` for `blob` in the map `map` picks, read from a snapshot that saw `seen`
/// blob writes, unless blobs or their rows were removed since that snapshot began: an entry is
/// then stamped with the oldest snapshot known to have read it (decision 0062).
fn keep_stamped<T>(
    m: &mut Memory,
    seen: u64,
    map: impl FnOnce(&mut Memory) -> &mut HashMap<i64, (u64, Arc<T>)>,
    blob: i64,
    value: &Arc<T>,
) {
    if m.removed > seen {
        return;
    }
    let entry = map(m).entry(blob).or_insert_with(|| (seen, value.clone()));
    entry.0 = entry.0.min(seen);
}

/// The symbols of each indexed blob of `blobs`, in row id order, from memory when kept there
/// for a snapshot as old as this store's or older, else read now and kept: one query per blob
/// when there are few, else one pass over the symbol table. A blob that is not indexed (in this
/// store's snapshot) is left out: it has no symbols now, and indexing it later does not clear
/// what is kept.
fn load_symbols(store: &Store, blobs: &[i64]) -> Result<HashMap<i64, Arc<Vec<NamedSymbol>>>> {
    let seen = store.blob_writes();
    let mut found = HashMap::new();
    let mut missing: std::collections::HashSet<i64> = std::collections::HashSet::new();
    {
        let m = store.memory();
        for &b in blobs {
            match m.symbols.get(&b) {
                Some((at, s)) if *at <= seen => {
                    found.insert(b, s.clone());
                }
                _ => {
                    missing.insert(b);
                }
            }
        }
    }
    if missing.is_empty() {
        return Ok(found);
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
        return Ok(found);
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
    let mut m = store.memory();
    for (b, mut list) in loaded {
        list.sort_unstable_by_key(|(id, _, _)| *id);
        let list = Arc::new(list);
        keep_stamped(&mut m, seen, |m| &mut m.symbols, b, &list);
        found.insert(b, list);
    }
    Ok(found)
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
/// hashes that file again instead of reusing a hash that turned out to be stale. A snapshot,
/// which cannot write, leaves it to the writer's next hold ([`Store::drop_stale_stats`]).
pub fn forget_stat(store: &Store, worktree_id: i64, path: &str) -> Result<()> {
    if store.seen.is_some() {
        store
            .memory()
            .stale_stats
            .push((worktree_id, path.to_string()));
        return Ok(());
    }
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

    /// A store with one worktree (id 1) in a fresh folder `beacon-<name>-<pid>`.
    fn store_with_worktree(name: &str) -> (std::path::PathBuf, Store) {
        let dir = std::env::temp_dir().join(format!("beacon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir.join("index.db")).unwrap();
        store
            .conn
            .execute_batch(
                "INSERT INTO repo(id, common_dir) VALUES (1, 'r');
                 INSERT INTO worktree(id, repo_id, root) VALUES (1, 1, 'w');",
            )
            .unwrap();
        (dir, store)
    }

    /// Adds blob `id` with hash byte `h` at `path` of worktree 1, indexed with one symbol
    /// `name` when given, else not indexed.
    fn add_blob(store: &Store, id: i64, h: u8, path: &str, name: Option<&str>) {
        let state = if name.is_some() { INDEXED } else { NOT_INDEXED };
        let c = &store.conn;
        c.execute(
            "INSERT INTO blob(id, hash, kind, state, lines) VALUES (?1, ?2, 'code', ?3, 1)",
            params![id, &[h; 20][..], state],
        )
        .unwrap();
        c.execute(
            "INSERT OR REPLACE INTO view(worktree_id, path, source, hash) VALUES (1, ?1, 0, ?2)",
            params![path, &[h; 20][..]],
        )
        .unwrap();
        if let Some(name) = name {
            c.execute(
                "INSERT INTO symbol(blob_id, name, kind, signature, start_line, end_line, exported)
                 VALUES (?1, ?2, 'function', ?2, 1, 1, 1)",
                params![id, name],
            )
            .unwrap();
        }
    }

    /// Opens a snapshot of `store`'s file.
    fn reader(dir: &Path, store: &Store) -> Store {
        store
            .snapshot(Store::read_connection(&dir.join("index.db")).unwrap())
            .unwrap()
    }

    fn paths(store: &Store) -> Vec<String> {
        files_shared(store, 1)
            .unwrap()
            .iter()
            .map(|f| f.path.clone())
            .collect()
    }

    fn names(store: &Store, blob: i64) -> Vec<String> {
        let found = symbols_by_blob(store, &[blob]).unwrap();
        found
            .get(&blob)
            .map(|s| s.iter().map(|(_, _, s)| s.name.clone()).collect())
            .unwrap_or_default()
    }

    /// Decision 0062: a snapshot reads the file list of the state it began at, and a list it
    /// reads is never served to a newer snapshot or the writer, nor theirs to it, in either
    /// order; a removed worktree's id given again does not bring an old list back.
    #[test]
    fn a_snapshot_and_the_writer_never_share_a_file_list_of_another_state() {
        let (dir, mut store) = store_with_worktree("snapshot-files");
        add_blob(&store, 1, 1, "a.ts", Some("alpha"));
        store.bump(1);
        let old = reader(&dir, &store);
        add_blob(&store, 2, 2, "b.ts", Some("beta"));
        store.bump(1);
        // The old snapshot first, then the writer, then the old one again, then a new one.
        assert_eq!(paths(&old), ["a.ts"]);
        assert_eq!(paths(&store), ["a.ts", "b.ts"]);
        assert_eq!(paths(&old), ["a.ts"]);
        assert_eq!(paths(&reader(&dir, &store)), ["a.ts", "b.ts"]);
        // The writer first, then a snapshot older than its list.
        let older = reader(&dir, &store);
        add_blob(&store, 3, 3, "c.ts", None);
        store.bump(1);
        assert_eq!(paths(&store), ["a.ts", "b.ts", "c.ts"]);
        assert_eq!(paths(&older), ["a.ts", "b.ts"]);
        assert_eq!(paths(&store), ["a.ts", "b.ts", "c.ts"]);
        // Worktree 1 removed, and id 1 given to a new worktree before the old snapshot reads.
        let before = reader(&dir, &store);
        store
            .conn
            .execute_batch("DELETE FROM view; DELETE FROM worktree;")
            .unwrap();
        store.forget_worktree(1);
        store
            .conn
            .execute(
                "INSERT INTO worktree(id, repo_id, root) VALUES (1, 1, 'v')",
                [],
            )
            .unwrap();
        assert_eq!(paths(&before), ["a.ts", "b.ts", "c.ts"]);
        assert!(paths(&store).is_empty());
        for s in [old, older, before] {
            s.end_snapshot().unwrap();
        }
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0062: a blob's symbols read by a snapshot older than a removal are not kept,
    /// nor served to it once a newer snapshot kept those of the blob that got the same id; a
    /// snapshot that saw a blob not indexed gets no symbols kept from a later indexing.
    #[test]
    fn kept_symbols_are_never_those_of_another_state() {
        let (dir, mut store) = store_with_worktree("snapshot-symbols");
        add_blob(&store, 1, 1, "a.ts", Some("alpha"));
        add_blob(&store, 2, 2, "b.ts", None);
        store.bump(1);
        let old = reader(&dir, &store);
        // Blob 1 pruned, its id given to new content; blob 2 indexed.
        store
            .conn
            .execute_batch(
                "DELETE FROM symbol WHERE blob_id = 1; DELETE FROM view WHERE path = 'a.ts';
                 DELETE FROM blob WHERE id = 1;",
            )
            .unwrap();
        store.forget_blobs(&[1]);
        add_blob(&store, 1, 9, "a.ts", Some("gamma"));
        store
            .conn
            .execute_batch(
                "UPDATE blob SET state = 1 WHERE id = 2;
                 INSERT INTO symbol(blob_id, name, kind, signature, start_line, end_line, exported)
                 VALUES (2, 'beta', 'function', 'beta', 1, 1, 1);",
            )
            .unwrap();
        store.bump_holders(&[1, 2]).unwrap();
        // The old snapshot first: what it reads is not kept.
        assert_eq!(names(&old, 1), ["alpha"]);
        assert_eq!(names(&old, 2), Vec::<String>::new());
        let new = reader(&dir, &store);
        assert_eq!(names(&new, 1), ["gamma"]);
        assert_eq!(names(&new, 2), ["beta"]);
        // Then again, after a newer snapshot kept the new blobs' symbols.
        assert_eq!(names(&old, 1), ["alpha"]);
        assert_eq!(names(&old, 2), Vec::<String>::new());
        assert_eq!(names(&store, 1), ["gamma"]);
        assert_eq!(
            symbols_named_like_in(&old, &[1, 2], "a").unwrap().len(),
            1,
            "alpha only"
        );
        for s in [old, new] {
            s.end_snapshot().unwrap();
        }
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

    /// Decision 0067: the indexed contents of a language whose stored format differs from this
    /// build's are cleared batch by batch, each batch moving the counters of the worktrees
    /// holding them and dropping their kept symbols; other languages' contents, and contents
    /// indexed after the clearing began, keep their rows; the end records this build's formats.
    /// A language with no recorded format clears the contents stored under its extensions, as
    /// a build before it was a language indexed them.
    #[test]
    fn a_changed_language_format_clears_that_language_alone() {
        let (dir, store) = store_with_worktree("reformat");
        let rust = REFORMAT_BATCH as i64 + 10;
        let add = |id: i64, lang: &str| {
            let h = id.to_be_bytes().repeat(3)[..20].to_vec();
            let c = &store.conn;
            c.execute(
                "INSERT INTO blob(id, hash, kind, state, lang, lines, size)
                 VALUES (?1, ?2, 'code', ?3, ?4, 1, 9)",
                params![id, h, INDEXED, lang],
            )
            .unwrap();
            c.execute(
                "INSERT INTO view(worktree_id, path, source, hash) VALUES (1, ?1, 0, ?2)",
                params![format!("f{id}"), h],
            )
            .unwrap();
            c.execute(
                "INSERT INTO symbol(blob_id, name, kind, signature, start_line, end_line, exported)
                 VALUES (?1, ?2, 'function', 'f', 1, 1, 1)",
                params![id, format!("s{id}")],
            )
            .unwrap();
            c.execute(
                "INSERT INTO text_fts(rowid, body) VALUES (?1, 'shared text')",
                [id],
            )
            .unwrap();
        };
        for id in 1..=rust {
            add(id, "rust");
        }
        add(rust + 1, "typescript");
        add(rust + 2, "py");
        store
            .conn
            .execute_batch(
                "UPDATE lang_format SET format = format - 1 WHERE lang = 'Rust';
                 DELETE FROM lang_format WHERE lang = 'Python';",
            )
            .unwrap();
        drop(store);
        let mut store = Store::open_deferred(&dir.join("index.db")).unwrap();
        assert!(store.reformatting());
        assert_eq!(names(&store, 1), ["s1"]);
        let before = store.generation(1);
        // Indexed by this build once the clearing began.
        add_blob(&store, rust + 3, 0xee, "new.rs", Some("fresh"));
        store
            .conn
            .execute("UPDATE blob SET lang = 'rust' WHERE id = ?1", [rust + 3])
            .unwrap();
        assert!(store.reformat_batch().unwrap().is_none());
        assert!(store.reformatting());
        assert_ne!(store.generation(1), before);
        assert!(!store.memory().symbols.contains_key(&1));
        assert!(names(&store, 1).is_empty());
        let done = store.reformat_batch().unwrap().unwrap();
        assert!(!store.reformatting());
        let format = |name: &str| LANGUAGES.iter().find(|l| l.name == name).unwrap().format;
        assert_eq!(
            done.languages,
            [
                ("Rust", Some(format("Rust") - 1), format("Rust")),
                ("Python", None, format("Python"))
            ]
        );
        assert_eq!(done.cleared, rust as usize + 1);
        let indexed: Vec<i64> = store
            .conn
            .prepare("SELECT id FROM blob WHERE state = ?1 ORDER BY id")
            .unwrap()
            .query_map([INDEXED], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(indexed, [rust + 1, rust + 3]);
        let symbols: Vec<i64> = store
            .conn
            .prepare("SELECT blob_id FROM symbol ORDER BY blob_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(symbols, [rust + 1, rust + 3]);
        assert_eq!(
            blobs_containing(&store, &["shared".to_string()]).unwrap(),
            [rust + 1]
        );
        let cleared: (Option<String>, Option<i64>) = store
            .conn
            .query_row("SELECT lang, lines FROM blob WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(cleared, (None, None));
        assert!(stale_languages(&store.conn).unwrap().is_empty());
        drop(store);
        // Opened again, nothing is left to clear.
        assert!(
            !Store::open_deferred(&dir.join("index.db"))
                .unwrap()
                .reformatting()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
