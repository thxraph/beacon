use super::Store;
use anyhow::Result;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneStats {
    pub worktrees: usize,
    pub blobs: usize,
}

/// Removes worktrees whose root folder is gone (and repos left without worktrees), then every
/// blob no view row references, with all that was derived from it. One transaction, no vacuum.
pub fn prune(store: &mut Store) -> Result<PruneStats> {
    let tx = store.conn.transaction()?;

    let gone: Vec<i64> = tx
        .prepare("SELECT id, root FROM worktree")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(_, root)| !Path::new(root).is_dir())
        .map(|(id, _)| id)
        .collect();
    {
        let mut views = tx.prepare("DELETE FROM view WHERE worktree_id = ?1")?;
        let mut left_out = tx.prepare("DELETE FROM left_out WHERE worktree_id = ?1")?;
        let mut worktree = tx.prepare("DELETE FROM worktree WHERE id = ?1")?;
        for id in &gone {
            views.execute([id])?;
            left_out.execute([id])?;
            worktree.execute([id])?;
        }
    }
    tx.execute(
        "DELETE FROM repo WHERE NOT EXISTS (SELECT 1 FROM worktree w WHERE w.repo_id = repo.id)",
        [],
    )?;

    let dead: Vec<i64> = tx
        .prepare(
            "SELECT id FROM blob b WHERE NOT EXISTS (SELECT 1 FROM view v WHERE v.hash = b.hash)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    {
        // The full-text rowid is the blob id (see `index::write`).
        let statements = [
            "DELETE FROM symbol WHERE blob_id = ?1",
            "DELETE FROM import_edge WHERE blob_id = ?1",
            "DELETE FROM uses WHERE blob_id = ?1",
            "DELETE FROM doc_section WHERE blob_id = ?1",
            "DELETE FROM text_fts WHERE rowid = ?1",
            "DELETE FROM blob WHERE id = ?1",
        ];
        let mut prepared = statements
            .iter()
            .map(|sql| tx.prepare(sql))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in &dead {
            for stmt in &mut prepared {
                stmt.execute([id])?;
            }
        }
    }

    tx.commit()?;
    if !gone.is_empty() || !dead.is_empty() {
        store.changed(true);
    }
    Ok(PruneStats {
        worktrees: gone.len(),
        blobs: dead.len(),
    })
}

/// Removes one worktree's view, its left-out folders and its row (and its repo's row when it
/// was the last worktree), and drops what the store keeps in memory for it. Its blobs stay
/// until the next prune. Returns whether the worktree was synced.
pub fn drop_worktree(store: &mut Store, root: &str) -> Result<bool> {
    let Some(id) = store.worktree_id(root)? else {
        return Ok(false);
    };
    let tx = store.conn.transaction()?;
    tx.execute("DELETE FROM view WHERE worktree_id = ?1", [id])?;
    tx.execute("DELETE FROM left_out WHERE worktree_id = ?1", [id])?;
    tx.execute("DELETE FROM worktree WHERE id = ?1", [id])?;
    tx.execute(
        "DELETE FROM repo WHERE NOT EXISTS (SELECT 1 FROM worktree w WHERE w.repo_id = repo.id)",
        [],
    )?;
    tx.commit()?;
    // A new worktree row can be given this id again; nothing of the old one may answer for it.
    store.proofs.remove(&id);
    store.files.get_mut().remove(&id);
    store.changed(false);
    Ok(true)
}
