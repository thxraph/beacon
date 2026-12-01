use crate::common;

use beacon::git::{self, Checkout, Hash};
use beacon::store::{self, Store};
use common::{git, open_store, write};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn hash_object(dir: &Path, file: &str) -> Hash {
    hex(&git(dir, &["hash-object", file]))
}

fn hex(s: &str) -> Hash {
    let mut h = [0u8; 20];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
    }
    h
}

/// A fresh folder holding `repo/` (initialised, with `files` committed) and room for the store.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("store", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

fn effective(store: &Store, c: &Checkout) -> BTreeMap<String, Hash> {
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    store::effective(store, id).unwrap().into_iter().collect()
}

fn overlay(c: &Checkout) -> BTreeMap<String, Option<Hash>> {
    git::overlay_with(
        c,
        &|_| false,
        &|_| false,
        &HashMap::new(),
        &HashMap::new(),
        None,
    )
    .unwrap()
    .files
    .into_iter()
    .map(|(path, hash, _)| (path, hash))
    .collect()
}

fn tracked(c: &Checkout) -> BTreeMap<String, Hash> {
    git::tracked(c).unwrap().into_iter().collect()
}

#[test]
fn two_worktrees_share_repo_and_blobs() {
    let (dir, repo) = setup(
        "two-worktrees",
        &[
            ("a.txt", "same\n"),
            ("b.txt", "same\n"),
            ("src/c.rs", "fn c() {}\n"),
        ],
    );
    let wt2 = dir.join("wt2");
    git(&repo, &["worktree", "add", "-q", wt2.to_str().unwrap()]);
    write(&wt2, "new.md", "only in wt2\n");

    let main = git::discover(&repo.join("src")).unwrap();
    let linked = git::discover(&wt2).unwrap();
    assert_eq!(main.common_dir, linked.common_dir);
    assert_ne!(main.root, linked.root);
    assert!(!main.root.contains('\\') && !main.root.starts_with("//?"));

    let mut store = open_store(&dir);
    let first = store::sync(&mut store, &main).unwrap();
    let second = store::sync(&mut store, &linked).unwrap();
    assert_eq!(first.tracked, 3);
    assert_eq!(first.new_blobs, 2);
    assert_eq!(second.overlay, 1);
    assert_eq!(second.new_blobs, 1);

    // Both worktrees point at one repo row.
    let db = rusqlite::Connection::open(dir.join("home/index.db")).unwrap();
    let repos: i64 = db
        .query_row("SELECT COUNT(*) FROM repo", [], |r| r.get(0))
        .unwrap();
    let worktrees: i64 = db
        .query_row("SELECT COUNT(DISTINCT repo_id) FROM worktree", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!((repos, worktrees), (1, 1));
    let pending: i64 = db
        .query_row("SELECT COUNT(*) FROM blob WHERE state = 0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(pending, 3);

    let blob = git::SharedReader::open(&linked)
        .unwrap()
        .reader()
        .blob(&hash_object(&repo, "src/c.rs"))
        .unwrap();
    assert_eq!(blob, b"fn c() {}\n");
}

#[test]
fn edited_file_goes_to_overlay() {
    let (dir, repo) = setup("edit", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    let before = tracked(&c)["a.txt"];

    write(&repo, "a.txt", "one changed\n");
    let stats = store::sync(&mut store, &c).unwrap();
    let want = hash_object(&repo, "a.txt");
    assert_eq!(
        overlay(&c),
        BTreeMap::from([("a.txt".to_string(), Some(want))])
    );
    assert_eq!(tracked(&c)["a.txt"], before);
    assert!(!stats.index_reread);
    assert_eq!((stats.overlay, stats.new_blobs), (1, 1));
    assert_eq!(effective(&store, &c)["a.txt"], want);
}

#[test]
fn untracked_ignored_and_deleted() {
    let (dir, repo) = setup(
        "untracked",
        &[
            (".gitignore", "ignored.txt\nbuild/\n"),
            ("gone.txt", "bye\n"),
            ("kept.txt", "hi\n"),
        ],
    );
    write(&repo, "notes/new.txt", "fresh\n");
    write(&repo, "ignored.txt", "secret\n");
    write(&repo, "build/out.txt", "artifact\n");
    std::fs::remove_file(repo.join("gone.txt")).unwrap();

    let c = git::discover(&repo).unwrap();
    assert_eq!(
        overlay(&c),
        BTreeMap::from([
            ("gone.txt".to_string(), None),
            (
                "notes/new.txt".to_string(),
                Some(hash_object(&repo, "notes/new.txt"))
            ),
        ])
    );
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    let files: Vec<String> = effective(&store, &c).into_keys().collect();
    assert_eq!(files, [".gitignore", "kept.txt", "notes/new.txt"]);
}

#[test]
fn crlf_only_change_is_not_in_overlay() {
    let (_dir, repo) = setup(
        "crlf",
        &[
            (".gitattributes", "* text=auto eol=lf\n"),
            ("a.txt", "alpha\nbeta\ngamma\n"),
        ],
    );
    let c = git::discover(&repo).unwrap();
    write(&repo, "a.txt", "alpha\r\nbeta\r\ngamma\r\n");
    assert_eq!(overlay(&c), BTreeMap::new());

    write(&repo, "a.txt", "alpha\r\nBETA\r\ngamma\r\n");
    let want = hash_object(&repo, "a.txt");
    // git hashes the LF-normalised content.
    let lf = gix::objs::compute_hash(
        gix::hash::Kind::Sha1,
        gix::objs::Kind::Blob,
        b"alpha
BETA
gamma
",
    )
    .unwrap();
    assert_eq!(&want[..], lf.as_bytes());
    assert_eq!(
        overlay(&c),
        BTreeMap::from([("a.txt".to_string(), Some(want))])
    );
}

#[test]
fn commit_rereads_index_once() {
    let (dir, repo) = setup("commit", &[("a.txt", "one\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert!(store::sync(&mut store, &c).unwrap().index_reread);

    write(&repo, "b.txt", "two\n");
    git(&repo, &["add", "b.txt"]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    let s = store::sync(&mut store, &c).unwrap();
    assert!(s.index_reread);
    assert_eq!((s.tracked, s.tracked_changed, s.overlay), (2, 1, 0));
    assert_eq!(
        effective(&store, &c).get("b.txt"),
        Some(&hash_object(&repo, "b.txt"))
    );
    assert!(!store::sync(&mut store, &c).unwrap().index_reread);
}

/// Every file under `dir` with its size and modification time.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            // Not `DirEntry::metadata`: on Windows it can report stale folder times.
            let meta = std::fs::metadata(e.path()).unwrap();
            if meta.is_dir() {
                stack.push(e.path());
            }
            out.insert(e.path(), (meta.len(), meta.modified().unwrap()));
        }
    }
    out
}

#[test]
fn sync_never_writes_into_the_repo() {
    let (dir, repo) = setup("readonly", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    // Make the index's stat info for a.txt stale without changing its content.
    let file = std::fs::File::options()
        .write(true)
        .open(repo.join("a.txt"))
        .unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(file);

    let c = git::discover(&repo).unwrap();
    let before = snapshot(&repo.join(".git"));
    let mut store = open_store(&dir);
    let s = store::sync(&mut store, &c).unwrap();
    assert_eq!(s.overlay, 0);
    store::sync(&mut store, &c).unwrap();
    assert_eq!(snapshot(&repo.join(".git")), before);
}

#[test]
fn five_thousand_files_cold_and_warm() {
    let (dir, repo) = setup("big", &[("seed.txt", "seed\n")]);
    for i in 0..5000 {
        write(
            &repo,
            &format!("d{}/f{i}.txt", i % 50),
            &format!("file {i}\n"),
        );
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "big"]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);

    let t = std::time::Instant::now();
    let cold = store::sync(&mut store, &c).unwrap();
    let cold_ms = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    let warm = store::sync(&mut store, &c).unwrap();
    let warm_ms = t.elapsed().as_millis();
    println!("5001-file sync: cold {cold_ms} ms, warm {warm_ms} ms");
    assert_eq!((cold.tracked, cold.new_blobs), (5001, 5001));
    assert!(!warm.index_reread && warm.new_blobs == 0);
    let distinct: HashSet<Hash> = effective(&store, &c).into_values().collect();
    assert_eq!(distinct.len(), 5001);
}

/// A database written by another schema version is emptied and rebuilt on open, full-text
/// table included (dropping it also drops its shadow tables).
#[test]
fn another_schema_version_is_rebuilt() {
    let (dir, repo) = setup(
        "rebuild",
        &[(
            "a.ts",
            "export const a = 1;
",
        )],
    );
    let c = git::discover(&repo).unwrap();
    {
        let mut store = open_store(&dir);
        store::sync(&mut store, &c).unwrap();
        assert!(store.worktree_id(&c.root).unwrap().is_some());
    }
    let conn = rusqlite::Connection::open(dir.join("home/index.db")).unwrap();
    conn.pragma_update(None, "user_version", 999).unwrap();
    drop(conn);
    let mut store = open_store(&dir);
    assert!(store.worktree_id(&c.root).unwrap().is_none());
    store::sync(&mut store, &c).unwrap();
    assert!(store.worktree_id(&c.root).unwrap().is_some());
}

#[test]
fn an_index_without_the_uses_table_is_rebuilt() {
    let (dir, repo) = setup(
        "rebuild-uses",
        &[(
            "a.ts",
            "export const a = 1;
",
        )],
    );
    let c = git::discover(&repo).unwrap();
    {
        let mut store = open_store(&dir);
        store::sync(&mut store, &c).unwrap();
    }
    // The index as schema version 5 left it: no `uses` table.
    let path = dir.join("home/index.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("DROP TABLE uses;").unwrap();
    conn.pragma_update(None, "user_version", 5).unwrap();
    drop(conn);
    let store = open_store(&dir);
    assert!(store.worktree_id(&c.root).unwrap().is_none());
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'uses'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1);
}

#[test]
fn a_schema_version_rebuild_gives_the_old_tables_space_back() {
    let (dir, repo) = setup(
        "rebuild-size",
        &[(
            "a.ts",
            "export const a = 1;
",
        )],
    );
    let c = git::discover(&repo).unwrap();
    {
        let mut store = open_store(&dir);
        store::sync(&mut store, &c).unwrap();
    }
    let path = dir.join("home/index.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE big(x); INSERT INTO big VALUES (zeroblob(2000000));")
        .unwrap();
    conn.pragma_update(None, "user_version", 999).unwrap();
    drop(conn);
    drop(open_store(&dir));
    let conn = rusqlite::Connection::open(&path).unwrap();
    let free: i64 = conn
        .query_row("PRAGMA freelist_count", [], |r| r.get(0))
        .unwrap();
    assert!(free < 20, "{free} free pages left");
    assert!(std::fs::metadata(&path).unwrap().len() < 500_000);
}

/// Decision 0067: an index whose format of one language differs from this build's (as one
/// written before that language's number was raised) has that language's contents cleared at
/// open, and the next indexing indexes them alone again; the others keep their rows.
#[test]
fn a_changed_language_format_reindexes_that_language_alone() {
    let (dir, repo) = setup(
        "lang-format",
        &[
            ("a.ts", "export function alpha() {}\n"),
            ("b.rs", "pub fn beta() {}\n"),
            ("c.md", "# Gamma\n"),
        ],
    );
    let c = git::discover(&repo).unwrap();
    {
        let mut store = open_store(&dir);
        store::sync(&mut store, &c).unwrap();
        let i = beacon::index::index_worktree(&mut store, &c).unwrap();
        assert_eq!(i.indexed, 3);
    }
    let conn = rusqlite::Connection::open(dir.join("home/index.db")).unwrap();
    conn.execute(
        "UPDATE lang_format SET format = format - 1 WHERE lang = 'Rust'",
        [],
    )
    .unwrap();
    drop(conn);
    let mut store = open_store(&dir);
    let wt = store.worktree_id(&c.root).unwrap().unwrap();
    let files = store::files(&store, wt).unwrap();
    let indexed: Vec<(&str, bool)> = files.iter().map(|f| (f.path.as_str(), f.indexed)).collect();
    assert_eq!(indexed, [("a.ts", true), ("b.rs", false), ("c.md", true)]);
    assert!(store::symbols_named(&store, "beta").unwrap().is_empty());
    assert_eq!(store::symbols_named(&store, "alpha").unwrap().len(), 1);
    let i = beacon::index::index_worktree(&mut store, &c).unwrap();
    assert_eq!((i.indexed, i.symbols), (1, 1));
    assert_eq!(store::symbols_named(&store, "beta").unwrap().len(), 1);
    drop(store);
    let mut store = open_store(&dir);
    let i = beacon::index::index_worktree(&mut store, &c).unwrap();
    assert_eq!(i.indexed, 0);
}

/// Writes `n` small files `<folder>/f<i>.txt`.
fn write_many(root: &Path, folder: &str, n: usize) {
    std::fs::create_dir_all(root.join(folder)).unwrap();
    for i in 0..n {
        std::fs::write(
            root.join(format!("{folder}/f{i}.txt")),
            format!("{folder} {i}\n"),
        )
        .unwrap();
    }
}

/// How many paths of the effective view start with `prefix`.
fn under(store: &Store, c: &Checkout, prefix: &str) -> usize {
    effective(store, c)
        .keys()
        .filter(|p| p.starts_with(prefix))
        .count()
}

#[test]
fn a_large_untracked_folder_is_left_out() {
    let (dir, repo) = setup("left-out", &[("a.txt", "a\n"), ("src/b.txt", "b\n")]);
    write_many(&repo, "big", 600);
    write_many(&repo, "small", 20);
    write(&repo, "src/loose.txt", "loose\n");
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let s = store::sync(&mut store, &c).unwrap();
    assert_eq!(s.left_out, ["big"]);
    assert_eq!(s.files_read, 21);
    assert_eq!(under(&store, &c, "big/"), 0);
    assert_eq!(under(&store, &c, "small/"), 20);
    assert!(effective(&store, &c).contains_key("src/loose.txt"));
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    assert_eq!(store::worktree_info(&store, id).unwrap().left_out, ["big"]);
}

/// Decision 0023 (2026-11-24): an untracked folder the profile's `never_index` covers whole is
/// not counted, stored as left out or reported, also when an earlier sync left it out with a
/// proof; a covered folder inside one that is counted does not count towards its 500.
#[test]
fn a_folder_never_index_covers_is_not_counted_or_left_out() {
    let (dir, repo) = setup("never-covers", &[("a.txt", "a\n")]);
    write_many(&repo, "big", 600);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().left_out, ["big"]);
    let never = |p: &str| p.starts_with("big/");
    let covered = |f: &str| f == "big";
    beacon::trace::begin();
    let s = store::sync_except(&mut store, &c, &never, &covered, true).unwrap();
    let line = beacon::trace::end().unwrap();
    assert!(s.left_out.is_empty(), "{:?}", s.left_out);
    // Neither counted nor rechecked with its proof.
    assert_eq!(
        (traced(&line, "count_dirs"), traced(&line, "rechecked")),
        (0, 0),
        "{line}"
    );
    assert_eq!(under(&store, &c, "big/"), 0);
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    assert!(
        store::worktree_info(&store, id)
            .unwrap()
            .left_out
            .is_empty()
    );
    // Uncovered again, the folder is counted and left out as before.
    let s = store::sync_except(&mut store, &c, &|_| false, &|_| false, true).unwrap();
    assert_eq!(s.left_out, ["big"]);

    let (dir, repo) = setup("never-covers-inside", &[("a.txt", "a\n")]);
    write_many(&repo, "copies/a", 600);
    write_many(&repo, "copies/b", 10);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let never = |p: &str| p.starts_with("copies/a/");
    let s = store::sync_except(&mut store, &c, &never, &|f| f == "copies/a", true).unwrap();
    assert!(s.left_out.is_empty(), "{:?}", s.left_out);
    assert_eq!(under(&store, &c, "copies/a/"), 0);
    assert_eq!(under(&store, &c, "copies/b/"), 10);
}

#[test]
fn the_limit_is_500_files() {
    let (dir, repo) = setup("limit", &[("a.txt", "a\n")]);
    write_many(&repo, "at500", 500);
    write_many(&repo, "at501", 501);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let s = store::sync(&mut store, &c).unwrap();
    assert_eq!(s.left_out, ["at501"]);
    assert_eq!(under(&store, &c, "at500/"), 500);
    assert_eq!(under(&store, &c, "at501/"), 0);
}

#[test]
fn ignored_files_do_not_count() {
    let (dir, repo) = setup("ignored-count", &[(".gitignore", "*.log\n")]);
    write_many(&repo, "logs", 400);
    for i in 0..300 {
        write(&repo, &format!("logs/run{i}.log"), "noise\n");
    }
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let s = store::sync(&mut store, &c).unwrap();
    assert!(s.left_out.is_empty());
    assert_eq!(under(&store, &c, "logs/"), 400);
}

#[test]
fn a_nested_untracked_folder_is_left_out_as_one() {
    let (dir, repo) = setup("nested", &[("a.txt", "a\n")]);
    for j in 0..30 {
        write_many(&repo, &format!("copies/s{j}"), 30);
    }
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let s = store::sync(&mut store, &c).unwrap();
    assert_eq!(s.left_out, ["copies"]);
    assert_eq!(under(&store, &c, "copies/"), 0);
}

/// Once a folder holds a tracked file it is no longer one untracked folder: each of its
/// sub-folders without a tracked file is counted on its own, and the untracked files directly
/// in it are kept like any file beside a tracked one.
#[test]
fn a_tracked_file_splits_a_left_out_folder() {
    let (dir, repo) = setup("split", &[("a.txt", "a\n")]);
    write_many(&repo, "big/many", 600);
    write_many(&repo, "big/few", 10);
    write(&repo, "big/x.txt", "x\n");
    write(&repo, "big/y.txt", "y\n");
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().left_out, ["big"]);

    git(&repo, &["add", "big/x.txt"]);
    let s = store::sync(&mut store, &c).unwrap();
    assert_eq!(s.left_out, ["big/many"]);
    assert_eq!(under(&store, &c, "big/many/"), 0);
    assert_eq!(under(&store, &c, "big/few/"), 10);
    let view = effective(&store, &c);
    assert!(view.contains_key("big/x.txt") && view.contains_key("big/y.txt"));
}

#[test]
fn a_folder_back_under_the_limit_comes_back() {
    let (dir, repo) = setup("back", &[("a.txt", "a\n")]);
    write_many(&repo, "big", 600);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().left_out, ["big"]);
    for i in 499..600 {
        std::fs::remove_file(repo.join(format!("big/f{i}.txt"))).unwrap();
    }
    let s = store::sync(&mut store, &c).unwrap();
    assert!(s.left_out.is_empty());
    assert_eq!(under(&store, &c, "big/"), 499);
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    assert!(
        store::worktree_info(&store, id)
            .unwrap()
            .left_out
            .is_empty()
    );
}

#[test]
fn never_index_files_are_not_read_by_the_sync() {
    let (dir, repo) = setup("never", &[("a.txt", "a\n"), ("keys.pem", "old key\n")]);
    write(&repo, "secret.env", "TOKEN=1\n");
    write(&repo, "keys.pem", "new key\n");
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let never = |p: &str| p.ends_with(".env") || p.ends_with(".pem");
    let s = store::sync_except(&mut store, &c, &never, &|_| false, true).unwrap();
    assert_eq!((s.files_read, s.overlay), (0, 0));
    let view = effective(&store, &c);
    assert!(!view.contains_key("secret.env"));
    // The tracked file keeps its index row; its edit is not seen.
    assert_eq!(view["keys.pem"], tracked(&c)["keys.pem"]);
}

#[test]
fn unchanged_overlay_files_are_not_read_again() {
    let (dir, repo) = setup("reuse", &[("a.txt", "a\n")]);
    write_many(&repo, "new", 50);
    // Past the racy window: a stat from it is not kept, so its file is hashed again (Y4).
    for i in 0..50 {
        age(&repo, &format!("new/f{i}.txt"), 10);
    }
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().files_read, 50);
    let second = store::sync(&mut store, &c).unwrap();
    assert_eq!((second.files_read, second.overlay), (0, 50));

    write_aged(&repo, "new/f7.txt", "edited, and longer\n", 5);
    let third = store::sync(&mut store, &c).unwrap();
    assert_eq!((third.files_read, third.new_blobs), (1, 1));
    assert_eq!(
        effective(&store, &c)["new/f7.txt"],
        hash_object(&repo, "new/f7.txt")
    );
    std::fs::remove_file(repo.join("new/f8.txt")).unwrap();
    let fourth = store::sync(&mut store, &c).unwrap();
    assert_eq!((fourth.files_read, fourth.overlay), (0, 49));
}

