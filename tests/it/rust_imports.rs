//! Rust imports and uses (decision 0041): resolution of module paths through the file layout,
//! the crate roots and a Cargo workspace; the symbol graph; `impact` for a file, a symbol and
//! the uncommitted change; the `graph.*` methods; a module's pack; and a repo of TypeScript
//! and Rust together. Everything runs on throwaway git repos with synthetic Rust.

use crate::common;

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
        ..Default::default()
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
    // `budget.rs` has a test user and other users: only `core.rs` counts as a test file (fifth
    // audit R3).
    assert_eq!(
        ask(&store, &c, &r, &graph, "tokens"),
        format!(
            "from resolved use paths, modules and re-exports; not seen: method calls on values other than self, macros defined in other files, #[path] modules, external crates
crates/core/src/budget.rs:2-4  pub fn tokens(text: &str) -> usize  # Estimated tokens.  [{h}]
5 uses in 4 files, 1 of them tests:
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
changed, 5 uses in 4 files, 1 of them tests:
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

// --- Fifth audit ---

/// `impact` through the in-process daemon handler.
fn impact_of(ops: &Ops, root: &Path, target: &str) -> String {
    let params = json!({"cwd": root.to_string_lossy(), "target": target});
    ops.handle("impact", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

const RUST_SEEN: &str = "from resolved use paths, modules and re-exports; not seen: method calls on values other than self, macros defined in other files, #[path] modules, external crates";

/// Fifth audit U3: the file of a `#[cfg(test)] mod tests;` is test code: its items are test
/// users and it is among the tests to run.
#[test]
fn a_cfg_test_module_in_its_own_file_is_test_code_u3() {
    let (_dir, repo, home) = setup(
        "test_module",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod store;\n"),
            (
                "src/store.rs",
                "pub fn open() -> usize {\n    1\n}\n\n#[cfg(test)]\nmod tests;\n",
            ),
            (
                "src/store/tests.rs",
                "use super::*;\n\n#[test]\nfn opens() {\n    assert_eq!(open(), 1);\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let h = &git(&repo, &["hash-object", "src/store.rs"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "open"),
        format!(
            "{RUST_SEEN}
src/store.rs:1-3  pub fn open() -> usize  [{h}]
1 use in 1 file, 1 of them tests:
  src/store/tests.rs:3-6  opens
tests to run (1):
  src/store/tests.rs  uses it"
        )
    );
    assert_eq!(
        impact_of(&ops, &repo, "src/store.rs"),
        "src/store.rs
imported by 2 files, 1 of them tests:
  src/lib.rs
  src/store/tests.rs
tests to run (1):
  src/store/tests.rs  imports it"
    );
}

/// Fifth audit U6: in a package with a library and a binary, `crate::` in a module of the
/// binary's `mod` tree is the binary's root.
#[test]
fn crate_in_a_module_of_the_binary_is_the_binary_root_u6() {
    let (_dir, repo, home) = setup(
        "binary_root",
        &[
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            ("src/lib.rs", "pub mod shared;\n\npub fn lib_fn() {}\n"),
            ("src/shared.rs", "pub fn s() {\n    crate::lib_fn();\n}\n"),
            (
                "src/main.rs",
                "mod cli;\n\npub struct Args;\n\nfn main() {\n    cli::run(Args);\n}\n",
            ),
            (
                "src/cli.rs",
                "use crate::Args;\n\npub fn run(a: Args) {\n    let _ = a;\n}\n",
            ),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(graph.imports("src/cli.rs"), ["src/main.rs"]);
    assert_eq!(
        users(&sg, "src/main.rs", None, "Args"),
        ["src/cli.rs#run", "src/main.rs#main"]
    );
    // The library's own modules still have the library as their root.
    assert_eq!(
        users(&sg, "src/lib.rs", None, "lib_fn"),
        ["src/shared.rs#s"]
    );
}

/// Fifth audit U8: a library whose `[lib] path` is outside `src/` is the crate root of the
/// files of its folder.
#[test]
fn a_library_path_outside_src_is_a_crate_root_u8() {
    let (_dir, repo, home) = setup(
        "lib_path",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"kit\"\n\n[lib]\npath = \"lib/root.rs\"\n",
            ),
            ("lib/root.rs", "pub mod helpers;\n\npub fn root_fn() {}\n"),
            ("lib/helpers.rs", "pub fn h() {\n    crate::root_fn();\n}\n"),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        users(&sg, "lib/root.rs", None, "root_fn"),
        ["lib/helpers.rs#h"]
    );
}

/// Fifth audit U9: `*` in a workspace's `members` does not cross a `/`, as in Cargo.
#[test]
fn a_members_glob_does_not_reach_a_nested_package_u9() {
    let (_dir, repo, home) = setup(
        "members_glob",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/a/src/lib.rs", "pub fn top() {}\n"),
            ("crates/a/fuzz/Cargo.toml", "[package]\nname = \"fuzz\"\n"),
            (
                "crates/a/fuzz/src/main.rs",
                "fn main() {\n    a::top();\n}\n",
            ),
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
            ("crates/b/src/main.rs", "fn main() {\n    a::top();\n}\n"),
        ],
    );
    let mut store = open(&home);
    let (_c, _r, graph, _sg) = refresh(&mut store, &home, &repo);
    assert_eq!(
        graph.imports("crates/b/src/main.rs"),
        ["crates/a/src/lib.rs"]
    );
    assert!(graph.imports("crates/a/fuzz/src/main.rs").is_empty());
}

/// Fifth audit U10: `tests/common/mod.rs` is a module of the integration tests, no test to
/// run; its uses still count as tests.
#[test]
fn a_tests_folder_module_is_no_test_to_run_u10() {
    let (_dir, repo, home) = setup(
        "tests_common",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub fn tokens() -> usize {\n    1\n}\n"),
            (
                "tests/common/mod.rs",
                "pub fn setup() -> usize {\n    kit::tokens()\n}\n",
            ),
            (
                "tests/it.rs",
                "mod common;\n\n#[test]\nfn t() {\n    common::setup();\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let h = &git(&repo, &["hash-object", "src/lib.rs"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "tokens"),
        format!(
            "{RUST_SEEN}
src/lib.rs:1-3  pub fn tokens() -> usize  [{h}]
1 use in 1 file, 1 of them tests:
  tests/common/mod.rs:1-3  setup
tests to run (1):
  tests/it.rs  imports a user"
        )
    );
}

/// Fifth audit R1: a deleted library root still has the files that imported it.
#[test]
fn a_deleted_crate_root_names_its_importers_r1() {
    let (_dir, repo, home) = setup(
        "deleted_root",
        &[
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            ("src/lib.rs", "pub mod a;\n\npub fn top() {}\n"),
            ("src/a.rs", "pub fn f() {}\n"),
            (
                "src/main.rs",
                "use app::top;\n\nfn main() {\n    top();\n    app::a::f();\n}\n",
            ),
            (
                "tests/t.rs",
                "use app::top;\n\n#[test]\nfn t() {\n    top();\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    assert!(
        impact_of(&ops, &repo, "src/lib.rs")
            .contains("imported by 2 files, 1 of them tests:\n  src/main.rs\n  tests/t.rs\n")
    );
    git(&repo, &["rm", "-q", "src/lib.rs"]);
    let got = changed(&ops, &repo);
    assert!(
        got.contains(
            "src/lib.rs\ndeleted, imported by 2 files, 1 of them tests:\n  src/main.rs\n  tests/t.rs\n"
        ),
        "{got}"
    );
    assert!(got.contains("\n  tests/t.rs  imports it"), "{got}");
}

/// Fifth audit R4: the own inline tests of an importer or a user are among the tests, in
/// `impact` and in `impact --changed`.
#[test]
fn inline_tests_of_a_user_are_among_the_tests_r4() {
    let (_dir, repo, home) = setup(
        "user_inline",
        &[
            ("Cargo.toml", "[package]\nname = \"app\"\n"),
            (
                "src/main.rs",
                "mod util;\n\nfn render() -> usize {\n    util::run()\n}\n\nfn main() {\n    render();\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert_eq!(super::render(), 1);\n    }\n}\n",
            ),
            ("src/util.rs", "pub fn run() -> usize {\n    1\n}\n"),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let h = &git(&repo, &["hash-object", "src/util.rs"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "run"),
        format!(
            "{RUST_SEEN}
src/util.rs:1-3  pub fn run() -> usize  [{h}]
1 use in 1 file:
  src/main.rs:3-5  render
tests to run (1):
  src/main.rs  inline tests of a user"
        )
    );
    assert_eq!(
        impact_of(&ops, &repo, "src/util.rs"),
        "src/util.rs
imported by 1 file:
  src/main.rs
tests to run (1):
  src/main.rs  inline tests of an importer"
    );
    std::fs::remove_file(repo.join("src/util.rs")).unwrap();
    let got = changed(&ops, &repo);
    assert!(
        got.ends_with("tests to run (1):\n  src/main.rs  inline tests of an importer"),
        "{got}"
    );
}

/// Fifth audit R2, R5, R7: TypeScript and Rust in one repo with a TypeScript test command: a
/// name both define gets the first line of each language, the `run:` line never hands a `.rs`
/// file to the TypeScript runner, and `impact --changed` answers for both.
#[test]
fn typescript_and_rust_together_name_run_line_and_change_r2_r5_r7() {
    let mut files = workspace();
    files.push((
        "web/src/tokens.ts",
        "export function tokens(s: string): number {\n  return s.length;\n}\n",
    ));
    files.push((
        "web/src/tokens.test.ts",
        "import { tokens } from './tokens';\ntest('t', () => tokens('a'));\n",
    ));
    let (_dir, repo, home) = setup("mixed_run", &files);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let rs = &git(&repo, &["hash-object", "crates/core/src/budget.rs"])[..7];
    let ts = &git(&repo, &["hash-object", "web/src/tokens.ts"])[..7];
    const TS_SEEN: &str = "from resolved imports and re-exports; not seen: uses through an object other than a namespace import (a method's through an instance are looked for only in the files that use its class), aliases not in a tsconfig or jsconfig, external packages";
    assert_eq!(
        impact_of(&ops, &repo, "tokens"),
        format!(
            "{RUST_SEEN}
{TS_SEEN}
crates/core/src/budget.rs:2-4  pub fn tokens(text: &str) -> usize  # Estimated tokens.  [{rs}]
5 uses in 4 files, 1 of them tests:
  crates/app/src/cli.rs:3-6  start
  crates/core/src/budget.rs:6-9  cut
  crates/core/src/store/mod.rs:8-11  Store.open
  crates/core/src/budget.rs:15-18  tests.counts
  crates/core/tests/core.rs:6-12  opens
tests to run (2):
  crates/core/src/budget.rs  inline tests
  crates/core/tests/core.rs  uses it
web/src/tokens.ts:1-3  function tokens(s: string): number  [{ts}]
1 use in 1 file, 1 of them tests:
  web/src/tokens.test.ts
tests to run (1):
  web/src/tokens.test.ts  same name
run: vitest run web/src/tokens.test.ts
run the Rust tests: cargo test budget::; cargo test --test core"
        )
    );
    // Only Rust tests: no TypeScript command at all.
    let file = impact_of(&ops, &repo, "crates/core/src/budget.rs");
    assert!(
        file.ends_with("\nrun the Rust tests: cargo test budget::; cargo test --test core"),
        "{file}"
    );
    write(
        &repo,
        "crates/core/src/budget.rs",
        &BUDGET.replace("text.len() / 4", "text.len() / 3"),
    );
    write(
        &repo,
        "web/src/tokens.ts",
        "export function tokens(s: string): number {\n  return s.length + 1;\n}\n",
    );
    let got = changed(&ops, &repo);
    assert!(
        got.starts_with("2 files changed against HEAD: 2 symbols changed, 0 added, 0 removed\n"),
        "{got}"
    );
    assert!(
        got.contains("\nchanged, 5 uses in 4 files, 1 of them tests:\n"),
        "{got}"
    );
    assert!(
        got.contains("\nchanged, 1 use in 1 file, 1 of them tests:\n  web/src/tokens.test.ts\n"),
        "{got}"
    );
    assert!(
        got.ends_with(
            "tests to run (3):
  crates/core/src/budget.rs  inline tests
  crates/core/tests/core.rs  uses it
  web/src/tokens.test.ts  same name
run: vitest run web/src/tokens.test.ts
run the Rust tests: cargo test budget::; cargo test --test core"
        ),
        "{got}"
    );
}

/// Fifth audit U5 and R6: a path in an attribute makes `src/cli.rs` an importer of
/// `src/budget.rs`, and a Rust file's integration test is found by name (`tests/cli.rs` runs
/// `src/cli.rs` through the binary and imports nothing of it).
#[test]
fn attribute_paths_and_integration_tests_by_name_u5_r6() {
    let (_dir, repo, home) = setup(
        "by_name",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod budget;\npub mod cli;\n"),
            ("src/budget.rs", "pub const DEFAULT: usize = 800;\n"),
            (
                "src/cli.rs",
                "#[derive(Debug)]\npub struct Args {\n    #[arg(default_value_t = crate::budget::DEFAULT)]\n    pub budget: usize,\n}\n",
            ),
            ("tests/cli.rs", "#[test]\nfn runs() {}\n"),
            ("tests/budget.rs", "#[test]\nfn b() {}\n"),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    assert_eq!(
        impact_of(&ops, &repo, "src/budget.rs"),
        "src/budget.rs
imported by 2 files:
  src/cli.rs
  src/lib.rs
tests to run (2):
  tests/budget.rs  same name
  tests/cli.rs  same name as an importer"
    );
    let h = &git(&repo, &["hash-object", "src/budget.rs"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "DEFAULT"),
        format!(
            "{RUST_SEEN}
src/budget.rs:1-1  pub const DEFAULT: usize = 800  [{h}]
1 use in 1 file:
  src/cli.rs:1-5  Args
tests to run (2):
  tests/budget.rs  same name
  tests/cli.rs  same name as a user"
        )
    );
}

// --- Fifth audit, second look ---

/// A package whose unit tests live in a `tests` folder under `src/` and whose integration tests
/// share helpers in `tests/common/`.
fn unit_and_integration() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", "[package]\nname = \"kit\"\n"),
        ("src/lib.rs", "pub mod store;\n"),
        (
            "src/store.rs",
            "pub fn open() -> usize {\n    1\n}\n\n#[cfg(test)]\nmod tests;\n",
        ),
        (
            "src/store/tests/mod.rs",
            "mod deeper;\n\nuse super::*;\n\n#[test]\nfn opens() {\n    assert_eq!(open(), 1);\n}\n",
        ),
        (
            "src/store/tests/deeper.rs",
            "use crate::store::open;\n\n#[test]\nfn deep() {\n    assert_eq!(open(), 1);\n}\n",
        ),
        (
            "tests/store.rs",
            "#[test]\nfn s() {\n    kit::store::open();\n}\n",
        ),
        ("tests/common/mod.rs", "pub mod helpers;\n"),
        (
            "tests/common/helpers.rs",
            "pub fn h() -> usize {\n    kit::store::open()\n}\n",
        ),
        (
            "tests/it.rs",
            "mod common;\n\n#[test]\nfn t() {\n    common::helpers::h();\n}\n",
        ),
    ]
}

/// Fifth audit V1, V2, V7: a `tests` folder under `src/` holds unit-test modules, run by their
/// module path, not `--test`; a file of `tests/common/` other than a test target is no test to
/// run; and a test command without `{files}` that is not Cargo's stays beside the Cargo line.
#[test]
fn rust_run_line_for_unit_test_folders_helpers_and_other_commands_v1_v2_v7() {
    let (_dir, repo, home) = setup("run_line", &unit_and_integration());
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"vitest run {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "open");
    // A user, but not a test to run (V2).
    assert!(
        got.contains("\n  tests/common/helpers.rs:1-3  h\n"),
        "{got}"
    );
    assert!(!got.contains("\n  tests/common/helpers.rs  "), "{got}");
    assert!(
        got.ends_with(
            "tests to run (4):
  tests/store.rs  same name
  src/store/tests/deeper.rs  uses it
  src/store/tests/mod.rs  uses it
  tests/it.rs  imports a user
run the Rust tests: cargo test --test store; cargo test store::tests::; cargo test --test it"
        ),
        "{got}"
    );
    assert!(!got.contains("cargo test --test mod"), "{got}");
    assert!(!got.contains("cargo test --test deeper"), "{got}");
    assert!(!got.contains("cargo test;"), "{got}");
    assert!(!got.ends_with("cargo test"), "{got}");

    // A command that runs everything and is not Cargo's is kept, the Cargo line after it (V7).
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"just test\"\n",
    );
    let got = impact_of(&ops, &repo, "open");
    assert!(
        got.ends_with(
            "\nrun: just test\nrun the Rust tests: cargo test --test store; cargo test store::tests::; cargo test --test it"
        ),
        "{got}"
    );
    // Cargo's own command runs every test: one line, as before.
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test\"\n",
    );
    let got = impact_of(&ops, &repo, "open");
    assert!(got.ends_with("\nrun: cargo test"), "{got}");
}

/// Fifth audit V9: `impact` of a `mod name;` declaration is the impact of the module's file.
#[test]
fn impact_of_a_mod_declaration_is_its_file_s_v9() {
    let (_dir, repo, home) = setup("mod_item", &unit_and_integration());
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "store");
    let file = impact_of(&ops, &repo, "src/store.rs");
    let h = &git(&repo, &["hash-object", "src/lib.rs"])[..7];
    // The file's answer after its first line, under the declaration's pointer.
    let (_, rest) = file.split_once('\n').unwrap();
    assert_eq!(
        got,
        format!(
            "{RUST_SEEN}\nsrc/lib.rs:1-1  pub mod store  [{h}]\nmodule file src/store.rs\n{rest}"
        )
    );
    assert!(rest.starts_with("imported by "), "{rest}");
}

/// Fifth audit V3: a deleted `src/main.rs` beside a library still names the files of its `mod`
/// tree that imported it.
#[test]
fn a_deleted_binary_root_names_its_importers_v3() {
    let (_dir, repo, home) = setup(
        "deleted_main",
        &[
            ("app/Cargo.toml", "[package]\nname = \"app\"\n"),
            ("app/src/lib.rs", "pub mod shared;\n\npub fn lib_fn() {}\n"),
            ("app/src/shared.rs", "pub fn s() {}\n"),
            (
                "app/src/main.rs",
                "mod cli;\nmod shared;\n\npub struct Args;\n\nfn main() {\n    cli::run();\n    app::lib_fn();\n}\n",
            ),
            (
                "app/src/cli.rs",
                "use crate::Args;\n\npub fn run() {\n    let _a = Args;\n    super::Args;\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    assert!(
        impact_of(&ops, &repo, "app/src/main.rs").contains("imported by 1 file:\n  app/src/cli.rs"),
    );
    git(&repo, &["rm", "-q", "app/src/main.rs"]);
    let got = changed(&ops, &repo);
    assert!(
        got.contains("app/src/main.rs\ndeleted, imported by 1 file:\n  app/src/cli.rs"),
        "{got}"
    );
}

/// Fifth audit V8: a module's pack never hands a Rust test folder to a command: Cargo's with
/// `{files}` and any other get the Cargo line `impact` gives.
#[test]
fn a_pack_runs_rust_tests_as_cargo_does_v8() {
    let (_dir, repo, home) = setup("pack_run", &workspace());
    let ops = Ops::open(&home).unwrap();
    let modules = "[modules]\nadapter = \"directory\"\nroots = [\"crates/*\"]\n\n";
    for (command, run) in [
        (
            "cargo test {files}",
            "\n  run the Rust tests: cargo test --test core",
        ),
        (
            "vitest run {files}",
            "\n  run the Rust tests: cargo test --test core",
        ),
        (
            "just test",
            "\n  run: just test\n  run the Rust tests: cargo test --test core",
        ),
        ("cargo test", "\n  run: cargo test"),
    ] {
        write(
            &home,
            "profiles/repo.toml",
            &format!("{modules}[tests]\ncommand = \"{command}\"\n"),
        );
        let pack = method(&ops, &repo, "pack", json!({"name": "core"}));
        let pack = pack.as_str().unwrap();
        let tests = pack.split_once("\ntests: ").expect(pack).1;
        let tests = tests.split("\n\n").next().unwrap();
        assert!(tests.contains("crates/core/  2 files"), "{pack}");
        assert!(tests.ends_with(run), "{command}: {pack}");
        assert!(!tests.contains("crates/core/tests"), "{command}: {pack}");
    }
}

/// Fifth audit V11: a file whose top holds `#![cfg(test)]` is test code, though no `#[cfg(test)]`
/// declares it.
#[test]
fn a_cfg_test_file_is_test_code_v11() {
    let (_dir, repo, home) = setup(
        "cfg_test_file",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod store;\nmod checks;\n"),
            ("src/store.rs", "pub fn open() -> usize {\n    1\n}\n"),
            (
                "src/checks.rs",
                "#![cfg(test)]\n\nuse crate::store::open;\n\nfn twice() -> usize {\n    open() * 2\n}\n\n#[test]\nfn c() {\n    assert_eq!(twice(), 2);\n}\n",
            ),
        ],
    );
    let ops = Ops::open(&home).unwrap();
    let h = &git(&repo, &["hash-object", "src/store.rs"])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "open"),
        format!(
            "{RUST_SEEN}
src/store.rs:1-3  pub fn open() -> usize  [{h}]
1 use in 1 file, 1 of them tests:
  src/checks.rs:5-7  twice
tests to run (1):
  src/checks.rs  uses it"
        )
    );
}

// --- `Type::item` (decision 0063) ---

/// A crate whose types have items in `impl` and `trait` blocks, some in another file than the
/// type: `Cart` and `Order` both have a `new`, `Cart`'s `total` and its `Priced` items are in
/// `pay.rs`.
fn shop_crate() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "pub mod cart;\npub mod checkout;\npub mod order;\nmod pay;\n",
        ),
        (
            "src/cart.rs",
            "pub struct Cart;

pub trait Priced {
    fn price(&self) -> usize;
    fn tag() -> &'static str;
}

impl Cart {
    pub const LIMIT: usize = 10;

    pub fn new() -> Cart {
        Cart
    }
}
",
        ),
        (
            "src/order.rs",
            "pub struct Order;

impl Order {
    pub fn new() -> Order {
        Order
    }

    pub fn again() -> Order {
        Self::new()
    }
}
",
        ),
        (
            "src/pay.rs",
            "use crate::cart::{Cart, Priced};

impl Cart {
    pub fn total(&self) -> usize {
        1
    }
}

impl Priced for Cart {
    fn price(&self) -> usize {
        2
    }

    fn tag() -> &'static str {
        \"cart\"
    }
}
",
        ),
        (
            "src/checkout.rs",
            "use crate::cart::{Cart, Priced};
use crate::order::Order;

pub fn start() -> usize {
    let cart = Cart::new();
    cart.total() + Cart::total(&cart)
}

pub fn place() -> Order {
    Order::new()
}

pub fn quote(cart: &Cart) -> usize {
    Priced::price(cart) + Cart::LIMIT
}

pub fn label() -> &'static str {
    Cart::tag()
}

pub fn missing() -> usize {
    Cart::nothing()
}
",
        ),
    ]
}

