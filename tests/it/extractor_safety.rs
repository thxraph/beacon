//! The safety net under every extractor (decision 0041, 2026-11-24): what each returns passes
//! `index::check` on every fixture of `tests/fixtures/`, and deep nesting of each grammar's own
//! nestable constructs, 3,000, 6,000 and 20,000 levels, neither crashes nor takes more than
//! linear time, and leaves the content its text row only (`index::MAX_DEPTH`); as deep as the
//! limit allows, each is extracted on a 2 MB stack in linear time. A new language
//! adds its fixtures and its rows to `deep_cases`; the first two tests fail until it does.
//! And the rows each extractor writes for its golden fixtures are pinned to its format number
//! (decision 0067, `GOLDEN`), so a change to them without a new number fails.

use crate::common;

use beacon::git;
use beacon::index::{self, Extractor, LANGUAGES, MAX_DEPTH, md};
use beacon::store::{self, Store};
use common::{git, write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Every file under `dir`, recursively, in path order.
fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files_under(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// The `LANGUAGES` row of `path`, by its extension.
fn language_of(path: &str) -> Option<&'static index::Language> {
    let ext = path.rsplit_once('.')?.1.to_lowercase();
    LANGUAGES
        .iter()
        .find(|l| l.extensions.contains(&ext.as_str()))
}

#[test]
fn every_fixture_passes_the_check() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut files = Vec::new();
    files_under(&root, &mut files);
    let mut seen: Vec<&str> = Vec::new();
    for file in files {
        let name = file.to_string_lossy().replace('\\', "/");
        let Some(language) = language_of(&name) else {
            continue;
        };
        let src = std::fs::read(&file).unwrap();
        // Checked again here so that a release run of the tests checks too.
        let got = Extractor::default().extract(&name, &src);
        if let Err(broken) = index::check(&got, &src) {
            panic!("{name}: {broken}");
        }
        if md::is_markdown(&name) {
            md::sections(&String::from_utf8_lossy(&src));
        }
        seen.push(language.name);
    }
    for l in LANGUAGES {
        // JavaScript is read by the TSX grammar and extractor, which `.tsx` fixtures cover.
        if l.name != "JavaScript" {
            assert!(
                seen.contains(&l.name),
                "no fixture of {} is checked",
                l.name
            );
        }
    }
}

/// One deep input: its name, the path it is extracted at, and its text at `n` levels.
type Deep = (&'static str, &'static str, fn(usize) -> String);

