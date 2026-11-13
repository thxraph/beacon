use super::{INDEX, OVERLAY, Store};
use crate::git::{self, Checkout};
use anyhow::Result;
use rusqlite::params;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncStats {
    pub index_reread: bool,
    pub tracked: usize,
    pub tracked_changed: usize,
    pub overlay: usize,
    pub new_blobs: usize,
}

/// Brings the worktree's view up to date with git, in one transaction.
pub fn sync(store: &mut Store, checkout: &Checkout) -> Result<SyncStats> {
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

    let overlay = git::overlay(checkout)?;
    tx.execute(
        "DELETE FROM view WHERE worktree_id = ?1 AND source = ?2",
        params![wt, OVERLAY],
    )?;
    {
        let mut put = tx
            .prepare("INSERT INTO view(worktree_id, path, source, hash) VALUES (?1, ?2, ?3, ?4)")?;
        for (path, hash) in &overlay {
            put.execute(params![wt, path, OVERLAY, hash.as_ref().map(|h| &h[..])])?;
        }
    }

    let unknown: Vec<(String, Vec<u8>)> = tx
        .prepare(
            "SELECT path, hash FROM view v WHERE worktree_id = ?1 AND hash IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM blob b WHERE b.hash = v.hash)",
        )?
        .query_map([wt], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut new_blobs = 0;
    {
        let mut put =
            tx.prepare("INSERT OR IGNORE INTO blob(hash, kind, state) VALUES (?1, ?2, 0)")?;
        for (path, hash) in &unknown {
            let kind = format!("{:?}", crate::filekind::classify(path)).to_lowercase();
            new_blobs += put.execute(params![hash, kind])?;
        }
    }

    tx.commit()?;
    Ok(SyncStats {
        index_reread,
        tracked,
        tracked_changed,
        overlay: overlay.len(),
        new_blobs,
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