/// Decision 0063: `Type::item` reaches the type and its items of that name, in any file of the
/// crate; of two types with a `new`, only the one named; through a trait, the trait's own item;
/// a name no item has, the type alone, as before.
#[test]
fn type_items_are_used_through_the_type_s_name() {
    let (_dir, repo, home) = setup("type_items", &shop_crate());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let c = "src/checkout.rs";
    assert_eq!(
        used(&sg, c, None, "start"),
        [
            "src/cart.rs#Cart",
            "src/cart.rs#Cart.new",
            "src/pay.rs#Cart.total"
        ]
    );
    assert_eq!(
        used(&sg, c, None, "place"),
        ["src/order.rs#Order", "src/order.rs#Order.new"]
    );
    assert_eq!(
        users(&sg, "src/cart.rs", Some("Cart"), "new"),
        ["src/checkout.rs#start"]
    );
    assert_eq!(
        users(&sg, "src/order.rs", Some("Order"), "new"),
        ["src/checkout.rs#place", "src/order.rs#Order.again"]
    );
    // Through the trait: its own declaration, not the impl's; an associated constant too.
    assert_eq!(
        used(&sg, c, None, "quote"),
        [
            "src/cart.rs#Cart",
            "src/cart.rs#Priced",
            "src/cart.rs#Priced.price",
            "src/cart.rs#Cart.LIMIT"
        ]
    );
    assert!(users(&sg, "src/pay.rs", Some("Cart"), "price").is_empty());
    // A trait's item implemented for the type, through the type's name.
    assert_eq!(
        used(&sg, c, None, "label"),
        ["src/cart.rs#Cart", "src/pay.rs#Cart.tag"]
    );
    assert!(users(&sg, "src/cart.rs", Some("Priced"), "tag").is_empty());
    // No item of that name: the type alone.
    assert_eq!(used(&sg, c, None, "missing"), ["src/cart.rs#Cart"]);
    // `Self::new()`: `again` uses its return type and `Order`'s `new` (decision 0069).
    assert_eq!(
        used(&sg, "src/order.rs", Some("Order"), "again"),
        ["src/order.rs#Order", "src/order.rs#Order.new"]
    );
}

