//! The docs layer: Markdown sections, `locate --kind docs` and `read` of sections, against
//! synthetic fixtures and throwaway git repos.

use crate::common;

use beacon::git::{self, Checkout};
use beacon::index::md::{Section, sections};
use beacon::index::{self, IndexStats};
use beacon::locate::{Kind, Query, locate};
use beacon::profile::Repo;
use beacon::read::{Target, read};
use beacon::store::{self, Store};
use common::{git, write};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/md")
            .join(name),
    )
    .unwrap()
}

fn rows(text: &str) -> Vec<(u8, String, usize, usize, usize)> {
    sections(text)
        .into_iter()
        .map(|s: Section| (s.level, s.trail, s.start_line, s.end_line, s.own_end))
        .collect()
}

fn row(
    level: u8,
    trail: &str,
    start: usize,
    end: usize,
    own: usize,
) -> (u8, String, usize, usize, usize) {
    (level, trail.to_string(), start, end, own)
}

#[test]
fn splitter_golden() {
    assert_eq!(
        rows(&fixture("guide.md")),
        vec![
            row(0, "(top)", 1, 2, 2),
            row(1, "Guide", 3, 27, 6),
            row(2, "Guide > Install", 7, 19, 15),
            row(3, "Guide > Install > On Linux", 16, 19, 19),
            row(2, "Guide > Usage", 20, 27, 27),
            row(1, "Appendix", 28, 29, 29),
        ]
    );
    assert_eq!(rows(&fixture("empty.md")), vec![]);
    assert_eq!(rows(&fixture("plain.md")), vec![row(0, "(top)", 1, 2, 2)]);
}

#[test]
fn splitter_edge_cases() {
    // Blank lines before the first heading make no section; an empty heading is kept; a
    // closing run of `#` needs a space before it.
    assert_eq!(
        rows("\n\n#\n## C# notes\n### Tail ###   \n####### seven\n"),
        vec![
            row(1, "", 3, 6, 3),
            row(2, " > C# notes", 4, 6, 4),
            row(3, " > C# notes > Tail", 5, 6, 6),
        ]
    );
    // An unclosed fence runs to the end; a longer closing fence closes a shorter one.
    assert_eq!(
        rows("# A\n````\n```\n# no\n`````\n# B\n```\n# never\n"),
        vec![row(1, "A", 1, 5, 5), row(1, "B", 6, 8, 8)]
    );
    assert_eq!(rows("# CRLF\r\ntext\r\n"), vec![row(1, "CRLF", 1, 2, 2)]);
}

// --- Throwaway repositories ---

fn hash7(dir: &Path, file: &str) -> String {
    git(dir, &["hash-object", file])[..7].to_string()
}

fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("docs", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join("home/index.db")
}

fn refresh(store: &mut Store, root: &Path) -> (Checkout, IndexStats) {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    let stats = index::index_worktree(store, &c).unwrap();
    (c, stats)
}

fn docs(store: &Store, c: &Checkout, text: &str) -> String {
    locate(
        store,
        c,
        &Repo::default(),
        &Query {
            text: text.to_string(),
            kind: Some(Kind::Docs),
            ..Query::default()
        },
    )
    .unwrap()
}

fn read_section(store: &Store, c: &Checkout, path: &str, name: &str) -> anyhow::Result<String> {
    read(
        store,
        c,
        &Repo::default(),
        &Target {
            target: path.to_string(),
            symbol: Some(name.to_string()),
            budget: None,
        },
    )
}

fn read_target(store: &Store, c: &Checkout, target: &str) -> anyhow::Result<String> {
    read(
        store,
        c,
        &Repo::default(),
        &Target {
            target: target.to_string(),
            ..Target::default()
        },
    )
}

const GUIDE: &str =
    "# Guide\n\nWelcome.\n\n## Install\n\nRun the installer.\n\n## Usage\n\nCall it.\n";

