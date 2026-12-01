//! `store::prune` against throwaway git repos.

use crate::common;

use beacon::git::{self, Checkout};
use beacon::store::{self, PruneStats, Store};
use common::{git, open_store, write};
use std::path::{Path, PathBuf};

/// A fresh folder holding `repo/` with `files` committed.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("prune", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

fn refresh(store: &mut Store, c: &Checkout) {
    store::sync(store, c).unwrap();
    beacon::index::index_worktree(store, c).unwrap();
}

fn count(dir: &Path, sql: &str) -> i64 {
    let db = rusqlite::Connection::open(dir.join("home/index.db")).unwrap();
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The blob id of `path`'s content as git hashes it in `root`, if the store has it.
fn blob_id(store: &Store, root: &Path, path: &str) -> Option<i64> {
    let ids = store::blobs_with_prefix(store, &git(root, &["hash-object", path])).unwrap();
    assert!(ids.len() <= 1);
    ids.first().copied()
}

fn found(store: &Store, word: &str) -> usize {
    store::blobs_containing(store, &[word.to_string()])
        .unwrap()
        .len()
}

/// The names of the symbols the store gives for the blob `id`, from memory when it keeps them.
fn names(store: &Store, id: i64) -> Vec<String> {
    let by_blob = store::symbols_by_blob(store, &[id]).unwrap();
    let list = by_blob.get(&id).map_or(&[][..], |s| &s[..]);
    list.iter().map(|(_, _, s)| s.name.clone()).collect()
}

/// Decision 0024 (2026-11-30): a prune takes out of memory the symbols of the blobs it
/// removed, and only those; a new blob given a removed blob's id gets its own symbols.
#[test]
fn a_prune_drops_only_the_removed_blobs_symbols_from_memory() {
    let (dir, repo) = setup("memory", &[("src/a.ts", "export function alpha() {}\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    refresh(&mut store, &c);
    // Added after the first sync, so its blob is the newest and its id is given again.
    write(&repo, "src/h.ts", "export function hotel() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "h"]);
    refresh(&mut store, &c);
    let a = blob_id(&store, &repo, "src/a.ts").unwrap();
    let h = blob_id(&store, &repo, "src/h.ts").unwrap();
    assert_eq!(names(&store, a), ["alpha"]);
    assert_eq!(names(&store, h), ["hotel"]);

    git(&repo, &["rm", "-q", "src/h.ts"]);
    git(&repo, &["commit", "-q", "-m", "rm"]);
    refresh(&mut store, &c);
    assert_eq!(store::prune(&mut store).unwrap().blobs, 1);
    // `a`'s symbols are still in memory: with their rows deleted behind the store, they are
    // still given.
    let db = rusqlite::Connection::open(dir.join("home/index.db")).unwrap();
    db.execute("DELETE FROM symbol WHERE blob_id = ?1", [a])
        .unwrap();
    assert_eq!(names(&store, a), ["alpha"]);
    assert!(names(&store, h).is_empty());

    write(&repo, "src/i.ts", "export function india() {}\n");
    refresh(&mut store, &c);
    assert_eq!(blob_id(&store, &repo, "src/i.ts"), Some(h));
    assert_eq!(names(&store, h), ["india"]);
}

/// Decision 0024 (2026-11-30): a prune takes out of memory the test code of the blobs it
/// removed; a new blob given a removed blob's id does not inherit it.
#[test]
fn a_prune_drops_the_removed_blobs_test_code_from_memory() {
    let (dir, repo) = setup("tests-memory", &[("src/a.rs", "pub fn alpha() {}\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    refresh(&mut store, &c);
    // Added after the first sync, so its blob is the newest and its id is given again.
    write(
        &repo,
        "src/h.rs",
        "pub fn hotel() {}\n\n#[cfg(test)]\nmod checks {\n    #[test]\n    fn one() {}\n}\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "h"]);
    refresh(&mut store, &c);
    let h = blob_id(&store, &repo, "src/h.rs").unwrap();
    assert!(!store::test_ranges(&store, h).unwrap().ranges.is_empty());

    git(&repo, &["rm", "-q", "src/h.rs"]);
    git(&repo, &["commit", "-q", "-m", "rm"]);
    refresh(&mut store, &c);
    assert_eq!(store::prune(&mut store).unwrap().blobs, 1);

    write(&repo, "src/i.rs", "pub fn india() {}\n");
    refresh(&mut store, &c);
    assert_eq!(blob_id(&store, &repo, "src/i.rs"), Some(h));
    let t = store::test_ranges(&store, h).unwrap();
    assert!(!t.whole && t.ranges.is_empty(), "{t:?}");
}

#[test]
fn a_deleted_worktree_and_its_own_blobs_go() {
    let (dir, repo) = setup(
        "worktree",
        &[("src/shared.ts", "export function shared() {}\n")],
    );
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    write(&wt2, "src/own.ts", "export function onlyMine() {}\n");
    git(&wt2, &["add", "."]);
    git(&wt2, &["commit", "-q", "-m", "two"]);

    let main = git::discover(&repo).unwrap();
    let linked = git::discover(&wt2).unwrap();
    let mut store = open_store(&dir);
    refresh(&mut store, &main);
    refresh(&mut store, &linked);
    let own = blob_id(&store, &wt2, "src/own.ts").unwrap();
    let shared = blob_id(&store, &repo, "src/shared.ts").unwrap();
    assert_eq!(store::prune(&mut store).unwrap(), PruneStats::default());

    std::fs::remove_dir_all(&wt2).unwrap();
    let p = store::prune(&mut store).unwrap();
    assert_eq!((p.worktrees, p.blobs), (1, 1));
    assert_eq!(store.worktree_id(&linked.root).unwrap(), None);
    assert!(store.worktree_id(&main.root).unwrap().is_some());
    assert!(store::symbols_of(&store, own).unwrap().is_empty());
    assert_eq!(store::symbols_of(&store, shared).unwrap()[0].name, "shared");
    assert_eq!(found(&store, "onlyMine"), 0);
    assert_eq!(found(&store, "shared"), 1);
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM repo"), 1);

    assert_eq!(store::prune(&mut store).unwrap(), PruneStats::default());
}

#[test]
fn a_commit_drops_the_old_content() {
    let (dir, repo) = setup(
        "commit",
        &[
            (
                "src/a.ts",
                "import { x } from \"./oldmod\";\nexport function oldName() {}\n",
            ),
            ("docs/a.md", "# Oldheading\n\ntext\n"),
        ],
    );
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    refresh(&mut store, &c);
    let old_ts = blob_id(&store, &repo, "src/a.ts").unwrap();
    let old_md = blob_id(&store, &repo, "docs/a.md").unwrap();
    assert_eq!(found(&store, "oldName"), 1);
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM import_edge"), 1);
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM doc_section"), 1);

    write(&repo, "src/a.ts", "export function newName() {}\n");
    write(&repo, "docs/a.md", "# Newheading\n\ntext\n");
    git(&repo, &["commit", "-q", "-am", "two"]);
    refresh(&mut store, &c);
    // Both Markdown contents hold "text" until the old one is pruned.
    assert_eq!(found(&store, "text"), 2);
    let p = store::prune(&mut store).unwrap();
    assert_eq!((p.worktrees, p.blobs), (0, 2));

    for id in [old_ts, old_md] {
        let gone = format!("SELECT COUNT(*) FROM blob WHERE id = {id}");
        assert_eq!(count(&dir, &gone), 0);
        assert!(store::symbols_of(&store, id).unwrap().is_empty());
        assert!(store::sections_of(&store, id).unwrap().is_empty());
    }
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM import_edge"), 0);
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM doc_section"), 1);
    assert_eq!(found(&store, "oldName"), 0);
    assert_eq!(found(&store, "Oldheading"), 0);
    assert_eq!(found(&store, "newName"), 1);
    assert_eq!(found(&store, "Newheading"), 1);
    assert_eq!(found(&store, "text"), 1);
    assert_eq!(store::prune(&mut store).unwrap(), PruneStats::default());
}

#[test]
fn an_overlay_blob_stays_until_the_file_is_reverted() {
    let (dir, repo) = setup("overlay", &[("src/a.ts", "export function one() {}\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    refresh(&mut store, &c);

    write(&repo, "src/a.ts", "export function edited() {}\n");
    refresh(&mut store, &c);
    let edited = blob_id(&store, &repo, "src/a.ts").unwrap();
    assert_eq!(store::prune(&mut store).unwrap(), PruneStats::default());
    assert_eq!(store::symbols_of(&store, edited).unwrap()[0].name, "edited");

    git(&repo, &["checkout", "--", "src/a.ts"]);
    refresh(&mut store, &c);
    let p = store::prune(&mut store).unwrap();
    assert_eq!((p.worktrees, p.blobs), (0, 1));
    assert!(store::symbols_of(&store, edited).unwrap().is_empty());
    assert_eq!(found(&store, "edited"), 0);
    assert_eq!(found(&store, "one"), 1);
}

#[test]
fn a_repo_goes_with_its_last_worktree() {
    let (dir, repo) = setup("repo", &[("a.txt", "a\n")]);
    let (_, other) = setup("repo-other", &[("b.txt", "b\n")]);
    let mut store = open_store(&dir);
    refresh(&mut store, &git::discover(&repo).unwrap());
    refresh(&mut store, &git::discover(&other).unwrap());
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM repo"), 2);

    std::fs::remove_dir_all(&other).unwrap();
    let p = store::prune(&mut store).unwrap();
    assert_eq!((p.worktrees, p.blobs), (1, 1));
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM repo"), 1);
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM worktree"), 1);
    assert_eq!(store::prune(&mut store).unwrap(), PruneStats::default());
}

#[test]
fn a_blob_s_uses_go_with_it() {
    let (dir, repo) = setup(
        "uses",
        &[(
            "src/a.ts",
            "import { x } from './x';\nexport function a() {\n  return x;\n}\n",
        )],
    );
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    refresh(&mut store, &c);
    let old = blob_id(&store, &repo, "src/a.ts").unwrap();
    let held = format!("SELECT COUNT(*) FROM uses WHERE blob_id = {old}");
    assert_eq!(count(&dir, &held), 1);
    write(&repo, "src/a.ts", "export function a() {}\n");
    git(&repo, &["commit", "-q", "-am", "two"]);
    refresh(&mut store, &c);
    assert_eq!(store::prune(&mut store).unwrap().blobs, 1);
    assert_eq!(count(&dir, &held), 0);
    // The new content refers to nothing, so it has no row.
    assert_eq!(count(&dir, "SELECT COUNT(*) FROM uses"), 0);
}