/// Decision 0063: `impact` of a method in an `impl` in another file than its type lists its
/// callers through the type's name, which the users of the type in the method's own file had
/// missed; the first line says which uses are resolved.
#[test]
fn impact_of_a_rust_method_lists_its_callers_through_the_type() {
    let (_dir, repo, home) = setup("type_items_impact", &shop_crate());
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    let pay = &git(&repo, &["hash-object", "src/pay.rs"])[..7];
    let order = &git(&repo, &["hash-object", "src/order.rs"])[..7];
    assert_eq!(
        ask(&store, &c, &r, &graph, "Cart::total"),
        format!(
            "resolved: its uses as Cart::total and through self and Self, also through the types and traits inheriting it; approximate: users of its type that mention total; {RUST_SEEN}
src/pay.rs:4-6  pub fn Cart.total(&self) -> usize  [{pay}]
1 use in 1 file:
  src/checkout.rs:4-7  start
no test uses it"
        )
    );
    // `place` through `Order::new`, not `start`, which calls `Cart::new`; `Order.again` through
    // `Self::new()` (decision 0069).
    assert_eq!(
        ask(&store, &c, &r, &graph, "Order::new"),
        format!(
            "resolved: its uses as Order::new and through self and Self, also through the types and traits inheriting it; approximate: users of its type that mention new; {RUST_SEEN}
src/order.rs:4-6  pub fn Order.new() -> Order  [{order}]
2 uses in 2 files:
  src/checkout.rs:9-11  place
  src/order.rs:8-10  Order.again
no test uses it"
        )
    );
}

