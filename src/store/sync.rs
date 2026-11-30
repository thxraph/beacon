use super::{INDEX, OVERLAY, Store};
use crate::git::{self, Checkout};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncStats {
    pub index_reread: bool,
    pub tracked: usize,
    pub tracked_changed: usize,
    pub overlay: usize,
    pub new_blobs: usize,
    /// Untracked folders left out of the overlay, without a trailing `/`.
    pub left_out: Vec<String>,
    /// Overlay files read and hashed; the others kept their hash from the last sync.
    pub files_read: usize,
    /// Whether the worktree's view changed: a path or hash, not only a kept stat.
    pub changed: bool,
    /// Whether the sync walked for untracked files: asked to, or because the git index changed.
    pub walked: bool,
}

/// An overlay row: path, hash, size, mtime.
type Row = (String, Option<Vec<u8>>, Option<i64>, Option<i64>);

/// A worktree row: its id, its git index stamp, and its repo's common dir.
type WorktreeRow = (i64, Option<String>, String);

/// What the store holds of a worktree for its sync, read under the store's lock (decision 0060).
pub struct SyncPlan {
    /// The worktree's row; `None` before its first sync.
    row: Option<WorktreeRow>,
    /// The worktree's git index stamp, taken before the scan reads the index.
    stamp: String,
    /// Whether the git index changed since the last sync (or the root now belongs to another
    /// repository), so the scan reads its entries.
    index_reread: bool,
    /// The view's git index entries when `index_reread`, else their count.
    old_index: HashMap<String, Vec<u8>>,
    tracked: usize,
    /// The overlay as the last sync left it, in path order.
    old: Vec<Row>,
    old_left_out: Vec<String>,
    /// Whether the scan walks for untracked files: asked to, or because the git index changed.
    walk: bool,
    /// What each folder the last walk left out was left out on, when the scan walks.
    proofs: HashMap<String, git::Proof>,
}

/// What a scan found on disk, without the store's lock.
pub struct SyncScan {
    /// The git index entries that are new or changed, and the paths no longer in it.
    put: Vec<(String, git::Hash)>,
    deleted: Vec<String>,
    tracked: usize,
    overlay: git::Overlay,
    new: Vec<Row>,
    /// Whether an overlay path or hash changed, not only a kept stat.
    overlay_changed: bool,
}

/// Brings the worktree's view up to date with git, in one transaction.
pub fn sync(store: &mut Store, checkout: &Checkout) -> Result<SyncStats> {
    sync_except(store, checkout, &|_| false, &|_| false, true)
}

/// Like [`sync`], but a modified or untracked file whose path `never` accepts is not read and
/// gets no overlay row, and an untracked folder `covered` accepts is not walked, counted or left
/// out (the profile's `never_index` covers it whole). Without `walk`, unless the git index
/// changed since the last sync (a checkout, reset, merge, add or `rm --cached` may leave
/// untracked files), the untracked files are not looked for: those of the last sync are kept
/// while they are still there, and so are its left-out folders (decision 0047).
pub fn sync_except(
    store: &mut Store,
    checkout: &Checkout,
    never: &dyn Fn(&str) -> bool,
    covered: &dyn Fn(&str) -> bool,
    walk: bool,
) -> Result<SyncStats> {
    let mut plan = plan_sync(store, checkout, walk)?;
    let scan = scan_sync(&mut plan, checkout, never, covered)?;
    apply_sync(store, checkout, &plan, scan)?
        .ok_or_else(|| anyhow!("the store changed during the sync of {}", checkout.root))
}

