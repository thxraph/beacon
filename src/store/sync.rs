use super::{INDEX, OVERLAY, Store};
use crate::git::{self, Checkout};
use anyhow::Result;
use rusqlite::params;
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
    let mut lap = crate::trace::Lap::start();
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
    // A root that now belongs to another repository starts over.
    tx.execute(
        "INSERT INTO worktree(repo_id, root) VALUES (?1, ?2) ON CONFLICT(root) DO UPDATE SET
             index_stamp = CASE WHEN repo_id = excluded.repo_id THEN index_stamp END,
             repo_id = excluded.repo_id",
        params![repo_id, checkout.root],
    )?;
    let (wt, old_stamp): (i64, Option<String>) = tx.query_row(
        "SELECT id, index_stamp FROM worktree WHERE root = ?1",
        [&checkout.root],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    lap.lap("sync.begin");
    let stamp = index_stamp(checkout);
    let index_reread = old_stamp.as_deref() != Some(stamp.as_str());
    let mut tracked_changed = 0;
    let tracked = if index_reread {
        let now = git::tracked(checkout)?;
        let mut old: HashMap<String, Vec<u8>> = tx
            .prepare("SELECT path, hash FROM view WHERE worktree_id = ?1 AND source = ?2")?
            .query_map(params![wt, INDEX], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        {
            let mut put = tx.prepare(
                "INSERT OR REPLACE INTO view(worktree_id, path, source, hash) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (path, hash) in &now {
                if old.remove(path).as_deref() != Some(&hash[..]) {
                    put.execute(params![wt, path, INDEX, &hash[..]])?;
                    tracked_changed += 1;
                }
            }
            let mut del = tx
                .prepare("DELETE FROM view WHERE worktree_id = ?1 AND source = ?2 AND path = ?3")?;
            for path in old.keys() {
                del.execute(params![wt, INDEX, path])?;
                tracked_changed += 1;
            }
        }
        tx.execute(
            "UPDATE worktree SET index_stamp = ?1 WHERE id = ?2",
            params![stamp, wt],
        )?;
        now.len()
    } else {
        let n: i64 = tx.query_row(
            "SELECT COUNT(*) FROM view WHERE worktree_id = ?1 AND source = ?2",
            params![wt, INDEX],
            |r| r.get(0),
        )?;
        n as usize
    };
    crate::trace::add("index_reread", u8::from(index_reread));
    lap.lap("sync.tracked");

    // The overlay as the last sync left it: (path, hash, size, mtime).
    type Row = (String, Option<Vec<u8>>, Option<i64>, Option<i64>);
    let old: Vec<Row> = tx
        .prepare(
            "SELECT path, hash, size, mtime FROM view WHERE worktree_id = ?1 AND source = ?2
             ORDER BY path",
        )?
        .query_map(params![wt, OVERLAY], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let known: HashMap<String, (git::Hash, Option<git::Stat>)> = old
        .iter()
        .filter_map(|(path, hash, size, mtime)| {
            let hash = hash.as_deref()?.try_into().ok()?;
            let stat = size.zip(*mtime).map(|(size, mtime)| (size as u64, mtime));
            Some((path.clone(), (hash, stat)))
        })
        .collect();
    let old_left_out: Vec<String> = tx
        .prepare("SELECT path FROM left_out WHERE worktree_id = ?1 ORDER BY path")?
        .query_map([wt], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    lap.lap("sync.known");
    let walk = walk || index_reread;
    let overlay = if walk {
        let proofs = store.proofs.remove(&wt).unwrap_or_default();
        let overlay = git::overlay_with(checkout, never, covered, &known, &proofs, None)?;
        store.proofs.insert(wt, overlay.proofs.clone());
        overlay
    } else {
        let kept: Vec<String> = old.iter().map(|r| r.0.clone()).collect();
        let mut overlay = git::overlay_with(
            checkout,
            never,
            covered,
            &known,
            &HashMap::new(),
            Some(&kept),
        )?;
        overlay.left_out.clone_from(&old_left_out);
        overlay
    };
    let mut lap = crate::trace::Lap::start();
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
    let overlay_changed = new.len() != old.len()
        || new
            .iter()
            .zip(&old)
            .any(|(n, o)| (&n.0, &n.1) != (&o.0, &o.1));
    if overlay_changed {
        tx.execute(
            "DELETE FROM view WHERE worktree_id = ?1 AND source = ?2",
            params![wt, OVERLAY],
        )?;
        let mut put = tx.prepare(
            "INSERT INTO view(worktree_id, path, source, hash, size, mtime)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (path, hash, size, mtime) in &new {
            put.execute(params![wt, path, OVERLAY, hash, size, mtime])?;
        }
    } else {
        let mut put = tx.prepare(
            "UPDATE view SET size = ?3, mtime = ?4 WHERE worktree_id = ?1 AND source = ?2
             AND path = ?5",
        )?;
        for ((path, _, size, mtime), _) in new.iter().zip(&old).filter(|(n, o)| n != o) {
            put.execute(params![wt, OVERLAY, size, mtime, path])?;
        }
    }
    if overlay.left_out != old_left_out {
        tx.execute("DELETE FROM left_out WHERE worktree_id = ?1", [wt])?;
        let mut put = tx.prepare("INSERT INTO left_out(worktree_id, path) VALUES (?1, ?2)")?;
        for path in &overlay.left_out {
            put.execute(params![wt, path])?;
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
        let mut put =
            tx.prepare("INSERT OR IGNORE INTO blob(hash, kind, state) VALUES (?1, ?2, 0)")?;
        for (path, hash) in &unknown {
            let kind = super::kind_name(path);
            new_blobs += put.execute(params![hash, kind])?;
        }
    }

    lap.lap("sync.write");
    tx.commit()?;
    if changed {
        store.changed(false);
    }
    lap.lap("sync.commit");
    Ok(SyncStats {
        index_reread,
        tracked,
        tracked_changed,
        overlay: overlay.files.len(),
        new_blobs,
        left_out: overlay.left_out,
        files_read: overlay.read,
        changed,
        walked: walk,
    })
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
