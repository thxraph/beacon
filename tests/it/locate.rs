//! `locate` and `read` in-process, against throwaway git repos.

use crate::common;

use beacon::budget::tokens;
use beacon::git::{self, Checkout};
use beacon::locate::{Kind, Query, locate};
use beacon::profile::Repo;
use beacon::read::{Request, Target, read, read_many};
use beacon::store::{self, Store};
use common::{git, open_store, write};
use std::path::{Path, PathBuf};

fn hash7(dir: &Path, file: &str) -> String {
    git(dir, &["hash-object", file])[..7].to_string()
}

/// A fresh folder holding `repo/` (initialised, with `files` committed) and room for the store.
pub(crate) fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("locate", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (dir, repo)
}

/// Syncs and indexes the worktree at `root`.
pub(crate) fn refresh(store: &mut Store, root: &Path) -> Checkout {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    beacon::index::index_worktree(store, &c).unwrap();
    c
}

fn query(text: &str) -> Query {
    Query {
        text: text.to_string(),
        ..Query::default()
    }
}

pub(crate) fn find(store: &Store, c: &Checkout, text: &str) -> String {
    locate(store, c, &Repo::default(), &query(text)).unwrap()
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

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap()
}

#[test]
fn an_exact_identifier_comes_first() {
    let mut many = String::new();
    for i in 0..50 {
        many.push_str(&format!(
            "/** Parses thing {i}. */\nexport function parseThing{i}(parse: string) {{ return parse; }}\n"
        ));
    }
    let (dir, repo) = setup(
        "exact",
        &[
            ("src/a.ts", &many),
            (
                "src/deeply/nested/folder/for/the/parser.ts",
                "function parse(x: string) {\n  return x;\n}\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "parse");
    assert!(
        first_line(&out).starts_with(
            "src/deeply/nested/folder/for/the/parser.ts:1-3  function parse(x: string)"
        ),
        "{out}"
    );
}

#[test]
fn case_insensitive_substring_and_two_terms() {
    let (dir, repo) = setup(
        "names",
        &[(
            "src/m.ts",
            "export function parseConfig() {}\n\
             export function saveOrder() {}\n\
             export function loadUser() {}\n\
             export function saveUser() {}\n",
        )],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    assert!(first_line(&find(&store, &c, "PARSECONFIG")).contains("function parseConfig()"));
    assert!(first_line(&find(&store, &c, "onfi")).contains("function parseConfig()"));
    let out = find(&store, &c, "save user");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].contains("function saveUser()"), "{out}");
    assert!(
        lines.iter().any(|l| l.contains("saveOrder"))
            && lines.iter().any(|l| l.contains("loadUser")),
        "{out}"
    );
}

#[test]
fn text_hits_point_at_the_enclosing_function_or_the_line() {
    let src = "export function greet() {\n  const a = 1;\n  return \"hello wonderland\";\n}\n\nconsole.log(\"wonderland outside\");\n";
    let (dir, repo) = setup("text", &[("src/greet.ts", src)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "src/greet.ts");
    assert_eq!(
        find(&store, &c, "wonderland"),
        format!(
            "src/greet.ts:1-4  function greet()  [{h}]\n\
             src/greet.ts:6-6  console.log(\"wonderland outside\");  [{h}]"
        )
    );
}

#[test]
fn kinds_and_modules() {
    let (dir, repo) = setup(
        "kinds",
        &[
            ("src/app.ts", "export function widgetize() {}\n"),
            ("src/app.test.ts", "function widgetTest() {}\n"),
            ("docs/widget.md", "# widget\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let code = find(&store, &c, "widget");
    assert!(code.lines().all(|l| l.starts_with("src/app.ts:")), "{code}");
    let tests = locate(
        &store,
        &c,
        &Repo::default(),
        &Query {
            kind: Some(Kind::Tests),
            ..query("widget")
        },
    )
    .unwrap();
    assert!(!tests.is_empty());
    assert!(
        tests.lines().all(|l| l.starts_with("src/app.test.ts:")),
        "{tests}"
    );
    let docs = Query {
        kind: Some(Kind::Docs),
        ..query("widget")
    };
    assert_eq!(
        locate(&store, &c, &Repo::default(), &docs).unwrap(),
        format!(
            "docs/widget.md:1-1  widget  [{}]",
            hash7(&repo, "docs/widget.md")
        )
    );
    let module = Query {
        module: Some("cart".into()),
        ..query("widget")
    };
    let out = locate(&store, &c, &Repo::default(), &module).unwrap();
    assert_eq!(
        out.lines().next().unwrap(),
        "this repo has no modules (no profile with a module adapter); answered for the whole repo"
    );
    assert_eq!(find(&store, &c, "zzzz"), "nothing found for \"zzzz\"");
}

const CART: &str = r#"import { log } from "./log";

/** A shopping cart. */
export class Cart {
  items: number[] = [];

  /** Sum of the items. */
  total(): number {
    return this.items.reduce((a, b) => a + b, 0);
  }
}

export function emptyCart(): Cart {
  log("new cart");
  return new Cart();
}

// cart totals are cached upstream
"#;

#[test]
fn golden_pointer_lines() {
    let (dir, repo) = setup(
        "golden",
        &[
            ("src/cart.ts", CART),
            ("src/cart-utils.js", "export {};\n"),
            (
                "src/notes.ts",
                "\n// the cart total is recomputed nightly\n",
            ),
            ("tests/cart.test.ts", "test(\"cart total\", () => {});\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let (a, u, n) = (
        hash7(&repo, "src/cart.ts"),
        hash7(&repo, "src/cart-utils.js"),
        hash7(&repo, "src/notes.ts"),
    );
    assert_eq!(
        find(&store, &c, "cart total"),
        format!(
            "src/cart.ts:8-10  Cart.total(): number  # Sum of the items.  [{a}]\n\
             src/cart.ts:18-18  // cart totals are cached upstream  [{a}]\n\
             src/notes.ts:2-2  // the cart total is recomputed nightly  [{n}]\n\
             src/cart.ts:4-11  class Cart  # A shopping cart.  [{a}]\n\
             src/cart.ts:1-18  file  [{a}]\n\
             src/cart.ts:13-16  function emptyCart(): Cart  [{a}]\n\
             src/cart-utils.js:1-1  file  [{u}]"
        )
    );
}

const LEDGER: &str = r#"//! A ledger of coins.

// tally_coins is called once a day
pub struct Ledger {
    coins: u32,
}

impl Ledger {
    /// Adds the coins.
    pub fn deposit(&mut self, n: u32) {
        self.coins += n;
    }
}

/// Counts the coins in a purse.
#[inline]
pub fn tally_coins(purse: &[u32]) -> u32 {
    purse.iter().sum()
}
"#;

#[test]
fn rust_functions_and_methods_are_found_and_read_by_name() {
    let (dir, repo) = setup("rust", &[("src/ledger.rs", LEDGER)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "src/ledger.rs");
    assert_eq!(
        first_line(&find(&store, &c, "tally_coins")),
        format!(
            "src/ledger.rs:16-19  pub fn tally_coins(purse: &[u32]) -> u32  # Counts the coins in a purse.  [{h}]"
        )
    );
    assert_eq!(
        read_target(&store, &c, "src/ledger.rs#tally_coins").unwrap(),
        format!(
            "src/ledger.rs:16-19  [{h}]\n#[inline]\npub fn tally_coins(purse: &[u32]) -> u32 {{\n    purse.iter().sum()\n}}"
        )
    );
    // A method is `Type.method`, as a TypeScript class's.
    assert_eq!(
        first_line(&find(&store, &c, "deposit")),
        format!(
            "src/ledger.rs:10-12  pub fn Ledger.deposit(&mut self, n: u32)  # Adds the coins.  [{h}]"
        )
    );
    assert_eq!(
        read_target(&store, &c, "src/ledger.rs#Ledger.deposit").unwrap(),
        format!(
            "src/ledger.rs:10-12  [{h}]\n    pub fn deposit(&mut self, n: u32) {{\n        self.coins += n;\n    }}"
        )
    );
}

#[test]
fn the_budget_cuts_and_counts_what_was_left_out() {
    let src: String = (0..60)
        .map(|i| format!("export const item{i} = {i};\n"))
        .collect();
    let (dir, repo) = setup("budget", &[("src/items.ts", &src)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = locate(
        &store,
        &c,
        &Repo::default(),
        &Query {
            budget: Some(100),
            ..query("item")
        },
    )
    .unwrap();
    let (body, last) = out.rsplit_once('\n').unwrap();
    assert!(tokens(body) <= 100, "{} tokens", tokens(body));
    let shown = body.lines().count();
    // 60 symbols; the file hit shares line 1 with item0 and loses to it.
    assert_eq!(last, format!("… {} more left out (budget 100)", 60 - shown));
}

#[test]
fn two_worktrees_get_their_own_versions() {
    let (dir, repo) = setup(
        "worktrees",
        &[("src/a.ts", "export function alpha() {\n  return 1;\n}\n")],
    );
    let wt2 = dir.join("wt2");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt2.to_str().unwrap()],
    );
    write(
        &wt2,
        "src/a.ts",
        "// one\n// two\nexport function alpha() {\n  return 2;\n}\n",
    );
    git(&wt2, &["commit", "-q", "-am", "two"]);
    let mut store = open_store(&dir);
    let c1 = refresh(&mut store, &repo);
    let c2 = refresh(&mut store, &wt2);
    let one = first_line(&find(&store, &c1, "alpha")).to_string();
    let two = first_line(&find(&store, &c2, "alpha")).to_string();
    assert_eq!(
        one,
        format!(
            "src/a.ts:1-3  function alpha()  [{}]",
            hash7(&repo, "src/a.ts")
        )
    );
    assert_eq!(
        two,
        format!(
            "src/a.ts:3-5  function alpha()  # one  [{}]",
            hash7(&wt2, "src/a.ts")
        )
    );
}

#[test]
fn untracked_and_modified_files_use_working_tree_lines() {
    let (dir, repo) = setup("overlay", &[("src/a.ts", "export function beta() {}\n")]);
    write(&repo, "src/a.ts", "\n\n\nexport function beta() {}\n");
    write(&repo, "src/fresh.ts", "\nexport function freshThing() {}\n");
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    assert_eq!(
        first_line(&find(&store, &c, "beta")),
        format!(
            "src/a.ts:4-4  function beta()  [{}]",
            hash7(&repo, "src/a.ts")
        )
    );
    assert_eq!(
        first_line(&find(&store, &c, "freshThing")),
        format!(
            "src/fresh.ts:2-2  function freshThing()  [{}]",
            hash7(&repo, "src/fresh.ts")
        )
    );
}

#[test]
fn a_shell_function_is_located_and_read() {
    let script = "#!/bin/sh\nset -e\n\n# Uploads the build.\nupload_build() {\n  scp out.tgz host:\n}\n\nmain() {\n  upload_build\n}\n";
    let (dir, repo) = setup("shell", &[("scripts/deploy.sh", script)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "scripts/deploy.sh");
    let out = find(&store, &c, "upload_build");
    assert_eq!(
        first_line(&out),
        format!("scripts/deploy.sh:5-7  upload_build()  # Uploads the build.  [{h}]"),
        "{out}"
    );
    assert_eq!(
        read_target(&store, &c, "scripts/deploy.sh#upload_build").unwrap(),
        format!("scripts/deploy.sh:5-7  [{h}]\nupload_build() {{\n  scp out.tgz host:\n}}")
    );
}

#[test]
fn read_by_pointer_range_symbol_and_over_budget() {
    let (dir, repo) = setup("read", &[("src/cart.ts", CART)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "src/cart.ts");
    let total = format!(
        "src/cart.ts:8-10  [{h}]\n  total(): number {{\n    return this.items.reduce((a, b) => a + b, 0);\n  }}"
    );
    let pointer = find(&store, &c, "total")
        .lines()
        .find(|l| l.contains("Cart.total"))
        .unwrap()
        .to_string();
    assert_eq!(read_target(&store, &c, &pointer).unwrap(), total);
    assert_eq!(read_target(&store, &c, "src/cart.ts:8-10").unwrap(), total);
    assert_eq!(
        read_target(&store, &c, &format!("src/cart.ts:8-10 [{h}]")).unwrap(),
        total
    );
    let by_symbol = |name: &str| {
        read(
            &store,
            &c,
            &Repo::default(),
            &Target {
                target: "src/cart.ts".into(),
                symbol: Some(name.into()),
                budget: None,
            },
        )
    };
    assert_eq!(by_symbol("total").unwrap(), total);
    assert_eq!(by_symbol("Cart.total").unwrap(), total);
    assert_eq!(
        by_symbol("nope").unwrap_err().to_string(),
        "no symbol named nope in src/cart.ts"
    );

    let cut = read(
        &store,
        &c,
        &Repo::default(),
        &Target {
            target: "src/cart.ts:4-11".into(),
            symbol: None,
            budget: Some(12),
        },
    )
    .unwrap();
    assert_eq!(
        cut,
        format!(
            "src/cart.ts:4-11  [{h}]\nexport class Cart {{\n… 7 more lines (read src/cart.ts:5-11 for the rest)"
        )
    );
}

#[test]
fn a_stale_pointer_follows_the_symbol_or_fails() {
    let (dir, repo) = setup("stale", &[("src/cart.ts", CART)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let old = find(&store, &c, "emptyCart")
        .lines()
        .next()
        .unwrap()
        .to_string();
    assert!(old.starts_with("src/cart.ts:13-16"), "{old}");

    write(&repo, "src/cart.ts", &format!("// a\n// b\n{CART}"));
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "src/cart.ts");
    assert_eq!(
        read_target(&store, &c, &old).unwrap(),
        format!(
            "src/cart.ts:15-18  [{h}]  (moved)\nexport function emptyCart(): Cart {{\n  log(\"new cart\");\n  return new Cart();\n}}"
        )
    );

    write(
        &repo,
        "src/cart.ts",
        &CART.replace(
            "export function emptyCart(): Cart {\n  log(\"new cart\");\n  return new Cart();\n}\n",
            "",
        ),
    );
    let c = refresh(&mut store, &repo);
    assert_eq!(
        read_target(&store, &c, &old).unwrap_err().to_string(),
        "stale pointer: src/cart.ts changed and emptyCart is no longer in it; run locate again"
    );
    assert_eq!(
        read_target(&store, &c, "src/cart.ts:13-16 [0000000]")
            .unwrap_err()
            .to_string(),
        "stale pointer: src/cart.ts changed and its old version is unknown; run locate again"
    );
}

/// One symbol named exactly like one word of a query, and one covering every word through its
/// name and folder.
const COVERAGE: &[(&str, &str)] = &[
    (
        "packages/layout/src/align.ts",
        "export const center = 0.5;\n",
    ),
    (
        "src/command_center/view.ts",
        "\nexport function CommandPopup() {}\n",
    ),
    ("src/constants.ts", "export const FILTER = \"all\";\n"),
    (
        "src/timeline/apply.ts",
        "\nexport function applyFilter() {}\n",
    ),
];

#[test]
fn covering_three_words_beats_a_name_equal_to_one() {
    let (dir, repo) = setup("cover3", COVERAGE);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "command center popup");
    assert!(
        first_line(&out).starts_with("src/command_center/view.ts:2-2  function CommandPopup()"),
        "{out}"
    );
}

#[test]
fn a_folder_word_and_a_name_word_beat_a_name_equal_to_one() {
    let (dir, repo) = setup("cover2", COVERAGE);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "timeline filter");
    assert!(
        first_line(&out).starts_with("src/timeline/apply.ts:2-2  function applyFilter()"),
        "{out}"
    );
}

/// Decision 0061: of two names covering the same terms with the same score, the one in a file
/// whose text holds every term comes first, though its path is longer. A file the full-text
/// table offers for every term (here by the trigrams of `disco` and `account`) but that does not
/// hold them is no such file. A term under 3 characters (`ui`, held by no file) does not keep a
/// file from holding every term. The query `cart` is the control: without the bonus the tie goes
/// to the shortest path, so the bonus is what puts `totals.ts` first.
#[test]
fn a_file_holding_every_term_breaks_a_tie_of_names() {
    let files = [
        (
            "src/shop/checkout/totals.ts",
            "export function cartTotal(items) {\n  return items.length;\n}\n\n\
             export function rates() {\n  return { discount: 0.1 };\n}\n",
        ),
        (
            "src/shop/size.ts",
            "export function cartSize(items) {\n  return items.length;\n}\n",
        ),
        (
            "src/shop/odd.ts",
            "export function cartCount(items) {\n  return disco + account;\n}\n",
        ),
    ];
    let (dir, repo) = setup("all_terms", &files);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "cart discount");
    assert!(
        first_line(&out).starts_with("src/shop/checkout/totals.ts:1-3  function cartTotal("),
        "{out}"
    );
    let out = find(&store, &c, "cart discount ui");
    assert!(
        first_line(&out).starts_with("src/shop/checkout/totals.ts:1-3  function cartTotal("),
        "{out}"
    );
    let out = find(&store, &c, "cart");
    assert!(
        first_line(&out).starts_with("src/shop/odd.ts:1-3  function cartCount("),
        "{out}"
    );
}

/// A short function in the `invitations` folder whose body is about expiry; a function with
/// `expiry` in its name; a long function and a short `const` table in the same folder that
/// mention both words in their bodies.
fn body_fixture() -> Vec<(String, String)> {
    let mut long = String::from(
        "export function render() {
",
    );
    for i in 0..60 {
        long.push_str(&format!(
            "  draw({i});
"
        ));
    }
    long.push_str(
        "  draw(invitation.expiry);
}
",
    );
    vec![
        (
            "src/invitations/cleanup.ts".to_string(),
            "export function sweep(rows) {
  for (const row of rows) {
    if (row.expiry < now()) drop(row);
  }
  log(\"invitation\");
}
"
            .to_string(),
        ),
        (
            "src/labels/text.ts".to_string(),
            "export function expiryLabel() {
  return \"Expires\";
}
"
            .to_string(),
        ),
        ("src/invitations/page.ts".to_string(), long),
        (
            "src/invitations/rows.ts".to_string(),
            "export const ROWS = [
  { name: \"invitation\" },
  { name: \"expiry\" },
];
"
            .to_string(),
        ),
    ]
}

fn rank_of(out: &str, prefix: &str) -> usize {
    out.lines()
        .position(|l| l.starts_with(prefix))
        .unwrap_or_else(|| {
            panic!(
                "{prefix} not in
{out}"
            )
        })
}

#[test]
fn a_short_symbol_whose_body_covers_the_query_beats_a_name_with_one_word() {
    let files = body_fixture();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (dir, repo) = setup("body", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "invitation expiry");
    assert!(
        first_line(&out).starts_with("src/invitations/cleanup.ts:1-6  function sweep(rows)"),
        "{out}"
    );
    // The long function and the `const` table cover only the folder's word, so the name with
    // one word stays ahead of them.
    let label = rank_of(&out, "src/labels/text.ts:1-3  function expiryLabel()");
    assert!(
        label < rank_of(&out, "src/invitations/page.ts:1-63  function render()"),
        "{out}"
    );
    assert!(
        label < rank_of(&out, "src/invitations/rows.ts:1-4  const ROWS"),
        "{out}"
    );
}

#[test]
fn a_single_word_query_ignores_bodies() {
    let files = body_fixture();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (dir, repo) = setup("body-one", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "expiry");
    let lines: Vec<&str> = out
        .lines()
        .map(|l| l.split("  [").next().unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            "src/labels/text.ts:1-3  function expiryLabel()",
            "src/invitations/page.ts:1-63  function render()",
            "src/invitations/rows.ts:1-4  const ROWS = [",
            "src/invitations/cleanup.ts:1-6  function sweep(rows)",
        ],
        "{out}"
    );
}

#[test]
fn a_question_ranks_like_its_content_words() {
    let files = body_fixture();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (dir, repo) = setup("question", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    assert_eq!(
        find(&store, &c, "What does the invitation expiry do"),
        find(&store, &c, "invitation expiry")
    );
}

#[test]
fn punctuation_at_word_ends_and_possessives_are_cleaned() {
    let files = body_fixture();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (dir, repo) = setup("bare", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let plain = find(&store, &c, "invitation expiry");
    assert_eq!(find(&store, &c, "\"invitation's\" (expiry)?"), plain);
    assert_eq!(find(&store, &c, "Where is an invitation’s expiry?"), plain);
}

#[test]
fn is_and_in_drop_only_in_a_question_and_inner_punctuation_stays() {
    let (dir, repo) = setup(
        "is-in",
        &[
            (
                "src/state.ts",
                "export function isArchived() {
  return true;
}
export function archivedAt() {
  return 0;
}
",
            ),
            (
                "src/cart.ts",
                "export class Cart {
  total(): number {
    return 0;
  }
}
export function cartTotalLabel() {
  return \"Cart.total\";
}
",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    // Outside a question `is` stays a term, so the name holding both words comes first.
    assert!(
        first_line(&find(&store, &c, "is archived"))
            .starts_with("src/state.ts:1-3  function isArchived()"),
        "{}",
        find(&store, &c, "is archived")
    );
    // In a question it is dropped: the answer is that of `archived` with `where` and `is` gone.
    assert_eq!(
        find(&store, &c, "where is archived"),
        find(&store, &c, "archived")
    );
    // Inner punctuation stays: `Cart.total` is a qualified name, its method first, then the
    // parts as terms (decision 0008, 2026-11-24; before, one term found in the text as written).
    let out = find(&store, &c, "Cart.total?");
    assert!(
        first_line(&out).starts_with("src/cart.ts:2-4  Cart.total(): number"),
        "{out}"
    );
    assert!(
        out.contains("src/cart.ts:6-8  function cartTotalLabel()"),
        "{out}"
    );
    // A one-word query with its ends cleaned is still a stage-1 match.
    assert!(
        first_line(&find(&store, &c, "\"isArchived\"?"))
            .starts_with("src/state.ts:1-3  function isArchived()"),
        "{}",
        find(&store, &c, "\"isArchived\"?")
    );
}

#[test]
fn stop_words_alone_still_answer_and_a_single_one_is_a_name() {
    let (dir, repo) = setup(
        "stop-only",
        &[
            (
                "src/route.ts",
                "export function whereTo() {
  return 1;
}
",
            ),
            (
                "src/wrap.ts",
                "export function with() {
  return 2;
}
export function withRetry() {
  return with();
}
",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    // Only stop words: all are kept.
    assert!(
        first_line(&find(&store, &c, "where to"))
            .starts_with("src/route.ts:1-3  function whereTo()"),
        "{}",
        find(&store, &c, "where to")
    );
    // One term is never dropped, and stage 1 compares the whole query.
    assert!(
        first_line(&find(&store, &c, "with")).starts_with("src/wrap.ts:1-3  function with()"),
        "{}",
        find(&store, &c, "with")
    );
}

/// Files named `budgetStop`, with no symbol of that name, and others (each with its own content,
/// so they do not share a blob) mentioning it on several lines in a function.
const STEMS: &[(&str, &str)] = &[
    ("src/limits/budgetStop.ts", "export const limit = 3;\n"),
    (
        "src/run.ts",
        "export function check() {\n  // budgetStop one\n  // budgetStop two\n  // budgetStop three\n}\n",
    ),
    (
        "src/limits/budgetStop.test.ts",
        "\nbudgetStop(1);\nbudgetStop(2);\nbudgetStop(3);\n",
    ),
    (
        "src/run.test.ts",
        "function checkTest() {\n  // budgetStop one\n  // budgetStop two\n  // budgetStop three\n}\n",
    ),
];

#[test]
fn a_file_named_like_the_query_comes_first() {
    let (dir, repo) = setup("stem", STEMS);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "budgetStop");
    assert!(
        first_line(&out).starts_with("src/limits/budgetStop.ts:1-1  file"),
        "{out}"
    );
    assert!(out.contains("function check()"), "{out}");
}

#[test]
fn a_test_file_named_like_the_query_comes_first() {
    let (dir, repo) = setup("stem-tests", STEMS);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let tests = locate(
        &store,
        &c,
        &Repo::default(),
        &Query {
            kind: Some(Kind::Tests),
            ..query("budgetStop")
        },
    )
    .unwrap();
    assert!(
        first_line(&tests).starts_with("src/limits/budgetStop.test.ts:1-4  file"),
        "{tests}"
    );
    assert!(tests.contains("function checkTest()"), "{tests}");
}

fn find_kind(store: &Store, c: &Checkout, text: &str, kind: Kind) -> String {
    let q = Query {
        text: text.to_string(),
        kind: Some(kind),
        ..Query::default()
    };
    locate(store, c, &Repo::default(), &q).unwrap()
}

#[test]
fn text_search_finds_substrings_and_checks_the_text() {
    let (dir, repo) = setup(
        "substrings",
        &[
            (
                "src/price.ts",
                "export function run() {\n  return computeTotalPrice(cart);\n}\n",
            ),
            (
                "src/limits.ts",
                "export function limits(config) {\n  return config[\"retry-limit\"];\n}\n",
            ),
            (
                "src/log.ts",
                "export function report() {\n  log(\"(qzx) happened\");\n}\n",
            ),
            // Holds every trigram of "session" but not the word.
            (
                "src/near.ts",
                "export function near() {\n  return \"sess ssion\";\n}\n",
            ),
            (
                "docs/guide.md",
                "# Guide\n\n## Settings\n\nThe frobnicator reads its settings at start.\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    // In the middle of an identifier, in mixed case.
    assert!(
        first_line(&find(&store, &c, "TotalPri")).starts_with("src/price.ts:1-3  function run()")
    );
    // With punctuation in the term and around it.
    assert!(first_line(&find(&store, &c, "retry-limit")).starts_with("src/limits.ts:1-3"));
    assert!(first_line(&find(&store, &c, "\"retry-limit\"]")).starts_with("src/limits.ts:1-3"));
    // Three characters, between parentheses.
    assert!(first_line(&find(&store, &c, "qzx")).starts_with("src/log.ts:1-3  function report()"));
    // Markdown with --kind docs; never for `kind: code`, and for no kind only when code and
    // tests have nothing (decision 0008, 2026-11-24).
    assert!(
        first_line(&find_kind(&store, &c, "Frobnic", Kind::Docs))
            .starts_with("docs/guide.md:3-5  Guide > Settings")
    );
    assert_eq!(
        find_kind(&store, &c, "frobnic", Kind::Code),
        "nothing found for \"frobnic\""
    );
    assert_eq!(
        find(&store, &c, "frobnic"),
        format!(
            "nothing in code or tests; from docs:\ndocs/guide.md:3-5  Guide > Settings  [{}]",
            hash7(&repo, "docs/guide.md")
        )
    );
    // Absent, and present only as trigrams.
    assert_eq!(find(&store, &c, "nowhere"), "nothing found for \"nowhere\"");
    assert_eq!(find(&store, &c, "session"), "nothing found for \"session\"");
    // A file holding one term and only the trigrams of the other is not a text hit.
    assert_eq!(
        find(&store, &c, "return session"),
        "nothing found for \"return session\""
    );
}

#[test]
fn the_text_stage_reads_the_files_where_the_terms_meet_first() {
    // 40 small files mention each word once, on separate lines; the last file, larger than any
    // of them, has both on many lines. With more candidates than the 30 the stage keeps, it
    // must still be read, and its lines (covering both terms) come first.
    let mut files: Vec<(String, String)> = (0..40)
        .map(|i| {
            (
                format!("src/f{i:02}.ts"),
                format!("export const n{i} = {i};\nlog(\"alpha\");\nlog(\"omega\");\n"),
            )
        })
        .collect();
    let mut both = String::from("export const z = 0;\n");
    for i in 0..20 {
        both.push_str(&format!("log(\"alpha then omega {i}\");\n"));
    }
    files.push(("src/zz.ts".to_string(), both));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (dir, repo) = setup("textrank", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let q = Query {
        text: "alpha omega".to_string(),
        budget: Some(100_000),
        ..Query::default()
    };
    let out = locate(&store, &c, &Repo::default(), &q).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[..3].iter().all(|l| l.starts_with("src/zz.ts:")),
        "{out}"
    );
    // 30 files read, at most 3 pointers each.
    assert_eq!(lines.len(), 3 + 29 * 2, "{out}");
}

// --- read with several targets ---

fn read_req(store: &Store, c: &Checkout, req: Request) -> String {
    read_many(store, c, &Repo::default(), &req, &mut Vec::new(), |r| {
        r.render().0
    })
    .unwrap()
    .0
}

fn targets(list: &[&str]) -> Request {
    Request {
        targets: Some(list.iter().map(|t| t.to_string()).collect()),
        ..Request::default()
    }
}

/// `function big()` over 300 lines of about 44 bytes: some 3,300 tokens.
fn big() -> String {
    let mut s = String::from("export function big(): number {\n  let n = 0;\n");
    for i in 0..300 {
        s.push_str(&format!("  n += {i:04}; // a line that takes some room\n"));
    }
    s.push_str("  return n;\n}\n");
    s
}

#[test]
fn several_targets_in_order_with_a_failing_one_and_path_hash_symbol() {
    let (dir, repo) = setup("read_many", &[("src/cart.ts", CART)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let total = read_target(&store, &c, "src/cart.ts:8-10").unwrap();
    let by_symbol = read(
        &store,
        &c,
        &Repo::default(),
        &Target {
            target: "src/cart.ts".into(),
            symbol: Some("emptyCart".into()),
            budget: None,
        },
    )
    .unwrap();
    // `path#symbol` is a target too.
    assert_eq!(
        read_target(&store, &c, "src/cart.ts#emptyCart").unwrap(),
        by_symbol
    );
    assert_eq!(
        read_target(&store, &c, "./src/cart.ts#Cart.total").unwrap(),
        total
    );

    // `target` first, then `targets`, separated by one empty line; a failure is one line.
    let out = read_req(
        &store,
        &c,
        Request {
            target: Some("src/cart.ts".into()),
            symbol: Some("emptyCart".into()),
            targets: Some(vec![
                "src/nowhere.ts:1-2".into(),
                "src/cart.ts:8-10".into(),
                "src/cart.ts#nope".into(),
            ]),
            budget: None,
            cap: None,
        },
    );
    assert_eq!(
        out,
        format!(
            "{by_symbol}\n\nsrc/nowhere.ts is not a file in this worktree\n\n{total}\n\nno symbol named nope in src/cart.ts"
        )
    );

    // One target is answered exactly as `read` answers it, errors included.
    let one = Request {
        target: Some("src/cart.ts:8-10".into()),
        ..Request::default()
    };
    assert_eq!(read_req(&store, &c, one), total);
    assert_eq!(read_req(&store, &c, targets(&["src/cart.ts:8-10"])), total);
    let mut missed = Vec::new();
    let err = read_many(
        &store,
        &c,
        &Repo::default(),
        &targets(&["src/nowhere.ts:1-2"]),
        &mut missed,
        |r| r.render().0,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "src/nowhere.ts is not a file in this worktree"
    );
    assert_eq!(missed, ["src/nowhere.ts"]);
    let none = read_many(
        &store,
        &c,
        &Repo::default(),
        &Request::default(),
        &mut Vec::new(),
        |r| r.render().0,
    )
    .unwrap_err();
    assert_eq!(none.to_string(), "read needs a target or targets");

    // The whole files' bytes, each file once; a failed target counts nothing.
    let mut missed = Vec::new();
    let (_, bytes) = read_many(
        &store,
        &c,
        &Repo::default(),
        &targets(&[
            "src/cart.ts:8-10",
            "src/cart.ts#emptyCart",
            "src/nowhere.ts:1-2",
        ]),
        &mut missed,
        |r| r.render().0,
    )
    .unwrap();
    assert_eq!(missed, ["src/nowhere.ts"]);
    assert_eq!(bytes, CART.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plain_path_reads_as_the_pointer_to_its_whole_file() {
    let big = big();
    let (dir, repo) = setup(
        "plain_path",
        &[
            ("src/cart.ts", CART),
            ("src/big.ts", &big),
            ("src/c#.ts", "export const sharp = 1;\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let whole_pointer = |path: &str, text: &str| format!("{path}:1-{}", text.lines().count());
    let cart = read_target(&store, &c, &whole_pointer("src/cart.ts", CART)).unwrap();
    assert_eq!(read_target(&store, &c, "src/cart.ts").unwrap(), cart);
    assert_eq!(read_target(&store, &c, "./src/cart.ts").unwrap(), cart);
    assert_eq!(read_target(&store, &c, "src\\cart.ts").unwrap(), cart);

    // A file over the budget is cut exactly as its whole-file pointer is.
    let cut = read_target(&store, &c, &whole_pointer("src/big.ts", &big)).unwrap();
    assert!(cut.contains("more lines (read src/big.ts:"), "{cut}");
    assert_eq!(read_target(&store, &c, "src/big.ts").unwrap(), cut);

    // A whole target naming a file is a path, `#` and all; otherwise `#` splits off a symbol.
    let sharp = read_target(&store, &c, "src/c#.ts").unwrap();
    assert!(sharp.starts_with("src/c#.ts:1-1  ["), "{sharp}");
    let total = read_target(&store, &c, "src/cart.ts:8-10").unwrap();
    assert_eq!(
        read_target(&store, &c, "src/cart.ts#Cart.total").unwrap(),
        total
    );

    // A missing path and a folder are one line naming the path.
    for (target, error) in [
        (
            "src/nowhere.ts",
            "src/nowhere.ts is not a file in this worktree",
        ),
        ("src", "src is a folder, not a file"),
        ("src/", "src is a folder, not a file"),
    ] {
        assert_eq!(
            read_target(&store, &c, target).unwrap_err().to_string(),
            error
        );
    }

    // In `targets`, beside a pointer; each file's bytes counted once.
    let req = Request {
        target: Some("src/cart.ts".into()),
        targets: Some(vec!["src/cart.ts:8-10".into(), "src/nowhere.ts".into()]),
        ..Request::default()
    };
    assert_eq!(
        read_req(&store, &c, req.clone()),
        format!("{cart}\n\n{total}\n\nsrc/nowhere.ts is not a file in this worktree")
    );
    let (_, bytes) = read_many(&store, &c, &Repo::default(), &req, &mut Vec::new(), |r| {
        r.render().0
    })
    .unwrap();
    assert_eq!(bytes, CART.len());
    let _ = std::fs::remove_dir_all(&dir);
}

// --- read by a symbol name alone (decision 0076) ---

#[test]
fn a_symbol_name_alone_reads_its_one_definition_or_lists_several() {
    let price = "export function price(): number {\n  return 1;\n}\n";
    let mut files = vec![
        ("src/cart.ts", CART.to_string()),
        ("src/a.ts", price.to_string()),
        ("src/b.ts", price.to_string()),
        ("tests/price.test.ts", price.to_string()),
        (
            "tests/cart.test.ts",
            "export function emptyCart(): void {}\n".to_string(),
        ),
        ("src/doc.ts", "export class README {}\n".to_string()),
        ("README", "shop\n".to_string()),
        ("Makefile", "all:\n\techo shop\n".to_string()),
    ];
    let many: Vec<String> = (0..12).map(|i| format!("src/m{i:02}.ts")).collect();
    for path in &many {
        files.push((
            path.as_str(),
            "export function many(): void {}\n".to_string(),
        ));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let (dir, repo) = setup("by_name", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    // The answer of `path#symbol` with `locate`'s pointer line as its header.
    let with_header = |by_symbol: &str, header: &str| {
        let (_, rest) = by_symbol.split_once('\n').unwrap();
        format!("{header}\n{rest}")
    };

    // One definition in code beside one in a test file: the code one, headed by its pointer.
    let one = read_target(&store, &c, "emptyCart").unwrap();
    let cart = hash7(&repo, "src/cart.ts");
    assert_eq!(
        one,
        with_header(
            &read_target(&store, &c, "src/cart.ts#emptyCart").unwrap(),
            &format!("src/cart.ts:13-16  function emptyCart(): Cart  [{cart}]")
        )
    );

    // A qualified name, written as `locate` reads one: the header is `locate`'s first line.
    let total = with_header(
        &read_target(&store, &c, "src/cart.ts#Cart.total").unwrap(),
        find(&store, &c, "Cart.total").lines().next().unwrap(),
    );
    assert!(
        total.starts_with("src/cart.ts:8-10  Cart.total(): number  # Sum of the items.  ["),
        "{total}"
    );
    for name in ["Cart.total", "Cart::total", "Cart#total", "cart.Cart.total"] {
        assert_eq!(read_target(&store, &c, name).unwrap(), total, "{name}");
    }

    // Several: one line counting them, then their pointers, code before tests.
    let (a, b, t) = (
        hash7(&repo, "src/a.ts"),
        hash7(&repo, "src/b.ts"),
        hash7(&repo, "tests/price.test.ts"),
    );
    let several = format!(
        "price has 3 definitions:\n\
         src/a.ts:1-3  function price(): number  [{a}]\n\
         src/b.ts:1-3  function price(): number  [{b}]\n\
         tests/price.test.ts:1-3  function price(): number  [{t}]"
    );
    assert_eq!(read_target(&store, &c, "price").unwrap(), several);
    // At most ten pointers.
    let out = read_target(&store, &c, "many").unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "many has 12 definitions, the first 10:");
    assert_eq!(lines.len(), 11, "{out}");
    assert!(lines[1].starts_with("src/m00.ts:1-1  "), "{out}");

    // None: the error of a missing path, and one line saying no symbol has the name.
    assert_eq!(
        read_target(&store, &c, "Nowhere").unwrap_err().to_string(),
        "Nowhere is not a file in this worktree\nno symbol is named Nowhere either"
    );
    // A word a path of the view holds stays a path, and so does a path with a folder.
    for target in ["cart.ts", "src/nowhere.ts"] {
        assert_eq!(
            read_target(&store, &c, target).unwrap_err().to_string(),
            format!("{target} is not a file in this worktree")
        );
    }

    // A file whose name looks like an identifier is still read as the file, even when a
    // symbol has that name.
    let readme = read_target(&store, &c, "README").unwrap();
    assert_eq!(
        readme,
        format!("README:1-1  [{}]\nshop", hash7(&repo, "README"))
    );
    let make = read_target(&store, &c, "Makefile").unwrap();
    assert!(make.starts_with("Makefile:1-2  ["), "{make}");

    // Among several targets: each answers in its place; the list and a miss count no bytes.
    let mut missed = Vec::new();
    let (out, bytes) = read_many(
        &store,
        &c,
        &Repo::default(),
        &targets(&["emptyCart", "price", "Nowhere"]),
        &mut missed,
        |r| r.render().0,
    )
    .unwrap();
    assert_eq!(
        out,
        format!(
            "{one}\n\n{several}\n\nNowhere is not a file in this worktree no symbol is named \
             Nowhere either"
        )
    );
    assert_eq!(bytes, CART.len());
    // A target answered by name is missed as a path too, so an untracked file of that name
    // made since the last walk is still found (audit 39 F3).
    assert_eq!(missed, ["emptyCart", "price", "Nowhere"]);
    // A list alone counts no bytes.
    let (_, bytes) = read_many(
        &store,
        &c,
        &Repo::default(),
        &targets(&["price"]),
        &mut Vec::new(),
        |r| r.render().0,
    )
    .unwrap();
    assert_eq!(bytes, 0);
}

/// Audit 39: the forms around a symbol name alone (decision 0076).
#[test]
fn a_symbol_name_alone_in_its_other_forms() {
    let (dir, repo) = setup(
        "by_name_forms",
        &[
            ("src/cart.ts", CART),
            (
                "src/size.ts",
                "export function size(): number {\n  return 0;\n}\n\nexport class Box {\n  size(): number {\n    return 1;\n  }\n}\n",
            ),
            (
                "src/Box.ts",
                "export function size(): number {\n  return 5;\n}\n",
            ),
            (
                "tests/fixture.test.ts",
                "export function fixture(): void {}\nexport function helper(): void {}\n",
            ),
            ("tests/other.test.ts", "export function helper(): void {}\n"),
            ("src/util.rs", "pub fn parse_it() -> u32 {\n    1\n}\n"),
            ("src/shop/mod.rs", "pub fn open_it() {}\n"),
            (
                "app/models.py",
                "class User:\n    pass\n\n\ndef load_all():\n    return []\n",
            ),
            (
                "web/widgets/index.ts",
                "export function make(): number {\n  return 2;\n}\n",
            ),
            (
                "scripts/log.sh",
                "log::info() {\n  echo \"$1\"\n}\n\ninfo() {\n  echo \"$1\"\n}\n",
            ),
            ("src/w.ts", "export function widget(): void {}\n"),
            ("widget/a.ts", "export const a = 1;\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let read_ok = |t: &str| read_target(&store, &c, t).unwrap();
    let read_err = |t: &str| read_target(&store, &c, t).unwrap_err().to_string();

    // A target with `symbol` is never looked up by name.
    let with_symbol = Target {
        target: "emptyCart".into(),
        symbol: Some("x".into()),
        budget: None,
    };
    assert_eq!(
        read(&store, &c, &Repo::default(), &with_symbol)
            .unwrap_err()
            .to_string(),
        "emptyCart is not a file in this worktree"
    );
    // A parent no symbol has, and no file is named after: none.
    assert_eq!(
        read_err("Other.total"),
        "Other.total is not a file in this worktree\nno symbol is named Other.total either"
    );
    // A function and a method of one name: a list; the parent picks the method, and is not
    // loosened to the top-level `size` of `src/Box.ts` while a method of `Box` has the name.
    let sizes = read_ok("size");
    assert!(sizes.starts_with("size has 3 definitions:\n"), "{sizes}");
    assert!(
        read_ok("Box.size").starts_with("src/size.ts:6-8  Box.size(): number  ["),
        "{}",
        read_ok("Box.size")
    );
    // Only in test files: one is read, two are listed.
    assert!(
        read_ok("fixture").starts_with("tests/fixture.test.ts:1-1  function fixture(): void  ["),
        "{}",
        read_ok("fixture")
    );
    assert!(read_ok("helper").starts_with("helper has 2 definitions:\n"));
    // A target holding `\` is a path, never a name.
    for (target, path) in [
        ("src\\emptyCart", "src/emptyCart"),
        ("nowhere\\emptyCart", "nowhere/emptyCart"),
    ] {
        assert_eq!(
            read_err(target),
            format!("{path} is not a file in this worktree")
        );
    }
    // A symbol whose whole name holds a separator.
    // Read alone though `log.sh` also holds a top-level `info`: the module fallback is not
    // taken while a symbol's whole name is the word (audit 39 N3).
    let info = read_ok("log::info");
    assert!(info.starts_with("scripts/log.sh:1-3  "), "{info}");
    assert!(read_ok("info").starts_with("scripts/log.sh:5-7  "));
    // A top-level symbol by its module: the file's stem, or the folder of `mod.rs`,
    // `__init__.py` and `index.*`.
    for (name, at) in [
        ("util::parse_it", "src/util.rs:1-3  "),
        ("shop::open_it", "src/shop/mod.rs:1-1  "),
        ("models.User", "app/models.py:1-2  "),
        ("models.load_all", "app/models.py:5-6  "),
        ("widgets.make", "web/widgets/index.ts:1-3  "),
    ] {
        let out = read_ok(name);
        assert!(out.starts_with(at), "{name}: {out}");
    }
    // A folder wins over a name.
    assert_eq!(read_err("widget"), "widget is a folder, not a file");
    // A trailing `()` is left out, as `locate` does.
    assert_eq!(read_ok("emptyCart()"), read_ok("emptyCart"));
    assert_eq!(read_ok("Cart.total()"), read_ok("Cart.total"));
    // A list after another target, with too little budget left, is named as left out.
    let req = Request {
        targets: Some(vec!["src/cart.ts:2-2".into(), "size".into()]),
        budget: Some(20),
        ..Request::default()
    };
    let out = read_req(&store, &c, req);
    assert!(
        out.ends_with("\n… 1 more left out (budget 20): size"),
        "{out}"
    );
}

#[test]
fn a_plain_path_with_a_colon_is_a_path_unless_it_parses_as_a_pointer() {
    // Windows cannot hold `:` in a file name: the files live only in git's index, kept out of
    // the working tree with skip-worktree, and are served from their blobs.
    let (dir, repo) = setup("colon_path", &[("src/cart.ts", CART)]);
    let blob = dir.join("blob.txt");
    std::fs::write(&blob, "one\ntwo\n").unwrap();
    let h = git(&repo, &["hash-object", "-w", blob.to_str().unwrap()]);
    let no_ntfs = ["-c", "core.protectNTFS=false"];
    for name in ["docs/a:b.txt", "docs/x:1-2"] {
        let info = format!("100644,{h},{name}");
        git(
            &repo,
            &[
                &no_ntfs[..],
                &["update-index", "--add", "--cacheinfo", &info],
            ]
            .concat(),
        );
        git(
            &repo,
            &[&no_ntfs[..], &["update-index", "--skip-worktree", name]].concat(),
        );
    }
    git(&repo, &["commit", "-q", "-m", "colons"]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h7 = &h[..7];
    assert_eq!(
        read_target(&store, &c, "docs/a:b.txt").unwrap(),
        format!("docs/a:b.txt:1-2  [{h7}]\none\ntwo")
    );
    // `path:start-end` is always a pointer: this one names lines 1-2 of `docs/x`.
    assert_eq!(
        read_target(&store, &c, "docs/x:1-2")
            .unwrap_err()
            .to_string(),
        "docs/x is not a file in this worktree"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_default_budget_grows_with_the_targets_up_to_four_times() {
    let big = big();
    let (dir, repo) = setup(
        "read_budget",
        &[("src/big.ts", &big), ("src/cart.ts", CART)],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    // The answer without its `… ` lines, which the budget does not count.
    let body = |out: &str| -> usize {
        let kept: Vec<&str> = out.lines().filter(|l| !l.starts_with("… ")).collect();
        tokens(&kept.join("\n"))
    };
    // One target: the answer budget.
    let one = read_req(&store, &c, targets(&["src/big.ts#big"]));
    assert!(body(&one) <= 800 && body(&one) > 750, "{}", tokens(&one));
    // Two: twice it, all of it to the first; the second does not fit and is named.
    let two = read_req(
        &store,
        &c,
        targets(&["src/big.ts#big", "src/cart.ts#emptyCart"]),
    );
    assert!(body(&two) <= 1600 && body(&two) > 1550, "{}", body(&two));
    assert!(
        two.ends_with("\n… 1 more left out (budget 1600): src/cart.ts#emptyCart"),
        "{two}"
    );
    // Six: at most four times it.
    let six = read_req(
        &store,
        &c,
        targets(&[
            "src/big.ts#big",
            "src/cart.ts:8-10",
            "src/cart.ts#emptyCart",
            "src/cart.ts:1-1",
            "src/cart.ts#Cart",
            "src/cart.ts#Cart.total",
        ]),
    );
    assert!(body(&six) <= 3200 && body(&six) > 3150, "{}", body(&six));
    assert!(
        six.ends_with(
            "\n… 5 more left out (budget 3200): src/cart.ts:8-10, src/cart.ts#emptyCart, src/cart.ts:1-1, src/cart.ts#Cart, src/cart.ts#Cart.total"
        ),
        "{six}"
    );
    // Small targets all fit their default budget.
    let small = read_req(
        &store,
        &c,
        targets(&["src/cart.ts:8-10", "src/cart.ts#emptyCart"]),
    );
    assert!(!small.contains("left out"), "{small}");
    // An explicit budget is for the whole answer.
    let total = read_target(&store, &c, "src/cart.ts:8-10").unwrap();
    let cut = read_req(
        &store,
        &c,
        Request {
            budget: Some(tokens(&total) + 5),
            ..targets(&[
                "src/cart.ts:8-10",
                "src/cart.ts#emptyCart",
                "src/big.ts#big",
            ])
        },
    );
    assert_eq!(
        cut,
        format!(
            "{total}\n… 2 more left out (budget {}): src/cart.ts#emptyCart, src/big.ts#big",
            tokens(&total) + 5
        )
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Removes the loose object of `file`'s committed content.
fn remove_object(repo: &Path, file: &str) {
    let h = git(repo, &["hash-object", file]);
    std::fs::remove_file(repo.join(".git/objects").join(&h[..2]).join(&h[2..])).unwrap();
}

#[test]
fn a_blob_missing_from_the_object_database_fails_only_itself() {
    let (dir, repo) = setup(
        "missing_blob",
        &[
            ("src/a.ts", "export function alphaWidget() {}\n"),
            ("src/b.ts", "export function betaWidget() {}\n"),
            ("src/c.ts", "export function gammaWidget() {}\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    write(
        &repo,
        "src/d.ts",
        "export function deltaWidget() {}
",
    );
    write(
        &repo,
        "src/e.ts",
        "export function epsilonWidget() {}
",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    // An indexed blob gone: the text stage skips it, other targets still read. A new blob
    // gone before indexing: it stays pending, the rest is indexed.
    remove_object(&repo, "src/b.ts");
    remove_object(&repo, "src/d.ts");
    store::sync(&mut store, &c).unwrap();
    let stats = beacon::index::index_worktree(&mut store, &c).unwrap();
    assert_eq!((stats.indexed, stats.left_pending), (1, 1));
    let out = find(&store, &c, "widget");
    assert!(out.contains("src/a.ts:1-1"), "{out}");
    assert!(read_target(&store, &c, "src/a.ts:1-1").is_ok());
    assert!(find(&store, &c, "epsilonWidget").starts_with("src/e.ts:1-1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An untracked file another process holds open without sharing (Windows only: elsewhere
/// any file the user can see can be opened by root, which the Linux checks run as).
#[cfg(windows)]
#[test]
fn an_untracked_file_held_open_without_sharing_is_left_out() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, repo) = setup("locked", &[("src/a.ts", "export function alpha() {}\n")]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    write(&repo, "app.log", "alpha\n");
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(repo.join("app.log"))
        .unwrap();
    let c2 = refresh(&mut store, &repo);
    assert!(find(&store, &c2, "alpha").starts_with("src/a.ts:1-1"));
    assert!(read_target(&store, &c, "src/a.ts:1-1").is_ok());
    drop(held);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stale_file_pointer_is_not_taken_for_the_symbol_on_its_first_line() {
    let (dir, repo) = setup(
        "stale_file",
        &[
            (
                "src/a.ts",
                "export function first() {}\nexport function second() {}\n",
            ),
            ("docs/a.md", "# One\ntext\n# Two\nmore\n"),
        ],
    );
    let mut store = open_store(&dir);
    refresh(&mut store, &repo);
    let (code, doc) = (hash7(&repo, "src/a.ts"), hash7(&repo, "docs/a.md"));
    write(
        &repo,
        "src/a.ts",
        "export function first() {}\nexport function second() {}\nexport function third() {}\n",
    );
    write(&repo, "docs/a.md", "# One\ntext\n# Two\nmore\n# Three\n");
    let c = refresh(&mut store, &repo);
    for pointer in [
        format!("src/a.ts:1-2  file  [{code}]"),
        format!("docs/a.md:1-4  file  [{doc}]"),
    ] {
        let err = read_target(&store, &c, &pointer).unwrap_err().to_string();
        assert!(err.starts_with("stale pointer:"), "{pointer}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tracked_file_edited_since_the_last_refresh_is_not_read_at_its_old_hash() {
    let (dir, repo) = setup("edited_clean", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    assert!(read_target(&store, &c, "src/a.ts:1-1").is_ok());
    write(&repo, "src/a.ts", "export const a = 2;\n");
    let err = read_target(&store, &c, "src/a.ts:1-1").unwrap_err();
    assert!(
        err.to_string()
            .ends_with("changed since the last refresh; try again"),
        "{err}"
    );
    refresh(&mut store, &repo);
    assert!(
        read_target(&store, &c, "src/a.ts:1-1")
            .unwrap()
            .ends_with("a = 2;")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes `content` to `path` and gives it back its old modification time.
fn rewrite_keeping_mtime(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    let mtime = std::fs::metadata(&full).unwrap().modified().unwrap();
    std::fs::write(&full, content).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&full)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
}

/// Writes `content` to `path` with a modification time 10 seconds ago: past the sync's racy
/// window, so the sync keeps its stat and reuses its hash while the stat is unchanged.
fn write_aged(root: &Path, path: &str, content: &str) {
    write(root, path, content);
    std::fs::File::options()
        .write(true)
        .open(root.join(path))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10))
        .unwrap();
}

#[test]
fn a_stale_reused_hash_is_dropped_when_read_or_indexing_finds_it() {
    let (dir, repo) = setup("stale_stat", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    // Read: the sync reuses the old hash of an untracked file rewritten with the same stat.
    write_aged(&repo, "src/u.ts", "export const u = 1;\n");
    refresh(&mut store, &repo);
    rewrite_keeping_mtime(&repo, "src/u.ts", "export const u = 2;\n");
    refresh(&mut store, &repo);
    assert!(read_target(&store, &c, "src/u.ts:1-1").is_err());
    refresh(&mut store, &repo);
    assert!(
        read_target(&store, &c, "src/u.ts:1-1")
            .unwrap()
            .ends_with("u = 2;")
    );
    // Indexing: a file rewritten between the sync and the indexing.
    write_aged(&repo, "src/v.ts", "export const v = 1;\n");
    store::sync(&mut store, &c).unwrap();
    rewrite_keeping_mtime(&repo, "src/v.ts", "export const v = 2;\n");
    let first = beacon::index::index_worktree(&mut store, &c).unwrap();
    assert_eq!(first.left_pending, 1);
    store::sync(&mut store, &c).unwrap();
    let second = beacon::index::index_worktree(&mut store, &c).unwrap();
    assert_eq!((second.indexed, second.left_pending), (1, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_line_longer_than_the_budget_is_cut() {
    let long = format!("export const huge = \"{}\";\n", "x".repeat(300_000));
    let (dir, repo) = setup("long_line", &[("src/a.ts", &long)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = read_target(&store, &c, "src/a.ts:1-1").unwrap();
    assert!(tokens(&out) <= 800, "{} bytes", out.len());
    assert!(out.contains("export const huge = \"xxx"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn large_working_files_are_sized_before_they_are_read() {
    let (dir, repo) = setup("large_files", &[("src/a.ts", "export const a = 1;\n")]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let mut big = "export const big = 1;\n".to_string();
    big.push_str(&"// filler line of a large file\n".repeat(600_000));
    write(&repo, "src/big.ts", &big);
    store::sync(&mut store, &c).unwrap();
    let stats = beacon::index::index_worktree(&mut store, &c).unwrap();
    assert_eq!((stats.indexed, stats.skipped), (0, 1));
    let err = read_target(&store, &c, "src/big.ts:1-1").unwrap_err();
    assert_eq!(
        err.to_string(),
        "src/big.ts is larger than read serves (16 MiB)"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_has_the_kind_of_its_path_in_the_view() {
    let (dir, repo) = setup(
        "kind_by_path",
        &[
            ("dist/gen.ts", "export function genThing() {}\n"),
            ("tests/helper.ts", "export function helperThing() {}\n"),
            ("tests/twin.ts", "export function twinThing() {}\n"),
            ("src/a.ts", "export const a = 1;\n"),
        ],
    );
    let mut store = open_store(&dir);
    refresh(&mut store, &repo);
    git(&repo, &["mv", "dist/gen.ts", "src/gen.ts"]);
    git(&repo, &["mv", "tests/helper.ts", "src/helper.ts"]);
    // The same content at a test path and a code path.
    write(&repo, "src/twin.ts", "export function twinThing() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "moved"]);
    let c = refresh(&mut store, &repo);
    assert!(find(&store, &c, "genThing").starts_with("src/gen.ts:1-1"));
    assert!(find(&store, &c, "helperThing").starts_with("src/helper.ts:1-1"));
    let code = find(&store, &c, "twinThing");
    assert!(
        code.starts_with("src/twin.ts:1-1") && !code.contains("tests/"),
        "{code}"
    );
    let tests = find_kind(&store, &c, "twinThing", Kind::Tests);
    assert!(
        tests.starts_with("tests/twin.ts:1-1") && !tests.contains("src/"),
        "{tests}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_python_function_and_method_are_located_and_read() {
    let tools = "\"\"\"Command line tools.\"\"\"\n\n\ndef parse_args(argv: list) -> dict:\n    \"\"\"Reads the command line.\"\"\"\n    return {}\n\n\nclass Runner:\n    def start(self, job):\n        return job\n";
    let (dir, repo) = setup(
        "python",
        &[
            ("tools/cli.py", tools),
            ("stubs/net.pyi", "def connect(host: str) -> None: ...\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "tools/cli.py");
    assert_eq!(
        first_line(&find(&store, &c, "parse_args")),
        format!(
            "tools/cli.py:4-6  def parse_args(argv: list) -> dict  # Reads the command line.  [{h}]"
        )
    );
    assert_eq!(
        first_line(&find(&store, &c, "start")),
        format!("tools/cli.py:10-11  def Runner.start(self, job)  [{h}]")
    );
    let s = hash7(&repo, "stubs/net.pyi");
    assert_eq!(
        first_line(&find(&store, &c, "connect")),
        format!("stubs/net.pyi:1-1  def connect(host: str) -> None  [{s}]")
    );
    let by_symbol = |name: &str| {
        read(
            &store,
            &c,
            &Repo::default(),
            &Target {
                target: "tools/cli.py".into(),
                symbol: Some(name.into()),
                budget: None,
            },
        )
        .unwrap()
    };
    assert_eq!(
        by_symbol("parse_args"),
        format!(
            "tools/cli.py:4-6  [{h}]\ndef parse_args(argv: list) -> dict:\n    \"\"\"Reads the command line.\"\"\"\n    return {{}}"
        )
    );
    assert_eq!(
        by_symbol("Runner.start"),
        format!("tools/cli.py:10-11  [{h}]\n    def start(self, job):\n        return job")
    );
    assert_eq!(
        read_target(&store, &c, "tools/cli.py#parse_args").unwrap(),
        by_symbol("parse_args")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fourth audit L8: a Shell function whose name holds a `.` is read by its whole name, and
/// `Class.method` still names a method.
#[test]
fn a_dotted_shell_function_and_a_class_method_are_read_by_name() {
    let script = "#!/bin/bash\nfoo.bar() {\n  echo dotted\n}\nbar() {\n  echo plain\n}\n";
    let py = "class Runner:\n    def bar(self):\n        return 1\n\ndef bar():\n    return 2\n";
    let (dir, repo) = setup(
        "dotted",
        &[("scripts/dots.sh", script), ("tools/run.py", py)],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let (s, p) = (
        hash7(&repo, "scripts/dots.sh"),
        hash7(&repo, "tools/run.py"),
    );
    assert_eq!(
        read_target(&store, &c, "scripts/dots.sh#foo.bar").unwrap(),
        format!("scripts/dots.sh:2-4  [{s}]\nfoo.bar() {{\n  echo dotted\n}}")
    );
    assert_eq!(
        read_target(&store, &c, "tools/run.py#Runner.bar").unwrap(),
        format!("tools/run.py:2-3  [{p}]\n    def bar(self):\n        return 1")
    );
    assert!(
        read_target(&store, &c, "scripts/dots.sh#foo.baz")
            .unwrap_err()
            .to_string()
            .contains("no symbol named foo.baz")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_php_method_is_located_and_read() {
    let cart = "<?php\n\nnamespace Shop;\n\nclass Cart\n{\n    /** Adds one item. */\n    public function addItem(string $sku): void\n    {\n        $this->items[] = $sku;\n    }\n}\n";
    let (dir, repo) = setup("php", &[("src/Cart.php", cart)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = hash7(&repo, "src/Cart.php");
    assert_eq!(
        first_line(&find(&store, &c, "addItem")),
        format!(
            "src/Cart.php:8-11  public function Cart.addItem(string $sku): void  # Adds one item.  [{h}]"
        )
    );
    assert_eq!(
        read_target(&store, &c, "src/Cart.php#Cart.addItem").unwrap(),
        format!(
            "src/Cart.php:8-11  [{h}]\n    public function addItem(string $sku): void\n    {{\n        $this->items[] = $sku;\n    }}"
        )
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fourth audit M7: `path:N`, as grep -n and editors name a line, reads that line; another
/// almost-pointer says which forms `read` takes.
#[test]
fn m7_a_line_number_reads_that_line() {
    let (dir, repo) = setup("m7", &[("src/cart.ts", CART)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let line = read_target(&store, &c, "src/cart.ts:2-2").unwrap();
    assert_eq!(read_target(&store, &c, "src/cart.ts:2").unwrap(), line);
    for target in [
        "src/cart.ts:10-",
        "src/cart.ts:",
        "src/cart.ts:0",
        "src/cart.ts:-3",
    ] {
        assert_eq!(
            read_target(&store, &c, target).unwrap_err().to_string(),
            format!(
                "not a pointer or a file: {target:?}; read takes path:start-end, path:line, a \
                 path or path#symbol"
            )
        );
    }
    // A line past the end is the pointer's error.
    assert_eq!(
        read_target(&store, &c, "src/cart.ts:99")
            .unwrap_err()
            .to_string(),
        format!("src/cart.ts has only {} lines", CART.lines().count())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fourth audit M8: an absolute path inside the worktree, with either slash and any case of
/// the drive letter, reads as its repo-relative path; one outside says so.
#[test]
fn m8_an_absolute_path_inside_the_worktree_reads_as_its_relative_path() {
    let (dir, repo) = setup("m8", &[("src/cart.ts", CART)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let whole = read_target(&store, &c, "src/cart.ts").unwrap();
    let pointer = read_target(&store, &c, "src/cart.ts:2-2").unwrap();
    let symbol = read_target(&store, &c, "src/cart.ts#Cart.total").unwrap();
    let root = c.root.clone();
    let mut roots = vec![root.clone(), root.replace('/', "\\")];
    let b = root.as_bytes();
    if b.len() > 1 && b[1] == b':' {
        let swapped = if b[0].is_ascii_uppercase() {
            root.to_ascii_lowercase()[..1].to_string()
        } else {
            root.to_ascii_uppercase()[..1].to_string()
        };
        roots.push(format!("{swapped}{}", &root[1..]));
    }
    for r in &roots {
        let abs = format!("{r}/src/cart.ts");
        assert_eq!(read_target(&store, &c, &abs).unwrap(), whole, "{abs}");
        assert_eq!(
            read_target(&store, &c, &format!("{abs}:2-2")).unwrap(),
            pointer
        );
        assert_eq!(
            read_target(&store, &c, &format!("{abs}#Cart.total")).unwrap(),
            symbol
        );
    }
    let req = Request {
        targets: Some(vec![format!("{root}/src/cart.ts:2-2")]),
        target: Some(format!("{root}/src/cart.ts")),
        ..Request::default()
    };
    assert_eq!(read_req(&store, &c, req), format!("{whole}\n\n{pointer}"));
    let parent = root.rsplit_once('/').unwrap().0;
    let outside = format!("{parent}/other.ts");
    assert_eq!(
        read_target(&store, &c, &outside).unwrap_err().to_string(),
        format!("{outside} is outside this worktree ({root})")
    );
    assert_eq!(
        read_target(&store, &c, &root).unwrap_err().to_string(),
        format!("{root} is the worktree's root folder, not a file")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fourth audit M9 and M10: an empty file read by path answers its header alone; a file that
/// is not text is refused with the reason.
#[test]
fn m9_m10_empty_and_binary_files_by_plain_path() {
    let (dir, repo) = setup(
        "m9",
        &[
            ("src/empty.py", ""),
            ("bin.dat", "ab\0cd\n"),
            ("src/cart.ts", CART),
        ],
    );
    std::fs::write(repo.join("latin.txt"), b"caf\xe9\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    assert_eq!(
        read_target(&store, &c, "src/empty.py").unwrap(),
        format!(
            "src/empty.py:1-0  [{}]  (empty file)",
            hash7(&repo, "src/empty.py")
        )
    );
    assert_eq!(
        read_target(&store, &c, "bin.dat").unwrap_err().to_string(),
        "bin.dat is not a text file (it holds NUL bytes)"
    );
    // Second look F5: text that is not UTF-8 is served by plain path as by pointer.
    assert_eq!(
        read_target(&store, &c, "latin.txt").unwrap(),
        read_target(&store, &c, "latin.txt:1-1").unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Second look F5: `read` takes the absolute forms Windows and Git Bash write (`\\?\C:\...`,
/// `\\?\UNC\localhost\c$\...`, `\\localhost\c$\...`, an 8.3 short name, `/c/...`), resolves `.`
/// and `..` inside the worktree, and reads `path:L:C` (line and column) as line L.
#[test]
fn f5_read_takes_windows_and_git_bash_forms_dots_and_columns() {
    let (dir, repo) = setup("f5", &[("src/cart.ts", CART)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let read = |t: &str| read_target(&store, &c, t).map_err(|e| e.to_string());
    let whole = read("src/cart.ts").unwrap();
    let line = read("src/cart.ts:2-2").unwrap();
    let root = c.root.clone();
    for t in [
        "src/../src/cart.ts".to_string(),
        "./src/./cart.ts".to_string(),
        format!("{root}/src/../src/cart.ts"),
        format!("{root}/./src//cart.ts"),
    ] {
        assert_eq!(read(&t), Ok(whole.clone()), "{t}");
    }
    for t in [
        "src/cart.ts:2:5".to_string(),
        "src/../src/cart.ts:2".to_string(),
        format!("{root}/src/cart.ts:2:17"),
    ] {
        assert_eq!(read(&t), Ok(line.clone()), "{t}");
    }
    assert_eq!(
        read("../other.ts"),
        Err(format!("../other.ts is outside this worktree ({root})"))
    );
    let parent = root.rsplit_once('/').unwrap().0;
    assert_eq!(
        read(&format!("{root}/../other.ts")),
        Err(format!(
            "{parent}/other.ts is outside this worktree ({root})"
        ))
    );
    if root.as_bytes()[1] == b':' {
        let win = root.replace('/', "\\");
        let (drive, rest) = (&root[..1], &win[3..]);
        for t in [
            format!(r"\\?\{win}\src\cart.ts"),
            format!(r"\\?\UNC\localhost\{drive}$\{rest}\src\cart.ts"),
            format!(r"\\localhost\{drive}$\{rest}\src\cart.ts"),
            format!(r"\\127.0.0.1\{drive}$\{rest}\src\cart.ts"),
            format!("/{}/{}/src/cart.ts", drive.to_lowercase(), &root[3..]),
        ] {
            assert_eq!(read(&t), Ok(whole.clone()), "{t}");
        }
        assert_eq!(
            read(&format!(r"\\?\{win}\src\cart.ts:2-2")),
            Ok(line.clone())
        );
        // An 8.3 short name, where the volume makes them.
        let out = std::process::Command::new("cmd")
            .args(["/c", "for", "%I", "in", "(.)", "do", "@echo", "%~sI"])
            .current_dir(repo.join("src"))
            .output()
            .unwrap();
        let short = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if short.contains('~') {
            let t = format!(r"{short}\cart.ts");
            assert_eq!(read(&t), Ok(whole.clone()), "{t}");
            assert_eq!(read(&format!("{t}:2:5")), Ok(line.clone()), "{t}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0029, 2026-11-20: a query word of one or two letters and digits counts only at word
/// edges of names and paths (case changes and letter-digit edges included); longer words still
/// match inside words.
#[test]
fn a_short_word_matches_names_and_paths_only_at_word_edges() {
    let (dir, repo) = setup(
        "short",
        &[
            ("src/three.ts", "export function throughThree() {}\n"),
            ("src/hr/module.ts", "export function hrModule() {}\n"),
            ("src/panel.ts", "export function HRPanel() {}\n"),
            ("src/stage.ts", "export function stageS1() {}\n"),
            (
                "src/klass.ts",
                "export function class1() {}\nexport const S10 = 1;\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);

    let out = find(&store, &c, "hr");
    assert!(out.contains("function hrModule()"), "{out}");
    assert!(out.contains("function HRPanel()"), "{out}");
    assert!(out.contains("src/hr/module.ts"), "{out}");
    assert!(!out.contains("throughThree"), "{out}");
    assert!(!out.contains("src/three.ts"), "{out}");

    let out = find(&store, &c, "s1");
    assert!(out.contains("function stageS1()"), "{out}");
    assert!(!out.contains("class1"), "{out}");
    assert!(!out.contains("S10"), "{out}");

    // Three characters: still inside words.
    let out = find(&store, &c, "thr");
    assert!(out.contains("function throughThree()"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A3: with no kind asked, a query code has no hit for is answered from tests, then docs, under
/// one head line; an explicit kind and an answer from code stay as they were.
#[test]
fn nothing_in_code_falls_through_to_tests_then_docs() {
    let (dir, repo) = setup(
        "fallthrough",
        &[
            ("src/app.ts", "export function shipIt() {}\n"),
            ("src/app.test.ts", "function onlyInTests() {}\n"),
            ("docs/notes.md", "# Release\n\nfrobnicate the gizmo\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let h = |file: &str| hash7(&repo, file);
    assert_eq!(
        find(&store, &c, "shipIt"),
        format!("src/app.ts:1-1  function shipIt()  [{}]", h("src/app.ts"))
    );
    assert_eq!(
        find(&store, &c, "onlyInTests"),
        format!(
            "nothing in code; from tests:\nsrc/app.test.ts:1-1  function onlyInTests()  [{}]",
            h("src/app.test.ts")
        )
    );
    assert_eq!(
        find(&store, &c, "frobnicate"),
        format!(
            "nothing in code or tests; from docs:\ndocs/notes.md:1-3  Release  [{}]",
            h("docs/notes.md")
        )
    );
    assert_eq!(find(&store, &c, "zzzz"), "nothing found for \"zzzz\"");
    // An explicit kind does not fall through.
    assert_eq!(
        find_kind(&store, &c, "onlyInTests", Kind::Code),
        "nothing found for \"onlyInTests\""
    );
    // The line about a module that is no module comes first.
    let module = Query {
        module: Some("cart".into()),
        ..query("onlyInTests")
    };
    let out = locate(&store, &c, &Repo::default(), &module).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    assert!(lines[0].starts_with("this repo has no modules"), "{out}");
    assert_eq!(lines[1], "nothing in code; from tests:", "{out}");
    assert!(lines[2].starts_with("src/app.test.ts:1-1"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

const QUALIFIED_RS: &str = "pub struct SymbolGraph {}

impl SymbolGraph {
    pub fn build() -> SymbolGraph {
        SymbolGraph {}
    }
}

pub struct Other {}

impl Other {
    pub fn build() -> Other {
        Other {}
    }
}

pub fn build() {}
";

const QUALIFIED_PHP: &str = "<?php
namespace App\\Models;

class User
{
    public function find() {}
}

class Order
{
    public function find() {}
}
";

/// A4: a one-word query split on `.`, `::`, `->`, `#` or `\` finds the name with that parent
/// first; a parent no symbol has leaves the parts as terms; a dotted file name stays a path.
#[test]
fn a_qualified_name_finds_the_member_of_its_parent_first() {
    let (dir, repo) = setup(
        "qualified",
        &[
            ("src/graph.rs", QUALIFIED_RS),
            ("src/Models/User.php", QUALIFIED_PHP),
            ("src/cart.ts", CART),
            ("src/user.service.ts", "export function serve() {}\n"),
            ("src/service.ts", "export function userService() {}\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    for q in [
        "SymbolGraph::build",
        "SymbolGraph.build",
        "SymbolGraph#build",
    ] {
        let out = find(&store, &c, q);
        assert!(
            first_line(&out).starts_with("src/graph.rs:4-6  pub fn SymbolGraph.build()"),
            "{q}: {out}"
        );
    }
    let out = find(&store, &c, "Other::build");
    assert!(
        first_line(&out).starts_with("src/graph.rs:12-14  pub fn Other.build()"),
        "{out}"
    );
    for q in ["Cart.total", "Cart::total", "Cart#total", "cart.total()"] {
        let out = find(&store, &c, q);
        assert!(
            first_line(&out).starts_with("src/cart.ts:8-10  Cart.total(): number"),
            "{q}: {out}"
        );
    }
    let out = find(&store, &c, "User->find");
    assert!(first_line(&out).contains("User.find()"), "{out}");
    // A namespace is no parent: the class of that name comes first.
    let out = find(&store, &c, "App\\Models\\User");
    assert!(
        first_line(&out).starts_with("src/Models/User.php:4-7  class User"),
        "{out}"
    );
    // A module path: no symbol has the parent `graph`, so the parts are terms and the
    // functions named `build` in `src/graph.rs` cover both.
    let out = find(&store, &c, "graph::build");
    assert!(first_line(&out).starts_with("src/graph.rs:"), "{out}");
    assert!(first_line(&out).contains("build()"), "{out}");
    // A file name with dots stays a path.
    let out = find(&store, &c, "user.service.ts");
    assert!(
        first_line(&out).starts_with("src/user.service.ts:1-1  file"),
        "{out}"
    );
    assert!(!out.contains("src/service.ts"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

const GATE_RS: &str = "/// A whole read held back by the gate.
/// It keeps context small.
pub fn hold_back(path: &str) -> bool {
    path.is_empty()
}

// zebrafish notes

pub fn later() {}

#[cfg(test)]
mod tests {
    #[test]
    fn whole_read_held_back_once() {
        let held = \"whole read held back\";
        assert!(!held.is_empty(), \"whole read held back\");
    }

    #[test]
    fn whole_read_held_back_twice() {
        let held = \"whole read held back\";
        assert!(!held.is_empty(), \"whole read held back\");
    }

    #[test]
    fn whole_read_held_back_thrice() {
        let held = \"whole read held back\";
        assert!(!held.is_empty(), \"whole read held back\");
    }
}
";

/// A5: matching comment lines right above a symbol count for it, and test code inside a code
/// file ranks after the code of equal coverage.
#[test]
fn doc_comments_count_for_their_symbol_and_inline_tests_rank_after() {
    let (dir, repo) = setup(
        "doc-comments",
        &[
            ("src/gate.rs", GATE_RS),
            (
                "src/note.ts",
                "export class Note {\n  // Counts the frobs\n  // of each note.\n  count(): number {\n    return 1;\n  }\n}\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    for q in ["whole read held back", "held back"] {
        let out = find(&store, &c, q);
        let lines: Vec<&str> = out.lines().collect();
        assert!(
            lines[0].starts_with("src/gate.rs:3-5  pub fn hold_back(path: &str) -> bool"),
            "{q}: {out}"
        );
        assert!(!out.contains("src/gate.rs:1-1"), "{q}: {out}");
        assert!(
            out.contains("tests.whole_read_held_back_once"),
            "{q}: {out}"
        );
    }
    // A single term: the test functions named after it still come after the code.
    let out = find(&store, &c, "held");
    assert!(
        first_line(&out).starts_with("src/gate.rs:3-5  pub fn hold_back"),
        "{out}"
    );
    // A comment a blank line keeps from the symbol stays a line of its own.
    let out = find(&store, &c, "zebrafish");
    assert!(
        first_line(&out).starts_with("src/gate.rs:7-7  // zebrafish notes"),
        "{out}"
    );
    // A comment above a method inside its class counts for the method.
    let out = find(&store, &c, "frobs");
    assert!(
        first_line(&out).starts_with("src/note.ts:4-6  Note.count(): number"),
        "{out}"
    );
    // A test function named exactly by the query is a stage-1 hit: still first in code.
    let tests = find_kind(&store, &c, "whole_read_held_back_once", Kind::Code);
    assert!(
        first_line(&tests).starts_with("src/gate.rs:13-17  fn tests.whole_read_held_back_once()"),
        "{tests}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 N1: a dotted word with a numeric part, or whose parts leave no term of 3 or more
/// characters, stays one word: code finds it as written, with no fall-through head line.
#[test]
fn a_version_or_decimal_stays_one_word() {
    let (dir, repo) = setup(
        "dotted-literals",
        &[
            (
                "src/version.ts",
                "export function apiBase() {\n  return \"/api/v1.2/items\";\n}\n",
            ),
            (
                "src/ratio.ts",
                "export function shrink(x: number) {\n  return x * 0.75;\n}\n",
            ),
            (
                "src/release.ts",
                "export function releases() {\n  return [\"v2.10\", \"10.0.1\"];\n}\n",
            ),
            (
                "docs/notes.md",
                "# Notes\n\nv1.2 and 0.75 and v2.10 and 10.0.1\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    for (q, want) in [
        ("v1.2", "src/version.ts:1-3  function apiBase()"),
        ("0.75", "src/ratio.ts:1-3  function shrink(x: number)"),
        ("v2.10", "src/release.ts:1-3  function releases()"),
        ("10.0.1", "src/release.ts:1-3  function releases()"),
    ] {
        let out = find(&store, &c, q);
        assert!(first_line(&out).starts_with(want), "{q}: {out}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 N5: a Rust module file named `tests.rs` or `test.rs` is test code as a whole, as
/// the items of a module named `tests` are.
#[test]
fn a_test_module_in_its_own_file_ranks_after_the_code() {
    let (dir, repo) = setup(
        "out-of-line-tests",
        &[
            (
                "src/foo.rs",
                "pub fn real() {}\n\n#[cfg(test)]\nmod tests;\n",
            ),
            (
                "src/foo/tests.rs",
                "pub fn make_glorp_fixture() {}\n\n#[test]\nfn glorp_case() {}\n",
            ),
            ("src/zzzzzzzz/zz.rs", "pub fn make_glorp_value() {}\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "glorp");
    assert!(
        first_line(&out).starts_with("src/zzzzzzzz/zz.rs:1-1  pub fn make_glorp_value()"),
        "{out}"
    );
    assert!(out.contains("make_glorp_fixture"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 N6: a run of comment lines longer than 30 lines counts for no symbol; its matching
/// lines stay lines of their own.
#[test]
fn a_comment_run_longer_than_thirty_lines_counts_for_nothing() {
    let mut licence: String = (1..=40)
        .map(|i| {
            if i == 1 || i == 35 {
                "// licence zorblat terms\n".to_string()
            } else {
                format!("// licence line {i}\n")
            }
        })
        .collect();
    licence.push_str("pub fn second() -> u32 {\n    2\n}\n");
    let (dir, repo) = setup("long-comment", &[("src/lic.rs", &licence)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "zorblat");
    assert!(!out.contains("fn second"), "{out}");
    assert!(
        first_line(&out).starts_with("src/lic.rs:1-1  // licence zorblat terms"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0072: a line of an import statement covers terms only through its path, so the
/// definitions of the names it lists rank before it; it stays in the answer.
#[test]
fn import_lines_rank_after_the_definitions_they_name() {
    let (dir, repo) = setup(
        "import-lines",
        &[
            (
                "src/shop/cart.ts",
                "export function addItem(id: string): void {\n  return;\n}\n",
            ),
            (
                "src/shop/price.ts",
                "export function totalPrice(): number {\n  return 0;\n}\n",
            ),
            (
                "src/shop/stock.ts",
                "export function reserveStock(): void {\n  return;\n}\n",
            ),
            (
                "src/shop/checkout.ts",
                "import { addItem, totalPrice } from './cart.js';\nimport {\n  reserveStock, totalPrice as total,\n} from './stock.js';\n\nexport function pay(): void {\n  return;\n}\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "addItem totalPrice");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("src/shop/cart.ts:1-3  function addItem")
            || lines[0].starts_with("src/shop/price.ts:1-3  function totalPrice"),
        "{out}"
    );
    assert!(lines[1].starts_with("src/shop/"), "{out}");
    assert!(!lines[1].starts_with("src/shop/checkout.ts"), "{out}");
    assert!(
        out.contains("src/shop/checkout.ts:1-1  import { addItem, totalPrice }"),
        "{out}"
    );
    // A continuation line of a multi-line import counts the same.
    let out = find(&store, &c, "reserveStock totalPrice");
    assert!(
        !first_line(&out).starts_with("src/shop/checkout.ts"),
        "{out}"
    );
    assert!(
        out.contains("src/shop/checkout.ts:3-3  reserveStock, totalPrice as total,"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 37 (decision 0072): the import heads are those of the file's language, so a `from`
/// clause in an SQL file keeps the terms of its line.
#[test]
fn a_from_clause_in_sql_is_no_import() {
    let (dir, repo) = setup(
        "sql-from",
        &[
            (
                "src/reports/summary.sql",
                "select o.id, c.name\nfrom orders o join customers c on c.id = o.customer_id\nwhere o.total > 0;\n",
            ),
            (
                "src/shop/list.ts",
                "export function listCustomers(): string[] {\n  return [];\n}\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "orders customers");
    assert!(
        first_line(&out).starts_with("src/reports/summary.sql:2-2  from orders o join customers"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0074, audit 37 S3: a text hit's line over 160 characters is cut with `…` too.
#[test]
fn a_long_text_line_is_cut_in_the_pointer() {
    let columns: Vec<String> = (0..30).map(|i| format!("o.field{i}")).collect();
    let source = format!(
        "select {} from orders o join customers c on c.id = o.customer_id;\n",
        columns.join(", ")
    );
    let (dir, repo) = setup("long-text-line", &[("src/reports/wide.sql", &source)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "orders customers");
    let line = first_line(&out);
    let body = line
        .strip_prefix("src/reports/wide.sql:1-1  ")
        .and_then(|l| l.rsplit_once("  ["))
        .map(|(b, _)| b)
        .unwrap_or_else(|| panic!("{out}"));
    assert!(body.starts_with("select o.field0, o.field1"), "{out}");
    assert!(body.ends_with('…'), "{out}");
    assert_eq!(body.chars().count(), 161, "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0074: a pointer's body (signature and doc) is cut to 160 characters, with `…`.
#[test]
fn a_long_signature_is_cut_in_the_pointer() {
    let params: Vec<String> = (0..30).map(|i| format!("field{i}: string")).collect();
    let source = format!(
        "/** Builds the shop's order from every field of the form. */\nexport function buildOrder({}): void {{\n  return;\n}}\n",
        params.join(", ")
    );
    let (dir, repo) = setup("long-signature", &[("src/order.ts", &source)]);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "buildOrder");
    let line = first_line(&out);
    let body = line
        .strip_prefix("src/order.ts:2-4  ")
        .and_then(|l| l.rsplit_once("  ["))
        .map(|(b, _)| b)
        .unwrap_or_else(|| panic!("{out}"));
    assert!(
        body.starts_with("function buildOrder(field0: string"),
        "{out}"
    );
    assert!(body.ends_with('…'), "{out}");
    assert_eq!(body.chars().count(), 161, "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 N7: test code the `uses` row lists (a `#[cfg(test)]` module of another name, a
/// top-level `#[test]`, a file under `#![cfg(test)]`) ranks after the code of equal coverage.
#[test]
fn test_code_from_the_uses_row_ranks_after_the_code() {
    let (dir, repo) = setup(
        "uses-row-tests",
        &[
            (
                "src/frob.rs",
                "#[cfg(test)]\nmod checks {\n    #[test]\n    fn frob_one() {}\n}\n\n#[test]\nfn frob_top() {}\n\npub fn frob_two() -> u32 {\n    2\n}\n",
            ),
            ("src/frob_all.rs", "#![cfg(test)]\n\npub fn frob_six() {}\n"),
            ("src/zzzz/deep/frob_code.rs", "fn frob_eight() {}\n"),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    let out = find(&store, &c, "frob");
    let lines: Vec<&str> = out.lines().collect();
    let at = |name: &str| {
        lines
            .iter()
            .position(|l| l.contains(name))
            .unwrap_or_else(|| panic!("{name} not in {out}"))
    };
    for code in ["frob_two", "frob_eight"] {
        for test in ["checks.frob_one", "frob_top", "frob_six"] {
            assert!(at(code) < at(test), "{code} before {test}: {out}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 N4: the symbol stage on 4,000 Rust files, each with an inline test module. Prints
/// its median and least time for each query (the trace's `symbols` lap); run with
/// `cargo test --release --test it -- --ignored --nocapture locate::rust_inline_tests_timing`.
#[test]
#[ignore]
fn rust_inline_tests_timing() {
    let files: Vec<(String, String)> = (0..4000)
        .map(|i| {
            (
                format!("src/m{}/thing{i}.rs", i % 40),
                format!(
                    "/// Builds thing {i}.\npub fn build{i}() -> u32 {{\n    {i}\n}}\n\npub struct Item{i};\n\nimpl Item{i} {{\n    pub fn new() -> Self {{\n        Item{i}\n    }}\n}}\n\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn builds_item() {{\n        assert_eq!(super::build{i}(), {i});\n    }}\n}}\n"
                ),
            )
        })
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let (dir, repo) = setup("rust-timing", &refs);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    for q in ["build", "new", "build works", "builds item"] {
        find(&store, &c, q);
        // The symbol stage's lap from the trace, over 15 calls.
        let mut times: Vec<f64> = (0..15)
            .map(|_| {
                beacon::trace::begin();
                find(&store, &c, q);
                let line = beacon::trace::end().unwrap();
                let lap = line
                    .split_whitespace()
                    .find_map(|w| w.strip_prefix("symbols="));
                lap.unwrap().parse().unwrap()
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!(
            "{q:>12}: symbol stage median {:.1} ms, min {:.1} ms",
            times[7], times[0]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Audit 14 Q1: a qualified name whose parts are all short still finds its definition first;
/// a literal such as `v1.x`, whose parts give no term of 3 or more characters, is still found
/// as written by the text stage.
#[test]
fn a_short_qualified_name_finds_its_definition() {
    let (dir, repo) = setup(
        "short-qualified",
        &[
            (
                "src/db.ts",
                "export class Db {\n  id() {\n    return 1;\n  }\n}\n",
            ),
            (
                "src/lib.rs",
                "pub mod fs {\n    pub fn rm(p: &str) {}\n}\n\npub mod io {\n    pub fn ok() -> u8 {\n        1\n    }\n}\n",
            ),
            ("src/main.rs", "fn main() {\n    crate::fs::rm(\"a\");\n}\n"),
            (
                "src/ver.ts",
                "export function apiX() {\n  return \"/api/v1.x/items\";\n}\n",
            ),
            (
                "docs/notes.md",
                "# Notes\n\nDb.id, Db#id, io::ok, fs::rm and v1.x\n",
            ),
        ],
    );
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    for (q, want) in [
        ("Db.id", "src/db.ts:2-4  Db.id()"),
        ("Db#id", "src/db.ts:2-4  Db.id()"),
        ("io::ok", "src/lib.rs:6-8  pub fn io.ok() -> u8"),
        ("fs::rm", "src/lib.rs:2-2  pub fn fs.rm(p: &str)"),
        ("v1.x", "src/ver.ts:1-3  function apiX()"),
    ] {
        let out = find(&store, &c, q);
        assert!(first_line(&out).starts_with(want), "{q}: {out}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 0083: a query naming an identifier defined under exactly that name in two or more
/// files gets one line naming those files, in answer order, before the pointers; a name defined
/// in one file, another case, a longer name and a query of several words get none.
#[test]
fn a_name_defined_in_several_files_gets_one_line_naming_them() {
    let mut files: Vec<(String, String)> = vec![
        (
            "src/a/store.ts".into(),
            "export function save() {}\n".into(),
        ),
        (
            "src/b/store.ts".into(),
            "export function save() {}\n".into(),
        ),
        (
            "src/cart.ts".into(),
            "export class Cart {\n  save() {}\n}\n".into(),
        ),
        ("src/d.ts".into(), "export function saveAll() {}\n".into()),
        ("src/e.ts".into(), "export function Save() {}\n".into()),
    ];
    for i in 0..7 {
        files.push((
            format!("src/load{i}.ts"),
            "export function load() {}\n".into(),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let (dir, repo) = setup("lookalikes", &files);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);

    let out = find(&store, &c, "save");
    let line = first_line(&out);
    assert!(
        line.starts_with("`save` is defined in 3 files: ") && line.ends_with(" (pick by path)"),
        "{out}"
    );
    for path in ["src/a/store.ts", "src/b/store.ts", "src/cart.ts"] {
        assert!(line.contains(path), "{path}: {out}");
    }
    assert!(
        !line.contains("src/d.ts") && !line.contains("src/e.ts"),
        "{out}"
    );
    // Past five files, the rest are counted.
    let out = find(&store, &c, "load");
    let line = first_line(&out);
    assert!(
        line.starts_with("`load` is defined in 7 files: ")
            && line.ends_with(", … 2 more (pick by path)"),
        "{out}"
    );
    assert_eq!(line.matches("src/load").count(), 5, "{out}");
    // One file defines these: no line.
    for q in ["saveAll", "Cart.save", "save store"] {
        let out = find(&store, &c, q);
        assert!(!out.contains("is defined in"), "{q}: {out}");
    }
}