/// For each language, deep nesting of its own nestable constructs.
fn deep_cases() -> Vec<Deep> {
    vec![
        ("TypeScript arrays", "deep.ts", |n| {
            format!("const a = {}1{};\n", "[".repeat(n), "]".repeat(n))
        }),
        ("TypeScript objects", "deep.ts", |n| {
            format!("const a = {}1{};\n", "{a:".repeat(n), "}".repeat(n))
        }),
        ("TypeScript patterns", "deep.ts", |n| {
            format!(
                "export function f({}a{}) {{}}\n",
                "{a:".repeat(n),
                "}".repeat(n)
            )
        }),
        ("TypeScript calls", "deep.ts", |n| {
            format!("const a = {}1{};\n", "f(".repeat(n), ")".repeat(n))
        }),
        ("TypeScript sums", "deep.ts", |n| {
            format!("const a = 1{};\n", " + 1".repeat(n))
        }),
        ("TypeScript arrows", "deep.ts", |n| {
            format!("const a = {}1;\n", "() => ".repeat(n))
        }),
        ("TypeScript blocks", "deep.ts", |n| {
            format!("function h() {{{}{}}}\n", "{".repeat(n), "}".repeat(n))
        }),
        ("TSX elements", "deep.tsx", |n| {
            format!("const a = {}{};\n", "<a>".repeat(n), "</a>".repeat(n))
        }),
        ("JavaScript arrays", "deep.js", |n| {
            format!("var a = {}1{};\n", "[".repeat(n), "]".repeat(n))
        }),
        ("Rust use trees", "deep.rs", |n| {
            format!("use {}b{};\n", "a::{".repeat(n), "}".repeat(n))
        }),
        ("Rust paths", "deep.rs", |n| {
            format!("use {}x;\n", "a::".repeat(n))
        }),
        ("Rust blocks", "deep.rs", |n| {
            format!("fn f() {{{}{}}}\n", "{".repeat(n), "}".repeat(n))
        }),
        ("Rust modules", "deep.rs", |n| {
            format!("{}{}\n", "mod a {".repeat(n), "}".repeat(n))
        }),
        ("Rust parentheses", "deep.rs", |n| {
            format!(
                "fn f() {{ let x = {}1{}; }}\n",
                "(".repeat(n),
                ")".repeat(n)
            )
        }),
        ("Rust generics", "deep.rs", |n| {
            format!("type T = {}u8{};\n", "Vec<".repeat(n), ">".repeat(n))
        }),
        ("Rust macro tokens", "deep.rs", |n| {
            format!("fn f() {{ m!({}x{}); }}\n", "(".repeat(n), ")".repeat(n))
        }),
        ("Python calls", "deep.py", |n| {
            format!("x = {}1{}\n", "f(".repeat(n), ")".repeat(n))
        }),
        ("Python brackets", "deep.py", |n| {
            format!("x = {}1{}\n", "[".repeat(n), "]".repeat(n))
        }),
        ("Python dictionaries", "deep.py", |n| {
            format!("x = {}1{}\n", "{'a':".repeat(n), "}".repeat(n))
        }),
        ("Python comprehensions", "deep.py", |n| {
            format!("x = {}z{}\n", "[y for y in ".repeat(n), "]".repeat(n))
        }),
        ("Python attribute chains", "deep.py", |n| {
            format!("import a\nx = a{}\n", ".b".repeat(n))
        }),
        ("PHP includes", "deep.php", |n| {
            format!(
                "<?php\nrequire {}__DIR__ . '/x.php'{};\n",
                "(".repeat(n),
                ")".repeat(n)
            )
        }),
        ("PHP arrays", "deep.php", |n| {
            format!("<?php\n$a = {}1{};\n", "[".repeat(n), "]".repeat(n))
        }),
        ("PHP calls", "deep.php", |n| {
            format!("<?php\n$a = {}1{};\n", "f(".repeat(n), ")".repeat(n))
        }),
        ("PHP functions", "deep.php", |n| {
            format!("<?php\n{}{}\n", "function f() {".repeat(n), "}".repeat(n))
        }),
        ("Shell functions", "deep.sh", |n| {
            format!("{}true{}\n", "f() { ".repeat(n), "; }".repeat(n))
        }),
        ("Shell subshells", "deep.sh", |n| {
            format!("{}true{}\n", "(".repeat(n), ")".repeat(n))
        }),
        ("Shell substitutions", "deep.sh", |n| {
            format!("echo {}true{}\n", "$(".repeat(n), ")".repeat(n))
        }),
        ("SQL parentheses", "deep.sql", |n| {
            format!("SELECT {}1{};\n", "(".repeat(n), ")".repeat(n))
        }),
        ("SQL subqueries", "deep.sql", |n| {
            format!(
                "SELECT * FROM {}t{};\n",
                "(SELECT * FROM ".repeat(n),
                ") s".repeat(n)
            )
        }),
        ("Markdown sections", "deep.md", |n| {
            (0..n)
                .map(|i| format!("{} Level {i}\n\ntext\n\n", "#".repeat(i % 6 + 1)))
                .collect()
        }),
        ("Markdown quotes", "deep.md", |n| {
            format!("# Top\n\n{}x\n", "> ".repeat(n))
        }),
    ]
}

#[test]
fn every_language_has_deep_cases() {
    let cases = deep_cases();
    for l in LANGUAGES {
        assert!(
            cases
                .iter()
                .any(|(_, path, _)| language_of(path).is_some_and(|c| c.name == l.name)),
            "no deep case for {}",
            l.name
        );
    }
}