/// Decision 0063: beside another language, the first line adds the Rust uses after the
/// approximate clause.
#[test]
fn the_first_line_names_rust_type_uses_beside_typescript() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "pub struct Cart;\n\nimpl Cart {\n    pub fn total(&self) -> usize {\n        1\n    }\n}\n",
        ),
        (
            "src/cart.ts",
            "export class Cart {\n  total() {\n    return 1;\n  }\n}\n",
        ),
    ];
    let (_dir, repo, home) = setup("type_items_mixed", &files);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    let answer = ask(&store, &c, &r, &graph, "Cart.total");
    let first = answer.lines().next().unwrap();
    assert!(
        first.starts_with(
            "approximate: users of its class that mention total, and in TypeScript its uses through this, super and the class's name, its subclasses' included, and as a member of any other value (x.m) in the files that use its class, and in Rust its uses as Cart::total and through self and Self, also through the types and traits inheriting it; "
        ),
        "{answer}"
    );
}

/// Audit 29 A: a function of an inline module is no item of a type; its `util::helper` uses
/// are not resolved to it, and the first line does not say they are.
#[test]
fn the_first_line_claims_no_type_uses_for_an_inline_module_s_item() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "pub mod util {\n    pub fn helper() -> usize {\n        1\n    }\n}\n\npub fn run() -> usize {\n    util::helper()\n}\n",
        ),
    ];
    let (_dir, repo, home) = setup("type_items_module", &files);
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    let answer = ask(&store, &c, &r, &graph, "util::helper");
    let first = answer.lines().next().unwrap();
    assert!(
        first.starts_with("approximate: users of its class that mention helper; "),
        "{answer}"
    );
}