/// Writes `content` to `path` in `repo`, its modification time set to `secs` seconds ago
/// (outside the sync's racy window when more than 2).
fn write_aged(repo: &Path, path: &str, content: &str, secs: u64) {
    write(repo, path, content);
    age(repo, path, secs);
}

/// Sets the modification time of `path` in `repo` to `secs` seconds ago.
fn age(repo: &Path, path: &str, secs: u64) {
    std::fs::File::options()
        .write(true)
        .open(repo.join(path))
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

/// The size and modification time sync kept with the overlay row of `path`.
fn kept_stat(store: &Store, c: &Checkout, path: &str) -> Option<git::Stat> {
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    store::overlay_stat(store, id, path).unwrap()
}

/// `path`'s size and modification time on disk.
fn stat_now(repo: &Path, path: &str) -> Option<git::Stat> {
    git::file_stat(&repo.join(path))
}

/// Third look Y1: a modified tracked file rewritten with the same size and modification time
/// takes the blob id git's status computed, not the hash kept with the unchanged stat.
#[test]
fn a_same_stat_rewrite_of_a_modified_tracked_file_is_seen() {
    let (dir, repo) = setup("same-stat", &[("a.txt", "one\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    write_aged(&repo, "a.txt", "AAAA\n", 60);
    store::sync(&mut store, &c).unwrap();
    assert_eq!(effective(&store, &c)["a.txt"], hash_object(&repo, "a.txt"));
    let mtime = std::fs::metadata(repo.join("a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    write(&repo, "a.txt", "BBBB\n");
    std::fs::File::options()
        .write(true)
        .open(repo.join("a.txt"))
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let s = store::sync(&mut store, &c).unwrap();
    assert!(s.changed, "{s:?}");
    assert_eq!(effective(&store, &c)["a.txt"], hash_object(&repo, "a.txt"));
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Third look Y1, Y2: a modified tracked file edited again is seen, and neither edit makes the
/// sync read the file: git's status already hashed it. Unchanged, it is not read either.
#[test]
fn a_modified_tracked_file_takes_the_hash_of_git_status() {
    let (dir, repo) = setup("modified-twice", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    write_aged(&repo, "a.txt", "one changed\n", 60);
    let first = store::sync(&mut store, &c).unwrap();
    assert_eq!((first.files_read, first.overlay), (0, 1));
    assert_eq!(effective(&store, &c)["a.txt"], hash_object(&repo, "a.txt"));
    assert_eq!(kept_stat(&store, &c, "a.txt"), stat_now(&repo, "a.txt"));
    let again = store::sync(&mut store, &c).unwrap();
    assert!(!again.changed && again.files_read == 0, "{again:?}");
    write_aged(&repo, "a.txt", "one changed twice\n", 30);
    let second = store::sync(&mut store, &c).unwrap();
    assert!(second.changed && second.files_read == 0, "{second:?}");
    assert_eq!(effective(&store, &c)["a.txt"], hash_object(&repo, "a.txt"));
    assert_eq!(kept_stat(&store, &c, "a.txt"), stat_now(&repo, "a.txt"));
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Third look Y1: a `.gitattributes` rule added while a file is modified changes the blob git
/// would store for it, with no change to the file.
#[test]
fn a_gitattributes_change_while_modified_updates_the_hash() {
    let (dir, repo) = setup("attributes", &[("a.txt", "alpha\nbeta\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    write_aged(&repo, "a.txt", "alpha\r\nBETA\r\n", 60);
    store::sync(&mut store, &c).unwrap();
    let crlf = hash_object(&repo, "a.txt");
    assert_eq!(effective(&store, &c)["a.txt"], crlf);
    write(&repo, ".gitattributes", "* text eol=lf\n");
    store::sync(&mut store, &c).unwrap();
    let lf = hash_object(&repo, "a.txt");
    assert_ne!(lf, crlf);
    assert_eq!(effective(&store, &c)["a.txt"], lf);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Third look Y3: a modified tracked file or an untracked one touched with its content unchanged
/// is no change of the view; its row gets the new stat.
#[test]
fn a_touch_without_a_content_change_is_no_change() {
    let (dir, repo) = setup("touch", &[("a.txt", "one\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    write_aged(&repo, "a.txt", "one changed\n", 60);
    write_aged(&repo, "new.txt", "new\n", 60);
    assert!(store::sync(&mut store, &c).unwrap().changed);
    for path in ["a.txt", "new.txt"] {
        age(&repo, path, 30);
    }
    let s = store::sync(&mut store, &c).unwrap();
    assert!(!s.changed, "{s:?}");
    assert_eq!(s.files_read, 1, "only the untracked file is hashed again");
    for path in ["a.txt", "new.txt"] {
        assert_eq!(kept_stat(&store, &c, path), stat_now(&repo, path), "{path}");
    }
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Third look Y4: a stat whose modification time is within 2 s of the sync's start is not kept
/// (a write in the same tick could hide behind it); a later sync keeps it, which is no change.
#[test]
fn a_stat_from_the_racy_window_is_not_kept() {
    let (dir, repo) = setup("racy", &[("a.txt", "one\n")]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    write(&repo, "a.txt", "one changed\n");
    write(&repo, "new.txt", "new\n");
    store::sync(&mut store, &c).unwrap();
    assert_eq!(kept_stat(&store, &c, "a.txt"), None);
    assert_eq!(kept_stat(&store, &c, "new.txt"), None);
    assert_eq!(effective(&store, &c)["a.txt"], hash_object(&repo, "a.txt"));
    for path in ["a.txt", "new.txt"] {
        age(&repo, path, 10);
    }
    let s = store::sync(&mut store, &c).unwrap();
    assert!(!s.changed, "{s:?}");
    for path in ["a.txt", "new.txt"] {
        assert_eq!(kept_stat(&store, &c, path), stat_now(&repo, path), "{path}");
    }
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Run with `cargo test --release --test it store:: -- --ignored --nocapture`.
#[test]
#[ignore]
fn sync_timing_with_a_huge_untracked_folder() {
    let (dir, repo) = setup("huge", &[("seed.txt", "seed\n")]);
    for j in 0..30 {
        write_many(&repo, &format!("src/m{j}"), 10);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "tracked"]);
    for j in 0..100 {
        write_many(&repo, &format!("copies/c{j}"), 200);
    }
    for j in 0..30 {
        write_many(&repo, &format!("work/w{j}"), 10);
    }
    // Past the racy window, so the first sync keeps the stats (Y4).
    std::thread::sleep(Duration::from_secs(3));
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);

    let t = std::time::Instant::now();
    let first = store::sync(&mut store, &c).unwrap();
    let first_ms = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    let second = store::sync(&mut store, &c).unwrap();
    let second_ms = t.elapsed().as_millis();
    println!(
        "301 tracked, 20,000 untracked in one folder, 300 untracked elsewhere: \
         first sync {first_ms} ms, second {second_ms} ms"
    );
    assert_eq!(first.left_out, ["copies"]);
    assert_eq!(
        (first.tracked, first.overlay, first.files_read),
        (301, 300, 300)
    );
    assert_eq!((second.overlay, second.files_read), (300, 0));
}

/// The third look's case (Y2): 10,000 modified tracked 2.4 KB files and one modified 64 MB file.
/// Run with `cargo test --release --test it store:: -- --ignored --nocapture`.
#[test]
#[ignore]
fn sync_timing_with_many_modified_files() {
    let (dir, repo) = setup("modified", &[("seed.txt", "seed\n")]);
    let line = "x".repeat(79) + "\n";
    let body = line.repeat(30);
    for i in 0..10_000 {
        write(&repo, &format!("m{}/f{i}.txt", i % 100), &body);
    }
    let big = line.repeat((64 << 20) / line.len());
    write(&repo, "big.txt", &big);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    for i in 0..10_000 {
        write(
            &repo,
            &format!("m{}/f{i}.txt", i % 100),
            &(body.clone() + "edited\n"),
        );
    }
    write(&repo, "big.txt", &(big.clone() + "edited\n"));
    // Past the racy window, as files an agent edited a while ago are.
    std::thread::sleep(Duration::from_secs(3));
    let mut timed = |what: &str| {
        let t = std::time::Instant::now();
        let s = store::sync(&mut store, &c).unwrap();
        println!(
            "{what}: {} ms (files read {})",
            t.elapsed().as_millis(),
            s.files_read
        );
        s
    };
    assert_eq!(timed("first after editing all").overlay, 10_001);
    for _ in 0..3 {
        timed("steady");
    }
    write(&repo, "m7/f7.txt", &(body.clone() + "edited twice\n"));
    timed("one more file edited");
    write(&repo, "big.txt", &(big + "edited twice\n"));
    timed("the 64 MB file edited");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A trace value of the sync, e.g. `count_dirs`.
fn traced(line: &str, name: &str) -> u32 {
    line.split_whitespace()
        .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
        .unwrap_or_else(|| panic!("{name} not in {line}"))
        .parse()
        .unwrap()
}

/// Syncs with tracing on and returns the sync's trace line.
fn traced_sync(store: &mut Store, c: &Checkout) -> (store::SyncStats, String) {
    beacon::trace::begin();
    let s = store::sync(store, c).unwrap();
    (s, beacon::trace::end().unwrap())
}

/// The count of a large folder stops only at counted files, so a folder whose first part holds
/// only ignored files is walked far before it stops. The next sync checks the stamps of what
/// that count depended on instead of walking the folder again.
#[test]
fn a_left_out_folder_is_not_counted_again_while_unchanged() {
    let (dir, repo) = setup("recheck", &[(".gitignore", "*.log\n")]);
    for d in 0..40 {
        for i in 0..20 {
            write(&repo, &format!("copies/a/d{d}/run{i}.log"), "noise\n");
        }
    }
    write_many(&repo, "copies/b", 600);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let (s, first) = traced_sync(&mut store, &c);
    assert_eq!(s.left_out, ["copies"]);
    assert_eq!(traced(&first, "rechecked"), 0);
    assert!(traced(&first, "count_dirs") > 0, "{first}");
    let (s, second) = traced_sync(&mut store, &c);
    assert_eq!(s.left_out, ["copies"]);
    assert_eq!(traced(&second, "rechecked"), 1);
    assert_eq!(traced(&second, "count_dirs"), 0, "{second}");
    assert!(!s.changed);
}

/// Each change that can make a left-out folder's files stop counting makes the next sync count
/// it again: an edited `.gitignore` inside it, an edited `info/exclude`, a nested repository.
#[test]
fn a_left_out_folder_is_counted_again_after_a_change() {
    let (dir, repo) = setup("recount", &[("a.txt", "a\n")]);
    write(&repo, "big/.gitignore", "*.log\n");
    write_many(&repo, "big/files", 600);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let big = || vec!["big".to_string()];
    let mut sync = || {
        let (s, line) = traced_sync(&mut store, &c);
        (s.left_out, traced(&line, "rechecked"))
    };
    assert_eq!(sync(), (big(), 0));
    assert_eq!(sync(), (big(), 1));

    // f1, f10 to f19 and f100 to f199: 111 files, so 489 are left.
    write(&repo, "big/.gitignore", "*.log\nf1*.txt\n");
    assert_eq!(sync(), (Vec::new(), 0));
    write(&repo, "big/.gitignore", "*.log\n");
    assert_eq!(sync(), (big(), 0));

    write(&repo, ".git/info/exclude", "big/files/f1*.txt\n");
    assert_eq!(sync(), (Vec::new(), 0));
    write(&repo, ".git/info/exclude", "");
    assert_eq!(sync(), (big(), 0));
    assert_eq!(sync(), (big(), 1));

    git(&repo.join("big/files"), &["init", "-q"]);
    assert_eq!(sync(), (Vec::new(), 0));
    drop(sync);
    assert_eq!(under(&store, &c, "big/"), 1);
}

/// When the files that put a folder over the limit stop counting (here a new ignore rule), the
/// folder is counted again.
#[test]
fn a_recheck_that_fails_counts_the_folder_again() {
    let (dir, repo) = setup("recheck-fails", &[("a.txt", "a\n")]);
    write_many(&repo, "big", 600);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().left_out, ["big"]);
    assert_eq!(store::sync(&mut store, &c).unwrap().left_out, ["big"]);
    // f1, f10 to f19 and f100 to f199: 111 files.
    write(&repo, ".gitignore", "big/f1*.txt\n");
    let (s, line) = traced_sync(&mut store, &c);
    assert!(s.left_out.is_empty(), "{line}");
    assert_eq!(traced(&line, "rechecked"), 0);
    assert_eq!(under(&store, &c, "big/"), 489);
}

/// A sync that finds nothing changed reports it and leaves the view as it was.
#[test]
fn an_unchanged_sync_says_so() {
    let (dir, repo) = setup("unchanged", &[("a.txt", "a\n")]);
    write(&repo, "new.txt", "new\n");
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert!(store::sync(&mut store, &c).unwrap().changed);
    let before = effective(&store, &c);
    assert!(!store::sync(&mut store, &c).unwrap().changed);
    assert_eq!(effective(&store, &c), before);
    write(&repo, "new.txt", "edited\n");
    assert!(store::sync(&mut store, &c).unwrap().changed);
    std::fs::remove_file(repo.join("new.txt")).unwrap();
    assert!(store::sync(&mut store, &c).unwrap().changed);
    assert!(!effective(&store, &c).contains_key("new.txt"));
    git(&repo, &["rm", "-q", "a.txt"]);
    assert!(store::sync(&mut store, &c).unwrap().changed);
    assert!(effective(&store, &c).is_empty());
}

/// An ignored folder inside an untracked folder is not read by the count, as the main walk does
/// not read an ignored folder either.
#[test]
fn the_count_does_not_read_an_ignored_folder() {
    let (dir, repo) = setup("ignored-inside", &[(".gitignore", "node_modules/\n")]);
    for i in 0..3 {
        write(&repo, &format!("m/.x/y/a{i}.json"), "{}\n");
    }
    for d in 0..50 {
        for i in 0..5 {
            write(&repo, &format!("m/node_modules/p{d}/f{i}.js"), "x\n");
        }
    }
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    let (s, line) = traced_sync(&mut store, &c);
    assert!(s.left_out.is_empty());
    assert_eq!(under(&store, &c, "m/"), 3);
    // The worktree root (where gix starts a walk for the pathspec `m`), `m`, `m/.x`, `m/.x/y`.
    assert_eq!(traced(&line, "count_dirs"), 4, "{line}");
}

/// A sync that does not walk for untracked files (decision 0047).
fn skip(store: &mut Store, c: &Checkout) -> store::SyncStats {
    store::sync_except(store, c, &|_| false, &|_| false, false).unwrap()
}

/// Eighth audit W2b: without a walk, the last sync's untracked files are kept while they are
/// regular files, rehashed when changed, and dropped when gone, replaced or newly excluded; a
/// new one is not seen.
#[test]
fn a_sync_without_a_walk_checks_the_kept_untracked_files() {
    let (dir, repo) = setup("kept", &[("a.txt", "a\n")]);
    for f in ["gone.txt", "swap", "edit.txt", "never.txt"] {
        write(&repo, f, "untracked\n");
    }
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().overlay, 4);

    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    std::fs::remove_file(repo.join("swap")).unwrap();
    write(&repo, "swap/inner.txt", "now a folder\n");
    write(&repo, "edit.txt", "untracked, edited\n");
    write(&repo, "new.txt", "new\n");
    let s = store::sync_except(&mut store, &c, &|p| p == "never.txt", &|_| false, false).unwrap();
    assert!(!s.walked && !s.index_reread, "{s:?}");
    assert_eq!(s.files_read, 1);
    let view = effective(&store, &c);
    assert_eq!(
        view.keys().map(String::as_str).collect::<Vec<_>>(),
        ["a.txt", "edit.txt"]
    );
    assert_eq!(view["edit.txt"], hash_object(&repo, "edit.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Eighth audit W2b: a kept file `git add`ed changes the git index, so the sync rereads it and
/// walks; the file is tracked.
#[test]
fn a_kept_file_added_to_the_git_index_becomes_tracked() {
    let (dir, repo) = setup("kept-add", &[("a.txt", "a\n")]);
    write(&repo, "added.txt", "added\n");
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().overlay, 1);
    git(&repo, &["add", "added.txt"]);
    let s = skip(&mut store, &c);
    assert!(s.walked && s.index_reread, "{s:?}");
    assert_eq!((s.tracked, s.overlay), (2, 0));
    assert_eq!(effective(&store, &c)["added.txt"], tracked(&c)["added.txt"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Eighth audit W2b: without a walk, the left-out folders of the last sync stay left out.
#[test]
fn a_sync_without_a_walk_keeps_the_left_out_folders() {
    let (dir, repo) = setup("kept-left-out", &[("a.txt", "a\n")]);
    write_many(&repo, "big", 501);
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().left_out, ["big"]);
    let s = skip(&mut store, &c);
    assert!(!s.walked, "{s:?}");
    assert_eq!(s.left_out, ["big"]);
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    assert_eq!(store::worktree_info(&store, id).unwrap().left_out, ["big"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Eighth audit W2a: a kept file whose stat changed but that cannot be read (locked) keeps its
/// row, so the next sync, walking or not, reads it once it can.
#[cfg(windows)]
#[test]
fn a_kept_file_that_cannot_be_read_keeps_its_row_until_it_can() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, repo) = setup("kept-locked", &[("a.txt", "a\n")]);
    write(&repo, "locked.txt", "one\n");
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    store::sync(&mut store, &c).unwrap();
    let old = effective(&store, &c)["locked.txt"];
    write(&repo, "locked.txt", "two, and longer\n");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(repo.join("locked.txt"))
        .unwrap();
    skip(&mut store, &c);
    assert_eq!(effective(&store, &c).get("locked.txt"), Some(&old));
    drop(lock);
    skip(&mut store, &c);
    assert_eq!(
        effective(&store, &c)["locked.txt"],
        hash_object(&repo, "locked.txt")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A main checkout and a linked worktree `wt` of `repo` on a branch of its own, each synced and
/// indexed: (main, linked).
fn two_worktrees(store: &mut Store, dir: &Path, repo: &Path) -> (Checkout, Checkout) {
    let wt = dir.join("wt");
    git(
        repo,
        &["worktree", "add", "-q", "-b", "wt", wt.to_str().unwrap()],
    );
    let (main, linked) = (git::discover(repo).unwrap(), git::discover(&wt).unwrap());
    for c in [&main, &linked] {
        store::sync(store, c).unwrap();
        beacon::index::index_worktree(store, c).unwrap();
    }
    (main, linked)
}

/// The worktree's file list as the store keeps it.
fn kept_files(store: &Store, c: &Checkout) -> store::SharedFiles {
    store::files_shared(store, store.worktree_id(&c.root).unwrap().unwrap()).unwrap()
}

/// Decision 0058: a sync and indexing after an edit in one worktree make the store read that
/// worktree's file list again, and keep the other worktree's.
#[test]
fn an_edit_in_one_worktree_leaves_the_other_s_file_list_kept() {
    let (dir, repo) = setup("counters-edit", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let (main, linked) = two_worktrees(&mut store, &dir, &repo);
    let (a, b) = (kept_files(&store, &main), kept_files(&store, &linked));
    write(&repo, "src/a.ts", "export const a = 2;\n");
    assert!(store::sync(&mut store, &main).unwrap().changed);
    beacon::index::index_worktree(&mut store, &main).unwrap();
    assert!(std::sync::Arc::ptr_eq(&b, &kept_files(&store, &linked)));
    let now = kept_files(&store, &main);
    assert!(!std::sync::Arc::ptr_eq(&a, &now));
    assert_eq!(now[0].hash, hash_object(&repo, "src/a.ts"));
    assert!(now[0].indexed);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0058: indexing a content changes the file list of every worktree whose view holds
/// it (its `indexed` flag), and of no other.
#[test]
fn indexing_a_content_moves_every_worktree_holding_it() {
    let (dir, repo) = setup("counters-index", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let (main, linked) = two_worktrees(&mut store, &dir, &repo);
    let third = dir.join("third");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "third",
            third.to_str().unwrap(),
        ],
    );
    let third = git::discover(&third).unwrap();
    store::sync(&mut store, &third).unwrap();
    beacon::index::index_worktree(&mut store, &third).unwrap();
    // The same new content in the main checkout and the linked worktree, synced, not indexed.
    let linked_root = PathBuf::from(&linked.root);
    for root in [&repo, &linked_root] {
        write(root, "src/new.ts", "export const shared = 1;\n");
    }
    store::sync(&mut store, &main).unwrap();
    store::sync(&mut store, &linked).unwrap();
    let (b, c) = (kept_files(&store, &linked), kept_files(&store, &third));
    assert!(!b.iter().find(|f| f.path == "src/new.ts").unwrap().indexed);
    beacon::index::index_worktree(&mut store, &main).unwrap();
    let now = kept_files(&store, &linked);
    assert!(!std::sync::Arc::ptr_eq(&b, &now));
    assert!(now.iter().find(|f| f.path == "src/new.ts").unwrap().indexed);
    assert!(std::sync::Arc::ptr_eq(&c, &kept_files(&store, &third)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0058 (audit 18): a prune that removes only contents no view holds changes no
/// worktree's files, so every file list is kept.
#[test]
fn a_prune_of_dead_contents_alone_keeps_every_file_list() {
    let (dir, repo) = setup("counters-prune", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let (main, linked) = two_worktrees(&mut store, &dir, &repo);
    for k in 2..4 {
        write(&repo, "src/a.ts", &format!("export const a = {k};\n"));
        store::sync(&mut store, &main).unwrap();
        beacon::index::index_worktree(&mut store, &main).unwrap();
    }
    let (a, b) = (kept_files(&store, &main), kept_files(&store, &linked));
    let p = store::prune(&mut store).unwrap();
    assert_eq!((p.worktrees, p.blobs), (0, 1));
    assert!(std::sync::Arc::ptr_eq(&a, &kept_files(&store, &main)));
    assert!(std::sync::Arc::ptr_eq(&b, &kept_files(&store, &linked)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0058: a worktree removed (by `drop_worktree` or by a prune once its folder is gone)
/// and made again at the same root, here on another branch, is read afresh: nothing kept for
/// the old one answers for it, whatever id its new row gets.
#[test]
fn a_removed_worktree_made_again_at_the_same_root_starts_fresh() {
    let (dir, repo) = setup("counters-again", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let (_main, linked) = two_worktrees(&mut store, &dir, &repo);
    let wt = PathBuf::from(&linked.root);
    let paths = |store: &Store, c: &Checkout| -> Vec<String> {
        kept_files(store, c)
            .iter()
            .map(|f| f.path.clone())
            .collect()
    };
    assert_eq!(paths(&store, &linked), ["src/a.ts"]);
    for (k, by_prune) in [(1, false), (2, true)] {
        if by_prune {
            std::fs::remove_dir_all(&wt).unwrap();
            git(&repo, &["worktree", "prune"]);
            assert_eq!(store::prune(&mut store).unwrap().worktrees, 1);
        } else {
            assert!(store::drop_worktree(&mut store, &linked.root).unwrap());
            git(
                &repo,
                &["worktree", "remove", "--force", wt.to_str().unwrap()],
            );
        }
        let branch = format!("again{k}");
        git(
            &repo,
            &["worktree", "add", "-q", "-b", &branch, wt.to_str().unwrap()],
        );
        write(&wt, &format!("src/n{k}.ts"), "export const n = 1;\n");
        git(&wt, &["add", "."]);
        git(&wt, &["commit", "-q", "-m", "n"]);
        let again = git::discover(&wt).unwrap();
        assert_eq!(again.root, linked.root);
        store::sync(&mut store, &again).unwrap();
        assert_eq!(
            paths(&store, &again),
            ["src/a.ts".to_string(), format!("src/n{k}.ts")]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
