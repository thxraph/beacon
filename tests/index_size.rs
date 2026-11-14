//! Index file size on a generated corpus. Ignored: run with
//! `cargo test --release --test index_size -- --ignored --nocapture`.

use beacon::git;
use beacon::index;
use beacon::locate::{Query, locate};
use beacon::profile::Repo;
use beacon::store::{self, Store};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A small deterministic generator.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

fn fnv(text: &str, seed: u64) -> u64 {
    let mut h = 0xcbf29ce484222325u64 ^ seed;
    for b in text.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    h
}

const WORDS: &[&str] = &[
    "order", "cart", "invoice", "tenant", "ledger", "payment", "session", "report", "widget",
    "account", "profile", "schedule", "shipment", "catalog", "voucher", "member", "region",
    "budget", "ticket", "channel", "draft", "quote", "stock", "vendor", "policy", "grant", "batch",
    "audit", "badge", "coupon", "review", "metric", "notice", "folder", "upload", "export",
    "import", "filter", "status", "summary",
];

/// The text with about a third of its identifiers renamed, the same way for every identifier of
/// one file and for every file of the same `variant`.
fn vary(text: &str, variant: u64) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.len() >= 4 && fnv(word, variant).is_multiple_of(3) {
            let w = WORDS[(fnv(word, variant + 7) % WORDS.len() as u64) as usize];
            out.push_str(word);
            if word.contains('_') || word.chars().all(|c| !c.is_ascii_uppercase()) {
                out.push('_');
                out.push_str(w);
            } else {
                out.push_str(&w[..1].to_uppercase());
                out.push_str(&w[1..]);
            }
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn sources(dir: &Path, ext: &str, out: &mut Vec<String>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            sources(&p, ext, out);
        } else if p.extension().is_some_and(|e| e == ext) {
            out.push(std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n"));
        }
    }
}

/// About `bytes` of consecutive lines of `lines`, starting at `at` and wrapping around.
fn window(lines: &[&str], at: usize, bytes: usize) -> String {
    let mut out = String::new();
    let mut i = at % lines.len();
    while out.len() < bytes {
        out.push_str(lines[i]);
        out.push('\n');
        i = (i + 1) % lines.len();
    }
    out
}

/// Repetitive markup of about `bytes`, like a generated HTML report.
fn markup(n: usize, bytes: usize) -> String {
    let mut rng = Lcg(n as u64 + 1);
    let mut out = String::from(
        "<!DOCTYPE html>\n<html>\n<head><title>Report</title></head>\n<body>\n<table class=\"report\">\n",
    );
    let mut row = 0;
    while out.len() < bytes {
        let w = WORDS[(rng.next() % WORDS.len() as u64) as usize];
        out.push_str(&format!(
            "  <tr class=\"row row-{}\" data-id=\"{}\">\n    <td class=\"cell name\"><span>{w} {}</span></td>\n    <td class=\"cell amount\">{}.{:02}</td>\n    <td class=\"cell date\">2026-{:02}-{:02}</td>\n  </tr>\n",
            row % 2,
            rng.next() % 100_000,
            rng.next() % 1000,
            rng.next() % 10_000,
            rng.next() % 100,
            rng.next() % 12 + 1,
            rng.next() % 28 + 1
        ));
        row += 1;
    }
    out.push_str("</table>\n</body>\n</html>\n");
    out
}