/// A crate whose methods call each other through `self` and `Self` (decision 0069): `Cart` and
/// `Order` both have a `total` and a `count`; `Cart` has an `impl` in `pay.rs`; `convert.rs`
/// implements a conversion for `api::User` beside a `use` of `model::User`.
fn self_crate() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "pub mod api;\npub mod cart;\npub mod convert;\npub mod model;\nmod pay;\n",
        ),
        (
            "src/cart.rs",
            "pub struct Cart;
pub struct Order;

pub trait Priced {
    fn price(&self) -> usize;
    fn twice(&self) -> usize {
        self.price() * 2
    }
}

impl Cart {
    pub fn new() -> Cart {
        Cart
    }

    pub fn total(&self) -> usize {
        self.count() + Self::fee()
    }

    fn count(&self) -> usize {
        let add = |x: usize| x + self.fee_of(x);
        add(1)
    }

    fn fee() -> usize {
        1
    }

    fn fee_of(&self, x: usize) -> usize {
        x + self.twice()
    }

    fn nested(&self) -> usize {
        struct Local;
        impl Local {
            fn count(&self) -> usize {
                self.total()
            }
        }
        0
    }
}

impl Order {
    pub fn new() -> Order {
        Order
    }

    pub fn total(&self) -> usize {
        self.count() + <Cart as Priced>::price(&Cart::new())
    }

    fn count(&self) -> usize {
        2
    }
}

impl Priced for Cart {
    fn price(&self) -> usize {
        self.total()
    }
}

mod extra;
",
        ),
        (
            "src/cart/extra.rs",
            "impl super::Cart {
    pub fn extra(&self) -> usize {
        self.total()
    }
}
",
        ),
        (
            "src/pay.rs",
            "use crate::cart::Cart;

impl Cart {
    pub fn pay(&self) -> usize {
        self.total() + Self::fee()
    }
}

pub fn checkout() -> usize {
    crate::cart::Cart::new().pay()
}
",
        ),
        (
            "src/api.rs",
            "pub struct User;

impl User {
    pub fn build() -> User {
        User
    }
}
",
        ),
        (
            "src/model.rs",
            "pub struct User;

impl User {
    pub fn from(_name: &str) -> User {
        User
    }
}
",
        ),
        (
            "src/convert.rs",
            "use crate::api;
use crate::model::User;

impl From<User> for api::User {
    fn from(_u: User) -> Self {
        Self::build()
    }
}

pub fn make() -> User {
    User::from(\"a\")
}
",
        ),
    ]
}

/// Decision 0069: `self.m()`, `Self::m()` and `<Type as Trait>::m()` reach the items of that
/// name of the type of the `impl` or `trait` holding them, in any file; of two types with a
/// `count`, only the receiver's; through a closure too; not from an `impl` nested in a function.
/// A trait's default method through an implementing type is reached since decision 0070. An
/// `impl` of a path files its items under that path's type, a root path keeps its member.
#[test]
fn self_uses_reach_the_items_of_the_impl_s_type() {
    let (_dir, repo, home) = setup("self_uses", &self_crate());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let c = "src/cart.rs";
    // `self.count()` and `Self::fee()`: `Cart`'s, not `Order`'s; no edge to `Cart` itself.
    assert_eq!(
        used(&sg, c, Some("Cart"), "total"),
        ["src/cart.rs#Cart.count", "src/cart.rs#Cart.fee"]
    );
    assert_eq!(
        used(&sg, c, Some("Order"), "total"),
        [
            "src/cart.rs#Cart",
            "src/cart.rs#Priced",
            "src/cart.rs#Cart.new",
            "src/cart.rs#Order.count",
            "src/cart.rs#Cart.price"
        ]
    );
    // Through a closure; a trait's default method through the type (decision 0070).
    assert_eq!(
        used(&sg, c, Some("Cart"), "count"),
        ["src/cart.rs#Cart.fee_of"]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "fee_of"),
        ["src/cart.rs#Priced.twice"]
    );
    // An `impl` nested in a function has its own `self`.
    assert!(used(&sg, c, Some("Cart"), "nested").is_empty());
    // In a trait's default method, the trait's own item; in a trait impl, the type's.
    assert_eq!(
        used(&sg, c, Some("Priced"), "twice"),
        ["src/cart.rs#Priced.price"]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "price"),
        ["src/cart.rs#Cart.total"]
    );
    // An `impl` in another file than the type; a root path with its member.
    assert_eq!(
        used(&sg, "src/pay.rs", Some("Cart"), "pay"),
        ["src/cart.rs#Cart.total", "src/cart.rs#Cart.fee"]
    );
    assert_eq!(
        users(&sg, c, Some("Cart"), "fee"),
        ["src/cart.rs#Cart.total", "src/pay.rs#Cart.pay"]
    );
    assert_eq!(
        used(&sg, "src/pay.rs", None, "checkout"),
        ["src/cart.rs#Cart", "src/cart.rs#Cart.new"]
    );
    // `impl From<User> for api::User` beside `use crate::model::User`: its `from` is
    // `api::User`'s, so `User::from` aimed at `model::User` does not reach it, and its
    // `Self::build()` reaches `api::User`'s.
    let cv = "src/convert.rs";
    assert_eq!(
        used(&sg, cv, None, "make"),
        ["src/model.rs#User", "src/model.rs#User.from"]
    );
    assert_eq!(
        used(&sg, cv, Some("User"), "from"),
        ["src/api.rs#User.build", "src/model.rs#User"]
    );
    assert!(users(&sg, cv, Some("User"), "from").is_empty());
    // `impl super::Cart` in a submodule, with no `use` of `Cart`.
    assert_eq!(
        used(&sg, "src/cart/extra.rs", Some("Cart"), "extra"),
        ["src/cart.rs#Cart.total"]
    );
}

