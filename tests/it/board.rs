//! The card map's `graph.board` (decision 0080): each level, the grouping and its limits, the
//! descriptions, the front door, what changed against `HEAD`, the errors and empty states, and
//! the command's text and JSON. Everything runs on throwaway git repos with synthetic code.

use crate::common;

use beacon::ops::Ops;
use common::{Guard, git, stdout, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh folder holding `repo/` (with `files` committed) and `home/`, with `profile` as the
/// repo's home profile when given.
fn setup(name: &str, files: &[(String, String)], profile: Option<&str>) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("board", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    if let Some(p) = profile {
        write(&home, "profiles/repo.toml", p);
    }
    (repo, home)
}

fn owned(files: &[(&str, &str)]) -> Vec<(String, String)> {
    files
        .iter()
        .map(|(p, c)| (p.to_string(), c.to_string()))
        .collect()
}

const MANIFEST_PROFILE: &str = "[modules]\nadapter = \"manifest\"\nroots = [\"src/*\"]\n";

/// Three modules by the manifest adapter (`shop` and `admin` import `core`), a test, and a file
/// in no module that imports `shop`.
fn modules_project() -> Vec<(String, String)> {
    owned(&[
        (
            "src/core/manifest.ts",
            "/** Prices   and\n   totals. */\nexport default { kind: 'domain' };\n",
        ),
        (
            "src/core/price.ts",
            "/** The price of n items. */\nexport function price(n: number): number {\n  return n;\n}\n\
             export function unused(): number {\n  return 0;\n}\n",
        ),
        ("src/core/index.ts", "export * from './price';\n"),
        (
            "src/shop/manifest.ts",
            "export default { kind: 'feature', requires: ['core'] };\n",
        ),
        (
            "src/shop/cart.ts",
            "import { price } from '../core';\n\n/** A cart. */\nexport class Cart {\n  total(): number {\n    return price(2);\n  }\n  \
             empty(): boolean {\n    return true;\n  }\n}\nexport function cartTotal(): number {\n  return new Cart().total();\n}\n",
        ),
        (
            "src/shop/cart.test.ts",
            "import { cartTotal } from './cart';\ntest('t', () => cartTotal());\n",
        ),
        (
            "src/admin/manifest.ts",
            "export default { kind: 'feature' };\n",
        ),
        (
            "src/admin/report.ts",
            "import { price } from '../core/price';\n\nexport const report = () => price(1);\n",
        ),
        (
            "src/loose.ts",
            "import { cartTotal } from './shop/cart';\nexport const loose = cartTotal();\n",
        ),
        ("README.md", "# Shop\n"),
    ])
}

fn ask(ops: &Ops, root: &Path, mut params: Value) -> Value {
    params["cwd"] = json!(root.to_string_lossy());
    ops.handle("graph.board", params).unwrap()
}

fn ask_err(ops: &Ops, root: &Path, mut params: Value) -> String {
    params["cwd"] = json!(root.to_string_lossy());
    format!("{:#}", ops.handle("graph.board", params).unwrap_err())
}

/// The cards' labels, in the answer's order.
fn labels(v: &Value) -> Vec<String> {
    v["inside"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["label"].as_str().unwrap().to_string())
        .collect()
}

/// A card by its label.
fn card<'v>(v: &'v Value, label: &str) -> &'v Value {
    v["inside"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["label"] == json!(label))
        .unwrap_or_else(|| panic!("no card {label} in {}", v["inside"]))
}

/// The links as `from label -> to label: count`, sorted.
fn links(v: &Value) -> Vec<String> {
    let mut names = std::collections::HashMap::new();
    for key in ["inside", "used_by", "uses"] {
        for x in v[key].as_array().unwrap() {
            names.insert(
                x["id"].as_str().unwrap().to_string(),
                x["label"].as_str().unwrap().to_string(),
            );
        }
    }
    let mut out: Vec<String> = v["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            format!(
                "{} -> {}: {}",
                names[l["from"].as_str().unwrap()],
                names[l["to"].as_str().unwrap()],
                l["count"]
            )
        })
        .collect();
    out.sort();
    out
}

/// Pills of a side as `label · count`.
fn pills(v: &Value, side: &str) -> Vec<String> {
    v[side]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| format!("{} · {}", p["label"].as_str().unwrap(), p["count"]))
        .collect()
}