#[test]
fn markdown_is_indexed_once_per_blob_and_only_searched_as_docs() {
    let (dir, repo) = setup(
        "index",
        &[
            ("docs/guide.md", GUIDE),
            ("docs/copy.markdown", GUIDE),
            ("notes.txt", "# Not markdown\n"),
            ("src/install.ts", "export function install() {}\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, stats) = refresh(&mut store, &repo);
    assert_eq!((stats.indexed, stats.skipped), (2, 1));
    assert_eq!(stats.doc_sections, 3);
    let info = store::worktree_info(&store, store.worktree_id(&c.root).unwrap().unwrap()).unwrap();
    assert_eq!((info.doc_sections, info.symbols), (3, 1));
    assert_eq!(refresh(&mut store, &repo).1.doc_sections, 0);

    let code = locate(
        &store,
        &c,
        &Repo::default(),
        &Query {
            text: "install".into(),
            ..Query::default()
        },
    )
    .unwrap();
    assert!(
        code.lines().all(|l| l.starts_with("src/install.ts:")),
        "{code}"
    );

    let h = hash7(&repo, "docs/guide.md");
    assert_eq!(
        docs(&store, &c, "install"),
        format!(
            "docs/guide.md:5-8  Guide > Install  [{h}]\n\
             docs/copy.markdown:5-8  Guide > Install  [{h}]"
        )
    );
    // The sub-sections hold `guide` only in their parent's heading: not candidates (decision
    // 0011, 2026-11-24).
    assert_eq!(
        docs(&store, &c, "guide"),
        format!(
            "docs/guide.md:1-11  Guide  [{h}]\n\
             docs/copy.markdown:1-11  Guide  [{h}]"
        )
    );
    assert_eq!(docs(&store, &c, "zzzz"), "nothing found for \"zzzz\"");
    let fts = store::blobs_containing(&store, &["installer".to_string()]).unwrap();
    assert_eq!(fts.len(), 1);
    drop(store);

    let db = Connection::open(db_path(&dir)).unwrap();
    let n: i64 = db
        .query_row("SELECT COUNT(*) FROM doc_section", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 3);
}

#[test]
fn ranking() {
    let (dir, repo) = setup(
        "rank",
        &[
            (
                "docs/deploy.md",
                "# Steps\n\n## Deploy\n\nx\n\n# Deploy steps\n\ny\n",
            ),
            ("docs/one.md", "# Eviction\n\nsome text\n"),
            (
                "docs/two.md",
                "# Cache layer\n\n## Cache eviction rules\n\nmore\n",
            ),
            (
                "docs/z.md",
                "# Top\n\nintro\n\n## Middle\n\n### Deep\n\nthe zebrafish lives here\n\n## Other\n",
            ),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);

    let out = docs(&store, &c, "deploy steps");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("docs/deploy.md:7-9  Deploy steps  ["),
        "{out}"
    );
    assert!(
        lines[1].starts_with("docs/deploy.md:3-6  Steps > Deploy  ["),
        "{out}"
    );

    let out = docs(&store, &c, "cache eviction");
    assert!(
        out.lines()
            .next()
            .unwrap()
            .starts_with("docs/two.md:3-5  Cache layer > Cache eviction rules  ["),
        "{out}"
    );

    assert_eq!(
        docs(&store, &c, "zebrafish"),
        format!(
            "docs/z.md:7-10  Top > Middle > Deep  [{}]",
            hash7(&repo, "docs/z.md")
        )
    );
}

#[test]
fn a_section_whose_heading_covers_a_term_beats_a_long_section_mentioning_both() {
    let mut long = String::from(
        "# Notes

",
    );
    for i in 0..200 {
        long.push_str(&format!(
            "Line {i} about the invitation and its expiry.
"
        ));
    }
    let (dir, repo) = setup(
        "rank-heading",
        &[
            ("docs/a.md", long.as_str()),
            (
                "docs/guides/invites.md",
                "# Guide

## Invitation clock

The expiry runs every hour.
",
            ),
            (
                "docs/guides/both.md",
                "# Guide

## Invitation expiry

One hour.
",
            ),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "invitation expiry");
    let lines: Vec<&str> = out
        .lines()
        .map(|l| l.split("  [").next().unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            "docs/guides/both.md:3-5  Guide > Invitation expiry",
            "docs/guides/invites.md:3-5  Guide > Invitation clock",
            "docs/a.md:1-202  Notes",
        ],
        "{out}"
    );
    // A question ranks like its content words.
    assert_eq!(docs(&store, &c, "what does the invitation expiry do"), out);
}

/// Decision 0073: the sections of a file the query names, by its name, its path, its stem or
/// every part of its stem (a part of one character too, audit 37), come before sections of
/// other files that cover more terms.
#[test]
fn the_sections_of_a_file_the_query_names_come_first() {
    let (dir, repo) = setup(
        "named-file",
        &[
            ("RULES.md", "# Rules\n\n## Writing\n\nShort lines.\n"),
            (
                "docs/chapters/chapter-12.md",
                "# Chapter\n\n## Writing\n\nThe plan.\n",
            ),
            (
                "docs/chapters/chapter-7.md",
                "# Chapter\n\n## Writing\n\nThe outline.\n",
            ),
            (
                "docs/guide.md",
                "# Writing style\n\nChapter 12, chapter 7 and the rules for writing style.\n",
            ),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    for (query, want) in [
        ("RULES.md writing style", "RULES.md:3-5  Rules > Writing"),
        (
            "chapter 12 writing style",
            "docs/chapters/chapter-12.md:3-5  Chapter > Writing",
        ),
        (
            "chapter 7 writing style",
            "docs/chapters/chapter-7.md:3-5  Chapter > Writing",
        ),
        (
            "docs/chapters/chapter-12.md writing style",
            "docs/chapters/chapter-12.md:3-5  Chapter > Writing",
        ),
        // Naming no file, the section covering most terms comes first.
        ("writing style", "docs/guide.md:1-3  Writing style"),
    ] {
        let out = docs(&store, &c, query);
        assert!(
            out.lines().next().unwrap().starts_with(want),
            "{query}: {out}"
        );
    }
    // With no kind, the docs that answer when code and tests find nothing put it first too.
    let query = Query {
        text: "chapter 12 writing style".to_string(),
        ..Query::default()
    };
    let out = locate(&store, &c, &Repo::default(), &query).unwrap();
    let mut lines = out.lines();
    assert_eq!(
        lines.next(),
        Some("nothing in code or tests; from docs:"),
        "{out}"
    );
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("docs/chapters/chapter-12.md:3-5  Chapter > Writing"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0073, audit 37 D1: a word of one character names a stem's part only next to the
/// stem's other part, so `1-hour … chapter` does not name `chapter-1.md`.
#[test]
fn a_short_word_away_from_the_stem_names_no_file() {
    let (dir, repo) = setup(
        "short-word",
        &[
            (
                "docs/chapters/chapter-1.md",
                "# Chapter\n\n## Intro\n\nText.\n",
            ),
            (
                "docs/sessions.md",
                "# Sessions\n\n## Expiry\n\nA session token expires after a 1-hour idle time, see the chapter on tokens.\n",
            ),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "session token expiry 1-hour chapter");
    assert!(
        out.lines()
            .next()
            .unwrap()
            .starts_with("docs/sessions.md:3-5  Sessions > Expiry"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0073, audit 37 D2: a path in the query names its own file, not every file of that
/// name.
#[test]
fn a_path_names_only_its_own_file() {
    let index = "# Overview\n\nThe pages of this part.\n";
    let (dir, repo) = setup(
        "path-named",
        &[
            ("docs/api/index.md", index),
            ("docs/ops/index.md", index),
            ("docs/pages/index.md", index),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    for query in ["docs\\ops\\index.md overview", "docs/ops/index.md overview"] {
        let out = docs(&store, &c, query);
        assert!(
            out.lines()
                .next()
                .unwrap()
                .starts_with("docs/ops/index.md:1-3  Overview"),
            "{query}: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0074, audit 37: a trail longer than the cut keeps its last heading, so the sections
/// of a file under a long title stay apart.
#[test]
fn a_long_trail_keeps_its_last_heading_in_the_pointer() {
    let title = format!("0001: {}", "The order keeps its lines ".repeat(7));
    let text = format!("# {title}\n\n## Context\n\nThe cart.\n\n## Decision\n\nThe cart again.\n");
    let (dir, repo) = setup("long-trail", &[("docs/decisions/0001-long.md", &text)]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "cart");
    let bodies: Vec<&str> = out
        .lines()
        .filter_map(|l| l.split_once("  ").map(|(_, b)| b))
        .filter_map(|b| b.rsplit_once("  [").map(|(b, _)| b))
        .collect();
    assert!(bodies.iter().any(|b| b.ends_with("… > Context")), "{out}");
    assert!(bodies.iter().any(|b| b.ends_with("… > Decision")), "{out}");
    assert!(bodies.iter().all(|b| b.chars().count() <= 161), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_sections_by_pointer_and_name() {
    let notes = "# Guide\n\n## Linux\n\n### Notes\n\nA.\n\n## Windows\n\n### Notes\n\nB.\n";
    let (dir, repo) = setup(
        "read",
        &[("docs/guide.md", GUIDE), ("docs/notes.md", notes)],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let h = hash7(&repo, "docs/guide.md");
    let install = format!("docs/guide.md:5-8  [{h}]\n## Install\n\nRun the installer.\n");

    let pointer = docs(&store, &c, "install")
        .lines()
        .next()
        .unwrap()
        .to_string();
    assert_eq!(read_target(&store, &c, &pointer).unwrap(), install);
    assert_eq!(
        read_section(&store, &c, "docs/guide.md", "INSTALL").unwrap(),
        install
    );
    assert_eq!(
        read_section(&store, &c, "docs/guide.md", "guide > install").unwrap(),
        install
    );
    assert_eq!(
        read_section(&store, &c, "docs/guide.md", "Nope")
            .unwrap_err()
            .to_string(),
        "no section named Nope in docs/guide.md"
    );
    let n = hash7(&repo, "docs/notes.md");
    assert_eq!(
        read_section(&store, &c, "docs/notes.md", "Notes").unwrap(),
        format!(
            "docs/notes.md:5-8  [{n}]\n### Notes\n\nA.\n\n… 1 more sections named Notes in this file"
        )
    );
    assert_eq!(
        read_section(&store, &c, "docs/notes.md", "Guide > Windows > Notes").unwrap(),
        format!("docs/notes.md:11-13  [{n}]\n### Notes\n\nB.")
    );

    // Lines inserted above: the section is followed by its trail.
    write(&repo, "docs/guide.md", &format!("Preface.\n\n{GUIDE}"));
    let (c, _) = refresh(&mut store, &repo);
    let h2 = hash7(&repo, "docs/guide.md");
    assert_eq!(
        read_target(&store, &c, &pointer).unwrap(),
        format!("docs/guide.md:7-10  [{h2}]  (moved)\n## Install\n\nRun the installer.\n")
    );

    // The heading renamed: stale.
    write(
        &repo,
        "docs/guide.md",
        &GUIDE.replace("## Install", "## Setup"),
    );
    let (c, _) = refresh(&mut store, &repo);
    assert_eq!(
        read_target(&store, &c, &pointer).unwrap_err().to_string(),
        "stale pointer: docs/guide.md changed and Guide > Install is no longer in it; run locate again"
    );
}

#[test]
fn a_markdown_file_by_plain_path_reads_whole_and_path_hash_section_still_works() {
    let (dir, repo) = setup("plain_path", &[("docs/guide.md", GUIDE)]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let h = hash7(&repo, "docs/guide.md");
    let whole = format!("docs/guide.md:1-11  [{h}]\n{}", GUIDE.trim_end());
    assert_eq!(read_target(&store, &c, "docs/guide.md").unwrap(), whole);
    assert_eq!(
        read_target(&store, &c, "docs/guide.md:1-11").unwrap(),
        whole
    );
    assert_eq!(
        read_target(&store, &c, "docs/guide.md#Install").unwrap(),
        format!("docs/guide.md:5-8  [{h}]\n## Install\n\nRun the installer.\n")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn untracked_and_modified_markdown_use_working_tree_lines() {
    let (dir, repo) = setup("overlay", &[("docs/guide.md", GUIDE)]);
    write(
        &repo,
        "docs/guide.md",
        &format!("{GUIDE}\n## Freshly added\n\nNew.\n"),
    );
    write(&repo, "docs/new.md", "Intro.\n\n# Brand new topic\n");
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    assert_eq!(
        docs(&store, &c, "freshly"),
        format!(
            "docs/guide.md:13-15  Guide > Freshly added  [{}]",
            hash7(&repo, "docs/guide.md")
        )
    );
    assert_eq!(
        docs(&store, &c, "brand topic"),
        format!(
            "docs/new.md:3-3  Brand new topic  [{}]",
            hash7(&repo, "docs/new.md")
        )
    );
}

#[test]
fn a_heading_equal_to_the_query_with_its_ends_cleaned_scores_as_exact() {
    let (dir, repo) = setup(
        "clean_heading",
        &[
            (
                "docs/a-longer-folder/setup.md",
                "# Installation\n\nSteps.\n",
            ),
            ("docs/b.md", "# Installation notes\n\nMore.\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    for q in ["Installation", "Installation?"] {
        let out = docs(&store, &c, q);
        assert!(
            out.starts_with("docs/a-longer-folder/setup.md:1-3  Installation"),
            "{q}: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_heading_lookup_reads_only_the_callers_view() {
    let (dir, repo) = setup("view_headings", &[("docs/guide.md", "# Guide\n\nText.\n")]);
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q"]);
    git(&other, &["config", "core.autocrlf", "false"]);
    git(&other, &["config", "user.name", "t"]);
    git(&other, &["config", "user.email", "t@example.com"]);
    write(
        &other,
        "docs/guide.md",
        "# Guide to the other repo\n\nText.\n",
    );
    git(&other, &["add", "."]);
    git(&other, &["commit", "-q", "-m", "one"]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    refresh(&mut store, &other);
    let wt = store.worktree_id(&c.root).unwrap().unwrap();
    let found = store::sections_with_trail_like(&store, wt, "guide").unwrap();
    let trails: Vec<&str> = found.iter().map(|s| s.trail.as_str()).collect();
    assert_eq!(trails, ["Guide"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0029, 2026-11-20: a query word of one or two letters and digits covers a heading, a
/// path or a line only as a whole word, so `hr` in `through` and `s1` in `class1` give a section
/// no extra covered words.
#[test]
fn short_words_cover_only_whole_words() {
    let (dir, repo) = setup(
        "short",
        &[
            (
                "docs/specs/hr-programme-spec.md",
                "# Programme\n\n## Stages table\n\nStages table: S1 to S9.\n",
            ),
            (
                "docs/through.md",
                "# Programme stages table\n\nProgramme stages table: class1 then items9.\n",
            ),
            ("docs/three.md", "# Three steps\n\nnothing else\n"),
            ("docs/rules.md", "# HR rules\n\ntext\n"),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);

    let out = docs(&store, &c, "hr programme stages table S1 S9");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("docs/specs/hr-programme-spec.md:3-5  Programme > Stages table  ["),
        "{out}"
    );
    let through = lines
        .iter()
        .position(|l| l.starts_with("docs/through.md:"))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(through > 0, "{out}");

    // `HR` in a heading and `hr-` in a path, not `three` or `through`.
    let out = docs(&store, &c, "hr");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(
        lines[0],
        format!(
            "docs/rules.md:1-3  HR rules  [{}]",
            hash7(&repo, "docs/rules.md")
        )
    );
    assert!(
        lines[1].starts_with("docs/specs/hr-programme-spec.md:1-5  Programme  ["),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const SHORT_DECISION: &str = "# 0001: Locate ranking

- **Date:** 2026-11-14

## Context

The ranking was slow.

## Decision

Rank by coverage; ranking ties go to names.

## Consequences

Nothing else.
";

/// A guide whose top section is longer than 60 lines.
fn long_guide() -> String {
    let mut text = "# Locate ranking guide\n\nintro\n\n## Setup\n\nnothing\n\n## Scoring\n\n\
                    ranking by coverage\nranking by score\n\n## Appendix\n\n"
        .to_string();
    for i in 0..70 {
        text.push_str(&format!("filler line {i}\n"));
    }
    text
}

/// A6: a term only in an ancestor's heading makes no candidate, and a section with the
/// sections inside it that tie with it gives one line: itself when short, else its best one.
#[test]
fn one_line_per_branch_of_a_document() {
    let (dir, repo) = setup(
        "branches",
        &[
            ("docs/decisions/0001-ranking.md", SHORT_DECISION),
            ("docs/long.md", &long_guide()),
        ],
    );
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let (short, long) = (
        hash7(&repo, "docs/decisions/0001-ranking.md"),
        hash7(&repo, "docs/long.md"),
    );
    assert_eq!(
        docs(&store, &c, "ranking"),
        format!(
            "docs/long.md:9-13  Locate ranking guide > Scoring  [{long}]\n\
             docs/decisions/0001-ranking.md:1-15  0001: Locate ranking  [{short}]"
        )
    );
    // A heading of its own that holds another term: no tie, so both stay.
    let out = docs(&store, &c, "ranking setup");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("docs/long.md:5-8  Locate ranking guide > Setup  ["),
        "{out}"
    );
    assert!(out.contains("Locate ranking guide > Scoring"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A guide of 95 lines: `Setup` has one line naming a widget, `Widget internals detail` names it
/// in its heading, `Tuning` has eight lines naming it.
fn widget_guide() -> String {
    let mut text = "# Widget guide\n\nintro\n\n## Setup\n\none widget line\n\n\
                    ## Widget internals detail\n\ndetails\n\n## Tuning\n\n"
        .to_string();
    for i in 0..8 {
        text.push_str(&format!("tune the widget, step {i}\n"));
    }
    text.push_str("\n## Appendix\n\n");
    while text.lines().count() < 95 {
        text.push_str("filler\n");
    }
    text
}

/// Audit 14 N3 and Q2: a long branch gives one line, its section with the most evidence of its
/// own: `Widget internals detail` names the term in its heading, so it is kept over `Tuning` (8
/// matching lines) and `Setup` (1), and the long guide is not answered whole.
#[test]
fn a_long_branch_keeps_its_best_section_and_named_sections() {
    let (dir, repo) = setup("widget", &[("docs/guide.md", &widget_guide())]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "widget");
    assert!(
        out.contains("Widget guide > Widget internals detail"),
        "{out}"
    );
    assert!(!out.contains("Widget guide > Setup"), "{out}");
    assert_eq!(out.lines().count(), 1, "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lines `filler` until `text` has `lines` lines.
fn pad(text: &mut String, lines: usize) {
    while text.lines().count() < lines {
        text.push_str("filler\n");
    }
}

/// Audit 14 Q2, Beacon's `hook`: a long chapter whose sections all name the term gives one line,
/// a section inside it, and no section nested in another listed one.
#[test]
fn a_long_named_chapter_gives_one_line() {
    let mut text = "# Architecture\n\nintro\n\n## Daemon\n\nruns alone\n\n## Hooks\n\n\
                    Claude Code runs the hook commands.\n\n\
                    ### `beacon hook session-start` and post-tool\n\n"
        .to_string();
    for i in 0..6 {
        text.push_str(&format!("the hook logs step {i}\n"));
    }
    text.push_str("\n### `beacon hook pre-tool`\n\nthe hook asks the daemon\n");
    pad(&mut text, 50);
    text.push_str("\n#### What the hook prints and logs\n\nthe hook prints a note\n");
    pad(&mut text, 85);
    let (dir, repo) = setup("hook", &[("docs/arch.md", &text)]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "hook");
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("docs/arch.md:13-")
            && out.contains("Architecture > Hooks > `beacon hook session-start` and post-tool"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 Q2, Beacon's `bench`: in a long document, the section whose heading names the term
/// is the line kept, before a sibling with more matching lines whose heading does not.
#[test]
fn a_section_whose_heading_names_the_term_is_kept() {
    let mut text = "# Baseline and benchmark\n\nintro\n\n## Baseline\n\nbaseline text\n\n\
                    ## Benchmark\n\nrun the bench\nthe bench writes results\n\n\
                    ### Settings (bench.toml)\n\nkeys of the bench file\n\n## The suite\n\n"
        .to_string();
    for i in 0..8 {
        text.push_str(&format!("bench task {i}\n"));
    }
    pad(&mut text, 80);
    let (dir, repo) = setup("bench", &[("docs/benchmark.md", &text)]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "bench");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("docs/benchmark.md:9-")
            && lines[0].contains("Baseline and benchmark > Benchmark  ["),
        "{out}"
    );
    assert!(!out.contains("Settings (bench.toml)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 Q2, the nested widget guide: the named section with the most lines of its own is
/// the line kept, not the whole guide nor its weakest sub-section.
#[test]
fn a_nested_named_section_is_kept_over_its_head_and_child() {
    let mut text = "# Widget guide\n\nintro\n\n## Widget internals\n\n".to_string();
    for i in 0..4 {
        text.push_str(&format!("widget part {i}\n"));
    }
    text.push_str("\n### Misc\n\na widget aside\n");
    pad(&mut text, 84);
    text.push_str("\n## Appendix\n\n");
    pad(&mut text, 127);
    let (dir, repo) = setup("nested-widget", &[("docs/guide.md", &text)]);
    let mut store = Store::open(&db_path(&dir)).unwrap();
    let (c, _) = refresh(&mut store, &repo);
    let out = docs(&store, &c, "widget");
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("docs/guide.md:5-85  Widget guide > Widget internals  ["),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