/// Decision 0069: `impact` of a method lists its callers through `self` and `Self`, in its
/// type's file and in an `impl` in another; `impact --changed` names them as the changed
/// method's users.
#[test]
fn impact_of_a_rust_method_lists_its_callers_through_self() {
    let (_dir, repo, home) = setup("self_uses_impact", &self_crate());
    let mut store = open(&home);
    let (c, r, graph, _sg) = refresh(&mut store, &home, &repo);
    let cart = &git(&repo, &["hash-object", "src/cart.rs"])[..7];
    // `Cart.total` through `Self::fee()`, `pay.rs`'s `Cart.pay` too; the file `pay.rs` uses
    // `Cart` and mentions `fee` (the approximate rule).
    assert_eq!(
        ask(&store, &c, &r, &graph, "Cart::fee"),
        format!(
            "resolved: its uses as Cart::fee and through self and Self, also through the types and traits inheriting it; approximate: users of its type that mention fee; {RUST_SEEN}
src/cart.rs:25-27  fn Cart.fee() -> usize  [{cart}]
3 uses in 2 files:
  src/cart.rs:16-18  Cart.total
  src/pay.rs
  src/pay.rs:4-6  Cart.pay
no test uses it"
        )
    );
    // `Order.total`'s `self.count()`, not `Cart.total`'s.
    assert_eq!(
        ask(&store, &c, &r, &graph, "Order::count"),
        format!(
            "resolved: its uses as Order::count and through self and Self, also through the types and traits inheriting it; approximate: users of its type that mention count; {RUST_SEEN}
src/cart.rs:53-55  fn Order.count(&self) -> usize  [{cart}]
1 use in 1 file:
  src/cart.rs:49-51  Order.total
no test uses it"
        )
    );
    drop(store);
    let ops = Ops::open(&home).unwrap();
    let text = std::fs::read_to_string(repo.join("src/cart.rs")).unwrap();
    write(
        &repo,
        "src/cart.rs",
        &text.replace(
            "usize {\n        1\n    }\n\n    fn fee_of",
            "usize {\n        3\n    }\n\n    fn fee_of",
        ),
    );
    let h = &git(&repo, &["hash-object", "src/cart.rs"])[..7];
    assert_eq!(
        changed(&ops, &repo),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
src/cart.rs:25-27  fn Cart.fee() -> usize  [{h}]
changed, 3 uses in 2 files:
  src/cart.rs:16-18  Cart.total
  src/pay.rs
  src/pay.rs:4-6  Cart.pay
no test covers the change"
        )
    );
}

/// A crate whose types implement traits with default methods (decision 0070): `Priced: Base`
/// has `twice` and a `fee`, which `Cart`'s `impl Priced` overrides; `Counted` has a `fee` too;
/// `Order` has a `fee` of its own; `Both` implements `Priced`, `Counted` and `Base`; `Ping` and
/// `Pong` extend each other; `Far` implements a trait of an outside crate.
fn traits_crate() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "pub mod cart;\npub mod mixed;\npub mod order;\npub mod pricing;\n",
        ),
        (
            "src/pricing.rs",
            "pub trait Base {
    fn base(&self) -> usize {
        0
    }
}

pub trait Priced: Base {
    fn price(&self) -> usize;

    fn twice(&self) -> usize {
        self.price() * 2 + self.base()
    }

    fn fee(&self) -> usize {
        1
    }
}

pub trait Counted {
    fn fee(&self) -> usize {
        2
    }
}
",
        ),
        (
            "src/cart.rs",
            "use crate::pricing::{Base, Priced};

pub struct Cart;

impl Cart {
    pub fn total(&self) -> usize {
        self.twice() + Cart::twice(self) + self.fee()
    }

    pub fn count(&self) -> usize {
        self.total()
    }
}

impl Priced for Cart {
    fn price(&self) -> usize {
        3
    }

    fn fee(&self) -> usize {
        4
    }
}

impl Base for Cart {}
",
        ),
        (
            "src/order.rs",
            "pub struct Order;

impl Order {
    fn fee(&self) -> usize {
        9
    }

    pub fn run(&self) -> usize {
        self.fee()
    }
}
",
        ),
        (
            "src/mixed.rs",
            "use crate::pricing::{Base, Counted, Priced};

pub struct Both;

impl Priced for Both {
    fn price(&self) -> usize {
        1
    }
}

impl Counted for Both {}

impl Base for Both {}

impl Both {
    pub fn go(&self) -> usize {
        self.fee() + self.base()
    }
}

pub trait Ping: Pong {
    fn go(&self) -> usize {
        self.spin()
    }
}

pub trait Pong: Ping {
    fn back(&self) -> usize {
        self.spin()
    }
}

pub struct Far;

impl serde::Serialize for Far {}

impl Far {
    pub fn go(&self) -> usize {
        self.serialize()
    }
}
",
        ),
    ]
}

/// Decision 0070: an item a type does not declare, through `self` or the type's name, reaches
/// the item of a trait it implements, and in a trait's default method the item of a trait it
/// extends. The type's own item wins (`Cart`'s `fee` over `Priced`'s); of two unrelated types
/// with a `fee`, only the receiver's; two traits with the item give nothing; a trait reached
/// twice (`Base`, through `Priced` and directly) gives its own; a cycle of traits ends with
/// nothing; a trait outside the repo gives nothing.
#[test]
fn trait_items_are_reached_through_the_implementing_types() {
    let (_dir, repo, home) = setup("traits", &traits_crate());
    let mut store = open(&home);
    let (_c, _r, _graph, sg) = refresh(&mut store, &home, &repo);
    let (c, p, m) = ("src/cart.rs", "src/pricing.rs", "src/mixed.rs");
    assert_eq!(
        used(&sg, c, Some("Cart"), "total"),
        [
            "src/cart.rs#Cart",
            "src/cart.rs#Cart.fee",
            "src/pricing.rs#Priced.twice"
        ]
    );
    assert_eq!(
        used(&sg, c, Some("Cart"), "count"),
        ["src/cart.rs#Cart.total"]
    );
    assert_eq!(
        used(&sg, p, Some("Priced"), "twice"),
        ["src/pricing.rs#Base.base", "src/pricing.rs#Priced.price"]
    );
    assert_eq!(
        used(&sg, "src/order.rs", Some("Order"), "run"),
        ["src/order.rs#Order.fee"]
    );
    assert!(users(&sg, p, Some("Priced"), "fee").is_empty());
    assert_eq!(
        used(&sg, m, Some("Both"), "go"),
        ["src/pricing.rs#Base.base"]
    );
    assert!(used(&sg, m, Some("Ping"), "go").is_empty());
    assert!(used(&sg, m, Some("Pong"), "back").is_empty());
    assert!(used(&sg, m, Some("Far"), "go").is_empty());
}

/// Decision 0070: `impact` of a trait's default method lists the implementing type's methods
/// calling it through `self` and the type's name; `impact --changed` names them as the changed
/// method's users.
#[test]
fn impact_of_a_trait_s_default_method_lists_its_callers_through_the_types() {
    let (_dir, repo, home) = setup("traits_impact", &traits_crate());
    let ops = Ops::open(&home).unwrap();
    let path = "src/pricing.rs";
    let h = &git(&repo, &["hash-object", path])[..7];
    assert_eq!(
        impact_of(&ops, &repo, "Priced::twice"),
        format!(
            "resolved: its uses as Priced::twice and through self and Self, also through the types and traits inheriting it; approximate: users of its type that mention twice; {RUST_SEEN}
src/pricing.rs:10-12  fn Priced.twice(&self) -> usize  [{h}]
1 use in 1 file:
  src/cart.rs:6-8  Cart.total
no test uses it"
        )
    );
    let text = std::fs::read_to_string(repo.join(path)).unwrap();
    write(&repo, path, &text.replace("* 2", "* 3"));
    let h = &git(&repo, &["hash-object", path])[..7];
    assert_eq!(
        changed(&ops, &repo),
        format!(
            "1 file changed against HEAD: 1 symbol changed, 0 added, 0 removed
src/pricing.rs:10-12  fn Priced.twice(&self) -> usize  [{h}]
changed, 1 use in 1 file:
  src/cart.rs:6-8  Cart.total
no test covers the change"
        )
    );
}