/// Writes the corpus into `repo`: 1,800 code chunks of Beacon's own Rust, 600 TypeScript and
/// 100 SQL files from the fixtures, 500 Markdown chunks of its docs, each with identifiers
/// varied, and 20 markup files of 400 KB to 1 MB. Returns the bytes written.
pub fn build_corpus(repo: &Path) -> usize {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut rust = Vec::new();
    sources(&here.join("src"), "rs", &mut rust);
    sources(&here.join("tests"), "rs", &mut rust);
    let mut md = Vec::new();
    sources(&here.join("docs"), "md", &mut md);
    let rust = rust.join("\n");
    let md = md.join("\n");
    let rust: Vec<&str> = rust.lines().collect();
    let md: Vec<&str> = md.lines().collect();
    let fixture =
        |name: &str| std::fs::read_to_string(here.join("tests/fixtures").join(name)).unwrap();
    let ts = format!("{}\n{}", fixture("sample.ts"), fixture("sample.tsx"));
    let sql = fixture("sample.sql");

    let mut total = 0;
    let mut put = |path: String, text: String| {
        let full = repo.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        total += text.len();
        std::fs::write(full, text).unwrap();
    };
    let mut rng = Lcg(42);
    for i in 0..1800usize {
        let size = 4_000 + (rng.next() % 16_000) as usize;
        let text = vary(&window(&rust, i * 137, size), (i % 97) as u64);
        put(format!("src/area{}/part{i}.rs", i % 40), text);
    }
    for i in 0..600usize {
        let text: String = (0..3)
            .map(|k| vary(&ts, (i * 3 + k) as u64))
            .collect::<Vec<_>>()
            .join("\n");
        put(format!("web/area{}/view{i}.ts", i % 20), text);
    }
    for i in 0..100usize {
        let text: String = (0..4)
            .map(|k| vary(&sql, (i * 4 + k) as u64))
            .collect::<Vec<_>>()
            .join("\n");
        put(format!("db/area{}/schema{i}.sql", i % 5), text);
    }
    for i in 0..500usize {
        let size = 2_000 + (rng.next() % 8_000) as usize;
        let text = vary(&window(&md, i * 211, size), (i % 89) as u64);
        put(format!("docs/area{}/page{i}.md", i % 10), text);
    }
    for i in 0..20usize {
        let size = 400_000 + (rng.next() % 600_000) as usize;
        put(format!("web/reports/report{i}.html"), markup(i, size));
    }
    total
}

/// Best of five runs of `locate` for `text`, in milliseconds, and its first line.
fn time_locate(store: &Store, c: &git::Checkout, text: &str) -> (f64, String) {
    let q = Query {
        text: text.to_string(),
        ..Query::default()
    };
    let mut best = f64::MAX;
    let mut out = String::new();
    for _ in 0..5 {
        let t = Instant::now();
        out = locate(store, c, &Repo::default(), &q).unwrap();
        best = best.min(t.elapsed().as_secs_f64() * 1000.0);
    }
    (best, out.lines().next().unwrap_or("").to_string())
}

#[test]
#[ignore]
fn index_size_on_a_generated_corpus() {
    let dir = std::env::temp_dir().join(format!("beacon-size-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let bytes = build_corpus(&repo);
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    git(&repo, &["gc", "-q"]);
    println!("corpus: {:.1} MB", bytes as f64 / 1e6);

    let db = dir.join("home/index.db");
    let mut store = Store::open(&db).unwrap();
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let stats = index::index_worktree(&mut store, &c).unwrap();
    println!(
        "cold index: {} indexed, {} symbols, {} sections, {} ms",
        stats.indexed, stats.symbols, stats.doc_sections, stats.millis
    );
    for text in ["str", "session", "store files", "blobs_containing"] {
        let (ms, first) = time_locate(&store, &c, text);
        println!("locate {text:?}: {ms:.1} ms, first: {first}");
    }
    let wt = store.worktree_id(&c.root).unwrap().unwrap();
    let files = store::files(&store, wt).unwrap();
    let mut by_blob: std::collections::HashMap<i64, Vec<usize>> = Default::default();
    for (i, f) in files.iter().enumerate() {
        by_blob.entry(f.blob_id).or_default().push(i);
    }
    for terms in [vec!["str"], vec!["session"], vec!["store", "files"]] {
        let terms: Vec<String> = terms.into_iter().map(String::from).collect();
        let mut best = f64::MAX;
        let mut n = 0;
        for _ in 0..5 {
            let t = Instant::now();
            n = beacon::fulltext::best(&store, &c, &files, &by_blob, &terms, 30)
                .unwrap()
                .len();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = Instant::now();
        let cands = store::blobs_containing(&store, &terms).unwrap().len();
        println!(
            "text stage {terms:?}: {best:.1} ms for {n} of {cands} candidates (query alone {:.1} ms)",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    drop(store);
    let rows = store::table_sizes(&db).unwrap();
    let total: i64 = rows.iter().map(|r| r.1).sum();
    println!("index.db: {:.1} MB", total as f64 / 1e6);
    for (name, b) in rows {
        println!("  {name:<28} {:>8.2} MB", b as f64 / 1e6);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
