//! Rust imports and uses (decision 0041): resolution of module paths through the file layout,
//! the crate roots and a Cargo workspace; the symbol graph; `impact` for a file, a symbol and
//! the uncommitted change; the `graph.*` methods; a module's pack; and a repo of TypeScript
//! and Rust together. Everything runs on throwaway git repos with synthetic Rust.

mod common;

use beacon::git::{self, Checkout};
use beacon::impact::{Graph, Target, impact};
use beacon::ops::Ops;
use beacon::profile::Repo;
use beacon::store::{self, Store};
use beacon::symgraph::SymbolGraph;
use common::{git, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A fresh folder holding `repo/` (with `files` committed) and `home/`.
fn setup(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, repo) = common::repo("rust", name);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    (dir, repo, home)
}

/// Syncs and indexes the worktree, loads its profile and modules, and builds both graphs.
fn refresh(store: &mut Store, home: &Path, root: &Path) -> (Checkout, Repo, Graph, SymbolGraph) {
    let c = git::discover(root).unwrap();
    store::sync(store, &c).unwrap();
    beacon::index::index_worktree(store, &c).unwrap();
    let repo = Repo::load(home, store, &c).unwrap();
    let graph = Graph::build(store, &c).unwrap();
    let sg = SymbolGraph::build(store, &c, &graph).unwrap();
    (c, repo, graph, sg)
}

fn open(home: &Path) -> Store {
    Store::open(&home.join("index.db")).unwrap()
}

fn ask(store: &Store, c: &Checkout, repo: &Repo, graph: &Graph, target: &str) -> String {
    let t = Target {
        target: target.to_string(),
        budget: None,
    };
    impact(store, c, repo, graph, &t).unwrap()
}

/// A node as `path#name`, `path#Parent.name`, or `path` for a file's own node.
fn label(sg: &SymbolGraph, id: u32) -> String {
    let n = sg.node(id);
    let f = &sg.files()[n.file];
    match n.symbol {
        Some(k) => {
            let s = f.symbol(k);
            match &s.parent {
                Some(p) => format!("{}#{p}.{}", f.path, s.name),
                None => format!("{}#{}", f.path, s.name),
            }
        }
        None => f.path.clone(),
    }
}

/// The node of the symbol `name` (with `parent`) of `path`.
fn node(sg: &SymbolGraph, path: &str, parent: Option<&str>, name: &str) -> u32 {
    let i = sg.file_of(path).expect(path);
    let k = sg.files()[i]
        .symbols()
        .position(|s| s.name == name && s.parent.as_deref() == parent)
        .expect(name);
    sg.symbol_node(i, k)
}

fn users(sg: &SymbolGraph, path: &str, parent: Option<&str>, name: &str) -> Vec<String> {
    let id = node(sg, path, parent, name);
    sg.used_by(id).iter().map(|&u| label(sg, u)).collect()
}

fn used(sg: &SymbolGraph, path: &str, parent: Option<&str>, name: &str) -> Vec<String> {
    let id = node(sg, path, parent, name);
    sg.uses(id).iter().map(|&u| label(sg, u)).collect()
}

const CORE_LIB: &str = "//! The core crate.
pub mod budget;
mod store;
pub use store::Store;
pub use store::sync::*;

mod util {
    pub fn helper() -> usize {
        1
    }
}
";

const BUDGET: &str = "/// Estimated tokens.
pub fn tokens(text: &str) -> usize {
    text.len() / 4
}