// --- One test binary (decision 0071, 2026-12-05) ---

/// A package whose integration tests are mostly one binary, `it` (`tests/it/main.rs` with
/// `mod` lines only, one of them a `#[path]` module outside its folder: two modules with tests,
/// one in a folder and using the `#[path]` module through the root, and shared helpers
/// without), beside a binary `api` whose root declares its module in a subfolder through
/// `#[path]`, and a flat test target.
fn one_binary() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", "[package]\nname = \"kit\"\n"),
        ("src/lib.rs", "pub mod cli;\npub mod store;\n"),
        ("src/store.rs", "pub fn open() -> usize {\n    1\n}\n"),
        ("src/cli.rs", "pub fn run() -> usize {\n    2\n}\n"),
        (
            "tests/it/main.rs",
            "#[path = \"../common/mod.rs\"]\nmod common;\nmod cli;\nmod deep;\nmod helpers;\nmod store;\n",
        ),
        ("tests/common/mod.rs", "pub fn one() -> usize {\n    1\n}\n"),
        (
            "tests/it/store.rs",
            "#[test]\nfn opens() {\n    assert_eq!(kit::store::open(), 1);\n}\n",
        ),
        ("tests/it/deep/mod.rs", "mod more;\n"),
        (
            "tests/it/deep/more.rs",
            "#[test]\nfn opens_too() {\n    assert_eq!(kit::store::open(), crate::common::one());\n}\n",
        ),
        (
            "tests/it/helpers.rs",
            "pub fn run_twice() -> usize {\n    kit::cli::run() * 2\n}\n",
        ),
        (
            "tests/it/cli.rs",
            "use crate::helpers::run_twice;\n\n#[test]\nfn runs() {\n    assert_eq!(run_twice(), 4);\n}\n",
        ),
        (
            "tests/api.rs",
            "#[path = \"api/v1/orders.rs\"]\nmod orders;\n",
        ),
        (
            "tests/api/v1/orders.rs",
            "#[test]\nfn orders_open() {\n    assert_eq!(kit::store::open(), 1);\n}\n",
        ),
        (
            "tests/flat.rs",
            "#[test]\nfn f() {\n    assert_eq!(kit::store::open(), 1);\n}\n",
        ),
    ]
}

/// A module of a test target with tests is run by its module path, not the whole target; the
/// modules of one target share one command; a module `#[path]` declares runs its target whole,
/// never by a filter made of its folders (audit 42); a flat test target stays `--test <name>`.
#[test]
fn a_module_of_one_test_binary_is_run_by_its_module_path() {
    let (_dir, repo, home) = setup("one_binary", &one_binary());
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "open");
    assert!(
        got.ends_with(
            "tests to run (4):
  tests/it/store.rs  same name
  tests/api/v1/orders.rs  uses it
  tests/flat.rs  uses it
  tests/it/deep/more.rs  uses it
run the Rust tests: cargo test --test it -- store:: deep::more::; cargo test --test api; cargo test --test flat"
        ),
        "{got}"
    );
    // The file's answer names the same commands.
    let file = impact_of(&ops, &repo, "src/store.rs");
    assert!(
        file.ends_with(
            "\nrun the Rust tests: cargo test --test it -- store:: deep::more::; cargo test --test api; cargo test --test flat"
        ),
        "{file}"
    );
    assert!(!file.contains("tests/it/main.rs  "), "{file}");

    assert!(!file.contains("orders::"), "{file}");

    // A module file asked about is its own test, in place of the root that declares it; a
    // module importing the root that only declares modules (`crate::common`) imports no
    // importer through it.
    let own = impact_of(&ops, &repo, "tests/it/store.rs");
    assert!(
        own.ends_with(
            "tests to run (1):
  tests/it/store.rs  its own tests
run the Rust tests: cargo test --test it store::"
        ),
        "{own}"
    );
}

/// Shared helpers of a test binary hold no tests: a change they see runs the whole binary,
/// whose root declares them, and the module filters it holds add nothing beside it.
#[test]
fn a_helper_module_of_one_test_binary_runs_the_whole_binary() {
    let (_dir, repo, home) = setup("one_binary_helpers", &one_binary());
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "run");
    assert!(
        got.contains("\n  tests/it/helpers.rs:1-3  run_twice\n"),
        "{got}"
    );
    assert!(!got.contains("\n  tests/it/helpers.rs  "), "{got}");
    assert!(
        got.ends_with(
            "tests to run (2):
  tests/it/cli.rs  same name
  tests/it/main.rs  imports a user
run the Rust tests: cargo test --test it"
        ),
        "{got}"
    );
}

/// `impact --changed` of an edited module of a test binary names the module's filter, in the
/// text and in the JSON answer of contract v1 (`tests` paths, `run` commands).
#[test]
fn a_changed_module_of_one_test_binary_is_run_by_its_module_path() {
    let (_dir, repo, home) = setup("one_binary_changed", &one_binary());
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    write(
        &repo,
        "tests/it/store.rs",
        "#[test]\nfn opens() {\n    assert_eq!(kit::store::open(), 1);\n    assert!(true);\n}\n",
    );
    let got = changed(&ops, &repo);
    assert!(
        got.ends_with(
            "tests to run (1):
  tests/it/store.rs  changed
run the Rust tests: cargo test --test it store::"
        ),
        "{got}"
    );
    let params = json!({"cwd": repo.to_string_lossy(), "target": "--changed", "json": true});
    let answer = ops.handle("impact", params).unwrap();
    assert_eq!(answer["tests"], json!(["tests/it/store.rs"]), "{answer}");
    assert_eq!(
        answer["run"],
        json!(["cargo test --test it store::"]),
        "{answer}"
    );
}

/// Audit 42 (WO-3): a module in a folder is its own test, not its parent's or the root's; the
/// root asked about runs its whole target.
#[test]
fn a_nested_module_and_the_root_of_one_test_binary_are_their_own_tests() {
    let (_dir, repo, home) = setup("one_binary_own", &one_binary());
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "tests/it/deep/more.rs");
    assert!(
        got.ends_with(
            "tests to run (1):
  tests/it/deep/more.rs  its own tests
run the Rust tests: cargo test --test it deep::more::"
        ),
        "{got}"
    );
    let got = impact_of(&ops, &repo, "tests/it/main.rs");
    assert!(
        got.contains("tests to run (2):\n  tests/it/main.rs  its own tests\n"),
        "{got}"
    );
    assert!(
        got.ends_with("\nrun the Rust tests: cargo test --test it"),
        "{got}"
    );
}