/// The time of extracting `src` at `path` (and splitting it into sections when it is
/// Markdown), with what was extracted checked, and the sections.
fn timed(name: &str, path: &str, src: &str) -> (Duration, index::Extracted, Vec<md::Section>) {
    let started = Instant::now();
    let got = Extractor::default().extract(path, src.as_bytes());
    let sections = if md::is_markdown(path) {
        md::sections(src)
    } else {
        Vec::new()
    };
    let took = started.elapsed();
    if let Err(broken) = index::check(&got, src.as_bytes()) {
        panic!("{name}: {broken}");
    }
    (took, got, sections)
}

/// A definition of `after` in the language of `path`, put after a deep input.
fn after(path: &str) -> &'static str {
    match path.rsplit_once('.').unwrap().1 {
        "rs" => "\nfn after() {}\n",
        "py" => "\ndef after():\n    pass\n",
        "php" => "\nfunction after() {}\n",
        "sh" => "\nafter() { true; }\n",
        "sql" => "\nCREATE TABLE after (id int);\n",
        "md" => "\n# after\n",
        _ => "\nfunction after() {}\n",
    }
}

/// The case's text at `n` levels with `after` after it.
fn with_after(path: &str, text: fn(usize) -> String, n: usize) -> String {
    format!("{}{}", text(n), after(path))
}

/// The most levels of a case whose tree is still within `MAX_DEPTH`, by bisection: within at
/// that many, over at one more.
fn deepest_within(path: &str, text: fn(usize) -> String) -> usize {
    let mut ex = Extractor::default();
    let over =
        |ex: &mut Extractor, n: usize| ex.is_too_deep(path, with_after(path, text, n).as_bytes());
    let (mut lo, mut hi) = (1, MAX_DEPTH);
    assert!(!over(&mut ex, lo) && over(&mut ex, hi), "{path}");
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if over(&mut ex, mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo
}

/// The best of five times of extracting the case at each of the `levels`, on a thread with a
/// 2 MB stack (rayon's and the daemon's), with `after` found. Each round runs every size, so a
/// busy spell that slows one size's runs slows the other's in the same round: the sizes are
/// compared under the same load (2026-12-05: Shell's deepest case, timed after its third,
/// once took 147 ms against a bound of 140 ms).
fn extracted_on_2_mb(
    name: &'static str,
    path: &'static str,
    text: fn(usize) -> String,
    levels: [usize; 2],
) -> [Duration; 2] {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let sources = levels.map(|n| with_after(path, text, n));
            let mut best = [Duration::MAX; 2];
            for _ in 0..5 {
                for (i, src) in sources.iter().enumerate() {
                    let (took, got, _) = timed(name, path, src);
                    assert!(
                        got.symbols.iter().any(|s| s.name == "after"),
                        "{name} at {} levels: {:?}",
                        levels[i],
                        got.symbols
                    );
                    best[i] = best[i].min(took);
                }
            }
            best
        })
        .unwrap()
        .join()
        .unwrap()
}

