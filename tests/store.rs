mod common;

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
    git::overlay_with(c, &|_| false, &HashMap::new(), &HashMap::new(), None)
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
    let s = store::sync_except(&mut store, &c, &never, true).unwrap();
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
    let c = git::discover(&repo).unwrap();
    let mut store = open_store(&dir);
    assert_eq!(store::sync(&mut store, &c).unwrap().files_read, 50);
    let second = store::sync(&mut store, &c).unwrap();
    assert_eq!((second.files_read, second.overlay), (0, 50));

    write(&repo, "new/f7.txt", "edited, and longer\n");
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

/// Run with `cargo test --release --test store -- --ignored --nocapture`.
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
    store::sync_except(store, c, &|_| false, false).unwrap()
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
    let s = store::sync_except(&mut store, &c, &|p| p == "never.txt", false).unwrap();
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