/// The `one_binary` package with 22 modules of `it`, `tests/it/a00.rs` to `a21.rs`, each with a
/// test of `open`, and with shared helpers using it too when `helpers`.
fn many_modules(helpers: bool) -> Vec<(String, String)> {
    let mut main = String::new();
    let mut files: Vec<(String, String)> = vec![
        ("Cargo.toml".into(), "[package]\nname = \"kit\"\n".into()),
        ("src/lib.rs".into(), "pub mod store;\n".into()),
        (
            "src/store.rs".into(),
            "pub fn open() -> usize {\n    1\n}\n".into(),
        ),
    ];
    for i in 0..22 {
        main.push_str(&format!("mod a{i:02};\n"));
        files.push((
            format!("tests/it/a{i:02}.rs"),
            format!("#[test]\nfn t{i:02}() {{\n    assert_eq!(kit::store::open(), 1);\n}}\n"),
        ));
    }
    if helpers {
        main.push_str("mod helpers;\n");
        files.push((
            "tests/it/helpers.rs".into(),
            "pub fn h() -> usize {\n    kit::store::open()\n}\n".into(),
        ));
    }
    files.push(("tests/it/main.rs".into(), main));
    files
}

/// Audit 42 (WO-1): the modules of one target are one command over every test, not the first
/// 20; shared helpers among them run the target whole, in `impact` and in a pack.
#[test]
fn every_module_of_one_test_binary_is_run_past_the_cap() {
    let profile = "[tests]\ncommand = \"cargo test {files}\"\n";
    let filters: Vec<String> = (0..22).map(|i| format!("a{i:02}::")).collect();
    let own = many_modules(false);
    let own: Vec<(&str, &str)> = own.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let (_dir, repo, home) = setup("many_modules", &own);
    write(&home, "profiles/repo.toml", profile);
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "src/store.rs");
    assert!(got.contains("\n  … 2 more\n"), "{got}");
    assert!(
        got.ends_with(&format!(
            "\nrun the Rust tests: cargo test --test it -- {}",
            filters.join(" ")
        )),
        "{got}"
    );

    let with = many_modules(true);
    let with: Vec<(&str, &str)> = with.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let (_dir2, repo, home) = setup("many_modules_helpers", &with);
    write(&home, "profiles/repo.toml", profile);
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "src/store.rs");
    assert!(
        got.ends_with("\nrun the Rust tests: cargo test --test it"),
        "{got}"
    );
    // A pack over the binary's folder knows no module's path: the whole binary, no `helpers::`.
    write(
        &home,
        "profiles/repo.toml",
        &format!("[modules]\nadapter = \"directory\"\nroots = [\"tests/*\"]\n\n{profile}"),
    );
    let pack = method(&ops, &repo, "pack", json!({"name": "it"}));
    let pack = pack.as_str().unwrap();
    let tests = pack.split_once("\ntests: ").expect(pack).1;
    let tests = tests.split("\n\n").next().unwrap();
    assert!(
        tests.ends_with("\n  run the Rust tests: cargo test --test it"),
        "{pack}"
    );
}

/// Audit 42 (WO-2): a file of a test target's folder no declaration reaches (a fixture holding
/// a test) gets no module filter: its target runs whole.
#[test]
fn an_undeclared_file_of_one_test_binary_runs_the_whole_binary() {
    let mut files = one_binary();
    files.push((
        "tests/it/fixtures/x.rs",
        "#[test]\nfn x() {\n    assert_eq!(kit::store::open(), 1);\n}\n",
    ));
    let (_dir, repo, home) = setup("one_binary_fixture", &files);
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "open");
    assert!(
        got.contains("\n  tests/it/fixtures/x.rs  uses it\n"),
        "{got}"
    );
    assert!(
        got.ends_with(
            "\nrun the Rust tests: cargo test --test it; cargo test --test api; cargo test --test flat"
        ),
        "{got}"
    );
    assert!(!got.contains("fixtures::"), "{got}");
}

/// Audit 42 (WO-4): a module importing an item the root re-exports from another module
/// depends on that module through the root.
#[test]
fn a_module_importing_the_root_s_re_export_is_among_the_tests() {
    let (_dir, repo, home) = setup(
        "one_binary_re_export",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub fn x() {}\n"),
            (
                "tests/it/main.rs",
                "mod cli;\nmod store;\n\npub use store::fixture;\n",
            ),
            (
                "tests/it/store.rs",
                "pub fn fixture() -> usize {\n    1\n}\n\n#[test]\nfn s() {\n    assert_eq!(fixture(), 1);\n}\n",
            ),
            (
                "tests/it/cli.rs",
                "use crate::fixture;\n\n#[test]\nfn c() {\n    assert_eq!(fixture(), 1);\n}\n",
            ),
        ],
    );
    write(
        &home,
        "profiles/repo.toml",
        "[tests]\ncommand = \"cargo test {files}\"\n",
    );
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "tests/it/store.rs");
    assert!(
        got.ends_with(
            "tests to run (2):
  tests/it/store.rs  its own tests
  tests/it/cli.rs  imports an importer
run the Rust tests: cargo test --test it -- store:: cli::"
        ),
        "{got}"
    );
}

/// Audit 42, second look: a file declaring a module on the way from the root that holds tests of
/// its own is named for it: a root's test runs the whole binary, a parent module's test its
/// filter, which covers the child's.
#[test]
fn a_declaring_file_with_tests_of_its_own_is_among_the_tests() {
    let profile = "[tests]\ncommand = \"cargo test {files}\"\n";
    let (_dir, repo, home) = setup(
        "one_binary_root_test",
        &[
            ("Cargo.toml", "[package]\nname = \"kit\"\n"),
            ("src/lib.rs", "pub mod store;\n"),
            ("src/store.rs", "pub fn open() -> usize {\n    7\n}\n"),
            (
                "tests/it/main.rs",
                "mod store;\n\n#[test]\nfn smoke() {\n    assert_eq!(store::fixture(), 7);\n}\n",
            ),
            (
                "tests/it/store.rs",
                "pub fn fixture() -> usize {\n    kit::store::open()\n}\n\n#[test]\nfn s() {\n    assert_eq!(fixture(), 7);\n}\n",
            ),
        ],
    );
    write(&home, "profiles/repo.toml", profile);
    let ops = Ops::open(&home).unwrap();
    for target in ["tests/it/store.rs", "src/store.rs"] {
        let got = impact_of(&ops, &repo, target);
        assert!(got.contains("\n  tests/it/main.rs  "), "{target}: {got}");
        assert!(
            got.ends_with("\nrun the Rust tests: cargo test --test it"),
            "{target}: {got}"
        );
    }

    let mut files = one_binary();
    files.retain(|(p, _)| *p != "tests/it/deep/mod.rs");
    files.push((
        "tests/it/deep/mod.rs",
        "mod more;\n\n#[test]\nfn parent() {\n    assert_eq!(more::helper(), 3);\n}\n",
    ));
    files.retain(|(p, _)| *p != "tests/it/deep/more.rs");
    files.push((
        "tests/it/deep/more.rs",
        "pub fn helper() -> usize {\n    3\n}\n\n#[test]\nfn opens_too() {\n    assert_eq!(kit::store::open(), crate::common::one());\n}\n",
    ));
    let (_dir2, repo, home) = setup("one_binary_parent_test", &files);
    write(&home, "profiles/repo.toml", profile);
    let ops = Ops::open(&home).unwrap();
    let got = impact_of(&ops, &repo, "tests/it/deep/more.rs");
    assert!(
        got.ends_with(
            "tests to run (2):
  tests/it/deep/more.rs  its own tests
  tests/it/deep/mod.rs  imports it
run the Rust tests: cargo test --test it deep::"
        ),
        "{got}"
    );
}