/// The deep cases of the languages named.
///
/// Over the limit, at 3,000, 6,000 and 20,000 levels: no crash on the test thread's stack, the
/// check passes, a tree deeper than `MAX_DEPTH` gives nothing, and the time, which is then the
/// parse and the depth pass (and Markdown's sections), grows linearly (20,000 levels at most ten
/// times 3,000, where quadratic time would take 44 times, plus half a second for a busy
/// machine). Each time is the best of three rounds over the three sizes, so a busy spell that
/// slows one round slows each size's run in it, and a busy machine only ever adds time.
/// Markdown's sections are all there.
///
/// Within the limit: at the most levels whose tree is within `MAX_DEPTH`, the extractor runs on
/// a 2 MB stack and finds `after`, and takes at most six times as long as at a third of those
/// levels (three times for linear time, nine for quadratic), plus 100 ms, both the best of five
/// rounds over the two sizes.
fn deep_inputs_are_safe(languages: &[&str]) {
    let mut ran = 0;
    for (name, path, text) in deep_cases() {
        if !languages.contains(&language_of(path).unwrap().name) {
            continue;
        }
        ran += 1;
        let levels = [3_000, 6_000, 20_000];
        let sources = levels.map(text);
        let mut times = [Duration::MAX; 3];
        for round in 0..3 {
            for (i, (n, src)) in levels.iter().zip(&sources).enumerate() {
                let (took, got, sections) = timed(name, path, src);
                times[i] = times[i].min(took);
                if round == 0 {
                    check_deep(name, *n, &got, &sections);
                }
            }
        }
        assert!(
            times[2] <= times[0] * 10 + Duration::from_millis(500),
            "{name}: {times:?} for 3,000, 6,000 and 20,000 levels"
        );
        if md::is_markdown(path) {
            continue;
        }
        let deepest = deepest_within(path, text);
        let [third, whole] = extracted_on_2_mb(name, path, text, [deepest / 3, deepest]);
        assert!(
            whole <= third * 6 + Duration::from_millis(100),
            "{name}: {third:?} at {} levels, {whole:?} at {deepest}",
            deepest / 3
        );
    }
    assert!(ran > 0, "no deep case for {languages:?}");
}

/// What a deep case at `n` levels, deeper than `MAX_DEPTH`, extracted: nothing, and Markdown's
/// sections.
fn check_deep(name: &str, n: usize, got: &index::Extracted, sections: &[md::Section]) {
    assert_eq!(
        got,
        &index::Extracted::default(),
        "{name} at {n} levels is deeper than {MAX_DEPTH} and gives nothing"
    );
    match name {
        "Markdown sections" => {
            assert_eq!(sections.len(), n, "{name}");
            let last = sections.last().unwrap();
            // Level 1 every sixth heading: the last one's trail starts there.
            let top = n - 1 - (n - 1) % 6;
            let trail: Vec<String> = (top..n).map(|i| format!("Level {i}")).collect();
            assert_eq!(last.trail, trail.join(" > "), "{name}");
        }
        "Markdown quotes" => {
            assert_eq!(sections.len(), 1, "{name}");
            assert_eq!(
                (sections[0].trail.as_str(), sections[0].end_line),
                ("Top", 3)
            );
        }
        _ => {}
    }
}

#[test]
fn deep_typescript_and_javascript_are_safe() {
    deep_inputs_are_safe(&["TypeScript", "TSX", "JavaScript"]);
}

#[test]
fn deep_rust_is_safe() {
    deep_inputs_are_safe(&["Rust"]);
}

#[test]
fn deep_python_is_safe() {
    deep_inputs_are_safe(&["Python"]);
}

#[test]
fn deep_php_is_safe() {
    deep_inputs_are_safe(&["PHP"]);
}

#[test]
fn deep_shell_sql_and_markdown_are_safe() {
    deep_inputs_are_safe(&["Shell", "SQL", "Markdown"]);
}

