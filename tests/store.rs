use beacon::git::{self, Checkout, Hash};
use beacon::store::{self, Store};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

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
    let dir = std::env::temp_dir().join(format!("beacon-store-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

fn open_store(dir: &Path) -> Store {
    Store::open(&dir.join("home/index.db")).unwrap()
}

fn effective(store: &Store, c: &Checkout) -> BTreeMap<String, Hash> {
    let id = store.worktree_id(&c.root).unwrap().unwrap();
    store::effective(store, id).unwrap().into_iter().collect()
}

fn overlay(c: &Checkout) -> BTreeMap<String, Option<Hash>> {
    git::overlay(c).unwrap().into_iter().collect()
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
    assert_eq!(store::pending(&store).unwrap(), 3);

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

    let blob = git::read_blob(&linked, &hash_object(&repo, "src/c.rs")).unwrap();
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