pub fn cut(text: &str) -> &str {
    let n = tokens(text);
    &text[..n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(tokens(\"abcd\"), 1);
    }
}
";

const STORE: &str = "pub mod sync;

use crate::budget;

pub struct Store;

impl Store {
    pub fn open() -> Store {
        let _ = budget::tokens(\"\");
        Store
    }
}
";

const SYNC: &str = "use super::Store;

pub fn run(s: &Store) -> usize {
    crate::budget::cut(\"x\").len() + crate::util::helper()
}
";

/// A Cargo workspace of two crates: `acme-core` (a library with inline tests and an
/// integration test) and `app` (a binary using it and an external crate).
fn workspace() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        (
            "crates/core/Cargo.toml",
            "[package]\nname = \"acme-core\"\nversion = \"0.1.0\"\n",
        ),
        ("crates/core/src/lib.rs", CORE_LIB),
        ("crates/core/src/budget.rs", BUDGET),
        ("crates/core/src/store/mod.rs", STORE),
        ("crates/core/src/store/sync.rs", SYNC),
        (
            "crates/core/tests/core.rs",
            "mod common;

use acme_core::Store;
use acme_core::budget::tokens;

#[test]
fn opens() {
    common::setup();
    tokens(\"a\");
    Store::open();
    acme_core::run(&Store);
}
",
        ),
        ("crates/core/tests/common/mod.rs", "pub fn setup() {}\n"),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nacme-core = { path = \"../core\" }\nserde = \"1\"\n",
        ),
        (
            "crates/app/src/main.rs",
            "mod cli;

use acme_core::Store;
use serde::Serialize;

fn main() {
    cli::start(Store::open());
}
",
        ),
        (
            "crates/app/src/cli.rs",
            "use acme_core::budget::{self, cut};

pub fn start(s: acme_core::Store) {
    budget::tokens(\"a\");
    cut(\"b\");
}
",
        ),
    ]
}

const PROFILE: &str = "[modules]\nadapter = \"directory\"\nroots = [\"crates/*\"]\n\n[tests]\ncommand = \"cargo test\"\n";

// --- Resolution ---

#[test]
fn module_paths_resolve_through_files_crate_roots_and_the_workspace() {
    let (_dir, repo, home) = setup("resolve", &workspace());
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    let imports = |p: &str| graph.imports(p);
    // `mod budget;`, `mod store;` and the re-exports from `store` and `store::sync`.
    assert_eq!(
        imports("crates/core/src/lib.rs"),
        [
            "crates/core/src/budget.rs",
            "crates/core/src/store/mod.rs",
            "crates/core/src/store/sync.rs"
        ]
    );
    // `pub mod sync;` and `use crate::budget;`.
    assert_eq!(
        imports("crates/core/src/store/mod.rs"),
        ["crates/core/src/budget.rs", "crates/core/src/store/sync.rs"]
    );
    // `super::Store`, and paths written in an item: `crate::budget::cut`, and
    // `crate::util::helper`, an inline module's item of the crate root.
    assert_eq!(
        imports("crates/core/src/store/sync.rs"),
        [
            "crates/core/src/budget.rs",
            "crates/core/src/lib.rs",
            "crates/core/src/store/mod.rs"
        ]
    );
    // An integration test names its own crate (`acme-core` as `acme_core`), and its
    // `mod common;` is `tests/common/mod.rs`.
    assert_eq!(
        imports("crates/core/tests/core.rs"),
        [
            "crates/core/src/budget.rs",
            "crates/core/src/lib.rs",
            "crates/core/tests/common/mod.rs"
        ]
    );
    // Another crate of the workspace; the external `serde` resolves to nothing.
    assert_eq!(
        imports("crates/app/src/main.rs"),
        ["crates/app/src/cli.rs", "crates/core/src/lib.rs"]
    );
    assert_eq!(
        imports("crates/app/src/cli.rs"),
        ["crates/core/src/budget.rs", "crates/core/src/lib.rs"]
    );
}

#[test]
fn a_crate_outside_the_workspace_is_not_resolved() {
    let mut files = workspace();
    // `members` no longer lists `crates/core`: the app's paths into it are an external crate's.
    files[0] = ("Cargo.toml", "[workspace]\nmembers = [\"crates/app\"]\n");
    let (_dir, repo, home) = setup("outside", &files);
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.imports("crates/app/src/main.rs"),
        ["crates/app/src/cli.rs"]
    );
    assert!(graph.imports("crates/app/src/cli.rs").is_empty());
    // A package of no workspace is its own: its integration test still names it.
    assert_eq!(
        graph.imports("crates/core/tests/core.rs"),
        [
            "crates/core/src/budget.rs",
            "crates/core/src/lib.rs",
            "crates/core/tests/common/mod.rs"
        ]
    );
}

// --- The symbol graph ---

#[test]
fn uses_resolve_through_use_paths_modules_and_re_exports() {
    let (_dir, repo, home) = setup("symbols", &workspace());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let budget = "crates/core/src/budget.rs";
    // Called bare in its file, through `budget::` (a module bound by `use`), by name, and
    // inside a macro's arguments in the inline tests.
    assert_eq!(
        users(&sg, budget, None, "tokens"),
        [
            "crates/app/src/cli.rs#start",
            "crates/core/src/budget.rs#cut",
            "crates/core/src/budget.rs#tests.counts",
            "crates/core/src/store/mod.rs#Store.open",
            "crates/core/tests/core.rs#opens",
        ]
    );
    // Through `pub use store::Store` in the crate root, as a parameter type, by a path
    // written in an item (`acme_core::Store`), and by its own method.
    assert_eq!(
        users(&sg, "crates/core/src/store/mod.rs", None, "Store"),
        [
            "crates/app/src/cli.rs#start",
            "crates/app/src/main.rs#main",
            "crates/core/src/store/mod.rs#Store.open",
            "crates/core/src/store/sync.rs#run",
            "crates/core/tests/core.rs#opens",
        ]
    );
    // Through the glob re-export `pub use store::sync::*`.
    assert_eq!(
        users(&sg, "crates/core/src/store/sync.rs", None, "run"),
        ["crates/core/tests/core.rs#opens"]
    );
    // A path into an inline module of the crate root, and a path from `crate`.
    assert_eq!(
        used(&sg, "crates/core/src/store/sync.rs", None, "run"),
        [
            "crates/core/src/budget.rs#cut",
            "crates/core/src/lib.rs#util.helper",
            "crates/core/src/store/mod.rs#Store",
        ]
    );
    // The inline test module's function is test code; the function it tests is not.
    assert!(sg.is_test_node(node(&sg, budget, Some("tests"), "counts")));
    assert!(!sg.is_test_node(node(&sg, budget, None, "cut")));
}

#[test]
fn a_crate_path_beside_a_function_of_the_same_name() {
    let (_dir, repo, home) = setup(
        "same_name",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod budget;\n"),
            ("src/budget.rs", "pub fn tokens() -> usize {\n    1\n}\n"),
            ("tests/common/mod.rs", "pub fn kit() {}\n"),
            (
                "tests/b.rs",
                "fn kit() {}\n\n#[test]\nfn u() {\n    kit();\n    kit::budget::tokens();\n}\n",
            ),
            (
                "tests/a.rs",
                "mod common;\n\nuse common::kit;\n\n#[test]\nfn t() {\n    kit();\n    assert_eq!(kit::budget::tokens(), 1);\n}\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    // `kit` is the helper when called, the crate when it heads a path.
    assert_eq!(
        used(&sg, "tests/a.rs", None, "t"),
        ["src/budget.rs#tokens", "tests/common/mod.rs#kit"]
    );
    // The same with a function of the file itself.
    assert_eq!(
        used(&sg, "tests/b.rs", None, "u"),
        ["src/budget.rs#tokens", "tests/b.rs#kit"]
    );
}

// --- impact ---

#[test]
fn impact_of_a_rust_file_and_symbol_with_their_tests() {
    let (_dir, repo, home) = setup("impact", &workspace());
    write(&home, "profiles/repo.toml", PROFILE);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        ask(&store, &c, &r, &graph, "crates/core/src/budget.rs"),
        "crates/core/src/budget.rs  (module core)
imported by 5 files, 1 of them tests:
  crates/app/src/cli.rs
  crates/core/src/lib.rs
  crates/core/src/store/mod.rs
  crates/core/src/store/sync.rs
  crates/core/tests/core.rs
tests to run (2):
  crates/core/src/budget.rs  inline tests
  crates/core/tests/core.rs  imports it
run: cargo test"
    );
    let h = &git(&repo, &["hash-object", "crates/core/src/budget.rs"])[..7];
    assert_eq!(
        ask(&store, &c, &r, &graph, "tokens"),
        format!(
            "from resolved use paths, modules and re-exports; not seen: method calls on values, macros defined in other files, #[path] modules, external crates
crates/core/src/budget.rs:2-4  pub fn tokens(text: &str) -> usize  # Estimated tokens.  [{h}]
5 uses in 4 files, 2 of them tests:
  crates/app/src/cli.rs:3-6  start
  crates/core/src/budget.rs:6-9  cut
  crates/core/src/store/mod.rs:8-11  Store.open
  crates/core/src/budget.rs:15-18  tests.counts
  crates/core/tests/core.rs:6-12  opens
tests to run (2):
  crates/core/src/budget.rs  inline tests
  crates/core/tests/core.rs  uses it
run: cargo test"
        )
    );
}

/// `impact --changed` through the in-process daemon handler.
fn changed(ops: &Ops, root: &Path) -> String {
    let params = json!({"cwd": root.to_string_lossy(), "target": "--changed"});
    ops.handle("impact", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn impact_of_a_rust_edit() {
    let (_dir, repo, home) = setup("changed", &workspace());
    write(&home, "profiles/repo.toml", PROFILE);
    let ops = Ops::open(&home).unwrap();
    assert_eq!(changed(&ops, &repo), "nothing changed against HEAD");
    write(
        &repo,
        "crates/core/src/budget.rs",
        &BUDGET.replace("text.len() / 4", "text.len() / 3"),
    );
    let h = &git(&repo, &["hash-object", "crates/core/src/budget.rs"])[..7];
    assert_eq!(
        changed(&ops, &repo),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
crates/core/src/budget.rs:2-4  pub fn tokens(text: &str) -> usize  # Estimated tokens.  [{h}]
changed, 5 uses in 4 files, 2 of them tests:
  crates/app/src/cli.rs:3-6  start
  crates/core/src/budget.rs:6-9  cut
  crates/core/src/store/mod.rs:8-11  Store.open
  crates/core/src/budget.rs:15-18  tests.counts
  crates/core/tests/core.rs:6-12  opens
tests to run (2):
  crates/core/src/budget.rs  inline tests
  crates/core/tests/core.rs  uses it
run: cargo test"
        )
    );
}

// --- The graph methods, a pack ---

fn method(ops: &Ops, root: &Path, name: &str, mut params: Value) -> Value {
    params["cwd"] = json!(root.to_string_lossy());
    ops.handle(name, params).unwrap()
}

#[test]
fn graph_methods_and_a_pack_on_a_rust_workspace() {
    let (_dir, repo, home) = setup("graph", &workspace());
    write(&home, "profiles/repo.toml", PROFILE);
    let ops = Ops::open(&home).unwrap();
    let modules = method(&ops, &repo, "graph.modules", json!({}));
    let edges: Vec<(String, String, u64)> = modules["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
                e["imports"].as_u64().unwrap(),
            )
        })
        .collect();
    // The app's two files import the core crate: main.rs one file, cli.rs two.
    assert_eq!(edges, [("app".to_string(), "core".to_string(), 3)]);

    let file = method(
        &ops,
        &repo,
        "graph.file",
        json!({"path": "crates/core/src/store/sync.rs"}),
    );
    let paths = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| {
                x["path"]
                    .as_str()
                    .unwrap_or_else(|| x.as_str().unwrap())
                    .to_string()
            })
            .collect()
    };
    assert_eq!(
        paths(&file["imports"]),
        [
            "crates/core/src/budget.rs",
            "crates/core/src/lib.rs",
            "crates/core/src/store/mod.rs"
        ]
    );
    assert_eq!(
        paths(&file["importers"]),
        ["crates/core/src/lib.rs", "crates/core/src/store/mod.rs"]
    );
    let run = &file["symbols"][0];
    assert_eq!(run["name"], "run");
    assert_eq!(run["uses"], 3);
    assert_eq!(run["used_by"], 1);

    let symbol = method(&ops, &repo, "graph.symbol", json!({"target": "cut"}));
    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| {
                x["pointer"]
                    .as_str()
                    .unwrap()
                    .split("  ")
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    assert_eq!(
        names(&symbol["used_by"]),
        [
            "crates/app/src/cli.rs:3-6",
            "crates/core/src/store/sync.rs:3-5"
        ]
    );
    assert_eq!(names(&symbol["uses"]), ["crates/core/src/budget.rs:2-4"]);

    // A Rust module's pack: its files, its tests and the profile's command.
    let pack = method(&ops, &repo, "pack", json!({"name": "core"}));
    let pack = pack.as_str().unwrap();
    assert!(pack.starts_with("module core\n"), "{pack}");
    assert!(
        pack.contains("\ntests: 2 files\n  crates/core/  2 files\n  run: cargo test"),
        "{pack}"
    );
}

// --- TypeScript beside Rust ---

#[test]
fn typescript_and_rust_in_one_repo_each_resolve_their_own() {
    let mut files = workspace();
    files.push((
        "web/src/money.ts",
        "export function format(x: number): string {\n  return String(x);\n}\n",
    ));
    files.push((
        "web/src/cart.ts",
        "import { format } from './money';\nexport function show(): string {\n  return format(1);\n}\n",
    ));
    files.push((
        "web/src/money.test.ts",
        "import { format } from './money';\ntest('f', () => format(2));\n",
    ));
    let (_dir, repo, home) = setup("mixed", &files);
    let mut store = open(&home);
    let (c, r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(graph.imports("web/src/cart.ts"), ["web/src/money.ts"]);
    assert_eq!(
        users(&sg, "web/src/money.ts", None, "format"),
        ["web/src/cart.ts#show", "web/src/money.test.ts"]
    );
    assert_eq!(
        graph.imports("crates/app/src/main.rs"),
        ["crates/app/src/cli.rs", "crates/core/src/lib.rs"]
    );
    // Each symbol answer names what its own language's resolution cannot see.
    assert!(
        ask(&store, &c, &r, &graph, "format").starts_with("from resolved imports and re-exports;")
    );
    assert!(ask(&store, &c, &r, &graph, "cut").starts_with("from resolved use paths,"));
}