/// A content too deep to extract is indexed with its text row, which full-text search finds,
/// and no symbol, import edge or uses row.
#[test]
fn deep_contents_keep_their_text_rows() {
    let (dir, repo) = common::repo("extractor-safety", "text-rows");
    let cases = deep_cases();
    let mut paths = Vec::new();
    for (i, (_, path, text)) in cases.iter().enumerate() {
        let ext = path.rsplit_once('.').unwrap().1;
        let at = format!("src/deep{i}.{ext}");
        // A word of its own on the first line, in a comment of the language.
        let comment = match ext {
            "py" | "sh" => format!("# zqxword{i}\n"),
            "sql" => format!("-- zqxword{i}\n"),
            "md" => format!("zqxword{i}\n\n"),
            "php" => format!("<?php // zqxword{i} ?>\n"),
            _ => format!("// zqxword{i}\n"),
        };
        write(
            &repo,
            &at,
            &format!("{comment}{}{}", text(3_000), after(path)),
        );
        paths.push(at);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "deep"]);
    let mut store = Store::open(&dir.join("home/index.db")).unwrap();
    let c = git::discover(&repo).unwrap();
    store::sync(&mut store, &c).unwrap();
    let stats = index::index_worktree(&mut store, &c).unwrap();
    assert_eq!(stats.indexed, cases.len());
    assert_eq!((stats.symbols, stats.import_edges), (0, 0));
    let wt = store.worktree_id(&c.root).unwrap().unwrap();
    let files = store::files(&store, wt).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(dir.join("home/index.db")).unwrap();
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM symbol"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM import_edge"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM uses"), 0);
    let store = Store::open(&dir.join("home/index.db")).unwrap();
    for (i, path) in paths.iter().enumerate() {
        let file = files.iter().find(|f| &f.path == path).unwrap();
        assert!(file.indexed, "{path}");
        let found = store::blobs_containing(&store, &[format!("zqxword{i}")]).unwrap();
        assert!(found.contains(&file.blob_id), "{path}: {found:?}");
    }
    drop(store);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// One extractor's golden output: the languages whose rows it writes, which share its format
/// number (`FORMAT` in `module`), its fixtures under `tests/fixtures/format/`, and the number
/// and digest pinned.
struct Golden {
    languages: &'static [&'static str],
    module: &'static str,
    fixtures: &'static [&'static str],
    format: i64,
    digest: &'static str,
}

/// Decision 0067: the format number of each extractor and the digest of the rows it writes for
/// its golden fixtures, which no other test uses: a fixture there only grows, by the case a
/// change is about, and its digest is pinned again with the new number.
const GOLDEN: &[Golden] = &[
    Golden {
        languages: &["TypeScript", "TSX", "JavaScript"],
        module: "src/index/ts.rs",
        fixtures: &[
            "sample.ts",
            "uses.ts",
            "this_uses.ts",
            "dynamic.ts",
            "sample.tsx",
            "uses.tsx",
            "inherited.ts",
            "inherited.js",
            "scopes.ts",
        ],
        format: 3,
        digest: "a4af92cdc8bdef03",
    },
    Golden {
        languages: &["Rust"],
        module: "src/index/rust.rs",
        fixtures: &["sample.rs", "uses.rs", "self_uses.rs", "inherited.rs"],
        format: 3,
        digest: "233dd6069e7eae98",
    },
    Golden {
        languages: &["Python"],
        module: "src/index/python.rs",
        fixtures: &["sample.py", "uses.py", "self_uses.py", "inherited.py"],
        format: 3,
        digest: "cc446910115c0fab",
    },
    Golden {
        languages: &["PHP"],
        module: "src/index/php.rs",
        fixtures: &["sample.php", "uses.php", "self_uses.php", "inherited.php"],
        format: 3,
        digest: "22c8692f621106aa",
    },
    Golden {
        languages: &["Shell"],
        module: "src/index/shell.rs",
        fixtures: &["sample.sh"],
        format: 1,
        digest: "37a1e594cc02bf38",
    },
    Golden {
        languages: &["SQL"],
        module: "src/index/sql.rs",
        fixtures: &["sample.sql"],
        format: 1,
        digest: "9a43932209800b0d",
    },
    Golden {
        languages: &["Markdown"],
        module: "src/index/md.rs",
        fixtures: &["guide.md"],
        format: 1,
        digest: "339e7d53d605914d",
    },
];