#[test]
fn each_level_of_a_repo_with_modules() {
    let (repo, home) = setup("levels", &modules_project(), Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();

    // The repo: one card per module, then the files in no module.
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(v["level"], json!("repo"));
    assert_eq!(v["defines"], json!("3 modules · 9 code and test files"));
    assert_eq!(labels(&v), ["admin", "core", "shop", "(no module)"]);
    let core = card(&v, "core");
    assert_eq!(core["kind"], json!("module"));
    assert_eq!(core["sub"], json!("domain"));
    assert_eq!(core["open"], json!({"module": "core"}));
    assert_eq!(core["doc"], json!("Prices and totals."));
    assert_eq!(core["files"], json!(3));
    // A module's card counts its files in its footer: `defines` names the largest only.
    assert_eq!(core["defines"], json!("largest: price.ts, manifest.ts"));
    assert_eq!(card(&v, "(no module)")["open"], json!({"folder": ""}));
    assert_eq!(
        links(&v),
        [
            "(no module) -> shop: 1",
            "admin -> core: 1",
            "shop -> core: 1"
        ]
    );
    assert!(v["used_by"].as_array().unwrap().is_empty() && v["uses"] == json!([]));
    // The front door: what is used from outside the card, most first; none unused.
    assert_eq!(
        card(&v, "core")["front"],
        json!([{"name": "price", "uses": 2}])
    );
    assert_eq!(
        card(&v, "shop")["front"],
        json!([{"name": "cartTotal", "uses": 1}])
    );

    // A module: its files, what imports into it and what it imports.
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(v["level"], json!("module"));
    assert_eq!(v["title"], json!("shop"));
    assert_eq!(v["module"], json!("shop"));
    assert_eq!(labels(&v), ["cart.test.ts", "cart.ts", "manifest.ts"]);
    let cart = card(&v, "cart.ts");
    assert_eq!(cart["kind"], json!("code"));
    assert_eq!(cart["sub"], json!("src/shop"));
    assert_eq!(cart["open"], json!({"file": "src/shop/cart.ts"}));
    assert_eq!(cart["path"], json!("src/shop/cart.ts"));
    assert_eq!(cart["line"], json!(1));
    // A file's doc: its first exported symbol's that has one; `defines` its largest symbols.
    assert_eq!(cart["doc"], json!("A cart."));
    assert_eq!(cart["defines"], json!("defines Cart, cartTotal"));
    assert_eq!(card(&v, "cart.test.ts")["kind"], json!("test"));
    assert_eq!(pills(&v, "used_by"), ["(no module) · 1"]);
    assert_eq!(pills(&v, "uses"), ["core · 1"]);
    assert_eq!(
        links(&v),
        [
            "(no module) -> cart.ts: 1",
            "cart.test.ts -> cart.ts: 1",
            "cart.ts -> core: 1"
        ]
    );
    assert_eq!(v["used_by"][0]["open"], json!({"folder": ""}));
    assert_eq!(v["uses"][0]["open"], json!({"module": "core"}));
    // The front door of a file counts uses from other files only: `total` is used by its own
    // file's `cartTotal`.
    assert_eq!(cart["front"], json!([{"name": "cartTotal", "uses": 2}]));

    // The files in no module, as a folder level from the root.
    let v = ask(&ops, &repo, json!({"folder": ""}));
    assert_eq!(v["level"], json!("folder"));
    assert_eq!(v["title"], json!("(no module)"));
    assert_eq!(labels(&v), ["loose.ts"]);
    assert_eq!(pills(&v, "uses"), ["shop · 1"]);

    // A file: its top-level symbols, a class card holding its methods.
    let v = ask(&ops, &repo, json!({"file": "src/shop/cart.ts"}));
    assert_eq!(v["level"], json!("file"));
    assert_eq!(v["title"], json!("src/shop/cart.ts"));
    assert_eq!(v["module"], json!("shop"));
    assert_eq!(v["doc"], json!("A cart."));
    assert_eq!(labels(&v), ["Cart", "cartTotal"]);
    let class = card(&v, "Cart");
    assert_eq!(class["kind"], json!("symbol"));
    assert_eq!(class["symbols"], json!(2));
    assert_eq!(class["doc"], json!("A cart."));
    assert_eq!(class["defines"], json!("class Cart"));
    assert_eq!(class["line"], json!(4));
    assert_eq!(class["target"], json!("src/shop/cart.ts:4-11#Cart"));
    assert_eq!(class["open"], json!(null));
    assert_eq!(
        links(&v)
            .iter()
            .filter(|l| l.starts_with("cartTotal -> Cart"))
            .count(),
        1
    );
    assert_eq!(
        pills(&v, "used_by"),
        ["src/loose.ts · 1", "src/shop/cart.test.ts · 1"]
    );
    // The barrel it imports, and the file defining what it uses through it.
    assert_eq!(
        pills(&v, "uses"),
        ["src/core/index.ts · 1", "src/core/price.ts · 1"]
    );
    assert_eq!(v["used_by"][1]["kind"], json!("test"));
}

#[test]
fn errors_and_empty_states() {
    let (repo, home) = setup("errors", &modules_project(), Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    assert_eq!(
        ask_err(&ops, &repo, json!({"module": "nope"})),
        "no module named nope; modules: admin, core, shop"
    );
    assert_eq!(
        ask_err(&ops, &repo, json!({"module": "core", "folder": "src/shop"})),
        "no code or test file under src/shop/ in module core"
    );
    assert_eq!(
        ask_err(&ops, &repo, json!({"file": "src/none.ts"})),
        format!(
            "no file src/none.ts in {}",
            beacon::git::discover(&repo).unwrap().root
        )
    );
    assert_eq!(
        ask_err(&ops, &repo, json!({"file": "README.md"})),
        "README.md is a docs file; the board shows code and test files"
    );

    // An empty repo: nothing inside.
    let (empty, home) = setup("empty", &owned(&[("README.md", "# Empty\n")]), None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &empty, json!({}));
    assert_eq!(v["inside"], json!([]));
    assert_eq!(v["defines"], json!("0 code and test files, by folder"));
    assert_eq!(
        beacon::graph::render("graph.board", &v),
        "repo repo: 0 code and test files, by folder\nnothing inside: no code or test files"
    );
    assert_eq!(
        ask_err(&ops, &empty, json!({"module": "core"})),
        "this repo has no modules (no profile with a module adapter)"
    );
}

/// A repo shaped like a Rust project with no module adapter: many files right in `src/`,
/// three folders under it, and tests.
fn rust_shaped() -> Vec<(String, String)> {
    let mut files = Vec::new();
    for i in 0..20 {
        files.push((
            format!("src/part{i:02}.rs"),
            format!("pub fn part{i}() {{}}\n"),
        ));
    }
    for dir in ["index", "imports", "store"] {
        for i in 0..3 {
            files.push((
                format!("src/{dir}/m{i}.rs"),
                format!("pub fn {dir}{i}() {{}}\n"),
            ));
        }
    }
    for i in 0..6 {
        files.push((format!("tests/it/t{i}.rs"), format!("fn t{i}() {{}}\n")));
    }
    files
}

#[test]
fn a_repo_without_modules_groups_its_folders() {
    let (repo, home) = setup("folders", &rust_shaped(), None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(v["defines"], json!("35 code and test files, by folder"));
    // `src/` and `tests/`: the root's only folders; one card each.
    assert_eq!(labels(&v), ["src/", "tests/"]);
    let src = card(&v, "src/");
    assert_eq!(src["open"], json!({"folder": "src"}));
    assert_eq!(src["path"], json!("src/"));
    assert_eq!(src["files"], json!(29));
    // Inside src: its folders, and the files right in it as one card.
    let v = ask(&ops, &repo, json!({"folder": "src"}));
    assert_eq!(v["title"], json!("src/"));
    assert_eq!(
        labels(&v),
        ["imports/", "index/", "store/", "(files in src)"]
    );
    let direct = card(&v, "(files in src)");
    assert_eq!(direct["open"], json!({"folder": "src", "direct": true}));
    assert_eq!(direct["files"], json!(20));
    // That card's level: only the files right in src.
    let v = ask(&ops, &repo, json!({"folder": "src", "direct": true}));
    assert_eq!(v["title"], json!("(files in src)"));
    assert_eq!(v["inside"].as_array().unwrap().len(), 20);
    assert!(labels(&v).iter().all(|l| l.starts_with("part")));
    // The tests folder: 6 files, one card each, all under one deeper folder.
    let v = ask(&ops, &repo, json!({"folder": "tests"}));
    assert_eq!(labels(&v).len(), 6);
    assert_eq!(card(&v, "t0.rs")["sub"], json!("tests/it"));
}

#[test]
fn single_child_folders_collapse_and_more_than_sixty_cards_fold() {
    // 30 files under one chain of single folders: the cards are its 3 deepest folders.
    let mut files = Vec::new();
    for dir in ["x", "y", "z"] {
        for i in 0..10 {
            files.push((
                format!("deep/chain/of/{dir}/f{i}.ts"),
                format!("export const {dir}{i} = {i};\n"),
            ));
        }
    }
    let (repo, home) = setup("collapse", &files, None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(labels(&v), ["x/", "y/", "z/"]);
    assert_eq!(card(&v, "x/")["sub"], json!("deep/chain/of/x/"));

    // 70 folders of two files each; the files of `hub/` import one file of each of the first
    // ten folders, so those ten and the hub are the most connected and stay.
    let mut files = Vec::new();
    for i in 0..70 {
        for j in 0..2 {
            files.push((
                format!("src/d{i:02}/f{j}.ts"),
                format!("export const d{i}f{j} = 1;\n"),
            ));
        }
    }
    let imports: String = (0..10)
        .map(|i| format!("import {{ d{i}f0 }} from '../d{i:02}/f0';\n"))
        .collect();
    files.push(("src/hub/a.ts".into(), imports.clone()));
    files.push(("src/hub/b.ts".into(), imports));
    let (repo, home) = setup("fold", &files, None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({"folder": "src"}));
    let inside = v["inside"].as_array().unwrap();
    assert_eq!(inside.len(), 60);
    assert_eq!(v["inside_more"], json!(12));
    let more = inside.last().unwrap();
    assert_eq!(more["kind"], json!("more"));
    assert_eq!(more["label"], json!("12 more"));
    assert_eq!(more["files"], json!(24));
    let names = labels(&v);
    for i in 0..10 {
        assert!(names.contains(&format!("d{i:02}/")), "{names:?}");
    }
    assert!(names.contains(&"hub/".to_string()), "{names:?}");
    // The least connected are folded, ties by path: the last folders by name.
    let folded: Vec<&str> = v["folded"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["label"].as_str().unwrap())
        .collect();
    assert_eq!(folded.len(), 12);
    assert_eq!(folded[0], "d58/");
    assert_eq!(folded[11], "d69/");
    assert_eq!(v["folded"][0]["open"], json!({"folder": "src/d58"}));
}

#[test]
fn at_most_twelve_pills_a_side() {
    // A file imported by 15 files of 15 folders: its folder's level has 15 sibling folders as
    // pills, 12 shown, the most importing first.
    let mut files = vec![(
        "lib/core/base.ts".to_string(),
        "export const base = 1;\n".to_string(),
    )];
    for i in 0..15 {
        let n = if i < 3 { 2 } else { 1 };
        for j in 0..n {
            files.push((
                format!("lib/u{i:02}/f{j}.ts"),
                "import { base } from '../core/base';\nexport const x = base;\n".to_string(),
            ));
        }
    }
    let (repo, home) = setup("pills", &files, None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({"folder": "lib/core"}));
    let used_by = pills(&v, "used_by");
    assert_eq!(used_by.len(), 12);
    assert_eq!(v["used_by_more"], json!(3));
    assert_eq!(used_by[0], "lib/u00/ · 2");
    assert_eq!(used_by[3], "lib/u03/ · 1");
    // Links reach only the pills shown.
    assert_eq!(v["links"].as_array().unwrap().len(), 12);
    // At the file level, past 12 importing files the pills are their modules; in a repo
    // without modules, the folders its repo level shows (audit 46 P2).
    let v = ask(&ops, &repo, json!({"file": "lib/core/base.ts"}));
    let used_by = pills(&v, "used_by");
    assert_eq!(used_by.len(), 12);
    assert_eq!(used_by[0], "lib/u00/ · 2");
    assert_eq!(v["used_by_more"], json!(3));
    assert_eq!(v["used_by"][0]["kind"], json!("folder"));
    assert_eq!(v["used_by"][0]["open"], json!({"folder": "lib/u00"}));
}

#[test]
fn what_changed_is_worked_out_on_every_request() {
    let (repo, home) = setup("changes", &modules_project(), Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(
        v["changed"],
        json!({"added": 0, "modified": 0, "deleted": 0})
    );
    assert!(
        v["inside"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["changed"].is_null())
    );

    // A commit, then `reset --soft`: the view is the same, HEAD is not.
    write(
        &repo,
        "src/shop/cart.ts",
        "import { price } from '../core';\n\n/** A cart. */\nexport class Cart {\n  total(): number {\n    return price(3);\n  }\n  \
         empty(): boolean {\n    return true;\n  }\n}\nexport function cartTotal(): number {\n  return new Cart().total();\n}\n\
         export function added(): number {\n  return 1;\n}\n",
    );
    write(&repo, "src/shop/extra.ts", "export const extra = 1;\n");
    std::fs::remove_file(repo.join("src/admin/report.ts")).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    ops.handle("index", json!({"cwd": repo.to_string_lossy()}))
        .unwrap();
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(
        v["changed"],
        json!({"added": 0, "modified": 0, "deleted": 0})
    );
    git(&repo, &["reset", "-q", "--soft", "HEAD~1"]);
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(
        v["changed"],
        json!({"added": 1, "modified": 1, "deleted": 1})
    );
    assert_eq!(card(&v, "shop")["changed"], json!(2));
    // A deleted file counts in its module's card.
    assert_eq!(card(&v, "admin")["changed"], json!(1));
    assert_eq!(card(&v, "core")["changed"], json!(0));
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(
        v["changed"],
        json!({"added": 1, "modified": 1, "deleted": 0})
    );
    assert_eq!(card(&v, "cart.ts")["change"], json!("modified"));
    assert_eq!(card(&v, "extra.ts")["change"], json!("added"));
    assert_eq!(card(&v, "manifest.ts")["change"], json!(null));
    // The file level: which symbols changed or were added.
    let v = ask(&ops, &repo, json!({"file": "src/shop/cart.ts"}));
    assert_eq!(card(&v, "Cart")["change"], json!("modified"));
    assert_eq!(card(&v, "cartTotal")["change"], json!(null));
    assert_eq!(card(&v, "added")["change"], json!("added"));
    // Back at the commit: nothing changed, from the same kept answers.
    git(&repo, &["reset", "-q", "--soft", "HEAD@{1}"]);
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(card(&v, "cart.ts")["change"], json!(null));
    assert_eq!(
        v["changed"],
        json!({"added": 0, "modified": 0, "deleted": 0})
    );
}

#[test]
fn a_symbol_written_as_a_literal_is_no_front_door_and_no_definition() {
    let files = owned(&[
        (
            "src/keys.ts",
            "export class Keys {\n  [\"secret\"]() {\n    return 1;\n  }\n}\nexport const plain = 1;\n",
        ),
        (
            "src/use.ts",
            "import { Keys, plain } from './keys';\nexport const k = new Keys()[\"secret\"]() + plain;\n",
        ),
    ]);
    let (repo, home) = setup("literal", &files, None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    let keys = card(&v, "keys.ts");
    assert!(!keys.to_string().contains("secret"), "{keys}");
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .env("BEACON_UPDATE_URL", "off")
        .output()
        .unwrap()
}

#[test]
fn the_command_prints_text_and_json() {
    let (repo, home) = setup("cli", &modules_project(), Some(MANIFEST_PROFILE));
    let _guard = Guard(home.clone());
    let text = stdout(&beacon(
        &repo,
        &home,
        &["graph", "board", "--module", "shop"],
    ));
    assert_eq!(
        text,
        "module shop: 3 files · largest: cart.ts, cart.test.ts
inside (3):
  cart.test.ts  (test, 0 symbols, 2 lines)
    no symbols
  cart.ts  (code, 4 symbols, 14 lines, 1 test)
    A cart.
    front door: cartTotal (2)
  manifest.ts  (code, 0 symbols, 1 line, no tests)
    no symbols
used by: (no module) · 1
uses: core · 1
links (3):
  cart.test.ts -> cart.ts  1
  cart.ts -> core  1
  (no module) -> cart.ts  1
"
    );
    let json: Value = serde_json::from_str(&stdout(&beacon(
        &repo,
        &home,
        &["graph", "board", "--file", "src/shop/cart.ts", "--json"],
    )))
    .unwrap();
    assert_eq!(json["level"], json!("file"));
    assert_eq!(labels(&json), ["Cart", "cartTotal"]);
    let out = beacon(
        &repo,
        &home,
        &["graph", "board", "--module", "core", "--file", "a.ts"],
    );
    assert!(!out.status.success());
}

#[test]
fn a_file_with_more_than_sixty_symbols_folds_them_by_name() {
    // 70 functions whose names run the other way from their lines, and a class with two
    // methods; no uses, so the fold goes by name: the last names fold.
    let mut text = String::new();
    for i in (0..70).rev() {
        text.push_str(&format!(
            "export function s{i:02}(): number {{\n  return {i};\n}}\n"
        ));
    }
    text.push_str("export class zz {\n  a(): number {\n    return 1;\n  }\n  b(): number {\n    return 2;\n  }\n}\n");
    let (repo, home) = setup("symfold", &owned(&[("src/many.ts", &text)]), None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({"file": "src/many.ts"}));
    assert_eq!(v["inside"].as_array().unwrap().len(), 60);
    assert_eq!(v["inside_more"], json!(12));
    let folded: Vec<&str> = v["folded"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["label"].as_str().unwrap())
        .collect();
    let mut want: Vec<String> = (59..70).map(|i| format!("s{i}")).collect();
    want.push("zz".to_string());
    let mut got: Vec<String> = folded.iter().map(|s| s.to_string()).collect();
    got.sort();
    assert_eq!(got, want);
    // A folded symbol carries its name, parent and lines (audit 46 WO-1).
    let zz = v["folded"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["label"] == json!("zz"))
        .unwrap();
    assert_eq!(zz["name"], json!("zz"));
    assert_eq!(zz["parent"], json!(null));
    assert!(zz["start"].is_u64() && zz["end"].is_u64(), "{zz}");
    // The `N more` card counts the folded symbols and their members (WO-2).
    let more = v["inside"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(more["label"], json!("12 more"));
    assert_eq!(more["symbols"], json!(14));
}

#[test]
fn the_files_at_the_root_of_no_module_and_the_repos_name() {
    let mut files = modules_project();
    for i in 0..24 {
        files.push((
            format!("loose/l{i:02}.ts"),
            format!("export const l{i} = {i};\n"),
        ));
    }
    files.push(("a.ts".into(), "export const a = 1;\n".into()));
    files.push(("b.ts".into(), "export const b = 1;\n".into()));
    let profile = format!("[repo]\nname = \"shopfront\"\n\n{MANIFEST_PROFILE}");
    let (repo, home) = setup("rootfiles", &files, Some(&profile));
    let ops = Ops::open(&home).unwrap();
    // The repo level is titled with the repo's name, as the page's picker gives it (WO-4).
    assert_eq!(ask(&ops, &repo, json!({}))["title"], json!("shopfront"));
    let v = ask(&ops, &repo, json!({"folder": ""}));
    assert_eq!(v["title"], json!("(no module)"));
    assert_eq!(
        card(&v, "(files at the root)")["open"],
        json!({"folder": "", "direct": true})
    );
    // That card's level is titled as the card is (WO-3).
    let v = ask(&ops, &repo, json!({"folder": "", "direct": true}));
    assert_eq!(v["title"], json!("(files at the root)"));
    assert_eq!(labels(&v), ["a.ts", "b.ts"]);
}

#[test]
fn an_impl_before_its_struct_joins_the_structs_card() {
    let files = owned(&[(
        "src/lib.rs",
        "impl Foo {\n    pub fn new() -> Foo {\n        Foo\n    }\n    pub fn size(&self) -> usize {\n        1\n    }\n}\n\npub struct Foo;\n\npub fn other() {}\n",
    )]);
    let (repo, home) = setup("implfirst", &files, None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({"file": "src/lib.rs"}));
    assert_eq!(labels(&v), ["Foo", "other"]);
    assert_eq!(card(&v, "Foo")["symbols"], json!(2));
}

#[test]
fn the_command_takes_direct() {
    let (repo, home) = setup("direct", &rust_shaped(), None);
    let _guard = Guard(home.clone());
    let json: Value = serde_json::from_str(&stdout(&beacon(
        &repo,
        &home,
        &["graph", "board", "--folder", "src", "--direct", "--json"],
    )))
    .unwrap();
    assert_eq!(json["title"], json!("(files in src)"));
    assert_eq!(json["inside"].as_array().unwrap().len(), 20);
    // `--direct` needs a folder.
    assert!(
        !beacon(&repo, &home, &["graph", "board", "--direct"])
            .status
            .success()
    );
}

#[test]
fn descriptions_from_leading_comments_and_readmes() {
    // A module without a summary: its folder's README.
    let mut files = modules_project();
    files.push((
        "src/admin/README.md".into(),
        "# Admin\n\n[![badge](b.svg)](x)\n\nReports   for\nadmins.\n\nMore.\n".into(),
    ));
    let (repo, home) = setup("readmes", &files, Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(card(&v, "admin")["doc"], json!("Reports for admins."));
    // A summary comes first.
    assert_eq!(card(&v, "core")["doc"], json!("Prices and totals."));
    assert_eq!(
        ask(&ops, &repo, json!({"module": "admin"}))["doc"],
        json!("Reports for admins.")
    );
    // A file's leading comment comes before its first exported symbol's doc.
    let v = ask(&ops, &repo, json!({"module": "core"}));
    assert_eq!(card(&v, "price.ts")["doc"], json!("The price of n items."));

    // A repo without modules: a folder's README, and leading comments per language, a licence
    // block passed over.
    let mut files = rust_shaped();
    files.push(("src/README.md".into(), "The sources.\n".into()));
    files[0].1 = "// Copyright 2026 Shop. MIT License.\n//! Part zero:\n//! the first.\n\npub fn part0() {}\n".into();
    files.push((
        "tools/run.py".into(),
        "#!/usr/bin/env python\n\"\"\"Runs the tools.\n\nUsage: run.\"\"\"\nimport os\n".into(),
    ));
    files.push((
        "tools/build.sh".into(),
        "#!/bin/sh\n# Builds the shop.\nset -e\n".into(),
    ));
    let (repo, home) = setup("leading", &files, None);
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(card(&v, "src/")["doc"], json!("The sources."));
    assert_eq!(card(&v, "tests/")["doc"], json!(null));
    assert_eq!(
        ask(&ops, &repo, json!({"folder": "src"}))["doc"],
        json!("The sources.")
    );
    let v = ask(&ops, &repo, json!({"folder": "src", "direct": true}));
    assert_eq!(card(&v, "part00.rs")["doc"], json!("Part zero: the first."));
    assert_eq!(card(&v, "part01.rs")["doc"], json!(null));
    let v = ask(&ops, &repo, json!({"folder": "tools"}));
    assert_eq!(card(&v, "run.py")["doc"], json!("Runs the tools."));
    assert_eq!(card(&v, "build.sh")["doc"], json!("Builds the shop."));
    // The file level's own description too.
    assert_eq!(
        ask(&ops, &repo, json!({"file": "src/part00.rs"}))["doc"],
        json!("Part zero: the first.")
    );
}

#[test]
fn outside_packages_from_the_manifests() {
    let files = owned(&[
        (
            "Cargo.toml",
            "[package]\nname = \"shop\"\n\n[dependencies]\nfast-json = \"1\"\n\n[dev-dependencies]\nscratchdir = \"0\"\n",
        ),
        (
            "src/lib.rs",
            "mod store;\nuse fast_json::Value;\nuse std::fs;\nuse store::files;\n\npub fn max() -> u32 {\n    let _ = fs::read(\"x\");\n    u32::MAX\n}\n",
        ),
        ("src/store.rs", "pub fn files() {}\n"),
        (
            "tests/t.rs",
            "use shop::max;\nuse scratchdir::ScratchDir;\n\n#[test]\nfn t() {\n    max();\n}\n",
        ),
        (
            "web/package.json",
            "{\"name\": \"web\", \"dependencies\": {\"viewlib\": \"1\"}, \"devDependencies\": {\"@scope/kit\": \"1\"}}",
        ),
        (
            "web/src/a.ts",
            "import View from 'viewlib';\nimport { b } from './b';\nimport { x } from '@/x';\nexport const a = View + b + x;\n",
        ),
        (
            "web/src/b.ts",
            "import { render } from 'viewlib-dom/client';\nimport { kit } from '@scope/kit/button';\nimport View from 'viewlib';\nexport const b = render + kit + View;\n",
        ),
        (
            "app/main.py",
            "import os\nimport confparse\nfrom app import core\nfrom .core import x\nimport numlib.linalg\n",
        ),
        ("app/core.py", "x = 1\n"),
        // A package of the repo in the src layout: resolved, not outside (audit 47 F2).
        ("src/shop/__init__.py", ""),
        ("src/shop/models.py", "class Item:\n    pass\n"),
        (
            "src/shop/cart.py",
            "import shop.models\nfrom shop.models import Item\nimport numlib.linalg\n",
        ),
        // A namespace package (no `__init__.py`) in the src layout: the repo's own too.
        ("src/nspkg/mod.py", "VALUE = 1\n"),
        (
            "src/nspkg/use.py",
            "import nspkg.mod\nfrom nspkg.mod import VALUE\n",
        ),
        // A manifest the profile never indexes is never read: it declares nothing.
        (
            "hidden/package.json",
            "{\"name\": \"hidden\", \"dependencies\": {\"secretlib\": \"1\"}}",
        ),
        (
            "hidden/a.ts",
            "import s from 'secretlib';\nexport const a = s;\n",
        ),
    ]);
    let profile = "[exclude]\nnever_index = [\"hidden/package.json\"]\n";
    let (repo, home) = setup("packages", &files, Some(profile));
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    // Declared and imported only: not the standard library, primitives, the crate's own
    // modules, an alias, a package the manifest does not list, a repo folder.
    let mut uses = pills(&v, "uses");
    uses.sort();
    assert_eq!(
        uses,
        [
            "@scope/kit · 1",
            "confparse · 1",
            "fast_json · 1",
            "numlib · 2",
            "scratchdir · 1",
            "viewlib · 2"
        ]
    );
    let viewlib = v["uses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["label"] == json!("viewlib"))
        .unwrap();
    assert_eq!(viewlib["kind"], json!("package"));
    assert_eq!(viewlib["open"], json!(null));
    assert_eq!(viewlib["defines"], json!("imported by 2 files"));
    // The most imported first, ties by name.
    assert_eq!(pills(&v, "uses")[..2], ["numlib · 2", "viewlib · 2"]);
    // A file level: the files it imports, then its packages.
    let v = ask(&ops, &repo, json!({"file": "web/src/a.ts"}));
    assert_eq!(pills(&v, "uses"), ["web/src/b.ts · 1", "viewlib · 1"]);

    // With modules, the repo level says in how many modules; a module's packages come after
    // the modules it imports.
    let mut files = modules_project();
    files.push((
        "package.json".into(),
        "{\"name\": \"shop\", \"dependencies\": {\"utilkit\": \"4\"}}".into(),
    ));
    files[1].1 = format!("import _ from 'utilkit';\n{}", files[1].1);
    files[4].1 = format!("import _ from 'utilkit';\n{}", files[4].1);
    let (repo, home) = setup("packmods", &files, Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(pills(&v, "uses"), ["utilkit · 2"]);
    assert_eq!(
        v["uses"][0]["defines"],
        json!("imported by 2 files in 2 modules")
    );
    assert!(
        links(&v).contains(&"shop -> utilkit: 1".to_string()),
        "{:?}",
        links(&v)
    );
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(pills(&v, "uses"), ["core · 1", "utilkit · 1"]);
    assert!(beacon::graph::render("graph.board", &v).contains("uses: core · 1, utilkit · 1"));
}

#[test]
fn test_badges_count_the_tests_impact_names() {
    let (repo, home) = setup("tests", &modules_project(), Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({}));
    // shop: cart.ts has a test, manifest.ts none; the test file is not counted.
    assert_eq!(card(&v, "shop")["tests"], json!({"count": 1, "of": 2}));
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    let cart = card(&v, "cart.ts");
    assert_eq!(cart["tests"]["count"], json!(1));
    assert_eq!(cart["tests"]["files"], json!(["src/shop/cart.test.ts"]));
    // No test command in the profile: no `run:` line.
    assert_eq!(cart["tests"]["run"], json!(null));
    assert_eq!(card(&v, "manifest.ts")["tests"]["count"], json!(0));
    assert_eq!(card(&v, "cart.test.ts")["tests"], json!(null));
    let v = ask(&ops, &repo, json!({"file": "src/shop/cart.ts"}));
    assert_eq!(card(&v, "Cart")["tests"], json!(null));

    // With a test command, the `run:` line impact gives.
    let profile = format!("{MANIFEST_PROFILE}\n[tests]\ncommand = \"npx vitest run {{files}}\"\n");
    let (repo, home) = setup("testrun", &modules_project(), Some(&profile));
    let ops = Ops::open(&home).unwrap();
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    let run = card(&v, "cart.ts")["tests"]["run"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(run.contains("src/shop/cart.test.ts"), "{run}");
}

/// A pill's `tests_only` by its label on a side.
fn pill_tests_only(v: &Value, side: &str, label: &str) -> Value {
    v[side]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["label"] == json!(label))
        .unwrap_or_else(|| panic!("no pill {label} in {}", v[side]))["tests_only"]
        .clone()
}

#[test]
fn tests_only_cards_and_pills_for_the_lines_colour() {
    // Decision 0080, Lines: 25 tests import src/a.ts, as lib/c.ts and src/b.ts do.
    let mut files = owned(&[
        (
            "src/a.ts",
            "export function a(): number {\n  return 1;\n}\n",
        ),
        (
            "src/b.ts",
            "import { a } from './a';\nexport const b = a();\n",
        ),
        (
            "lib/c.ts",
            "import { a } from '../src/a';\nexport const c = a();\n",
        ),
    ]);
    for i in 0..25 {
        files.push((
            format!("tests/t{i:02}.test.ts"),
            format!(
                "import {{ a }} from '../src/a';\nexport function check{i}(): number {{\n  return a();\n}}\n"
            ),
        ));
    }
    let (repo, home) = setup("testsonly", &files, None);
    let ops = Ops::open(&home).unwrap();
    // The repo: a folder of tests only, a folder of code, a file of code.
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(card(&v, "tests/")["tests_only"], json!(true));
    assert_eq!(card(&v, "src/")["tests_only"], json!(false));
    assert_eq!(card(&v, "c.ts")["tests_only"], json!(false));
    // src: the tests' folder pill imports into it, as lib/'s does.
    let v = ask(&ops, &repo, json!({"folder": "src"}));
    assert_eq!(card(&v, "a.ts")["tests_only"], json!(false));
    assert_eq!(pill_tests_only(&v, "used_by", "tests/"), json!(true));
    assert_eq!(pill_tests_only(&v, "used_by", "lib/"), json!(false));
    // a.ts: 27 users, grouped by folder past 12; the tests' group stays tests only.
    let v = ask(&ops, &repo, json!({"file": "src/a.ts"}));
    assert_eq!(card(&v, "a")["tests_only"], json!(false));
    assert_eq!(pill_tests_only(&v, "used_by", "tests/"), json!(true));
    assert_eq!(pill_tests_only(&v, "used_by", "src/"), json!(false));
    // A test file's symbols are a test's.
    let v = ask(&ops, &repo, json!({"file": "tests/t00.test.ts"}));
    assert_eq!(card(&v, "check0")["tests_only"], json!(true));
    assert_eq!(pill_tests_only(&v, "uses", "src/a.ts"), json!(false));
}

#[test]
fn notes_badges_by_pointer_and_module() {
    use beacon::note::{Kind, save};
    let (repo, home) = setup("notes", &modules_project(), Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    // No state file yet: no badge, and the board answers.
    let v = ask(&ops, &repo, json!({}));
    assert!(
        v["inside"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["notes"].is_null())
    );

    let state = beacon::state::State::open(&home.join("state.db")).unwrap();
    let c = beacon::git::discover(&repo).unwrap();
    let now = beacon::note::now();
    let note = |kind, text: &str, module: Option<&str>, pointers: &[&str], at: i64| {
        let pointers: Vec<String> = pointers.iter().map(|p| p.to_string()).collect();
        save(&state, &c, kind, text, module, &pointers, 1000, at, None).unwrap();
    };
    note(
        Kind::Decision,
        "Carts stay small.\nBecause.",
        None,
        &["src/shop/cart.ts:4-11"],
        now - 20,
    );
    note(
        Kind::Decision,
        "Totals in cents.",
        None,
        &["src/shop/cart.ts#Cart"],
        now - 10,
    );
    note(
        Kind::DeadEnd,
        "Caching prices failed.",
        Some("core"),
        &[],
        now - 5,
    );
    // An expired dead end and a handoff are not counted.
    note(
        Kind::DeadEnd,
        "Old idea.",
        None,
        &["src/shop/cart.ts"],
        now - 15 * 86_400,
    );
    note(
        Kind::Handoff,
        "Next: carts.",
        None,
        &["src/shop/cart.ts"],
        now,
    );

    let v = ask(&ops, &repo, json!({}));
    assert_eq!(
        card(&v, "shop")["notes"],
        json!({"decisions": 2, "dead_ends": 0, "doc": [
            {"kind": "decision", "text": "Totals in cents."},
            {"kind": "decision", "text": "Carts stay small."},
        ]})
    );
    assert_eq!(card(&v, "core")["notes"]["dead_ends"], json!(1));
    assert_eq!(card(&v, "admin")["notes"], json!(null));
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(card(&v, "cart.ts")["notes"]["decisions"], json!(2));
    assert_eq!(card(&v, "manifest.ts")["notes"], json!(null));
    assert!(
        beacon::graph::render("graph.board", &v)
            .contains("(code, 4 symbols, 14 lines, 1 test, 2 decisions)")
    );
    // A new note is seen on the next request.
    note(Kind::Decision, "Admins read only.", Some("admin"), &[], now);
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(card(&v, "admin")["notes"]["decisions"], json!(1));
}

#[test]
fn never_indexed_files_are_never_described() {
    // Audit 47 F1: a file and a README the profile never indexes give no description, at
    // any level.
    let files = owned(&[
        (
            "src/secret.ts",
            "// SECRET_LEAD_TEXT lives here.\nexport const s = 1;\n",
        ),
        ("src/README.md", "SECRET_README_TEXT para.\n"),
        ("src/open.ts", "// Visible here.\nexport const o = 1;\n"),
        ("lib/x.ts", "export const x = 1;\n"),
    ]);
    let profile = "[exclude]\nnever_index = [\"src/secret.ts\", \"src/README.md\"]\n";
    let (repo, home) = setup("neverdoc", &files, Some(profile));
    let ops = Ops::open(&home).unwrap();
    let mut answers = vec![
        ask(&ops, &repo, json!({})),
        ask(&ops, &repo, json!({"folder": "src"})),
        ask(&ops, &repo, json!({"folder": "src", "direct": true})),
    ];
    // The file's own level, when the board answers it.
    let params = json!({"file": "src/secret.ts", "cwd": repo.to_string_lossy()});
    if let Ok(v) = ops.handle("graph.board", params) {
        answers.push(v);
    }
    for v in &answers {
        let text = v.to_string();
        assert!(!text.contains("SECRET_"), "{text}");
    }
    // The other files still are described.
    let v = ask(&ops, &repo, json!({"folder": "src"}));
    assert_eq!(card(&v, "open.ts")["doc"], json!("Visible here."));
}

/// A `touch` row as the hooks write one (decision 0081's tests).
#[allow(clippy::too_many_arguments)]
fn touch(
    db: &rusqlite::Connection,
    time: i64,
    session: &str,
    repo: &str,
    worktree: &str,
    action: &str,
    path: Option<&str>,
    agent: Option<&str>,
) {
    let tool = match action {
        "edit" => "Edit",
        "read" => "Read",
        _ => "Bash",
    };
    db.execute(
        "INSERT INTO touch(time, session, repo, worktree, tool, action, path, agent)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![time, session, repo, worktree, tool, action, path, agent],
    )
    .unwrap();
}

/// Decision 0081: `stats.recent` lists the sessions that edited the repo in the window, newest
/// first, with their files, their subagents apart, a linked worktree and the handoff they wrote;
/// `stats.heat` counts read and edit rows per path, every worktree's by the same path; the board
/// lays the heat, a chosen session's edits and the missed files of the newest misses report on
/// its cards, and both are kept until a new row comes.
#[test]
fn recent_work_heat_and_missed_files() {
    use beacon::note::{Kind, save};
    let (repo, home) = setup("recent", &modules_project(), Some(MANIFEST_PROFILE));
    let ops = Ops::open(&home).unwrap();
    let c = beacon::git::discover(&repo).unwrap();
    let common = c.common_dir.clone();
    let recent = |days: Option<u64>| {
        let mut p = json!({"repo": common});
        if let Some(d) = days {
            p["days"] = json!(d);
        }
        ops.handle("stats.recent", p).unwrap()
    };
    // No state file yet: no session, no heat, and the board answers.
    assert_eq!(recent(None)["sessions"], json!([]));
    assert_eq!(
        ops.handle("stats.heat", json!({"repo": common})).unwrap(),
        json!({})
    );
    let v = ask(&ops, &repo, json!({}));
    assert!(
        v["inside"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["heat"].is_null())
    );

    let state = beacon::state::State::open(&home.join("state.db")).unwrap();
    let db = rusqlite::Connection::open(home.join("state.db")).unwrap();
    let now = beacon::note::now();
    let (main, linked) = (c.root.as_str(), format!("{}-wt", c.root));
    // s1: the main agent edits the cart and reads it three times, a subagent edits the price.
    touch(
        &db,
        now - 300,
        "s1",
        &common,
        main,
        "edit",
        Some("src/shop/cart.ts"),
        None,
    );
    for _ in 0..3 {
        touch(
            &db,
            now - 290,
            "s1",
            &common,
            main,
            "read",
            Some("src/shop/cart.ts"),
            None,
        );
    }
    touch(
        &db,
        now - 280,
        "s1",
        &common,
        main,
        "edit",
        Some("src/core/price.ts"),
        Some("a1"),
    );
    touch(&db, now - 270, "s1", &common, main, "shell", None, None);
    // s2, the newest: an edit in a linked worktree, counted by the same repo-relative path.
    touch(
        &db,
        now - 100,
        "s2",
        &common,
        &linked,
        "edit",
        Some("src/admin/report.ts"),
        None,
    );
    // s3: ten days ago, outside Recent work's 7 days but inside the heat's 14.
    touch(
        &db,
        now - 10 * 86_400,
        "s3",
        &common,
        main,
        "edit",
        Some("src/shop/cart.ts"),
        None,
    );
    // Another repo's row counts nowhere.
    touch(
        &db,
        now - 50,
        "s4",
        "D:/other/.git",
        "D:/other",
        "edit",
        Some("src/shop/cart.ts"),
        None,
    );
    // Audit 48 WO-1: rows of files no card counts (a README, a doc, a file of a linked worktree
    // read by its path under the main checkout) light no card, `(no module)` included.
    for _ in 0..12 {
        touch(
            &db,
            now - 285,
            "s1",
            &common,
            main,
            "read",
            Some("README.md"),
            None,
        );
    }
    touch(
        &db,
        now - 285,
        "s1",
        &common,
        main,
        "edit",
        Some("docs/a.md"),
        None,
    );
    let nested = ".claude/worktrees/wt/src/shop/cart.ts";
    touch(
        &db,
        now - 285,
        "s1",
        &common,
        main,
        "read",
        Some(nested),
        None,
    );
    let long = format!("Next: carts. {}", "word ".repeat(60));
    save(
        &state,
        &c,
        Kind::Handoff,
        "Old handoff.",
        None,
        &[],
        1000,
        now - 400,
        Some("s1"),
    )
    .unwrap();
    save(
        &state,
        &c,
        Kind::Handoff,
        &long,
        None,
        &[],
        1000,
        now - 200,
        Some("s1"),
    )
    .unwrap();
    save(
        &state,
        &c,
        Kind::Handoff,
        "Not a session's.",
        None,
        &[],
        1000,
        now - 150,
        None,
    )
    .unwrap();

    let r = recent(None);
    let sessions = r["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{r}");
    assert_eq!(sessions[0]["session"], json!("s2"));
    assert_eq!(sessions[0]["worktree"], json!(linked));
    assert_eq!(sessions[0]["files"], json!(["src/admin/report.ts"]));
    assert_eq!(sessions[0]["note"], json!(null));
    let s1 = &sessions[1];
    assert_eq!(s1["session"], json!("s1"));
    assert_eq!(s1["worktree"], json!(null));
    assert_eq!(
        (s1["first"].as_i64(), s1["last"].as_i64()),
        (Some(now - 300), Some(now - 280))
    );
    assert_eq!(
        s1["files"],
        json!(["docs/a.md", "src/core/price.ts", "src/shop/cart.ts"])
    );
    assert_eq!(s1["edits"], json!(3));
    assert_eq!(
        s1["agents"],
        json!([{"agent": "a1", "edits": 1, "files": ["src/core/price.ts"]}])
    );
    let note = s1["note"].as_str().unwrap();
    assert!(
        note.starts_with("Next: carts. word") && note.ends_with('…'),
        "{note}"
    );
    assert_eq!(note.chars().count(), 160);
    assert_eq!(recent(Some(30))["sessions"].as_array().unwrap().len(), 3);

    let heat = ops.handle("stats.heat", json!({"repo": common})).unwrap();
    assert_eq!(
        heat,
        json!({"src/shop/cart.ts": [3, 2], "src/core/price.ts": [0, 1], "src/admin/report.ts": [0, 1],
            "README.md": [12, 0], "docs/a.md": [0, 1], nested: [1, 0]})
    );
    let s2 = ops
        .handle("stats.heat", json!({"repo": common, "session": "s2"}))
        .unwrap();
    assert_eq!(s2, json!({"src/admin/report.ts": [0, 1]}));

    // The board: the heat per card, modules summing their files, with its step.
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(
        card(&v, "shop")["heat"],
        json!({"reads": 3, "edits": 2, "step": 3})
    );
    assert_eq!(
        card(&v, "core")["heat"],
        json!({"reads": 0, "edits": 1, "step": 1})
    );
    assert_eq!(card(&v, "admin")["heat"]["edits"], json!(1));
    assert_eq!(card(&v, "shop")["edited"], json!(null));
    assert_eq!(card(&v, "(no module)")["heat"], json!(null));
    let v = ask(&ops, &repo, json!({"module": "shop"}));
    assert_eq!(card(&v, "cart.ts")["heat"]["reads"], json!(3));
    assert_eq!(card(&v, "cart.test.ts")["heat"], json!(null));
    // A session chosen: its rows only, and its edited files lit up to their modules.
    let v = ask(&ops, &repo, json!({"session": "s1"}));
    assert_eq!(
        card(&v, "shop")["heat"],
        json!({"reads": 3, "edits": 1, "step": 3})
    );
    assert_eq!(card(&v, "shop")["edited"], json!(1));
    assert_eq!(card(&v, "core")["edited"], json!(1));
    assert_eq!(card(&v, "admin")["edited"], json!(null));
    assert_eq!(card(&v, "admin")["heat"], json!(null));
    assert_eq!(card(&v, "(no module)")["edited"], json!(null));
    assert_eq!(card(&v, "(no module)")["heat"], json!(null));
    // The marker the page layer sets for another computer: no activity at all, session or not
    // (audit 48 second look WO-6).
    let v = ask(&ops, &repo, json!({"session": "s1", "activity": false}));
    for name in ["shop", "core"] {
        for field in ["heat", "edited", "missed"] {
            assert_eq!(card(&v, name)[field], json!(null), "{name} {field}");
        }
    }

    // Kept until a new row comes.
    touch(
        &db,
        now - 5,
        "s5",
        &common,
        main,
        "read",
        Some("src/admin/report.ts"),
        None,
    );
    let heat = ops.handle("stats.heat", json!({"repo": common})).unwrap();
    assert_eq!(heat["src/admin/report.ts"], json!([1, 1]));
    assert_eq!(recent(None)["sessions"].as_array().unwrap().len(), 2);
    touch(
        &db,
        now - 4,
        "s5",
        &common,
        main,
        "edit",
        Some("src/loose.ts"),
        None,
    );
    assert_eq!(recent(None)["sessions"][0]["session"], json!("s5"));

    // The misses report: one written before `missed_files` shows nothing and fails nothing.
    let report = |files: Option<Value>| {
        let mut entry = json!({"name": "repo", "repo": common});
        if let Some(f) = files {
            entry["missed_files"] = f;
        }
        json!({"since": "2026-12-01T00:00:00Z", "now": "2026-12-08T00:00:00Z", "summary": [],
            "repos": [entry], "top_names": [], "top_files": [], "note_actions": [], "total": {}})
        .to_string()
    };
    write(&home, "reports/misses-2026-12-01.json", &report(None));
    let v = ask(&ops, &repo, json!({}));
    assert!(
        v["inside"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["missed"].is_null())
    );
    let m = ops.handle("stats.misses", json!({})).unwrap();
    assert!(m["report"].is_object() && m["error"].is_null(), "{m}");
    // The newest report's files missed at least twice mark their cards.
    write(
        &home,
        "reports/misses-2026-12-02.json",
        &report(Some(json!([
            {"path": "src/shop/cart.ts", "count": 3, "best_rank": 2},
            {"path": "src/core/index.ts", "count": 2, "best_rank": null},
            {"path": "src/core/price.ts", "count": 1, "best_rank": 4},
            {"path": "docs/a.md", "count": 3, "best_rank": null},
        ]))),
    );
    let v = ask(&ops, &repo, json!({}));
    assert_eq!(
        card(&v, "shop")["missed"],
        json!({"files": 1, "count": 3, "best_rank": 2})
    );
    assert_eq!(
        card(&v, "core")["missed"],
        json!({"files": 1, "count": 2, "best_rank": null})
    );
    assert_eq!(card(&v, "admin")["missed"], json!(null));
    assert_eq!(card(&v, "(no module)")["missed"], json!(null));
    let v = ask(&ops, &repo, json!({"module": "core"}));
    assert_eq!(card(&v, "price.ts")["missed"], json!(null));
    assert_eq!(card(&v, "index.ts")["missed"]["files"], json!(1));
}