/// The first step of [`sync_except`], under the store's lock: what the store holds of the
/// worktree. Writes nothing.
pub fn plan_sync(store: &Store, checkout: &Checkout, walk: bool) -> Result<SyncPlan> {
    let mut lap = crate::trace::Lap::start();
    let row = worktree_row(&store.conn, checkout)?;
    lap.lap("sync.begin");
    // A root that now belongs to another repository starts over.
    let old_stamp = match &row {
        Some((_, stamp, dir)) if *dir == checkout.common_dir => stamp.as_deref(),
        _ => None,
    };
    let stamp = index_stamp(checkout);
    let index_reread = old_stamp != Some(stamp.as_str());
    let wt = row.as_ref().map(|r| r.0);
    let (mut old_index, mut tracked) = (HashMap::new(), 0);
    if let Some(wt) = wt {
        if index_reread {
            old_index = store
                .conn
                .prepare("SELECT path, hash FROM view WHERE worktree_id = ?1 AND source = ?2")?
                .query_map(params![wt, INDEX], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
        } else {
            let n: i64 = store.conn.query_row(
                "SELECT COUNT(*) FROM view WHERE worktree_id = ?1 AND source = ?2",
                params![wt, INDEX],
                |r| r.get(0),
            )?;
            tracked = n as usize;
        }
    }
    crate::trace::add("index_reread", u8::from(index_reread));
    lap.lap("sync.tracked");
    let (old, old_left_out) = match wt {
        Some(wt) => (
            overlay_rows(&store.conn, wt)?,
            left_out_rows(&store.conn, wt)?,
        ),
        None => (Vec::new(), Vec::new()),
    };
    let walk = walk || index_reread;
    let proofs = match wt.filter(|_| walk) {
        Some(wt) => store.proofs.get(&wt).cloned().unwrap_or_default(),
        None => HashMap::new(),
    };
    lap.lap("sync.known");
    Ok(SyncPlan {
        row,
        stamp,
        index_reread,
        old_index,
        tracked,
        old,
        old_left_out,
        walk,
        proofs,
    })
}

/// The second step, without the store's lock: the git index when it changed, git's status, the
/// walk for untracked files when the plan says so, and the hashing of new or changed files.
pub fn scan_sync(
    plan: &mut SyncPlan,
    checkout: &Checkout,
    never: &dyn Fn(&str) -> bool,
    covered: &dyn Fn(&str) -> bool,
) -> Result<SyncScan> {
    let (mut put, mut deleted, mut tracked) = (Vec::new(), Vec::new(), plan.tracked);
    if plan.index_reread {
        let now = git::tracked(checkout)?;
        let mut old = std::mem::take(&mut plan.old_index);
        for (path, hash) in now.iter() {
            if old.remove(path).as_deref() != Some(&hash[..]) {
                put.push((path.clone(), *hash));
            }
        }
        deleted = old.into_keys().collect();
        tracked = now.len();
    }
    let known: HashMap<String, (git::Hash, Option<git::Stat>)> = plan
        .old
        .iter()
        .filter_map(|(path, hash, size, mtime)| {
            let hash = hash.as_deref()?.try_into().ok()?;
            let stat = size.zip(*mtime).map(|(size, mtime)| (size as u64, mtime));
            Some((path.clone(), (hash, stat)))
        })
        .collect();
    let overlay = if plan.walk {
        git::overlay_with(checkout, never, covered, &known, &plan.proofs, None)?
    } else {
        let kept: Vec<String> = plan.old.iter().map(|r| r.0.clone()).collect();
        let mut overlay = git::overlay_with(
            checkout,
            never,
            covered,
            &known,
            &HashMap::new(),
            Some(&kept),
        )?;
        overlay.left_out.clone_from(&plan.old_left_out);
        overlay
    };
    let new: Vec<Row> = overlay
        .files
        .iter()
        .map(|(path, hash, stat)| {
            (
                path.clone(),
                hash.map(|h| h.to_vec()),
                stat.map(|s| s.0 as i64),
                stat.map(|s| s.1),
            )
        })
        .collect();
    // Only a path or hash is a change of the view; a file touched with its content unchanged only
    // gets its new stat (third look Y3).
    let overlay_changed = new.len() != plan.old.len()
        || new
            .iter()
            .zip(&plan.old)
            .any(|(n, o)| (&n.0, &n.1) != (&o.0, &o.1));
    Ok(SyncScan {
        put,
        deleted,
        tracked,
        overlay,
        new,
        overlay_changed,
    })
}

/// The last step, under the store's lock: writes the scan in one transaction when the store
/// still holds what the plan read (the worktree's row with its git index stamp, its overlay with
/// the stats kept, its left-out folders); `None`, writing nothing, when any of them changed
/// meanwhile, so a stale scan never replaces a newer state.
pub fn apply_sync(
    store: &mut Store,
    checkout: &Checkout,
    plan: &SyncPlan,
    scan: SyncScan,
) -> Result<Option<SyncStats>> {
    let mut lap = crate::trace::Lap::start();
    if worktree_row(&store.conn, checkout)? != plan.row {
        return Ok(None);
    }
    if let Some((wt, _, _)) = plan.row
        && (overlay_rows(&store.conn, wt)? != plan.old
            || left_out_rows(&store.conn, wt)? != plan.old_left_out)
    {
        return Ok(None);
    }
    lap.lap("sync.check");
    let SyncScan {
        put,
        deleted,
        tracked,
        overlay,
        new,
        overlay_changed,
    } = scan;
    let tx = store.conn.transaction()?;
    tx.execute(
        "INSERT INTO repo(common_dir) VALUES (?1) ON CONFLICT(common_dir) DO NOTHING",
        [&checkout.common_dir],
    )?;
    let repo_id: i64 = tx.query_row(
        "SELECT id FROM repo WHERE common_dir = ?1",
        [&checkout.common_dir],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO worktree(repo_id, root) VALUES (?1, ?2) ON CONFLICT(root) DO UPDATE SET
             repo_id = excluded.repo_id",
        params![repo_id, checkout.root],
    )?;
    let wt: i64 = tx.query_row(
        "SELECT id FROM worktree WHERE root = ?1",
        [&checkout.root],
        |r| r.get(0),
    )?;
    let tracked_changed = put.len() + deleted.len();
    if plan.index_reread {
        let mut write = tx.prepare(
            "INSERT OR REPLACE INTO view(worktree_id, path, source, hash) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (path, hash) in &put {
            write.execute(params![wt, path, INDEX, &hash[..]])?;
        }
        let mut del =
            tx.prepare("DELETE FROM view WHERE worktree_id = ?1 AND source = ?2 AND path = ?3")?;
        for path in &deleted {
            del.execute(params![wt, INDEX, path])?;
        }
        tx.execute(
            "UPDATE worktree SET index_stamp = ?1 WHERE id = ?2",
            params![plan.stamp, wt],
        )?;
    }
    if overlay_changed {
        tx.execute(
            "DELETE FROM view WHERE worktree_id = ?1 AND source = ?2",
            params![wt, OVERLAY],
        )?;
        let mut write = tx.prepare(
            "INSERT INTO view(worktree_id, path, source, hash, size, mtime)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (path, hash, size, mtime) in &new {
            write.execute(params![wt, path, OVERLAY, hash, size, mtime])?;
        }
    } else {
        let mut write = tx.prepare(
            "UPDATE view SET size = ?3, mtime = ?4 WHERE worktree_id = ?1 AND source = ?2
             AND path = ?5",
        )?;
        for ((path, _, size, mtime), _) in new.iter().zip(&plan.old).filter(|(n, o)| n != o) {
            write.execute(params![wt, OVERLAY, size, mtime, path])?;
        }
    }
    if overlay.left_out != plan.old_left_out {
        tx.execute("DELETE FROM left_out WHERE worktree_id = ?1", [wt])?;
        let mut write = tx.prepare("INSERT INTO left_out(worktree_id, path) VALUES (?1, ?2)")?;
        for path in &overlay.left_out {
            write.execute(params![wt, path])?;
        }
    }

    // Every hash of an unchanged view already has its blob row.
    let changed = tracked_changed > 0 || overlay_changed;
    let mut new_blobs = 0;
    if changed {
        let unknown: Vec<(String, Vec<u8>)> = tx
            .prepare(
                "SELECT path, hash FROM view v WHERE worktree_id = ?1 AND hash IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM blob b WHERE b.hash = v.hash)",
            )?
            .query_map([wt], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut write =
            tx.prepare("INSERT OR IGNORE INTO blob(hash, kind, state) VALUES (?1, ?2, 0)")?;
        for (path, hash) in &unknown {
            let kind = super::kind_name(path);
            new_blobs += write.execute(params![hash, kind])?;
        }
    }

    lap.lap("sync.write");
    tx.commit()?;
    if changed {
        store.bump(wt);
    }
    if plan.walk {
        store.proofs.insert(wt, overlay.proofs);
    }
    lap.lap("sync.commit");
    Ok(Some(SyncStats {
        index_reread: plan.index_reread,
        tracked,
        tracked_changed,
        overlay: overlay.files.len(),
        new_blobs,
        left_out: overlay.left_out,
        files_read: overlay.read,
        changed,
        walked: plan.walk,
    }))
}

/// The worktree's row, if it was ever synced.
fn worktree_row(conn: &Connection, checkout: &Checkout) -> Result<Option<WorktreeRow>> {
    Ok(conn
        .query_row(
            "SELECT w.id, w.index_stamp, r.common_dir FROM worktree w
             JOIN repo r ON r.id = w.repo_id WHERE w.root = ?1",
            [&checkout.root],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

/// The worktree's overlay rows, in path order.
fn overlay_rows(conn: &Connection, wt: i64) -> Result<Vec<Row>> {
    Ok(conn
        .prepare_cached(
            "SELECT path, hash, size, mtime FROM view WHERE worktree_id = ?1 AND source = ?2
             ORDER BY path",
        )?
        .query_map(params![wt, OVERLAY], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The untracked folders the worktree's last sync left out, in path order.
fn left_out_rows(conn: &Connection, wt: i64) -> Result<Vec<String>> {
    Ok(conn
        .prepare_cached("SELECT path FROM left_out WHERE worktree_id = ?1 ORDER BY path")?
        .query_map([wt], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Size and modification time of the worktree's git index file; `missing` if there is none.
fn index_stamp(checkout: &Checkout) -> String {
    let Ok(meta) = std::fs::metadata(&checkout.index_file) else {
        return "missing".to_string();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{} {mtime}", meta.len())
}