/// 64-bit FNV-1a: a digest that stays the same across Rust versions and systems.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The rows the indexer writes from `name`'s extraction, one per line, the columns of each
/// split by U+001F: symbols, import edges, the `uses` row and Markdown sections. Text is written
/// raw, a missing parent or doc as U+0000: Debug's escapes follow the standard library's
/// Unicode tables, which change between Rust releases (audit 31 F2).
fn rows(name: &str, src: &str) -> String {
    let got = Extractor::default().extract(name, src.as_bytes());
    let mut out = format!("file {name}\n");
    for s in &got.symbols {
        let line = [
            s.name.clone(),
            s.kind.to_string(),
            s.parent.as_deref().unwrap_or("\u{0}").to_string(),
            s.signature.clone(),
            s.start_line.to_string(),
            s.end_line.to_string(),
            s.exported.to_string(),
            s.doc.as_deref().unwrap_or("\u{0}").to_string(),
        ];
        out.push_str(&format!("symbol {}\n", line.join("\u{1f}")));
    }
    for target in &got.imports {
        out.push_str(&format!("import {target}\n"));
    }
    if !got.uses.is_empty() {
        let hex: String = got
            .uses
            .encode()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        out.push_str(&format!("uses {hex}\n"));
    }
    if md::is_markdown(name) {
        for s in md::sections(src) {
            let line = [
                s.level.to_string(),
                s.trail,
                s.start_line.to_string(),
                s.end_line.to_string(),
                s.own_end.to_string(),
            ];
            out.push_str(&format!("section {}\n", line.join("\u{1f}")));
        }
    }
    out
}

/// Decision 0067: the rows each extractor writes for its golden fixtures match the digest
/// pinned with its format number, so a change to what it writes without a new number fails,
/// as does a new number without a change, and every language has its extractor's pin.
#[test]
fn each_extractor_s_output_is_pinned_to_its_format_number() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/format");
    let mut failures = Vec::new();
    for g in GOLDEN {
        let numbers: Vec<i64> = g
            .languages
            .iter()
            .map(|name| {
                LANGUAGES
                    .iter()
                    .find(|l| l.name == *name)
                    .unwrap_or_else(|| panic!("{name} is no row of LANGUAGES"))
                    .format
            })
            .collect();
        let number = numbers[0];
        assert!(
            numbers.iter().all(|&n| n == number),
            "{:?} share one extractor, {}, so one format number: {numbers:?}",
            g.languages,
            g.module
        );
        let mut all = String::new();
        for f in g.fixtures {
            let src = std::fs::read_to_string(root.join(f))
                .unwrap()
                .replace("\r\n", "\n");
            all.push_str(&rows(f, &src));
        }
        let digest = format!("{:016x}", fnv1a(all.as_bytes()));
        let name = g.languages[0];
        let module = g.module;
        let pin = format!("format: {number}, digest: \"{digest}\"");
        match (number == g.format, digest == g.digest) {
            (true, true) => {}
            (true, false) => failures.push(format!(
                "the rows the {name} extractor writes changed (digest {digest}, pinned {}): \
                 raise its format number, `FORMAT` in {module}, from {number} to {} so that \
                 every index re-indexes its contents, and pin `format: {}, digest: \"{digest}\"` \
                 in GOLDEN (docs/adding-a-language.md); a change that raises SCHEMA_VERSION \
                 pins the new digest alone",
                g.digest,
                number + 1,
                number + 1
            )),
            (false, true) => failures.push(format!(
                "{name}'s format number moved from {} to {number} ({module}), but the rows its \
                 extractor writes for its fixtures did not change: add the case the change is \
                 about to its fixtures in tests/fixtures/format/, so the digest moves, and pin \
                 its number with the new digest in GOLDEN; or put the number back",
                g.format
            )),
            (false, false) => failures.push(format!(
                "{name}'s format number and its rows both changed: pin `{pin}` in GOLDEN"
            )),
        }
    }
    let pinned: Vec<&str> = GOLDEN
        .iter()
        .flat_map(|g| g.languages.iter().copied())
        .collect();
    for l in LANGUAGES {
        if !pinned.contains(&l.name) {
            failures.push(format!(
                "{} has no golden output: add its fixtures to tests/fixtures/format/ and its \
                 extractor's row to GOLDEN",
                l.name
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
